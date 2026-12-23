//! One declaration's equations. Missing equations leave rigid parameters
//! intact. Only a written equality can replace a projection by another type.
use super::{a, refuse, refused, BTreeMap, BTreeSet, Diagnostic};
use std::ops::Range;

pub(super) type Source<'a> = (a::ProjectionRoot, String, Vec<a::Type>, &'a a::AssociatedType, Option<a::Type>);

/// Follow the *receiver* of an outstanding equation or bound through
/// the equalities of this layer. Leave the final item for its own
/// owner lookup. For example D.Table = T and T.Row = Entry<K> move
/// a demand on D.Table.Row.Key to (Entry<K>).Key.
pub(super) fn redirect(path: &mut String, items: &[Source<'_>], names: &[String], at: &Range<usize>) -> Result<(), Diagnostic> {
    if !path.contains('.') { return Ok(()); }
    for _ in 0..64 {
        let mut bindings = items.iter().filter_map(|(root, _, _, output, value)| {
            let subject = super::projection_subject(root, names);
            let suffix = path.strip_prefix(subject.as_ref())?.strip_prefix('.')?;
            let rest = suffix.strip_prefix(&output.name)?.strip_prefix('.')?;
            Some((rest, value))
        });
        let Some((rest, value)) = bindings.next() else { return Ok(()) };
        if bindings.next().is_some() {
            return Err(refused(at, format!("ambiguous associated receiver in `{path}`")));
        }
        let Some(ty) = value else { return Ok(()) };
        *path = format!("{}.{rest}", subject(ty));
    }
    Err(refuse(at, "cyclic associated receiver or binding depth exceeds 64"))
}

// A trait input such as Project<T> can need an output of a different
// bound on T. Give that output a slot first, for both declaration
// checking and left-to-right substitution at a call. Keep the bounds
// themselves in place (the first one can be the trait being checked).
// These edges only schedule work. Actual evidence still requires the
// complete receiver, trait and arguments, including after alias expansion.
pub(super) fn order_inputs(items: &mut Vec<Source<'_>>, names: &[String], data: &[a::DataBounds]) {
    if items.len() < 2 || data.is_empty() || items.iter().all(|s| s.2.is_empty()) { return; }
    fn requirements(ty: &a::Type, data: &[a::DataBounds], needs: &mut Vec<(String, String)>) {
        match ty {
            a::Type::Named(name, args) if !args.is_empty() => {
                if let Some(d) = data.iter().find(|d| d.name == *name) {
                    let inputs = args.iter().filter(|a| !matches!(a, a::Type::Lifetime(_)));
                    for (arg, bounds) in inputs.zip(&d.bounds) {
                        for b in bounds { needs.push((subject(arg), super::bound_name(b).to_owned())); }
                    }
                }
                for arg in args { requirements(arg, data, needs); }
            }
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } =>
                requirements(inner, data, needs),
            a::Type::Record(fields) => for (_, t) in fields { requirements(t, data, needs); },
            a::Type::Union(tags) => for (_, t) in tags { if let Some(t) = t { requirements(t, data, needs); } },
            _ => {}
        }
    }
    let mut edges = Vec::new();
    let mut needs = Vec::new();
    for (i, (_, _, args, _, _)) in items.iter().enumerate() {
        for arg in args { requirements(arg, data, &mut needs); }
        if needs.is_empty() { continue; }
        for (j, (root, head, ..)) in items.iter().enumerate() {
            if i != j && needs.iter().any(|(n, h)| h == head && *n == super::projection_subject(root, names)) {
                edges.push((i, j));
            }
        }
        needs.clear();
    }
    if edges.iter().all(|(to, from)| from < to) { return; }
    let mut layer = vec![0usize; items.len()];
    // Unresolved cycles get no evidence from the ordering pass.
    for _ in 0..items.len().min(32) {
        let mut changed = false;
        for &(to, from) in &edges {
            if layer[to] <= layer[from] {
                layer[to] = layer[from] + 1;
                changed = true;
            }
        }
        if !changed {
            let mut order = (0..items.len()).collect::<Vec<_>>();
            order.sort_by_key(|&i| layer[i]);
            let mut old: Vec<_> = items.drain(..).map(Some).collect();
            items.extend(order.into_iter().map(|i| old[i].take().unwrap()));
            return;
        }
    }
}

#[derive(Clone)]
struct Choice {
    head: a::Type,
    value: a::Type,
    bound: bool,
    universal: bool,
    lifetimes: usize,
}

fn application(name: &str, args: &[a::Type], arity: usize, at: &Range<usize>) -> Result<(), Diagnostic> {
    if args.len() != arity || args.iter().any(|a| !matches!(a, a::Type::Lifetime(_))) {
        let plural = if arity == 1 { "" } else { "s" };
        return Err(refused(at, format!("associated type `{name}` needs {arity} lifetime argument{plural}")));
    }
    Ok(())
}

impl Choice {
    fn application(&self, name: &str, args: &[a::Type], at: &Range<usize>) -> Result<(), Diagnostic> {
        application(name, args, self.lifetimes, at)
    }
}

/// The trait's own outputs become parameters of its functions. Check
/// their uses before that step, even when nothing implements the trait.
/// Only the exact enclosing head is a spelling of the same premise.
pub(super) fn self_items(owner: &str, inputs: &[String], items: &[a::AssociatedType],
    ty: &mut a::Type, at: &Range<usize>) -> Result<(), Diagnostic> {
    use a::Type as T;
    let visit = |t: &mut T| self_items(owner, inputs, items, t, at);
    match ty {
        T::Named(n, args) => {
            for arg in args.iter_mut() { visit(arg)?; }
            if let Some(item) = n.strip_prefix("#as:")
                && let [T::Named(r, xs), T::Named(head, ts), ..] = args.as_slice()
                && r == "Self" && xs.is_empty() && head == owner && ts.len() == inputs.len()
                && ts.iter().zip(inputs).all(|(t, p)| matches!(t, T::Named(k, a) if k == p && a.is_empty()))
                && items.iter().any(|o| o.name == item) {
                *n = format!("Self.{item}");
                args.drain(..2);
            }
            if let Some(item) = n.strip_prefix("Self.")
                && let Some(slot) = items.iter().find(|o| o.name == item && o.parameters.is_empty()) {
                application(n, args, slot.lifetimes.len(), at)?;
            }
        }
        T::Borrow { inner, .. } | T::Slice(inner) | T::Array { element: inner, .. } => visit(inner)?,
        T::Record(fields) => for (_, t) in fields { visit(t)?; },
        T::Union(tags) => for (_, t) in tags { if let Some(t) = t { visit(t)?; } },
        T::Lifetime(_) | T::Unit => {}
    }
    Ok(())
}

#[derive(Default, Clone)]
pub(super) struct Written {
    pub(super) synonyms: super::synonyms::Synonyms,
    pub(super) defaults: BTreeMap<String, super::defaults::Inputs>,
    pub(super) heads: BTreeMap<String, super::defaults::Inputs>,
    choices: BTreeMap<String, Vec<Choice>>,
    // For qualified uses with an equivalent transparent receiver.
    applied: Vec<(a::Type, String)>,
    // Self.Item inside an implementation is determined by that implementation.
    local: BTreeMap<String, a::Type>,
}

#[derive(Default)]
struct Expansion<'a> {
    active: Vec<&'a a::Type>,
    visits: usize,
    formation: Option<Vec<a::Type>>,
}

impl Written {
    pub(super) fn applied(&mut self, receiver: &a::Type, path: &str) {
        self.applied.push((receiver.clone(), path.to_owned()));
    }

    pub(super) fn add(&mut self, path: String, head: a::Type, value: a::Type, bound: bool, universal: bool, lifetimes: usize) {
        self.choices.entry(path).or_default().push(Choice { head, value, bound, universal, lifetimes });
    }

