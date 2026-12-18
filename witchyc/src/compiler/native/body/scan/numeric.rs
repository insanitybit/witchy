//! Numeric slices share the same lane operations as private aggregates.
//! Only a complete, in-bounds, independent chunk runs here. Leave the
//! original typed body in charge of all short or potentially failing paths.
use super::{
    Body, Expr, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result, Stmt, Ty, Value,
    ascending, body, root, unit_step,
};
use crate::compiler::{logical_body::Bits, native::body::lanes::Op};
use cranelift_codegen::ir::{
    Type,
    types::{F64X2, I64X2},
};
use cranelift_frontend::Variable;
mod checked;
mod fusion;
mod plan;

const LIMIT: usize = 16;

#[derive(Clone, Copy, PartialEq)]
enum Node {
    Stream(u32),
    Widen32(u32),
    Scalar(u32),
    Constant(u64),
    Combine(Op, usize, usize),
}

struct Plan {
    counter: u32,
    visible: u32,
    ty: Ty,
    sources: Vec<u32>,
    output: Option<(u32, u32)>,
    reduce: Option<(u32, Op)>,
    sum_bound: Option<u64>,
    nodes: Vec<Node>,
    locals: Vec<(u32, usize)>,
    result: usize,
    helpers: u8,
}

fn var(b: &Body<'_, '_>, id: u32) -> Variable {
    let Local::Scalar(v, _) = b.locals[id as usize] else {
        unreachable!()
    };
    v
}

fn descriptor(b: &mut Body<'_, '_>, id: u32) -> (Value, Value) {
    let Local::Words(start, _) = b.locals[id as usize] else {
        unreachable!()
    };
    (
        b.fb.use_var(b.words[start]),
        b.fb.use_var(b.words[start + 1]),
    )
}

impl Plan {
    fn ordered(&self) -> Option<(u32, Op)> {
        self.reduce.filter(|(_, op)| matches!(op, Op::Float(_)))
    }

    fn pairs(&self) -> usize {
        // Keep a small window of independent loads and lane operations
        // available while the scalar recurrence is running.
        if self.ordered().is_some() && self.nodes.len() <= 5 && self.locals.len() <= 1 {
            4
        } else {
            1
        }
    }

    fn vector(&self) -> Type {
        if self.ty == Ty::F64 { F64X2 } else { I64X2 }
    }

    fn cost(&self) -> usize {
        48 + 4 * self.nodes.len()
            + 2 * self.locals.len()
            + 12 * self.sources.len()
            + 16 * usize::from(self.reduce.is_some())
            + 24 * usize::from(self.sum_bound.is_some())
            + (self.pairs() - 1) * (12 + 4 * self.nodes.len())
    }

