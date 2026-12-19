//! Vector prefixes for read-only byte scans. Each vector reads sixteen
//! initialized bytes. Updates are private or explicitly guarded.
//! The ordinary scalar loop still executes the tail and all failing paths.
pub(in crate::compiler::native) mod condition;
pub(in crate::compiler::native) mod fold;
pub(in crate::compiler::native) mod index;
pub(in crate::compiler::native) mod stream;
mod bit_run;
mod extrema;
mod numeric;
mod permutation;
use super::{
    Binary, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result, Stmt, Ty,
};
use crate::compiler::scalar::Scalar;
use cranelift_codegen::ir::types::{I8, I8X16, I16};

use cranelift_codegen::ir::Value;

// A comparison lane is all ones or zero. Even the final pairwise
// sum fits in [-16, 0]. Both typed and post-inline counts use this
// operation, including the portable mask reduction.
pub(in crate::compiler::native) fn count_matches(
    pos: &mut cranelift_codegen::cursor::FuncCursor<'_>,
    lanes: bool,
    bytes: Value,
    relation: IntCC,
    target: Value,
) -> Value {
    let flags = pos.ins().icmp(relation, bytes, target);
    if lanes {
        let mut partial = flags;
        for _ in 0..4 {
            partial = pos.ins().iadd_pairwise(partial, partial);
        }
        let count = pos.ins().extractlane(partial, 0);
        let positive = pos.ins().ineg(count);
        return pos.ins().uextend(I64, positive);
    }
    let bits = pos.ins().vhigh_bits(I16, flags);
    let mask = pos.ins().uextend(I64, bits);
    pos.ins().popcnt(mask)
}

// All comparisons produce all-ones or all-zero lanes. On little-endian
// ARM, pack sixteen byte lanes into one word by keeping four bits from
// each byte. Wider lanes already fit when only the low half is needed.
// A miss returns the number of lanes represented by the word.
pub(in crate::compiler::native) fn first_lane(
    pos: &mut cranelift_codegen::cursor::FuncCursor<'_>,
    packed: Value,
    shift: i64,
) -> Value {
    use cranelift_codegen::ir::{Endianness, types::{I16X8, I64X2}};
    let order = MemFlagsData::new().with_endianness(Endianness::Little);
    let bytes = if shift == 2 {
        let pairs = pos.ins().bitcast(I16X8, order, packed);
        let shifted = pos.ins().ushr_imm_s(pairs, 4);
        let halves = pos.ins().bitcast(I8X16, order, shifted);
        let even = pos.func.dfg.immediates.push((0u8..32).step_by(2).collect());
        pos.ins().shuffle(halves, halves, even)
    } else {
        packed
    };
    let words = pos.ins().bitcast(I64X2, order, bytes);
    let word = pos.ins().extractlane(words, 0);
    let zeroes = pos.ins().ctz(word);
    pos.ins().ushr_imm_s(zeroes, shift)
}

// Comparison results contain all ones or all zeros per lane. Selecting
// the low half of each lane therefore preserves the entire predicate.
// Successive shuffles concatenate consecutive pairs (UZP1 on AArch64).
// A caller with an incomplete last group ignores duplicate padding bits.
pub(in crate::compiler::native) fn comparison_mask(
    pos: &mut cranelift_codegen::cursor::FuncCursor<'_>,
    flags: &mut [Value],
    ty: cranelift_codegen::ir::Type,
) -> Value {
    use cranelift_codegen::ir::{Endianness, types::{I16X8, I32X4, I64X2}};
    debug_assert!(matches!(ty, I8X16 | I16X8 | I32X4));
    debug_assert!(!flags.is_empty() && 2 * flags.len() <= ty.lane_count() as usize);
    let order = MemFlagsData::new().with_endianness(Endianness::Little);
    for value in flags.iter_mut() {
        debug_assert_eq!(pos.func.dfg.value_type(*value), I64X2);
        *value = pos.ins().bitcast(I8X16, order, *value);
    }
    let mut step = 8;
    let mut n = flags.len();
    while step > ty.lane_type().bytes() as u8 {
        let even = pos.func.dfg.immediates.push(
            (0u8..32).filter(|&i| i % step < step / 2).collect(),
        );
        for k in (0..n).step_by(2) {
            flags[k / 2] = pos.ins().shuffle(flags[k], flags[(k + 1).min(n - 1)], even);
        }
        n = n.div_ceil(2);
        step /= 2;
    }
    if ty == I8X16 {
        flags[0]
    } else {
        pos.ins().bitcast(ty, order, flags[0])
    }
}

