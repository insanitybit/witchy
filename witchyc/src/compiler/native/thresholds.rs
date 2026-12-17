//! Replace a comparison of a bounded integer divided in binary64 with
//! an integer comparison. A literal cutoff is free. Prepare an invariant
//! cutoff once for a loop, or a small shared table for a nested loop.
//! The original division decides the only ambiguous integer.
//
//! Let x be an unsigned integer below 2^51, d finite and at least one,
//! t the threshold and RN binary64 rounding to nearest. For '<' choose
//! c = floor(RN(t*d)), for '<=' choose ceil instead. Saturate c to
//! [0, 2^51]. For x < c, RN(x/d) < t in the floor case and RN(x/d) <= t
//! in the ceil case. For x > c the respective predicates are false.
//!
//! In detail, RN(t*d) >= x+1 implies t*d >= x+1-1/4. Rounding x/d
//! cannot reach t from below across that gap. A normal t has half an
//! adjacent spacing <= t*2^-53, so reaching t requires x >= t*d*(1-2^-53).
//! For a subnormal t, the error times d is below 2^-50. Symmetrically,
//! RN(t*d) <= x-1 implies RN(x/d) > t. The other two directions follow
//! from monotonicity since x and t are representable. At x == c, test
//! RN(c/d) directly, including exact ties. Negative, infinite and NaN
//! thresholds saturate or fail the test. Only ordered comparisons apply.
use super::{alias::Flow, body::MAX_FRAME_BYTES, scalar::unsigned_high};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Function, Inst, InstBuilder, InstructionData as Data, MemFlagsData, Opcode as Op,
        StackSlotData, StackSlotKind, Value, ValueDef,
        condcodes::{CondCode, FloatCC, IntCC},
        immediates::Ieee64,
        types::{F64, I64},
    },
    loop_analysis::LoopAnalysis,
};

const LIMIT: u64 = 1 << 51;
pub(super) const GROWTH: usize = 32;

#[derive(Default)]
pub(super) struct Inputs {
    pub ordered: bool,
    pub(super) tables: Vec<(Value, u32)>,
    pub words: Vec<(Value, u32)>,
}

impl Inputs {
    pub(super) fn table(&mut self, base: Value, size: u32) {
        if (2..=32).contains(&size) && self.tables.len() < 4 {
            self.tables.push((base, size));
        }
    }

    pub(super) fn candidate(&self) -> bool {
        self.ordered || !self.tables.is_empty()
    }

    pub(super) fn words(&mut self, base: Value, size: u32) {
        if (2..=16).contains(&size) && self.words.len() < 4 {
            self.words.push((base, size));
        }
    }
}

#[derive(Clone, Copy)]
enum Threshold {
    Literal(f64),
    Parameter(Value),
    Array {
        base: Value,
        length: u32,
        offset: Value,
        at: Inst,
    },
}

#[derive(Clone, Copy)]
struct Ordering {
    inclusive: bool,
    complement: bool,
}

impl Ordering {
    fn of(cc: FloatCC) -> Option<Self> {
        use FloatCC::*;
        match cc {
            LessThan | LessThanOrEqual | GreaterThan | GreaterThanOrEqual => Some(Self {
                inclusive: matches!(cc, LessThanOrEqual | GreaterThan),
                complement: matches!(cc, GreaterThan | GreaterThanOrEqual),
            }),
            _ => None,
        }
    }

    fn compare(self) -> IntCC {
        if self.complement {
            IntCC::UnsignedGreaterThanOrEqual
        } else {
            IntCC::UnsignedLessThan
        }
    }

    fn constant(self, d: f64, t: f64) -> u64 {
        if self.complement && t.is_nan() {
            return LIMIT;
        }
        let scaled = t * d;
        let rounded = if self.inclusive {
            scaled.ceil()
        } else {
            scaled
        };
        let c = (rounded as u64).min(LIMIT);
        let v = c as f64 / d;
        c + u64::from(if self.inclusive { v <= t } else { v < t })
    }

