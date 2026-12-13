//! Backward demand for private parameters. A bare local forwarded to another
//! parameter is live only if that parameter is live. Projected accesses can
//! trap, so they and all other producers still execute at the call site.
use crate::compiler::{
    instances::Plan,
    logical_body::{Expr, Pointee, Stmt, Ty, Value},
    logical_place::Place,
};
use crate::compiler::{logical_body::InstanceCall, logical_visit::Visit};
use std::collections::BTreeSet;

pub(super) fn forwarded(arg: &Expr) -> Option<usize> {
    match &arg.kind {
        Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => Some(p.root as usize),
        Value::Address(p) if p.projections.is_empty() => Some(p.root as usize),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Omit,
    Constant(u64),
    Fields(u64),
    All,
}

// Use the same low-to-high order for direct calls, task payloads and
// parameter reconstruction. Only scalar records with at most 64 fields
// can reach this path, so every bit corresponds to exactly one ABI word.
pub(super) fn fields(mut bits: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let field = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        Some(field)
    })
}

// Only a simple, typed allocator operand at a runtime grant use may
// lose its address. Expressions and all identity-observing uses stay live.
pub(super) fn marker(arg: &Expr) -> bool {
    use crate::compiler::logical_body::{Pointee, Ty};
    matches!(
        arg.ty,
        Ty::Borrow {
            pointee: Pointee::Allocator,
            ..
        }
    ) && forwarded(arg).is_some()
}

// Meet over all incoming calls. A recursive edge can propagate a literal
// from outside its component, but a cycle alone establishes no constant.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Consensus {
    Unseen,
    Literal(u64),
    // Cost hint only. Never becomes an ABI constant or a bounds proof.
    ShortSlice,
    Dynamic,
}

pub(super) struct Private {
    pub inputs: Vec<Vec<Input>>,
    pub short_slices: Vec<u64>,
    pub results: Vec<Option<u64>>,
}

struct Demand {
    results: Vec<u64>,
    reads: Vec<u64>,
    captures: Vec<(usize, usize)>,
    assignment: Option<usize>,
    // Extra nodes participate only in the constant meet, never in ABI liveness.
    locals: std::ops::Range<usize>,
    constants: Vec<Consensus>,
    forwards: Vec<Vec<usize>>,
    changed: Vec<usize>,
    marker: bool,
    tasks: BTreeSet<usize>,
    records: Vec<bool>,
    offsets: Vec<usize>,
    live: Vec<Input>,
    users: Vec<Vec<usize>>,
    work: Vec<usize>,
    main: usize,
    caller: usize,
}

