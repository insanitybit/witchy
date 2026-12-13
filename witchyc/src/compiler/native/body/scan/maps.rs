//! Unit-stride byte stores. Recover the ephemeral cell loan and preserve
//! every defined scalar on exit, including a rebound cell pointer.
use super::*;
use crate::compiler::{
    instances::Plan,
    logical_body::{Bits, Reach},
    native::Function,
};

#[derive(Clone, Copy)]
pub(in crate::compiler::native) enum Operand {
    First,
    Second,
    Literal(u8),
}

impl Operand {
    fn swapped(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
            Self::Literal(_) => self,
        }
    }
}

const DIRECT: [Operand; 2] = [Operand::First, Operand::Second];

// Track operand order through every total wrapper, including subtraction.
// The caller still has to prove both lane accesses safe before packing.
pub(in crate::compiler::native) fn summarize(
    plan: &Plan,
    functions: &mut [Function],
    mut fuel: usize,
) {
    let byte = Ty::Unsigned(Scalar::U8);
    for (i, target) in functions.iter_mut().enumerate() {
        let mut id = i;
        let mut inputs = DIRECT;
        for _ in 0..8 {
            if fuel == 0 {
                return;
            }
            fuel -= 1;
            let Some(instance) = plan.instances.get(id) else {
                break;
            };
            let f = &instance.function;
            if f.result != byte
                || !(1..=2).contains(&f.params.len())
                || !f.params.iter().all(|&ty| ty == byte)
                || f.suspends
                || f.contract.is_some()
                || !f.addressed.is_empty()
            {
                break;
            }
            let [Stmt::Return(expr, drops, _)] = body(&f.body) else {
                break;
            };
            if !drops.is_empty() {
                break;
            }
            let Some((op, args)) = operation(expr) else {
                break;
            };
            // Map each operand back to its original actual argument.
            // A wrapper may permute, repeat or ignore a parameter.
            let route = |arg: &Expr| {
                if arg.ty != byte {
                    return None;
                }
                if let Logical::U64(n) = arg.kind {
                    return Some(Operand::Literal(u8::try_from(n).ok()?));
                }
                let i = root(arg)? as usize;
                (i < f.params.len()).then(|| inputs[i])
            };
            let (Some(a), Some(b)) = (route(args[0]), route(args[1])) else { break };
            inputs = [a, b];
            match op {
                Operation::Direct(bits) => {
                    target.byte_op = Some((bits, inputs));
                    break;
                }
                Operation::Call(callee) => id = callee,
            }
        }
    }
}

enum Operation {
    Direct(Bits),
    Call(usize),
}

// Truncation is represented as a conversion of a remainder. The low
// byte of wrapping arithmetic depends only on the two byte operands.
// Widened byte sums and products fit U64. Ordered checked subtraction
// can underflow before truncation and must stay scalar.
fn truncated(e: &Expr) -> Option<(Operation, [&Expr; 2])> {
    if e.ty != Ty::Unsigned(Scalar::U8) {
        return None;
    }
    let Logical::Widen(low) = &e.kind else {
        return None;
    };
    let Logical::Binary(_, Binary::Rem, value, modulus) = &low.kind else {
        return None;
    };
    if !matches!(modulus.kind, Logical::U64(256)) || value.ty != Ty::U64 {
        return None;
    }
    let (op, a, b) = match &value.kind {
        Logical::Bits(_, bits @ (Bits::WrapAdd | Bits::WrapSub | Bits::WrapMul), args) => {
            let [a, b] = args.as_slice() else { return None };
            (*bits, a, b)
        }
        Logical::Binary(_, Binary::Add, a, b) => (Bits::WrapAdd, a.as_ref(), b.as_ref()),
        Logical::Binary(_, Binary::Mul, a, b) => (Bits::WrapMul, a.as_ref(), b.as_ref()),
        _ => return None,
    };
    fn byte(e: &Expr) -> Option<&Expr> {
        let Logical::Widen(inner) = &e.kind else {
            return None;
        };
        (inner.ty == Ty::Unsigned(Scalar::U8)).then_some(inner)
    }
    Some((Operation::Direct(op), [byte(a)?, byte(b)?]))
}

fn operation(e: &Expr) -> Option<(Operation, [&Expr; 2])> {
    let (op, args) = match &e.kind {
        Logical::Bits(_, op @ (Bits::Xor | Bits::And | Bits::Or), args) => {
            (Operation::Direct(*op), args.as_slice())
        }
        Logical::Call(call) if call.contract_site.is_none() => (
            Operation::Call(call.instance? as usize),
            call.args.as_slice(),
        ),
        _ => return truncated(e),
    };
    match args {
        [a, b] => Some((op, [a, b])),
        // A unary wrapper has only one actual lane source.
        [a] if matches!(op, Operation::Call(_)) => Some((op, [a, a])),
        _ => None,
    }
}

