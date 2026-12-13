//! Recover a unit-step stream from verified private call bodies.
//! The original match consumes the tail, including the exhaustion call.
use super::super::Location;
use super::fold::{self, Kind};
use super::{
    Binary, Body, Expr, I8X16, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result,
    Scalar, Stmt, Ty, ascending, body, condition, relation, root, unit_step,
};
use crate::compiler::{
    logical_body::{Function, Pointee},
    logical_place::{Place, Projection},
};
use cranelift_codegen::ir::{condcodes::CondCode, types::I8};

pub(in crate::compiler::native) enum Summary {
    Cursor(u32, u32),
    Map(u32),
    Producer(u32, [Option<u32>; 2], Box<super::maps::Recipe>),
    Translate(u32, u32),
    Interval(u64, u32),
    Filter(u32, u32, IntCC),
}

fn field(p: &Place) -> Option<u32> {
    let [Projection::Field { ordinal }] = p.projections.as_slice() else {
        return None;
    };
    (p.pointer && p.root == 0).then_some(*ordinal)
}

fn read(e: &Expr) -> Option<u32> {
    let Logical::ReadPlace(p) = &e.kind else {
        return None;
    };
    field(p)
}

fn byte(e: &Expr, capture: u32) -> bool {
    matches!(&e.kind, Logical::SliceIndex(slice, at, _) if root(slice)==Some(capture) && root(at)==Some(1))
        && e.ty == Ty::Unsigned(Scalar::U8)
}

// Match a checked byte translation or an inclusive interval. A forwarding
// call must pass exactly the original input and captured scalar in order.
fn interval_summary(
    plan: &crate::compiler::instances::Plan,
    value: &Expr,
    slice: Option<(u32, u32)>,
    (local, ordinal): (u32, u32),
) -> Option<Summary> {
    let input = |e: &Expr| match slice {
        Some((id, _)) => byte(e, id),
        None => root(e) == Some(1),
    };
    let mut value = value;
    let mut forwarded = false;
    for _ in 0..4 {
        let Logical::Call(call) = &value.kind else { break };
        let [x, y] = call.args.as_slice() else { return None };
        let exact = if forwarded {
            root(x) == Some(0) && root(y) == Some(1)
        } else {
            input(x) && root(y) == Some(local)
        };
        if !exact || call.contract_site.is_some() {
            return None;
        }
        let f = &plan.instances.get(call.instance? as usize)?.function;
        if f.contract.is_some() || f.suspends || f.params.len() != 2 || !f.addressed.is_empty() {
            return None;
        }
        let [Stmt::Return(result, drops, _)] = body(&f.body) else { return None };
        if !drops.is_empty() {
            return None;
        }
        value = result;
        forwarded = true;
    }
    let source = |e: &Expr| if forwarded { root(e) == Some(0) } else { input(e) };
    let limit = |e: &Expr| root(e) == Some(if forwarded { 1 } else { local });
    if let Some((_, data)) = slice {
        let Logical::Binary(_, Binary::Add, x, y) = &value.kind else { return None };
        let widened = |e: &Expr| matches!(&e.kind, Logical::Widen(v) if source(v));
        return ((widened(x) && limit(y)) || (widened(y) && limit(x)))
            .then_some(Summary::Translate(data, ordinal));
    }
    let Logical::Binary(_, Binary::And, x, y) = &value.kind else { return None };
    let mut lower = None;
    let mut upper = false;
    for term in [x, y] {
        let (a, b) = match &term.kind {
            Logical::Binary(_, Binary::Le, a, b) => (a, b),
            Logical::Binary(_, Binary::Ge, a, b) => (b, a),
            _ => return None,
        };
        if source(a) && limit(b) {
            upper = true;
        } else if source(b) && let Logical::U64(n) = a.kind {
            lower = Some(n);
        } else {
            return None;
        }
    }
    upper.then_some(Summary::Interval(lower?, ordinal))
}

