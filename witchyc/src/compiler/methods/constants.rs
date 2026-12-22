//! Keep associated constants on the selected trait implementation.
//! A hidden zero-argument signature uses the normal trait resolution
//! path. Its checked body is a scalar literal or the read of a scalar
//! slot on the selected implementation, folded at instantiation.
use super::{
    BTreeMap, BTreeSet, Diagnostic,
    a::{self, Declaration as D, Expression as E, Function, Statement as S, Type},
    refuse, refused,
};
use std::ops::Range;

mod nominal;

type Entry = (Function, Range<usize>);
type Table = BTreeMap<String, Entry>;

// The declaring trait and the chosen impl have distinct, possibly
// permuted binders. Replace each trait read once, before following a
// link to another default or an override in the implementation.
pub(super) fn input(expr: &mut a::Expr, inputs: &BTreeMap<String, usize>, given: &[Type]) -> Result<bool, Diagnostic> {
    let E::Field(base, field) = &mut expr.kind else { return Ok(false) };
    if !matches!(field.as_str(), "VALUE" | "#const#VALUE") { return Ok(false); }
    let E::Name(name) = &mut base.kind else { return Ok(false) };
    let Some(&i) = inputs.get(name) else { return Ok(false) };
    let Some(t) = given.get(i) else {
        return Err(refuse(&expr.span, "missing scalar argument of the selected trait"));
    };
    substitute(expr, t)
}

// Never replay the selected expression as source in another binder
// scope. It is a scalar literal or a slot of this implementation.
fn substitute(expr: &mut a::Expr, t: &Type) -> Result<bool, Diagnostic> {
    let E::Field(base, _) = &mut expr.kind else { return Ok(false) };
    let E::Name(name) = &mut base.kind else { return Ok(false) };
    let Type::Named(n, args) = t else {
        return Err(refuse(&expr.span, "expected a scalar trait argument"));
    };
    if args.is_empty() && !n.starts_with("Witchy#") {
        name.clone_from(n);
    } else if n == "Witchy#Bool#T" || n == "Witchy#Bool#F" {
        expr.kind = E::Bool(n.ends_with("#T"));
    } else if let Some(k) = crate::compiler::semantic_types::Constant::length(t) {
        expr.kind = E::Integer(k);
    } else {
        // Leaving the source name in place could capture a different
        // slot of the impl with the same spelling.
        return Err(refuse(&expr.span, "a trait constant or contract needs a literal or direct scalar input here"));
    }
    Ok(true)
}

pub(super) fn inherited(
    expr: &mut a::Expr,
    outputs: &[(String, Type, Range<usize>)],
    trait_name: &str,
    generics: &[String],
) -> Result<bool, Diagnostic> {
    let E::Field(base, item) = &mut expr.kind else { return Ok(false) };
    if !matches!(&base.kind, E::Name(name) if name == "Self") { return Ok(false); }
    let label = if let Some((head, label)) = item.strip_prefix("#from#").and_then(|s| s.rsplit_once('#')) {
        let args = generics.iter().map(|g| Type::Named(g.clone(), vec![])).collect();
        if head != Type::Named(trait_name.to_owned(), args).render() { return Ok(false); }
        label
    } else { item.as_str() };
    let Some((_, selected, _)) = outputs.iter().find(|(key, ..)|
        scalar(key).is_some_and(|(n, _)| n == label)) else { return Ok(false) };
    *item = "VALUE".to_owned();
    substitute(expr, selected)
}

pub(super) fn inputs(names: &[String], bounds: &[Vec<String>]) -> BTreeMap<String, usize> {
    names.iter().zip(bounds).enumerate().filter_map(|(i, (name, b))|
        crate::parser::const_generics::scalar_bound(b).map(|_| (name.clone(), i))).collect()
}