pub(super) fn inputs(
    plan: &Plan,
    marker: bool,
    layout: &super::layout::Layout,
    calls: bool,
    local_budget: usize,
    track_short: bool,
    mut trace: Option<&mut Vec<(usize, u128)>>,
) -> super::Result<Private> {
    let mut records = vec![];
    let mut constants = vec![];
    let mut offsets = vec![0];
    for (i, instance) in plan.instances.iter().enumerate() {
        // Entry grants are synthesized locals instead of ABI parameters.
        let f = &instance.function;
        let count = if i == plan.main as usize {
            f.locals.len()
        } else {
            f.params.len()
        };
        for (j, ty) in f.params.iter().enumerate() {
            constants.push(
                // Unsigned literals of every width have already passed the
                // source range check and share the I64 private carrier.
                if (matches!(*ty, Ty::Unsigned(_) | Ty::Bool)
                    || track_short && matches!(*ty, Ty::Borrow { pointee: Pointee::Slice(_), .. }))
                    && !f.locals[j].mutable
                    && !f.addressed.contains(&(j as u32))
                {
                    Consensus::Unseen
                } else {
                    Consensus::Dynamic
                },
            );
            records.push(
                !f.addressed.contains(&(j as u32))
                    && layout.scalar_record(*ty)?
                    && layout.vector_pair(*ty)?.is_none(),
            );
        }
        constants.resize(offsets.last().unwrap() + count, Consensus::Dynamic);
        records.resize(offsets.last().unwrap() + count, false);
        offsets.push(offsets.last().unwrap() + count);
    }
    let n = *offsets.last().unwrap();
    let mut d = Demand {
        results: vec![0; plan.instances.len()],
        reads: vec![],
        captures: vec![],
        assignment: None,
        locals: 0..0,
        constants,
        forwards: vec![vec![]; n],
        changed: vec![],
        tasks: BTreeSet::new(),
        marker,
        offsets,
        records,
        live: vec![Input::Omit; n],
        users: vec![vec![]; n],
        work: vec![],
        main: plan.main as usize,
        caller: 0,
    };
    if std::env::var_os("WITCHY_NATIVE_ARGUMENTS").is_some_and(|s| s == "off") {
        d.live.fill(Input::All);
    } else {
        debug_assert!(
            plan.instances[plan.main as usize]
                .function
                .params
                .is_empty()
        );
        for (i, instance) in plan.instances.iter().enumerate() {
            let start_time = trace.as_ref().map(|_| std::time::Instant::now());
            d.caller = i;
            let f = &instance.function;
            let start = d.constants.len();
            d.locals = start..start;
            // Limit the total number of extra nodes. A local outside this
            // budget is an unknown source, as in parameter-only propagation.
            if calls && f.locals.len() <= 4096 && start - n + f.locals.len() <= local_budget {
                d.locals = start..start + f.locals.len();
                for local in &f.locals {
                    let stable = !local.mutable
                        && (matches!(local.ty, Ty::Unsigned(_) | Ty::Bool)
                            || track_short && matches!(local.ty, Ty::Borrow { pointee: Pointee::Slice(_), .. }))
                        && !f.addressed.contains(&local.id);
                    d.constants.push(if stable {
                        Consensus::Unseen
                    } else {
                        Consensus::Dynamic
                    });
                    d.forwards.push(vec![]);
                }
            }
            d.reads.clear();
            d.reads.resize(d.locals.len(), 0);
            d.block(&f.body);
            for (target, local) in d.captures.drain(..) {
                d.results[target] |=
                    if f.locals[local].mutable || f.addressed.contains(&(local as u32)) {
                        u64::MAX
                    } else {
                        d.reads[local]
                    };
            }
            if let (Some(rows), Some(start_time)) = (&mut trace, start_time) {
                rows.push((d.locals.len(), start_time.elapsed().as_nanos()));
            }
        }
        for target in std::mem::take(&mut d.tasks) {
            // Preserve the runtime's rejection of oversized task inputs.
            if layout.lanes(plan.instances[target].function.params[0])? > 256 {
                d.retain(target);
            }
        }
        while let Some(id) = d.work.pop() {
            for j in 0..d.users[id].len() {
                d.mark(d.users[id][j], d.live[id]);
            }
        }
        d.resolve_constants();
    }
    let mut results = vec![None; plan.instances.len()];
    for (i, bits) in d.results.into_iter().enumerate() {
        let ty = plan.instances[i].function.result;
        if i != d.main
            && (1..=super::DIRECT_RESULT_WORDS).contains(&bits.count_ones())
            && layout.scalar_record(ty)?
            && layout.vector_pair(ty)?.is_none()
            && bits.count_ones() < layout.lanes(ty)?
        {
            results[i] = Some(bits);
        }
    }
    let short_slices = if track_short {
        d.offsets.windows(2).map(|w| {
            d.constants[w[0]..w[1]].iter().take(64).enumerate()
                .fold(0, |mask, (i, v)| mask | (u64::from(*v == Consensus::ShortSlice) << i))
        }).collect()
    } else {
        Vec::new()
    };
    Ok(Private {
        short_slices,
        results,
        inputs: d
            .offsets
            .windows(2)
            .map(|w| d.live[w[0]..w[1]].to_vec())
            .collect(),
    })
}

impl Demand {
    fn source(&self, root: u32) -> Option<usize> {
        let index = root as usize;
        let param = self.offsets[self.caller] + index;
        // main has a live slot for each local to track grant use. Its
        // constants have separate nodes, just like those in a helper.
        if param < self.offsets[self.caller + 1] && self.caller != self.main {
            Some(param)
        } else if index < self.locals.len() {
            Some(self.locals.start + index)
        } else {
            None
        }
    }