// A unit-step read-only traversal after recovering the cursor from
// either an indexed loop or private iterator state. Sources may alias.
// The only loop-carried data dependence is the scalar reduction.
struct ByteTraversal {
    start: Value,
    limit: Value,
    stop: Option<Value>,
}

impl ByteTraversal {
    const WIDTH: u64 = 16;

    fn enter(b: &mut Body<'_, '_>, start: Value, limit: Value) -> (Self, Value) {
        let (fits, stop) = b.chunk_entry(start, limit, Self::WIDTH);
        (Self { start, limit, stop }, fits)
    }

    fn authorized(&self, b: &mut Body<'_, '_>, extent: Value) -> Value {
        b.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, self.limit, extent)
    }

    // None is a count. Bound all remaining contributions, including
    // filtered lanes. A failed guard resumes at the original cursor.
    fn guard(&self, b: &mut Body<'_, '_>, safe: Value, seed: Value, kind: Option<fold::Kind>) -> Value {
        let sum = match kind {
            Some(fold::Kind::Sum) => true,
            None => false,
            Some(_) => return safe,
        };
        let left = b.fb.ins().isub(self.limit, self.start);
        let room = b.byte_reduction_room(seed, sum);
        let fits = b.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, left, room);
        b.fb.ins().band(safe, fits)
    }

    fn read(&self, b: &mut Body<'_, '_>, base: Value, at: Value) -> Value {
        let addr = b.fb.ins().iadd(base, at);
        b.fb.ins().load(I8X16, MemFlagsData::new(), addr, 0)
    }

    fn advance(&self, b: &mut Body<'_, '_>, at: Value) -> (Value, Value) {
        let next = b.fb.ins().iadd_imm_s(at, Self::WIDTH as i64);
        let again = b.another_chunk(next, self.limit, Self::WIDTH, self.stop);
        (next, again)
    }
}

fn root(e: &Expr) -> Option<u32> {
    match &e.kind {
        Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => Some(p.root),
        _ => None,
    }
}

use super::unroll::{ascending, increment as unit_step};

fn decrement(stmt: &Stmt, id: u32, canonical: bool) -> bool {
    let Stmt::StorePlace(_, p, op, expr) = stmt else {
        return false;
    };
    if p.pointer || !p.projections.is_empty() || p.ty != Ty::U64 || p.root != id {
        return false;
    }
    match (op, &expr.kind) {
        (Some(Binary::Sub), Logical::U64(1)) => true,
        (None, Logical::Binary(_, Binary::Sub, a, b)) if canonical => {
            root(a) == Some(id) && matches!(b.kind, Logical::U64(1))
        }
        _ => false,
    }
}

pub(super) fn body(stmts: &[Stmt]) -> &[Stmt] {
    match stmts {
        [rest @ .., Stmt::Expire(_)] => rest,
        _ => stmts,
    }
}

struct Scan<'a> {
    bounds: condition::Bounds,
    index: u32,
    copy: Option<u32>,
    binding: Option<u32>,
    limit: Option<&'a Expr>,
    bytes: &'a Expr,
    needle: &'a Expr,
    field: Option<u32>,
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
    let [Stmt::Return(value, drops, _)] = body(&f.body) else {
        return None;
    };
    let Logical::Binary(_, op, x, y) = &value.kind else {
        return None;
    };
    if !drops.is_empty() || root(x)? != 0 || root(y)? != 1 {
        return None;
    }
    relation(op)
}

