//! One declaration's equations. Missing equations leave rigid parameters
//! intact. Only a written equality can replace a projection by another type.
use super::{a, refuse, refused, BTreeMap, BTreeSet, Diagnostic};
use std::ops::Range;

#[derive(Clone)]
struct Choice {
    head: a::Type,
    value: a::Type,
    bound: bool,
}

#[derive(Default, Clone)]
pub(super) struct Written {
    pub(super) defaults: BTreeMap<String, (Vec<String>, Vec<a::Type>)>,
    choices: BTreeMap<String, Vec<Choice>>,
    // Self.Item inside an implementation is determined by that implementation.
    local: BTreeMap<String, a::Type>,
}

#[derive(Default)]
struct Expansion<'a> {
    active: Vec<&'a a::Type>,
    visits: usize,
}

impl Written {
    pub(super) fn add(&mut self, path: String, head: a::Type, value: a::Type, bound: bool) {
        self.choices.entry(path).or_default().push(Choice { head, value, bound });
    }

    pub(super) fn bind(&mut self, path: String, value: a::Type) {
        self.local.insert(path, value);
    }

    fn is_empty(&self) -> bool { self.local.is_empty() && self.choices.is_empty() && self.defaults.is_empty() }

    pub(super) fn read(&self, ty: &mut a::Type, at: &Range<usize>) -> Result<(), Diagnostic> {
        self.normalize(ty, at, &mut Expansion::default())
    }

    fn expand<'a>(&'a self, value: &'a a::Type, at: &Range<usize>, state: &mut Expansion<'a>) -> Result<a::Type, Diagnostic> {
        if state.active.iter().any(|v| std::ptr::eq(*v, value)) {
            return Err(refused(at, format!("cyclic associated type binding through `{}`", value.render())));
        }
        if state.active.len() >= 64 { return Err(refuse(at, "associated type binding depth exceeds 64")); }
        state.active.push(value);
        let mut result = value.clone();
        self.normalize(&mut result, at, state)?;
        state.active.pop();
        Ok(result)
    }

    fn normalize<'a>(&'a self, ty: &mut a::Type, at: &Range<usize>, state: &mut Expansion<'a>) -> Result<(), Diagnostic> {
        state.visits += 1;
        if state.visits > 4096 { return Err(refuse(at, "associated type expansion exceeds 4096 type terms")); }
        match ty {
            a::Type::Named(name, args) if name.starts_with("#as:") => {
                let [a::Type::Named(receiver, inputs), head] = args.as_mut_slice() else {
                    return Err(refuse(at, "a qualified associated type needs a type parameter"));
                };
                if !inputs.is_empty() { return Err(refuse(at, "a qualified associated type needs a type parameter")); }
                let path = format!("{receiver}.{}", &name[4..]);
                self.normalize(head, at, state)?;
                let mut found = None;
                for choice in self.choices.get(&path).into_iter().flatten() {
                    let candidate = self.expand(&choice.head, at, state)?;
                    if candidate == *head && found.replace(choice).is_some() {
                        return Err(refused(at, format!("several bounds give `{}`", ty.render())));
                    }
                }
                let Some(choice) = found else { return Err(refused(at, format!("no bound gives `{}` here", ty.render()))); };
                *ty = if choice.bound { self.expand(&choice.value, at, state)? } else { choice.value.clone() };
            }
            a::Type::Named(name, args) if !args.is_empty() && name.contains('.') && self.local.contains_key(name) => {
                if let a::Type::Named(alias, slots) = &self.local[name] && alias.starts_with("#Opaque") {
                    let n = slots.iter().take_while(|a| matches!(a, a::Type::Lifetime(_))).count();
                    if args.len() != n || !args.iter().all(|a| matches!(a, a::Type::Lifetime(_))) {
                        return Err(refuse(at, "wrong lifetime arguments for opaque associated type"));
                    }
                    args.extend_from_slice(&slots[n..]);
                    name.clone_from(alias);
                } else {
                    for arg in args.iter_mut() { self.normalize(arg, at, state)?; }
                    let equation = &self.local[name];
                    if matches!(equation, a::Type::Named(marker, _) if marker == "#Family") {
                        let a::Type::Named(_, parts) = self.expand(equation, at, state)? else { unreachable!() };
                        *ty = super::families::instantiate(&parts, args)
                            .ok_or_else(|| refuse(at, "wrong arguments for the selected associated family"))?;
                    }
                }
            }
            a::Type::Named(name, args) if args.is_empty() && name.contains('.') => {
                let mut path = String::new();
                let mut parts = name.split('.').peekable();
                while let Some(part) = parts.next() {
                    if !path.is_empty() { path.push('.'); }
                    path.push_str(part);
                    let value = if let Some(local) = self.local.get(&path) {
                        local
                    } else if let Some(choices) = self.choices.get(&path) {
                        let [choice] = choices.as_slice() else {
                            let receiver = path.rsplit_once('.').expect("projection").0;
                            let alternatives = choices.iter().map(|c| format!("`({receiver} as {}).{part}`", c.head.render())).collect::<Vec<_>>();
                            return Err(refused(at, format!("`{path}` is the associated type of two of `{receiver}`'s bounds: bind it in the bound meant or write {}", alternatives.join(" or "))));
                        };
                        if !choice.bound { continue; }
                        &choice.value
                    } else { continue };
                    let result = self.expand(value, at, state)?;
                    if parts.peek().is_none() { *ty = result; return Ok(()); }
                    match result {
                        a::Type::Named(next, arguments) if arguments.is_empty() => path = next,
                        _ => return Err(refused(at, format!("no associated bound for `{path}` here"))),
                    }
                }
                *name = path;
            }
            a::Type::Named(name, args) => {
                for arg in args.iter_mut() { self.normalize(arg, at, state)?; }
                if let Some((names, defaults)) = self.defaults.get(name) {
                    let written = args.len();
                    super::defaults::complete(names, defaults, args, None, at)?;
                    let first = defaults.len() - (args.len() - written);
                    for (source, value) in defaults[first..].iter().zip(&mut args[written..]) {
                        if state.active.iter().any(|prior| std::ptr::eq(*prior, source)) {
                            return Err(refused(at, format!("cyclic type argument default for `{name}`")));
                        }
                        if state.active.len() >= 32 { return Err(refuse(at, "type argument default depth exceeds 32")); }
                        state.active.push(source);
                        self.normalize(value, at, state)?;
                        state.active.pop();
                    }
                }
            }
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) => self.normalize(inner, at, state)?,
            a::Type::Array { element, .. } => self.normalize(element, at, state)?,
            a::Type::Record(fields) => for (_, field) in fields { self.normalize(field, at, state)?; },
            a::Type::Union(variants) => for (_, held) in variants { if let Some(held) = held { self.normalize(held, at, state)?; } },
            a::Type::Unit | a::Type::Lifetime(_) => {}
        }
        Ok(())
    }

    /// Every type a function writes: its parameters, its result, and its body's annotations.
    pub(super) fn function(&self, f: &mut a::Function) -> Result<(), Diagnostic> {
        if self.is_empty() { return Ok(()); }
        let at = f.span.clone();
        for (ty, _) in &mut f.predicates { self.read(ty, &at)?; }
        for (_, ty) in &mut f.parameters { self.read(ty, &at)?; }
        self.read(&mut f.result, &at)?;
        self.block(&mut f.body, &at)
    }
    fn block(&self, body: &mut [a::Statement], at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
        for statement in body {
            match statement {
                a::Statement::Bind { ty, .. } | a::Statement::OpenFields { ty, .. } => if let Some(ty) = ty { self.read(ty, at)?; },
                a::Statement::Guard { ty, failure, .. } => { if let Some(ty) = ty { self.read(ty, at)?; } self.block(&mut failure.body, at)?; }
                a::Statement::Using { ty, body, .. } => { if let Some(ty) = ty { self.read(ty, at)?; } self.block(body, at)?; }
                a::Statement::Choose { ty, inner, .. } => { if let Some(ty) = ty { self.read(ty, at)?; } self.block(std::slice::from_mut(&mut **inner), at)?; }
                a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Block(body) => self.block(body, at)?,
                a::Statement::If { yes, no, .. } => { self.block(yes, at)?; self.block(no, at)?; }
                a::Statement::Match { arms, .. } => for arm in arms { self.block(&mut arm.body, at)?; },
                _ => {}
            }
        }
        Ok(())
    }
}

