//! Backward demand for private parameters. A bare local forwarded to another
//! parameter is live only if that parameter is live. Projected accesses can
//! trap, so they and all other producers still execute at the call site.
use crate::compiler::{
    instances::Plan,
    logical_body::{Expr, Ty, Value},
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
    Dynamic,
}

struct Demand {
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
    caller: usize,
}

pub(super) fn inputs(
    plan: &Plan,
    marker: bool,
    layout: &super::layout::Layout,
) -> super::Result<Vec<Vec<Input>>> {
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
                if matches!(*ty, Ty::Unsigned(_) | Ty::Bool)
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
            d.caller = i;
            d.block(&instance.function.body);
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
    Ok(d.offsets
        .windows(2)
        .map(|w| d.live[w[0]..w[1]].to_vec())
        .collect())
}

impl Demand {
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
        for (id, value) in self.constants.iter().enumerate() {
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
    fn allocator(&mut self, arg: &Expr) {
        if !(self.marker && marker(arg)) {
            self.expr(arg);
        }
    }
    fn root(&mut self, p: &Place) {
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
        for (i, arg) in c.args.iter().enumerate() {
            let dest = self.offsets[target] + i;
            if self.constants[dest] != Consensus::Dynamic {
                match &arg.kind {
                    Value::U64(n) => self.incoming(dest, Consensus::Literal(*n)),
                    Value::Bool(b) => self.incoming(dest, Consensus::Literal(u64::from(*b))),
                    Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                        let src = self.offsets[self.caller] + p.root as usize;
                        if src < self.offsets[self.caller + 1]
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
            if let Some(root) = forwarded(arg) {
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