    pub(super) fn open_lending_slot(&self, ty: &a::Type) -> bool {
        matches!(ty, a::Type::Named(n, args) if args.is_empty() && n.contains('.')
            && self.choices.get(n).is_some_and(|choices|
                choices.iter().any(|c| c.lifetimes != 0 && !c.bound && c.value == *ty)))
    }

    pub(super) fn bind(&mut self, path: String, value: a::Type) {
        self.local.insert(path, value);
    }

    fn is_empty(&self) -> bool { self.local.is_empty() && self.choices.is_empty() && self.defaults.is_empty() && self.heads.is_empty() }

    pub(super) fn read(&self, ty: &mut a::Type, at: &Range<usize>) -> Result<(), Diagnostic> {
        self.normalize(ty, at, &mut Expansion::default())
    }

    /// A qualification is erased when it selects a slot. A transparent
    /// alias in the qualifier can require evidence of its own. Retain
    /// that complete, normalized application for ordinary formation.
    pub(super) fn form(&self, ty: &mut a::Type, at: &Range<usize>, extra: &mut Vec<(a::Type, Vec<String>)>) -> Result<(), Diagnostic> {
        if self.choices.is_empty() { return self.read(ty, at); }
        let mut state = Expansion { formation: Some(Vec::new()), ..Expansion::default() };
        self.normalize(ty, at, &mut state)?;
        for term in state.formation.into_iter().flatten() {
            if !extra.iter().any(|(t, _)| *t == term) { extra.push((term, Vec::new())); }
        }
        Ok(())
    }

    fn selects(&self, found: &a::Type, wanted: &a::Type, state: &mut Expansion<'_>) -> bool {
        if found == wanted { return true; }
        let Some(extra) = &mut state.formation else { return self.synonyms.covers(found, wanted) };
        let (a::Type::Named(name, left), a::Type::Named(other, right)) = (found, wanted) else { return false };
        if name != other || left.len() != right.len() { return false; }
        let start = extra.len();
        for (term, written) in left.iter().zip(right) {
            match self.synonyms.keep(term, written) {
                Some(super::synonyms::Keep::Left) => {}
                Some(_) => extra.push(written.clone()),
                None => { extra.truncate(start); return false; }
            }
        }
        true
    }

    fn expand<'a>(&'a self, value: &'a a::Type, at: &Range<usize>, state: &mut Expansion<'a>) -> Result<a::Type, Diagnostic> {
        if state.active.iter().any(|v| std::ptr::eq(*v, value)) {
            if matches!(value, a::Type::Named(marker, _) if marker == "#Family") {
                return Err(refuse(at, "cyclic associated type binding through a generic family"));
            }
            return Err(refused(at, format!("cyclic associated type binding through `{}`", value.render())));
        }
        if state.active.len() >= 64 { return Err(refuse(at, "associated type binding depth exceeds 64")); }
        state.active.push(value);
        let mut result = value.clone();
        self.normalize(&mut result, at, state)?;
        state.active.pop();
        Ok(result)
    }

    fn fill<'a>(&'a self, name: &str, args: &mut Vec<a::Type>, receiver: Option<&a::Type>,
        at: &Range<usize>, state: &mut Expansion<'a>) -> Result<(), Diagnostic> {
        let definitions = if receiver.is_some() { &self.heads } else { &self.defaults };
        if let Some(inputs) = definitions.get(name) {
            let written = args.len();
            let defaults = &inputs.values;
            super::defaults::apply(&inputs.regions, &inputs.names, defaults, args, receiver, at)?;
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
        Ok(())
    }

    fn normalize<'a>(&'a self, ty: &mut a::Type, at: &Range<usize>, state: &mut Expansion<'a>) -> Result<(), Diagnostic> {
        state.visits += 1;
        if state.visits > 4096 { return Err(refuse(at, "associated type expansion exceeds 4096 type terms")); }
        match ty {
            // The initial pass completes defaults before there is a
            // projection environment. Leave selection to the later pass.
            a::Type::Named(name, args) if name.starts_with("#as:")
                && (!self.heads.is_empty() || !self.defaults.is_empty()) => {
                let [receiver, head, applied @ ..] = args.as_mut_slice() else {
                    return Err(refuse(at, "a qualified item needs a receiver and a trait"));
                };
                self.normalize(receiver, at, state)?;
                let a::Type::Named(trait_name, inputs) = head else {
                    return Err(refuse(at, "a qualified item names a trait"));
                };
                for input in inputs.iter_mut() { self.normalize(input, at, state)?; }
                self.fill(trait_name, inputs, Some(receiver), at, state)?;
                for arg in applied { self.normalize(arg, at, state)?; }
            }
            a::Type::Named(name, args) if name.starts_with("#as:") && args.len() > 2
                && (self.choices.is_empty() || matches!(args.first(), Some(a::Type::Named(n, _)) if n == "Read#Receiver")
                    || !args[2..].iter().all(|t| matches!(t, a::Type::Lifetime(_)))) => {
                // An applied family chooses its head after normalizing
                // all the type arguments in the surrounding scope.
                for arg in args { self.normalize(arg, at, state)?; }
            }
            a::Type::Named(name, args) if name.starts_with("#as:") => {
                let [receiver, head, applied @ ..] = args.as_mut_slice() else {
                    return Err(refuse(at, "a qualified associated type needs a receiver and a trait"));
                };
                let mut path = format!("{}.{}", subject(receiver), &name[4..]);
                if !self.choices.contains_key(&path) {
                    // A receiver can itself be equated to a constructed
                    // type. Select the trait on that complete subject.
                    self.normalize(receiver, at, state)?;
                    path = format!("{}.{}", subject(receiver), &name[4..]);
                }
                if !self.choices.contains_key(&path) {
                    let mut alternatives = self.applied.iter().filter_map(|(term, key)| {
                        let (_, item) = key.rsplit_once('.')?;
                        if item != &name[4..] { return None; }
                        Some((self.synonyms.keep(term, receiver)?, key))
                    });
                    if let Some((keep, key)) = alternatives.next() {
                        if keep != super::synonyms::Keep::Left {
                            let Some(extra) = &mut state.formation else { return Err(super::missing_projection(ty, at)) };
                            extra.push(receiver.clone());
                        }
                        path.clone_from(key);
                        if alternatives.any(|(_, key)| *key != path) {
                            return Err(refused(at, format!("several bounds give `{}`", ty.render())));
                        }
                    }
                }
                self.normalize(head, at, state)?;
                let mut found = None;
                for choice in self.choices.get(&path).into_iter().flatten() {
                    let candidate = self.expand(&choice.head, at, state)?;
                    if self.selects(&candidate, head, state) && found.replace(choice).is_some() {
                        return Err(refused(at, format!("several bounds give `{}`", ty.render())));
                    }
                }
                // Only a quantified premise may be instantiated at a
                // different lifetime. Preserve that use on the slot so
                // the loan checker can read the precise receiver.
                let mut region = None;
                if found.is_none() && let a::Type::Borrow { lifetime: Some(l), .. } = receiver
                    && l != "'#bound" {
                    region = Some(l.clone());
                    let other = format!("{}.{}", layout_subject(receiver), &name[4..]);
                    for choice in self.choices.get(&other).into_iter().flatten().filter(|c| c.universal) {
                        let candidate = self.expand(&choice.head, at, state)?;
                        if self.selects(&candidate, head, state) && found.replace(choice).is_some() {
                            return Err(refused(at, format!("several bounds give `{}`", ty.render())));
                        }
                    }
                }
                let Some(choice) = found else {
                    // A qualified size can name an implementation on
                    // a concrete receiver without a local bound. Type
                    // formation checks the full application in scope.
                    if name.starts_with("#as:#extent#") { return Ok(()); }
                    return Err(super::missing_projection(ty, at));
                };
                choice.application(&path, applied, at)?;
                let mut result = if choice.bound { self.expand(&choice.value, at, state)? } else { choice.value.clone() };
                if !choice.bound && let a::Type::Named(_, args) = &mut result {
                    if let Some(l) = region { *args = vec![a::Type::Lifetime(l)]; }
                    args.extend_from_slice(applied);
                }
                *ty = result;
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
            a::Type::Named(name, args) if !args.is_empty() && name.contains('.')
                && args.iter().all(|t| matches!(t, a::Type::Lifetime(_))) && self.choices.contains_key(name) => {
                let [choice] = self.choices[name].as_slice() else {
                    let (receiver, item) = name.rsplit_once('.').expect("projection");
                    let options = self.choices[name].iter().map(|c|
                        format!("({receiver} as {}).{item}", super::defaults::shown(&c.head))).collect::<Vec<_>>();
                    return Err(refused(at, format!("ambiguous associated type: write {}", options.join(" or "))));
                };
                choice.application(name, args, at)?;
                let mut result = choice.value.clone();
                if let a::Type::Named(_, slots) = &mut result { slots.extend_from_slice(args); }
                *ty = result;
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
                            if let Some(item) = part.strip_prefix("#extent#") {
                                let options = choices.iter().map(|c| format!("({receiver} as {}).{item}", super::defaults::shown(&c.head))).collect::<Vec<_>>();
                                return Err(refused(at, format!("ambiguous associated length: write {}", options.join(" or "))));
                            }
                            let alternatives = choices.iter().map(|c| format!("`({receiver} as {}).{part}`", super::defaults::shown(&c.head))).collect::<Vec<_>>();
                            return Err(refused(at, format!("`{path}` is the associated type of two of `{receiver}`'s bounds: bind it in the bound meant or write {}", alternatives.join(" or "))));
                        };
                        if parts.peek().is_none() && choice.lifetimes != 0 && state.formation.is_some() {
                            choice.application(&path, &[], at)?;
                        }
                        if !choice.bound {
                            // An applied premise gets a private slot. Do
                            // not turn the printed receiver into a binder.
                            if let a::Type::Named(slot, args) = &choice.value
                                && args.is_empty() && slot.contains("#subject#") {
                                path.clone_from(slot);
                            }
                            continue;
                        }
                        &choice.value
                    } else { continue };
                    let result = self.expand(value, at, state)?;
                    if parts.peek().is_none() { *ty = result; return Ok(()); }
                    path = subject(&result);
                }
                *name = path;
            }
            a::Type::Named(name, args) => {
                for arg in args.iter_mut() { self.normalize(arg, at, state)?; }
                self.fill(name, args, None, at, state)?;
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
        let mut additional = Vec::new();
        let mut read = |ty: &mut a::Type| self.form(ty, &at, &mut additional);
        if self.heads.is_empty() && self.defaults.is_empty() {
            for (ty, _) in &mut f.predicates { read(ty)?; }
        } else {
            self.clauses(&mut f.predicates, &at)?;
        }
        for (_, ty) in &mut f.parameters { read(ty)?; }
        read(&mut f.result)?;
        if self.choices.keys().any(|key| key.contains(".#extent#")) {
            repetitions(&mut f.body, &mut read)?;
        }
        annotations(&mut f.body, &mut read)?;
        f.predicates.extend(additional);
        Ok(())
    }
}