fn prefixes(paths: &mut BTreeSet<String>, mut path: &str) {
    while let Some((parent, _)) = path.rsplit_once('.') {
        if !paths.insert(path.to_owned()) { break; }
        path = parent;
    }
}

// An applied bounded type needs the paths of its representation,
// even if the enclosing function never projects a field itself.
fn demand(paths: &mut BTreeSet<String>, t: &a::Type, data: &[a::DataBounds]) -> Option<()> {
    match t {
        a::Type::Unit | a::Type::Lifetime(_) => {}
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner)
            | a::Type::Array { element: inner, .. } => demand(paths, inner, data)?,
        a::Type::Named(name, args) if !name.contains('#') => {
            prefixes(paths, name);
            if args.is_empty() { return Some(()); }
            if name.contains('.') { return None; }
            if let Some(decl) = data.iter().find(|d| d.name == *name) {
                if args.len() != decl.arity || decl.parameters.len() != decl.arity + decl.projections.len() {
                    return None;
                }
                for slot in &decl.parameters[decl.arity..] {
                    if slot.contains('#') { return None; }
                    let (root, rest) = slot.split_once('.')?;
                    let index = decl.parameters[..decl.arity].iter().position(|n| n == root)?;
                    let a::Type::Named(arg, children) = &args[index] else { return None };
                    if !children.is_empty() { return None; }
                    prefixes(paths, &format!("{arg}.{rest}"));
                }
            }
            for arg in args { demand(paths, arg, data)?; }
        }
        _ => return None,
    }
    Some(())
}

