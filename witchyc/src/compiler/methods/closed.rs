//! For (Packet as Layout<Bool>).Item, create a bounded alias
//! Read<R: Any + Layout<Bool>> = (R as Layout<Bool>).Item in the
//! referring module and use Read<Packet>. A family passes its binders
//! as further arguments. Share only the template. Each application
//! must establish all of its obligations before the alias expands.
use super::{a::{self, Declaration as D, FamilyKind, Type as T}, Diagnostic, defaults, projections};
use std::{collections::BTreeMap, ops::Range};

struct Alias {
    module: u32,
    data: a::DataBounds,
    lifetimes: Vec<String>,
    body: T,
}

#[derive(Default)]
struct Reads {
    aliases: Vec<Alias>,
    index: BTreeMap<(u32, String), usize>,
    members: BTreeMap<String, BTreeMap<String, (usize, Vec<FamilyKind>)>>,
}

impl Reads {
    fn term(&mut self, ty: &mut T, outer: &[String], inner: &[String], file: u32, at: &Range<usize>)
        -> Result<(), Diagnostic> {
        let mut visit = |t: &mut T| self.term(t, outer, inner, file, at);
        match ty {
            T::Named(_, args) => for t in args { visit(t)?; },
            T::Borrow { inner, .. } | T::Slice(inner) | T::Array { element: inner, .. } => visit(inner)?,
            T::Record(fields) => for (_, t) in fields { visit(t)?; },
            T::Union(tags) => for t in tags.iter_mut().filter_map(|(_, t)| t.as_mut()) { visit(t)?; },
            T::Unit | T::Lifetime(_) => {}
        }
        let T::Named(n, args) = ty else { return Ok(()) };
        let Some(item) = n.strip_prefix("#as:").filter(|item| !item.starts_with('#')) else { return Ok(()) };
        let [receiver, head, applied @ ..] = args.as_mut_slice() else { return Ok(()) };
        let T::Named(trait_name, _) = &*head else { return Ok(()) };
        // The receiver and trait inputs must be determined independently
        // of the surrounding generics. Family arguments remain at the use.
        let local = |s: &str| s == "Self" || s.contains('.') || outer.iter().chain(inner).any(|g| g == s);
        if defaults::mentions(receiver, &local) || defaults::mentions(head, &local)
            || head.names_lifetime() { return Ok(()); }
        let Some((count, params)) = self.members.get(trait_name).and_then(|m| m.get(item))
            else { return Err(super::missing_projection(ty, at)); };
        if *count > 1 && params.is_empty() {
            return Err(super::refuse(at, "a concrete lending read supports one lifetime origin"));
        }
        let given = applied.iter().take_while(|t| matches!(t, T::Lifetime(_))).count();
        if given != *count || applied.len() != given + params.len() {
            let needed = match (*count, params.len()) {
                (0, 0) => "no arguments".to_string(),
                (0, 1) => "one argument".to_string(),
                (0, n) => format!("{n} arguments"),
                (1, 0) => "one lifetime".to_string(),
                (1, 1) => "one lifetime and one other argument".to_string(),
                (1, n) => format!("one lifetime and {n} other arguments"),
                (l, n) => format!("{l} lifetimes and {n} other arguments"),
            };
            return Err(super::refused(at, format!("associated type `{trait_name}.{item}` takes {needed}")));
        }
        if given == 0 && applied.iter().any(|t| t.names_lifetime() || matches!(t, T::Borrow { .. })) {
            return Err(super::refuse(at, "a borrowed family argument needs a lifetime origin"));
        }
        let mut actual = Vec::with_capacity(1 + applied.len());
        let mut lifetimes = Vec::new();
        for (i, arg) in applied[..given].iter_mut().enumerate() {
            let life = format!("'#read{i}");
            actual.push(std::mem::replace(arg, T::Lifetime(life.clone())));
            lifetimes.push(life);
        }
        let slot = "Read#Receiver".to_owned();
        actual.push(std::mem::replace(receiver, T::Named(slot.clone(), vec![])));
        let mut parameters = vec![slot];
        let mut any = vec![true];
        let mut bounds = vec![vec![head.render()]];
        for (i, (arg, kind)) in applied[given..].iter_mut().zip(params).enumerate() {
            let name = format!("Read#Arg{i}");
            actual.push(std::mem::replace(arg, T::Named(name.clone(), vec![])));
            parameters.push(name);
            any.push(*kind != FamilyKind::Copy);
            bounds.push(kind.bounds());
        }
        let key = (file, ty.render());
        if let Some(&i) = self.index.get(&key) && self.aliases[i].body == *ty {
            *ty = T::Named(self.aliases[i].data.name.clone(), actual);
            return Ok(());
        }
        self.index.insert(key, self.aliases.len());
        let name = format!("#Read#{}", self.aliases.len());
        let data = a::DataBounds {
            name: name.clone(), arity: parameters.len(), parameters, bounds, any,
            span: at.clone(), type_defaults: vec![], projections: vec![], predicates: vec![],
        };
        let body = std::mem::replace(ty, T::Named(name, actual));
        self.aliases.push(Alias { module: file, data, body, lifetimes });
        Ok(())
    }

