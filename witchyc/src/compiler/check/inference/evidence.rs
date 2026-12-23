//! Solve a call's premises using the current substitution. The normal
//! call check still checks all predicates, including those that supplied
//! no type information or whose inputs disagreed with a written argument.
use super::*;
use crate::compiler::semantic_types::PartialTerm;

pub(super) enum Inputs<'a> {
    Premise(&'a [Ty]),
    Header(&'a Impl, Vec<Option<Ty>>),
}

impl Inputs<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Premise(inputs) => inputs.len(),
            Self::Header(header, _) => header.arguments.len(),
        }
    }

    pub(super) fn get(&self, types: &mut Types, at: usize) -> Result<Option<Ty>> {
        match self {
            Self::Premise(inputs) => Ok(inputs.get(at).copied()),
            Self::Header(header, slots) => match header.arguments.get(at) {
                Some(&t) => types.partial(t, IMPL, slots),
                None => Ok(None),
            },
        }
    }
}

#[derive(Default)]
struct Pending {
    readers: std::collections::BTreeMap<usize, Vec<usize>>,
    ready: Vec<usize>,
}

impl Pending {
    fn read(&mut self, task: usize, term: PartialTerm) -> Option<Ty> {
        match term {
            PartialTerm::Ready(ty) => Some(ty),
            PartialTerm::Waiting(slot) => {
                self.readers.entry(slot).or_default().push(task);
                None
            }
        }
    }

    // A partial header can wait for several caller arguments at once.
    // Re-reading it after one binding must not multiply its other waits.
    fn input(&mut self, task: usize, term: PartialTerm) -> Option<Ty> {
        match term {
            PartialTerm::Ready(ty) => Some(ty),
            PartialTerm::Waiting(slot) => {
                let tasks = self.readers.entry(slot).or_default();
                if !tasks.contains(&task) { tasks.push(task); }
                None
            }
        }
    }

    fn wake(&mut self, patterns: &[Ty], definition: FunctionId, solved: &[Option<Ty>]) {
        if self.readers.is_empty() { return; }
        if let [Ty::Param { owner, index }] = patterns {
            if *owner == definition && let Some(tasks) = self.readers.remove(&(*index as usize)) {
                self.ready.extend(tasks);
            }
        } else {
            // Unifying a compound pattern can fill several slots.
            self.readers.retain(|slot, tasks| {
                if solved[*slot].is_none() { return true; }
                self.ready.append(tasks);
                false
            });
        }
    }
}

impl<'scope> Checker<'scope> {
    pub(super) fn project_into(&mut self, sig: &Signature, solved: &mut [Option<Ty>]) -> Result<()> {
        if sig.projections.is_empty() { return Ok(()); }
        self.solve_evidence(sig, solved, false)
    }