fn recognize<'a>(
    functions: &[super::super::Function],
    test: &'a Expr,
    stmts: &'a [Stmt],
    conditions: bool,
    extended: bool,
    canonical: bool,
) -> Option<Scan<'a>> {
    let Some((i, n)) = ascending(test, canonical) else {
        return None;
    };
    let index = root(i)?;
    let (copy, operation) = match body(stmts) {
        [rest @ .., step] if unit_step(step, canonical) == Some(index) => (None, rest),
        [Stmt::Set(id, source), step, rest @ ..]
            if extended
                && root(source) == Some(index)
                && *id != index
                && unit_step(step, canonical) == Some(index) =>
        {
            (Some(*id), rest)
        }
        _ => return None,
    };
    let visible = copy.unwrap_or(index);
    let (binding, bound, operation) = match operation {
        [Stmt::Set(id, e), rest @ ..] if extended && conditions => {
            let Logical::SliceIndex(slice, at, _) = &e.kind else {
                return None;
            };
            if e.ty != Ty::Unsigned(Scalar::U8) || root(at)? != visible {
                return None;
            }
            (Some(*id), Some(slice.as_ref()), rest)
        }
        _ => (None, None, operation),
    };
    let mut bounds = condition::Bounds::default();
    let operation = if conditions { bounds.reached(operation, visible, n) } else { operation };
    let [Stmt::If(check, yes, no)] = operation else {
        return None;
    };
    if !no.is_empty() {
        return None;
    }
    let check = if conditions { bounds.residual(check, visible, n) } else { check };
    let mut field = None;
    let (relation, y, bytes) = if extended
        && let Logical::Call(call) = &check.kind
        && call.contract_site.is_none()
        && let [receiver, arg] = call.args.as_slice()
        && let Logical::Address(place) = &receiver.kind
        && !place.pointer
        && place.projections.is_empty()
        && let Some((cc, ordinal)) = functions.get(call.instance? as usize)?.captured_predicate
    {
        let bytes = if let Some(bytes) = bound {
            if root(arg) != binding {
                return None;
            }
            bytes
        } else {
            let Logical::SliceIndex(slice, at, _) = &arg.kind else {
                return None;
            };
            if root(at)? != visible {
                return None;
            }
            slice.as_ref()
        };
        field = Some(ordinal);
        (cc, receiver, bytes)
    } else if conditions {
        let (cc, y, source) = condition::direct(functions, check, binding, visible)?;
        (cc, y, bound.or(source)?)
    } else {
        let (relation, x, y) = match &check.kind {
            Logical::Binary(_, op, x, y) => (relation(op)?, x.as_ref(), y.as_ref()),
            Logical::Call(call) => {
                let [x, y] = call.args.as_slice() else {
                    return None;
                };
                (functions.get(call.instance? as usize)?.predicate?, x, y)
            }
            _ => return None,
        };
        let Logical::SliceIndex(data, at, _) = &x.kind else {
            return None;
        };
        if root(at)? != visible || x.ty != Ty::Unsigned(Scalar::U8) || y.ty != x.ty {
            return None;
        }
        (relation, y, data.as_ref())
    };
    let data = root(bytes)?;
    let limit = match &n.kind {
        Logical::SliceLen(slice) if root(slice)? == data => None,
        Logical::U64(16..) if extended => Some(n),
        _ if extended && root(n)? != index && root(n)? != visible => Some(n),
        _ => return None,
    };
    let total = match body(yes) {
        [Stmt::Return(val, _, _)] if root(val)? == visible => None,
        [s] => Some(unit_step(s, canonical)?),
        _ => return None,
    };
    if total == Some(index)
        || total == Some(visible)
        || (total.is_some() && total == limit.and_then(root))
    {
        return None;
    }
    Some(Scan {
        bounds,
        index,
        copy,
        binding,
        limit,
        bytes,
        needle: y,
        field,
        relation,
        total,
    })
}