// Keep only capture identities from the verified closure. Look up the
// original return expression after predicate dependencies have lowered.
pub(in crate::compiler::native) struct PendingFilter {
    slice: u32,
    key: u32,
    data_field: u32,
    key_field: u32,
}

impl PendingFilter {
    pub(in crate::compiler::native) fn resolve(
        self, f: &Function, functions: &[super::super::super::Function],
    ) -> Option<Summary> {
        let Stmt::Return(value, _, _) = body(&f.body).last()? else { return None };
        let (cc, left, right) = condition::pair(functions, value, |operand| {
            if byte(operand, self.slice) {
                Some(true)
            } else if root(operand) == Some(self.key) {
                Some(false)
            } else {
                None
            }
        })?;
        let cc = match (left, right) {
            (true, false) => cc,
            (false, true) => cc.swap_args(),
            _ => return None,
        };
        Some(Summary::Filter(self.data_field, self.key_field, cc))
    }
}

pub(in crate::compiler::native) fn summary(
    f: &Function,
    plan: &crate::compiler::instances::Plan,
    functions: &[super::super::super::Function],
    producers: bool,
    pending: Option<&mut Option<PendingFilter>>,
) -> Option<Summary> {
    if f.contract.is_some() || f.body.len() > 4 {
        return None;
    }
    let ty = Ty::Unsigned(Scalar::U8);
    match f.params.as_slice() {
        [
            Ty::Borrow {
                mutable: true,
                pointee: Pointee::Aggregate(_),
            },
        ] => {
            let [Stmt::If(check, yes, no), Stmt::Return(done, drops, _)] = body(&f.body) else {
                return None;
            };
            let Logical::Binary(_, Binary::Lt, x, y) = &check.kind else {
                return None;
            };
            let [
                Stmt::Set(old, copy),
                Stmt::StorePlace(_, p, Some(Binary::Add), one),
                Stmt::Return(item, clean, _),
            ] = body(yes)
            else {
                return None;
            };
            let Logical::Sum { arm: 0, payload } = &item.kind else {
                return None;
            };
            let start = read(x)?;
            let end = read(y)?;
            if !no.is_empty()
                || !clean.is_empty()
                || !drops.is_empty()
                || !matches!(&done.kind,Logical::Sum{arm:1,payload} if matches!(payload.kind,Logical::Unit))
                || !matches!(one.kind, Logical::U64(1))
                || x.ty != Ty::U64
                || y.ty != Ty::U64
                || start == end
                || field(p)? != start
                || read(copy)? != start
                || root(payload)? != *old
            {
                return None;
            }
            Some(Summary::Cursor(start, end))
        }
        [
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Aggregate(_),
            },
            Ty::U64,
        ] => {
            let (last, assignments) = body(&f.body).split_last()?;
            let Stmt::Return(value, drops, _) = last else {
                return None;
            };
            if !drops.is_empty() {
                return None;
            }
            let mut slice = None;
            let mut needle = None;
            let mut extra = None;
            let mut bound = None;
            for s in assignments {
                let Stmt::Set(id, e) = s else { return None };
                if *id < 2 {
                    return None;
                }
                match e.ty {
                    Ty::Borrow {
                        mutable: false,
                        pointee: Pointee::Slice(_),
                    } if slice.is_none() => slice = Some((*id, read(e)?)),
                    Ty::U64 if bound.is_none() => bound = Some((*id, read(e)?)),
                    t if t == ty && needle.is_none() => needle = Some((*id, read(e)?)),
                    t if t == ty && extra.is_none() => extra = Some((*id, read(e)?)),
                    _ => return None,
                }
            }
            if let Some(scalar) = bound {
                if needle.is_some() || f.suspends || slice.is_some_and(|s| s.0 == scalar.0) {
                    return None;
                }
                return interval_summary(plan, value, slice, scalar);
            }
            let (id, data) = slice?;
            if byte(value, id) && needle.is_none() {
                return Some(Summary::Map(data));
            }
            if producers && value.ty == ty && !f.suspends && f.addressed.is_empty()
                && ![needle, extra].into_iter().flatten().any(|(local, _)| local == id)
                && !matches!((needle, extra), (Some((a, _)), Some((b, _))) if a == b)
            {
                let (source, map) = super::maps::Transform::analyze(value, 1, functions, true)?;
                if root(source)? != id {
                    return None;
                }
                let (recipe, capture) = map.producer([needle, extra])?;
                return Some(Summary::Producer(data, capture, Box::new(recipe)));
            }
            if extra.is_some() { return None; }
            let (v, n) = needle?;
            if let Logical::Binary(_, op, x, y) = &value.kind {
                if byte(x, id) && root(y) == Some(v) {
                    return Some(Summary::Filter(data, n, relation(op)?));
                }
                if byte(y, id) && root(x) == Some(v) {
                    return Some(Summary::Filter(data, n, relation(op)?.swap_args()));
                }
            }
            if value.ty == Ty::Bool && id != v && !f.suspends && f.addressed.is_empty()
                && let Some(slot) = pending
            {
                *slot = Some(PendingFilter { slice: id, key: v, data_field: data, key_field: n });
            }
            None
        }
        _ => None,
    }
}

