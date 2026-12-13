//! Recover a unit-step stream from verified private call bodies.
//! The original match consumes the tail, including the exhaustion call.
use super::super::Location;
use super::{
    Binary, Body, Expr, I8X16, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result,
    Scalar, Stmt, Ty, body, condition, increment, relation, root,
};
use crate::compiler::{
    logical_body::{Function, Pointee},
    logical_place::{Place, Projection},
};
use cranelift_codegen::ir::{condcodes::CondCode, types::I8};

#[derive(Clone, Copy)]
pub(in crate::compiler::native) enum Summary {
    Cursor(u32, u32),
    Map(u32),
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

pub(in crate::compiler::native) fn summary(f: &Function) -> Option<Summary> {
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
                    t if t == ty && needle.is_none() => needle = Some((*id, read(e)?)),
                    _ => return None,
                }
            }
            let (id, data) = slice?;
            if byte(value, id) && needle.is_none() {
                return Some(Summary::Map(data));
            }
            let (v, n) = needle?;
            let Logical::Binary(_, op, x, y) = &value.kind else {
                return None;
            };
            let cc = if byte(x, id) && root(y) == Some(v) {
                relation(op)?
            } else if byte(y, id) && root(x) == Some(v) {
                relation(op)?.swap_args()
            } else {
                return None;
            };
            Some(Summary::Filter(data, n, cc))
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
    sum: bool,
    total: u32,
}

#[derive(Clone, Copy)]
enum Needle<'a> {
    Captured(&'a Place, u32),
    Scalar(&'a Expr),
}

impl Body<'_, '_> {
    fn stream_reduction<'a>(&self, test: &Expr, stmts: &'a [Stmt]) -> Option<Stream<'a>> {
        let (cursor, item, operations) =
            if let Logical::Binary(_, Binary::Lt, start, end) = &test.kind {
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
                    self.functions.get(call.instance? as usize)?.stream?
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
        // A predicate may guard either a unit count or an exact sum.
        // Require the widened value to be the mapped byte itself.
        let accumulator = |id: u32, step: &Stmt| -> Option<u32> {
            let Stmt::StorePlace(_, p, Some(Binary::Add), value) = step else {
                return None;
            };
            (self.loops.widen
                && !p.pointer
                && p.projections.is_empty()
                && p.ty == Ty::U64
                && p.root != id
                && root(super::fold::widened(value, self.functions)?)? == id)
                .then_some(p.root)
        };
        let mut sum = None;
        let (operation, action) = match operations {
            [Stmt::Set(id, e), step @ Stmt::StorePlace(..)] => {
                sum = Some(accumulator(*id, step)?);
                (e, None)
            }
            [Stmt::Set(id, e), Stmt::If(check, yes, no)] if no.is_empty() => {
                (e, Some((*id, check, yes)))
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
        let (data, test, total) = match (self.functions.get(op.instance? as usize)?.stream?, action)
        {
            (Summary::Map(data), Some((id, check, yes))) => {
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
                sum = accumulator(accepted, step);
                let total = sum.or_else(|| increment(step))?;
                (data, Some(predicate), total)
            }
            (Summary::Map(data), None) => (data, None, sum?),
            (Summary::Filter(data, n, cc), None) if sum.is_none() => {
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
            sum: sum.is_some(),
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
        let cost = match (c.sum, c.test.is_some()) {
            (true, true) => 96,
            (true, false) => 88,
            (false, _) => 64,
        };
        if self.loops.growth + cost > self.loops.available {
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
        let ordered = self.fb.ins().icmp(IntCC::UnsignedLessThan, start, limit);
        let left = self.fb.ins().isub(limit, start);
        let full = self
            .fb
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, left, 16);
        let long = self.fb.ins().band(ordered, full);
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
        let seed = self.fb.use_var(total);
        // A byte contributes at most 255 to a sum or one to a count. If the remaining
        // range might overflow, let the scalar loop find the first trap.
        let room = self.fb.ins().bnot(seed);
        let room = if c.sum {
            self.unsigned_constant_division(Binary::Div, room, 255)
        } else {
            room
        };
        let fits = self
            .fb
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, left, room);
        let safe = self.fb.ins().band(authorized, fits);
        let mask = if let Some((needle, cc)) = c.test {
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
        let at = self.fb.append_block_param(head, I64);
        let count = self.fb.append_block_param(head, I64);
        self.fb
            .ins()
            .brif(safe, head, &[start.into(), seed.into()], tail, &[]);
        self.switch_to(head);
        let ptr = self.fb.ins().iadd(base, at);
        let bytes = self.fb.ins().load(I8X16, MemFlagsData::new(), ptr, 0);
        let delta = if c.sum {
            let kind = super::fold::Kind::Sum;
            let lanes = kind.filtered(self, bytes, mask);
            let part = kind.chunk(self, lanes);
            kind.horizontal(self, part)
        } else {
            let (cc, splat) = mask.expect("a count requires a predicate");
            self.count_matches(bytes, cc, splat)
        };
        let acc = self.fb.ins().iadd(count, delta);
        let next = self.fb.ins().iadd_imm_s(at, 16);
        let remaining = self.fb.ins().isub(limit, next);
        let more = self
            .fb
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, remaining, 16);
        self.fb
            .ins()
            .brif(more, head, &[next.into(), acc.into()], finish, &[]);
        self.switch_to(finish);
        self.write_location(output, &[next])?;
        self.fb.def_var(total, acc);
        self.fb.ins().jump(tail, &[]);
        self.switch_to(tail);
        self.loops.scans += 1;
        self.loops.growth += cost;
        self.loops.streams += 1;
        self.loops.stream_extra += cost - 40;
        Ok(true)
    }
}