struct Kernel<'a> {
    index: u32,
    visible: u32,
    end: &'a Expr,
    dst: &'a Expr,
    cell: u32,
    saved: Option<u32>,
    source: Option<&'a Expr>,
    other: Option<&'a Expr>,
    key: Option<&'a Expr>,
    op: Option<(Bits, [Operand; 2])>,
}

fn kernel<'a>(
    functions: &[Function],
    zip: bool,
    canonical: bool,
    test: &'a Expr,
    stmts: &'a [Stmt],
) -> Option<Kernel<'a>> {
    let Some((start, end)) = ascending(test, canonical) else {
        return None;
    };
    let index = root(start)?;
    let (visible, ops) = match body(stmts) {
        [ops @ .., step] if unit_step(step, canonical) == Some(index) => (index, ops),
        [Stmt::Set(copy, e), step, ops @ ..]
            if root(e) == Some(index) && *copy != index && unit_step(step, canonical) == Some(index) =>
        {
            (*copy, ops)
        }
        _ => return None,
    };
    let [
        prefix @ ..,
        Stmt::Set(cell, addr),
        Stmt::StorePlace(_, p, None, rhs),
    ] = ops
    else {
        return None;
    };
    let Logical::SliceAt(dst, at, Reach::Trap) = &addr.kind else {
        return None;
    };
    let byte = Ty::Unsigned(Scalar::U8);
    if p.root != *cell
        || !p.pointer
        || !p.mutable
        || !p.projections.is_empty()
        || p.ty != byte
        || root(at)? != visible
    {
        return None;
    }
    let (saved, expr) = match prefix {
        [] => (None, rhs),
        [Stmt::Set(id, e)] if root(rhs) == Some(*id) => (Some(*id), e),
        _ => return None,
    };
    let input = |read: &'a Expr| {
        let Logical::SliceIndex(src, pos, _) = &read.kind else {
            return None;
        };
        (read.ty == byte && root(pos)? == visible).then_some(src.as_ref())
    };
    let (source, other, key, op) = match operation(expr) {
        Some((operation, [a, b])) => {
            let (bits, inputs) = match operation {
                Operation::Direct(bits) => (bits, DIRECT),
                Operation::Call(id) => functions.get(id)?.byte_op?,
            };
            if !zip && matches!(bits, Bits::WrapAdd | Bits::WrapSub | Bits::WrapMul) {
                return None;
            }
            let swap = !matches!(a.kind, Logical::SliceIndex(..));
            let (read, key) = if swap { (b, a) } else { (a, b) };
            // Keep both actuals in the access plan even if one is
            // unused. Its evaluation may still fail in the scalar loop.
            let op = (bits, if swap { inputs.map(Operand::swapped) } else { inputs });
            let src = input(read)?;
            if zip && matches!(key.kind, Logical::SliceIndex(..)) {
                (Some(src), Some(input(key)?), None, Some(op))
            } else {
                (Some(src), None, Some(key), Some(op))
            }
        }
        None if zip && matches!(expr.kind, Logical::SliceIndex(..)) => {
            (Some(input(expr)?), None, None, None)
        }
        _ => (None, None, Some(expr), None),
    };
    let stable = |id| id != visible && id != index && id != *cell && Some(id) != saved;
    if let Some(key) = key
        && (key.ty != byte || (!matches!(key.kind, Logical::U64(_)) && !stable(root(key)?)))
    {
        return None;
    }
    if !stable(root(dst)?)
        || [source, other]
            .into_iter()
            .flatten()
            .any(|s| !root(s).is_some_and(stable))
    {
        return None;
    }
    match &end.kind {
        Logical::SliceLen(slice) if [Some(dst.as_ref()), source, other]
            .into_iter().flatten().any(|access| root(slice) == root(access)) => (),
        Logical::U64(n) if *n >= 16 => (),
        _ if stable(root(end)?) => (),
        _ => return None,
    }
    Some(Kernel {
        index,
        visible,
        end,
        dst,
        cell: *cell,
        saved,
        source,
        other,
        key,
        op,
    })
}

