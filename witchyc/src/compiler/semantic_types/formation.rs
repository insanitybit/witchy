//! Formation of a bounded data type. A field can use an associated
//! output without making that output a caller-chosen type argument.
use super::*;
use crate::compiler::impls::{Associated, AssociatedValue, ConstInterval, Impls, Own, Predicate, IMPL};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
struct Scope {
    names: Vec<String>,
    bounds: Vec<Vec<String>>,
    projections: Vec<Associated>,
    conditions: Vec<Predicate>,
    reduced: Vec<(usize, Ty)>,
}

#[derive(Clone, Debug, Default, PartialEq, witchy_library_image::Image)]
pub(super) struct Formation {
    declarations: BTreeMap<String, Arc<a::DataBounds>>,
    scopes: BTreeMap<u32, Arc<Scope>>,
    implementations: Option<Arc<Impls>>,
    header_waits: Option<bool>,
    reach: Arc<crate::compiler::check::Reach>,
    module: Option<u32>,
    depth: usize,
    active: Vec<(String, Vec<Ty>)>,
}

impl Types {
    pub(in crate::compiler) fn data_impls(&self) -> Option<&Impls> {
        self.formation.as_ref()?.implementations.as_deref()
    }

    /// An applied receiver or trait input may itself form a bounded
    /// type. Resolve it in this declaration's scope, with the parameter
    /// kinds and only the preceding equations available.
    pub(in crate::compiler) fn read_projections(&mut self, owner: FunctionId, names: &[String], bounds: &[Vec<String>],
        items: &[a::Projection]) -> Result<Vec<Associated>> {
        self.remember_bounds(owner, names, bounds);
        let mut projections: Vec<Associated> = Vec::with_capacity(items.len());
        let mut equations = None;
        for item in items {
            let p = Associated::read(self, item, owner, names)?;
            // Reference implementations cannot dispatch by lifetime.
            // Check explicit equations after resolving type aliases. An
            // unbound projection is still a slot to solve at the call.
            let slot = |t: Ty| matches!(t, Ty::Param { owner: scope, index } if scope == owner
                && names.get(index as usize).is_some_and(|s| s.contains("#subject#")));
            if matches!(p.receiver, Ty::Borrow { .. }) && !slot(p.ty) && projections.iter().any(|q|
                q.receiver == p.receiver && q.trait_name == p.trait_name && q.arguments == p.arguments
                && q.name == p.name && q.ty != p.ty && !slot(q.ty)) {
                return Err(error(format!("conflicting bindings for `{}.{}` on the same reference implementation", p.trait_name, p.name)));
            }
            // A nominal implementation may fix the output even before
            // its inputs are concrete. Use that answer when reading this
            // declaration's types. Keep the equation and its slot intact
            // so the caller still checks the premise and supplies evidence.
            let reduced = if owner != IMPL && self.nominal(p.receiver).is_some()
                && let Some(impls) = self.formation.as_ref().and_then(|e| e.implementations.clone())
                && let Ok(actual) = impls.project(self, p.receiver, &p.trait_name, &p.arguments, &p.name, None, 0) {
                if let Ty::Param { index, .. } = p.ty && slot(p.ty) {
                    Some((index as usize, actual))
                } else {
                    if actual != p.ty {
                        if self.concrete(actual) && self.concrete(p.ty) {
                            return Err(error(crate::compiler::impls::bound_mismatch_in(
                                self, p.receiver, &p.name, actual, p.ty, Some((owner, names)))));
                        }
                        // All written equations must hold at the same
                        // instantiation. Keep this check local to the
                        // header. No caller or body learns a substitution.
                        let check = equations.get_or_insert_with(|| coherence::Comparison::outputs(owner, names.len()));
                        if !check.equate(self, actual, p.ty)? {
                            let shown = |t| self.display_type(t, owner, names).unwrap_or_else(|_| "a type parameter".into());
                            return Err(error(format!("conflicting or circular binding for `{}.{}`: this implementation gives `{}` where the declaration requires `{}`",
                                shown(p.receiver), p.name, shown(actual), shown(p.ty))));
                        }
                    }
                    None
                }
            } else { None };
            if let Some(scope) = self.formation.as_mut().and_then(|env| env.scopes.get_mut(&owner.0)) {
                let scope = Arc::make_mut(scope);
                if let Some(pair) = reduced { scope.reduced.push(pair); }
                scope.projections.push(p.clone());
            }
            projections.push(p);
        }
        Ok(projections)
    }

    fn remember_bounds(&mut self, owner: FunctionId, names: &[String], bounds: &[Vec<String>]) {
        if let Some(env) = &mut self.formation && (!bounds.is_empty() || owner == IMPL) {
            env.scopes.insert(owner.0, Arc::new(Scope { conditions: Vec::new(), names: names.to_vec(), bounds: bounds.to_vec(), projections: Vec::new(), reduced: Vec::new() }));
        }
    }