    fn function(&mut self, f: &mut a::Function, outer: &[String]) -> Result<(), Diagnostic> {
        let mut read = |ty: &mut T| self.term(ty, outer, &f.generics, f.module, &f.span);
        for (_, ty) in &mut f.parameters { read(ty)?; }
        read(&mut f.result)?;
        for (subject, _) in &mut f.predicates { read(subject)?; }
        projections::annotations(&mut f.body, &mut read)
    }
}

pub(super) fn prepare(program: &mut a::Program) -> Result<(), Diagnostic> {
    if !program.type_uses.iter().any(|(n, _)| n == "#qualified") { return Ok(()); }
    let mut reads = Reads::default();
    for d in &program.declarations {
        if let D::Trait { name, outputs, .. } = d && !outputs.is_empty() {
            let items = reads.members.entry(name.clone()).or_default();
            for o in outputs {
                items.insert(o.name.clone(), (o.lifetimes.len(), o.parameters.iter().map(|(_, k)| *k).collect()));
            }
        }
    }
    let module = |at: &Range<usize>| program.starts.partition_point(|&s| s <= at.start).saturating_sub(1) as u32;
    for d in &mut program.declarations {
        match d {
            D::Function(f) => reads.function(f, &[])?,
            D::Trait { generics, methods, outputs, type_defaults, span, .. } => {
                for (f, _) in methods { reads.function(f, generics)?; }
                for term in type_defaults { reads.term(term, generics, &[], module(span), span)?; }
                for out in outputs {
                    if out.parameters.is_empty() && let Some(t) = &mut out.default {
                        reads.term(t, generics, &[], module(span), span)?;
                    }
                }
            }
            D::Impl { generics, methods, outputs, trait_arguments, span, .. } => {
                for (f, _) in methods { reads.function(f, generics)?; }
                for t in trait_arguments { reads.term(t, generics, &[], module(span), span)?; }
                for (_, t, at) in outputs {
                    if !matches!(t, T::Named(n, _) if n == "#Family") {
                        reads.term(t, generics, &[], module(at), at)?;
                    }
                }
            }
            D::Record { module, fields, generics, span, .. } =>
                for (_, t) in fields { reads.term(t, generics, &[], *module, span)?; },
            D::Sum { module, variants, generics, span, .. } =>
                for t in variants.iter_mut().filter_map(|(_, t)| t.as_mut()) {
                    reads.term(t, generics, &[], *module, span)?;
                },
            D::Alias { name, generics, ty, .. } => {
                let Some(&(file, start)) = program.type_homes.get(name) else { continue };
                reads.term(ty, generics, &[], file, &(start..start))?;
            }
            _ => {}
        }
    }
    for d in &mut program.data_bounds {
        for t in &mut d.type_defaults { reads.term(t, &d.parameters, &[], module(&d.span), &d.span)?; }
    }
    for d in &mut program.default_scopes {
        for t in &mut d.terms { reads.term(t, &d.names, &[], module(&d.span), &d.span)?; }
    }
    for Alias { module, data, body, lifetimes } in reads.aliases {
        let name = data.name.clone();
        program.type_homes.insert(name.clone(), (module, data.span.start));
        program.declarations.push(D::Alias { name, generics: data.parameters.clone(), lifetimes, ty: body });
        program.data_bounds.push(data);
    }
    Ok(())
}