impl Body<'_, '_> {
    pub(super) fn map_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        let Some(k) = kernel(self.functions, self.loops.zipmaps, self.loops.canonical, test, stmts) else {
            return Ok(false);
        };
        let scalar = |id: u32| match self.locals[id as usize] {
            Local::Scalar(v, I64) => Some(v),
            _ => None,
        };
        let (Some(index), Some(copy), Some(cell)) =
            (scalar(k.index), scalar(k.visible), scalar(k.cell))
        else {
            return Ok(false);
        };
        if [k.saved, k.key.and_then(root), root(k.end)]
            .into_iter()
            .flatten()
            .any(|id| scalar(id).is_none())
        {
            return Ok(false);
        }
        let saved = k.saved.and_then(scalar);
        for e in [Some(k.dst), k.source, k.other].into_iter().flatten() {
            let id = root(e).unwrap();
            if (id < 64 && self.loops.short_slices & (1 << id) != 0)
                || !matches!(self.locals[id as usize], Local::Words(..))
                || self.element_stride(e.ty)? != 1
            {
                return Ok(false);
            }
        }
        if self.loops.growth + 80 + 32 * usize::from(k.other.is_some()) > self.loops.available {
            self.loops.map_limits += 1;
            return Ok(false);
        }
        let (dst, extent) = self.slice(k.dst)?;
        // All participating descriptors are stable scalar words. The
        // controlling extent may come from either input or the output.
        // Each other extent still needs its own check before any access.
        let end = self.one(k.end)?;
        let mut safe = self
            .fb
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, end, extent);
        // Read-only inputs may overlap each other. Check each against
        // the output separately. Equal roots read the exact lane written.
        let mut bases = [dst; 2];
        let mut span = None;
        for (lane, src) in [k.source, k.other].into_iter().enumerate() {
            let Some(src) = src else { continue };
            if lane == 1 && k.source.and_then(root) == root(src) {
                bases[1] = bases[0];
                continue;
            }
            if root(src) == root(k.dst) {
                continue;
            }
            self.loops.guarded_maps += 1;
            let (base, len) = self.slice(src)?;
            bases[lane] = base;
            let fits = self.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, len);
            safe = self.fb.ins().band(safe, fits);
            // Both streams touch [start, end) relative to their bases.
            // Only the accessed bytes must be disjoint. A reversed range
            // cannot enter the vector body even if subtraction wraps.
            let bytes = *span.get_or_insert_with(|| {
                let start = self.fb.use_var(index);
                self.fb.ins().isub(end, start)
            });
            // Absolute distance avoids forming a one-past pointer.
            let lower = self.fb.ins().icmp(IntCC::UnsignedLessThan, base, dst);
            let a = self.fb.ins().isub(dst, base);
            let b = self.fb.ins().isub(base, dst);
            let distance = self.fb.ins().select(lower, a, b);
            let disjoint = self
                .fb
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, distance, bytes);
            safe = self.fb.ins().band(safe, disjoint);
        }
        let key = if let Some(key) = k.key {
            let word = self.one(key)?;
            let byte = self.fb.ins().ireduce(I8, word);
            Some(self.fb.ins().splat(I8X16, byte))
        } else {
            if k.other.is_some() {
                self.loops.zipped += 1;
                self.loops.growth += 32;
            } else {
                self.loops.copied += 1;
            }
            None
        };
        // Materialize literal vectors outside the loop. Preserve all
        // input extent checks even for a constant result.
        let constants = k.op.map(|(_, inputs)| inputs.map(|operand| {
            if let Operand::Literal(n) = operand {
                let byte = self.fb.ins().iconst(I8, i64::from(n));
                Some(self.fb.ins().splat(I8X16, byte))
            } else {
                None
            }
        }));
        let stop = self.chunk_stop(end, 16);
        let head = self.fb.create_block();
        let run = self.fb.create_block();
        let tail = self.fb.create_block();
        self.fb.ins().brif(safe, head, &[], tail, &[]);
        self.switch_to(head);
        let at = self.fb.use_var(index);
        let go = self.chunk_fits(at, end, 16, stop);
        self.fb.ins().brif(go, run, &[], tail, &[]);
        self.switch_to(run);
        let target = self.fb.ins().iadd(dst, at);
        let mut load = |base| {
            let addr = self.fb.ins().iadd(base, at);
            self.fb.ins().load(I8X16, MemFlagsData::new(), addr, 0)
        };
        let result = if let Some((op, inputs)) = k.op {
            let bytes = load(bases[0]);
            let key = key.unwrap_or_else(|| {
                if bases[0] == bases[1] { bytes } else { load(bases[1]) }
            });
            let constants = constants.expect("operation has prepared operands");
            let [bytes, key] = [0, 1].map(|i| match inputs[i] {
                Operand::First => bytes,
                Operand::Second => key,
                Operand::Literal(_) => constants[i].expect("prepared literal"),
            });
            match op {
                Bits::WrapAdd => self.fb.ins().iadd(bytes, key),
                Bits::WrapSub => self.fb.ins().isub(bytes, key),
                Bits::WrapMul => self.byte_product(bytes, key),
                Bits::Xor => self.fb.ins().bxor(bytes, key),
                Bits::And => self.fb.ins().band(bytes, key),
                Bits::Or => self.fb.ins().bor(bytes, key),
                _ => unreachable!(),
            }
        } else {
            key.unwrap_or_else(|| load(bases[0]))
        };
        self.fb.ins().store(MemFlagsData::new(), result, target, 0);
        let last = self.fb.ins().iadd_imm_s(target, 15);
        self.fb.def_var(cell, last);
        if let Some(v) = saved {
            let lane = self.fb.ins().extractlane(result, 15);
            let wide = self.fb.ins().uextend(I64, lane);
            self.fb.def_var(v, wide);
        }
        if index != copy {
            let last = self.fb.ins().iadd_imm_s(at, 15);
            self.fb.def_var(copy, last);
        }
        let next = self.fb.ins().iadd_imm_s(at, 16);
        self.fb.def_var(index, next);
        self.fb.ins().jump(head, &[]);
        self.switch_to(tail);
        Ok(true)
    }
}