impl Body<'_, '_> {
    // Range lowering binds the endpoint once. Recover constants
    // without evaluating expressions or reading captured descriptors.
    fn short_byte_range(&mut self, index: cranelift_frontend::Variable, end: &Expr) -> bool {
        let limit = match end.kind {
            Logical::U64(n) => Some(n),
            _ => root(end).and_then(|id| {
                let Local::Scalar(var, I64) = self.locals[id as usize] else { return None };
                let value = self.fb.use_var(var);
                self.literal_word(value)
            }),
        };
        self.no_byte_chunk(index, limit)
    }

    fn no_byte_chunk(&mut self, index: cranelift_frontend::Variable, limit: Option<u64>) -> bool {
        let Some(end) = limit else { return false };
        let start = self.fb.use_var(index);
        // Zero gives an upper bound on trips when the start is unknown.
        end.saturating_sub(self.literal_word(start).unwrap_or(0)) < 16
    }

    // Worst-case number of remaining bytes before a checked U64 sum or count
    // could overflow. Fold before lowering division to reciprocal arithmetic.
    fn byte_reduction_room(&mut self, seed: super::Value, sum: bool) -> super::Value {
        if let Some(initial) = self.literal_word(seed) {
            return self.constant(if sum { !initial / 255 } else { !initial });
        }
        let room = self.fb.ins().bnot(seed);
        if sum { self.unsigned_constant_division(Binary::Div, room, 255) } else { room }
    }

    fn byte_mask(
        &mut self,
        bytes: cranelift_codegen::ir::Value,
        relation: IntCC,
        target: cranelift_codegen::ir::Value,
    ) -> cranelift_codegen::ir::Value {
        let flags = self.fb.ins().icmp(relation, bytes, target);
        let bits = self.fb.ins().vhigh_bits(I16, flags);
        self.fb.ins().uextend(I64, bits)
    }

    fn count_matches(&mut self, bytes: Value, relation: IntCC, target: Value) -> Value {
        self.loops.lane_counts += usize::from(self.loops.lanes);
        count_matches(&mut self.fb.cursor(), self.loops.lanes, bytes, relation, target)
    }

    fn record_scan(&mut self, test: &Expr, kind: &str) {
        if !self.loops.measure || self.loops.scan_sites.len() >= 4096 {
            return;
        }
        use std::fmt::Write as _;
        let sites = &mut self.loops.scan_sites;
        if !sites.is_empty() { sites.push('|'); }
        if let Logical::Binary(site, ..) = &test.kind && *site != u32::MAX {
            write!(sites, "{site}").unwrap();
        } else if let Some(index) = ascending(test, self.loops.canonical).and_then(|(i, _)| root(i)) {
            write!(sites, "local{index}").unwrap();
        } else {
            sites.push_str("loop");
        }
        // Distinguish lowered copies even for synthetic range conditions.
        write!(sites, "#{}={kind}", self.loops.scan_visits).unwrap();
        if sites.len() >= 4096 { sites.push_str("|limit"); }
    }

