//! A read-only byte stream and a single scalar recurrence. Establish the
//! full remaining extent before starting, then reduce complete chunks
//! into one value and let the original loop handle the tail.
use super::{
    Binary, Body, Expr, I8X16, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result,
    Scalar, Stmt, Ty, ascending, body, root, unit_step,
};
use crate::compiler::{instances::Plan, logical_body::Bits, logical_place::Projection};
use cranelift_frontend::Variable;
use cranelift_codegen::ir::{
    Endianness, Value,
    types::{I8, I64X2},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Sum,
    Wrap,
    And,
    Or,
    Xor,
    Min,
    Max,
}

// A projection of an already evaluated byte into a wider unsigned
// scalar. Summarize a private, acyclic forwarding chain. Every wrapper
// must consume exactly its argument and have no additional work.

#[derive(Clone, Copy)]
pub(in crate::compiler::native) enum Widen {
    Byte,
    Field,
}

use super::super::unbind;

// Compose one field projection with any number of identity steps within
// the forwarding budget. Only a byte can leave the projected field.
fn projection(x: &Expr, source: Widen) -> Option<Widen> {
    if root(x) == Some(0) {
        return Some(source);
    }
    let Logical::ReadPlace(p) = &x.kind else { return None };
    (matches!(source, Widen::Byte) && x.ty == Ty::Unsigned(Scalar::U8)
        && !p.pointer && p.root == 0
        && matches!(p.projections.as_slice(), [Projection::Field { ordinal: 0 }]))
        .then_some(Widen::Field)
}

pub(in crate::compiler::native) fn summary(
    plan: &Plan,
    mut id: usize,
    remaining: &mut usize,
    refusal: &mut &'static str,
) -> Option<Widen> {
    let mut source = Widen::Byte;
    for _ in 0..8 {
        if *remaining == 0 {
            *refusal = "budget";
            return None;
        }
        *remaining -= 1;
        let f = &plan.instances.get(id)?.function;
        if f.contract.is_some()
            || f.suspends
            || !f.addressed.is_empty()
            || f.params.len() != 1
            || f.body.len() > 4
            || f.result != Ty::U64
        {
            return None;
        }
        let [bindings @ .., Stmt::Return(e, drops, _)] = body(&f.body) else {
            return None;
        };
        if !drops.is_empty() {
            return None;
        }
        let mut prefix = bindings;
        let e = unbind(e, &mut prefix, 1);
        match &e.kind {
            Logical::Call(call) if call.contract_site.is_none() => {
                let [arg] = call.args.as_slice() else {
                    return None;
                };
                source = projection(unbind(arg, &mut prefix, 1), source)?;
                if !prefix.is_empty() {
                    return None;
                }
                id = call.instance? as usize;
            }
            Logical::Widen(x) if x.ty == Ty::Unsigned(Scalar::U8) => {
                let x = unbind(x, &mut prefix, 1);
                if !prefix.is_empty() {
                    return None;
                }
                return projection(x, source);
            }
            _ => return None,
        }
    }
    *refusal = "depth";
    None
}

pub(in crate::compiler::native::body) fn widened<'a>(
    e: &'a Expr,
    functions: &[super::super::super::Function],
) -> Option<&'a Expr> {
    match &e.kind {
        Logical::Widen(x) => Some(x),
        Logical::Call(call) if call.contract_site.is_none() => {
            let [arg] = call.args.as_slice() else {
                return None;
            };
            match functions.get(call.instance? as usize)?.widen? {
                Widen::Byte => Some(arg),
                Widen::Field => {
                    let Logical::Aggregate(fields) = &arg.kind else {
                        return None;
                    };
                    let [field] = fields.as_slice() else {
                        return None;
                    };
                    Some(field)
                }
            }
        }
        _ => None,
    }
}

fn read<'a>(
    e: &'a Expr,
    index: u32,
    functions: &[super::super::super::Function],
) -> Option<&'a Expr> {
    let inner = widened(e, functions)?;
    let Logical::SliceIndex(slice, at, _) = &inner.kind else {
        return None;
    };
    if inner.ty != Ty::Unsigned(Scalar::U8) || e.ty != Ty::U64 || root(at)? != index {
        return None;
    }
    root(slice)?;
    Some(slice)
}