fn receiver(e: &Expr) -> Option<&Place> {
    let Logical::Address(p) = &e.kind else {
        return None;
    };
    (!p.pointer && p.projections.is_empty()).then_some(p)
}

enum Cursor<'a> {
    Record(&'a Place, u32, u32, u32),
    Locals(u32, u32),
}

struct Stream<'a> {
    cursor: Cursor<'a>,
    environment: &'a Place,
    data: u32,
    test: Option<(Needle<'a>, IntCC)>,
    reduction: Option<Kind>,
    producer: Option<(super::maps::Recipe, [Option<u32>; 2])>,
    transform: Option<super::maps::Transform<'a>>,
    interval: Option<(u32, &'a Place, u32, u64)>,
    total: u32,
}

#[derive(Clone, Copy)]
enum Needle<'a> {
    Captured(&'a Place, u32),
    Scalar(&'a Expr),
}

impl Body<'_, '_> {
    fn stream_reduction<'a>(&self, test: &Expr, stmts: &'a [Stmt]) -> Option<Stream<'a>> {
        let increment = |s: &Stmt| unit_step(s, self.loops.canonical);
        let (cursor, item, operations) =
            if let Some((start, end)) = ascending(test, self.loops.canonical) {
                let (at, limit) = (root(start)?, root(end)?);
                let [Stmt::Set(id, source), step, rest @ ..] = body(stmts) else {
                    return None;
                };
                if root(source)? != at
                    || increment(step)? != at
                    || at == limit
                    || *id == at
                    || *id == limit
                {
                    return None;
                }
                (Cursor::Locals(at, limit), *id, rest)
            } else {
                let active = root(test)?;
                let [Stmt::Match { value, arms }] = body(stmts) else {
                    return None;
                };
                let Logical::Call(call) = &value.kind else {
                    return None;
                };
                let [arg] = call.args.as_slice() else {
                    return None;
                };
                let cursor = receiver(arg)?;
                let Summary::Cursor(position, end) =
                    *self.functions.get(call.instance? as usize)?.stream.as_ref()?
                else {
                    return None;
                };
                let [some, none] = arms.as_slice() else {
                    return None;
                };
                let [Stmt::StorePlace(_, p, None, done)] = body(&none.body) else {
                    return None;
                };
                if call.contract_site.is_some()
                    || p.root != active
                    || p.pointer
                    || !p.projections.is_empty()
                    || !matches!(done.kind, Logical::Bool(false))
                    || none.payload != Ty::Unit
                    || some.payload != Ty::U64
                {
                    return None;
                }
                let item = some.binding?;
                (
                    Cursor::Record(cursor, position, end, active),
                    item,
                    body(&some.body),
                )
            };
        // Counts have no reduction kind. The other consumers share
        // the direct fold's arithmetic and identity rules.
        let extremum = |id: u32, step: &Stmt| {
            let (kind, total, compared, stored) = fold::extremum(step)?;
            if !self.loops.widen || total == id
                || root(fold::widened(compared, self.functions)?)? != id
                || root(fold::widened(stored, self.functions)?)? != id
            {
                return None;
            }
            Some((kind, total))
        };
        let mut transform = None;
        let mut accumulator = |item: u32, accepted: u32, step: &'a Stmt| {
            let (kind, total, value) = fold::accumulator(step)?;
            if !self.loops.widen || [item, accepted].contains(&total) {
                return None;
            }
            let term = fold::widened(value, self.functions)?;
            if root(term) != Some(accepted) {
                if !self.loops.maps {
                    return None;
                }
                let map = super::maps::Transform::yielded(
                    term, item, accepted, self.functions, self.loops.zipmaps,
                )?;
                if !map.stable(self, &[item, accepted, total]) {
                    return None;
                }
                transform = Some(map);
            }
            Some((kind, total))
        };
        let mut reduction = None;
        let (operation, action) = match operations {
            [Stmt::Set(id, e), step @ Stmt::StorePlace(..)] => {
                reduction = Some(accumulator(*id, *id, step)?);
                (e, None)
            }
            [Stmt::Set(id, e), step @ Stmt::If(check, yes, no)] if no.is_empty() => {
                if let Some(update) = extremum(*id, step) {
                    reduction = Some(update);
                    (e, None)
                } else {
                    (e, Some((*id, check, yes)))
                }
            }
            [Stmt::If(check, yes, no)] if no.is_empty() => (check, None),
            _ => return None,
        };
        let Logical::Call(op) = &operation.kind else {
            return None;
        };
        let [env, arg] = op.args.as_slice() else {
            return None;
        };
        let environment = receiver(env)?;
        if op.contract_site.is_some()
            || matches!(cursor,Cursor::Record(p,..) if p.root==environment.root)
            || root(arg)? != item
        {
            return None;
        }
        let mut interval = None;
        let summary = self.functions.get(op.instance? as usize)?.stream.as_ref()?;
        let mut producer = None;
        let mapped;
        let summary = if let Summary::Producer(data, key, recipe) = summary {
            producer = Some((**recipe, *key));
            mapped = Summary::Map(*data);
            &mapped
        } else {
            summary
        };
        let (data, test, total) = match (summary, action) {
            (&Summary::Translate(data, bias), Some((id, check, yes))) if self.loops.widen => {
                let Logical::Call(call) = &check.kind else { return None };
                let [env, arg] = call.args.as_slice() else { return None };
                let filter = receiver(env)?;
                let Summary::Interval(low, high) = *self.functions.get(call.instance? as usize)?.stream.as_ref()?
                    else { return None };
                if call.contract_site.is_some() || root(arg)? != id
                    || matches!(cursor, Cursor::Record(p, ..) if p.root == filter.root)
                    || !matches!(self.locals[id as usize], Local::Scalar(_, I64))
                {
                    return None;
                }
                let (accepted, step) = match body(yes) {
                    [step] => (id, step),
                    [Stmt::Set(copy, e), step] if root(e) == Some(id)
                        && matches!(self.locals[*copy as usize], Local::Scalar(_, I64)) => (*copy, step),
                    _ => return None,
                };
                let Stmt::StorePlace(_, p, Some(Binary::Add), e) = step else { return None };
                let Logical::Binary(_, Binary::Sub, x, y) = &e.kind else { return None };
                if p.pointer || !p.projections.is_empty() || p.ty != Ty::U64
                    || p.root == id || p.root == accepted || root(x)? != accepted
                    || !matches!(y.kind, Logical::U64(n) if n == low)
                {
                    return None;
                }
                interval = Some((bias, filter, high, low));
                reduction = Some((Kind::Sum, p.root));
                (data, None, p.root)
            }
            (&Summary::Map(data), Some((id, check, yes))) => {
                // A filter adapter can bind its accepted byte to a new
                // local. Only follow a plain copy of the mapped value.
                let (accepted, step) = match body(yes) {
                    [step] => (id, step),
                    [Stmt::Set(copy, value), step]
                        if root(value) == Some(id)
                            && value.ty == Ty::Unsigned(Scalar::U8)
                            && matches!(self.locals[*copy as usize], Local::Scalar(_, I64)) =>
                    {
                        (*copy, step)
                    }
                    _ => return None,
                };
                let predicate = if let Logical::Call(call) = &check.kind
                    && call.contract_site.is_none()
                    && let [env, value] = call.args.as_slice()
                    && root(value) == Some(id)
                    && let Some((cc, field)) =
                        self.functions.get(call.instance? as usize)?.captured_predicate
                {
                    let filter = receiver(env)?;
                    if matches!(cursor, Cursor::Record(p, ..) if p.root == filter.root) {
                        return None;
                    }
                    (Needle::Captured(filter, field), cc)
                } else {
                    let (cc, n, _) = condition::direct(self.functions, check, Some(id), item)?;
                    (Needle::Scalar(n), cc)
                };
                reduction = accumulator(id, accepted, step).or_else(|| extremum(accepted, step));
                let total = reduction.map(|(_, total)| total).or_else(|| increment(step))?;
                (data, Some(predicate), total)
            }
            (&Summary::Map(data), None) => (data, None, reduction?.1),
            (&Summary::Filter(data, n, cc), None) if reduction.is_none() => {
                let [Stmt::If(_, yes, _)] = operations else {
                    return None;
                };
                let step = match body(yes) {
                    [step] => step,
                    [Stmt::Set(id, e), step]
                        if root(e) == Some(item) && *id != increment(step)? =>
                    {
                        step
                    }
                    _ => return None,
                };
                (data, Some((Needle::Captured(environment, n), cc)), increment(step)?)
            }
            _ => return None,
        };
        if total == item || matches!(cursor,Cursor::Locals(a,b) if a==total || b==total) {
            return None;
        }
        Some(Stream {
            cursor,
            reduction: reduction.map(|(kind, _)| kind),
            producer,
            transform,
            interval,
            environment,
            data,
            test,
            total,
        })
    }
}