fn value(
    key: &str,
    entries: &Table,
    owner: &str,
    slots: &BTreeMap<&str, &str>,
    active: &mut BTreeSet<String>,
) -> Result<Option<E>, Diagnostic> {
    let (f, at) = &entries[key];
    let [S::Return(Some(expr), _)] = f.body.as_slice() else {
        return Ok(None);
    };
    if !active.insert(key.to_owned()) || active.len() > 64 {
        return Err(refuse(
            at,
            "cyclic or too deeply nested associated constant",
        ));
    }
    let literal = match &expr.kind {
        E::Integer(_) | E::Bool(_) => Some(expr.kind.clone()),
        E::Field(root, item) if item == "VALUE"
            && let E::Name(name) = &root.kind && slots.contains_key(name.as_str()) =>
            Some(expr.kind.clone()),
        E::Field(root, item) if matches!(&root.kind, E::Name(name) if name == "Self" || name == owner) =>
        {
            let next = format!("#const#{item}");
            let Some((other, _)) = entries.get(&next) else {
                return Err(refuse(at, "unknown associated constant"));
            };
            if other.result != f.result {
                return Err(refuse(at, "associated constant kinds differ"));
            }
            value(&next, entries, owner, slots, active)?
        }
        _ => {
            return Err(refuse(
                at,
                "an associated constant needs a scalar constant of its declared kind",
            ));
        }
    };
    active.remove(key);
    if let Some(item) = &literal {
        let kind = match item {
            E::Integer(_) => "U64",
            E::Bool(_) => "Bool",
            E::Field(root, _) if let E::Name(name) = &root.kind => slots[name.as_str()],
            _ => unreachable!("checked scalar expression"),
        };
        if f.result != Type::Named(kind.into(), vec![]) {
            return Err(refuse(at, "associated constant value has the wrong kind"));
        }
    }
    Ok(literal)
}