    pub(super) fn scan_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        if !self.loops.scan {
            return Ok(false);
        }
        if self.loops.growth + 40 > self.loops.available
            || self.loops.visits >= self.loops.visit_limit
        {
            self.loops.scan_budget += 1;
            return Ok(false);
        }
        self.loops.visits += 1;
        self.loops.scan_visits += 1;
        let start = self.loops.measure.then(std::time::Instant::now);
        let result = if self.scan_word(test, stmts)? {
            Ok(true)
        } else {
            self.emit_scan(test, stmts).map(|()| false)
        };
        if let Some(t) = start {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
        result
    }
    fn emit_scan(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<()> {
        let Some(s) = recognize(
            self.functions,
            test,
            stmts,
            self.loops.conditions,
            self.loops.rangescan,
            self.loops.canonical,
        ) else {
            if self.loops.extrema && self.extremum_prefix(test, stmts)? {
                return Ok(());
            }
            if self.loops.numeric && self.numeric_prefix(test, stmts)? {
                return Ok(());
            }
            if self.loops.maps && self.mirror_prefix(test, stmts)? {
                self.loops.growth += 80;
                self.loops.scans += 1;
                self.loops.mapped += 1;
                self.record_scan(test, "mirror");
                return Ok(());
            }
            if self.loops.maps && self.map_prefix(test, stmts)? {
                self.loops.growth += 80;
                self.loops.scans += 1;
                self.loops.mapped += 1;
                self.record_scan(test, "map");
                return Ok(());
            }
            if self.loops.stream && self.stream_prefix(test, stmts)? {
                return Ok(());
            }
            if !self.loops.fold {
                return Ok(());
            }
            self.loops.fold_visits += 1;
            let start = self.loops.measure.then(std::time::Instant::now);
            let previous = self.loops.fold_growth;
            let mut site = None;
            let outcome = self.fold_bytes(test, stmts, &mut site)?;
            if let Some(t) = start {
                self.loops.fold_ns += t.elapsed().as_nanos();
                // Generated range tests may share a sentinel. Use the
                // accumulator update when available and number copies.
                let sites = &mut self.loops.fold_sites;
                if sites.len() < 4096 {
                    use std::fmt::Write;
                    if !sites.is_empty() { sites.push('|'); }
                    if let Some(site) = site {
                        write!(sites, "{site}").unwrap();
                    } else if let Logical::Binary(site, ..) = &test.kind {
                        write!(sites, "{site}").unwrap();
                    } else {
                        sites.push_str("loop");
                    }
                    let growth = self.loops.fold_growth - previous;
                    write!(sites, "#{}={outcome},growth={growth}", self.loops.fold_visits).unwrap();
                    if sites.len() >= 4096 { sites.push_str("|limit"); }
                }
            }
            return Ok(());
        };
        if !s.bounds.valid(self, [s.index, s.copy.unwrap_or(s.index),
            s.binding.unwrap_or(s.index), s.total.unwrap_or(s.index)]) {
            return Ok(());
        }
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
        let capture = if let Some(ordinal) = s.field {
            let Logical::Address(place) = &s.needle.kind else {
                return Ok(());
            };
            if !matches!(self.locals[place.root as usize], Local::Stack(..)) {
                return Ok(());
            }
            let field = self.layout.field(place.root_ty, ordinal)?;
            if field.ty != Ty::Unsigned(Scalar::U8) {
                return Ok(());
            }
            Some((place, field.byte_offset))
        } else {
            None
        };
        if capture.is_none()
            && !matches!(s.needle.kind, Logical::U64(_))
            && root(s.needle).and_then(scalar).is_none()
        {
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
        if [s.copy, s.binding, s.limit.and_then(root)]
            .into_iter()
            .flatten()
            .any(|id| scalar(id).is_none())
        {
            return Ok(());
        }
        let copy = s.copy.and_then(scalar);
        let binding = s.binding.and_then(scalar);
        let expanded =
            copy.is_some() || binding.is_some() || s.limit.is_some() || capture.is_some();
        if expanded {
            if (data < 64 && self.loops.short_slices & (1 << data) != 0)
                || s.limit.is_some_and(|limit| self.short_byte_range(index, limit))
            {
                self.loops.scan_short += 1;
                return Ok(());
            }
            if self.loops.growth + 56 > self.loops.available {
                self.loops.scan_budget += 1;
                return Ok(());
            }
            self.loops.ranged += 1;
            self.loops.growth += 16;
        }
        self.loops.growth += 40;
        self.loops.scans += 1;
        self.record_scan(test, if total.is_some() { "count" } else { "first" });
        if self.loops.original_scan {
            debug_assert!(!expanded);
            return self.original_scan(s, index, total);
        }
        let (base, extent) = self.slice(s.bytes)?;
        let len = if let Some(limit) = s.limit {
            self.one(limit)?
        } else {
            extent
        };
        let invariant = if capture.is_none() {
            let needle = self.one(s.needle)?;
            let byte = self.fb.ins().ireduce(I8, needle);
            Some(self.fb.ins().splat(I8X16, byte))
        } else {
            None
        };
        let run = self.fb.create_block();
        let tail = self.fb.create_block();
        let start = self.fb.use_var(index);
        let stop = self.chunk_stop(len, 16);
        // Skip long runs with no matches four vectors at a time. Only
        // the index changes on a miss. On a hit resume at the start of
        // the group so the ordinary search picks the first matching lane.
        // The fixed guard covers every load, including the last lane.
        let start = if !expanded && total.is_none() && self.loops.lanes
            && self.loops.growth + 32 <= self.loops.available
        {
            self.loops.search_extra += 32;
            self.loops.growth += 32;
            let broadcast = invariant.unwrap();
            let wide = self.fb.create_block();
            let skip = self.fb.create_block();
            let narrow = self.fb.create_block();
            let (fits, stop) = self.chunk_entry(start, len, 64);
            self.fb.ins().brif(fits, wide, &[], narrow, &[]);
            self.switch_to(wide);
            let i = self.fb.use_var(index);
            let addr = self.fb.ins().iadd(base, i);
            let [a, b, c, d] = [0, 16, 32, 48].map(|offset| {
                let bytes = self.fb.ins().load(I8X16, MemFlagsData::new(), addr, offset);
                self.fb.ins().icmp(s.relation, bytes, broadcast)
            });
            let left = self.fb.ins().bor(a, b);
            let right = self.fb.ins().bor(c, d);
            let flags = self.fb.ins().bor(left, right);
            let any = self.fb.ins().vany_true(flags);
            self.fb.ins().brif(any, run, &[], skip, &[]);
            self.switch_to(skip);
            let next = self.fb.ins().iadd_imm_s(i, 64);
            self.fb.def_var(index, next);
            let more = self.another_chunk(next, len, 64, stop);
            self.fb.ins().brif(more, wide, &[], narrow, &[]);
            self.switch_to(narrow);
            self.fb.use_var(index)
        } else {
            start
        };
        let mut ready = self.chunk_fits(start, len, 16, stop);
        if s.limit.is_some() {
            let fits = self.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, len, extent);
            ready = self.fb.ins().band(ready, fits);
        }
        if let Some(v) = total {
            // At most one increment per remaining byte. An inconclusive
            // bound resumes scalar execution before the first access.
            let count = self.fb.use_var(v);
            let room = self.byte_reduction_room(count, false);
            let remaining = self.fb.ins().isub(len, start);
            let fits = self.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, remaining, room);
            ready = self.fb.ins().band(ready, fits);
        }
        let enter = if capture.is_some() { self.fb.create_block() } else { run };
        self.fb.ins().brif(ready, enter, &[], tail, &[]);
        let broadcast = if let Some((place, offset)) = capture {
            self.switch_to(enter);
            // Read only after the vector guard. The body cannot mutate
            // the receiver or call any code outside the summary.
            let base = self.place(place)?;
            let addr = self.fb.ins().iadd_imm_s(base, i64::from(offset));
            let byte = self.fb.ins().load(I8, MemFlagsData::new(), addr, 0);
            let value = self.fb.ins().splat(I8X16, byte);
            self.fb.ins().jump(run, &[]);
            value
        } else {
            invariant.unwrap()
        };
        self.switch_to(run);
        let i = self.fb.use_var(index);
        let addr = self.fb.ins().iadd(base, i);
        let bytes = self.fb.ins().load(I8X16, MemFlagsData::new(), addr, 0);
        let next = self.fb.ins().iadd_imm_s(i, 16);
        let more = self.another_chunk(next, len, 16, stop);
        // A hit resumes in the original body, which defines both
        // locals again before using them. Otherwise retain lane 15.
        if let Some(copy) = copy {
            let last = self.fb.ins().iadd_imm_s(i, 15);
            self.fb.def_var(copy, last);
        }
        if let Some(binding) = binding {
            let byte = self.fb.ins().extractlane(bytes, 15);
            let last = self.fb.ins().uextend(I64, byte);
            self.fb.def_var(binding, last);
        }
        if let Some(v) = total {
            let n = self.count_matches(bytes, s.relation, broadcast);
            let old = self.fb.use_var(v);
            let new = self.fb.ins().iadd(old, n);
            self.fb.def_var(v, new);
            self.fb.def_var(index, next);
            self.fb.ins().brif(more, run, &[], tail, &[]);
        } else if self.loops.lanes && cfg!(target_endian = "little") {
            // No loop-carried dependency on the first matching lane.
            // Walk misses at a fixed stride and locate the hit only once.
            let flags = self.fb.ins().icmp(s.relation, bytes, broadcast);
            let any = self.fb.ins().vany_true(flags);
            let found = self.fb.create_block();
            let advance = self.fb.create_block();
            self.fb.ins().brif(any, found, &[], advance, &[]);
            self.switch_to(found);
            let lane = first_lane(&mut self.fb.cursor(), flags, 2);
            let resume = self.fb.ins().iadd(i, lane);
            self.fb.def_var(index, resume);
            self.fb.ins().jump(tail, &[]);
            self.switch_to(advance);
            self.fb.def_var(index, next);
            self.fb.ins().brif(more, run, &[], tail, &[]);
        } else {
            // Re-enter the original scalar body at the first hit. Its
            // return expression, cleanup and ABI are emitted just once.
            let mask = self.byte_mask(bytes, s.relation, broadcast);
            let hit = self.fb.ins().icmp_imm_s(IntCC::NotEqual, mask, 0);
            let lane = self.fb.ins().ctz(mask);
            let width = self.constant(16);
            let delta = self.fb.ins().select(hit, lane, width);
            let resume = self.fb.ins().iadd(i, delta);
            self.fb.def_var(index, resume);
            let again = self.fb.ins().band_not(more, hit);
            self.fb.ins().brif(again, run, &[], tail, &[]);
        }
        self.switch_to(tail);
        Ok(())
    }