    fn emit(self, pos: &mut FuncCursor, d: Value, t: Value) -> Value {
        let scaled = pos.ins().fmul(t, d);
        let rounded = if self.inclusive {
            pos.ins().ceil(scaled)
        } else {
            scaled
        };
        let raw = pos.ins().fcvt_to_uint_sat(I64, rounded);
        let high = pos.ins().iconst(I64, LIMIT as i64);
        let c = pos.ins().umin(raw, high);
        let converted = pos.ins().fcvt_from_uint(F64, c);
        let v = pos.ins().fdiv(converted, d);
        let cc = if self.inclusive {
            FloatCC::LessThanOrEqual
        } else {
            FloatCC::LessThan
        };
        let holds = pos.ins().fcmp(cc, v, t);
        let add = pos.ins().uextend(I64, holds);
        let boundary = pos.ins().iadd(c, add);
        if self.complement {
            // NaN is unordered, so neither '>' nor '>=' may succeed.
            let nan = pos.ins().fcmp(FloatCC::Unordered, t, t);
            pos.ins().select(nan, high, boundary)
        } else {
            boundary
        }
    }
}

pub(super) struct Rewrite {
    comparison: Inst,
    key: Value,
    divisor: Ieee64,
    order: Ordering,
    threshold: Threshold,
}

impl Rewrite {
    pub(super) fn changes_control(&self) -> bool {
        matches!(self.threshold, Threshold::Array { .. })
    }
    pub(super) fn description(&self) -> String {
        let source = match self.threshold {
            Threshold::Literal(_) => "literal".to_owned(),
            Threshold::Parameter(_) => "parameter".to_owned(),
            Threshold::Array { length, .. } => format!("array({length})"),
        };
        format!("{}=integer-cutoff({source})", self.comparison)
    }
}

fn inst(f: &Function, value: Value) -> Option<Inst> {
    let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(value)) else {
        return None;
    };
    Some(i)
}

fn float(f: &Function, v: Value) -> Option<Ieee64> {
    let Data::UnaryIeee64 {
        opcode: Op::F64const,
        imm,
    } = f.dfg.insts[inst(f, v)?]
    else {
        return None;
    };
    Some(imm)
}

fn literal(f: &Function, v: Value) -> Option<u64> {
    let Data::UnaryImm {
        opcode: Op::Iconst,
        imm,
    } = f.dfg.insts[inst(f, v)?]
    else {
        return None;
    };
    Some(imm.bits() as u64)
}

// Private calls can return binary64 as a single integer word. Look
// through exact round trips only. A conversion or arithmetic stops here.
fn cast(f: &Function, flow: &Flow, v: Value) -> Option<Value> {
    let i = inst(f, v)?;
    (f.dfg.insts[i].opcode() == Op::Bitcast).then(|| flow.resolved(f, f.dfg.inst_args(i)[0]))
}

fn quotient(f: &Function, flow: &Flow, v: Value, at: Inst) -> Option<(Value, Ieee64, Inst)> {
    let mut v = flow.resolved(f, v);
    if let Some(word) = cast(f, flow, v) {
        v = cast(f, flow, word)?;
        if f.dfg.value_type(word) != I64 || f.dfg.value_type(v) != F64 {
            return None;
        }
    }
    let div = inst(f, v)?;
    let Data::Binary {
        opcode: Op::Fdiv,
        args: [numer, denom],
    } = f.dfg.insts[div]
    else {
        return None;
    };
    let divisor = float(f, flow.resolved(f, denom))?;
    let d = f64::from_bits(divisor.bits());
    if d < 1.0 || !d.is_finite() || !flow.domtree.dominates(div, at, &f.layout) {
        return None;
    }
    let cvt = inst(f, flow.resolved(f, numer))?;
    let Data::Unary {
        opcode: Op::FcvtFromUint,
        arg: key,
    } = f.dfg.insts[cvt]
    else {
        return None;
    };
    let key = f.dfg.resolve_aliases(key);
    if f.dfg.value_type(key) != I64
        || unsigned_high(f, key)? >= LIMIT
        || !flow.domtree.dominates(cvt, at, &f.layout)
    {
        return None;
    }
    Some((key, divisor, div))
}

// Retain the original bounds trap and use the same byte offset. A smaller
// constant index proof is equivalent. No new pointer provenance is inferred.
fn checked_offset(f: &Function, at: Inst, offset: Value, length: u32) -> bool {
    let Some(scale) = inst(f, offset) else {
        return false;
    };
    let Data::Binary {
        opcode: Op::Ishl,
        args: [index, amount],
    } = f.dfg.insts[scale]
    else {
        return false;
    };
    if literal(f, amount) != Some(3) {
        return false;
    }
    let index = f.dfg.resolve_aliases(index);
    if unsigned_high(f, index).is_some_and(|hi| hi < u64::from(length)) {
        return true;
    }
    let mut prev = at;
    for _ in 0..12 {
        let Some(i) = f.layout.prev_inst(prev) else {
            break;
        };
        prev = i;
        if let Data::CondTrap {
            opcode: Op::Trapnz,
            arg,
            ..
        } = f.dfg.insts[i]
            && let Some(cmp) = inst(f, arg)
            && let Data::IntCompare {
                opcode: Op::Icmp,
                cond: IntCC::UnsignedGreaterThanOrEqual,
                args: [x, n],
            } = f.dfg.insts[cmp]
            && f.dfg.resolve_aliases(x) == index
            && literal(f, n) == Some(u64::from(length))
        {
            return true;
        }
    }
    false
}

