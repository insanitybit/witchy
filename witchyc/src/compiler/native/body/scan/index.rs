//! Index sparse dispatches over a shared byte parameter. Repeated callers
//! can pass a word of interesting positions. An all-ones word describes
//! the scalar loop for any length, including one greater than the word.
use super::{
    Binary, Body, Expr, I8, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Stmt, Ty, Value,
    body, root, unit_step,
};
use crate::compiler::{
    instances::Plan,
    logical_body::{Function, InstanceCall, Pointee},
    native::{
        body::{LANE_BYTES, MAX_FRAME_BYTES},
        demand::{Input, Private},
        layout::Layout,
    },
    scalar::Scalar,
};
use std::collections::BTreeMap;
mod evaluate;
mod paths;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Dispatch {
    bytes: u32,
    cursor: u32,
    byte: u32,
    keys: [u8; 4],
    count: usize,
}

#[derive(Clone, Copy)]
pub(in crate::compiler::native::body) struct Request {
    target: usize,
    source: u32,
    dispatch: Dispatch,
}

#[derive(Default)]
pub(in crate::compiler::native) struct Index {
    prepare: Option<Request>,
    consume: Option<Dispatch>,
    paths: Option<paths::Masks>,
}

impl Index {
    pub(in crate::compiler::native) fn uses_index(&self) -> bool {
        self.consume.is_some()
    }
}

fn dispatch(test: &Expr, stmts: &[Stmt]) -> Option<Dispatch> {
    let Logical::Binary(_, Binary::Lt, i, n) = &test.kind else {
        return None;
    };
    let Logical::SliceLen(slice) = &n.kind else {
        return None;
    };
    let cursor = root(i)?;
    let bytes = root(slice)?;
    let [Stmt::Set(binding, load), rest @ ..] = body(stmts) else {
        return None;
    };
    let Logical::SliceIndex(base, at, _) = &load.kind else {
        return None;
    };
    if load.ty != Ty::Unsigned(Scalar::U8) || root(base)? != bytes || root(at)? != cursor {
        return None;
    }
    let mut keys = [0; 4];
    let mut count = 0;
    let mut cases = rest;
    while let [Stmt::If(check, _, otherwise)] = body(cases) {
        let Logical::Binary(_, Binary::Eq, x, y) = &check.kind else {
            return None;
        };
        let literal = if root(x) == Some(*binding) {
            y
        } else if root(y) == Some(*binding) {
            x
        } else {
            return None;
        };
        let Logical::U64(v) = literal.kind else {
            return None;
        };
        *keys.get_mut(count)? = u8::try_from(v).ok()?;
        count += 1;
        cases = otherwise;
    }
    // Only a successful, in-bounds byte read and the induction step
    // disappear. Retain the original evaluation of every other arm.
    let [step] = body(cases) else { return None };
    if count < 2 || unit_step(step, true)? != cursor {
        return None;
    }
    Some(Dispatch {
        bytes,
        cursor,
        byte: *binding,
        keys,
        count,
    })
}

fn loan(plan: &Plan, f: &Function, id: u32) -> bool {
    matches!(
        f.params.get(id as usize),
        Some(Ty::Borrow {
            mutable: false,
            pointee: Pointee::Slice(slice)
        }) if plan.types.slice_element(*slice) == Ty::Unsigned(Scalar::U8)
    ) && !f.locals[id as usize].mutable
        && !f.addressed.contains(&id)
}

fn source(call: &InstanceCall, dispatch: Dispatch) -> Option<u32> {
    argument(call, dispatch.bytes as usize)
}

fn argument(call: &InstanceCall, index: usize) -> Option<u32> {
    let arg = call.args.get(index)?;
    // A borrowed string to shared bytes is the same address and extent.
    match &arg.kind {
        Logical::Widen(v) => root(v),
        _ => root(arg),
    }
}

