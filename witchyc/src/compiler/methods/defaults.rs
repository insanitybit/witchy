//! Trailing arguments are completed before comparing heads or reading fields.
//! Each default sees only earlier slots and, for a trait, its receiver.
use super::{a, for_type, refuse, refused, BTreeMap, Diagnostic, Written};
use std::ops::Range;

#[derive(Clone)]
pub(super) struct Inputs {
    pub regions: Vec<String>,
    pub names: Vec<String>,
    pub values: Vec<a::Type>,
}

// Const defaults are literal witnesses or references to earlier
// const inputs. Check those in the declaring scope before handing
// the type defaults to the layout checker. The full default list
// remains on the trait signature used for selection.
pub(super) fn trait_types(names: &[String], bounds: &[Vec<String>], mut terms: Vec<a::Type>,
    at: &Range<usize>) -> Result<Vec<a::Type>, Diagnostic> {
    use crate::parser::const_generics::scalar_bound;
    if terms.is_empty() { return Ok(terms); }
    if terms.len() > names.len() || bounds.len() != names.len() {
        return Err(refuse(at, "trait defaults require matching input declarations"));
    }
    let first = names.len() - terms.len();
    let mut end = terms.len();
    for (i, term) in terms.iter().enumerate().rev() {
        let Some(expected) = scalar_bound(&bounds[first + i]) else { break };
        let given = match term {
            a::Type::Named(n, args) if args.is_empty() => {
                if let Some(key) = n.strip_prefix("Witchy#") {
                    crate::compiler::semantic_types::Constant::read(key, 0, crate::compiler::impls::IMPL)
                        .ok().map(|v| v.kind())
                } else {
                    names[..first + i].iter().position(|p| p == n).and_then(|slot| scalar_bound(&bounds[slot]))
                }
            }
            _ => None,
        };
        if given != Some(expected) {
            return Err(refused(at, format!("the const default for `{}` needs {expected}", names[first + i])));
        }
        end = i;
    }
    terms.truncate(end);
    Ok(terms)
}

pub(super) fn remember(scopes: &mut Vec<a::DefaultScope>, names: &[String], mut terms: Vec<a::Type>, receiver: bool, at: &Range<usize>) {
    // Defaults depending on a supertrait have their own bounded
    // declaration, checked with that evidence by check_templates.
    if receiver { terms.retain(|t| !matches!(t, a::Type::Named(n, _) if n.starts_with("#Default#trait#"))); }
    if terms.is_empty() { return; }
    let mut names = names.to_vec();
    if receiver { names.push("Self".into()); }
    scopes.push(a::DefaultScope { names, terms, span: at.clone() });
}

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
    apply(&[], names, defaults, args, receiver, at)
}