// Analyze the same byte producer whether it is written inline or
// bound once before the update. The caller checks all changing locals.
fn term<'a>(
    e: &'a Expr, index: u32, functions: &[super::super::super::Function],
    map: &mut Option<super::maps::Transform<'a>>, maps: bool, zip: bool,
) -> Option<&'a Expr> {
    if let Some(bytes) = read(e, index, functions) {
        return Some(bytes);
    }
    if !maps || e.ty != Ty::U64 {
        return None;
    }
    let (bytes, transform) = super::maps::Transform::analyze(
        widened(e, functions)?, index, functions, zip,
    )?;
    *map = Some(transform);
    Some(bytes)
}

fn recurrence<'a>(
    s: &'a Stmt,
    index: u32,
    functions: &[super::super::super::Function],
    map: &mut Option<super::maps::Transform<'a>>, maps: bool, zip: bool,
) -> Option<(Kind, u32, &'a Expr)> {
    if let Some((kind, total, compared, stored)) = extremum(s) {
        let mut assignment = None;
        let bytes = term(compared, index, functions, map, maps, zip)?;
        let written = term(stored, index, functions, &mut assignment, maps, zip)?;
        if root(bytes)? != root(written)? {
            return None;
        }
        match (map.as_ref(), assignment) {
            (None, None) => {}
            (Some(a), Some(b)) if a.same_inputs_and_steps(&b) => {}
            _ => return None,
        }
        return Some((kind, total, bytes));
    }
    let (kind, total, input) = accumulator(s)?;
    Some((kind, total, term(input, index, functions, map, maps, zip)?))
}

// The caller must establish that both expressions produce the
// same byte without introducing another observable evaluation.
pub(super) fn extremum(s: &Stmt) -> Option<(Kind, u32, &Expr, &Expr)> {
    let Stmt::If(test, yes, no) = s else { return None };
    let [Stmt::StorePlace(_, p, None, stored)] = body(yes) else { return None };
    if !body(no).is_empty() || p.pointer || !p.projections.is_empty() || p.ty != Ty::U64 {
        return None;
    }
    let Logical::Binary(_, op, a, b) = &test.kind else { return None };
    let (compared, reversed) = if root(b) == Some(p.root) {
        (a, false)
    } else if root(a) == Some(p.root) {
        (b, true)
    } else {
        return None;
    };
    let less = match op {
        Binary::Lt | Binary::Le => true,
        Binary::Gt | Binary::Ge => false,
        _ => return None,
    };
    let kind = if less != reversed { Kind::Min } else { Kind::Max };
    Some((kind, p.root, compared, stored))
}

// Match only commutative updates of a bare word. Each caller must
// independently prove the other operand is a stable byte producer.
pub(super) fn accumulator(s: &Stmt) -> Option<(Kind, u32, &Expr)> {
    let Stmt::StorePlace(_, p, op, e) = s else {
        return None;
    };
    if p.pointer || !p.projections.is_empty() || p.ty != Ty::U64 {
        return None;
    }
    if let Some(Binary::Add) = op {
        return Some((Kind::Sum, p.root, e));
    }
    if op.is_some() {
        return None;
    }
    let (kind, x, y) = match &e.kind {
        Logical::Binary(_, Binary::Add, x, y) => (Kind::Sum, x.as_ref(), y.as_ref()),
        Logical::Bits(_, op, args) => {
            let [x, y] = args.as_slice() else { return None };
            let kind = match op {
                Bits::WrapAdd => Kind::Wrap,
                Bits::And => Kind::And,
                Bits::Or => Kind::Or,
                Bits::Xor => Kind::Xor,
                _ => return None,
            };
            (kind, x, y)
        }
        _ => return None,
    };
    let input = if root(x) == Some(p.root) {
        y
    } else if root(y) == Some(p.root) {
        x
    } else {
        return None;
    };
    Some((kind, p.root, input))
}