pub(super) fn repetitions(
    body: &mut [a::Statement],
    read: &mut dyn FnMut(&mut a::Type) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    for statement in body {
        let mut status = Ok(());
        statement.visit_exprs_mut(&mut |expr| {
            if status.is_ok()
                && let a::Expression::Repeat(_, a::Count::Open(ty)) = &mut expr.kind
            {
                status = read(ty);
            }
            status.is_err()
        });
        status?;
    }
    Ok(())
}

pub(super) fn annotations(
    body: &mut [a::Statement],
    read: &mut dyn FnMut(&mut a::Type) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    for statement in body {
        match statement {
            a::Statement::Bind { ty, .. } | a::Statement::OpenFields { ty, .. } => if let Some(ty) = ty { read(ty)?; },
            a::Statement::Guard { ty, failure, .. } => { if let Some(ty) = ty { read(ty)?; } annotations(&mut failure.body, read)?; }
            a::Statement::Using { ty, body, .. } => { if let Some(ty) = ty { read(ty)?; } annotations(body, read)?; }
            a::Statement::Choose { ty, inner, .. } => { if let Some(ty) = ty { read(ty)?; } annotations(std::slice::from_mut(&mut **inner), read)?; }
            a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Block(body) => annotations(body, read)?,
            a::Statement::If { yes, no, .. } => { annotations(yes, read)?; annotations(no, read)?; }
            a::Statement::Match { arms, .. } => for arm in arms { annotations(&mut arm.body, read)?; },
            _ => {}
        }
    }
    Ok(())
}

// A demand key identifies the subject before a method is lowered.
// A reference to a slot and the slot itself are different subjects.
// The bound lifetime is local to the premise. Keep it on the actual
// predicate and projection, where it controls trait selection.
pub(super) fn universal(root: &a::ProjectionRoot) -> bool {
    matches!(root, a::ProjectionRoot::Applied(t)
        if matches!(t.as_ref(), a::Type::Borrow { lifetime: Some(l), .. } if l == "'#bound"))
}

pub(super) fn subject(t: &a::Type) -> String {
    match t {
        a::Type::Named(n, args) if args.is_empty() => n.clone(),
        a::Type::Borrow { lifetime: Some(l), .. } if l == "'#bound" => layout_subject(t),
        _ => format!("({})", t.render()),
    }
}

// Demand describes which layouts to prepare. An application through
// &T can use any outer borrow of T. Keep inner lifetimes, mutability
// and the exact receiver in the equation and in the loan judgment.
pub(super) fn layout_subject(t: &a::Type) -> String {
    match t {
        a::Type::Borrow { mutable, inner, .. } =>
            format!("(&{}{})", if *mutable { "mut " } else { "" }, inner.render()),
        _ => subject(t),
    }
}

fn prefixes(paths: &mut BTreeSet<String>, mut path: &str) {
    while let Some((parent, _)) = path.rsplit_once('.') {
        if !paths.insert(path.to_owned()) { break; }
        path = parent;
    }
}

// The printed path schedules a slot only. Written::normalize compares
// the original scoped terms and the selected head at a qualified use.
pub(super) fn applied_demand(paths: &BTreeSet<String>, receiver: &a::Type, item: &str,
    aliases: &super::synonyms::Synonyms) -> bool {
    match receiver {
        a::Type::Borrow { .. } => paths.contains(&format!("{}.{item}", layout_subject(receiver))),
        a::Type::Named(..) => paths.iter().any(|path| {
            let Some((root, name)) = path.rsplit_once('.') else { return false };
            let Some(ty) = root.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else { return false };
            name == item && crate::parser::parse_type(ty).is_ok_and(|ty| aliases.keep(receiver, &ty).is_some())
        }),
        _ => false,
    }
}

// A bounded application inherits the paths used by its representation.
// Compute these once, before replacing bounds with private slots. Source
// order cannot determine whether an enclosing type sees a nested path.
pub(super) fn data_paths(data: &[a::DataBounds], declarations: &[a::Declaration])
    -> Vec<Option<BTreeSet<String>>> {
    struct Fields<'a> {
        data: &'a [a::DataBounds],
        declarations: &'a [a::Declaration],
        state: Vec<bool>,
        paths: Vec<Option<BTreeSet<String>>>,
    }

    impl Fields<'_> {
        fn read(&mut self, i: usize, depth: usize) -> Option<()> {
            if self.state[i] { return self.paths[i].as_ref().map(|_| ()); }
            self.state[i] = true;
            let d = &self.data[i];
            if depth > 64 { return None; }
            let mut paths = BTreeSet::new();
            let declarations = self.declarations;
            let data = self.data;
            let mut read_into = |paths: &mut Paths, ty: &a::Type| demand_with(paths, ty, data,
                &mut |j, args, paths| {
                    self.read(j, depth + 1)?;
                    for used in self.paths[j].as_ref()? { transfer(paths, &data[j], args, used)?; }
                    Some(())
                });
            let mut read = |ty: &a::Type| read_into(&mut paths, ty);
            for ty in &d.type_defaults { read(ty)?; }
            predicates(&d.predicates, &mut read)?;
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
                // Bounds can form other bounded types too. Their slots
                // have not been assigned yet, so use the same recursive
                // transfer as fields, including for forward declarations.
                header_with(&mut paths, &d.parameters, &d.bounds, &mut read_into)?;
                self.paths[i] = Some(paths);
                return Some(());
            }
            None
        }
    }

    let mut fields = Fields { data, declarations, state: vec![false; data.len()], paths: vec![None; data.len()] };
    for i in 0..data.len() { fields.read(i, 0); }
    fields.paths
}