    pub(in crate::compiler) fn parameter_type(&self, owner: FunctionId, index: usize, names: &[String]) -> Ty {
        if names.get(index).is_some_and(|n| n.contains("#subject#"))
            && let Some(scope) = self.formation.as_ref().and_then(|e| e.scopes.get(&owner.0))
            && let Some((_, ty)) = scope.reduced.iter().find(|(i, _)| *i == index) {
            return *ty;
        }
        Ty::Param { owner, index: index as u32 }
    }

    /// Only an explicit equation can further constrain the implementation's
    /// answer. A fresh output slot for a constructed subject has no such fact.
    pub(in crate::compiler) fn written_output(&self, owner: FunctionId, ty: Ty) -> bool {
        if owner == IMPL { return false; }
        let Some(scope) = self.formation.as_ref().and_then(|e| e.scopes.get(&owner.0)) else { return false };
        !matches!(ty, Ty::Param { owner: who, index } if who == owner
            && scope.names.get(index as usize).is_some_and(|n| n.contains("#subject#")))
    }

    /// Add the family's own scalar and type binders only while reading
    /// this equation. The adjacent equations share the impl's premises
    /// and can use the same parameter positions with different kinds.
    pub(in crate::compiler) fn family_body(&mut self, outer: &[String], params: &[(String, a::FamilyKind)],
        body: &a::Type) -> Result<Ty> {
        let names = outer.iter().cloned().chain(params.iter().map(|(n, _)| n.clone())).collect::<Vec<_>>();
        let saved = self.formation.as_mut().and_then(|env| env.scopes.get_mut(&IMPL.0)).map(|scope| {
            let saved = scope.clone();
            let scope = Arc::make_mut(scope);
            scope.names.clone_from(&names);
            scope.bounds.extend(params.iter().map(|(_, k)| k.bounds()));
            saved
        });
        let result = self.ty_in(body, IMPL, &names);
        if let Some(saved) = saved {
            self.formation.as_mut().unwrap().scopes.insert(IMPL.0, saved);
        }
        result
    }

    pub(in crate::compiler) fn remember_predicates(&mut self, owner: FunctionId, predicates: &[Predicate], direct: usize) {
        let Some(scope) = self.formation.as_mut().and_then(|env| env.scopes.get_mut(&owner.0)) else { return };
        for (i,p) in predicates.iter().enumerate() {
            if i >= direct || p.interval.is_some() {
                Arc::make_mut(scope).conditions.push(p.clone());
            }
        }
    }

    pub(in crate::compiler) fn enter_size_arm(&mut self, owner: FunctionId, fact: Predicate) -> bool {
        let Some(scope) = self.formation.as_mut().and_then(|env| env.scopes.get_mut(&owner.0)) else { return false };
        Arc::make_mut(scope).conditions.push(fact);
        true
    }

    pub(in crate::compiler) fn leave_size_arm(&mut self, owner: FunctionId) {
        let scope = self.formation.as_mut().unwrap().scopes.get_mut(&owner.0).unwrap();
        Arc::make_mut(scope).conditions.pop().expect("entered size arm");
    }

    pub(in crate::compiler) fn forget_impl_bounds(&mut self) {
        if let Some(env) = &mut self.formation { env.scopes.remove(&IMPL.0); }
    }

    pub(super) fn declare_data(&mut self, program: &a::Program) {
        if program.data_bounds.is_empty()
            && !program.type_uses.iter().any(|(n, _)| n.starts_with("#extent#"))
            && !program.declarations.iter().any(|d| matches!(d, a::Declaration::Function(f)
                if f.projections.iter().any(|p| matches!(&p.receiver, a::ProjectionRoot::Applied(t)
                    if matches!(t.as_ref(), a::Type::Named(..)))))) { return; }
        let mut env = Formation { reach: Arc::new(crate::compiler::check::Reach::of(program)), ..Formation::default() };
        for data in &program.data_bounds {
            env.declarations.insert(data.name.clone(), Arc::new(data.clone()));
        }
        self.formation = Some(Box::new(env));
    }

    pub(in crate::compiler) fn formation_module(&mut self, module: Option<u32>) {
        if let Some(env) = &mut self.formation { env.module = module; }
    }

    pub(in crate::compiler) fn available_impls(&mut self, impls: Impls) {
        let env = self.formation.as_mut().expect("collecting bounded declarations");
        env.implementations = Some(Arc::new(impls));
        env.header_waits = None;
    }

