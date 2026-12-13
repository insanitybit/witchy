//! Unit-stride byte stores. Recover the ephemeral cell loan and preserve
//! every defined scalar on exit, including a rebound cell pointer.
use super::*;
use crate::compiler::logical_body::{Bits, Reach};

struct Kernel<'a> {
    index: u32,
    visible: u32,
    end: &'a Expr,
    dst: &'a Expr,
    cell: u32,
    saved: Option<u32>,
    source: Option<&'a Expr>,
    key: &'a Expr,
    op: Option<Bits>,
}

fn kernel<'a>(test: &'a Expr, stmts: &'a [Stmt]) -> Option<Kernel<'a>> {
    let Logical::Binary(_, Binary::Lt, start, end) = &test.kind else {
        return None;
    };
    let index = root(start)?;
    let (visible, ops) = match body(stmts) {
        [ops @ .., step] if increment(step) == Some(index) => (index, ops),
        [Stmt::Set(copy, e), step, ops @ ..]
            if root(e) == Some(index) && *copy != index && increment(step) == Some(index) =>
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
    let (source, key, op) = match &expr.kind {
        Logical::Bits(op @ (Bits::Xor | Bits::And | Bits::Or), args) => {
            let [a, b] = args.as_slice() else { return None };
            let (read, key) = if matches!(a.kind, Logical::SliceIndex(..)) {
                (a, b)
            } else {
                (b, a)
            };
            let Logical::SliceIndex(src, pos, _) = &read.kind else {
                return None;
            };
            if read.ty != byte || root(pos)? != visible {
                return None;
            }
            (Some(src.as_ref()), key, Some(*op))
        }
        _ => (None, expr, None),
    };
    let stable = |id| id != visible && id != index && id != *cell && Some(id) != saved;
    if key.ty != byte || (!matches!(key.kind, Logical::U64(_)) && !stable(root(key)?)) {
        return None;
    }
    if !stable(root(dst)?) || source.is_some_and(|s| !root(s).is_some_and(stable)) {
        return None;
    }
    match &end.kind {
        Logical::SliceLen(slice) if root(slice) == root(dst) => (),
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
        key,
        op,
    })
}

impl Body<'_, '_> {
    pub(super) fn map_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        let Some(k) = kernel(test, stmts) else {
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
        if [k.saved, root(k.key), root(k.end)]
            .into_iter()
            .flatten()
            .any(|id| scalar(id).is_none())
        {
            return Ok(false);
        }
        let saved = k.saved.and_then(scalar);
        for e in [Some(k.dst), k.source].into_iter().flatten() {
            let id = root(e).unwrap();
            if (id < 64 && self.loops.short_slices & (1 << id) != 0)
                || !matches!(self.locals[id as usize], Local::Words(..))
                || self.element_stride(e.ty)? != 1
            {
                return Ok(false);
            }
        }
        if self.loops.growth + 80 > self.loops.available {
            self.loops.map_limits += 1;
            return Ok(false);
        }
        let (dst, extent) = self.slice(k.dst)?;
        let end = if root(k.end).is_some() {
            self.one(k.end)?
        } else {
            extent
        };
        let mut safe = self
            .fb
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, end, extent);
        let mut source = dst;
        if let Some(src) = k.source
            && root(src) != root(k.dst)
        {
            self.loops.guarded_maps += 1;
            let (base, len) = self.slice(src)?;
            source = base;
            let fits = self.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, len);
            safe = self.fb.ins().band(safe, fits);
            // Absolute address distance avoids forming a one-past pointer.
            // Distinct descriptors may describe overlapping subslices.
            let lower = self.fb.ins().icmp(IntCC::UnsignedLessThan, base, dst);
            let a = self.fb.ins().isub(dst, base);
            let b = self.fb.ins().isub(base, dst);
            let distance = self.fb.ins().select(lower, a, b);
            let disjoint = self
                .fb
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, distance, end);
            safe = self.fb.ins().band(safe, disjoint);
        }
        let key = self.one(k.key)?;
        let key = self.fb.ins().ireduce(I8, key);
        let key = self.fb.ins().splat(I8X16, key);
        let head = self.fb.create_block();
        let run = self.fb.create_block();
        let tail = self.fb.create_block();
        self.fb.ins().brif(safe, head, &[], tail, &[]);
        self.switch_to(head);
        let at = self.fb.use_var(index);
        let valid = self.fb.ins().icmp(IntCC::UnsignedLessThan, at, end);
        let left = self.fb.ins().isub(end, at);
        let full = self
            .fb
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, left, 16);
        let go = self.fb.ins().band(valid, full);
        self.fb.ins().brif(go, run, &[], tail, &[]);
        self.switch_to(run);
        let target = self.fb.ins().iadd(dst, at);
        let result = if let Some(op) = k.op {
            let addr = self.fb.ins().iadd(source, at);
            let bytes = self.fb.ins().load(I8X16, MemFlagsData::new(), addr, 0);
            match op {
                Bits::Xor => self.fb.ins().bxor(bytes, key),
                Bits::And => self.fb.ins().band(bytes, key),
                Bits::Or => self.fb.ins().bor(bytes, key),
                _ => unreachable!(),
            }
        } else {
            key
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