impl Body<'_, '_> {
    pub(super) fn stream_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        if self.loops.growth + 64 > self.loops.available {
            return Ok(false);
        }
        let Some(c) = self.stream_reduction(test, stmts) else {
            return Ok(false);
        };
        if let Cursor::Locals(at, end) = c.cursor
            && let (Local::Scalar(index, I64), Local::Scalar(stop, I64)) =
                (self.locals[at as usize], self.locals[end as usize])
        {
            let limit = self.fb.use_var(stop);
            if self.no_byte_chunk(index, self.literal_word(limit)) {
                self.loops.scan_short += 1;
                return Ok(false);
            }
        }
        let cost = match (c.reduction.is_some(), c.test.is_some()) {
            (true, true) if matches!(c.reduction, Some(Kind::Min | Kind::Max | Kind::And)) => 128,
            (true, true) => 96,
            (true, false) if c.interval.is_some() => 128,
            (true, false) if matches!(c.reduction, Some(Kind::Min | Kind::Max)) => 112,
            (true, false) => 88,
            (false, _) => 64,
        } + c.transform.as_ref().map_or(0, |m| m.cost())
            + c.producer.as_ref().map_or(0, |(recipe, keys)| {
                recipe.cost() + 8 * usize::from(keys[1].is_some())
            });
        if self.loops.growth + cost > self.loops.available {
            self.loops.scan_budget += 1;
            return Ok(false);
        }
        let Local::Scalar(total, I64) = self.locals[c.total as usize] else {
            return Ok(false);
        };
        if !matches!(self.locals[c.environment.root as usize], Local::Stack(..)) {
            return Ok(false);
        }
        let data = self.layout.field(c.environment.root_ty, c.data)?;
        if self.element_stride(data.ty)? != 1 {
            return Ok(false);
        }
        let mut key_offsets = [None; 2];
        if let Some((_, fields)) = c.producer {
            for (slot, field) in key_offsets.iter_mut().zip(fields) {
                if let Some(field) = field {
                    let key = self.layout.field(c.environment.root_ty, field)?;
                    if key.ty != Ty::Unsigned(Scalar::U8) {
                        return Ok(false);
                    }
                    *slot = Some(key.byte_offset);
                }
            }
        }
        let interval = if let Some((bias, filter, high, low)) = c.interval {
            let b = self.layout.field(c.environment.root_ty, bias)?;
            let h = self.layout.field(filter.root_ty, high)?;
            if b.ty != Ty::U64 || h.ty != Ty::U64
                || !matches!(self.locals[filter.root as usize], Local::Stack(..))
            {
                return Ok(false);
            }
            Some((b.byte_offset, filter, h.byte_offset, low))
        } else {
            None
        };
        let captured = match c.test {
            None => None,
            Some((Needle::Captured(place, n), _)) => {
                if !matches!(self.locals[place.root as usize], Local::Stack(..)) {
                    return Ok(false);
                }
                let f = self.layout.field(place.root_ty, n)?;
                if f.ty != Ty::Unsigned(Scalar::U8) {
                    return Ok(false);
                }
                Some(f.byte_offset)
            }
            Some((Needle::Scalar(n), _)) => {
                if !matches!(n.kind, Logical::U64(_))
                    && !root(n)
                        .is_some_and(|id| matches!(self.locals[id as usize], Local::Scalar(_, I64)))
                {
                    return Ok(false);
                }
                None
            }
        };
        // Read the SSA seed before unsealed guard blocks hide its definition.
        let seed = self.fb.use_var(total);
        // Do not read a descriptor or a captured byte before we know
        // that the original loop would enter and consume an element.
        let tail = self.fb.create_block();
        let (start, limit, output) = match c.cursor {
            Cursor::Locals(at, end) => {
                let (Local::Scalar(index, I64), Local::Scalar(stop, I64)) =
                    (self.locals[at as usize], self.locals[end as usize])
                else {
                    return Ok(false);
                };
                (
                    self.fb.use_var(index),
                    self.fb.use_var(stop),
                    Location::Scalar(index, I64),
                )
            }
            Cursor::Record(p, position, end, active) => {
                if !matches!(self.locals[p.root as usize], Local::Stack(..)) {
                    return Ok(false);
                }
                let Local::Scalar(flag, I64) = self.locals[active as usize] else {
                    return Ok(false);
                };
                let position = self.layout.field(p.root_ty, position)?;
                let end = self.layout.field(p.root_ty, end)?;
                let prepare = self.fb.create_block();
                let enabled = self.fb.use_var(flag);
                self.fb.ins().brif(enabled, prepare, &[], tail, &[]);
                self.switch_to(prepare);
                let cursor = self.place(p)?;
                let addr = self
                    .fb
                    .ins()
                    .iadd_imm_s(cursor, i64::from(position.byte_offset));
                let stop = self.fb.ins().iadd_imm_s(cursor, i64::from(end.byte_offset));
                (
                    self.load_word(addr),
                    self.load_word(stop),
                    Location::Address(addr, Ty::U64),
                )
            }
        };
        let check = self.fb.create_block();
        let head = self.fb.create_block();
        let finish = self.fb.create_block();
        let (long, stop) = self.chunk_entry(start, limit, 16);
        self.fb.ins().brif(long, check, &[], tail, &[]);
        self.switch_to(check);
        let env = self.place(c.environment)?;
        let slice = self.fb.ins().iadd_imm_s(env, i64::from(data.byte_offset));
        let base = self.load_word(slice);
        let len = self.fb.ins().load(I64, MemFlagsData::new(), slice, 8);
        let authorized = self
            .fb
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, limit, len);
        // A byte contributes at most 255 to a sum or one to a count. If the remaining
        // range might overflow, let the scalar loop find the first trap.
        let mut safe = authorized;
        if matches!(c.reduction, None | Some(Kind::Sum)) {
            let left = self.fb.ins().isub(limit, start);
            let room = self.byte_reduction_room(seed, c.reduction.is_some());
            let fits = self.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, left, room);
            safe = self.fb.ins().band(safe, fits);
        }
        let mut subtract = None;
        let mask = if let Some((bias, filter, high, low)) = interval {
            let receiver = self.place(filter)?;
            let bias = self.fb.ins().iadd_imm_s(env, i64::from(bias));
            let high = self.fb.ins().iadd_imm_s(receiver, i64::from(high));
            let bias = self.load_word(bias);
            let high = self.load_word(high);
            let low = self.constant(low);
            let (guard, origin, width) = self.reduction_window(bias, low, high, safe);
            safe = guard;
            subtract = Some(origin);
            Some((IntCC::UnsignedLessThanOrEqual, width))
        } else if let Some((needle, cc)) = c.test {
            let target = match needle {
                Needle::Scalar(n) => {
                    let v = self.one(n)?;
                    self.fb.ins().ireduce(I8, v)
                }
                Needle::Captured(place, _) => {
                    let receiver = self.place(place)?;
                    let p = self.fb.ins().iadd_imm_s(receiver, i64::from(captured.unwrap()));
                    self.fb.ins().load(I8, MemFlagsData::new(), p, 0)
                }
            };
            Some((cc, self.fb.ins().splat(I8X16, target)))
        } else {
            None
        };
        let producer = c.producer.map(|(recipe, _)| {
            let keys = key_offsets.map(|field| field.map(|offset| {
                let addr = self.fb.ins().iadd_imm_s(env, i64::from(offset));
                self.fb.ins().load(I8, MemFlagsData::new(), addr, 0)
            }));
            recipe.prepare(self, keys)
        });
        let prepared = c.transform.map(|m| m.prepare(self)).transpose()?;
        let seen = c.reduction.and_then(|kind| kind.track_selection(self, mask.is_some()));
        let initial = c.reduction.map_or(seed, |kind| kind.initial(self));
        let ty = self.fb.func.dfg.value_type(initial);
        let at = self.fb.append_block_param(head, I64);
        let count = self.fb.append_block_param(head, ty);
        self.fb
            .ins()
            .brif(safe, head, &[start.into(), initial.into()], tail, &[]);
        self.switch_to(head);
        let ptr = self.fb.ins().iadd(base, at);
        let bytes = self.fb.ins().load(I8X16, MemFlagsData::new(), ptr, 0);
        // A producer runs before the predicate. Consumer transformations
        // below contribute only where that predicate accepts the byte.
        let bytes = producer.map_or(bytes, |m| m.transform(self, bytes, None));
        let acc = if let Some(kind) = c.reduction {
            let bytes = subtract.map_or(bytes, |origin| self.fb.ins().isub(bytes, origin));
            let values = prepared.map_or(bytes, |m| m.transform(self, bytes, None));
            let lanes = kind.filtered(self, values, bytes, mask, seen);
            let part = kind.chunk(self, lanes);
            kind.merge(self, count, part)
        } else {
            let (cc, splat) = mask.expect("a count requires a predicate");
            let delta = self.count_matches(bytes, cc, splat);
            self.fb.ins().iadd(count, delta)
        };
        let next = self.fb.ins().iadd_imm_s(at, 16);
        let more = self.another_chunk(next, limit, 16, stop);
        self.fb
            .ins()
            .brif(more, head, &[next.into(), acc.into()], finish, &[]);
        self.switch_to(finish);
        self.write_location(output, &[next])?;
        let result = c.reduction.map_or(acc, |kind| kind.finish(self, seed, acc, seen));
        self.fb.def_var(total, result);
        self.fb.ins().jump(tail, &[]);
        self.switch_to(tail);
        self.loops.scans += 1;
        self.loops.growth += cost;
        self.loops.streams += 1;
        self.record_scan(test, if c.reduction.is_some() { "stream-fold" } else { "stream-count" });
        self.loops.stream_extra += cost - 40;
        Ok(true)
    }
}