    pub(super) fn prepare_data(&mut self, program: &a::Program, at: &mut Option<std::ops::Range<usize>>) -> Result<()> {
        if self.formation.is_some() {
            // The premises on an impl header are available before collecting
            // concrete implementations. Do not pick an impl by source order.
            self.available_impls(Impls::default());
            self.formation.as_mut().unwrap().header_waits = Some(false);
            let implementations = match crate::compiler::check::implementations(program, self) {
                Err(_) if self.formation.as_ref().unwrap().header_waits == Some(true) => {
                    // A failure while reading a field can leave the enclosing
                    // record under construction. Start from fresh templates.
                    *self = Self::templates(program, at)?.0;
                    crate::compiler::check::dependent_implementations(program, self)?
                }
                result => result?,
            };
            self.available_impls(implementations);
        }
        if self.formation.is_some() || !program.default_scopes.is_empty() {
            self.check_templates(program, at)?;
        }
        Ok(())
    }

    pub(super) fn bounded(&self, name: &str) -> bool {
        self.formation.as_ref().is_some_and(|env| env.declarations.contains_key(name))
    }

    // A declaration must justify every application under its own premises,
    // even if no caller ever instantiates it. Discard the symbolic layouts
    // afterwards so these local parameter identities cannot escape.
    fn check_templates(&self, program: &a::Program, at: &mut Option<std::ops::Range<usize>>) -> Result<()> {
        let mut scratch = None;
        // When a declaration has no formation predicates, check its
        // defaults here. Otherwise check them under its premises below.
        // Looking a name up only after expansion could capture a caller
        // parameter. A simple default like Self needs no new layout.
        for (i, scope) in program.default_scopes.iter().enumerate() {
            *at = Some(scope.span.clone());
            let owner = FunctionId((program.declarations.len() + i) as u32);
            for term in &scope.terms {
                let resolved = self.resolve_inner(term, Parameters::Names(&scope.names), 0, &mut 0)?;
                match resolved {
                    TemplateType::Base(_) | TemplateType::Param(_) => continue,
                    TemplateType::Scalar(_) | TemplateType::SizeOp(_) | TemplateType::AssociatedSize(_) =>
                        return Err(error("a type parameter needs a type as its default")),
                    _ => {}
                }
                let types = scratch.get_or_insert_with(|| self.clone());
                let file = program.starts.partition_point(|first| *first <= scope.span.start).saturating_sub(1) as u32;
                types.formation_module(Some(file));
                let args = (0..scope.names.len()).map(|index| Ty::Param { owner, index: index as u32 }).collect::<Vec<_>>();
                types.materialize(&resolved, &args)?;
            }
        }
        let Some(env) = &self.formation else { return Ok(()) };
        for (index, declaration) in program.declarations.iter().enumerate() {
            let mut pending = Vec::new();
            let (name, generics, span) = match declaration {
                a::Declaration::Record { name, generics, fields, span, .. } => {
                    pending.extend(fields.iter().map(|(_, ty)| ty));
                    (name, generics, Some(span.clone()))
                }
                a::Declaration::Sum { name, generics, variants, span, .. } => {
                    pending.extend(variants.iter().filter_map(|(_, ty)| ty.as_ref()));
                    (name, generics, Some(span.clone()))
                }
                a::Declaration::Alias { name, generics, ty, .. } => {
                    pending.push(ty);
                    (name, generics, program.type_homes.get(name).map(|&(_, pos)| pos..pos+name.len()))
                }
                _ => continue,
            };
            let mut applications = Vec::new();
            let mut lengths = Vec::new();
            while let Some(ty) = pending.pop() {
                match ty {
                    a::Type::Named(head, _) if head.starts_with("Witchy#Size") => lengths.push(ty),
                    a::Type::Named(head, args) if self.bounded(head) => applications.push((head, args)),
                    a::Type::Named(_, args) => pending.extend(args),
                    a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => pending.push(inner),
                    a::Type::Record(fields) => pending.extend(fields.iter().map(|(_, ty)| ty)),
                    a::Type::Union(variants) => pending.extend(variants.iter().filter_map(|(_, ty)| ty.as_ref())),
                    a::Type::Unit | a::Type::Lifetime(_) => {}
                }
            }
            let data = env.declarations.get(name);
            let receiver_default = match declaration {
                a::Declaration::Alias { ty, .. } if name.starts_with("#Default#trait#") => Some(ty),
                _ => None,
            };
            if applications.is_empty() && lengths.is_empty() && receiver_default.is_none()
                && !data.is_some_and(|d| !d.predicates.is_empty() || !d.type_defaults.is_empty()) { continue; }
            *at = span;
            let types = scratch.get_or_insert_with(|| self.clone());
            types.formation_module(program.type_homes.get(name).map(|&(file, _)| file));
            let owner = FunctionId(index as u32);
            let names = data.map_or(generics, |data| &data.parameters);
            if let Some(data) = data {
                for (i, any) in data.any.iter().enumerate() {
                    if *any { types.declare_any(owner, i as u32); }
                }
                types.read_projections(owner, names, &data.bounds, &data.projections)?;
                if !data.predicates.is_empty() {
                    let terms = crate::compiler::check::requirements(types, owner, names, &[], &data.predicates)?;
                    for p in terms {
                        if sizes::operation(&p.name).is_none() && types.concrete(p.receiver)
                            && p.arguments.iter().all(|&t| types.concrete(t)) {
                            types.require_trait(env.implementations.as_ref().unwrap(), p.receiver,
                                &p.name, &p.arguments, &p.name, p.interval.as_deref(), p.universal, 0)?;
                        }
                    }
                }
            } else if !generics.is_empty() {
                types.remember_bounds(owner, names, &vec![Vec::new(); names.len()]);
            }
            if let Some(data) = data {
                // Defaults align with the last written parameters.
                // Projected outputs follow those parameters in the
                // environment and do not get input defaults.
                let first = data.arity.checked_sub(data.type_defaults.len())
                    .ok_or_else(|| error("more defaults than declared inputs"))?;
                for (i, term) in data.type_defaults.iter().chain(receiver_default).enumerate() {
                    let ty = types.ty_in(term, owner, names)?;
                    let kind = types.scalar_kind(ty);
                    if first + i < data.arity
                        && let Some(expected) = crate::parser::const_generics::scalar_bound(&data.bounds[first + i]) {
                        if kind != Some(expected) { return Err(error("a const default has the wrong scalar kind")); }
                    } else if kind.is_some() {
                        return Err(error("a type parameter needs a type as its default"));
                    }
                }
            }
            for term in lengths { types.ty_in(term, owner, names)?; }
            for (head, args) in applications {
                let given = args.iter().filter(|arg| !matches!(arg, a::Type::Lifetime(_)))
                    .map(|arg| types.ty_in(arg, owner, names)).collect::<Result<Vec<_>>>()?;
                types.data_arguments(head, &given)?;
            }
        }
        Ok(())
    }

