//! Transparent spelling differences in an associated equation. This is a
//! comparison of terms in *one* declaration. Keep a written term for the
//! ordinary formation checker. In particular, reducing Id<T: Tag> to T
//! must never discharge the obligation T: Tag.
use super::a::{Declaration, Program, Type};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

struct Alias {
    inputs: Vec<String>,
    body: Type,
    checked: bool,
    restricted: bool,
    projected: bool,
}

#[derive(Default, Clone)]
pub(super) struct Synonyms(Option<Arc<BTreeMap<String, Alias>>>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep { Left, Right, Both }

#[derive(Clone, Copy, Default)]
enum Site<'a> {
    #[default]
    Equation,
    View,
    Receiver(&'a [String]),
}

#[derive(Default)]
struct Expansion<'a> {
    visits: usize,
    required: Vec<Type>,
    site: Site<'a>,
}

impl Synonyms {
    pub(super) fn new(program: &Program) -> Self {
        let checked: BTreeSet<_> = program.data_bounds.iter().map(|d| &d.name).collect();
        let mut all = BTreeMap::new();
        for d in &program.declarations {
            let Declaration::Alias { name, lifetimes, generics, ty } = d else { continue };
            // An opaque declaration has a nominal identity. Compiler
            // witnesses and associated projections need their own scope.
            if name.contains('#') || matches!(ty, Type::Named(n, _) if n.starts_with("#Opaque")) { continue; }
            // An impl can name a closed instance with scalar arguments.
            // Keep the narrower comparison domain for equations.
            let restricted = super::defaults::mentions(ty, &|n| n.contains('#') || n.contains('.'));
            let projected = restricted && super::defaults::mentions(ty, &|n| !super::a::fixed_view_head(n));
            let inputs: Vec<_> = lifetimes.iter().chain(generics).cloned().collect();
            // A phantom argument must still be formed even if the target
            // erases it. Keep that application, just like a bounded one.
            let checked = checked.contains(name) || !lifetimes.is_empty()
                || generics.iter().any(|p| !super::defaults::mentions(ty, &|n| n == p));
            all.insert(name.clone(), Alias { inputs, body: ty.clone(), checked, restricted, projected });
        }
        Self((!all.is_empty()).then(|| Arc::new(all)))
    }

    /// File a trait implementation under the receiver seen by lookup.
    /// Do this before checking key laws and allocating method names. Keep
    /// the source application for formation, contracts and method bodies.
    /// Use declaration position because a derive can share a source span.
    pub(super) fn receivers(&self, program: &mut Program) -> Result<BTreeMap<usize, Type>, super::Diagnostic> {
        let mut written = BTreeMap::new();
        let Some(aliases) = &self.0 else { return Ok(written) };
        for (index, d) in program.declarations.iter_mut().enumerate() {
            let Declaration::Impl { implements: Some(_), target, generics, span, .. } = d else { continue };
            // Even when the outer name is unchanged, a pointee or
            // argument alias can hide a fixed lifetime or erase a slot.
            if !super::defaults::mentions(target, &|n| aliases.contains_key(n)) { continue; }
            let mut expansion = Expansion { site: Site::Receiver(generics), ..Expansion::default() };
            let Some(head) = expansion.read(target, aliases, &[], &[], 0) else {
                return Err(super::refuse(span, "this impl needs an acyclic receiver alias with all its arguments"));
            };
            if head == *target { continue; }
            if matches!(&head, Type::Named(n, _) if n.contains('.') || n.starts_with("#Read#")) {
                return Err(super::refuse(span, "a projection cannot determine the receiver of an impl"));
            }
            written.insert(index, std::mem::replace(target, head));
        }
        Ok(written)
    }

    /// For indexing a nominal receiver only. Keep the written type
    /// in the application so formation checks every alias obligation.
    pub(super) fn subject(&self, ty: &Type) -> Option<Type> {
        let Some(aliases) = &self.0 else { return Some(ty.clone()) };
        Expansion::default().read(ty, aliases, &[], &[], 0)
    }

    /// Preserve the application of an alias whose body needs a
    /// projection witness. A concrete scalar already has a fixed key.
    /// The original application is checked separately by formation.
    pub(super) fn fixed(&self, args: &[Type]) -> Option<Vec<Type>> {
        let Some(aliases) = &self.0 else { return Some(args.to_vec()) };
        let mut expansion = Expansion { site: Site::View, ..Expansion::default() };
        args.iter().map(|ty| expansion.read(ty, aliases, &[], &[], 0)).collect()
    }

    /// The clause disappears when its slot is chosen. Keep each
    /// stronger spelling for formation before using the underlying
    /// trait input as the same key here and in demand collection.
    pub(super) fn ranked_head(&self, ty: &mut Type, mut require: impl FnMut(Type)) {
        let Some(aliases) = &self.0 else { return };
        let Type::Named(name, args) = ty else { return };
        if !name.starts_with("#as:") { return; }
        let Some(Type::Named(_, inputs)) = args.get_mut(1) else { return };
        for term in inputs {
            let mut expansion = Expansion::default();
            if let Some(base) = expansion.read(term, aliases, &[], &[], 0)
                && !expansion.required.is_empty() {
                require(std::mem::replace(term, base));
            }
        }
    }