    fn independent(
        &self,
        b: &mut Body<'_, '_>,
        start: Value,
        end: Value,
        mut ready: Value,
        allow_same: bool,
    ) -> Value {
        let output = self.output.map(|(id, _)| {
            let (base, len) = descriptor(b, id);
            let fits = b.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, len);
            ready = b.fb.ins().band(ready, fits);
            base
        });
        let count = b.fb.ins().isub(end, start);
        for &id in &self.sources {
            if self.output.is_some_and(|(dst, _)| dst == id) {
                continue;
            }
            let (src, len) = descriptor(b, id);
            let fits = b.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, len);
            ready = b.fb.ins().band(ready, fits);
            if let Some(dst) = output {
                // Distance in whole elements avoids overflowing a byte
                // count. Equal addresses read the exact lane being written.
                let below = b.fb.ins().icmp(IntCC::UnsignedLessThan, src, dst);
                let a = b.fb.ins().isub(dst, src);
                let z = b.fb.ins().isub(src, dst);
                let distance = b.fb.ins().select(below, a, z);
                let slots = b.fb.ins().ushr_imm_u(distance, 3);
                let apart =
                    b.fb.ins()
                        .icmp(IntCC::UnsignedGreaterThanOrEqual, slots, count);
                // A second map may consume the producer's result only
                // through the same known descriptor. For its other
                // streams require disjointness, even at zero distance.
                let safe = if allow_same {
                    let same = b.fb.ins().icmp(IntCC::Equal, src, dst);
                    b.fb.ins().bor(apart, same)
                } else {
                    apart
                };
                ready = b.fb.ins().band(ready, safe);
            }
        }
        ready
    }

    fn emit(
        &self,
        b: &mut Body<'_, '_>,
        at: Value,
        offset: Value,
        mapped: Option<(u32, Value)>,
    ) -> Value {
        let ty = self.vector();
        let mut values = [at; LIMIT];
        for (i, &node) in self.nodes.iter().enumerate() {
            values[i] = match node {
                Node::Constant(n) => {
                    let bits = b.constant(n);
                    let x = b.bitcast_to(bits, ty.lane_type());
                    b.fb.ins().splat(ty, x)
                }
                Node::Scalar(id) => {
                    let v = b.fb.use_var(var(b, id));
                    b.fb.ins().splat(ty, v)
                }
                Node::Stream(id)
                    if let Some((dst, value)) = mapped
                        && id == dst =>
                {
                    value
                }
                Node::Stream(id) => {
                    let (base, _) = descriptor(b, id);
                    let ptr = b.fb.ins().iadd(base, offset);
                    b.fb.ins().load(ty, MemFlagsData::new(), ptr, 0)
                }
                Node::Widen32(id) => {
                    let (base, _) = descriptor(b, id);
                    let offset = b.fb.ins().ishl_imm_u(at, 2);
                    let ptr = b.fb.ins().iadd(base, offset);
                    b.fb.ins().uload32x2(MemFlagsData::new(), ptr, 0)
                }
                Node::Combine(op, x, y) => op.emit(b, values[x], values[y]),
            };
        }
        let result = values[self.result];
        for &(id, n) in &self.locals {
            let value = b.fb.ins().extractlane(values[n], 1);
            b.fb.def_var(var(b, id), value);
        }
        if self.visible != self.counter {
            let visible = b.fb.ins().iadd_imm_s(at, 1);
            b.fb.def_var(var(b, self.visible), visible);
        }
        result
    }

    fn prefix(&self, b: &mut Body<'_, '_>, end: Value, consumer: Option<&Plan>) {
        let index = var(b, self.counter);
        let start = b.fb.use_var(index);
        let width = 2 * self.pairs() as u64;
        let (ready, stop) = b.chunk_entry(start, end, width);
        let mut safe = self.independent(b, start, end, ready, true);
        if let Some(second) = consumer.filter(|p| p.output.is_some()) {
            safe = second.independent(b, start, end, safe, false);
        }
        let fold = consumer.unwrap_or(self);
        let sticky = fold.guard_sum(b, start, end, &mut safe);
        let reduce = fold
            .reduce
            .filter(|(_, op)| matches!(op, Op::Bits(_)))
            .map(|(id, op)| {
                // Separate associative bit or wrapping lanes. Incorporate
                // the caller's scalar seed exactly once, after the last pair.
                let word = b.constant(if matches!(op, Op::Bits(Bits::And)) {
                    u64::MAX
                } else {
                    0
                });
                let initial = b.fb.ins().splat(I64X2, word);
                let lanes = b.fb.declare_var(I64X2);
                b.fb.def_var(lanes, initial);
                (var(b, id), op, lanes)
            });
        let run = b.fb.create_block();
        let tail = b.fb.create_block();
        b.fb.ins().brif(safe, run, &[], tail, &[]);
        b.switch_to(run);
        let at = b.fb.use_var(index);
        let offset = b.fb.ins().ishl_imm_u(at, 3);
        let first = self.emit(b, at, offset, None);
        let result = consumer.map_or(first, |second| {
            second.emit(b, at, offset, self.output.map(|(dst, _)| (dst, first)))
        });
        if let Some((id, cell)) = self.output {
            // A consuming reduction still needs the first map's output
            // published. A complete second write makes it redundant.
            let value = if consumer.is_some_and(|p| p.output.is_some()) {
                result
            } else {
                first
            };
            let (base, _) = descriptor(b, id);
            let ptr = b.fb.ins().iadd(base, offset);
            b.fb.ins().store(MemFlagsData::new(), value, ptr, 0);
            let last = b.fb.ins().iadd_imm_s(ptr, 8);
            b.fb.def_var(var(b, cell), last);
            if let Some((_, next)) = consumer.and_then(|p| p.output) {
                b.fb.def_var(var(b, next), last);
            }
        }
        if let Some((id, op)) = fold.ordered() {
            // The extent guard covers every read in the chunk. Only
            // the independent expression is vectorized. Extract lanes
            // in source order and round once per original operation.
            let dst = var(b, id);
            let mut acc = b.fb.use_var(dst);
            for pair in 0..self.pairs() {
                let value = if pair == 0 {
                    result
                } else {
                    debug_assert!(consumer.is_none() && self.output.is_none());
                    let i = b.fb.ins().iadd_imm_s(at, (2 * pair) as i64);
                    let bytes = b.fb.ins().iadd_imm_s(offset, (16 * pair) as i64);
                    self.emit(b, i, bytes, None)
                };
                for lane in 0..2 {
                    let term = b.fb.ins().extractlane(value, lane);
                    acc = op.emit(b, acc, term);
                }
            }
            b.fb.def_var(dst, acc);
        }
        if let Some((_, op, lanes)) = reduce {
            let previous = b.fb.use_var(lanes);
            let value = op.emit(b, previous, result);
            if let Some(flag) = sticky {
                let carry = b.fb.ins().icmp(IntCC::UnsignedLessThan, value, previous);
                let old = b.fb.use_var(flag);
                let any = b.fb.ins().bor(old, carry);
                b.fb.def_var(flag, any);
            }
            b.fb.def_var(lanes, value);
        }
        let next = b.fb.ins().iadd_imm_s(at, width as i64);
        b.fb.def_var(index, next);
        if let Some(fold) = consumer {
            b.fb.def_var(var(b, fold.counter), next);
        }
        let more = b.another_chunk(next, end, width, stop);
        if let Some((dst, op, lanes)) = reduce {
            let combine = b.fb.create_block();
            b.fb.ins().brif(more, run, &[], combine, &[]);
            b.switch_to(combine);
            let pair = b.fb.use_var(lanes);
            let lo = b.fb.ins().extractlane(pair, 0);
            let hi = b.fb.ins().extractlane(pair, 1);
            let seed = b.fb.use_var(dst);
            let total = if let Some(flag) = sticky {
                debug_assert!(self.output.is_none() && consumer.is_none());
                let mask = b.fb.use_var(flag);
                let any = b.fb.ins().vany_true(mask);
                let (sum, high) = b.fb.ins().uadd_overflow(lo, hi);
                let (total, overflow) = b.fb.ins().uadd_overflow(seed, sum);
                let last = b.fb.ins().bor(high, overflow);
                let failed = b.fb.ins().bor(any, last);
                // The prefix had no observable effects. Restore both
                // recurrence variables and let the source trap in order.
                let resume = b.fb.ins().select(failed, start, next);
                b.fb.def_var(index, resume);
                b.fb.ins().select(failed, seed, total)
            } else {
                let word = op.emit(b, lo, hi);
                op.emit(b, seed, word)
            };
            b.fb.def_var(dst, total);
            b.fb.ins().jump(tail, &[]);
        } else {
            b.fb.ins().brif(more, run, &[], tail, &[]);
        }
        b.switch_to(tail);
    }
}