fn source(
    f: &Function,
    flow: &Flow,
    inputs: &Inputs,
    t: Value,
    cmp: Inst,
    frame: u32,
) -> Option<Threshold> {
    let t = flow.resolved(f, t);
    if let Some(imm) = float(f, t) {
        return Some(Threshold::Literal(f64::from_bits(imm.bits())));
    }
    let arg = cast(f, flow, t).unwrap_or(t);
    if let ValueDef::Param(b, _) = f.dfg.value_def(arg)
        && Some(b) == f.layout.entry_block()
        && matches!(f.dfg.value_type(arg), I64 | F64)
    {
        return Some(Threshold::Parameter(arg));
    }
    let at = inst(f, t)?;
    let Data::Load {
        opcode: Op::Load,
        arg,
        flags,
        offset,
    } = f.dfg.insts[at]
    else {
        return None;
    };
    if i32::from(offset) != 0
        || f.dfg.mem_flags[flags] != MemFlagsData::new()
        || !flow.domtree.dominates(at, cmp, &f.layout)
    {
        return None;
    }
    let Data::Binary {
        opcode: Op::Iadd,
        args: [base, offset],
    } = f.dfg.insts[inst(f, arg)?]
    else {
        return None;
    };
    let base = flow.resolved(f, base);
    let &(_, length) = inputs.tables.iter().find(|(v, _)| *v == base)?;
    // Include slots imported by inlining as well as the logical frame.
    let room = MAX_FRAME_BYTES - length * 8;
    if frame > room || f.sized_stack_slots.len() > 64 || !checked_offset(f, at, offset, length) {
        return None;
    }
    f.sized_stack_slots.values().try_fold(room, |left, slot| {
        let padding = 1u32.checked_shl(u32::from(slot.align_shift))? - 1;
        left.checked_sub(slot.size)?.checked_sub(padding)
    })?;
    Some(Threshold::Array {
        base,
        length,
        offset,
        at,
    })
}

fn prepare(f: &Function, flow: &Flow, inputs: &Inputs, cmp: Inst, frame: u32) -> Option<Rewrite> {
    let Data::FloatCompare {
        opcode: Op::Fcmp,
        cond,
        args: [a, b],
    } = f.dfg.insts[cmp]
    else {
        return None;
    };
    if f.dfg.value_type(a) != F64 {
        return None;
    }
    let (cc, t, (key, divisor, div)) = if let Some(q) = quotient(f, flow, a, cmp) {
        (cond, b, q)
    } else {
        (cond.swap_args(), a, quotient(f, flow, b, cmp)?)
    };
    let order = Ordering::of(cc)?;
    let threshold = source(f, flow, inputs, t, cmp, frame)?;
    if !matches!(threshold, Threshold::Literal(_)) {
        let mut loops = LoopAnalysis::new();
        loops.compute(f, &flow.cfg, &flow.domtree);
        let lp = loops.innermost_loop(f.layout.inst_block(div)?)?;
        if !loops.is_in_loop(f.layout.inst_block(cmp)?, lp) {
            return None;
        }
        // Amortize table construction across repeated queries, not a
        // single walk over thresholds using an invariant search key.
        if let Threshold::Array { .. } = threshold
            && loops.loop_parent(lp).is_none()
            && loops.innermost_loop(f.layout.inst_block(cmp)?) == Some(lp)
        {
            return None;
        }
    }
    Some(Rewrite {
        comparison: cmp,
        key,
        divisor,
        order,
        threshold,
    })
}