pub(super) fn apply(regions: &[String], names: &[String], defaults: &[a::Type], args: &mut Vec<a::Type>, receiver: Option<&a::Type>, at: &Range<usize>) -> Result<(), Diagnostic> {
    if defaults.is_empty() { return Ok(()); }
    let start = args.iter().take_while(|t| matches!(t, a::Type::Lifetime(_))).count();
    let supplied = args.len() - start;
    if supplied >= names.len() { return Ok(()); }
    let first = names.len() - defaults.len();
    if supplied < first { return Err(refuse(at, "missing a type argument without a default")); }
    let mut scope: BTreeMap<_, _> = names.iter().cloned().zip(args[start..].iter().cloned()).collect();
    // This is simultaneous with the type substitution. A lifetime
    // in an earlier supplied type belongs to the caller, even when
    // it has the same spelling as one declared on the record.
    for (i, name) in regions.iter().enumerate() {
        let actual = args[..start].get(i).cloned().unwrap_or_else(|| a::Type::Lifetime("'_".into()));
        scope.insert(name.clone(), actual);
    }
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
        let a::Expression::Name(n) = &mut base.kind else { return Ok(()) };
        let Some((head, _)) = from.rsplit_once("#const#").or_else(|| from.rsplit_once('#')) else { return Ok(()) };
        let mut receiver = crate::parser::parse_type(n)?;
        self.read(&mut receiver, &expr.span)?;
        *n = receiver.render();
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

pub(super) fn mentions(ty: &a::Type, predicate: &impl Fn(&str) -> bool) -> bool {
    let child = |t| mentions(t, predicate);
    match ty {
        a::Type::Named(n, args) => predicate(n) || args.iter().any(child),
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => child(inner),
        a::Type::Record(fields) => fields.iter().any(|(_, t)| child(t)),
        a::Type::Union(tags) => tags.iter().any(|(_, t)| t.as_ref().is_some_and(child)),
        a::Type::Lifetime(_) | a::Type::Unit => false,
    }
}

fn inherited(ty: &a::Type) -> bool {
    matches!(ty, a::Type::Named(n, _) if n.starts_with("#Default#trait#"))
}

pub(super) fn uses_parent(ty: &a::Type) -> bool {
    mentions(ty, &|n| n.starts_with("#Default#parent#"))
}

// Keep a reference to an inherited item in the scope of the
// supertrait that declares it. The same template is applied to Self
// in the signature and to the concrete receiver in the impl.
fn parent_items(ty: &mut a::Type, owner: &str, own: &[a::AssociatedType],
    capture: &mut dyn FnMut(&mut a::Type)) {
    let visit = |t, f: &mut dyn FnMut(&mut a::Type)| parent_items(t, owner, own, f);
    match ty {
        a::Type::Named(n, args) if args.is_empty() && n.strip_prefix("Self.").is_some_and(|path|
            !path.starts_with('#') && !own.iter().any(|o| Some(o.name.as_str()) == path.split('.').next())) => capture(ty),
        a::Type::Named(n, args) if n.starts_with("#as:") && matches!(args.as_slice(),
            [a::Type::Named(root, xs), a::Type::Named(head, _)] if root == "Self" && xs.is_empty() && head != owner) => capture(ty),
        a::Type::Named(_, args) => for arg in args { visit(arg, capture); },
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => visit(inner, capture),
        a::Type::Record(fields) => for (_, t) in fields { visit(t, capture); },
        a::Type::Union(tags) => for (_, t) in tags { if let Some(t) = t { visit(t, capture); } },
        a::Type::Lifetime(_) | a::Type::Unit => {}
    }
}

// Render qualified alternatives with source-spellable heads. Internal
// uses of render must still preserve the complete argument list.
pub(super) fn shown(ty: &a::Type) -> String {
    if let a::Type::Named(n, args) = ty {
        if n.starts_with("#as:") && let [receiver, head] = args.as_slice() {
            return format!("({} as {}).{}", receiver.render(), shown(head), &n[4..]);
        }
        if let Some(i) = args.iter().position(inherited) {
            return a::Type::Named(n.clone(), args[..i].to_vec()).render();
        }
    }
    ty.render()
}

// A supertrait that uses only the preceding inputs is available before
// this input is fixed. The trait being selected cannot supply its own
// evidence here. Leave a bare Self as a direct substitution.
fn receivers(program: &mut a::Program) -> Result<(), Diagnostic> {
    let mut extra = Vec::new();
    for d in &mut program.declarations {
        let a::Declaration::Trait { name: owner, generics, input_bounds, type_defaults, supers, outputs, methods, span, .. } = d else { continue };
        if type_defaults.is_empty() && supers.is_empty() { continue; }
        validate(generics, type_defaults, span)?;
        let mut capture = |term: &mut a::Type, name: String, before: usize, premises: Vec<String>| {
            let mut parameters = vec!["Self".to_owned()];
            parameters.extend_from_slice(&generics[..before]);
            let mut bounds = vec![premises];
            bounds.extend_from_slice(&input_bounds[..before]);
            let args = parameters.iter().map(|p| a::Type::Named(p.clone(), vec![])).collect();
            let ty = std::mem::replace(term, a::Type::Named(name.clone(), args));
            if let Some(&home) = program.type_homes.get(owner) { program.type_homes.insert(name.clone(), home); }
            extra.push(a::Declaration::Alias {
                name: name.clone(), generics: parameters.clone(), lifetimes: vec![], ty,
            });
            let mut any = vec![false; parameters.len()];
            any[0] = true;
            program.data_bounds.push(a::DataBounds {
                name, arity: parameters.len(), parameters, bounds, any,
                span: span.clone(), type_defaults: vec![], predicates: vec![], projections: vec![],
            });
        };
        let first = generics.len() - type_defaults.len();
        for (i, term) in type_defaults.iter_mut().enumerate() {
            if matches!(term, a::Type::Named(n, args) if n == "Self" && args.is_empty())
                || !mentions(term, &|n| n == "Self" || n.starts_with("Self.")) { continue; }
            // Removing the current trait from the available premises
            // must not silently disambiguate an unqualified projection.
            for output in outputs.iter() {
                if mentions(term, &|n| n.strip_prefix("Self.").and_then(|p| p.split('.').next()) == Some(output.name.as_str())) {
                    return Err(refused(span, format!("an input of `{owner}` cannot depend on its own `Self.{}`. Qualify a supertrait to use its output", output.name)));
                }
            }
            let before = first + i;
            let mut premises = Vec::new();
            for parent in supers.iter() {
                let ty = crate::parser::parse_type(parent)?;
                if !mentions(&ty, &|n| generics[before..].iter().any(|g| n.split('.').next() == Some(g.as_str()))) {
                    premises.push(parent.clone());
                }
            }
            if premises.is_empty() { continue; }
            capture(term, format!("#Default#trait#{before}#{owner}"), before, premises);
        }
        if supers.is_empty() { continue; }
        let mut index = 0;
        for (method, _) in methods {
            for ty in method.parameters.iter_mut().map(|(_, ty)| ty).chain([&mut method.result]) {
                parent_items(ty, owner, outputs, &mut |term| {
                    capture(term, format!("#Default#parent#{index}#{owner}"), generics.len(), supers.clone());
                    index += 1;
                });
            }
        }
    }
    program.declarations.extend(extra);
    Ok(())
}

// A projected default is a type expression in the scope of the
// earlier parameters. Expanding S.Item to One.Item before selection
// loses the bound that identifies Item. Use a private transparent
// alias so ordinary formation selects the equation for One and
// preserves the projection for a caller with a rigid input.
fn projected(program: &mut a::Program, written: &mut Written) -> Result<(), Diagnostic> {
    // A default may refer back to itself through a different default.
    // Check for cycles before an alias can hide any projected term.
    let mut projected = Vec::new();
    for d in &program.data_bounds {
        for (i, term) in d.type_defaults.iter().enumerate() {
            if !mentions(term, &|n| n.contains('.') || n.starts_with("#as:")) { continue; }
            written.read(&mut term.clone(), &d.span)?;
            projected.push((d, i, term));
        }
    }
    let mut extra = Vec::new();
    for (d, i, term) in projected {
        let Some(inputs) = written.defaults.get_mut(&d.name) else { continue };
        let arity = d.arity - d.type_defaults.len() + i;
        let name = format!("#Default#{arity}#{}", d.name);
        let parameters = d.parameters[..arity].to_vec();
        let mut captured = Vec::new();
        term.lifetimes_written(&mut captured);
        let lifetimes: Vec<_> = inputs.regions.iter().filter(|l| captured.contains(l)).cloned().collect();
        let args = lifetimes.iter().cloned().map(a::Type::Lifetime)
            .chain(parameters.iter().map(|p| a::Type::Named(p.clone(), vec![]))).collect();
        inputs.values[i] = a::Type::Named(name.clone(), args);
        if let Some(&home) = program.type_homes.get(&d.name) {
            program.type_homes.insert(name.clone(), home);
        }
        program.declarations.push(a::Declaration::Alias {
            name: name.clone(), generics: parameters.clone(), lifetimes, ty: term.clone(),
        });
        extra.push(a::DataBounds {
            name, arity, parameters, bounds: d.bounds[..arity].to_vec(), any: d.any[..arity].to_vec(),
            span: d.span.clone(), type_defaults: vec![], predicates: vec![], projections: vec![],
        });
    }
    program.data_bounds.extend(extra);
    Ok(())
}

pub(super) fn data_arguments(program: &a::Program, written: &mut Written) -> Result<(), Diagnostic> {
    for data in program.data_bounds.iter().filter(|d| !d.type_defaults.is_empty()) {
        validate(&data.parameters, &data.type_defaults, &data.span)?;
        let regions = if data.type_defaults.iter().any(a::Type::names_lifetime) {
            program.declarations.iter().find_map(|d| match d {
                a::Declaration::Record { name, lifetimes, .. } | a::Declaration::Sum { name, lifetimes, .. }
                | a::Declaration::Alias { name, lifetimes, .. } if name == &data.name => Some(lifetimes.clone()),
                _ => None,
            }).unwrap_or_default()
        } else { vec![] };
        written.defaults.insert(data.name.clone(), Inputs { regions, names: data.parameters.clone(), values: data.type_defaults.clone() });
    }
    Ok(())
}

pub(super) fn data(program: &mut a::Program) -> Result<(), Diagnostic> {
    receivers(program)?;
    let qualified = program.type_uses.iter().any(|(n, _)| n == "#qualified");
    if !qualified && !program.data_bounds.iter().any(|d| !d.type_defaults.is_empty()) { return Ok(()); }
    let mut written = Written::default();
    if qualified {
        for d in &program.declarations {
            if let a::Declaration::Trait { name, generics, type_defaults, span, .. } = d
                && !type_defaults.is_empty() {
                validate(generics, type_defaults, span)?;
                written.heads.insert(name.clone(), Inputs { regions: vec![], names: generics.clone(), values: type_defaults.clone() });
            }
        }
    }
    data_arguments(program, &mut written)?;
    if written.heads.is_empty() && written.defaults.is_empty() { return Ok(()); }
    if !written.defaults.is_empty() { projected(program, &mut written)?; }
    for view in &mut program.view_uses {
        for argument in &mut view.arguments { written.read(argument, &view.span)?; }
    }
    for data in &mut program.data_bounds {
        for bs in &mut data.bounds { written.inputs(bs, &data.span)?; }
        for ty in &mut data.type_defaults { written.read(ty, &data.span)?; }
        written.clauses(&mut data.predicates, &data.span)?;
    }
    // Erase a defaults-only entry after application. A where clause
    // on Event<T> still constrains formation even if T has no bounds.
    program.data_bounds.retain_mut(|d| {
        if !d.predicates.is_empty() || d.bounds.iter().any(|bs| !bs.is_empty()) { return true; }
        remember(&mut program.default_scopes, &d.parameters, std::mem::take(&mut d.type_defaults), false, &d.span);
        false
    });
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
