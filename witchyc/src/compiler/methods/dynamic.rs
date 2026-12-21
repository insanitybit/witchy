//! Check the interface promise at its declaration, including unused methods.
use super::{
    Diagnostic,
    a::{Declaration, Expr, Expression, Lifetimes, MatchArm, Program, Statement, Type},
    refuse,
};

fn mentions_self(ty: &Type) -> bool {
    match ty {
        Type::Named(n, args) => {
            n == "Self" || n.starts_with("Self.") || args.iter().any(mentions_self)
        }
        Type::Borrow { inner, .. } | Type::Slice(inner) | Type::Array { element: inner, .. } => {
            mentions_self(inner)
        }
        Type::Record(fields) => fields.iter().any(|(_, t)| mentions_self(t)),
        Type::Union(tags) => tags
            .iter()
            .any(|(_, t)| t.as_ref().is_some_and(mentions_self)),
        Type::Unit | Type::Lifetime(_) => false,
    }
}

pub(super) fn prepare(program: &mut Program) -> Result<(), Diagnostic> {
    let mut generated = Vec::new();
    for declaration in &program.declarations {
        let Declaration::Trait {
            dynamic: true,
            alias,
            name,
            methods,
            outputs,
            span,
            generics,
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
            if mentions_self(&method.result)
                || method
                    .parameters
                    .iter()
                    .skip(1)
                    .any(|(_, t)| mentions_self(t))
            {
                return Err(refuse(
                    at,
                    "the hidden Self of a dyn trait may occur only behind its receiver",
                ));
            }
        }
        if methods.is_empty() || !generics.is_empty() || !outputs.is_empty() {
            continue;
        }
        let targets: Vec<_> = program
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Impl {
                    implements: Some(n),
                    generics,
                    lifetimes,
                    target,
                    ..
                } if n == name && generics.is_empty() && lifetimes.names.is_empty() => Some(target),
                _ => None,
            })
            .collect();
        if targets.is_empty() {
            continue;
        }
        let module = methods[0].0.module;
        let unique = methods
            .iter()
            .any(|(f, _)| matches!(f.parameters[0].1, Type::Borrow { mutable: true, .. }));
        for mutable in [false, true] {
            if unique && !mutable {
                continue;
            }
            let owner = format!("Dyn#{mutable}#{name}");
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
                let mut f = signature.clone();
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
                let arms = variants
                    .iter()
                    .map(|(variant, _)| {
                        let receiver = expr(Expression::Unary("*", Box::new(named("#receiver"))));
                        // Select the trait, even if the receiver has an inherent
                        // method of the same name. The match binds a loan of
                        // the payload, which is itself a loan of the owner.
                        let method = expr(Expression::Field(Box::new(named(name)), f.name.clone()));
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
            generated.push(Declaration::Sum {
                name: owner,
                lifetimes: vec![loan.clone()],
                generics: vec![],
                variants,
                span: span.clone(),
                module,
            });
            generated.push(Declaration::Impl {
                generics: vec![],
                lifetimes: Lifetimes {
                    names: vec![loan],
                    ..Default::default()
                },
                any: vec![],
                bounds: vec![],
                nosuspend: vec![],
                implements: Some(name.clone()),
                trait_arguments: vec![],
                target,
                outputs: vec![],
                methods: forward,
                span: span.clone(),
            });
        }
    }
    program.declarations.extend(generated);
    Ok(())
}