fn repeated(stmts: &[Stmt]) -> Option<&InstanceCall> {
    let expr = match stmts.first()? {
        Stmt::Match { value, .. } | Stmt::Set(_, value) | Stmt::Eval(value) => value,
        Stmt::If(test, ..) => test,
        _ => return None,
    };
    if let Logical::Call(call) = &expr.kind {
        Some(call)
    } else {
        None
    }
}

// Agree on the private ABI before declaring either end. Reuse demand's
// complete adapter inventory. The opt-out and foreign code have no plan.
pub(in crate::compiler::native) fn plan(
    plan: &Plan,
    private: &Private,
    layout: &Layout<'_>,
    mut budget: usize,
    path_budget: usize,
    prefix_keys: bool,
) -> BTreeMap<usize, Box<Index>> {
    let mut result: BTreeMap<usize, Box<Index>> = BTreeMap::new();
    let Some(adapters) = &private.adapters else {
        return result;
    };
    for (i, instance) in plan.instances.iter().enumerate() {
        if budget < 16 {
            break;
        }
        budget -= 16;
        let caller = &instance.function;
        if caller.params.is_empty() || caller.suspends {
            continue;
        }
        for s in caller.body.iter().take(12) {
            let Stmt::While(_, stmts, _) = s else {
                continue;
            };
            let Some(call) = repeated(stmts) else {
                continue;
            };
            let Some(target) = call.instance.map(|n| n as usize) else {
                continue;
            };
            if adapters.contains(&target) || target == plan.main as usize || budget < 96 {
                continue;
            }
            budget -= 96;
            let f = &plan.instances[target].function;
            // Leave space for an indirect result pointer and the mask, even
            // if private argument demand later retains every logical lane.
            if f.suspends || f.params.len() > 32 {
                continue;
            }
            let lanes = f
                .params
                .iter()
                .try_fold(2u32, |sum, &ty| sum.checked_add(layout.lanes(ty).ok()?));
            if lanes.is_none_or(|n| n > MAX_FRAME_BYTES / LANE_BYTES) {
                continue;
            }
            let Some(d) = f.body.iter().take(12).find_map(|s| match s {
                Stmt::While(test, body, _) => dispatch(test, body),
                _ => None,
            }) else {
                continue;
            };
            let Some(source) = source(call, d) else {
                continue;
            };
            if !loan(plan, f, d.bytes)
                || !loan(plan, caller, source)
                || d.byte < f.params.len() as u32
                || f.locals[d.byte as usize].mutable
                || f.addressed.contains(&d.byte)
                || f.addressed.contains(&d.cursor)
                || private.inputs[target][d.bytes as usize] != Input::All
                || private.inputs[i][source as usize] != Input::All
            {
                continue;
            }
            result.entry(i).or_default().prepare = Some(Request {
                target,
                source,
                dispatch: d,
            });
            result.entry(target).or_default().consume = Some(d);
            break;
        }
    }
    paths::plan(plan, private, layout, &mut result, path_budget, prefix_keys);
    result
}

impl Body<'_, '_> {
    pub(in crate::compiler::native::body) fn index_argument(
        &mut self,
        call: &InstanceCall,
    ) -> Value {
        if let Some((request, mask)) = self.prepared_index
            && call.instance.map(|n| n as usize) == Some(request.target)
            && source(call, request.dispatch) == Some(request.source)
        {
            return mask;
        }
        self.constant(u64::MAX)
    }

    fn charge_index(&mut self, test: &Expr, operation: &str) -> bool {
        if self.loops.growth + 40 > self.loops.available
            || self.loops.visits >= self.loops.visit_limit
        {
            self.loops.scan_budget += 1;
            return false;
        }
        self.loops.visits += 1;
        self.loops.scan_visits += 1;
        self.loops.growth += 40;
        self.loops.scans += 1;
        self.record_scan(test, operation);
        true
    }