    pub(super) fn output_slots(&self, name: &str, params: &mut BTreeMap<String, usize>) {
        if let Some(data) = self.formation.as_ref().and_then(|env| env.declarations.get(name)) {
            for (index, param) in data.parameters.iter().enumerate().skip(data.arity) {
                params.insert(param.clone(), index);
            }
        }
    }

    pub(super) fn data_arguments(&mut self, name: &str, args: &[Ty]) -> Result<Option<Vec<Ty>>> {
        let Some(env) = &mut self.formation else { return Ok(None) };
        let Some(data) = env.declarations.get(name).cloned() else { return Ok(None) };
        let Some(impls) = env.implementations.clone() else {
            return Err(error(format!("cannot form `{name}` while resolving its implementation environment")));
        };
        if env.depth >= 32 { return Err(error("data bound expansion exceeds 32 applications")); }
        let track = data.predicates.iter().any(|(ty,_)|
            !matches!(ty, a::Type::Named(n,_) if n == "Witchy#Operands"));
        if track {
            if env.active.iter().any(|(n, slots)| n == name && slots == args) {
                return Err(error(format!("circular requirement while forming `{name}`")));
            }
            env.active.push((name.to_owned(), args.to_vec()));
        }
        env.depth += 1;
        let result = self.form(&impls, &data, args);
        let env = self.formation.as_mut().unwrap();
        env.depth -= 1;
        if track { env.active.pop(); }
        result.map(Some)
    }

