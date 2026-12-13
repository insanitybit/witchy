//! Vector prefixes for read-only byte scans. A selected chunk has sixteen
//! initialized bytes and no effects other than changes to scalar SSA locals.
//! The ordinary scalar loop still executes the tail and all failing paths.
pub(in crate::compiler::native) mod condition;
mod fold;
use super::{
    Binary, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result, Stmt, Ty,
};
use crate::compiler::scalar::Scalar;
use cranelift_codegen::ir::types::{I8, I8X16, I16};

fn root(e: &Expr) -> Option<u32> {
    match &e.kind {
        Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => Some(p.root),
        _ => None,
    }
}

fn increment(s: &Stmt) -> Option<u32> {
    match s {
        Stmt::StorePlace(_, p, Some(Binary::Add), e)
            if !p.pointer
                && p.projections.is_empty()
                && p.ty == Ty::U64
                && matches!(e.kind, Logical::U64(1)) =>
        {
            Some(p.root)
        }
        _ => None,
    }
}

fn body(stmts: &[Stmt]) -> &[Stmt] {
    match stmts {
        [rest @ .., Stmt::Expire(_)] => rest,
        _ => stmts,
    }
}

struct Scan<'a> {
    index: u32,
    bytes: &'a Expr,
    needle: &'a Expr,
    relation: IntCC,
    total: Option<u32>,
}

fn relation(op: &Binary) -> Option<IntCC> {
    Some(match op {
        Binary::Eq => IntCC::Equal,
        Binary::Ne => IntCC::NotEqual,
        Binary::Lt => IntCC::UnsignedLessThan,
        Binary::Gt => IntCC::UnsignedGreaterThan,
        Binary::Ge => IntCC::UnsignedGreaterThanOrEqual,
        Binary::Le => IntCC::UnsignedLessThanOrEqual,
        _ => return None,
    })
}

// A complete, total leaf body. Keep the summary on this specialization
// only. No CLIF values or proof premises cross the call boundary.
pub(in crate::compiler::native) fn predicate(
    f: &crate::compiler::logical_body::Function,
) -> Option<IntCC> {
    let byte = Ty::Unsigned(Scalar::U8);
    if f.params.as_slice() != [byte, byte] || f.result != Ty::Bool || f.contract.is_some() {
        return None;
    }
    let [Stmt::Return(value, drops, _)] = body(&f.body) else { return None };
    let Logical::Binary(_, op, x, y) = &value.kind else { return None };
    if !drops.is_empty() || root(x)? != 0 || root(y)? != 1 {
        return None;
    }
    relation(op)
}

fn recognize<'a>(functions: &[super::super::Function], test: &'a Expr, stmts: &'a [Stmt], conditions: bool) -> Option<Scan<'a>> {
    let Logical::Binary(_, Binary::Lt, i, n) = &test.kind else {
        return None;
    };
    let Logical::SliceLen(bytes) = &n.kind else {
        return None;
    };
    let index = root(i)?;
    let [Stmt::If(check, yes, no), step] = body(stmts) else {
        return None;
    };
    if increment(step)? != index || !no.is_empty() {
        return None;
    }
    // Both forms pass through the same operand checks below. In particular,
    // neither argument can contain a call, mutation or an extra checked operation.
    let (relation, y) = if conditions {
        condition::direct(functions, check, root(bytes)?, index)?
    } else {
        let (relation, x, y) = match &check.kind {
            Logical::Binary(_, op, x, y) => (relation(op)?, x.as_ref(), y.as_ref()),
            Logical::Call(call) => {
                let [x, y] = call.args.as_slice() else { return None };
                (functions.get(call.instance? as usize)?.predicate?, x, y)
            }
            _ => return None,
        };
        let Logical::SliceIndex(data, at, _) = &x.kind else {
            return None;
        };
        if root(data)? != root(bytes)?
            || root(at)? != index
            || x.ty != Ty::Unsigned(Scalar::U8)
            || y.ty != x.ty
        {
            return None;
        }
        (relation, y)
    };
    let total = match body(yes) {
        [Stmt::Return(val, _, _)] if root(val)? == index => None,
        [s] => Some(increment(s)?),
        _ => return None,
    };
    if total == Some(index) {
        return None;
    }
    Some(Scan {
        index,
        bytes,
        needle: y,
        relation,
        total,
    })
}