// A layout demand is scoped to the selecting trait. A second trait
// with the same item name may use the entire U64 range as a scalar.
type Sizes = BTreeMap<String, BTreeSet<String>>;
fn demands(program: &mut a::Program) -> Result<Sizes, Diagnostic> {
    let mut sizes = Sizes::new();
    let layouts = program.type_uses.iter().any(|(name, _)| name.starts_with("#extent#"));
    let guards = program.type_uses.iter().any(|(name, _)| name == "#static-size");
    let user_items = program.declarations.iter().any(|d| matches!(d,
        D::Trait { name, methods, .. } if !matches!(name.as_str(), "Witchy#ConstU64" | "Witchy#ConstBool")
            && methods.iter().any(|(m, _)| m.name.starts_with("#const#"))));
    if !layouts && !user_items { return Ok(sizes); }
    let parents: BTreeMap<_, _> = program
        .declarations
        .iter()
        .filter_map(|d| match d {
            D::Trait { name, supers, .. } => Some((name.clone(), supers.clone())),
            _ => None,
        })
        .collect();
    let mut read = |mut todo: Vec<&Type>, generics: &[String], bounds: &[Vec<String>], this: Option<(&str, &str)>| {
        while let Some(t) = todo.pop() {
            match t {
                Type::Named(path, args) => {
                    todo.extend(args);
                    if let Some(item) = path.strip_prefix("#as:#extent#")
                        && let [_, Type::Named(head, _)] = args.as_slice()
                    {
                        sizes.entry(head.clone()).or_default().insert(format!("#const#{item}"));
                        continue;
                    }
                    let Some((receiver, item)) = path.split_once(".#extent#") else {
                        continue;
                    };
                    let mut owners = Vec::new();
                    if let Some((root, name)) = this
                        && receiver == root
                    {
                        owners.push(name.to_string())
                    }
                    if let Some(i) = generics.iter().position(|g| g == receiver) {
                        owners.extend(bounds[i].iter().map(|b| super::bound_name(b).to_string()))
                    }
                    let mut seen = BTreeSet::new();
                    while let Some(name) = owners.pop() {
                        if !seen.insert(name.clone()) {
                            continue;
                        }
                        if let Some(supers) = parents.get(name.as_str()) {
                            owners.extend(supers.iter().map(|b| super::bound_name(b).to_string()))
                        }
                        sizes.entry(name).or_default().insert(format!("#const#{item}"));
                    }
                }
                Type::Borrow { inner, .. }
                | Type::Slice(inner)
                | Type::Array { element: inner, .. } => todo.push(inner),
                Type::Record(fields) => todo.extend(fields.iter().map(|(_, t)| t)),
                Type::Union(tags) => todo.extend(tags.iter().filter_map(|(_, t)| t.as_ref())),
                _ => {}
            }
        }
    };
    // An annotation can be the only occurrence of a projected length.
    // Visit it under the same binders as the surrounding signature.
    for d in &mut program.declarations {
        let mut function = |f: &mut Function, outer: Option<(&[String], &[Vec<String>])>, this: Option<(&str, &str)>| {
            // A contract may link a read in the body to a parameter
            // or the result without mentioning an array. Collect the
            // same receiver/item path under the same binders. Projection
            // lookup later chooses the exact applied trait.
            let contract = !f.ensures.is_empty() || !f.requires.is_empty();
            if user_items && (contract || guards) {
                let mut fields = BTreeSet::new();
                let mut field = |e: &mut a::Expr| {
                    if let E::Field(base, label) = &e.kind && let E::Name(root) = &base.kind
                        && (contract || label.starts_with("#static#")) {
                        let label = label.strip_prefix("#static#").unwrap_or(label);
                        let (head, key) = label.strip_prefix("#from#").and_then(|s| s.rsplit_once('#'))
                            .map_or((None, label), |(h, key)| (Some(super::bound_name(h).to_owned()), key));
                        fields.insert((head, root.clone(), key.to_owned()));
                    }
                    false
                };
                f.clauses(&mut |expr, _| expr.visit_mut(&mut field));
                for stmt in &mut f.body { stmt.visit_exprs_mut(&mut field); }
                for (head, root, key) in fields {
                    // Even a closed receiver can implement two traits
                    // with this name. Demand an output on the written
                    // trait only. Selection checks its inputs later.
                    let ty = match head {
                        Some(name) => Type::Named(format!("#as:#extent#{key}"), vec![Type::Named(root, vec![]), Type::Named(name, vec![])]),
                        None => Type::Named(format!("{root}.#extent#{key}"), vec![]),
                    };
                    if let Some((names, bs)) = outer { read(vec![&ty], names, bs, None); }
                    read(vec![&ty], &f.generics, &f.bounds, this);
                }
            }
            let mut inspect = |ty: &Type| {
                if let Some((generics, bounds)) = outer {
                    read(vec![ty], generics, bounds, None);
                }
                read(vec![ty], &f.generics, &f.bounds, this);
            };
            if !layouts { return Ok(()); }
            for (_, ty) in &f.parameters { inspect(ty); }
            inspect(&f.result);
            for (ty, _) in &f.predicates { inspect(ty); }
            let mut visit = |ty: &mut Type| { inspect(ty); Ok(()) };
            super::projections::repetitions(&mut f.body, &mut visit)?;
            super::projections::annotations(&mut f.body, &mut visit)
        };
        match d {
            D::Function(f) => function(f, None, None)?,
            D::Record { name, .. } | D::Sum { name, .. } | D::Alias { name, .. } if layouts => {
                let data = program.data_bounds.iter().find(|a| a.name == *name);
                let fields = match d {
                    D::Record { fields, .. } => fields.iter().map(|(_, t)| t).collect(),
                    D::Sum { variants, .. } => variants.iter().filter_map(|(_, t)| t.as_ref()).collect(),
                    D::Alias { ty, .. } => vec![&*ty],
                    _ => unreachable!(),
                };
                if let Some(data) = data {
                    read(fields, &data.parameters, &data.bounds, None);
                    for (ty, _) in &data.predicates { read(vec![ty], &data.parameters, &data.bounds, None); }
                } else {
                    read(fields, &[], &[], None);
                }
            }
            D::Trait { name, methods, constraints, .. } => {
                for (f, _) in methods {
                    function(f, None, Some(("Self", name)))?;
                }
                for (ty, _) in constraints { read(vec![ty], &[], &[], Some(("Self", name))); }
            }
            D::Impl {
                target,
                implements,
                methods,
                generics,
                bounds,
                predicates,
                ..
            } => {
                let owner = match target { Type::Named(n, _) => n.as_str(), _ => "Self" };
                for (f, _) in methods {
                    let outer = (!generics.is_empty()).then_some((generics.as_slice(), bounds.as_slice()));
                    function(f, outer, implements.as_ref().map(|t| (owner, t.as_str())))?;
                }
                for (ty, _) in predicates { read(vec![ty], generics, bounds, None); }
            }
            _ => {}
        }
    }
    Ok(sizes)
}

fn requested(sizes: &Sizes, name: &str, item: &str) -> bool {
    !matches!(name, "Witchy#ConstU64" | "Witchy#ConstBool")
        && sizes.get(name).is_some_and(|items| items.contains(item))
}

// The selected implementation fixes the output even when no array
// happens to mention it. Keep Boolean outputs distinct from lengths.
pub(in crate::compiler) fn scalar(name: &str) -> Option<(&str, &'static str)> {
    if let Some(item) = name.strip_prefix("#extent#") { return Some((item, "U64")); }
    name.strip_prefix("#flag#").map(|item| (item, "Bool"))
}