fn transfer(paths: &mut BTreeSet<String>, decl: &a::DataBounds, args: &[a::Type], used: &str) -> Option<()> {
    if used.contains('#') { return None; }
    let (root, rest) = used.split_once('.')?;
    let index = decl.parameters[..decl.arity].iter().position(|n| n == root)?;
    let a::Type::Named(arg, children) = args.get(index)? else { return None };
    if !children.is_empty() { return None; }
    prefixes(paths, &format!("{arg}.{rest}"));
    Some(())
}

fn demand_with(paths: &mut BTreeSet<String>, t: &a::Type, data: &[a::DataBounds],
    nested: &mut dyn FnMut(usize, &[a::Type], &mut BTreeSet<String>) -> Option<()>) -> Option<()> {
    match t {
        a::Type::Unit | a::Type::Lifetime(_) => {}
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner)
            | a::Type::Array { element: inner, .. } => demand_with(paths, inner, data, nested)?,
        // The head in a closed read is independent of caller slots.
        // Its actual types can still contain projections from the caller.
        a::Type::Named(name, args) if name.starts_with("#Read#") => {
            for arg in args { demand_with(paths, arg, data, nested)?; }
        }
        a::Type::Named(name, args) if name.starts_with("#as:")
            && matches!(args.first(), Some(a::Type::Named(n, _)) if n == "Read#Receiver") => {
            // All remaining arguments here are generated binders. The
            // complete trait application is also on the receiver bound.
            // A lifetime-only application uses the lending slot in
            // Applications, without introducing an erased output too.
            if !matches!(args.as_slice(), [_, _, a::Type::Lifetime(_)]) {
                paths.insert(format!("Read#Receiver.{}", &name[4..]));
            }
        }
        a::Type::Named(name, args) if name.starts_with("#as:") => {
            let [receiver, head] = args.as_slice() else { return None };
            prefixes(paths, &format!("{}.{}", layout_subject(receiver), &name[4..]));
            demand_with(paths, receiver, data, nested)?;
            demand_with(paths, head, data, nested)?;
        }
        a::Type::Named(name, args) if !name.contains('#') || name.starts_with("#Default#") => {
            prefixes(paths, name);
            if args.is_empty() { return Some(()); }
            if name.contains('.') { return None; }
            if let Some(i) = data.iter().position(|d| d.name == *name) {
                if args.len() != data[i].arity { return None; }
                nested(i, args, paths)?;
            }
            for arg in args { demand_with(paths, arg, data, nested)?; }
        }
        a::Type::Record(fields) => for (_, t) in fields { demand_with(paths, t, data, nested)?; },
        a::Type::Union(tags) => for (_, t) in tags {
            if let Some(t) = t { demand_with(paths, t, data, nested)?; }
        }
        _ => return None,
    }
    Some(())
}

fn demand(paths: &mut BTreeSet<String>, t: &a::Type, data: &[a::DataBounds]) -> Option<()> {
    demand_with(paths, t, data, &mut |i, args, paths| {
        let decl = &data[i];
        // An equation is a premise with no new parameter. Count
        // projections directly instead of assuming one slot per item.
        for projection in &decl.projections {
            let a::ProjectionRoot::Slot(index) = projection.receiver else { return None };
            let root = decl.parameters.get(index as usize)?;
            let path = format!("{root}.{}", projection.name);
            transfer(paths, decl, args, &path)?;
        }
        Some(())
    })
}

// A required method exposes only the outputs used by its own interface.
// A provided body is a separately checked function with its own demands.
// Keep all outputs when the signature has expressions we cannot summarize.
pub(super) fn interface(f: &a::Function, owner: &super::Trait, data: &[a::DataBounds]) -> Option<Paths> {
    if !f.requires.is_empty() || !f.ensures.is_empty() { return None; }
    let mut paths = Paths::new();
    // The accessor's result is an ordinary scalar, but the value used
    // by the proof language is exactly this associated output.
    if let Some(key) = f.name.strip_prefix("#const#") {
        paths.insert(format!("Self.#extent#{key}"));
        paths.insert(format!("Self.#flag#{key}"));
    }
    for ty in f.parameters.iter().map(|(_, t)| t).chain([&f.result]) {
        demand(&mut paths, ty, data)?;
    }
    predicates(&f.predicates, &mut |ty| demand(&mut paths, ty, data))?;
    header(&mut paths, &f.generics, &f.bounds, data)?;
    header(&mut paths, &owner.generics, &owner.input_bounds, data)?;
    // Trait input and supertrait bounds can mention an output independently
    // of the method parameters. Close over the selected output bounds too.
    for bound in &owner.supers {
        bound_terms(bound, &mut |ty| demand(&mut paths, ty, data))?;
    }
    let mut pending: Vec<_> = paths.iter().cloned().collect();
    let mut items = Paths::new();
    while let Some(path) = pending.pop() {
        let Some(key) = path.strip_prefix("Self.") else { continue };
        let Some(item) = owner.outputs.iter().find(|o| o.name == key) else { continue };
        if !items.insert(key.to_string()) { continue; }
        for bound in &item.bounds {
            let mut needed = Paths::new();
            bound_terms(bound, &mut |ty| demand(&mut needed, ty, data))?;
            pending.extend(needed);
        }
    }
    Some(items)
}

fn bound_terms(b: &str, read: &mut dyn FnMut(&a::Type) -> Option<()>) -> Option<()> {
    if b.contains('<') {
        let (_, args, bindings) = crate::parser::parse_bound(b).ok()?;
        for t in &args { read(t)?; }
        for (_, t) in &bindings { read(t)?; }
    }
    Some(())
}

// An obligation on a constructed type uses its receiver and all
// supplied inputs. Scalar clauses have their own encoded references.
fn predicates(list: &[(a::Type, Vec<String>)], read: &mut dyn FnMut(&a::Type) -> Option<()>) -> Option<()> {
    for (receiver, bounds) in list {
        read(receiver)?;
        for b in bounds {
            if b.starts_with("#range:") || b.starts_with("Witchy#Compare#") { return None; }
            bound_terms(b, read)?;
        }
    }
    Some(())
}

pub(super) fn alias(names: &[String], bounds: &[Vec<String>], data: &[a::DataBounds]) -> Option<Paths> {
    let mut paths = Paths::new();
    header(&mut paths, names, bounds, data)?;
    Some(paths)
}