fn simple(bounds: &[Vec<String>]) -> bool {
    !bounds.iter().flatten().any(|b| b.contains(['.', '<', '=']))
}

/// The layout of a plain record, sum or alias uses just the paths
/// in its fields. For nested bounded declarations retain all evidence
/// until the referenced declaration's own requirements are known.
pub(super) fn data_paths(d: &a::DataBounds, declarations: &[a::Declaration]) -> Option<BTreeSet<String>> {
    if !simple(&d.bounds) || !d.type_defaults.is_empty() || !d.predicates.is_empty() { return None; }
    let mut paths = BTreeSet::new();
    let mut read = |mut ty: &a::Type| {
        while let a::Type::Borrow { inner, .. } = ty { ty = inner; }
        match ty {
            a::Type::Named(name, args) if args.is_empty() && !name.contains('#') => prefixes(&mut paths, name),
            a::Type::Unit => {}
            _ => return None,
        }
        Some(())
    };
    for item in declarations {
        match item {
            a::Declaration::Record { name, fields, conditions, invariants, .. } if *name == d.name => {
                if !conditions.is_empty() || !invariants.is_empty() { return None; }
                for (_, ty) in fields { read(ty)?; }
            }
            a::Declaration::Sum { name, variants, .. } if *name == d.name =>
                for (_, ty) in variants { if let Some(ty) = ty { read(ty)?; } },
            a::Declaration::Alias { name, ty, .. } if *name == d.name => read(ty)?,
            _ => continue,
        }
        return Some(paths);
    }
    None
}

// For a chain of receiver-only methods, each signature consumes
// the immediate outputs of its trait. Follow only the output that
// supplies the next receiver. Leave overloads to normal resolution.
fn chain(f: &a::Function, mut value: &a::Expr, traits: &BTreeMap<String, super::Trait>,
         paths: &mut BTreeSet<String>) -> Option<()> {
    let mut calls = Vec::new();
    while let a::Expression::Call(callee, args) = &value.kind {
        let a::Expression::Field(receiver, method) = &callee.kind else { return None };
        if !args.is_empty() { return None; }
        calls.push(method);
        value = receiver;
    }
    let a::Expression::Name(var) = &value.kind else { return None };
    let mut ty = &f.parameters.iter().find(|(name, _)| name == var)?.1;
    while let a::Type::Borrow { inner, .. } = ty { ty = inner; }
    let a::Type::Named(root, args) = ty else { return None };
    if !args.is_empty() { return None; }
    let mut path = root.clone();
    let mut bounds = &f.bounds[f.generics.iter().position(|n| n == root)?];
    for method in calls.into_iter().rev() {
        let mut choices = bounds.iter().filter_map(|n| {
            let decl = traits.get(n)?;
            let signature = decl.methods.iter().find(|m| m.name == *method)?;
            Some((decl, signature))
        });
        let (decl, signature) = choices.next()?;
        if choices.next().is_some() || !decl.generics.is_empty() || !signature.generics.is_empty()
            || signature.parameters.len() != 1 || decl.defaults.contains(method) { return None; }
        let a::Type::Named(result, args) = &signature.result else { return None };
        if !args.is_empty() { return None; }
        let next = result.strip_prefix("Self.")?;
        for item in &decl.outputs {
            if !item.parameters.is_empty() || !item.lifetimes.is_empty() { return None; }
            paths.insert(format!("{path}.{}", item.name));
        }
        bounds = &decl.outputs.iter().find(|o| o.name == next)?.bounds;
        path.push('.');
        path.push_str(next);
    }
    Some(())
}

/// A signature, bounded data and simple receiver chains can state
/// their demands before inference. Other calls retain full evidence.
pub(super) fn leaf_paths(f: &a::Function, data: &[a::DataBounds], traits: &BTreeMap<String, super::Trait>) -> Option<BTreeSet<String>> {
    if f.required || f.inherited != 0 || f.name.contains(['.', '$'])
        || !f.predicates.is_empty() || !f.requires.is_empty() || !f.ensures.is_empty()
        || !simple(&f.bounds) { return None; }
    let mut paths = BTreeSet::new();
    for statement in &f.body {
        let mut value = match statement {
            a::Statement::Return(None, _) => continue,
            a::Statement::Return(Some(value), _) | a::Statement::Expr(value) => value,
            _ => return None,
        };
        if matches!(value.kind, a::Expression::Call(..)) {
            chain(f, value, traits, &mut paths)?;
            continue;
        }
        while let a::Expression::Field(base, _) = &value.kind { value = base; }
        if !matches!(value.kind, a::Expression::Name(_) | a::Expression::Integer(_) | a::Expression::Bool(_)) {
            return None;
        }
    }
    for ty in f.parameters.iter().map(|(_, t)| t).chain([&f.result]) {
        demand(&mut paths, ty, data)?;
    }
    Some(paths)
}