impl Body<'_, '_> {
    pub(super) fn scan_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<()> {
        if !self.loops.scan
            || self.loops.growth + 40 > self.loops.available
            || self.loops.visits >= self.loops.visit_limit
        {
            return Ok(());
        }
        self.loops.visits += 1;
        self.loops.scan_visits += 1;
        let start = self.loops.measure.then(std::time::Instant::now);
        let result = self.emit_scan(test, stmts);
        if let Some(t) = start {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
        result
    }
    fn emit_scan(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<()> {
        let Some(s) = recognize(self.functions, test, stmts, self.loops.conditions) else {
            if !self.loops.fold {
                return Ok(());
            }
            self.loops.fold_visits += 1;
            let start = self.loops.measure.then(std::time::Instant::now);
            let result = self.fold_bytes(test, stmts);
            if let Some(t) = start {
                self.loops.fold_ns += t.elapsed().as_nanos();
            }
            return result;
        };
        let scalar = |id: u32| match self.locals[id as usize] {
            Local::Scalar(v, I64) => Some(v),
            _ => None,
        };
        let Some(index) = scalar(s.index) else {
            return Ok(());
        };
        let total = match s.total {
            Some(id) => match scalar(id) {
                Some(v) => Some(v),
                None => return Ok(()),
            },
            None => None,
        };
        if !matches!(s.needle.kind, Logical::U64(_)) && root(s.needle).and_then(scalar).is_none() {
            return Ok(());
        }
        let Some(data) = root(s.bytes) else {
            return Ok(());
        };
        if !matches!(self.locals[data as usize], Local::Words(..))
            || self.element_stride(s.bytes.ty)? != 1
        {
            return Ok(());
        }
        self.loops.growth += 40;
        self.loops.scans += 1;
        let (base, len) = self.slice(s.bytes)?;
        let needle = self.one(s.needle)?;
        let byte = self.fb.ins().ireduce(I8, needle);
        let broadcast = self.fb.ins().splat(I8X16, byte);
        let head = self.fb.create_block();
        let run = self.fb.create_block();
        let tail = self.fb.create_block();
        self.fb.ins().jump(head, &[]);
        self.switch_to(head);
        let i = self.fb.use_var(index);
        let in_range = self.fb.ins().icmp(IntCC::UnsignedLessThan, i, len);
        let left = self.fb.ins().isub(len, i);
        let full = self
            .fb
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, left, 16);
        let mut ready = self.fb.ins().band(in_range, full);
        // No lane can overflow a count with at least sixteen increments
        // left. Otherwise let the scalar path decide exactly which one fails.
        if let Some(v) = total {
            let count = self.fb.use_var(v);
            let limit = self.constant(u64::MAX - 16);
            let room = self
                .fb
                .ins()
                .icmp(IntCC::UnsignedLessThanOrEqual, count, limit);
            ready = self.fb.ins().band(ready, room);
        }
        self.fb.ins().brif(ready, run, &[], tail, &[]);
        self.switch_to(run);
        let addr = self.fb.ins().iadd(base, i);
        let bytes = self.fb.ins().load(I8X16, MemFlagsData::new(), addr, 0);
        let flags = self.fb.ins().icmp(s.relation, bytes, broadcast);
        let bits = self.fb.ins().vhigh_bits(I16, flags);
        let mask = self.fb.ins().uextend(I64, bits);
        let next = self.fb.ins().iadd_imm_s(i, 16);
        if let Some(v) = total {
            let n = self.fb.ins().popcnt(mask);
            let old = self.fb.use_var(v);
            let new = self.fb.ins().iadd(old, n);
            self.fb.def_var(v, new);
            self.fb.def_var(index, next);
            self.fb.ins().jump(head, &[]);
        } else {
            // Re-enter the original scalar body at the first hit. Its
            // return expression, cleanup and ABI are emitted just once.
            let hit = self.fb.ins().icmp_imm_s(IntCC::NotEqual, mask, 0);
            let lane = self.fb.ins().ctz(mask);
            let width = self.constant(16);
            let delta = self.fb.ins().select(hit, lane, width);
            let resume = self.fb.ins().iadd(i, delta);
            self.fb.def_var(index, resume);
            self.fb.ins().brif(hit, tail, &[], head, &[]);
        }
        self.switch_to(tail);
        Ok(())
    }
}