impl Body<'_, '_> {
    pub(super) fn numeric_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        let Some(plan) = self.recognize_numeric(test, stmts) else {
            return Ok(false);
        };
        // Standalone fills have their own lowering. Keep the richer
        // analysis for adjacent fills and range overwrites only.
        if plan.sources.is_empty() {
            return Ok(false);
        }
        let Some((_, limit)) = ascending(test, self.loops.canonical) else {
            return Ok(false);
        };
        let cost = plan.cost();
        if self.loops.growth + cost > self.loops.available {
            self.loops.map_limits += 1;
            return Ok(false);
        }
        let end = self.one(limit)?;
        plan.prefix(self, end, None);
        self.loops.growth += cost;
        self.loops.scans += 1;
        self.loops.map_extra += cost - 40;
        self.record_scan(
            test,
            match (plan.reduce.is_some(), plan.helpers != 0) {
                (true, _) if plan.ordered().is_some() => "numeric-fold-ordered",
                (true, _) if plan.needs_carry() => "numeric-sum-carry",
                (true, _) if plan.sum_bound.is_some() => "numeric-sum-guard",
                (true, true) => "numeric-fold-helper",
                (true, false) => "numeric-fold",
                (false, true) => "numeric-map-helper",
                (false, false) => "numeric-map",
            },
        );
        Ok(true)
    }
}