    /// Each task runs once plus one retry for each distinct slot it
    /// waited on. Only a new binding can wake a suspended task. A cycle
    /// with no external input leaves open slots for the ambiguity check.
    pub(super) fn solve_evidence(&mut self, sig: &Signature, solved: &mut [Option<Ty>], use_inputs: bool) -> Result<()> {
        let bounds = if use_inputs { sig.predicates.len() } else { 0 };
        let mut unseen = 0..bounds + sig.projections.len();
        let mut pending = Pending::default();
        'tasks: while let Some(i) = pending.ready.pop().or_else(|| unseen.next()) {
            if i < bounds {
                let premise = &sig.predicates[i];
                if premise.arguments.is_empty() || premise.name.starts_with("Witchy#Compare#") { continue; }
                let Some(receiver) = pending.read(i, self.layouts.partial_term(premise.receiver, sig.definition, solved)?) else { continue };
                let Some(mut inputs) = self.unique_inputs(receiver, &premise.name)? else { continue };
                if premise.arguments.len() != inputs.len() { continue; }
                // A lone parameter is the common case. It can be filled
                // directly because failure cannot leave a partial answer.
                if let [pattern @ Ty::Param { .. }] = premise.arguments.as_slice() {
                    let Some(input) = inputs.get(self.layouts, 0)? else { continue };
                    if self.layouts.unify(*pattern, input, sig.definition, solved).is_err() { continue; }
                } else {
                    // Read a direct trait input in the caller's scope.
                    // In H<T,T> either argument can determine the other.
                    // Never solve backwards through an associated output.
                    if let Inputs::Header(header, slots) = &mut inputs && header.mapped != 0 {
                        for (&term, &arg) in header.arguments.iter().zip(&premise.arguments) {
                            let Ty::Param { owner: IMPL, index } = term else { continue };
                            let at = index as usize;
                            if at >= header.mapped || slots[at].is_some() { continue; }
                            slots[at] = pending.input(i, self.layouts.partial_term(arg, sig.definition, solved)?);
                        }
                    }
                    let mut tried = solved.to_vec();
                    for (at, &pattern) in premise.arguments.iter().enumerate() {
                        let Some(input) = inputs.get(self.layouts, at)? else { continue };
                        if self.layouts.unify(pattern, input, sig.definition, &mut tried).is_err() { continue 'tasks; }
                    }
                    solved.copy_from_slice(&tried);
                }
                pending.wake(&premise.arguments, sig.definition, solved);
            } else {
                let projection = &sig.projections[i - bounds];
                let Some(of) = pending.read(i, self.layouts.partial_term(projection.receiver, sig.definition, solved)?) else { continue };
                let mut arguments = Vec::with_capacity(projection.arguments.len());
                for &term in &projection.arguments {
                    let Some(t) = pending.read(i, self.layouts.partial_term(term, sig.definition, solved)?) else { continue 'tasks };
                    arguments.push(t);
                }
                self.apply_projection(sig, projection, of, &arguments, solved)?;
                pending.wake(std::slice::from_ref(&projection.ty), sig.definition, solved);
            }
        }
        Ok(())
    }

    fn apply_projection(&mut self, sig: &Signature, projection: &Associated, of: Ty, arguments: &[Ty], solved: &mut [Option<Ty>]) -> Result<()> {
        let actual=match self.project(of, &projection.trait_name, arguments, &projection.name) {
            Ok(actual)=>actual,
            // No impl for these arguments: said as a bound not met is, with the impls the type has.
            Err(refusal)=>{
                let n = self.impls.inputs(&projection.trait_name).unwrap_or(arguments.len()).min(arguments.len());
                self.satisfies(of,&projection.trait_name,&arguments[..n])?;
                if let Some(item) = projection.name.strip_prefix("#extent#")
                    && self.predicates.iter().any(|p| p.receiver == of && p.name == projection.trait_name
                        && p.arguments == arguments[..n]) {
                    let who = self.show_type(of);
                    let head = &projection.trait_name;
                    return Err(Diagnostic::new("W0402", 0..0, format!(
                        "the bound on `{who}` provides no evidence for the required `{head}.{item}` relation")));
                }
                return Err(refusal);
            }
        };
        if self.layouts.unify(projection.ty,actual,sig.definition,solved).is_err() {
            let asked=self.layouts.partial(projection.ty,sig.definition,solved)?.unwrap_or(projection.ty);
            let scoped = if let (Ty::Param { owner: a, index: i }, Ty::Param { owner: b, index: j }) = (actual, asked)
                && a == self.definition && b == self.definition
                && let (Some(found), Some(wanted)) = (self.generics.get(i as usize), self.generics.get(j as usize))
            {
                if found.contains("#family") || wanted.contains("#family") {
                    return Err(error(format!("associated family mismatch: the call requires `{}` but was given `{}`",
                        self.show_type(actual), self.show_type(asked))));
                }
                true
            } else { false };
            if scoped || (!self.layouts.concrete(of) && self.layouts.nominal(of).is_some()
                && !projection.name.starts_with('#')) {
                let (receiver, found, wanted) = (self.show_type(of), self.show_type(actual), self.show_type(asked));
                if [&receiver, &found, &wanted].iter().all(|s| !s.contains(['#', '?'])) {
                    return Err(error(format!("associated type mismatch in what `{receiver}` supplies as its `{}`: expected `{wanted}`, found `{found}`", projection.name)));
                }
            }
            return Err(error(crate::compiler::impls::bound_mismatch_in(
                self.layouts, of, &projection.name, actual, asked, Some((self.definition, self.generics)))));
        }
        Ok(())
    }

    // A repeated premise contributes the same inputs. Distinct
    // applications leave the choice to the written arguments. Use
    // the whole receiver, including the caller's scoped parameters.
    pub(super) fn unique_inputs(&mut self, receiver: Ty, name: &str) -> Result<Option<Inputs<'scope>>> {
        let mut matches = self.predicates.iter().filter(|p| p.receiver == receiver && p.name == name);
        if let Some(first) = matches.next() {
            return Ok(matches.all(|p| p.arguments == first.arguments)
                .then_some(Inputs::Premise(&first.arguments)));
        }
        if matches!(receiver, Ty::Param { .. }) || !self.impls.blankets(name).is_empty() { return Ok(None); }
        let Some(owner) = self.layouts.impl_owner(receiver) else { return Ok(None) };
        let [header] = self.impls.own(name, &owner) else { return Ok(None) };
        let mut slots = if header.mapped == 0 {
            let Some(given) = header.given(self.layouts, receiver) else { return Ok(None) };
            given.into_iter().map(Some).collect()
        } else {
            let Some(slots) = header.receiver_slots(self.layouts, receiver) else { return Ok(None) };
            slots
        };
        slots.resize(header.parameters.len(), None);
        Ok(Some(Inputs::Header(header, slots)))
    }
}
