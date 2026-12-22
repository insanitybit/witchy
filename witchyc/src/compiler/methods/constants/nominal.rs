//! Bare type names have no operand to determine a trait input. Expand
//! their shorthand before collecting demands, including in contracts
//! and array annotations. This pass supplies syntax only. Formation and
//! value checking still have to establish the qualified application.
use super::*;

use super::super::{Written, defaults, for_type, synonyms::Synonyms};

struct Head {
    parameters: Vec<String>,
    pattern: Vec<Type>,
    application: Type,
}

impl Head {
    // Only slots determined by the receiver can be used in a shorthand.
    // Match each occurrence, including fixed inputs and repeated names.
    // The ordinary checker still has to select and justify this impl.
    fn apply(&self, args: &[Type]) -> Option<Type> {
        if self.pattern.len() != args.len() { return None; }
        let mut map = BTreeMap::new();
        for (pattern, arg) in self.pattern.iter().zip(args) {
            if let Type::Named(n, xs) = pattern && xs.is_empty() && self.parameters.contains(n) {
                if map.insert(n.clone(), arg.clone()).is_some_and(|prior| prior != *arg) { return None; }
            } else if pattern != arg { return None; }
        }
        if map.len() != self.parameters.len() { return None; }
        Some(for_type(&self.application, &map))
    }
}

#[derive(Default)]
struct Names {
    // Item, then nominal owner. A blanket matches the entire receiver.
    items: BTreeMap<String, BTreeMap<String, Vec<Head>>>,
    aliases: Synonyms,
    defaults: Written,
    types: BTreeSet<String>,
    lengths: BTreeMap<String, String>,
    changed: bool,
}

pub(super) fn qualify(program: &mut a::Program) -> Result<(), Diagnostic> {
    let mut items: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for d in &program.declarations {
        if let D::Trait { name, methods, .. } = d && !name.starts_with("Witchy#") {
            for (method, _) in methods {
                if let Some(item) = method.name.strip_prefix("#const#") {
                    items.entry(name).or_default().push(item);
                }
            }
        }
    }
    if items.is_empty() { return Ok(()); }
    let mut short = Names { aliases: Synonyms::new(program), ..Names::default() };
    defaults::data_arguments(program, &mut short.defaults)?;
    for d in &program.declarations {
        if let D::Record { name, .. } | D::Sum { name, .. } | D::Alias { name, .. } = d {
            short.types.insert(name.clone());
        }
        let D::Impl { implements: Some(name), target, trait_arguments, generics, span, .. } = d else { continue };
        let Some(keys) = items.get(name.as_str()) else { continue };
        let Some(Type::Named(root, args)) = short.subject(target.clone(), span)? else { continue };
        let (owner, pattern) = if args.is_empty() && generics.contains(&root) {
            ("#".to_string(), vec![Type::Named(root, vec![])])
        } else { (root, args) };
        for &key in keys {
            short.items.entry(key.to_string()).or_default().entry(owner.clone()).or_default().push(Head {
                parameters: generics.clone(), pattern: pattern.clone(),
                application: Type::Named(name.clone(), trait_arguments.clone()),
            });
        }
    }
    if short.items.is_empty() { return Ok(()); }
    let layouts = program.type_uses.iter().any(|(name, _)| name.starts_with("#extent#"));
    for d in &mut program.declarations {
        match d {
            D::Function(f) => short.function(f, &[], None, layouts)?,
            D::Trait { methods, generics, .. } => {
                for (f, _) in methods { short.function(f, generics, None, layouts)?; }
            }
            D::Impl { methods, generics, target, .. } => {
                // Within an impl, Self's reads already have a selected head.
                let own = match target { Type::Named(n, _) => Some(n.as_str()), _ => None };
                for (f, _) in methods { short.function(f, generics, own, layouts)?; }
            }
            D::Record { fields, generics, span, .. } if layouts => {
                for (_, t) in fields { short.lengths(t, generics, &[], None, span)?; }
            }
            D::Sum { variants, generics, span, .. } if layouts => {
                for (_, t) in variants { if let Some(t) = t { short.lengths(t, generics, &[], None, span)?; } }
            }
            D::Alias { ty, generics, .. } if layouts => short.lengths(ty, generics, &[], None, &(0..0))?,
            _ => {}
        }
    }
    if !short.lengths.is_empty() {
        // Keep one source location per occurrence, including type
        // aliases and uses in files imported only by a third module.
        let mut uses = Vec::new();
        for (path, at) in &program.type_uses {
            if let Some(name) = short.lengths.get(path) {
                crate::parser::type_visibility(&program.private, &program.starts, name, at)?;
                uses.push((name.clone(), at.clone()));
            }
        }
        program.type_uses.extend(uses);
    }
    if short.changed { program.type_uses.push(("#qualified".into(), 0..0)); }
    Ok(())
}