// Sum the distance from a lower bound for widened bytes in an inclusive
// interval. Keep the original checked arithmetic on the scalar path.
struct Window<'a> {
    bias: &'a Expr,
    low: &'a Expr,
    high: &'a Expr,
}

fn window<'a>(
    binding: &'a Stmt,
    operation: &'a Stmt,
    index: u32,
    functions: &[super::super::super::Function],
) -> Option<(Window<'a>, u32, u32, &'a Expr)> {
    let Stmt::Set(value, source) = binding else { return None };
    let Logical::Binary(_, Binary::Add, x, y) = &source.kind else { return None };
    let (bytes, bias) = read(x, index, functions).map(|s| (s, y.as_ref()))
        .or_else(|| read(y, index, functions).map(|s| (s, x.as_ref())))?;
    let Stmt::If(check, yes, no) = operation else { return None };
    let Logical::Binary(_, Binary::And, first, second) = &check.kind else { return None };
    let mut low = None;
    let mut high = None;
    for term in [first, second] {
        match &term.kind {
            Logical::Binary(_, Binary::Ge, a, b) if root(a) == Some(*value) => low = Some(b.as_ref()),
            Logical::Binary(_, Binary::Le, a, b) if root(b) == Some(*value) => low = Some(a.as_ref()),
            Logical::Binary(_, Binary::Le, a, b) if root(a) == Some(*value) => high = Some(b.as_ref()),
            Logical::Binary(_, Binary::Ge, a, b) if root(b) == Some(*value) => high = Some(a.as_ref()),
            _ => return None,
        }
    }
    let (low, high) = (low?, high?);
    let [Stmt::StorePlace(_, p, Some(Binary::Add), term)] = body(yes) else { return None };
    let Logical::Binary(_, Binary::Sub, a, b) = &term.kind else { return None };
    let same = match (&low.kind, &b.kind) {
        (Logical::U64(x), Logical::U64(y)) => x == y,
        _ => root(low)? == root(b)?,
    };
    if !same || !body(no).is_empty() || root(a)? != *value || p.pointer
        || !p.projections.is_empty() || p.ty != Ty::U64 || p.root == *value
    {
        return None;
    }
    Some((Window { bias, low, high }, *value, p.root, bytes))
}

impl Body<'_, '_> {
    pub(super) fn reduction_window(
        &mut self,
        bias: Value,
        low: Value,
        high: Value,
        safe: Value,
    ) -> (Value, Value, Value) {
        let le = IntCC::UnsignedLessThanOrEqual;
        let limit = self.constant(u64::MAX - 255);
        let defined = self.fb.ins().icmp(le, bias, limit);
        let ordered = self.fb.ins().icmp(le, bias, low);
        let nonempty = self.fb.ins().icmp(le, low, high);
        let origin = self.fb.ins().isub(low, bias);
        let narrow = self.fb.ins().icmp_imm_u(le, origin, 255);
        let safe = [defined, ordered, nonempty, narrow].into_iter()
            .fold(safe, |ok, guard| self.fb.ins().band(ok, guard));
        // Below-origin lanes wrap to at least 256 - origin. Cap the
        // accepted distance at 255 - origin to exclude all such lanes.
        let max = self.constant(255);
        let available = self.fb.ins().isub(max, origin);
        let width = self.fb.ins().isub(high, low);
        let width = self.fb.ins().umin(available, width);
        let vectors = [origin, width].map(|v| {
            let byte = self.fb.ins().ireduce(I8, v);
            self.fb.ins().splat(I8X16, byte)
        });
        (safe, vectors[0], vectors[1])
    }
}

impl Kind {
    // Seed once after the vector prefix. For checked sums the guard
    // bounds the sum of all nonnegative terms plus the original seed,
    // so every lane partial and the final combination fit as well.
    pub(super) fn initial(self, b: &mut Body<'_, '_>) -> Value {
        if matches!(self, Kind::Sum | Kind::Wrap) {
            let zero = b.constant(0);
            b.fb.ins().splat(I64X2, zero)
        } else {
            let neutral = b.constant(if matches!(self, Kind::And | Kind::Min) {
                255
            } else {
                0
            });
            let byte = b.fb.ins().ireduce(I8, neutral);
            b.fb.ins().splat(I8X16, byte)
        }
    }

