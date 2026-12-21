//! A hint for reserving a nominal layout before checking callers.
//! Inspect written signatures and bindings only. Every producer,
//! including the source of this hint, must later return the same type.
use super::{super::for_type, a};
use a::{Declaration as D, Expression as E, Statement as S, Type as T};
use std::collections::BTreeMap;

pub(super) fn candidate(program: &a::Program, f: &a::Function, parameters: &[String], alias: &str) -> Option<T> {
    let mut shapes = Shapes { program, alias, inputs: &f.generics[..parameters.len()], locals: Vec::new(), fuel: 4096 };
    for (n, ty) in &f.parameters {
        shapes.locals.push((n, Some(ty), None));
    }
    let result = shapes.block(&f.body, true)?;
    let mut args = BTreeMap::new();
    for (n, formal) in f.generics.iter().zip(parameters) {
        args.insert(n.clone(), T::Named(formal.clone(), Vec::new()));
    }
    Some(for_type(&result, &args))
}

struct Shapes<'a> {
    program: &'a a::Program,
    alias: &'a str,
    inputs: &'a [String],
    // Look through an initializer only if it feeds a return. Use the
    // lexical environment *before* that binding when following it.
    locals: Vec<(&'a str, Option<&'a T>, Option<&'a a::Expr>)>,
    fuel: usize,
}

