//! Transfer checks on specialized bodies before either backend optimizes.
//! Only ordinary calls share the caller's stack. Separate task and thread
//! entries evaluate their arguments here and run on their own stack.
use super::*;
use crate::compiler::logical_visit::Visit;
use std::collections::BTreeSet;

type Set = BTreeSet<u32>;

#[derive(Default)]
struct Uses {
    calls: Vec<(u32, (u32, u32))>,
    reads: Set,
    types: Vec<Ty>,
    pauses: bool,
    unresolved: bool,
}

impl Visit for Uses {
    // A local Wasm park and a nested group run entirely on the owning
    // scheduler. Count the switch and its operands in every outer frame.
    // The body itself cannot migrate, even during implicit cleanup.
    fn pinned_call(&mut self, e: &Expr) {
        self.pauses = true;
        if let Value::Call(call) = &e.kind {
            self.call(call, true);
        } else {
            self.unresolved = true;
        }
    }

    fn root(&mut self, p: &Place) {
        self.reads.insert(p.root);
        self.types.push(p.root_ty);
    }

    fn operation(&mut self, e: &Expr) {
        self.pauses |= matches!(e.kind, Value::Pause(_));
        self.types.push(e.ty);
    }

    fn call(&mut self, call: &InstanceCall, separate: bool) {
        if !separate {
            if let Some(id) = call.instance {
                self.calls.push((id, call.at));
            } else {
                self.unresolved = true;
            }
        }
        for arg in &call.args {
            self.expr(arg);
        }
    }
}

impl Builder {
    pub(super) fn check_movable(&mut self) -> Result<()> {
        let mut visited = vec![false; self.pending.len()];
        let mut callers = vec![Vec::new(); self.pending.len()];
        let mut pending = Vec::new();
        for (id, instance) in self.pending.iter().enumerate() {
            if self.movable.contains(&instance.definition) {
                pending.push(id as u32);
                // Apply the ordinary worker restrictions to the whole
                // call graph, including synchronous helpers and cleanup.
                self.workers.push(id as u32);
            }
        }
        let mut suspending = Vec::new();
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut visited[id as usize], true) {
                continue;
            }
            let function = self.pending[id as usize]
                .body
                .as_ref()
                .ok_or_else(|| error("missing movable body"))?;
            let mut uses = Uses::default();
            uses.block(&function.body);
            if uses.unresolved {
                return Err(error("unresolved call on a movable stack"));
            }
            for (callee, _) in uses.calls {
                callers[callee as usize].push(id);
                pending.push(callee);
            }
            if uses.pauses {
                suspending.push(id);
            }
        }

        // Reverse reachability handles recursion, specialized generic
        // helpers, trait calls and suspending drains inserted by the checker.
        let mut pauses = vec![false; self.pending.len()];
        while let Some(id) = suspending.pop() {
            if !std::mem::replace(&mut pauses[id as usize], true) {
                suspending.extend_from_slice(&callers[id as usize]);
            }
        }
        for (id, _) in pauses.iter().enumerate().filter(|(_, p)| **p) {
            let function = self.pending[id].body.as_ref().unwrap();
            let frame = Frame {
                builder: self,
                pauses: &pauses,
                function,
            };
            frame.block(&function.body, Set::new(), None)?;
        }
        Ok(())
    }
}

struct Frame<'a> {
    builder: &'a Builder,
    pauses: &'a [bool],
    function: &'a Function,
}

impl Frame<'_> {
    fn check(
        &self,
        ty: Ty,
        local: Option<&LogicalLocal>,
        call: Option<(u32, (u32, u32))>,
    ) -> Result<()> {
        let types = &self.builder.types;
        let Some((bad, why)) = types.transfer_refusal(ty, false, true) else {
            return Ok(());
        };
        let name = types.type_name(bad).unwrap_or_else(|_| format!("{bad:?}"));
        let value = local
            .and_then(|l| self.function.local_names.get(&l.id))
            .map_or_else(|| "a temporary".to_owned(), |n| format!("`{n}`"));
        let (lo, hi) = local
            .and_then(|l| l.span)
            .or_else(|| call.map(|(_, (a, b))| (a as usize, b as usize)))
            .unwrap_or(self.function.span);
        let site = call
            .and_then(|(i, _)| self.builder.pending[i as usize].body.as_ref())
            .map_or_else(String::new, |f| format!(" (call to {})", f.name));
        Err(Diagnostic::new(
            "W0401",
            lo..hi,
            format!(
                "movable task: {value} in {} may cross a pause with {name}: {why}{site}. Use spawn_pinned or a non-suspending helper",
                self.function.name
            ),
        ))
    }

    // Count every operand of a pausing expression, including hidden
    // temporaries and places. This deliberately does not depend on the
    // order in which a backend chooses to evaluate or materialize them.
    fn expression(&self, e: &Expr, place: Option<&Place>, live: &mut Set) -> Result<()> {
        let mut uses = Uses::default();
        if let Some(p) = place {
            uses.place(p);
        }
        uses.expr(e);
        live.extend(uses.reads);
        let call = uses
            .calls
            .into_iter()
            .find(|(i, _)| self.pauses[*i as usize]);
        if uses.pauses || call.is_some() {
            for local in &self.function.locals {
                if live.contains(&local.id) {
                    self.check(local.ty, Some(local), call)?;
                }
            }
            for ty in uses.types {
                self.check(ty, None, call)?;
            }
        }
        Ok(())
    }

    // Backward may-liveness. Destruction and implicit returns are real
    // uses. A loop includes the next iteration, break and continue edges.
    fn block(&self, body: &[Stmt], mut live: Set, jumps: Option<(&Set, &Set)>) -> Result<Set> {
        for stmt in body.iter().rev() {
            match stmt {
                Stmt::Set(local, e) => {
                    live.remove(local);
                    self.expression(e, None, &mut live)?;
                }
                Stmt::Eval(e) => self.expression(e, None, &mut live)?,
                Stmt::StorePlace(_, place, _, e) | Stmt::Replace(_, place, e) => {
                    self.expression(e, Some(place), &mut live)?;
                }
                Stmt::Return(e, end, _) => {
                    live = end.iter().copied().collect();
                    self.expression(e, None, &mut live)?;
                }
                Stmt::Expire(end) => live.extend(end),
                Stmt::If(c, a, b) => {
                    let yes = self.block(a, live.clone(), jumps)?;
                    live = self.block(b, live, jumps)?;
                    live.extend(yes);
                    self.expression(c, None, &mut live)?;
                }
                Stmt::Match { value, arms } => {
                    let mut before = Set::new();
                    for arm in arms {
                        let mut path = self.block(&arm.body, live.clone(), jumps)?;
                        if let Some(id) = arm.binding {
                            path.remove(&id);
                        }
                        before.extend(path);
                    }
                    live = before;
                    self.expression(value, None, &mut live)?;
                }
                Stmt::While(c, body, _) => {
                    let exit = live.clone();
                    loop {
                        let before = self.block(body, live.clone(), Some((&exit, &live)))?;
                        let count = live.len();
                        live.extend(before);
                        self.expression(c, None, &mut live)?;
                        if count == live.len() {
                            break;
                        }
                    }
                }
                Stmt::Break => live = jumps.ok_or_else(|| error("missing loop exit"))?.0.clone(),
                Stmt::Continue => {
                    live = jumps.ok_or_else(|| error("missing loop header"))?.1.clone()
                }
                Stmt::Trap(_) => live.clear(),
            }
        }
        Ok(live)
    }
}
