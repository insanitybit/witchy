//! Check the interface promise at its declaration, including unused methods.
#[cfg(test)]
mod evidence;
#[cfg(test)]
mod key_tests;
mod keys;
mod owners;

use super::{
    Diagnostic,
    a::{Declaration, Expr, Expression, Lifetimes, MatchArm, Program, Statement, Type},
    refuse,
    synonyms::Synonyms,
};

fn mentions_self(ty: &Type, outputs: &[super::a::AssociatedType]) -> bool {
    match ty {
        Type::Named(n, args) => {
            n == "Self"
                || n.strip_prefix("Self.")
                    .is_some_and(|item| !args.is_empty() || !outputs.iter().any(|o| o.name == item))
                || args.iter().any(|arg| mentions_self(arg, outputs))
        }
        Type::Borrow { inner, .. } | Type::Slice(inner) | Type::Array { element: inner, .. } => {
            mentions_self(inner, outputs)
        }
        Type::Record(fields) => fields.iter().any(|(_, t)| mentions_self(t, outputs)),
        Type::Union(tags) => tags
            .iter()
            .any(|(_, t)| t.as_ref().is_some_and(|ty| mentions_self(ty, outputs))),
        Type::Unit | Type::Lifetime(_) => false,
    }
}

pub(super) fn validate(program: &Program) -> Result<(), Diagnostic> {
    for declaration in &program.declarations {
        let Declaration::Trait {
            dynamic: true,
            alias,
            methods,
            outputs,
            span,
            ..
        } = declaration
        else {
            continue;
        };
        if *alias {
            return Err(refuse(span, "a dyn trait declares an interface directly"));
        }
        for output in outputs {
            if !output.lifetimes.is_empty() || !output.parameters.is_empty() {
                return Err(refuse(
                    &output.span,
                    "a dyn trait cannot require a generic associated type",
                ));
            }
        }
        for (method, at) in methods {
            if method.name.starts_with("#const#") {
                continue;
            }
            if !method.generics.is_empty() {
                return Err(refuse(
                    at,
                    "a dyn trait method cannot introduce type or constant parameters",
                ));
            }
            if !matches!(method.parameters.first(), Some((receiver, Type::Borrow { inner, .. }))
                if receiver == "self" && matches!(inner.as_ref(), Type::Named(n, args) if n == "Self" && args.is_empty()))
            {
                return Err(refuse(
                    at,
                    "a dyn trait method needs a borrowed self receiver",
                ));
            }
            if matches!(&method.result, Type::Named(n, _) if n == "#OpaqueResult") {
                return Err(refuse(at, "a dyn trait method needs a visible result type"));
            }
            if mentions_self(&method.result, outputs)
                || method
                    .parameters
                    .iter()
                    .skip(1)
                    .any(|(_, t)| mentions_self(t, outputs))
            {
                return Err(refuse(
                    at,
                    "the hidden Self of a dyn trait may occur only behind its receiver",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn prepare(program: &mut Program, aliases: &Synonyms) -> Result<(), Diagnostic> {
    use std::collections::BTreeMap;

    let mut generated = Vec::new();
    let mut scopes = Vec::new();
    let mut owners = None;
    let mut uses = BTreeMap::<String, Vec<_>>::new();
    for view in std::mem::take(&mut program.view_uses) {
        uses.entry(view.name.clone()).or_default().push(view);
    }
    for declaration in &program.declarations {
        let Declaration::Trait {
            dynamic: true,
            name,
            methods,
            outputs,
            span,
            generics,
            type_defaults,
            ..
        } = declaration
        else {
            continue;
        };
        if methods.is_empty() {
            continue;
        }
        let names = keys::requested(
            aliases,
            uses.remove(name).unwrap_or_default(),
            generics,
            type_defaults,
            &mut scopes,
        )?;
        if names.is_empty() {
            continue;
        }
        // Each fixed interface has a separate witness table. No arm
        // from a different input or output equation can enter it.
        let mut groups = std::collections::BTreeMap::new();
        for d in &program.declarations {
            let Declaration::Impl {
                implements: Some(n),
                generics: params,
                lifetimes,
                target,
                trait_arguments,
                outputs: given,
                methods: implemented,
                ..
            } = d
            else {
                continue;
            };
            if n != name || !params.is_empty() || !lifetimes.names.is_empty() {
                continue;
            }
            let index = match &mut owners {
                Some(index) => index,
                None => owners.insert(owners::Owners::new(program)?),
            };
            if index.excluded(target, span)? {
                continue;
            }
            // Bind the implementation in exactly the same scopes as
            // static dispatch. A dependent default can mention Self,
            // other equations and the completed arguments of the trait.
            let mut trait_arguments = trait_arguments.clone();
            super::defaults::complete(
                generics,
                type_defaults,
                &mut trait_arguments,
                Some(target),
                span,
            )?;
            if trait_arguments.len() != generics.len() {
                continue;
            }
            let mut given = given.clone();
            super::fill_defaults(
                generics,
                outputs,
                target,
                false,
                &trait_arguments,
                &mut given,
                &mut Vec::new(), // dynamic interfaces exclude associated families
            )?;
            let mut subst = generics
                .iter()
                .cloned()
                .zip(trait_arguments.iter().cloned())
                .collect::<std::collections::BTreeMap<_, _>>();
            let mut fixed = trait_arguments.clone();
            let mut bindings = Vec::new();
            for output in outputs {
                let Some(ty) = given
                    .iter()
                    .find(|(key, ..)| key == &output.name)
                    .map(|(_, ty, _)| ty.clone())
                else {
                    break;
                };
                // A generated extent is determined by its constant.
                // It does not add a separate item to the source view.
                if super::constants::scalar(&output.name).is_none() {
                    fixed.push(Type::Named(format!("={}", output.name), vec![ty.clone()]));
                }
                subst.insert(format!("Self.{}", output.name), ty.clone());
                bindings.push((output.name.clone(), ty, output.span.clone()));
            }
            if bindings.len() != outputs.len() {
                continue;
            }
            // constants::prepare resolves each concrete override and
            // default. Index the interface by the value AND its kind.
            for (f, _) in implemented {
                let Some(item) = f.name.strip_prefix("#const#") else {
                    continue;
                };
                let [Statement::Return(Some(value), _)] = f.body.as_slice() else {
                    return Err(refuse(
                        span,
                        "a dynamic view needs a fixed associated constant",
                    ));
                };
                let key = match value.kind {
                    Expression::Integer(n) => format!("Witchy#U64#{n}"),
                    Expression::Bool(true) => "Witchy#Bool#T".into(),
                    Expression::Bool(false) => "Witchy#Bool#F".into(),
                    _ => {
                        return Err(refuse(
                            span,
                            "a dynamic view needs a fixed associated constant",
                        ));
                    }
                };
                fixed.push(Type::Named(
                    format!("={item}"),
                    vec![Type::Named(key, vec![])],
                ));
            }
            let Some(suffix) = keys::key(aliases, &fixed) else {
                continue;
            };
            // Static uses of this trait require no sum. In particular,
            // a different interface can have more implementations than
            // the sum representation can hold. Never truncate a table.
            if !names.contains_key(&suffix) {
                continue;
            }
            groups
                .entry(suffix)
                .or_insert_with(|| (trait_arguments, bindings, subst, implemented, Vec::new()))
                .4
                .push(target);
        }
        for (suffix, (trait_arguments, bindings, subst, implemented, targets)) in groups {
            let module = methods[0].0.module;
            let unique = methods.iter().any(|(f, _)| {
                matches!(
                    f.parameters.first(),
                    Some((_, Type::Borrow { mutable: true, .. }))
                )
            });
            for (&mutable, spellings) in &names[&suffix] {
                // A shared loan can expose the read-only portion of a
                // mixed interface. Give that view inherent forwarders.
                // Claiming the full trait would promise mutable access
                // to generic callers.
                let partial = unique && !mutable;
                let owner = format!("Dyn#{mutable}#{name}{suffix}");
                let loan = "'#view".to_string();
                let variants: Vec<_> = targets
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let payload = Type::Borrow {
                            mutable,
                            inner: Box::new((*t).clone()),
                            lifetime: Some(loan.clone()),
                        };
                        (format!("{owner}#{i}"), Some(payload))
                    })
                    .collect();
                let target = Type::Named(owner.clone(), vec![Type::Lifetime(loan.clone())]);
                let mut forward = Vec::new();
                for (signature, at) in methods {
                    if signature.name.starts_with("#const#") {
                        if !partial {
                            let Some((value, _)) =
                                implemented.iter().find(|(f, _)| f.name == signature.name)
                            else {
                                return Err(refuse(
                                    at,
                                    "missing associated constant in dynamic implementation",
                                ));
                            };
                            let mut f = signature.clone();
                            f.required = false;
                            f.body.clone_from(&value.body);
                            forward.push((f, at.clone()));
                        }
                        continue;
                    }
                    if partial
                        && matches!(
                            signature.parameters[0].1,
                            Type::Borrow { mutable: true, .. }
                        )
                    {
                        continue;
                    }
                    let mut f = signature.clone();
                    for (_, argument) in f.parameters.iter_mut().skip(1) {
                        *argument = super::for_type(argument, &subst);
                    }
                    f.result = super::for_type(&f.result, &subst);
                    f.public = true;
                    f.required = false;
                    let Type::Borrow { inner, .. } = &mut f.parameters[0].1 else {
                        unreachable!()
                    };
                    **inner = target.clone();
                    let expr = |kind| Expr {
                        kind,
                        span: at.clone(),
                    };
                    let named = |n: &str| expr(Expression::Name(n.into()));
                    // An input need not occur in any operand or in the
                    // result. Select the head promised by this view.
                    let selected = if trait_arguments.is_empty() {
                        f.name.clone()
                    } else {
                        let args = trait_arguments
                            .iter()
                            .map(Type::render)
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("{}<{args}>", f.name)
                    };
                    let arms = variants
                        .iter()
                        .map(|(variant, _)| {
                            let receiver =
                                expr(Expression::Unary("*", Box::new(named("#receiver"))));
                            // Select the trait, even if the receiver has an inherent
                            // method of the same name. The match binds a loan of
                            // the payload, which is itself a loan of the owner.
                            let method =
                                expr(Expression::Field(Box::new(named(name)), selected.clone()));
                            let lend = if mutable {
                                let place = expr(Expression::Unary("*", Box::new(receiver)));
                                let unique =
                                    matches!(f.parameters[0].1, Type::Borrow { mutable: true, .. });
                                expr(Expression::Unary(
                                    if unique { "&mut" } else { "&" },
                                    Box::new(place),
                                ))
                            } else {
                                // Forward the shared loan itself. Reborrowing the
                                // pattern slot would tie the output to a local.
                                receiver
                            };
                            let args = std::iter::once(lend)
                                .chain(f.parameters.iter().skip(1).map(|(n, _)| named(n)))
                                .collect();
                            let call = expr(Expression::Call(Box::new(method), args));
                            let body = if f.result == Type::Unit {
                                Statement::Expr(call)
                            } else {
                                Statement::Return(Some(call), at.clone())
                            };
                            MatchArm {
                                variant: variant.clone(),
                                binding: Some("#receiver".into()),
                                body: vec![body],
                                nested: None,
                                open: vec![],
                            }
                        })
                        .collect();
                    f.body = vec![Statement::Match {
                        value: named("self"),
                        arms,
                    }];
                    forward.push((f, at.clone()));
                }
                if forward.is_empty() {
                    continue;
                }
                // Share a single sum, receiver lifetime, arm order
                // and set of forwarding bodies across all spellings.
                for key in spellings {
                    generated.push(Declaration::Alias {
                        name: format!("Dyn#{mutable}#{name}{key}"),
                        lifetimes: vec![loan.clone()],
                        generics: Vec::new(),
                        ty: target.clone(),
                    });
                }
                generated.push(Declaration::Sum {
                    name: owner,
                    lifetimes: vec![loan.clone()],
                    generics: vec![],
                    variants,
                    span: span.clone(),
                    module,
                });
                generated.push(Declaration::Impl {
                    predicates: vec![],
                    generics: vec![],
                    lifetimes: Lifetimes {
                        names: vec![loan],
                        ..Default::default()
                    },
                    any: vec![],
                    bounds: vec![],
                    nosuspend: vec![],
                    implements: (!partial).then(|| name.clone()),
                    trait_arguments: if partial {
                        vec![]
                    } else {
                        trait_arguments.clone()
                    },
                    target,
                    output_lifetimes: vec![],
                    outputs: if partial { vec![] } else { bindings.clone() },
                    methods: forward,
                    span: span.clone(),
                });
            }
        }
    }
    program.default_scopes.extend(scopes);
    program.declarations.extend(generated);
    Ok(())
}