    fn connect(&mut self, dest: usize, arg: &Expr) {
        if self.constants[dest] == Consensus::Dynamic {
            return;
        }
        match &arg.kind {
            Value::SliceOf(_, n) if *n < 16 => self.incoming(dest, Consensus::ShortSlice),
            Value::U64(n) => self.incoming(dest, Consensus::Literal(*n)),
            Value::Bool(b) => self.incoming(dest, Consensus::Literal(u64::from(*b))),
            Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                if let Some(src) = self.source(p.root)
                    && self.constants[src] != Consensus::Dynamic
                {
                    self.forwards[src].push(dest);
                } else {
                    self.incoming(dest, Consensus::Dynamic);
                }
            }
            _ => self.incoming(dest, Consensus::Dynamic),
        }
    }

    fn incoming(&mut self, id: usize, value: Consensus) {
        let old = self.constants[id];
        if old == Consensus::Dynamic || old == value || value == Consensus::Unseen {
            return;
        }
        self.constants[id] = if old == Consensus::Unseen {
            value
        } else {
            Consensus::Dynamic
        };
        self.changed.push(id);
    }

    fn resolve_constants(&mut self) {
        // Each node changes at most twice. Any root without a literal
        // reaching it must poison downstream candidates too.
        for finalize in [false, true] {
            if finalize {
                for id in 0..self.constants.len() {
                    if self.constants[id] == Consensus::Unseen {
                        self.incoming(id, Consensus::Dynamic);
                    }
                }
            }
            while let Some(id) = self.changed.pop() {
                for j in 0..self.forwards[id].len() {
                    self.incoming(self.forwards[id][j], self.constants[id]);
                }
            }
        }
        for (id, value) in self.constants[..self.live.len()].iter().enumerate() {
            if let Consensus::Literal(word) = *value
                && self.live[id] == Input::All
            {
                self.live[id] = Input::Constant(word);
            }
        }
    }

    fn mark(&mut self, id: usize, need: Input) {
        let old = self.live[id];
        let merged = match (self.records[id], old, need) {
            (true, Input::Omit, fields) => fields,
            (true, Input::Fields(a), Input::Fields(b)) => Input::Fields(a | b),
            _ => Input::All,
        };
        if old != merged {
            self.live[id] = merged;
            self.work.push(id);
        }
    }
    fn retain(&mut self, i: usize) {
        for id in self.offsets[i]..self.offsets[i + 1] {
            self.mark(id, Input::All);
        }
    }
}
impl Visit for Demand {
    fn statement(&mut self, stmt: &Stmt) {
        if self.locals.is_empty() {
            return;
        }
        match stmt {
            Stmt::Set(id, e) => {
                // Visit enters a direct call before any of its arguments.
                // Only this outermost call can inherit the binding's demand.
                if matches!(e.kind, Value::Call(_)) {
                    self.assignment = Some(*id as usize);
                }
                self.connect(self.locals.start + *id as usize, e);
            }
            Stmt::StorePlace(_, p, _, _) | Stmt::Replace(_, p, _) => {
                self.incoming(self.locals.start + p.root as usize, Consensus::Dynamic);
            }
            Stmt::Match { arms, .. } => {
                for id in arms.iter().filter_map(|a| a.binding) {
                    self.incoming(self.locals.start + id as usize, Consensus::Dynamic);
                }
            }
            _ => {}
        }
    }
    fn allocator(&mut self, arg: &Expr) {
        if !(self.marker && marker(arg)) {
            self.expr(arg);
        }
    }
    fn root(&mut self, p: &Place) {
        if let Some(bits) = self.reads.get_mut(p.root as usize) {
            *bits |= match p.projections.as_slice() {
                [crate::compiler::logical_place::Projection::Field { ordinal }] if !p.pointer => {
                    1u64.checked_shl(*ordinal).unwrap_or(u64::MAX)
                }
                _ => u64::MAX,
            };
        }
        let id = self.offsets[self.caller] + p.root as usize;
        if id < self.offsets[self.caller + 1] {
            let need = match p.projections.as_slice() {
                [crate::compiler::logical_place::Projection::Field { ordinal }] if !p.pointer => {
                    1u64.checked_shl(*ordinal).map_or(Input::All, Input::Fields)
                }
                _ => Input::All,
            };
            self.mark(id, need);
        }
    }
    fn call(&mut self, c: &InstanceCall, task: bool) {
        if task {
            let target = c.instance.expect("task entry") as usize;
            self.results[target] = u64::MAX;
            self.tasks.insert(target);
            for id in self.offsets[target]..self.offsets[target + 1] {
                self.incoming(id, Consensus::Dynamic);
            }
            // Spawn failure hands the whole original argument back.
            for arg in &c.args {
                self.expr(arg);
            }
            return;
        }
        let target = c.instance.expect("specialized call") as usize;
        if let Some(local) = self.assignment.take() {
            self.captures.push((target, local));
        } else {
            self.results[target] = u64::MAX;
        }
        for (i, arg) in c.args.iter().enumerate() {
            let dest = self.offsets[target] + i;
            self.connect(dest, arg);
            if let Some(root) = forwarded(arg) {
                if let Some(bits) = self.reads.get_mut(root) {
                    *bits = u64::MAX;
                }
                let id = self.offsets[self.caller] + root;
                if id < self.offsets[self.caller + 1] {
                    self.users[dest].push(id);
                }
            } else {
                self.expr(arg);
            }
        }
    }
}
