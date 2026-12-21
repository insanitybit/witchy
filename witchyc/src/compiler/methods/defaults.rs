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

// These serialized heads are produced by the parser for value reads
// and interval predicates. Use the same default application as in a
// qualified type, including the receiver for a default of Self.
impl Written {
    fn qualified_head(&self, receiver: &a::Type, text: &str, at: &Range<usize>) -> Result<String, Diagnostic> {
        let mut path = a::Type::Named("#as:".into(), vec![receiver.clone(), crate::parser::parse_type(text)?]);
        self.read(&mut path, at)?;
        let a::Type::Named(_, parts) = path else { unreachable!() };
        Ok(parts[1].render())
    }

    fn inputs(&self, list: &mut [String], at: &Range<usize>) -> Result<(), Diagnostic> {
        if self.defaults.is_empty() { return Ok(()); }
        for text in list {
            if let Some(clause) = text.strip_prefix('.') {
                if let Some((item, required)) = clause.split_once(": ") {
                    let mut bs = required.split(crate::parser::WHERE_BETWEEN).map(str::to_owned).collect::<Vec<_>>();
                    self.inputs(&mut bs, at)?;
                    *text = format!(".{item}: {}", bs.join(crate::parser::WHERE_BETWEEN));
                } else if let Some((item, value)) = clause.split_once(" = ") {
                    let mut ty = crate::parser::parse_type(value)?;
                    self.read(&mut ty, at)?;
                    *text = format!(".{item} = {}", ty.render());
                }
                continue;
            }
            if !text.contains('<') || text.starts_with('#') { continue; }
            let (name, mut args, bindings) = crate::parser::parse_bound(text)?;
            args.extend(bindings.into_iter().map(|(n, t)| a::Type::Named(format!("={n}"), vec![t])));
            for arg in &mut args { self.read(arg, at)?; }
            *text = a::Type::Named(name, args).render();
        }
        Ok(())
    }

    pub(super) fn clauses(&self, clauses: &mut [(a::Type, Vec<String>)], at: &Range<usize>) -> Result<(), Diagnostic> {
        for (ty, bounds) in clauses {
            self.read(ty, at)?;
            if let [spec] = bounds.as_mut_slice() && spec.starts_with("#test:") {
                if let Some(head) = spec.splitn(6, ':').nth(5) {
                    let applied = self.qualified_head(ty, head, at)?;
                    spec.truncate(spec.len() - head.len());
                    spec.push_str(&applied);
                }
            } else { self.inputs(bounds, at)?; }
        }
        Ok(())
    }

    fn value(&self, expr: &mut a::Expr) -> Result<(), Diagnostic> {
        let a::Expression::Field(base, field) = &mut expr.kind else { return Ok(()) };
        let Some(from) = field.strip_prefix("#from#") else { return Ok(()) };
        let a::Expression::Name(n) = &base.kind else { return Ok(()) };
        let Some((head, _)) = from.rsplit_once("#const#").or_else(|| from.rsplit_once('#')) else { return Ok(()) };
        let receiver = a::Type::Named(n.clone(), vec![]);
        let applied = self.qualified_head(&receiver, head, &expr.span)?;
        if applied != head { field.replace_range(6..6 + head.len(), &applied); }
        Ok(())
    }

    fn declaration(&self, f: &mut a::Function, qualified: bool) -> Result<(), Diagnostic> {
        for bounds in &mut f.bounds { self.inputs(bounds, &f.span)?; }
        if qualified {
            let mut status = Ok(());
            let mut visit = |expr: &mut a::Expr| {
                if status.is_ok() { status = self.value(expr); }
                false
            };
            f.clauses(&mut |e, _| e.visit_mut(&mut visit));
            for statement in &mut f.body { statement.visit_exprs_mut(&mut visit); }
            status?;
            super::projections::repetitions(&mut f.body, &mut |t| self.read(t, &f.span))?;
        }
        self.function(f)
    }
}

pub(super) fn data(program: &mut a::Program) -> Result<(), Diagnostic> {
    let qualified = program.type_uses.iter().any(|(n, _)| n == "#qualified");
    if !qualified && !program.data_bounds.iter().any(|d| !d.type_defaults.is_empty()) { return Ok(()); }
    let mut written = Written::default();
    if qualified {
        for d in &program.declarations {
            if let a::Declaration::Trait { name, generics, type_defaults, span, .. } = d
                && !type_defaults.is_empty() {
                validate(generics, type_defaults, span)?;
                written.heads.insert(name.clone(), (generics.clone(), type_defaults.clone()));
            }
        }
    }
    for data in program.data_bounds.iter().filter(|d| !d.type_defaults.is_empty()) {
        validate(&data.parameters, &data.type_defaults, &data.span)?;
        written.defaults.insert(data.name.clone(), (data.parameters.clone(), data.type_defaults.clone()));
    }
    if written.heads.is_empty() && written.defaults.is_empty() { return Ok(()); }
    for data in &mut program.data_bounds {
        for bs in &mut data.bounds { written.inputs(bs, &data.span)?; }
        for ty in &mut data.type_defaults { written.read(ty, &data.span)?; }
        written.clauses(&mut data.predicates, &data.span)?;
    }
    // Erase a defaults-only entry after application. A where clause
    // on Event<T> still constrains formation even if T has no bounds.
    program.data_bounds.retain(|d| !d.predicates.is_empty() || d.bounds.iter().any(|bs| !bs.is_empty()));
    for decl in &mut program.declarations {
        match decl {
            a::Declaration::Record { fields, span, .. } => for (_, ty) in fields { written.read(ty, span)?; },
            a::Declaration::Sum { variants, span, .. } => for ty in variants.iter_mut().filter_map(|(_, ty)| ty.as_mut()) { written.read(ty, span)?; },
            a::Declaration::Alias { ty, .. } => written.read(ty, &(0..0))?,
            a::Declaration::Function(f) => written.declaration(f, qualified)?,
            a::Declaration::Impl { target, trait_arguments, methods, outputs, predicates, bounds, span, .. } => {
                for bs in bounds { written.inputs(bs, span)?; }
                written.read(target, span)?;
                written.clauses(predicates, span)?;
                for argument in trait_arguments { written.read(argument, span)?; }
                for (_, ty, at) in outputs { written.read(ty, at)?; }
                for (method, _) in methods { written.declaration(method, qualified)?; }
            }
            a::Declaration::Trait { methods, outputs, type_defaults, constraints, input_bounds, supers, span, .. } => {
                for bs in input_bounds { written.inputs(bs, span)?; }
                written.inputs(supers, span)?;
                written.clauses(constraints, span)?;
                for item in outputs.iter_mut() { written.inputs(&mut item.bounds, span)?; }
                for (method, _) in methods { written.declaration(method, qualified)?; }
                for ty in type_defaults { written.read(ty, span)?; }
                for item in outputs { if let Some(ty) = &mut item.default { written.read(ty, span)?; } }
            }
            _ => {}
        }
    }
    Ok(())
}