    /// True when checking the first term also checks the second. A use
    /// may qualify an existing premise, never add a hidden obligation.
    pub(super) fn covers(&self, first: &Type, second: &Type) -> bool {
        let (Type::Named(name, a), Type::Named(other, b)) = (first, second) else { return false };
        name == other && self.covers_inputs(a, b)
    }

    pub(super) fn covers_inputs(&self, a: &[Type], b: &[Type]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.keep(x, y) == Some(Keep::Left))
    }

    /// Keep the application that requires more evidence. Incomparable
    /// sets of formation requirements cannot justify a single spelling.
    pub(super) fn keep(&self, left: &Type, right: &Type) -> Option<Keep> {
        if left == right { return Some(Keep::Left); }
        let aliases = self.0.as_ref()?;
        let mut a = Expansion::default();
        let mut b = Expansion::default();
        let x = a.read(left, aliases, &[], &[], 0)?;
        let y = b.read(right, aliases, &[], &[], 0)?;
        if x != y { return None; }
        if b.required.iter().all(|t| a.required.contains(t)) { return Some(Keep::Left); }
        if a.required.iter().all(|t| b.required.contains(t)) { return Some(Keep::Right); }
        Some(Keep::Both)
    }

    pub(super) fn same_inputs(&self, a: &[Type], b: &[Type]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.keep(x, y).is_some())
    }

    pub(super) fn combine(&self, left: &mut [Type], right: &[Type]) -> bool {
        if left == right { return true; }
        if left.len() != right.len() { return false; }
        let Some(choices) = left.iter().zip(right).map(|(a, b)| self.keep(a, b)).collect::<Option<Vec<_>>>() else {
            return false;
        };
        if choices.contains(&Keep::Both) { return false; }
        for ((x, y), replace) in left.iter_mut().zip(right).zip(choices) {
            if replace == Keep::Right { *x = y.clone(); }
        }
        true
    }
}

impl Expansion<'_> {
    fn read(&mut self, ty: &Type, aliases: &BTreeMap<String, Alias>, parameters: &[String], actual: &[Type], depth: usize) -> Option<Type> {
        self.visits += 1;
        if self.visits > 4096 || depth > 64 { return None; }
        // An actual is already in the caller's scope. Traverse it only
        // to charge for duplication, without substituting it a second time.
        let name = match ty {
            Type::Lifetime(l) => Some(l),
            Type::Named(n, args) if args.is_empty() => Some(n),
            _ => None,
        };
        if let Some(i) = name.and_then(|n| parameters.iter().position(|p| p == n)) {
            return self.read(&actual[i], aliases, &[], &[], depth + 1);
        }
        let mut child = |t: &Type| self.read(t, aliases, parameters, actual, depth + 1);
        Some(match ty {
            Type::Named(n, args) => {
                let args: Vec<_> = args.iter().map(&mut child).collect::<Option<_>>()?;
                let visible = |alias: &&Alias| match self.site {
                    Site::Receiver(binders) => !binders.contains(n),
                    Site::Equation => !alias.restricted,
                    Site::View => !alias.projected,
                };
                let Some(alias) = aliases.get(n).filter(visible) else { return Some(Type::Named(n.clone(), args)); };
                if alias.inputs.len() != args.len() || alias.inputs.iter().zip(&args)
                    .any(|(p, t)| p.starts_with('\'') != matches!(t, Type::Lifetime(_))) { return None; }
                if alias.checked && matches!(self.site, Site::Equation) { self.required.push(Type::Named(n.clone(), args.clone())); }
                self.read(&alias.body, aliases, &alias.inputs, &args, depth + 1)?
            }
            Type::Borrow { mutable, inner, lifetime } => {
                let lifetime = match lifetime {
                    Some(l) => {
                        let Type::Lifetime(l) = child(&Type::Lifetime(l.clone()))? else { return None };
                        Some(l)
                    }
                    None => None,
                };
                Type::Borrow { mutable: *mutable, inner: Box::new(child(inner)?), lifetime }
            }
            Type::Array { element, length } => Type::Array { element: Box::new(child(element)?), length: *length },
            Type::Slice(t) => Type::Slice(Box::new(child(t)?)),
            Type::Record(fields) => Type::Record(fields.iter().map(|(n, t)| Some((n.clone(), child(t)?))).collect::<Option<_>>()?),
            Type::Union(items) => Type::Union(items.iter().map(|(n, t)| Some((n.clone(), match t {
                Some(t) => Some(child(t)?), None => None,
            }))).collect::<Option<_>>()?),
            Type::Unit | Type::Lifetime(_) => ty.clone(),
        })
    }
}