fn apply(f: &mut Function, r: &Rewrite, inputs: &mut Inputs) {
    let entry = f.layout.entry_block().unwrap();
    let first = f.layout.first_inst(entry).unwrap();
    let mem = MemFlagsData::new();
    let boundary = match r.threshold {
        Threshold::Literal(t) => {
            let limit = r.order.constant(f64::from_bits(r.divisor.bits()), t);
            FuncCursor::new(f)
                .at_inst(r.comparison)
                .ins()
                .iconst(I64, limit as i64)
        }
        Threshold::Parameter(arg) => {
            let mut pos = FuncCursor::new(f).at_inst(first);
            let d = pos.ins().f64const(r.divisor);
            let t = if pos.func.dfg.value_type(arg) == I64 {
                pos.ins().bitcast(F64, mem, arg)
            } else {
                arg
            };
            r.order.emit(&mut pos, d, t)
        }
        Threshold::Array {
            base,
            length,
            offset,
            at,
        } => {
            // Both tables have the same element width. The shared typed
            // array loan covers every read and excludes mutation for the
            // call. Never write into the caller's storage.
            let bytes = length * 8;
            let slot = f.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                bytes,
                3,
            ));
            let init = f.dfg.make_block();
            let rest = f.dfg.make_block();
            f.layout.split_block(rest, first);
            f.layout.insert_block(init, rest);
            let index = f.dfg.append_block_param(init, I64);
            let mut pos = FuncCursor::new(f).at_bottom(entry);
            let d = pos.ins().f64const(r.divisor);
            let zero = pos.ins().iconst(I64, 0);
            let table = pos.ins().stack_addr(I64, slot, 0);
            inputs.words(table, length);
            pos.ins().jump(init, &[zero.into()]);
            pos.goto_bottom(init);
            let src = pos.ins().iadd(base, index);
            let t = pos.ins().load(F64, mem, src, 0);
            let cutoff = r.order.emit(&mut pos, d, t);
            let dst = pos.ins().iadd(table, index);
            pos.ins().store(mem, cutoff, dst, 0);
            let next = pos.ins().iadd_imm_s(index, 8);
            let more = pos
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, next, i64::from(bytes));
            pos.ins().brif(more, init, &[next.into()], rest, &[]);
            pos.goto_inst(at);
            let address = pos.ins().iadd(table, offset);
            pos.ins().load(I64, mem, address, 0)
        }
    };
    f.dfg.insts[r.comparison] = Data::IntCompare {
        opcode: Op::Icmp,
        cond: r.order.compare(),
        args: [r.key, boundary],
    };
    if let Threshold::Array { at, .. } = r.threshold {
        // The address is in bounds at this point. Leave the guard in
        // place but avoid a second read if this was the only use.
        let old = f.dfg.first_result(at);
        let used = f
            .layout
            .blocks()
            .flat_map(|b| f.layout.block_insts(b))
            .flat_map(|i| f.dfg.inst_values(i))
            .take(4097)
            .enumerate()
            .any(|(n, v)| n == 4096 || f.dfg.resolve_aliases(v) == old);
        if !used {
            f.layout.remove_inst(at);
        }
    }
}

pub(super) fn run(f: &mut Function, flow: &Flow, inputs: &mut Inputs, frame: u32) -> Option<Rewrite> {
    // One setup per function at most. Bound the number of expression
    // queries independently of function size.
    let r = f
        .layout
        .blocks()
        .filter(|&b| flow.domtree.is_reachable(b))
        .flat_map(|b| f.layout.block_insts(b))
        .filter(|&i| f.dfg.insts[i].opcode() == Op::Fcmp)
        .take(8)
        .find_map(|i| prepare(f, flow, inputs, i, frame))?;
    apply(f, &r, inputs);
    Some(r)
}

#[test]
fn cutoffs_preserve_ordered_comparisons_next_to_rounding_boundaries() {
    use FloatCC::*;
    let mut seed = 7u64;
    for n in 0..512 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let d = match n % 6 {
            0 => 1.0,
            1 => 13.0,
            2 => f64::MAX,
            3 => 1.5,
            4 => f64::from_bits((1.0f64).to_bits() + (seed & ((1 << 52) - 1))),
            _ => ((seed >> 1) | 1) as f64,
        };
        for x in [0, 1, 2, seed % LIMIT, LIMIT - 1] {
            let v = x as f64 / d;
            for t in [
                v,
                v.next_down(),
                v.next_up(),
                -0.0,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NAN,
                f64::from_bits(seed),
            ] {
                for (cc, expected) in [
                    (LessThan, v < t),
                    (LessThanOrEqual, v <= t),
                    (GreaterThan, v > t),
                    (GreaterThanOrEqual, v >= t),
                ] {
                    let order = Ordering::of(cc).unwrap();
                    let below = x < order.constant(d, t);
                    assert_eq!(below ^ order.complement, expected, "{x}/{d} {cc:?} {t}");
                }
            }
        }
    }
}