pub(super) fn prepare(program: &mut a::Program) -> Result<(), Diagnostic> {
    nominal::qualify(program)?;
    let mut tables = BTreeMap::new();
    let mut items = BTreeSet::new();
    let sizes = demands(program)?;
    let mut need = [false; 2];
    for d in &mut program.declarations {
        // Resolve an impl by fixed arguments and parameters before
        // applying any associated defaults. Its prerequisites are
        // checked separately and never used to choose between impls.
        if let D::Impl { target, trait_arguments, span, .. } = d {
            let args = match target { Type::Named(_, args) => args.as_slice(), _ => &[] };
            if args.iter().chain(trait_arguments.iter()).any(|t| matches!(t,
                Type::Named(n, _) if n.starts_with("Witchy#Linear#"))) {
                return Err(refuse(span, "an impl head takes scalar literals or parameters"));
            }
            continue;
        }
        let D::Trait {
            name,
            generics,
            input_bounds,
            methods,
            outputs,
            ..
        } = d
        else {
            continue;
        };
        let mut table = Table::new();
        for (f, at) in methods {
            if let Some(item) = f.name.strip_prefix("#const#") {
                items.insert(item.to_string());
                let bit = matches!(&f.result,Type::Named(k,_) if k == "Bool");
                if requested(&sizes, name, &f.name) {
                    need[usize::from(bit)] = true;
                    let key = if bit { "#flag#" } else { "#extent#" };
                    outputs.push(a::AssociatedType {
                        name: format!("{key}{item}"),
                        parameters: vec![],
                        default: None,
                        any: false,
                        bounds: vec![],
                        lifetimes: vec![],
                        span: at.clone(),
                    });
                }
                if table
                    .insert(f.name.clone(), (f.clone(), at.clone()))
                    .is_some()
                {
                    return Err(refuse(at, "duplicate associated constant"));
                }
                f.body.clear();
            }
        }
        if table.is_empty() {
            continue;
        }
        let slots = generics.iter().zip(input_bounds.iter()).filter_map(|(n,b)|
            crate::parser::const_generics::scalar_bound(b).map(|k| (n.as_str(), k))).collect();
        for key in table.keys() {
            value(key, &table, "Self", &slots, &mut BTreeSet::new())?;
        }
        tables.insert(name.clone(), (table, inputs(generics, input_bounds)));
    }
    if tables.is_empty() {
        return Ok(());
    }
    for d in &mut program.declarations {
        let D::Impl {
            implements: Some(name),
            trait_arguments,
            target,
            methods,
            bounds,
            generics,
            outputs,
            span,
            ..
        } = d
        else {
            continue;
        };
        let Some((required, parameters)) = tables.get(name) else {
            continue;
        };
        let owner = match target { Type::Named(n, _) => n.as_str(), _ => "Self" };
        let slots = generics.iter().zip(bounds.iter()).filter_map(|(n, b)|
            crate::parser::const_generics::scalar_bound(b).map(|k| (n.as_str(), k))).collect();
        let mut entries = required.clone();
        let mut supplied = BTreeSet::new();
        for (f, at) in methods
            .iter()
            .filter(|(f, _)| f.name.starts_with("#const#"))
        {
            let Some((wanted, _)) = required.get(&f.name) else {
                return Err(refuse(at, "unknown associated constant in impl"));
            };
            if wanted.result != f.result {
                return Err(refuse(
                    at,
                    "associated constant kind differs from its trait",
                ));
            }
            if !supplied.insert(f.name.clone()) {
                return Err(refuse(at, "duplicate associated constant in impl"));
            }
            entries.insert(f.name.clone(), (f.clone(), at.clone()));
        }
        if !parameters.is_empty() {
            for (key, (f, _)) in &mut entries {
                if !supplied.contains(key) && let [S::Return(Some(expr), _)] = f.body.as_mut_slice() {
                    input(expr, parameters, trait_arguments)?;
                }
            }
        }
        methods.retain(|(f, _)| !f.name.starts_with("#const#"));
        let module = program
            .starts
            .partition_point(|n| *n <= span.start)
            .saturating_sub(1) as u32;
        let mut resolved = BTreeMap::new();
        let mut selected = BTreeMap::new();
        for (key, (f, at)) in &entries {
            let Some(kind) = value(key, &entries, owner, &slots, &mut BTreeSet::new())? else {
                return Err(refused(
                    span,
                    format!("missing required associated constant `{}`", &key[7..]),
                ));
            };
            let bit = matches!(&f.result,Type::Named(k,_) if k == "Bool");
            if requested(&sizes, name, key) {
                let prefix = if bit { "#flag#" } else { "#extent#" };
                let field = format!("{prefix}{}", &key[7..]);
                let ty = match &kind {
                    E::Integer(length) => Type::Named(format!("Witchy#U64#{length}"), vec![]),
                    E::Bool(b) => Type::Named(format!("Witchy#Bool#{}", if *b { "T" } else { "F" }), vec![]),
                    E::Field(root, _) if let E::Name(n) = &root.kind => {
                        Type::Named(n.clone(), vec![])
                    }
                    _ => return Err(refuse(at, "an array length is a U64 associated constant")),
                };
                resolved.insert(format!("{owner}.{field}"), ty.clone());
                outputs.push((field, ty, at.clone()));
            }
            selected.insert(&key[7..], kind.clone());
            let mut f = f.clone();
            f.required = false;
            f.module = module;
            f.span = span.clone();
            f.body = vec![S::Return(
                Some(a::Expr {
                    kind,
                    span: at.clone(),
                }),
                at.clone(),
            )];
            methods.push((f, span.clone()));
        }
        for (f, _) in methods {
            if !f.name.starts_with("#const#") {
                // In this impl, Self is already applied. A call to a
                // bare static accessor cannot infer the receiver's
                // scalar slots from its zero value arguments.
                let mut locals: Vec<_> = f.parameters.iter().map(|(n, _)| n.clone()).collect();
                let mut bad = None;
                let mut bind = |e: &mut a::Expr, scope: &[String], binder: Option<&str>| {
                    let E::Field(base, field) = &e.kind else { return false };
                    let local = |n: &String| scope.contains(n) || binder == Some(n.as_str());
                    if !matches!(&base.kind, E::Name(n) if n == owner && !local(n)) {
                        return false;
                    }
                    let key = field.strip_prefix("#static#").unwrap_or(field);
                    let key = if let Some((head, key)) = key.strip_prefix("#from#").and_then(|s| s.rsplit_once('#')) {
                        if head != Type::Named(name.clone(), trait_arguments.clone()).render() { return false; }
                        key
                    } else { key };
                    let Some(value) = selected.get(key) else { return false };
                    if let E::Field(slot, _) = value && let E::Name(n) = &slot.kind && local(n) {
                        bad = Some(refuse(&e.span, "a local hides the selected scalar parameter"));
                    }
                    e.kind = value.clone();
                    true
                };
                f.clauses(&mut |expr, binder| expr.visit_mut(&mut |e| bind(e, &locals, binder)));
                a::visit_scoped(&mut f.body, &mut locals, &mut |e, scope| bind(e, scope, None));
                if let Some(err) = bad { return Err(err); }
            }
            if !resolved.is_empty() {
                f.result = super::for_type(&f.result, &resolved);
                super::projections::repetitions(&mut f.body, &mut |ty| {
                    *ty = super::for_type(ty, &resolved);
                    Ok(())
                })?;
                for (_, ty) in &mut f.parameters {
                    *ty = super::for_type(ty, &resolved);
                }
            }
        }
    }
    // A module that only mentions associated constants still needs
    // the same kind markers as one with explicit scalar parameters.
    for (needed, name) in need.into_iter().zip(["Witchy#ConstU64", "Witchy#ConstBool"]) {
        if needed && !program.declarations.iter().any(|d| matches!(d, D::Trait { name: n, .. } if n == name)) {
            program.declarations.push(D::Trait {
                name: name.into(), dynamic: false, alias: false, generics: vec![], input_bounds: vec![],
                type_defaults: vec![], supers: vec![], constraints: vec![], outputs: vec![],
                methods: vec![], defaults: vec![], span: 0..0,
            });
        }
    }
    let rewrite = |f: &mut Function| {
        let mut locals = f.parameters.iter().map(|(n, _)| n.clone()).collect();
        a::visit_scoped(&mut f.body, &mut locals, &mut |e, scope| {
            let E::Field(root, item) = &mut e.kind else {
                return false;
            };
            let item_name = item.strip_prefix("#static#").unwrap_or(item);
            let (qualification, key) = item_name
                .strip_prefix("#from#")
                .and_then(|s| s.rsplit_once('#'))
                .map_or((None, item_name), |(owner, key)| (Some(owner), key));
            if (qualification.is_none() && !items.contains(key))
                || !matches!(&root.kind,E::Name(owner) if !scope.contains(owner))
            {
                return false;
            }
            *item = match qualification {
                Some(owner) => format!("#from#{owner}#const#{key}"),
                None => format!("#const#{key}"),
            };
            e.kind = E::Call(Box::new(e.clone()), vec![]);
            true
        });
    };
    // Only a declaration with a scalar binder in scope can contain
    // the generated N.VALUE read. A user trait can have a constant
    // (even VALUE) on a concrete type, so it still needs every body.
    let scalars_only = tables.keys().all(|name| matches!(name.as_str(),
        "Witchy#ConstU64" | "Witchy#ConstBool"));
    let has_scalar = |bounds: &[Vec<String>]| bounds.iter().any(|b|
        crate::parser::const_generics::scalar_bound(b).is_some());
    for d in &mut program.declarations {
        match d {
            D::Function(f) if !scalars_only || has_scalar(&f.bounds) => rewrite(f),
            D::Impl { methods, bounds, .. } => {
                let outer = !scalars_only || has_scalar(bounds);
                for (f, _) in methods {
                    if outer || has_scalar(&f.bounds) { rewrite(f) }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) const ALIAS: &str = "Witchy#Alias#";

// An alias has a closed list of supertraits. Resolve short reads
// against that list once, before any caller can add a competing
// application or identify two previously distinct type arguments.
pub(super) fn qualify_aliases(
    program: &a::Program,
    traits: &mut super::Traits,
) -> Result<(), Diagnostic> {
    for d in &program.declarations {
        let D::Trait { name, supers, constraints, span, .. } = d else { continue };
        if constraints.is_empty() { continue; }
        let mut own = supers.clone();
        super::widen("Self", &mut own, traits, span)?;
        // Parents supply their own, separately scoped clauses at use.
        own.retain(|bound| !bound.starts_with(ALIAS));
        let mut clauses = constraints.clone();
        let mut parameters = [own];
        requirements(&["Self".into()], &mut parameters, &mut clauses, span, traits)?;
        let mut pending: Vec<_> = clauses.iter_mut().map(|(ty, _)| ty).collect();
        while let Some(ty) = pending.pop() {
            let Type::Named(path, children) = ty else { continue };
            if let Some(item) = path.strip_prefix("Self.#extent#") {
                let owner = owner("Self", &parameters[0], item, None, Some("U64"), traits, span)?;
                let (head, args, _) = crate::parser::parse_bound(&owner)?;
                *path = format!("#as:#extent#{item}");
                *children = vec![Type::Named("Self".into(), vec![]), Type::Named(head, args)];
            } else {
                pending.extend(children);
            }
        }
        traits.get_mut(name).expect("declared trait").constraints = clauses;
    }
    Ok(())
}

pub(super) fn attach(
    receiver: &Type,
    bounds: &mut Vec<String>,
    predicates: &mut Vec<(Type, Vec<String>)>,
    at: &Range<usize>,
    traits: &super::Traits,
) -> Result<(), Diagnostic> {
    for bound in bounds.iter() {
        let Some(applied) = bound.strip_prefix(ALIAS) else { continue };
        let (head, args, _) = crate::parser::parse_bound(applied)?;
        let declared = traits.get(&head).filter(|t| t.alias && t.generics.len() == args.len())
            .ok_or_else(|| refuse(at, "invalid constrained trait alias"))?;
        // A type argument must form even if no constituent uses it. An
        // empty list asks for formation without adding a trait premise.
        // Const arguments were checked in the parser's scalar scope.
        for (input, required) in args.iter().zip(&declared.input_bounds) {
            if crate::parser::const_generics::scalar_bound(required).is_none() {
                predicates.push((input.clone(), Vec::new()));
            }
        }
        if declared.constraints.is_empty() { continue; }
        let mut names: BTreeMap<_, _> = declared.generics.iter().cloned().zip(args).collect();
        names.insert("Self".into(), receiver.clone());
        let mut clauses = declared.constraints.clone();
        super::instantiate_predicates(&mut clauses, &names)?;
        predicates.extend(clauses);
    }
    bounds.retain(|b| !b.starts_with(ALIAS));
    Ok(())
}

/// Output slots can be introduced after the enclosing declaration's
/// predicates have been processed. Attach only the new applications.
pub(super) fn outputs(
    slots: &[String],
    bounds: &mut [Vec<String>],
    predicates: &mut Vec<(Type, Vec<String>)>,
    at: &Range<usize>,
    traits: &super::Traits,
) -> Result<(), Diagnostic> {
    if !bounds.iter().flatten().any(|b| b.starts_with(ALIAS)) { return Ok(()); }
    let mut attached = Vec::new();
    requirements(slots, bounds, &mut attached, at, traits)?;
    predicates.extend(attached);
    Ok(())
}

pub(super) fn requirements(
    generics: &[String],
    parameters: &mut [Vec<String>],
    predicates: &mut Vec<(Type, Vec<String>)>,
    at: &Range<usize>,
    traits: &super::Traits,
) -> Result<(), Diagnostic> {
    let attached = |s: &String| s.starts_with("#test:") || s.starts_with(ALIAS);
    if predicates.is_empty() && !parameters.iter().flatten().any(attached) {
        return Ok(());
    }
    for (name, bounds) in generics.iter().zip(parameters.iter_mut()) {
        if !bounds.iter().any(attached) { continue; }
        let receiver = Type::Named(name.clone(), vec![]);
        attach(&receiver, bounds, predicates, at, traits)?;
        bounds.retain(|b| {
            if !b.starts_with("#test:") { return true; }
            predicates.push((receiver.clone(), vec![b.clone()]));
            false
        });
    }
    let mut ranges = BTreeMap::new();
    for (receiver, bounds) in predicates.iter_mut() {
        let [spec] = bounds.as_slice() else { continue };
        if !spec.starts_with("#test:") && !spec.starts_with("#range:") { continue; }
        let root = receiver.render();
        let Some(index) = generics.iter().position(|g| *g == root) else {
            // A premise inherited through Frame<Packet<K>> is already
            // qualified. Keep its constructed receiver for selection.
            if spec.starts_with("#range:") { continue; }
            return Err(refuse(at, "unknown receiver in constant predicate"));
        };
        let (head, interval) = super::super::impls::ConstInterval::split(spec)?;
        let (item, kind, lo, hi, qualified) = if let Some(r) = &interval {
            (r.item.as_str(), None, r.lo, r.hi, Some(head))
        } else {
            let invalid = || refuse(at, "invalid associated constant predicate");
            let mut fields = spec.splitn(6, ':').skip(1);
            let item = fields.next().ok_or_else(invalid)?;
            let kind = fields.next().ok_or_else(invalid)?;
            let lo = fields.next().and_then(|v| v.parse().ok()).ok_or_else(invalid)?;
            let hi = fields.next().and_then(|v| v.parse().ok()).ok_or_else(invalid)?;
            (item, Some(kind), lo, hi, fields.next())
        };
        let owner = owner(&root, &parameters[index], item, qualified, kind, traits, at)?;
        let entry = ranges
            .entry((index, owner, item.to_owned()))
            .or_insert((0, u64::MAX));
        entry.0 = entry.0.max(lo);
        entry.1 = entry.1.min(hi);
        if entry.0 > entry.1 {
            return Err(refuse(at, "contradictory associated constant bounds"));
        }
        // Mark only the scalar clause we consumed. An empty bound list
        // still requires the subject type to be well formed.
        bounds[0].clear();
    }
    if !ranges.is_empty() {
        predicates.retain(|(_, bounds)| !matches!(bounds.as_slice(), [s] if s.is_empty()));
    }
    for ((i, owner, item), (lo, hi)) in ranges {
        // Bind the equation on the selected head, never on a short
        // name that may also belong to a different application.
        if lo == hi {
            for output in &traits[super::bound_name(&owner)].outputs {
                if output.name.strip_prefix("#extent#") != Some(item.as_str()) { continue; }
                for bound in &mut parameters[i] {
                    if super::bound_name(bound) != super::bound_name(&owner) { continue; }
                    let (name, mut args, bindings) = crate::parser::parse_bound(bound)?;
                    if Type::Named(name.clone(), args.clone()).render() != owner { continue; }
                    if bindings.iter().any(|(label, _)| *label == output.name) { continue; }
                    args.extend(bindings.into_iter().map(|(n, t)| Type::Named(format!("={n}"), vec![t])));
                    let value = Type::Named(format!("Witchy#U64#{lo}"), vec![]);
                    args.push(Type::Named(format!("={}", output.name), vec![value]));
                    *bound = Type::Named(name, args).render();
                }
            }
        }
        predicates.push((
            Type::Named(generics[i].clone(), vec![]),
            vec![format!("#range:{owner}:{item}:{lo}:{hi}")],
        ));
    }
    Ok(())
}

fn owner(
    root: &str,
    parameters: &[String],
    item: &str,
    qualified: Option<&str>,
    kind: Option<&str>,
    traits: &super::Traits,
    at: &Range<usize>,
) -> Result<String, Diagnostic> {
    let mut owners = BTreeMap::new();
    for bound in parameters {
        let Some(decl) = traits.get(super::bound_name(bound)) else { continue };
        let Some(method) = decl.methods.iter().find(|m| m.name == format!("#const#{item}")) else { continue };
        let (name, inputs, _) = crate::parser::parse_bound(bound)?;
        let head = Type::Named(name, inputs.clone()).render();
        owners.insert(head, (decl, method, inputs.len()));
    }
    if let Some(wanted) = qualified {
        owners.retain(|head, _| head == wanted);
    }
    if owners.len() > 1 {
        let choices = owners.keys().map(|head| format!("({root} as {head}).{item}")).collect::<Vec<_>>().join(" or ");
        return Err(refused(at, format!("ambiguous associated constant predicate: write {choices}")));
    }
    let Some((owner, (decl, method, arity))) = owners.pop_first() else {
        return Err(refuse(at, "no bound declares this associated constant"));
    };
    if arity != decl.generics.len() {
        return Err(refuse(
            at,
            "a constant predicate requires a fully resolved trait input",
        ));
    }
    if let Some(kind) = kind && method.result != Type::Named(kind.into(), vec![]) {
        return Err(refused(at, format!(
            "wrong kind in associated constant predicate: expected a bound declaring `const {item}: {kind}`"
        )));
    }
    Ok(owner)
}

// A bound on T.Item can itself require T.Item.WIDTH. The first path
// pass runs before the bound expands in the new output's scope.
pub(super) fn needs(clauses: &[(Type, Vec<String>)], paths: &mut BTreeSet<String>) {
    let mut pending: Vec<_> = clauses.iter().map(|(ty, _)| ty).collect();
    while let Some(ty) = pending.pop() {
        let Type::Named(name, args) = ty else { continue };
        if let Some(item) = name.strip_prefix("#as:#extent#")
            && let [Type::Named(root, inputs), _] = args.as_slice()
            && inputs.is_empty() {
            paths.insert(format!("{root}.#extent#{item}"));
        }
        pending.extend(args);
    }
}

// A comparison from `where Wrapper<T>: Fits<N>` needs the width of
// Wrapper<T>. The receiver is substituted together with the selected
// trait inputs. Equal applications in one scope share an output slot.
pub(super) fn applied(
    predicates: &mut [(Type, Vec<String>)],
    written: &super::Written,
    projections: &mut Vec<a::Projection>,
    generics: &mut Vec<String>,
    any: &mut Vec<bool>,
    bounds: &mut Vec<Vec<String>>,
    traits: &super::Traits,
    at: &Range<usize>,
) -> Result<(), Diagnostic> {
    for (operand, _) in predicates {
        if !matches!(operand, Type::Named(n, _) if n == "Witchy#Operands") { continue; }
        let mut pending = vec![operand];
        while let Some(ty) = pending.pop() {
            if !matches!(ty, Type::Named(name, _) if name.starts_with("#as:#extent#")) {
                if let Type::Named(_, args) = ty { pending.extend(args); }
                continue;
            }
            let Type::Named(name, args) = &*ty else { unreachable!() };
            let item = &name["#as:#extent#".len()..];
            let [source, Type::Named(head, inputs)] = args.as_slice() else {
                return Err(refuse(at, "expected a qualified associated length"));
            };
            if matches!(source, Type::Named(n, v) if v.is_empty() && generics.contains(n)) {
                continue;
            }
            let key = format!("#extent#{item}");
            let Some(output) = traits.get(head)
                .filter(|t| t.generics.len() == inputs.len())
                .and_then(|t| t.outputs.iter().find(|o| o.name == key)) else {
                return Err(refused(at, format!("no bound declares the associated length `{item}`")));
            };
            let mut source = source.clone();
            written.read(&mut source, at)?;
            let mut inputs = inputs.clone();
            for input in &mut inputs { written.read(input, at)?; }
            let receiver = a::ProjectionRoot::Applied(Box::new(source));
            if let Some(p) = projections.iter().find(|p| p.receiver == receiver && p.trait_name == *head
                && p.name == key && p.arguments == inputs) {
                *ty = p.ty.clone();
                continue;
            }
            if generics.len() >= 4096 { return Err(refuse(at, "associated type expansion exceeds 4096 parameters")); }
            let slot = format!("{}.{key}#{}", args[0].render(), generics.len());
            any.push(output.any);
            bounds.push(super::kinds(output));
            generics.push(slot.clone());
            let result = Type::Named(slot, vec![]);
            projections.push(a::Projection {
                receiver, trait_name: head.clone(), arguments: inputs, name: key, ty: result.clone(),
            });
            *ty = result;
        }
    }
    Ok(())
}