// A required method stores its own outputs separately. Reading a
// supertrait input such as Tag<Project<Self>> can also require a
// projection of Self even if the method just returns a scalar.
pub(super) fn parent_inputs(f: &mut a::Function, parents: &[String], data: &[a::DataBounds],
    traits: &super::Traits) -> Result<(), Diagnostic> {
    if data.is_empty() || parents.is_empty() { return Ok(()); }
    let mut paths = Paths::new();
    for ty in f.parameters.iter().map(|(_, t)| t).chain([&f.result]) {
        if super::defaults::uses_parent(ty) && demand(&mut paths, ty, data).is_none() {
            return Err(refuse(&f.span, "cannot determine the inherited projection of this method"));
        }
    }
    for bound in parents {
        if bound_terms(bound, &mut |t| demand(&mut paths, t, data)).is_none() { return Ok(()); }
    }
    if paths.is_empty() { return Ok(()); }
    let n = f.generics.len();
    let mut bounds = vec![Vec::new(); n];
    bounds[0] = parents.to_vec();
    let mut clauses = Vec::new();
    let (extra, _) = super::project(Some(&paths), &mut f.generics, &mut f.any, &mut bounds,
        &mut clauses, traits, data, &f.span)?;
    f.predicates.extend(clauses);
    f.bounds.extend(bounds.into_iter().skip(n));
    f.nosuspend.resize(f.generics.len(), false);
    f.projections.extend(extra);
    Ok(())
}

// Where-clause receivers and either side of an equation are direct
// demands, including when they appear nowhere in the value signature.
fn header(paths: &mut Paths, names: &[String], bounds: &[Vec<String>], data: &[a::DataBounds]) -> Option<()> {
    header_with(paths, names, bounds, &mut |paths, t| demand(paths, t, data))
}

fn header_with(paths: &mut Paths, names: &[String], bounds: &[Vec<String>],
    read: &mut dyn FnMut(&mut Paths, &a::Type) -> Option<()>) -> Option<()> {
    let mut aliases = Vec::new();
    for (root, list) in names.iter().zip(bounds) {
        for bound in list {
            if let Some(rest) = bound.strip_prefix('.') {
                if let Some((item, traits)) = rest.split_once(": ") {
                    if item.contains('<') || traits.contains('<') { return None; }
                    prefixes(paths, &format!("{root}.{item}"));
                } else {
                    let (item, rhs) = rest.split_once(" = ")?;
                    let path = format!("{root}.{item}");
                    prefixes(paths, &path);
                    let ty = crate::parser::parse_type(rhs).ok()?;
                    read(paths, &ty)?;
                    aliases.push((path, subject(&ty)));
                }
            } else if bound.contains('<') {
                let (_, args, equations) = crate::parser::parse_bound(bound).ok()?;
                for t in args { read(paths, &t)?; }
                for (item, ty) in equations {
                    let path = format!("{root}.{item}");
                    prefixes(paths, &path);
                    read(paths, &ty)?;
                    aliases.push((path, subject(&ty)));
                }
            }
        }
    }
    if aliases.is_empty() { return Some(()); }
    // Under A.Item = B.Item a demand for A.Item.Key needs the slot
    // on B.Item. Revisit only newly reached names. Cycles
    // and conflicts are diagnosed by the ordinary equation checker.
    let mut pending: Vec<_> = paths.iter().cloned().collect();
    while let Some(path) = pending.pop() {
        for (from, to) in &aliases {
            if let Some(tail) = path.strip_prefix(from).filter(|s| s.starts_with('.')) {
                if to.strip_prefix(from).is_some_and(|s| s.starts_with('.')) || paths.len() >= 4096 { return None; }
                let mapped = format!("{to}{tail}");
                if paths.insert(mapped.clone()) { pending.push(mapped); }
            }
        }
    }
    Some(())
}

// Summaries use paths relative to each function's own parameters. A
// caller transfers them along the argument it actually gives. Missing
// information (including recursive calls) keeps the full signature.
type Paths = BTreeSet<String>;

#[derive(Default, Clone)]
pub(super) struct Demand {
    pub paths: Option<Paths>,
    // A callee can use an application in its body even if the result
    // has an unrelated type. Transfer the application, never its slot.
    pub applications: Vec<a::Type>,
}

struct Clients<'a> {
    data: &'a [a::DataBounds],
    traits: &'a super::Traits,
    decls: &'a [a::Declaration],
    known: Vec<bool>,
    paths: Vec<Demand>,
}

impl<'a> Clients<'a> {
    fn visit(&mut self, index: usize, depth: usize) -> Option<()> {
        if self.known[index] { return self.paths[index].paths.as_ref().map(|_| ()); }
        self.known[index] = true;
        if depth >= 48 { return None; }
        self.paths[index] = match &self.decls[index] {
            a::Declaration::Function(f) => self.function(f, depth, (&[], &[])),
            d @ a::Declaration::Impl { .. } => Demand {
                paths: self.implementation(d, depth), applications: Vec::new(),
            },
            _ => return None,
        };
        self.paths[index].paths.as_ref().map(|_| ())
    }

    // The impl has one substitution shared by the output equations,
    // method signatures and bodies. Keep only the enclosing binders
    // here. A method's own parameters are introduced by that method.
    fn implementation(&mut self, declaration: &'a a::Declaration, depth: usize) -> Option<Paths> {
        let a::Declaration::Impl { target, generics, bounds, predicates: clauses,
            implements, trait_arguments, outputs, methods, .. } = declaration else { return None };
        let mut paths = Paths::new();
        let mut read = |t: &a::Type| demand(&mut paths, t, self.data);
        read(target)?;
        for arg in trait_arguments { read(arg)?; }
        predicates(clauses, &mut read)?;
        for (_, t, _) in outputs { read(t)?; }
        // Proving a supertrait on a wrapper selects the wrapper's
        // supertrait impl. Its outputs can mention an associated type
        // of a field, even when the subtrait method ignores that type.
        if let Some(head) = implements && let Some(decl) = self.traits.get(head) {
            for parent in &decl.supers {
                let parent = super::bound_name(parent);
                for (i, d) in self.decls.iter().enumerate() {
                    let a::Declaration::Impl { implements: Some(name), target: pattern,
                        bounds, generics, .. } = d else { continue };
                    if name != parent || !super::projects(bounds, self.traits) { continue; }
                    let mut given = Vec::new();
                    pair(pattern, target, generics, &mut given);
                    if given.is_empty() { continue; }
                    self.visit(i, depth + 1)?;
                    for path in self.paths[i].paths.as_ref()? {
                        let (root, rest) = path.split_once('.')?;
                        let (_, arg) = given.iter().find(|(n, _)| *n == root)?;
                        prefixes(&mut paths, &format!("{arg}.{rest}"));
                    }
                }
            }
        }
        for (m, _) in methods {
            let used = self.function(m, depth, (generics, bounds));
            for p in used.paths? {
                if generics.iter().any(|n| p.strip_prefix(n).is_some_and(|s| s.starts_with('.'))) {
                    paths.insert(p);
                }
            }
        }
        header(&mut paths, generics, bounds, self.data)?;
        Some(paths)
    }

    fn function(&mut self, f: &'a a::Function, depth: usize, owner: Binders<'a>) -> Demand {
        let families = super::families::requested_by(&f.bounds, self.traits);
        let simple = !f.name.contains('$');
        if !simple && !families { return Demand::default(); }
        let mut uses = Uses { f, owner, paths: Paths::new(), locals: Vec::new(), depth, clients: self,
            families, complete: simple, applications: Vec::new() };
        let complete = uses.collect().is_some() && uses.complete;
        Demand { paths: complete.then_some(uses.paths), applications: uses.applications }
    }
}

fn applied(premises: &[(a::Type, Vec<String>)], traits: &super::Traits) -> bool {
    premises.iter().any(|(_, bs)| bs.iter().any(|b|
        traits.get(super::bound_name(b)).is_some_and(|t| !t.outputs.is_empty())))
}

pub(super) fn functions(decls: &[a::Declaration], data: &[a::DataBounds], traits: &super::Traits) -> Vec<Demand> {
    let mut clients = Clients { data, traits, decls, known: vec![false; decls.len()], paths: vec![Demand::default(); decls.len()] };
    for (i, d) in decls.iter().enumerate() {
        let (bounds, premises) = match d {
            a::Declaration::Function(f) => (&f.bounds, &f.predicates),
            a::Declaration::Impl { bounds, predicates, .. } => (bounds, predicates),
            _ => continue,
        };
        if super::projects(bounds, traits) || applied(premises, traits) { clients.visit(i, 0); }
    }
    clients.paths
}

