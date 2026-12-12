//! Backward demand for private parameters. A bare local forwarded to another
//! parameter is live only if that parameter is live. Projected accesses can
//! trap, so they and all other producers still execute at the call site.
use crate::compiler::{
    instances::Plan,
    logical_body::{Expr, Value},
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
    Field(u32),
    All,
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

struct Demand {
    marker: bool,
    tasks: BTreeSet<usize>,
    pairs: Vec<bool>,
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
    let mut pairs = vec![];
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
            pairs.push(
                !f.addressed.contains(&(j as u32))
                    && layout.scalar_pair(*ty)?
                    && layout.vector_pair(*ty)?.is_none(),
            );
        }
        pairs.resize(offsets.last().unwrap() + count, false);
        offsets.push(offsets.last().unwrap() + count);
    }
    let n = *offsets.last().unwrap();
    let mut d = Demand {
        tasks: BTreeSet::new(),
        marker,
        offsets,
        pairs,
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
    }
    Ok(d.offsets
        .windows(2)
        .map(|w| d.live[w[0]..w[1]].to_vec())
        .collect())
}

impl Demand {
    fn mark(&mut self, id: usize, need: Input) {
        let old = self.live[id];
        let merged = if self.pairs[id] && (old == Input::Omit || old == need) {
            need
        } else {
            Input::All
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
                    Input::Field(*ordinal)
                }
                _ => Input::All,
            };
            self.mark(id, need);
        }
    }
    fn call(&mut self, c: &InstanceCall, task: bool) {
        if task {
            self.tasks.insert(c.instance.expect("task entry") as usize);
            // Spawn failure hands the whole original argument back.
            for arg in &c.args {
                self.expr(arg);
            }
            return;
        }
        let target = c.instance.expect("specialized call") as usize;
        for (i, arg) in c.args.iter().enumerate() {
            if let Some(root) = forwarded(arg) {
                let id = self.offsets[self.caller] + root;
                if id < self.offsets[self.caller + 1] {
                    self.users[self.offsets[target] + i].push(id);
                }
            } else {
                self.expr(arg);
            }
        }
    }
}
