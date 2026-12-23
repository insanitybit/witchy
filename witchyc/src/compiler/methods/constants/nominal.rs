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
    implicit: BTreeMap<String, String>,
    changed: bool,
}

pub(super) fn qualify(program: &mut a::Program) -> Result<(), Diagnostic> {
    let wanted: BTreeSet<_> = program.type_uses.iter().filter_map(|(s, _)|
        s.strip_prefix("#item#")?.split_once('.').map(|(_, key)| key)).collect();
    let mut items: BTreeMap<&str, Vec<(&str, bool)>> = BTreeMap::new();
    for d in &program.declarations {
        if let D::Trait { name, methods, outputs, .. } = d && !name.starts_with("Witchy#") {
            for output in outputs {
                if wanted.contains(output.name.as_str()) {
                    items.entry(name).or_default().push((&output.name, true));
                }
            }
            for (method, _) in methods {
                if let Some(item) = method.name.strip_prefix("#const#") {
                    items.entry(name).or_default().push((item, false));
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
        for &(item, output) in keys {
            let key = if output { format!("#item#{item}") } else { item.to_owned() };
            short.items.entry(key).or_default().entry(owner.clone()).or_default().push(Head {
                parameters: generics.clone(), pattern: pattern.clone(),
                application: Type::Named(name.clone(), trait_arguments.clone()),
            });
        }
    }
    if short.items.is_empty() { return Ok(()); }
    let annotations = !wanted.is_empty() || program.type_uses.iter().any(|(name, _)| name.starts_with("#extent#"));
    for d in &mut program.declarations {
        match d {
            D::Function(f) => short.function(f, &[], None, annotations)?,
            D::Trait { methods, generics, outputs, type_defaults, span, .. } => {
                for (f, _) in methods { short.function(f, generics, None, annotations)?; }
                if !wanted.is_empty() {
                    for t in type_defaults { short.annotations(t, generics, &[], None, span)?; }
                    for item in outputs {
                        if item.parameters.is_empty() && let Some(t) = &mut item.default {
                            short.annotations(t, generics, &[], None, span)?;
                        }
                    }
                }
            }
            D::Impl { methods, generics, target, trait_arguments, outputs, span, .. } => {
                // Within an impl, Self's reads already have a selected head.
                let own = match target { Type::Named(n, _) => Some(n.as_str()), _ => None };
                for (f, _) in methods { short.function(f, generics, own, annotations)?; }
                if !wanted.is_empty() {
                    for t in trait_arguments { short.annotations(t, generics, &[], own, span)?; }
                    for (_, t, at) in outputs {
                        if !matches!(t, Type::Named(n, _) if n == "#Family") {
                            short.annotations(t, generics, &[], own, at)?;
                        }
                    }
                }
            }
            D::Record { fields, generics, span, .. } if annotations => {
                for (_, t) in fields { short.annotations(t, generics, &[], None, span)?; }
            }
            D::Sum { variants, generics, span, .. } if annotations => {
                for (_, t) in variants { if let Some(t) = t { short.annotations(t, generics, &[], None, span)?; } }
            }
            D::Alias { name, ty, generics, .. } if annotations => {
                let start = program.type_homes.get(name).map_or(0, |&(_, start)| start);
                short.annotations(ty, generics, &[], None, &(start..start))?;
            }
            _ => {}
        }
    }
    if !wanted.is_empty() {
        for d in &mut program.data_bounds {
            for t in &mut d.type_defaults { short.annotations(t, &d.parameters, &[], None, &d.span)?; }
        }
    }
    if !short.implicit.is_empty() {
        // Keep one source location per occurrence, including type
        // aliases and uses in files imported only by a third module.
        let mut uses = Vec::new();
        for (path, at) in &program.type_uses {
            if let Some(name) = short.implicit.get(path) {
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
            let (kind, item) = item.strip_prefix("#item#").map_or(("constant", item), |i| ("type", i));
            let mut names = choices.iter().map(|head| format!("({root} as {}).{item}", head.render())).collect::<Vec<_>>();
            names.sort();
            return Err(refused(at, format!("ambiguous associated {kind}: write {}", names.join(" or "))));
        };
        self.changed = true;
        Ok(Some(one.clone()))
    }

    fn annotations(&mut self, ty: &mut Type, outer: &[String], inner: &[String], own: Option<&str>,
        at: &Range<usize>) -> Result<(), Diagnostic> {
        let mut pending = vec![ty];
        while let Some(t) = pending.pop() {
            match t {
                Type::Named(path, args) => {
                    if let Some((root, item)) = path.split_once(".#extent#") && own != Some(root)
                        && !outer.iter().chain(inner).any(|g| g == root) && let Some(head) = self.unique(root, item, at)? {
                        if let Type::Named(n, _) = &head {
                            self.implicit.insert(format!("#extent#{item}#{root}"), n.clone());
                        }
                        *args = vec![Type::Named(root.to_owned(), vec![]), head];
                        *path = format!("#as:#extent#{item}");
                    } else if let Some((root, item)) = path.split_once('.')
                        && own != Some(root) && root != "Self" && !item.starts_with('#')
                        && !outer.iter().chain(inner).any(|g| g == root)
                        && let Some(head) = self.unique(root, &format!("#item#{item}"), at)? {
                        if let Type::Named(n, _) = &head {
                            self.implicit.insert(format!("#item#{path}"), n.clone());
                        }
                        args.splice(0..0, [Type::Named(root.to_owned(), vec![]), head]);
                        *path = format!("#as:{item}");
                        pending.extend(&mut args[2..]);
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

    fn function(&mut self, f: &mut Function, outer: &[String], own: Option<&str>, annotations: bool) -> Result<(), Diagnostic> {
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
        if annotations {
            let mut read = |t: &mut Type| self.annotations(t, outer, &f.generics, own, &f.span);
            for (_, t) in &mut f.parameters { read(t)?; }
            read(&mut f.result)?;
            for (t, _) in &mut f.predicates { read(t)?; }
            super::super::projections::repetitions(&mut f.body, &mut read)?;
            super::super::projections::annotations(&mut f.body, &mut read)?;
        }
        Ok(())
    }
}