pub(super) fn leaf_paths(f: &a::Function, data: &[a::DataBounds], traits: &super::Traits) -> Demand {
    Clients { data, traits, decls: &[], known: Vec::new(), paths: Vec::new() }.function(f, 0, (&[], &[]))
}

// A formal can reach a parameter inside a named application, e.g.
// the D in &Bag<D>. This only transfers requests. Equalities between
// different occurrences of D are checked by ordinary argument inference.
fn pair<'a>(formal: &'a a::Type, actual: &a::Type, binders: &[String], out: &mut Vec<(&'a str, String)>) {
    use a::Type as T;
    match (formal, actual) {
        (T::Borrow { inner: left, .. }, T::Borrow { inner: right, .. }) => pair(left, right, binders, out),
        (T::Named(n, args), _) if args.is_empty() && binders.contains(n) => {
            out.push((n, layout_subject(actual)));
        }
        (T::Named(f, left), T::Named(g, right)) if f == g => {
            let types = |t: &&T| !matches!(t, T::Lifetime(_));
            for (formal, actual) in left.iter().filter(types).zip(right.iter().filter(types)) {
                pair(formal, actual, binders, out);
            }
        }
        (T::Array { element: left, .. }, T::Array { element: right, .. }) | (T::Slice(left), T::Slice(right)) =>
            pair(left, right, binders, out),
        _ => {}
    }
}

// Each local names its receiver path, if any. In particular, a value
// returned by d.table() carries D.Table through further calls.
type Binders<'a> = (&'a [String], &'a [Vec<String>]);