    pub(in crate::compiler) fn data_scalar(&self, name: &str, i: usize) -> Option<&'static str> {
        let data = self.formation.as_ref()?.declarations.get(name)?;
        crate::parser::const_generics::scalar_bound(data.bounds.get(i)?)
    }

    /// Only a checked formation premise can supply the Copy fact on
    /// its own. Ordinary unbounded storage slots can contain owners.
    pub(in crate::compiler) fn data_requires_copy(&self, name: &str, i: usize) -> bool {
        let Some(data) = self.formation.as_ref().and_then(|env| env.declarations.get(name)) else { return false };
        data.bounds.get(i).is_some_and(|bounds| !bounds.is_empty()
            && !data.any[i] && crate::parser::const_generics::scalar_bound(bounds).is_none())
    }

    fn scalar_kind(&self, ty: Ty) -> Option<&'static str> {
        if let Ty::Param { index, .. } = ty {
            let (_, scope) = self.formation_scope(ty)?;
            crate::parser::const_generics::scalar_bound(scope.bounds.get(index as usize)?)
        } else { self.constant(ty).map(Constant::kind) }
    }

    fn form(&mut self, impls: &Impls, data: &a::DataBounds, args: &[Ty]) -> Result<Vec<Ty>> {
        if data.arity != args.len() { return Err(error("data type argument count mismatch")); }
        let mut given = args.to_vec();
        for (index, &ty) in args.iter().enumerate() {
            if let Some(kind) = crate::parser::const_generics::scalar_bound(&data.bounds[index]) {
                if self.scalar_kind(ty) != Some(kind) {
                    if data.name.starts_with("#Read#") {
                        return Err(error(format!("associated type argument {index} must be a const {kind}")));
                    }
                    return Err(error(format!("{} expects a const {kind} argument for {}", data.name, data.parameters[index])));
                }
                continue;
            }
            if self.scalar_kind(ty).is_some() {
                if data.name.starts_with("#Read#") {
                    return Err(error(format!("associated type argument {index} must be a type")));
                }
                return Err(error(format!("{} expects a type argument for {}", data.name, data.parameters[index])));
            }
            let bounds = &data.bounds[index];
            if !bounds.is_empty() {
                // A compiler-generated closure can hold the work a
                // surrounding function accepted. Its callable argument
                // keeps the same copying and authority restrictions.
                let closure = data.name.starts_with("Closure#");
                if closure && bounds.iter().any(|b| crate::compiler::methods::once_bound(b)) {
                    self.work_argument(ty, data.any[index], true)?;
                } else if closure && data.any[index] && bounds.iter().any(|b| crate::compiler::methods::call_bound(b)) {
                    self.held_call_argument(ty, true)?;
                } else {
                    self.function_argument(ty, data.any[index], true)?;
                }
            }
            for bound in &data.bounds[index] {
                self.require_data(impls, ty, bound, &data.parameters, &given, false)?;
            }
        }
        for projection in &data.projections {
            let ty = match &projection.receiver {
                a::ProjectionRoot::Slot(index) => *given.get(*index as usize).ok_or_else(|| error("missing associated receiver"))?,
                a::ProjectionRoot::Applied(source) => {
                    let pattern = self.ty_in(source, IMPL, &data.parameters)?;
                    self.substitute(pattern, IMPL, &given)?
                }
            };
            let scope = self.formation_scope(ty).or_else(|| match projection.receiver {
                a::ProjectionRoot::Slot(_) => None,
                a::ProjectionRoot::Applied(_) => self.parameters_of(ty).into_iter().find_map(|p| self.formation_scope(p)),
            });
            let own = scope.as_ref().map(|(definition, scope)| Own { definition: *definition, projections: &scope.projections });
            let inputs = self.apply_data(&projection.arguments, &data.parameters, &given)?;
            let lending = matches!(&projection.ty, a::Type::Named(slot, inner)
                if inner.is_empty() && data.parameters.get(given.len()) == Some(slot)
                    && data.bounds[given.len()].iter().any(|b| b == crate::compiler::check::LENT));
            let actual = if lending && data.name.starts_with("#Read#")
                && impls.inputs(&projection.trait_name) == Some(inputs.len()) {
                impls.project_step(self, ty, &projection.trait_name, &inputs, &projection.name, own.as_ref())?
            } else {
                impls.project(self, ty, &projection.trait_name, &inputs, &projection.name, own.as_ref(), 0)?
            };
            if !lending && (self.lends(actual) || matches!(actual, Ty::Borrow { .. })) {
                return Err(error("a projected field that borrows needs an explicit lifetime origin"));
            }
            if let a::Type::Named(slot, inner) = &projection.ty
                && inner.is_empty() && data.parameters.get(given.len()) == Some(slot) {
                if let Some(kind) = crate::parser::const_generics::scalar_bound(&data.bounds[given.len()]) {
                    if self.scalar_kind(actual) != Some(kind) {
                        return Err(error("wrong kind of associated dimension"));
                    }
                } else {
                    self.associated_argument(actual, data.any[given.len()], lending)?;
                }
                given.push(actual);
            } else {
                let expected = self.ty_in(&projection.ty, IMPL, &data.parameters)?;
                let want = self.substitute(expected, IMPL, &given)?;
                if want != actual {
                    if let Some(item) = projection.name.strip_prefix("#extent#") {
                        let shown = |t| self.type_name(t).unwrap_or_else(|_| "_".into());
                        return Err(Diagnostic::new("W0402", 0..0, format!(
                            "associated length `{}.{item}` on `{}` expected `{}`, found `{}`",
                            projection.trait_name, data.name, shown(want), shown(actual))));
                    }
                    return Err(error(format!("associated type `{}` does not meet the bound on `{}`", projection.name, data.name)));
                }
            }
        }
        if given.len() != data.parameters.len() { return Err(error("unresolved data projection")); }
        for (operands, bounds) in &data.predicates {
            if !matches!(operands,a::Type::Named(n,_) if n == "Witchy#Operands") { continue; }
            let (x, y, name) = size_test(operands, bounds)?;
            let actual = self.apply_data(&[x.clone(), y.clone()], &data.parameters, &given)?;
            let op = sizes::operation(name).ok_or_else(|| error("unrecognized data size comparison"))?;
            if !self.entails_size(actual[0], op, actual[1])? {
                return Err(error(format!("cannot establish the size relation `{op}` to form `{}` for every allowed argument", data.name)));
            }
        }
        // Resolve projections before instantiating a constructed receiver.
        // An alias has the same obligations as the record or sum it names,
        // even when the expansion does not mention all its arguments.
        for (receiver, bounds) in &data.predicates {
            if matches!(receiver,a::Type::Named(n,_) if n == "Witchy#Operands") { continue; }
            let ty = self.apply_data(std::slice::from_ref(receiver), &data.parameters, &given)?[0];
            let universal = matches!(receiver, a::Type::Borrow { lifetime: Some(l), .. } if l == "'#bound");
            for bound in bounds {
                self.require_data(impls, ty, bound, &data.parameters, &given, universal)?;
            }
        }
        for (index, &ty) in given.iter().enumerate().skip(data.arity) {
            let lending = data.bounds[index].iter().any(|b| b == crate::compiler::check::LENT);
            for bound in &data.bounds[index] {
                if bound == crate::compiler::check::LENT { continue; }
                self.require_data(impls, ty, bound, &data.parameters, &given, lending)?;
            }
        }
        Ok(given)
    }

    fn size_owner(&self, t: Ty) -> Option<FunctionId> {
        match t {
            Ty::Param { owner, .. } => Some(owner),
            _ => match self.constant(t) {
                Some(Constant::Linear { weights, .. }) => weights.keys().map(|(owner, _)| *owner).find(|owner| *owner != constants::SEALED),
                _ => None,
            },
        }
    }

    /// The operands have already been checked, including every nested
    /// intermediate. Normalize this step only after checking the U64
    /// operation in the selecting binder's evidence environment.
    pub(super) fn apply_size(&mut self, op: sizes::Arithmetic, x: Ty, y: Ty) -> Result<Ty> {
        let owner = self.size_owner(x).or_else(|| self.size_owner(y));
        let scope = owner.and_then(|d| self.formation.as_ref()?.scopes.get(&d.0));
        let definition = owner.unwrap_or(IMPL);
        let bounds = scope.map_or(&[][..], |s| s.bounds.as_slice());
        let invalid = || error("an associated size needs U64 operands in the same scope");
        let mut env = match scope {
            Some(s) => self.size_context(definition, bounds, &s.conditions, &s.projections)?,
            None => None,
        }.unwrap_or_default();
        let start = env.ranges.len();
        let mut sealed = Vec::new();
        let left = self.public_size(x, definition, bounds, &mut env, &mut sealed).ok_or_else(invalid)?;
        let right = self.public_size(y, definition, bounds, &mut env, &mut sealed).ok_or_else(invalid)?;
        let form = left.operator(op.symbol(), right, &env).map_err(error)?;
        let (lo, hi) = form.range(&env).ok_or_else(|| error("cannot establish the range of this length"))?;
        let value = if form.factors.is_empty() {
            Constant::Number(lo)
        } else {
            let weights = form.factors.into_iter().map(|(i, k)| {
                if i < start { ((definition, i as u32), k) } else { ((constants::SEALED, sealed[i - start]), k) }
            }).collect();
            Constant::Linear { base: form.base, weights, lo, hi }
        };
        self.intern_constant(value)
    }

    fn entails_size(&self, x: Ty, op: &'static str, y: Ty) -> Result<bool> {
        let definition = self.size_owner(x).or_else(|| self.size_owner(y)).unwrap_or(IMPL);
        let scope = self.formation.as_ref().and_then(|env| env.scopes.get(&definition.0));
        let (bounds, facts) = scope.map_or((&[][..], &[][..]), |s| (s.bounds.as_slice(), s.conditions.as_slice()));
        let projections = scope.map_or(&[][..], |s| s.projections.as_slice());
        let mut domain = self.size_context(definition, bounds, facts, projections)?.unwrap_or_default();
        let mut sealed = Vec::new();
        let Some(left) = self.public_size(x, definition, bounds, &mut domain, &mut sealed) else { return Ok(false) };
        let Some(right) = self.public_size(y, definition, bounds, &mut domain, &mut sealed) else { return Ok(false) };
        domain.entails(&left, op, &right).ok_or_else(|| error("data size bound exceeds the arithmetic budget"))
    }

    fn formation_scope(&self, ty: Ty) -> Option<(FunctionId, Arc<Scope>)> {
        let Ty::Param { owner, .. } = ty else { return None };
        Some((owner, self.formation.as_ref()?.scopes.get(&owner.0)?.clone()))
    }

    fn apply_data(&mut self, arguments: &[a::Type], names: &[String], given: &[Ty]) -> Result<Vec<Ty>> {
        if arguments.is_empty() { return Ok(Vec::new()); }
        let params = names.iter().cloned().enumerate().map(|(i, n)| (n, i)).collect();
        arguments.iter().map(|argument| {
            let term = self.resolve(argument, &params)?;
            self.materialize(&term, given)
        }).collect()
    }

    /// Reading an output is also a use of the impl. Unifying the
    /// header alone does not discharge its bounds or grant visibility.
    pub(super) fn associated_size(&mut self, ty: Ty, name: &str, inputs: &[Ty], key: &str) -> Result<Ty> {
        let item = key.trim_start_matches("#extent#");
        let Some(impls) = self.formation.as_ref().and_then(|e| e.implementations.clone()) else {
            return Err(error(format!("no implementation available for the associated length `{name}.{item}`")));
        };
        if let Err(e) = self.require_trait(&impls, ty, name, inputs, name, None, false, 0) {
            if self.building(ty) {
                return Err(error(format!("a field length cannot depend on `{name}.{item}` from the implementation being formed")));
            }
            return Err(e);
        }
        let value = impls.project(self, ty, name, inputs, key, None, 0)?;
        if self.scalar_kind(value) != Some("U64") {
            return Err(error(format!("an array length needs `const {item}: U64`")));
        }
        Ok(value)
    }

    fn require_data(&mut self, impls: &Impls, ty: Ty, bound: &str, names: &[String], args: &[Ty], universal: bool) -> Result<()> {
        let (bound, interval) = ConstInterval::split(bound)?;
        let name = crate::compiler::methods::bound_name(bound);
        let inputs = if bound.contains('<') {
            self.apply_data(&crate::parser::parse_bound(bound)?.1, names, args)?
        } else { Vec::new() };
        self.require_trait(impls, ty, name, &inputs, bound, interval.as_deref(), universal, 0)
    }

    fn require_trait(&mut self, impls: &Impls, ty: Ty, name: &str, inputs: &[Ty], bound: &str, required: Option<&ConstInterval>, universal: bool, depth: usize) -> Result<()> {
        if depth > 32 { return Err(error("data bounds are nested too deeply")); }
        // A scalar predicate, including an interval inherited by a
        // generator state, has the same meaning at either level. There
        // is no source impl to select for the internal kind marker.
        if let Some(kind) = name.strip_prefix("Witchy#Const") {
            if self.scalar_kind(ty) != Some(kind) || !inputs.is_empty() {
                return Err(error("cannot establish scalar prerequisite of the impl"));
            }
            if let Some(r) = required && (r.item != "VALUE" || !self.scalar_fits(ty, r)?) {
                if depth == 0 {
                    return Err(error(format!("cannot establish scalar range {}..={} to form this type", r.lo, r.hi)));
                }
                return Err(error("cannot establish scalar range of the impl"));
            }
            return Ok(());
        }
        if self.opaque_return_parts(ty).is_some() {
            if let Some(public) = self.opaque_bound(ty, name, inputs)? {
                if let Some(r) = required && !public.ranges.iter().any(|d| d.entails(r)) {
                    return Err(missing_range(bound, r));
                }
                return Ok(());
            }
            return Err(error(format!("the opaque result needs a `{bound}` bound to form this type")));
        }
        let scope = self.formation_scope(ty).or_else(|| {
            // Only inspect the environment belonging to a slot of this
            // application. Names shared with an earlier function prove
            // nothing about the current obligation.
            std::iter::once(ty).chain(inputs.iter().copied()).filter(|&t| !self.concrete(t))
                .find_map(|t| self.parameters_of(t).into_iter().find_map(|p| self.formation_scope(p)))
        });
        if let Some((_, env)) = &scope && env.conditions.iter().any(|p|
            p.receiver == ty && p.name == name && p.arguments == inputs && (!universal || p.universal)
                && required.is_none_or(|r| p.interval.as_ref().is_some_and(|d| d.entails(r)))) {
            return Ok(());
        }
        if required.is_none() && let (Ty::Param { owner, index }, Some((_, env))) = (ty, &scope) {
            for premise in env.bounds.get(index as usize).into_iter().flatten() {
                if crate::compiler::methods::bound_name(premise) != name { continue; }
                if inputs.is_empty() && !premise.contains('<') { return Ok(()); }
                let (_, terms, _) = crate::parser::parse_bound(premise)?;
                let actual = terms.iter().map(|t| self.ty_in(t, owner, &env.names)).collect::<Result<Vec<_>>>()?;
                if actual == inputs { return Ok(()); }
            }
        }
        let own = scope.as_ref().map(|(definition, scope)| Own { definition: *definition, projections: &scope.projections });
        let Some((found, given)) = impls.select(self, name, ty, inputs, own.as_ref(), 0)? else {
            if !matches!(ty, Ty::Param { .. }) && let Some(env) = &mut self.formation
                && let Some(waiting) = &mut env.header_waits {
                *waiting = true;
            }
            let show = |t| match &scope {
                Some((owner, scope)) => self.display_type(t, *owner, &scope.names),
                None => self.type_name(t),
            };
            let applied;
            let bound = if inputs.is_empty() { bound } else {
                let terms = inputs.iter().copied().map(show).collect::<Result<Vec<_>>>()?;
                applied = format!("{}<{}>", name, terms.join(", "));
                &applied
            };
            if let Some(r) = required {
                return Err(missing_range(bound, r));
            }
            if let Ty::Param { index, .. } = ty {
                return Err(error(format!("type parameter {} needs a `{bound}` bound to form this type", index + 1)));
            }
            return Err(error(format!("`{}` does not implement `{bound}`", show(ty)?)));
        };
        if let Some(env) = &self.formation && let Some(module) = env.module
            && !env.reach.finds(module, None, found.home, name)
            && (found.blanket || !env.reach.finds(module, None, found.home, &found.owner)) {
            return Err(error(format!("`{}` is in a file this one does not import", found.header)));
        }
        for (idx, &argument) in given.iter().enumerate() {
            if let Some(kind) = crate::parser::const_generics::scalar_bound(&found.bounds[idx]) {
                if self.scalar_kind(argument) != Some(kind) {
                    return Err(error("impl expects a scalar of the declared kind"));
                }
                continue;
            }
            // A computed lending slot has an origin in the selected
            // projection. An ordinary header parameter has no such origin.
            if found.bounds[idx].iter().any(|b| b == crate::compiler::check::LENT)
                && found.projections.iter().any(|p| p.ty == Ty::Param { owner: IMPL, index: idx as u32 }) {
                self.associated_argument(argument, found.any[idx], true)?;
                continue;
            }
            if self.lends(argument) || matches!(argument, Ty::Borrow { .. }) {
                return Err(error("a data prerequisite on a borrowed argument needs a lifetime origin"));
            }
            self.function_argument(argument, found.any[idx], false)?;
        }
        for premise in &found.predicates {
            if premise.name == crate::compiler::check::LENT { continue; }
            let (receiver, inputs) = premise.apply(self, IMPL, &given)?;
            if let Some(op) = sizes::operation(&premise.name) {
                let [rhs] = inputs.as_slice() else { return Err(error("invalid size comparison in impl")); };
                if !self.entails_size(receiver, op, *rhs)? {
                    return Err(error(format!("cannot establish the size relation `{op}` for `{}`", found.header)));
                }
            } else {
                self.require_trait(impls, receiver, &premise.name, &inputs, &premise.name,
                    premise.interval.as_deref(), universal || premise.universal, depth + 1)?;
            }
        }
        if let Some(r) = required {
            let key = found.method(&format!("#const#{}", r.item));
            let holds = match impls.constants.get(&key) {
                Some(&AssociatedValue::Literal(value)) => (r.lo..=r.hi).contains(&value),
                Some(&AssociatedValue::Parameter(slot)) if slot < given.len() => self.scalar_fits(given[slot], r)?,
                _ => false,
            };
            if !holds { return Err(missing_range(bound, r)); }
        }
        Ok(())
    }

    fn scalar_fits(&mut self, ty: Ty, required: &ConstInterval) -> Result<bool> {
        if let Some(c) = self.constant(ty) {
            let (lo, hi) = c.range();
            if required.lo <= lo && hi <= required.hi { return Ok(true); }
        }
        if self.scalar_kind(ty) == Some("Bool") {
            if required.lo == 0 && required.hi >= 1 { return Ok(true); }
            return Ok(self.formation_scope(ty).is_some_and(|(_, scope)|
                scope.conditions.iter().any(|p| p.receiver == ty && p.name == "Witchy#ConstBool"
                    && p.interval.as_ref().is_some_and(|r| r.item == "VALUE" && required.lo <= r.lo && r.hi <= required.hi))));
        }
        if self.scalar_kind(ty) != Some("U64") { return Ok(false); }
        let lo = self.intern_constant(Constant::Number(required.lo))?;
        let hi = self.intern_constant(Constant::Number(required.hi))?;
        Ok(self.entails_size(ty, ">=", lo)? && self.entails_size(ty, "<=", hi)?)
    }
}

fn missing_range(head: &str, required: &ConstInterval) -> Diagnostic {
    Diagnostic::new("W0402", 0..0, format!(
        "associated constant `{head}.{}` expected {}..={} to form this type, found no sufficient bound",
        required.item, required.lo, required.hi))
}

fn size_test<'a>(operands: &'a a::Type, bounds: &'a [String]) -> Result<(&'a a::Type, &'a a::Type, &'a str)> {
    if let [op] = bounds && sizes::operation(op).is_some()
        && let a::Type::Named(pair, arguments) = operands && pair == "Witchy#Operands"
        && let [left,right] = arguments.as_slice() {
        return Ok((left, right, op));
    }
    Err(error("invalid size requirement on a data declaration"))
}