impl<'a> Shapes<'a> {
    fn block(&mut self, statements: &'a [S], tail: bool) -> Option<T> {
        let start = self.locals.len();
        for (i, s) in statements.iter().enumerate() {
            let last = tail && i + 1 == statements.len();
            let seed = match s {
                S::Return(Some(e), _) => self.value(e, self.locals.len(), 0),
                S::Expr(e) if last => self.value(e, self.locals.len(), 0),
                S::Bind { name, ty, value, .. } => {
                    self.locals.push((name, ty.as_ref(), Some(value)));
                    None
                }
                S::If { yes, no, .. } => self.block(yes, last).or_else(|| self.block(no, last)),
                S::Block(body) => self.block(body, last),
                S::Match { arms, .. } => {
                    for arm in arms {
                        let at = self.locals.len();
                        for n in arm.binding.iter().chain(&arm.open) {
                            self.locals.push((n, None, None));
                        }
                        let hint = self.block(&arm.body, last);
                        self.locals.truncate(at);
                        if hint.is_some() {
                            return hint;
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some(ty) = seed
                && !matches!(&ty, T::Named(n, _) if n == self.alias || n == "#OpaqueResult")
            {
                return Some(ty);
            }
        }
        self.locals.truncate(start);
        None
    }

    fn value(&mut self, e: &a::Expr, visible: usize, depth: usize) -> Option<T> {
        if depth >= 64 {
            return None;
        }
        self.fuel = self.fuel.checked_sub(1)?;
        match &e.kind {
            E::Name(n) => {
                let i = self.locals[..visible].iter().rposition(|(name, ..)| *name == n)?;
                let (_, hint, initializer) = self.locals[i];
                if let Some(ty) = hint {
                    return Some(ty.erased());
                }
                self.value(initializer?, i, depth + 1)
            }
            E::Labelled(_, inner) | E::Unary("move", inner) => self.value(inner, visible, depth + 1),
            E::Unary("*", inner) => {
                let T::Borrow { inner, .. } = self.value(inner, visible, depth + 1)? else {
                    return None;
                };
                Some(*inner)
            }
            E::Integer(_) => Some(T::Named("U64".into(), Vec::new())),
            E::Field(base, key) => {
                let mut base = self.value(base, visible, depth + 1)?;
                while let T::Borrow { inner, .. } = base {
                    base = *inner;
                }
                let T::Named(owner, args) = base else {
                    return None;
                };
                let (formal, ty) = self.program.declarations.iter().find_map(|d| {
                    let D::Record { name, generics, fields, .. } = d else {
                        return None;
                    };
                    if *name != owner || generics.len() != args.len() {
                        return None;
                    }
                    Some((generics, &fields.iter().find(|(n, _)| n == key)?.1))
                })?;
                let mut names = BTreeMap::new();
                names.extend(formal.iter().cloned().zip(args));
                self.apply(ty, &names)
            }
            E::Bool(_) => Some(T::Named("Bool".into(), Vec::new())),
            E::Unary(op @ ("&" | "&mut"), inner) => {
                Some(T::borrow(*op == "&mut", self.value(inner, visible, depth + 1)?))
            }
            E::Call(callee, actual) => {
                let E::Name(key) = &callee.kind else {
                    return None;
                };
                let head = super::super::bound_name(key);
                let mut supplied = BTreeMap::new();
                let (params, slots, output) = self.program.declarations.iter().find_map(|d| match d {
                    D::Record { name, generics, fields, .. } if name == head => Some((generics, fields, None)),
                    D::Function(f) if f.name == head && !f.required => {
                        Some((&f.generics, &f.parameters, Some(&f.result)))
                    }
                    _ => None,
                })?;
                if key != head {
                    let (_, args, _) = crate::parser::parse_bound(key).ok()?;
                    if args.len() != params.len() {
                        return None;
                    }
                    supplied.extend(params.iter().cloned().zip(args));
                }
                if !params.is_empty() && supplied.is_empty() {
                    for ((_, slot), value) in slots.iter().zip(actual) {
                        let mut formal = slot;
                        while let T::Borrow { inner, .. } = formal {
                            formal = inner;
                        }
                        let T::Named(p, args) = formal else {
                            continue;
                        };
                        if !args.is_empty() || !params.contains(p) || supplied.contains_key(p) {
                            continue;
                        }
                        let Some(mut ty) = self.value(value, visible, depth + 1) else { continue };
                        let mut pattern = slot;
                        while let (T::Borrow { inner, .. }, T::Borrow { inner: got, .. }) = (pattern, &ty) {
                            pattern = inner;
                            ty = (**got).clone();
                        }
                        supplied.insert(p.clone(), ty);
                    }
                }
                if let Some(result) = output {
                    if supplied.len() != params.len() {
                        return None;
                    }
                    return self.apply(result, &supplied);
                }
                let mut args = Vec::new();
                for (i, p) in params.iter().enumerate() {
                    let arg = if let Some(ty) = supplied.remove(p) {
                        ty
                    } else if params.len() == self.inputs.len() {
                        T::Named(self.inputs[i].clone(), Vec::new())
                    } else {
                        return None;
                    };
                    args.push(arg);
                }
                Some(T::Named(head.to_string(), args))
            }
            _ => None,
        }
    }

    fn apply(&mut self, ty: &T, names: &BTreeMap<String, T>) -> Option<T> {
        // A series of calls returning Pair<T, T> can expand even
        // a short string of bindings exponentially. Charge substitutions
        // before copying. An explicit local type bypasses this search.
        fits(ty, Some(names), &mut self.fuel, 0)?;
        Some(for_type(&ty.erased(), names))
    }
}

fn fits(ty: &T, names: Option<&BTreeMap<String, T>>, fuel: &mut usize, depth: usize) -> Option<()> {
    if depth >= 64 {
        return None;
    }
    *fuel = fuel.checked_sub(1)?;
    match ty {
        T::Named(n, args) => {
            if args.iter().all(|t| matches!(t, T::Lifetime(_)))
                && let Some(actual) = names.and_then(|m| m.get(n))
            {
                return fits(actual, None, fuel, depth + 1);
            }
            for t in args {
                fits(t, names, fuel, depth + 1)?;
            }
        }
        T::Array { element: t, .. } | T::Borrow { inner: t, .. } | T::Slice(t) => fits(t, names, fuel, depth + 1)?,
        T::Record(fields) => {
            for (_, t) in fields {
                fits(t, names, fuel, depth + 1)?;
            }
        }
        T::Union(tags) => {
            for (_, t) in tags {
                if let Some(t) = t {
                    fits(t, names, fuel, depth + 1)?;
                }
            }
        }
        T::Unit | T::Lifetime(_) => {}
    }
    Some(())
}
