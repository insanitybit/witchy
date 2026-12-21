//! Trailing arguments are completed before comparing heads or reading fields.
//! Each default sees only earlier slots and, for a trait, its receiver.
use super::{a, for_type, refuse, refused, BTreeMap, Diagnostic, Written};
use std::ops::Range;

pub(super) fn validate(names: &[String], defaults: &[a::Type], at: &Range<usize>) -> Result<(), Diagnostic> {
    for (index, default) in defaults.iter().enumerate() {
        let later = &names[names.len() - defaults.len() + index..];
        let mut pending = vec![default];
        while let Some(term) = pending.pop() {
            match term {
                a::Type::Named(name, args) => {
                    let root = name.split('.').next().unwrap();
                    if later.iter().any(|p| p == root) {
                        return Err(refused(at, format!("a default may mention only earlier parameters, not `{root}`")));
                    }
                    pending.extend(args);
                }
                a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => pending.push(inner),
                a::Type::Record(fields) => pending.extend(fields.iter().map(|(_, ty)| ty)),
                a::Type::Union(variants) => pending.extend(variants.iter().filter_map(|(_, ty)| ty.as_ref())),
                a::Type::Lifetime(_) | a::Type::Unit => {}
            }
        }
    }
    Ok(())
}

pub(super) fn complete(names: &[String], defaults: &[a::Type], args: &mut Vec<a::Type>, receiver: Option<&a::Type>, at: &Range<usize>) -> Result<(), Diagnostic> {
    if defaults.is_empty() { return Ok(()); }
    let start = args.iter().take_while(|t| matches!(t, a::Type::Lifetime(_))).count();
    let supplied = args.len() - start;
    if supplied >= names.len() { return Ok(()); }
    let first = names.len() - defaults.len();
    if supplied < first { return Err(refuse(at, "missing a type argument without a default")); }
    let mut scope: BTreeMap<_, _> = names.iter().cloned().zip(args[start..].iter().cloned()).collect();
    if let Some(ty) = receiver { scope.insert("Self".into(), ty.clone()); }
    for default in &defaults[supplied - first..] {
        let value = for_type(default, &scope);
        scope.insert(names[args.len() - start].clone(), value.clone());
        args.push(value);
    }
    Ok(())
}

pub(super) fn data(program: &mut a::Program) -> Result<(), Diagnostic> {
    if !program.data_bounds.iter().any(|d| !d.type_defaults.is_empty()) { return Ok(()); }
    let mut written = Written::default();
    for data in program.data_bounds.iter().filter(|d| !d.type_defaults.is_empty()) {
        validate(&data.parameters, &data.type_defaults, &data.span)?;
        written.defaults.insert(data.name.clone(), (data.parameters.clone(), data.type_defaults.clone()));
    }
    for data in &mut program.data_bounds {
        for ty in &mut data.type_defaults { written.read(ty, &data.span)?; }
        for (ty, _) in &mut data.predicates { written.read(ty, &data.span)?; }
    }
    // Erase a defaults-only entry after application. A where clause
    // on Event<T> still constrains formation even if T has no bounds.
    program.data_bounds.retain(|d| !d.predicates.is_empty() || d.bounds.iter().any(|bs| !bs.is_empty()));
    for decl in &mut program.declarations {
        match decl {
            a::Declaration::Record { fields, span, .. } => for (_, ty) in fields { written.read(ty, span)?; },
            a::Declaration::Sum { variants, span, .. } => for ty in variants.iter_mut().filter_map(|(_, ty)| ty.as_mut()) { written.read(ty, span)?; },
            a::Declaration::Alias { ty, .. } => written.read(ty, &(0..0))?,
            a::Declaration::Function(f) => written.function(f)?,
            a::Declaration::Impl { target, trait_arguments, methods, outputs, predicates, span, .. } => {
                written.read(target, span)?;
                for (ty, _) in predicates { written.read(ty, span)?; }
                for argument in trait_arguments { written.read(argument, span)?; }
                for (_, ty, at) in outputs { written.read(ty, at)?; }
                for (method, _) in methods { written.function(method)?; }
            }
            a::Declaration::Trait { methods, outputs, type_defaults, span, .. } => {
                for (method, _) in methods { written.function(method)?; }
                for ty in type_defaults { written.read(ty, span)?; }
                for item in outputs { if let Some(ty) = &mut item.default { written.read(ty, span)?; } }
            }
            _ => {}
        }
    }
    Ok(())
}