    pub(super) fn finish(self, b: &mut Body<'_, '_>, seed: Value, lanes: Value, seen: Option<Variable>) -> Value {
        let reduced = self.horizontal(b, lanes);
        let result = self.merge(b, seed, reduced);
        if let Some(var) = seen {
            let active = b.fb.use_var(var);
            let any = b.fb.ins().vany_true(active);
            b.fb.ins().select(any, result, seed)
        } else {
            result
        }
    }

    pub(super) fn merge(self, b: &mut Body<'_, '_>, x: Value, y: Value) -> Value {
        match self {
            Self::Sum | Self::Wrap => b.fb.ins().iadd(x, y),
            Self::Min => b.fb.ins().umin(x, y),
            Self::Max => b.fb.ins().umax(x, y),
            Self::And => b.fb.ins().band(x, y),
            Self::Or => b.fb.ins().bor(x, y),
            Self::Xor => b.fb.ins().bxor(x, y),
        }
    }

    // The byte identity for min and AND is 255. It cannot represent
    // a wide seed on an empty selection. Carry the union of predicate
    // masks and test it once at vector exit, before the scalar tail.
    pub(super) fn track_selection(self, b: &mut Body<'_, '_>, masked: bool) -> Option<Variable> {
        if !masked || !matches!(self, Kind::Min | Kind::And) { return None; }
        let var = b.fb.declare_var(I8X16);
        let zero = b.fb.ins().iconst(I8, 0);
        let empty = b.fb.ins().splat(I8X16, zero);
        b.fb.def_var(var, empty);
        Some(var)
    }

    pub(super) fn filtered(
        self,
        b: &mut Body<'_, '_>,
        lanes: Value,
        tested: Value,
        mask: Option<(IntCC, Value)>,
        seen: Option<Variable>,
    ) -> Value {
        let Some((cc, target)) = mask else { return lanes };
        let active = b.fb.ins().icmp(cc, tested, target);
        if let Some(var) = seen {
            let previous = b.fb.use_var(var);
            let union = b.fb.ins().bor(previous, active);
            b.fb.def_var(var, union);
        }
        if matches!(self, Kind::And | Kind::Min) {
            b.fb.ins().bor_not(lanes, active)
        } else {
            b.fb.ins().band(lanes, active)
        }
    }

    pub(super) fn chunk(self, b: &mut Body<'_, '_>, bytes: Value) -> Value {
        if !matches!(self, Self::Sum | Self::Wrap) {
            return bytes;
        }
        // Pairwise partials contain at most four bytes. Widen to
        // full-width lanes before any inter-iteration accumulation.
        let mut partial = bytes;
        for _ in 0..2 {
            let lo = b.fb.ins().uwiden_low(partial);
            let hi = b.fb.ins().uwiden_high(partial);
            partial = b.fb.ins().iadd_pairwise(lo, hi);
        }
        let lo = b.fb.ins().uwiden_low(partial);
        let hi = b.fb.ins().uwiden_high(partial);
        b.fb.ins().iadd(lo, hi)
    }

    pub(super) fn horizontal(self, b: &mut Body<'_, '_>, value: Value) -> Value {
        if matches!(self, Self::Max | Self::Min) {
            // Reduce within each 64-bit half, keeping the result at
            // the low byte. Shifted-in zeros never reach those two
            // positions. Avoid byte shuffles requiring SSSE3.
            let flags = MemFlagsData::new().with_endianness(Endianness::Little);
            let mut v = value;
            for shift in [32, 16, 8] {
                let words = b.fb.ins().bitcast(I64X2, flags, v);
                let shifted = b.fb.ins().ushr_imm_s(words, shift);
                let other = b.fb.ins().bitcast(I8X16, flags, shifted);
                v = self.merge(b, v, other);
            }
            let lo = b.fb.ins().extractlane(v, 0);
            let hi = b.fb.ins().extractlane(v, 8);
            let byte = self.merge(b, lo, hi);
            return b.fb.ins().uextend(I64, byte);
        }
        let sum = matches!(self, Self::Sum | Self::Wrap);
        let pair = if sum {
            value
        } else {
            let flags = MemFlagsData::new().with_endianness(Endianness::Little);
            b.fb.ins().bitcast(I64X2, flags, value)
        };
        let lo = b.fb.ins().extractlane(pair, 0);
        let hi = b.fb.ins().extractlane(pair, 1);
        let mut v = self.merge(b, lo, hi);
        if sum {
            return v;
        }
        for bits in [32, 16, 8] {
            let high = b.fb.ins().ushr_imm_s(v, bits);
            v = self.merge(b, v, high);
        }
        let byte = b.fb.ins().ireduce(I8, v);
        b.fb.ins().uextend(I64, byte)
    }
}