    // The compositional opt-out retains the original per-chunk count
    // guard and header backedge for comparison with the frozen compiler.
    fn original_scan(
        &mut self,
        s: Scan<'_>,
        index: cranelift_frontend::Variable,
        total: Option<cranelift_frontend::Variable>,
    ) -> Result<()> {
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

// A shared record receiver with a single byte-field read and a total
// comparison. No captured pointer is followed. Keep the field ordinal
// until lowering can consult the specialized record layout.
pub(in crate::compiler::native) fn captured(
    f: &crate::compiler::logical_body::Function,
) -> Option<(IntCC, u32)> {
    use crate::compiler::{logical_body::Pointee, logical_place::Projection};
    use cranelift_codegen::ir::condcodes::CondCode;
    let byte = Ty::Unsigned(Scalar::U8);
    let [
        Ty::Borrow {
            mutable: false,
            pointee: Pointee::Aggregate(_),
        },
        arg,
    ] = f.params.as_slice()
    else {
        return None;
    };
    if *arg != byte || f.result != Ty::Bool || f.contract.is_some() {
        return None;
    }
    let [Stmt::Set(id, read), Stmt::Return(value, drops, _)] = body(&f.body) else {
        return None;
    };
    let Logical::ReadPlace(p) = &read.kind else {
        return None;
    };
    let [Projection::Field { ordinal }] = p.projections.as_slice() else {
        return None;
    };
    if *id < 2 || p.root != 0 || !p.pointer || read.ty != byte || !drops.is_empty() {
        return None;
    }
    let Logical::Binary(_, op, x, y) = &value.kind else {
        return None;
    };
    let cc = match (root(x)?, root(y)?) {
        (1, field) if field == *id => relation(op)?,
        (field, 1) if field == *id => relation(op)?.swap_args(),
        _ => return None,
    };
    Some((cc, *ordinal))
}

pub(in crate::compiler::native) mod maps;