    pub(in crate::compiler::native::body) fn prepare_index(
        &mut self,
        test: &Expr,
        stmts: &[Stmt],
    ) -> Option<(Request, Value)> {
        let r = self.abi.index.as_ref()?.prepare?;
        let call = repeated(stmts)?;
        if call.instance? as usize != r.target || source(call, r.dispatch)? != r.source {
            return None;
        }
        let Local::Words(start, end) = self.locals[r.source as usize] else {
            return None;
        };
        if end - start != 2 || !self.charge_index(test, "index-build") {
            return None;
        }
        let timer = self.loops.measure.then(std::time::Instant::now);
        let base = self.fb.use_var(self.words[start]);
        let len = self.fb.use_var(self.words[start + 1]);
        let scan = self.fb.create_block();
        let done = self.fb.create_block();
        let at = self.fb.append_block_param(scan, I64);
        let mask = self.fb.append_block_param(scan, I64);
        let result = self.fb.append_block_param(done, I64);
        let zero = self.constant(0);
        let plain = self.constant(u64::MAX);
        // The unsigned subtraction excludes an empty slice. Only a
        // nonempty slice whose entire extent fits in the word is read.
        let size = self.fb.ins().iadd_imm_s(len, -1);
        let short = self
            .fb
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, size, 63);
        self.fb.ins().brif(
            short,
            scan,
            &[zero.into(), zero.into()],
            done,
            &[plain.into()],
        );
        self.switch_to(scan);
        let ptr = self.fb.ins().iadd(base, at);
        let byte = self.fb.ins().load(I8, MemFlagsData::new(), ptr, 0);
        let mut hit = None;
        for &key in &r.dispatch.keys[..r.dispatch.count] {
            let eq = self.fb.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(key));
            hit = Some(match hit {
                None => eq,
                Some(other) => self.fb.ins().bor(other, eq),
            });
        }
        let bit = self.fb.ins().uextend(I64, hit.unwrap());
        let flag = self.fb.ins().ishl(bit, at);
        let new = self.fb.ins().bor(mask, flag);
        let next = self.fb.ins().iadd_imm_s(at, 1);
        let more = self.fb.ins().icmp(IntCC::UnsignedLessThan, next, len);
        self.fb
            .ins()
            .brif(more, scan, &[next.into(), new.into()], done, &[new.into()]);
        self.switch_to(done);
        if let Some(t) = timer {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
        Some((r, result))
    }

    pub(in crate::compiler::native::body) fn skip_plain_bytes(
        &mut self,
        test: &Expr,
        stmts: &[Stmt],
        exit: cranelift_codegen::ir::Block,
    ) {
        let Some(mask) = self.index_mask else { return };
        let Some(d) = self.abi.index.as_ref().and_then(|i| i.consume) else {
            return;
        };
        let Local::Scalar(cursor, I64) = self.locals[d.cursor as usize] else {
            return;
        };
        let Local::Words(first, _) = self.locals[d.bytes as usize] else {
            return;
        };
        if dispatch(test, stmts) != Some(d) || !self.charge_index(test, "index-skip") {
            return;
        }
        let timer = self.loops.measure.then(std::time::Instant::now);
        let at = self.fb.use_var(cursor);
        let flags = self.fb.ins().ushr(mask, at);
        // A zero suffix has no interesting byte left. The scalar loop
        // would advance to the end, with no other live value changed.
        // The all-ones fallback always has bit zero set after a CLIF
        // shift, whose count is reduced modulo the word width.
        let run = self.fb.create_block();
        let len = self.fb.use_var(self.words[first + 1]);
        self.fb.def_var(cursor, len);
        self.fb.ins().brif(flags, run, &[], exit, &[]);
        self.switch_to(run);
        let advance = self.fb.ins().ctz(flags);
        let next = self.fb.ins().iadd(at, advance);
        self.fb.def_var(cursor, next);
        if let Some(t) = timer {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
    }
}