impl Body<'_, '_> {
    pub(super) fn fold_bytes(&mut self, test: &Expr, stmts: &[Stmt], site: &mut Option<u32>) -> Result<&'static str> {
        let canonical = self.loops.canonical;
        let Some((i, n)) = ascending(test, canonical) else {
            return Ok("condition");
        };
        let Some(id) = root(i) else { return Ok("index") };
        let (visible, operations) = match body(stmts) {
            [ops @ .., step] if unit_step(step, canonical) == Some(id) => (id, ops),
            [Stmt::Set(copy, source), step, ops @ ..]
                if root(source) == Some(id)
                    && *copy != id
                    && unit_step(step, canonical) == Some(id)
                    && matches!(self.locals[*copy as usize], Local::Scalar(_, I64)) =>
            {
                (*copy, ops)
            }
            _ => return Ok("step"),
        };
        let mut guards = super::condition::Bounds::default();
        let operations = if self.loops.conditions {
            guards.reached(operations, visible, n)
        } else {
            operations
        };
        let mut map = None;
        let mut local = None;
        let (operation, range) = match operations {
            [op] => (op, None),
            [Stmt::Set(value, source), op] if self.loops.widen
                && let Some(bytes) = term(
                    source, visible, self.functions, &mut map, self.loops.maps, self.loops.zipmaps,
                ) =>
            {
                // Only consume the binding if it supplies the entire term.
                // The comparison and assignment must use the same value.
                let bound = |e: &Expr| root(e) == Some(*value);
                let pair = match accumulator(op) {
                    Some((kind, total, input)) if bound(input) => Some((kind, total)),
                    _ => extremum(op).and_then(|(kind, total, compared, stored)| {
                        (bound(compared) && bound(stored)).then_some((kind, total))
                    }),
                };
                let Some((kind, total)) = pair else { return Ok("bound-term") };
                if [id, visible, total].contains(value) || root(n) == Some(*value)
                    || !matches!(self.locals[*value as usize], Local::Scalar(_, I64))
                {
                    return Ok("binding");
                }
                local = Some((*value, kind, total, bytes));
                (op, None)
            }
            [binding, op] if self.loops.conditions && self.loops.widen => {
                let Some(plan) = window(binding, op, visible, self.functions) else {
                    return Ok("window");
                };
                (op, Some(plan))
            }
            _ => return Ok("body"),
        };
        if self.loops.measure {
            // A filtered extremum has two nested conditional arms.
            let mut current = operation;
            for _ in 0..2 {
                let Stmt::If(_, yes, _) = current else { break };
                let [inner] = body(yes) else { break };
                current = inner;
            }
            if let Stmt::StorePlace(id, ..) = current {
                *site = Some(*id);
            }
        }
        // A filter can reuse the reduction load only when both expressions
        // read the same byte. The predicate summary admits total comparisons
        // only, so inactive lanes can contribute the reduction identity.
        let mut filter = None;
        let mut update = operation;
        if local.is_none() && self.loops.conditions
            && let Stmt::If(check, yes, no) = operation
            && body(no).is_empty()
            && let [step] = body(yes)
            && let Some((cc, needle, Some(source))) =
                super::condition::direct(self.functions, guards.residual(check, visible, n), None, visible)
        {
            if !matches!(needle.kind, Logical::U64(_))
                && !root(needle).is_some_and(|v| matches!(self.locals[v as usize], Local::Scalar(_, I64)))
            {
                return Ok("filter-operand");
            }
            filter = Some((cc, needle, source));
            update = step;
        }
        let binding = local.map_or_else(|| range.as_ref().map_or(id, |r| r.1), |r| r.0);
        let mut interval = None;
        let (kind, total, bytes) = if let Some((_, kind, total, bytes)) = local {
            (kind, total, bytes)
        } else if let Some((bounds, value, total, bytes)) = range {
            if [id, visible].contains(&value)
                || !matches!(self.locals[value as usize], Local::Scalar(_, I64))
                || root(n) == Some(value)
                || ![bounds.low, bounds.high, bounds.bias].iter().all(|e| {
                    e.ty == Ty::U64 && (matches!(e.kind, Logical::U64(_))
                        || root(e).is_some_and(|v| ![id, visible, value, total].contains(&v)
                            && matches!(self.locals[v as usize], Local::Scalar(_, I64))))
                })
            {
                return Ok("window-binding");
            }
            interval = Some(bounds);
            (Kind::Sum, total, bytes)
        } else if let Some(plan) = recurrence(
            update, visible, self.functions, &mut map,
            self.loops.maps, self.loops.zipmaps,
        ) {
            plan
        } else {
            return Ok("recurrence");
        };
        let Some(data) = root(bytes) else {
            return Ok("source");
        };
        if !guards.valid(self, [id, visible, total, binding]) {
            return Ok("guard");
        }
        let other = map.as_ref().and_then(|m| m.other);
        let second = other.and_then(root);
        if let Some(slice) = other {
            let Some(v) = second else { return Ok("second-root") };
            if !matches!(self.locals[v as usize], Local::Words(..))
                || self.element_stride(slice.ty)? != 1
            {
                return Ok("second-layout");
            }
        }
        let mut test_second = false;
        if let Some((_, needle, source)) = filter {
            if root(needle).is_some_and(|v| [id, visible, total].contains(&v)) {
                return Ok("filter-mutated");
            }
            let Some(v) = root(source) else { return Ok("filter-source") };
            if v != data && Some(v) != second {
                return Ok("filter-alias");
            }
            test_second = Some(v) == second;
        }
        if (data < 64 && self.loops.short_slices & (1 << data) != 0)
            || second.is_some_and(|v| v < 64 && self.loops.short_slices & (1 << v) != 0)
            || matches!(n.kind, Logical::U64(0..=15))
        {
            self.loops.fold_short += 1;
            return Ok("short");
        }
        if map.as_ref().is_some_and(|m| !m.stable(self, &[id, visible, total, binding])) {
            return Ok("map-mutated");
        }
        if total == id
            || total == visible
            || !matches!(self.locals[data as usize], Local::Words(..))
            || self.element_stride(bytes.ty)? != 1
        {
            return Ok("layout");
        }
        let direct = match &n.kind {
            Logical::SliceLen(s) if root(s) == Some(data) => true,
            Logical::SliceLen(s) if second.is_some() && root(s) == second => false,
            Logical::U64(_) => false,
            _ if root(n).is_some_and(|v| {
                v != id
                    && v != visible
                    && v != total
                    && matches!(self.locals[v as usize], Local::Scalar(_, I64))
            }) =>
            {
                false
            }
            _ => return Ok("changing-limit"),
        };
        let Local::Scalar(index, I64) = self.locals[id as usize] else {
            return Ok("index-storage");
        };
        let Local::Scalar(acc, I64) = self.locals[total as usize] else {
            return Ok("accumulator-storage");
        };
        if self.short_byte_range(index, n) {
            self.loops.fold_short += 1;
            return Ok("short");
        }
        let cost = if interval.is_some() {
            98
        } else if filter.is_some() && matches!(kind, Kind::Min | Kind::Max | Kind::And) {
            88
        } else if filter.is_some() || matches!(kind, Kind::Min | Kind::Max) {
            72
        } else {
            56
        } + map.as_ref().map_or(0, |m| m.cost());
        if self.loops.growth + cost > self.loops.available {
            self.loops.fold_budget += 1;
            return Ok("budget");
        }
        self.loops.growth += cost;
        self.loops.fold_growth += cost;
        self.loops.folds += 1;
        let (base, extent) = self.slice(bytes)?;
        let len = if direct { extent } else { self.one(n)? };
        let start = self.fb.use_var(index);
        let seed = self.fb.use_var(acc);
        let (traversal, mut safe) = super::ByteTraversal::enter(self, start, len);
        let tail = self.fb.create_block();
        // Skip interval setup and overflow arithmetic when no vector fits.
        if interval.is_some() {
            let prepare = self.fb.create_block();
            self.fb.ins().brif(safe, prepare, &[], tail, &[]);
            self.switch_to(prepare);
            safe = self.fb.ins().iconst(I8, 1);
        }
        if !direct {
            // The original test may use a caller-supplied limit. If
            // out of range, preserve the exact scalar failure point.
            let bounded = traversal.authorized(self, extent);
            safe = self.fb.ins().band(safe, bounded);
        }
        // Both streams are read-only. They may overlap, but all lanes
        // must be in bounds even if a scalar filter would skip a read.
        let second_base = if let Some(slice) = other {
            let (base, size) = self.slice(slice)?;
            let fits = traversal.authorized(self, size);
            safe = self.fb.ins().band(safe, fits);
            Some(base)
        } else {
            None
        };
        safe = traversal.guard(self, safe, seed, Some(kind));
        let mut subtract = None;
        let mask = if let Some(bounds) = interval {
            let bias = self.one(bounds.bias)?;
            let low = self.one(bounds.low)?;
            let high = self.one(bounds.high)?;
            let (guard, origin, width) = self.reduction_window(bias, low, high, safe);
            safe = guard;
            subtract = Some(origin);
            Some((IntCC::UnsignedLessThanOrEqual, width))
        } else if let Some((cc, needle, _)) = filter {
            let value = self.one(needle)?;
            let byte = self.fb.ins().ireduce(I8, value);
            Some((cc, self.fb.ins().splat(I8X16, byte)))
        } else {
            None
        };
        let prepared = map.map(|m| m.prepare(self)).transpose()?;
        let head = self.fb.create_block();
        let finish = self.fb.create_block();
        let seen = kind.track_selection(self, mask.is_some());
        let initial = kind.initial(self);
        let ty = self.fb.func.dfg.value_type(initial);
        let state = self.fb.append_block_param(head, ty);
        self.fb.ins().brif(safe, head, &[initial.into()], tail, &[]);
        self.switch_to(head);
        let at = self.fb.use_var(index);
        let lanes = traversal.read(self, base, at);
        let other = second_base.map(|base| traversal.read(self, base, at));
        let lanes = subtract.map_or(lanes, |origin| self.fb.ins().isub(lanes, origin));
        // Compare the original input, then mask the transformed contribution.
        let tested = if test_second { other.expect("second filter source") } else { lanes };
        let values = prepared.map_or(lanes, |m| m.transform(self, lanes, other));
        let lanes = kind.filtered(self, values, tested, mask, seen);
        let part = kind.chunk(self, lanes);
        let combined = kind.merge(self, state, part);
        let (next, again) = traversal.advance(self, at);
        self.fb.def_var(index, next);
        self.fb
            .ins()
            .brif(again, head, &[combined.into()], finish, &[]);
        self.switch_to(finish);
        if visible != id {
            let Local::Scalar(copy, _) = self.locals[visible as usize] else {
                unreachable!()
            };
            let last = self.fb.ins().iadd_imm_s(next, -1);
            self.fb.def_var(copy, last);
        }
        let value = kind.finish(self, seed, combined, seen);
        self.fb.def_var(acc, value);
        self.fb.ins().jump(tail, &[]);
        self.switch_to(tail);
        Ok(match kind {
            Kind::Sum => "sum",
            Kind::Wrap => "wrapping-sum",
            Kind::And => "and",
            Kind::Or => "or",
            Kind::Xor => "xor",
            Kind::Min => "min",
            Kind::Max => "max",
        })
    }
}