impl Names {
    fn subject(&self, mut ty: Type, at: &Range<usize>) -> Result<Option<Type>, Diagnostic> {
        self.defaults.read(&mut ty, at)?;
        let Some(mut ty) = self.aliases.subject(&ty) else { return Ok(None) };
        // The target of a transparent alias may itself omit arguments.
        self.defaults.read(&mut ty, at)?;
        Ok(Some(ty))
    }

    fn unique(&mut self, root: &str, item: &str, at: &Range<usize>) -> Result<Option<Type>, Diagnostic> {
        let Some(heads) = self.items.get(item) else { return Ok(None) };
        if !(self.types.contains(root) || matches!(root, "Bool" | "Usize")
            || crate::compiler::scalar::Scalar::named(root).is_some() || heads.contains_key(root)) {
            return Ok(None);
        }
        let Some(subject) = self.subject(Type::Named(root.to_string(), vec![]), at)? else { return Ok(None) };
        let mut choices = Vec::new();
        if let Type::Named(owner, args) = &subject && let Some(found) = heads.get(owner) {
            choices.extend(found.iter().filter_map(|h| h.apply(args)));
        }
        if let Some(blankets) = heads.get("#") {
            choices.extend(blankets.iter().filter_map(|h| h.apply(std::slice::from_ref(&subject))));
        }
        if choices.is_empty() { return Ok(None); }
        let [one] = choices.as_slice() else {
            let mut names = choices.iter().map(|head| format!("({root} as {}).{item}", head.render())).collect::<Vec<_>>();
            names.sort();
            return Err(refused(at, format!("ambiguous associated constant: write {}", names.join(" or "))));
        };
        self.changed = true;
        Ok(Some(one.clone()))
    }

    fn lengths(&mut self, ty: &mut Type, outer: &[String], inner: &[String], own: Option<&str>,
        at: &Range<usize>) -> Result<(), Diagnostic> {
        let mut pending = vec![ty];
        while let Some(t) = pending.pop() {
            match t {
                Type::Named(path, args) => {
                    if let Some((root, item)) = path.split_once(".#extent#") && own != Some(root)
                        && !outer.iter().chain(inner).any(|g| g == root) && let Some(head) = self.unique(root, item, at)? {
                        if let Type::Named(n, _) = &head {
                            self.lengths.insert(format!("#extent#{item}#{root}"), n.clone());
                        }
                        *args = vec![Type::Named(root.to_owned(), vec![]), head];
                        *path = format!("#as:#extent#{item}");
                    } else { pending.extend(args); }
                }
                Type::Borrow { inner, .. } | Type::Slice(inner) | Type::Array { element: inner, .. } => pending.push(inner),
                Type::Record(fields) => pending.extend(fields.iter_mut().map(|(_, t)| t)),
                Type::Union(tags) => pending.extend(tags.iter_mut().filter_map(|(_, t)| t.as_mut())),
                _ => {}
            }
        }
        Ok(())
    }

    fn function(&mut self, f: &mut Function, outer: &[String], own: Option<&str>, layouts: bool) -> Result<(), Diagnostic> {
        let mut names: Vec<_> = f.parameters.iter().map(|(n, _)| n.clone()).collect();
        names.extend_from_slice(outer);
        names.extend_from_slice(&f.generics);
        let mut status = Ok(());
        let mut field = |e: &mut a::Expr, scope: &[String], binder: Option<&str>| {
            let E::Field(base, label) = &mut e.kind else { return false };
            let E::Name(n) = &base.kind else { return false };
            if own == Some(n) || binder == Some(n) || scope.contains(n) || status.is_err() { return false; }
            let key = label.strip_prefix("#static#").unwrap_or(label);
            if key.starts_with('#') { return false; }
            match self.unique(n, key, &e.span) {
                Ok(Some(head)) => {
                    let prefix = if label.starts_with("#static#") { "#static#" } else { "" };
                    *label = format!("{prefix}#from#{}#{key}", head.render());
                }
                Err(e) => status = Err(e),
                _ => {}
            }
            false
        };
        f.clauses(&mut |e, binder| e.visit_mut(&mut |node| field(node, &names, binder)));
        a::visit_scoped(&mut f.body, &mut names, &mut |e, scope| field(e, scope, None));
        status?;
        if layouts {
            let mut read = |t: &mut Type| self.lengths(t, outer, &f.generics, own, &f.span);
            for (_, t) in &mut f.parameters { read(t)?; }
            read(&mut f.result)?;
            for (t, _) in &mut f.predicates { read(t)?; }
            super::super::projections::repetitions(&mut f.body, &mut read)?;
            super::super::projections::annotations(&mut f.body, &mut read)?;
        }
        Ok(())
    }
}