struct Uses<'a, 'b> {
    owner: Binders<'a>,
    f: &'a a::Function,
    locals: Vec<(&'a str, Option<String>, Option<a::Type>)>,
    paths: Paths,
    applications: Vec<a::Type>,
    families: bool,
    complete: bool,
    depth: usize,
    clients: &'b mut Clients<'a>,
}

fn named(mut t: &a::Type) -> Option<&str> {
    while let a::Type::Borrow { inner, .. } = t { t = inner; }
    match t { a::Type::Named(n, args) if args.is_empty() => Some(n), _ => None }
}

impl<'a> Uses<'a, '_> {
    fn bounds(&self, root: &str) -> Option<&'a [String]> {
        let f = self.f;
        for (names, bounds) in [(&f.generics[..], &f.bounds[..]), self.owner] {
            if let Some(i) = names.iter().position(|n| n == root) { return Some(&bounds[i]); }
        }
        None
    }

    fn collect(&mut self) -> Option<()> {
        let f = self.f;
        for ty in f.parameters.iter().map(|(_, t)| t).chain([&f.result]) {
            self.annotation(ty)?;
        }
        predicates(&f.predicates, &mut |ty| self.annotation(ty))?;
        for e in &f.requires { self.value(e)?; }
        for post in &f.ensures {
            let a::PostconditionKind::Predicate(e) = &post.kind else { return None };
            self.value(e)?;
        }
        self.block(&f.body)?;
        header(&mut self.paths, &f.generics, &f.bounds, self.clients.data)
    }

    fn annotation(&mut self, ty: &a::Type) -> Option<()> {
        if demand(&mut self.paths, ty, self.clients.data).is_none() {
            if !self.families { return None; }
            self.complete = false;
        }
        if self.families {
            if ty.quantified_family() {
                // The declaration checks the formation premises. A
                // caller needs only the head identifying its slot.
                let mut key = ty.clone();
                self.clients.traits.synonyms.ranked_head(&mut key, |_| {});
                super::families::collect(&mut self.applications, &key);
            } else {
                super::families::collect(&mut self.applications, ty);
            }
        }
        Some(())
    }

    fn block(&mut self, body: &'a [a::Statement]) -> Option<()> {
        use a::Statement as S;
        let start = self.locals.len();
        for stmt in body {
            match stmt {
                S::Proof(steps) if steps.iter().all(|s| matches!(s, a::ProofStep::Auto)) => {}
                S::Return(None, _) | S::Break(_) | S::Continue(_) | S::Unreachable(_) => {}
                S::Return(Some(value), _) | S::Expr(value) | S::Assert(value) => { self.value(value)?; }
                S::Bind { name, ty, value, .. } => {
                    let mut path = self.value(value)?;
                    if let Some(ty) = ty {
                        self.annotation(ty)?;
                        path = named(ty).map(str::to_owned);
                    }
                    let actual = ty.clone().or_else(|| {
                        if self.families || path.is_none() { self.operand(value, &path) }
                        else { None }
                    });
                    self.locals.push((name, path, actual));
                }
                S::If { condition, yes, no, .. } => {
                    self.value(condition)?;
                    self.block(yes)?;
                    self.block(no)?;
                }
                S::Block(body) => self.block(body)?,
                S::While { condition, body, invariants, .. } if invariants.is_empty() => {
                    self.value(condition)?;
                    self.block(body)?;
                }
                S::Assign { target, value, .. } => { self.value(target)?; self.value(value)?; }
                S::Match { value, arms, .. } => {
                    let path = self.value(value)?;
                    let subject = self.operand(value, &path);
                    for arm in arms {
                        let start = self.locals.len();
                        if arm.nested.is_some() || !arm.open.is_empty() || self.families { self.complete = false; }
                        if let Some(name) = &arm.binding {
                            let ty = subject.as_ref().and_then(|t| self.payload(t, &arm.variant));
                            let path = ty.as_ref().and_then(named).map(str::to_owned);
                            self.locals.push((name, path, ty));
                        }
                        self.locals.extend(arm.open.iter().map(|n| (n.as_str(), None, None)));
                        self.block(&arm.body)?;
                        self.locals.truncate(start);
                    }
                }
                _ if self.families => self.complete = false,
                _ => return None,
            }
        }
        self.locals.truncate(start);
        Some(())
    }

    // The origin of a payload path is the matched value. A reference
    // changes its access mode, but the output still belongs to that sum.
    fn payload(&self, mut ty: &a::Type, tag: &str) -> Option<a::Type> {
        while let a::Type::Borrow { inner, .. } = ty { ty = inner; }
        let a::Type::Named(owner, args) = ty else { return None };
        let tag = tag.rsplit('.').next()?;
        match (owner.as_str(), tag) {
            ("Option", "Some") | ("Result", "Ok") => return args.first().cloned(),
            ("Result", "Err") => return args.get(1).cloned(),
            _ => {}
        }
        self.clients.decls.iter().find_map(|d| {
            let a::Declaration::Sum { name, generics, variants, .. } = d else { return None };
            if owner != name { return None; }
            let t = variants.iter().find(|(n, _)| n == tag)?.1.as_ref()?;
            let given = args.iter().filter(|t| !matches!(t, a::Type::Lifetime(_)));
            Some(super::for_type(t, &generics.iter().cloned().zip(given.cloned()).collect()))
        })
    }

    // Outer None means resolution needs more information. Inner None
    // means the expression makes no further receiver path available.
    fn value(&mut self, e: &'a a::Expr) -> Option<Option<String>> {
        let resolved = self.expression(e);
        if self.families && resolved.is_none() {
            self.complete = false;
            return Some(None);
        }
        resolved
    }

    // A qualified read spells the whole subject without a value
    // operand. Schedule the same slots as an explicit projected
    // length. Selection still checks the application at the use.
    fn scalar_read(&mut self, root: &str, key: &str, head: Option<&str>) -> Option<()> {
        let path = if let Some(bounds) = self.bounds(root) {
            if crate::parser::const_generics::scalar_bound(bounds).is_some() { return Some(()); }
            std::borrow::Cow::Borrowed(root)
        } else if head.is_some() && (root.starts_with('&') || root.contains('<')) {
            let receiver = crate::parser::parse_type(root).ok()?;
            self.annotation(&receiver)?;
            std::borrow::Cow::Owned(layout_subject(&receiver))
        } else { return Some(()) };
        self.paths.insert(format!("{path}.#extent#{key}"));
        self.paths.insert(format!("{path}.#flag#{key}"));
        Some(())
    }

    fn expression(&mut self, e: &'a a::Expr) -> Option<Option<String>> {
        use a::Expression as E;
        match &e.kind {
            E::Name(n) => {
                if let Some((_, path, _)) = self.locals.iter().rev().find(|(l, ..)| *l == n) {
                    return Some(path.clone());
                }
                Some(self.f.parameters.iter().find(|(p, _)| p == n).and_then(|(_, t)| named(t)).map(str::to_owned))
            }
            E::Field(x, item) => {
                if let E::Name(root) = &x.kind
                    && !self.f.parameters.iter().any(|(n, _)| n == root)
                {
                    // A contract can be the only use of a scalar.
                    let read = item.strip_prefix("#from#").and_then(|s| s.rsplit_once('#'));
                    if let Some((bound, _)) = read {
                        bound_terms(bound, &mut |ty| self.annotation(ty))?;
                    }
                    self.scalar_read(root, item.rsplit('#').next()?, read.map(|(head, _)| head))?;
                }
                self.value(x)?;
                Some(self.field_path(e))
            }
            E::Binary(_, x, y) => {
                for operand in [x.as_ref(), y.as_ref()] {
                    if let Some(path) = self.value(operand)? {
                        let root = path.split('.').next()?;
                        if self.bounds(root).is_some() { return None; }
                    }
                }
                Some(None)
            }
            E::Labelled(_, x) | E::Unary("move" | "&" | "&mut" | "*", x) => self.value(x),
            E::Bool(_) | E::Integer(_) | E::Unit | E::Float(_) | E::SourceSite(_) => Some(None),
            E::Array(items) => {
                for value in items { self.value(value)?; }
                Some(None)
            }
            E::Repeat(value, count) => {
                if let a::Count::Open(ty) = count { self.annotation(ty)?; }
                self.value(value)?;
                Some(None)
            }
            E::Index(container, i) => {
                self.value(container)?;
                self.value(i)?;
                Some(None)
            }
            E::Record(fields) => {
                for (_, value) in fields { self.value(value)?; }
                Some(None)
            }
            E::Inject(_, held) => {
                if let Some(value) = held { self.value(value)?; }
                Some(None)
            }
            E::Call(callee, args) => match &callee.kind {
                E::Field(x, method) => {
                    // Constant preparation turns T.WIDTH into a static
                    // accessor. It has no value receiver to infer. A
                    // comparison can still depend on its size witness.
                    if args.is_empty() && let Some((head, key)) = method.rsplit_once("#const#")
                        && let E::Name(root) = &x.kind {
                        if let Some(bound) = head.strip_prefix("#from#") {
                            bound_terms(bound, &mut |ty| self.annotation(ty))?;
                        }
                        self.scalar_read(root, key, head.strip_prefix("#from#"))?;
                        return Some(None);
                    }
                    let path = self.value(x)?;
                    let mut given = Vec::new();
                    for arg in args {
                        let found = self.value(arg)?;
                        given.push(self.operand(arg, &found));
                    }
                    if let Some(name) = &path && self.bounds(name.split('.').next()?).is_some() {
                        return self.method(path?, method, args.len(), &given);
                    }
                    let receiver = self.operand(x, &path)?;
                    self.on_record(&receiver, method)
                }
                E::Name(function) => self.call(function, args),
                _ => None,
            },
            E::Conditional(c, a, b) => {
                self.value(c)?;
                let path = self.value(a)?;
                (path == self.value(b)?).then_some(path)
            }
            _ => None,
        }
    }

    // A receiver path follows through references. A type argument
    // preserves the actual type, including the reference itself.
    fn operand(&self, e: &a::Expr, path: &Option<String>) -> Option<a::Type> {
        use a::{Expression as E, Type as T};
        match &e.kind {
            E::Name(n) => {
                if let Some((_, _, ty)) = self.locals.iter().rev().find(|(k, ..)| *k == n) {
                    return ty.clone();
                }
                if let Some((_, ty)) = self.f.parameters.iter().find(|(k, _)| k == n) {
                    return Some(ty.clone());
                }
            }
            E::Labelled(_, inner) | E::Unary("move", inner) => return self.operand(inner, path),
            E::Unary("&" | "&mut", inner) => {
                let mutable = matches!(&e.kind, E::Unary("&mut", _));
                return Some(T::borrow(mutable, self.operand(inner, path)?));
            }
            E::Array(items) if !self.families => {
                let element = self.operand(items.first()?, &None)?;
                return Some(T::Array { element: Box::new(element), length: items.len() as u64 });
            }
            E::Bool(_) => return Some(T::Named("Bool".into(), vec![])),
            E::Integer(_) => return Some(T::Named("U64".into(), vec![])),
            _ => {}
        }
        Some(T::Named(path.clone()?, Vec::new()))
    }

    // Follow stored fields through named applications in the caller's
    // scope. Use each record's own formals when descending a layer.
    fn field_path(&self, mut e: &a::Expr) -> Option<String> {
        let mut fields = Vec::new();
        while let a::Expression::Field(base, field) = &e.kind {
            fields.push(field);
            e = base;
        }
        let a::Expression::Name(name) = &e.kind else { return None };
        if self.locals.iter().any(|(n, ..)| *n == name) { return None; }
        let mut ty = self.f.parameters.iter().find(|(n, _)| n == name)?.1.clone();
        for field in fields.into_iter().rev() {
            while let a::Type::Borrow { inner, .. } = ty { ty = *inner; }
            let a::Type::Named(owner, args) = ty else { return None };
            let (formal, value) = self.clients.decls.iter().find_map(|d| {
                let a::Declaration::Record { name, fields, generics, .. } = d else { return None };
                if name != &owner { return None; }
                Some((generics, &fields.iter().find(|(n, _)| n == field)?.1))
            })?;
            let given = args.into_iter().filter(|t| !matches!(t, a::Type::Lifetime(_)));
            let names = formal.iter().cloned().zip(given).collect();
            ty = super::for_type(value, &names);
        }
        named(&ty).map(str::to_owned)
    }

    // Map the chosen block's formal receiver arguments, including
    // projections used only inside the method. This is demand discovery.
    // The checker still has to select and justify the actual impl.
    fn on_record(&mut self, mut ty: &a::Type, written: &str) -> Option<Option<String>> {
        while let a::Type::Borrow { inner, .. } = ty { ty = inner; }
        if matches!(ty, a::Type::Array { .. } | a::Type::Slice(_)) && written == "len" {
            return Some(None);
        }
        let a::Type::Named(owner, args) = ty else { return None };
        let mut blocks = self.clients.decls.iter().enumerate().filter_map(|(i, d)| {
            let a::Declaration::Impl { target: a::Type::Named(name, params), bounds, generics, methods, .. } = d else { return None };
            if name != owner { return None; }
            let m = &methods.iter().find(|(f, _)| f.name == written)?.0;
            Some((i, params, bounds, generics, m))
        });
        let (i, params, bounds, generics, m) = blocks.next()?;
        if blocks.next().is_some() || !m.generics.is_empty() { return None; }
        let mut names = BTreeMap::new();
        for (formal, actual) in params.iter().zip(args) {
            if let Some(n) = named(formal) && generics.iter().any(|g| g == n) {
                names.insert(n.to_owned(), actual.clone());
            }
        }
        if names.len() != generics.len() { return None; }
        if super::projects(bounds, self.clients.traits) {
            self.clients.visit(i, self.depth + 1)?;
            for path in self.clients.paths[i].paths.as_ref()? {
                let (root, suffix) = path.split_once('.')?;
                let base = named(names.get(root)?)?;
                prefixes(&mut self.paths, &format!("{base}.{suffix}"));
            }
        }
        Some(named(&super::for_type(&m.result, &names)).map(str::to_owned))
    }

    fn method(&mut self, mut path: String, written: &str, args: usize, given: &[Option<a::Type>]) -> Option<Option<String>> {
        let method = super::bound_name(written);
        let mut parts = path.split('.');
        let root = parts.next()?;
        let initial = self.bounds(root)?;
        let mut bounds = initial;
        let traits = self.clients.traits;
        for part in parts {
            let mut items = bounds.iter().filter_map(|b| traits.get(b)?.outputs.iter().find(|o| o.name == part));
            bounds = &items.next()?.bounds;
            if items.next().is_some() { return None; }
        }
        let extra = initial.iter().filter_map(|clause| clause.split_once(": "))
            .filter(|(key, _)| path.strip_prefix(root) == Some(*key))
            .flat_map(|(_, value)| value.split(crate::parser::WHERE_BETWEEN));
        let mut matches = bounds.iter().map(String::as_str).chain(extra).filter_map(|b| {
            let decl = traits.get(super::bound_name(b))?;
            Some((b, decl, decl.methods.iter().find(|m| m.name == method)?))
        });
        let (bound, decl, sig) = matches.next()?;
        if matches.next().is_some() || sig.parameters.len() != args + 1 { return None; }
        // A default can be overridden. Its application still needs the
        // family named by the trait signature, even when the remaining
        // caller analysis must fall back to complete projections.
        let mut mapped = None;
        if !decl.generics.is_empty() || !sig.generics.is_empty()
            || !decl.supers.is_empty() && sig.parameters.iter().map(|(_, t)| t).chain([&sig.result]).any(super::defaults::uses_parent)
            || self.families && decl.outputs.iter().any(|o| !o.parameters.is_empty()) {
            let mut map = super::families::arguments(sig, written, 1, given)?;
            map.insert("Self".into(), a::Type::Named(path.clone(), vec![]));
            if !decl.generics.is_empty() {
                let (_, inputs, _) = crate::parser::parse_bound(bound).ok()?;
                if inputs.len() != decl.generics.len() { return None; }
                map.extend(decl.generics.iter().cloned().zip(inputs));
            }
            if self.families {
                for item in decl.outputs.iter().filter(|o| !o.parameters.is_empty()) {
                    let head = a::Type::Named(super::bound_name(bound).into(),
                        decl.generics.iter().map(|g| map[g].clone()).collect());
                    map.insert(format!("Self.{}", item.name), a::Type::Named(
                        format!("#FamilyHead:{}", item.name), vec![map["Self"].clone(), head]));
                }
            }
            // The method's own parameters may project independently
            // of the receiver. Apply its arguments before recording a
            // path, so a coincidentally equal caller name cannot bind it.
            if !sig.predicates.is_empty() || !sig.requires.is_empty() || !sig.ensures.is_empty() { return None; }
            for p in alias(&sig.generics, &sig.bounds, self.clients.data)? {
                let (root, suffix) = p.split_once('.')?;
                prefixes(&mut self.paths, &format!("{}.{}", named(map.get(root)?)?, suffix));
            }
            for ty in sig.parameters.iter().map(|(_, t)| t).chain([&sig.result]) {
                let applied = super::for_type(ty, &map);
                self.annotation(&applied)?;
            }
            mapped = Some(super::for_type(&sig.result, &map));
        }
        // Use the same summary as the lifted signature, including
        // any outputs reached through the bounds of other outputs.
        let needed = decl.interfaces.get(method);
        for item in &decl.outputs {
            if needed.is_some_and(|set| !set.contains(&item.name)) { continue; }
            if !item.parameters.is_empty() || !item.lifetimes.is_empty() { return None; }
            self.paths.insert(format!("{path}.{}", item.name));
        }
        if let Some(mapped) = &mapped { return Some(named(mapped).map(str::to_string)); }
        let result = named(&sig.result);
        if result == Some("Self") { return Some(Some(path)); }
        let Some(next) = result.and_then(|r| r.strip_prefix("Self.")) else { return Some(None) };
        path.push('.');
        path.push_str(next);
        prefixes(&mut self.paths, &path);
        Some(Some(path))
    }

    fn call(&mut self, written: &str, args: &'a [a::Expr]) -> Option<Option<String>> {
        let name = super::bound_name(written);
        // These calls are introduced during lifting. Their declarations
        // have no value parameters or method bodies. Each obligation is
        // on the explicit output, receiver or trait argument it names.
        if args.is_empty() && name.contains("#requires#") {
            let (_, types, _) = crate::parser::parse_bound(written).ok()?;
            for ty in &types { self.annotation(ty)?; }
            return Some(None);
        }
        let mut actual = Vec::new();
        if self.families {
            for arg in args { actual.push(self.value(arg)?); }
        }
        // A variant supplies a value, with no independent body whose
        // projection requirements might have to be carried to the caller.
        if matches!(name, "Some" | "Ok" | "Err") && args.len() == 1 {
            if !self.families { self.value(&args[0])?; }
            return Some(None);
        }
        let mut choices = self.clients.decls.iter().enumerate().filter_map(|(i, d)| match d {
            a::Declaration::Function(f) if f.name == name => Some((i, f)),
            _ => None,
        });
        let (i, f) = choices.next()?;
        if choices.next().is_some() || args.len() != f.parameters.len() { return None; }
        let mut given = Vec::new();
        for (index, (arg, (_, ty))) in args.iter().zip(&f.parameters).enumerate() {
            let path = if self.families { actual[index].clone() } else { self.value(arg)? };
            let bare = named(ty).filter(|n| f.generics.iter().any(|g| g == n));
            let before = given.len();
            if !f.generics.is_empty() && (bare.is_none() || !self.f.predicates.is_empty())
                && let Some(actual) = self.operand(arg, &path) {
                pair(ty, &actual, &f.generics, &mut given);
            }
            if given.len() == before && let (Some(formal), Some(path)) = (bare, path) {
                given.push((formal, path));
            }
        }
        let apply = |path: &str| -> Option<String> {
            let (root, tail) = path.split_once('.').unwrap_or((path, ""));
            let (_, base) = given.iter().find(|(n, _)| *n == root)?;
            Some(if tail.is_empty() { base.clone() } else { format!("{base}.{tail}") })
        };
        if super::projects(&f.bounds, self.clients.traits) || applied(&f.predicates, self.clients.traits) {
            // A self-edge with the identity substitution adds no demand.
            // Keep explicit remappings and uncertain inputs conservative.
            if std::ptr::eq(f, self.f) && !written.contains('<') && !self.families
                && f.generics.iter().all(|g| apply(g).as_ref() == Some(g)) {
                return Some(named(&f.result).and_then(apply));
            }
            let operands = args.iter().zip(&actual).map(|(arg, path)| self.operand(arg, path)).collect::<Vec<_>>();
            let visited = self.clients.visit(i, self.depth + 1);
            let needs = &self.clients.paths[i];
            if self.families && !needs.applications.is_empty()
                && let Some(map) = super::families::arguments(f, written, 0, &operands) {
                for ty in &needs.applications {
                    let applied = super::families::forward(ty, f, self.clients.traits, &map);
                    // A nominal receiver has no caller slot, even when
                    // applied to some of the caller's parameters. Its
                    // impl must still meet the premises at the call.
                    if let a::Type::Named(name, args) = &applied && name.starts_with("#as:")
                        && let Some(a::Type::Named(root, _)) = args.first()
                        && !root.contains('.') && self.bounds(root).is_none() {
                        continue;
                    }
                    super::families::collect(&mut self.applications, &applied);
                }
            }
            visited?;
            for p in needs.paths.as_ref()? { prefixes(&mut self.paths, &apply(p)?); }
        }
        Some(named(&f.result).and_then(apply))
    }
}
