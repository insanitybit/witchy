//! Keep the first index of a strict byte minimum or maximum. Only the
//! best value and a fixed private destination can change on improvement.
//! A monotone stopping test needs the first qualifying lane, even when
//! a later lane has a better value. Resume scalar execution at that lane.
use super::super::{Place, Projection};
use super::{
    Binary, Body, ByteTraversal, Expr, I8, I8X16, I16, I64, InstBuilder, IntCC, Local, Logical,
    Result, Scalar, Stmt, Ty, Value, ascending, body, condition, first_lane, fold::Kind, root, unit_step,
};
use cranelift_frontend::Variable;

const GROWTH: usize = 96;

struct Plan<'a> {
    data: &'a Expr,
    limit: Option<&'a Expr>,
    cursor: Variable,
    visible: Option<Variable>,
    byte: Option<Variable>,
    best: Variable,
    output: &'a Place,
    slot: Option<(&'a Expr, u32)>,
    kind: Kind,
    cc: IntCC,
    stop: Option<(IntCC, &'a Expr)>,
}

fn element(value: &Expr, index: u32) -> Option<&Expr> {
    let Logical::SliceIndex(source, at, _) = &value.kind else { return None };
    (value.ty == Ty::Unsigned(Scalar::U8) && root(at)? == index).then_some(source)
}

fn plan<'a>(b: &Body<'_, '_>, test: &'a Expr, stmts: &'a [Stmt]) -> Option<Plan<'a>> {
    let var = |id: u32| match b.locals[id as usize] {
        Local::Scalar(v, I64) => Some(v),
        _ => None,
    };
    let (i, n) = ascending(test, b.loops.canonical)?;
    let id = root(i)?;
    let (index, visible, ops) = match body(stmts) {
        [ops @ .., step] if unit_step(step, true) == Some(id) => (id, None, ops),
        [Stmt::Set(copy, from), step, ops @ ..]
            if *copy != id && root(from)? == id && unit_step(step, true) == Some(id) =>
            (*copy, Some(var(*copy)?), ops),
        _ => return None,
    };
    let (binding, source, op) = match ops {
        [op] => (None, None, op),
        [Stmt::Set(v, e), op] => (Some(*v), Some(element(e, index)?), op),
        _ => return None,
    };
    let Stmt::If(test, yes, no) = op else { return None };
    if !no.is_empty() { return None; }
    let (cc, seed, input) = condition::direct(b.functions, test, binding, index)?;
    let kind = match cc {
        IntCC::UnsignedLessThan => Kind::Min,
        IntCC::UnsignedGreaterThan => Kind::Max,
        _ => return None,
    };
    let best = root(seed)?;
    let data = source.or(input)?;
    let slice = root(data)?;
    let [Stmt::StorePlace(_, dest, None, value), Stmt::StorePlace(_, output, None, pos), rest @ ..] = body(yes) else {
        return None;
    };
    if dest.pointer || !dest.projections.is_empty() || dest.root != best
        || dest.ty != Ty::Unsigned(Scalar::U8) || value.ty != dest.ty
        || output.pointer || output.ty != Ty::U64 || root(pos)? != index
        || [index, id].contains(&output.root)
        || !matches!(b.locals[slice as usize], Local::Words(..))
    {
        return None;
    }
    let byte = if let Some(v) = binding {
        if best == v || root(value)? != v { return None; }
        Some(var(v)?)
    } else {
        if root(element(value, index)?)? != slice { return None; }
        None
    };
    // Indexing the destination cannot depend on any changing local.
    // Guard its extent without speculatively performing the store.
    let invariant = |e: &Expr| matches!(e.kind, Logical::U64(_)) || root(e).is_some_and(|v|
        ![id, index, output.root, best].contains(&v) && binding != Some(v) && var(v).is_some());
    let slot = match output.projections.as_slice() {
        [] if var(output.root).is_some() => None,
        [Projection::Index { value, length, .. }]
            if matches!(b.locals[output.root as usize], Local::Stack(..)) && invariant(value) =>
            Some((value, length.fixed())),
        _ => return None,
    };
    let limit = match &n.kind {
        Logical::SliceLen(base) if root(base)? == slice => None,
        _ if invariant(n) => Some(n),
        _ => return None,
    };
    let stop = match rest {
        [] => None,
        [Stmt::If(test, then, otherwise)] if matches!(body(then), [Stmt::Break]) && otherwise.is_empty() => {
            let Logical::Binary(_, cmp, a, bound) = &test.kind else { return None };
            if root(a)? != best || bound.ty != dest.ty || !invariant(bound) { return None; }
            let test = match (kind, cmp) {
                (Kind::Min, Binary::Lt) => IntCC::UnsignedLessThan,
                (Kind::Min, Binary::Le) => IntCC::UnsignedLessThanOrEqual,
                (Kind::Max, Binary::Gt) => IntCC::UnsignedGreaterThan,
                (Kind::Max, Binary::Ge) => IntCC::UnsignedGreaterThanOrEqual,
                _ => return None,
            };
            Some((test, bound.as_ref()))
        }
        _ => return None,
    };
    Some(Plan { data, limit, cursor: var(id)?, visible, byte, best: var(best)?, output, slot, kind, cc, stop })
}

fn first(b: &mut Body<'_, '_>, flags: Value) -> Value {
    if b.loops.lanes && cfg!(target_endian = "little") {
        first_lane(&mut b.fb.cursor(), flags, 2)
    } else {
        let mask = b.fb.ins().vhigh_bits(I16, flags);
        let bits = b.fb.ins().uextend(I64, mask);
        b.fb.ins().ctz(bits)
    }
}

fn splat(b: &mut Body<'_, '_>, value: Value) -> Value {
    let byte = b.fb.ins().ireduce(I8, value);
    b.fb.ins().splat(I8X16, byte)
}

impl Body<'_, '_> {
    pub(super) fn extremum_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        let Some(p) = plan(self, test, stmts) else { return Ok(false) };
        if self.element_stride(p.data.ty)? != 1
            || p.limit.is_some_and(|e| self.short_byte_range(p.cursor, e))
        {
            return Ok(false);
        }
        if self.loops.growth + GROWTH > self.loops.available {
            self.loops.scan_budget += 1;
            return Ok(false);
        }
        self.record_scan(test, if p.kind == Kind::Min { "argmin" } else { "argmax" });
        self.loops.scans += 1;
        self.loops.search_extra += GROWTH - 40;
        self.loops.growth += GROWTH;
        let (base, extent) = self.slice(p.data)?;
        let limit = if let Some(n) = p.limit { self.one(n)? } else { extent };
        let start = self.fb.use_var(p.cursor);
        let (range, mut safe) = ByteTraversal::enter(self, start, limit);
        if p.limit.is_some() {
            let inside = range.authorized(self, extent);
            safe = self.fb.ins().band(safe, inside);
        }
        if let Some((slot, len)) = p.slot {
            let at = self.one(slot)?;
            let valid = self.fb.ins().icmp_imm_s(IntCC::UnsignedLessThan, at, i64::from(len));
            safe = self.fb.ins().band(safe, valid);
        }
        let stop = if let Some((cc, cutoff)) = p.stop {
            let value = self.one(cutoff)?;
            Some((cc, splat(self, value)))
        } else {
            None
        };
        let run = self.fb.create_block();
        let update = self.fb.create_block();
        let advance = self.fb.create_block();
        let tail = self.fb.create_block();
        self.fb.ins().brif(safe, run, &[], tail, &[]);
        self.switch_to(run);
        let at = self.fb.use_var(p.cursor);
        let best = self.fb.use_var(p.best);
        let seed = splat(self, best);
        let bytes = range.read(self, base, at);
        let improves = self.fb.ins().icmp(p.cc, bytes, seed);
        let any = self.fb.ins().vany_true(improves);
        self.fb.ins().brif(any, update, &[], advance, &[]);
        self.switch_to(update);
        if let Some((relation, threshold)) = stop {
            // A previous improvement could only suppress a qualifying
            // byte if it too qualified. The earliest such lane wins.
            let reached = self.fb.ins().icmp(relation, bytes, threshold);
            let mask = self.fb.ins().band(reached, improves);
            let hit = self.fb.ins().vany_true(mask);
            let found = self.fb.create_block();
            let reduce = self.fb.create_block();
            self.fb.ins().brif(hit, found, &[], reduce, &[]);
            self.switch_to(found);
            let lane = first(self, mask);
            let resume = self.fb.ins().iadd(at, lane);
            self.fb.def_var(p.cursor, resume);
            self.fb.ins().jump(tail, &[]);
            self.switch_to(reduce);
        }
        let reduced = p.kind.horizontal(self, bytes);
        let target = splat(self, reduced);
        let winners = self.fb.ins().icmp(IntCC::Equal, bytes, target);
        let lane = first(self, winners);
        let position = self.fb.ins().iadd(at, lane);
        self.fb.def_var(p.best, reduced);
        let location = self.locate(p.output)?;
        self.forget_local(p.output.root);
        self.write_location(location, &[position])?;
        self.fb.ins().jump(advance, &[]);
        self.switch_to(advance);
        if let Some(copy) = p.visible {
            let last = self.fb.ins().iadd_imm_s(at, 15);
            self.fb.def_var(copy, last);
        }
        if let Some(byte) = p.byte {
            let last = self.fb.ins().extractlane(bytes, 15);
            let value = self.fb.ins().uextend(I64, last);
            self.fb.def_var(byte, value);
        }
        let (next, more) = range.advance(self, at);
        self.fb.def_var(p.cursor, next);
        self.fb.ins().brif(more, run, &[], tail, &[]);
        self.switch_to(tail);
        Ok(true)
    }
}
