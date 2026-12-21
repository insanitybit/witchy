//! Promote a short fixed array through a loop of permutations. A single
//! entry guard verifies that every element fits in a byte. The only edits
//! exchange existing elements, so the guard remains true on every backedge.
use super::super::{Place, Projection, TRAP};
use super::{
    Body, Expr, I8, I8X16, I64, InstBuilder, IntCC, Local, Logical, MemFlagsData, Result, Stmt, Ty,
    Value, ascending, body, decrement, relation, root, unit_step,
};
use crate::compiler::native::layout::Storage;
use cranelift_frontend::Variable;

// Charge a fixed inspection allowance for at most twelve outer operations,
// a single five-step exchange and the initialization immediately above it.
// A candidate draws from the fixed-array budget and one loop visit.
const INSPECT: usize = 96;
const MAX_OPS: usize = 12;

struct Reverse {
    root: u32,
    length: u32,
    low: u32,
    high: u32,
    saved: u32,
}

fn element(p: &Place) -> Option<(&Expr, u32)> {
    let [Projection::Index { value, length, .. }] = p.projections.as_slice() else {
        return None;
    };
    (!p.pointer && matches!(p.ty, Ty::Unsigned(_))).then_some((value, length.fixed()))
}

fn reversal(test: &Expr, steps: &[Stmt]) -> Option<Reverse> {
    let (left, right) = ascending(test, true)?;
    let (low, high) = (root(left)?, root(right)?);
    let [
        Stmt::Set(saved, get),
        Stmt::StorePlace(_, a, None, rhs),
        Stmt::StorePlace(_, b, None, temp),
        up,
        down,
    ] = body(steps)
    else {
        return None;
    };
    let Logical::ReadPlace(x) = &get.kind else {
        return None;
    };
    let Logical::ReadPlace(y) = &rhs.kind else {
        return None;
    };
    let (_, length) = element(x)?;
    for (p, index) in [(x, low), (y, high), (a, low), (b, high)] {
        let (e, n) = element(p)?;
        if p.root != x.root || root(e) != Some(index) || n != length {
            return None;
        }
    }
    if !(2..=16).contains(&length)
        || low == high
        || root(temp)? != *saved
        || [low, high, x.root].contains(saved)
        || unit_step(up, true)? != low
        || !decrement(down, high, true)
    {
        return None;
    }
    Some(Reverse {
        root: x.root,
        length,
        low,
        high,
        saved: *saved,
    })
}

#[derive(Clone, Copy)]
enum Atom {
    Lane(u8),
    Variable(Variable),
    Literal(u64),
}

impl Atom {
    fn emit(self, b: &mut Body<'_, '_>, vector: Value) -> Value {
        match self {
            Self::Variable(v) => b.fb.use_var(v),
            Self::Literal(k) => b.fb.ins().iconst(I64, k as i64),
            Self::Lane(i) => {
                let x = b.fb.ins().extractlane(vector, i);
                b.fb.ins().uextend(I64, x)
            }
        }
    }
}

struct Plan {
    reverse: Reverse,
    condition: (IntCC, Atom, Atom),
    bindings: [Option<(u32, Atom)>; MAX_OPS],
    low: Variable,
    high: Variable,
    saved: Variable,
}

fn plan(b: &Body<'_, '_>, previous: &[Stmt], test: &Expr, ops: &[Stmt]) -> Option<Plan> {
    let Logical::Binary(_, op, x, y) = &test.kind else {
        return None;
    };
    let cc = relation(op)?;
    let mut loops = ops.iter().filter_map(|s| {
        if let Stmt::While(c, steps, _) = s {
            Some((c, steps))
        } else {
            None
        }
    });
    let (inner, steps) = loops.next()?;
    if loops.next().is_some() {
        return None;
    }
    let r = reversal(inner, steps)?;
    let scalar = |id: u32| match b.locals[id as usize] {
        Local::Scalar(v, I64) => Some(v),
        _ => None,
    };
    let (low, high, saved) = (scalar(r.low)?, scalar(r.high)?, scalar(r.saved)?);
    if !matches!(b.locals[r.root as usize], Local::Stack(..)) || b.addressed.contains(&r.root) {
        return None;
    }
    // A dominating complete initialization makes even a zero-trip read
    // safe. No loan, call or memory effect can intervene.
    let init = previous.iter().rev().take(5).find(|s| {
        !matches!(s, Stmt::Set(id, e)
            if scalar(*id).is_some() && matches!(e.kind, Logical::U64(_)))
    })?;
    if !matches!(init, Stmt::Set(id, _) if *id == r.root) {
        return None;
    }
    let atom = |e: &Expr| -> Option<Atom> {
        let e = if let Logical::Widen(inner) = &e.kind {
            inner.as_ref()
        } else {
            e
        };
        if !matches!(e.ty, Ty::Unsigned(_)) {
            return None;
        }
        if let Logical::U64(k) = e.kind {
            return Some(Atom::Literal(k));
        }
        if let Some(id) = root(e) {
            return scalar(id).map(Atom::Variable);
        }
        let Logical::ReadPlace(p) = &e.kind else {
            return None;
        };
        let (i, n) = element(p)?;
        let Logical::U64(k) = i.kind else { return None };
        (p.root == r.root && n == r.length && k < u64::from(n)).then_some(Atom::Lane(k as u8))
    };
    let condition = (cc, atom(x)?, atom(y)?);
    let mut bindings = [None; MAX_OPS];
    for (binding, s) in bindings.iter_mut().zip(ops) {
        match s {
            Stmt::While(..) => {}
            Stmt::Set(id, e) if scalar(*id).is_some() => *binding = Some((*id, atom(e)?)),
            Stmt::StorePlace(_, p, op, e)
                if !p.pointer
                    && p.projections.is_empty()
                    && scalar(p.root).is_some()
                    && matches!(p.ty, Ty::Unsigned(_)) =>
            {
                let rhs = atom(e)?;
                if op.is_none() {
                    *binding = Some((p.root, rhs));
                } else if matches!(rhs, Atom::Lane(_)) {
                    return None;
                }
            }
            Stmt::Expire(ids) if ids.len() <= MAX_OPS => {}
            _ => return None,
        }
    }
    Some(Plan {
        reverse: r,
        condition,
        bindings,
        low,
        high,
        saved,
    })
}

impl Plan {
    fn exchange(&self, b: &mut Body<'_, '_>, packed: Variable, lanes: Value) {
        let lo = b.fb.use_var(self.low);
        let hi = b.fb.use_var(self.high);
        let active = b.fb.ins().icmp(IntCC::UnsignedLessThan, lo, hi);
        let run = b.fb.create_block();
        let done = b.fb.create_block();
        b.fb.ins().brif(active, run, &[], done, &[]);
        b.switch_to(run);
        // The first pair inspects the low index, then the high one. All
        // subsequent accesses lie strictly inside the successful interval.
        for i in [lo, hi] {
            let past = b.fb.ins().icmp_imm_s(
                IntCC::UnsignedGreaterThanOrEqual,
                i,
                i64::from(self.reverse.length),
            );
            b.fb.ins().trapnz(past, TRAP);
        }
        let sum = b.fb.ins().iadd(lo, hi);
        let diff = b.fb.ins().isub(hi, lo);
        let mut splat = |v| {
            let byte = b.fb.ins().ireduce(I8, v);
            b.fb.ins().splat(I8X16, byte)
        };
        let (base, limit, total) = (splat(lo), splat(diff), splat(sum));
        let offset = b.fb.ins().isub(lanes, base);
        let within =
            b.fb.ins()
                .icmp(IntCC::UnsignedLessThanOrEqual, offset, limit);
        let opposite = b.fb.ins().isub(total, lanes);
        let indices = b.fb.ins().bitselect(within, opposite, lanes);
        let before = b.fb.use_var(packed);
        let after = b.fb.ins().swizzle(before, indices);
        b.fb.def_var(packed, after);
        // Last saved value is from floor((lo+hi-1)/2), before the
        // reversal. Ends meet for odd lengths and cross for even ones.
        let prior = b.fb.ins().iadd_imm_s(sum, -1);
        let index = b.fb.ins().ushr_imm_s(prior, 1);
        let byte = b.fb.ins().ireduce(I8, index);
        let pick = b.fb.ins().splat(I8X16, byte);
        let picked = b.fb.ins().swizzle(before, pick);
        let one = b.fb.ins().extractlane(picked, 0);
        let saved = b.fb.ins().uextend(I64, one);
        b.fb.def_var(self.saved, saved);
        let next = b.fb.ins().iadd_imm_s(sum, 1);
        let next_l = b.fb.ins().ushr_imm_s(next, 1);
        let next_r = b.fb.ins().ushr_imm_s(sum, 1);
        b.fb.def_var(self.low, next_l);
        b.fb.def_var(self.high, next_r);
        b.fb.ins().jump(done, &[]);
        b.switch_to(done);
    }
}

impl Body<'_, '_> {
    // A full group uses one 128-bit input per byte of element width.
    // Unzip the low halves and OR together all high bytes for one check.
    // A short final group can overlap a prior read, never the end.
    fn read_permutation(
        &mut self,
        ptr: Value,
        s: &Storage,
        width: usize,
    ) -> (Value, Option<Value>) {
        let mem = MemFlagsData::new();
        let zero = self.fb.ins().iconst(I8, 0);
        let empty = self.fb.ins().splat(I8X16, zero);
        let mut chunks = [empty; 8];
        let size = s.size as usize;
        if size < 16 {
            for i in 0..size {
                let byte = self.fb.ins().load(I8, mem, ptr, i as i32);
                chunks[0] = self.fb.ins().insertlane(chunks[0], byte, i as u8);
            }
        } else {
            for (i, chunk) in chunks.iter_mut().take(size / 16).enumerate() {
                *chunk = self.fb.ins().load(I8X16, mem, ptr, (16 * i) as i32);
            }
            let tail = (size % 16) as u8;
            if tail > 0 {
                let end = self.fb.ins().load(I8X16, mem, ptr, (size - 16) as i32);
                let start = 16 - tail;
                let m = self
                    .fb
                    .func
                    .dfg
                    .immediates
                    .push((start..start + 16).collect());
                chunks[size / 16] = self.fb.ins().shuffle(end, empty, m);
            }
        }
        if width == 1 {
            return (chunks[0], None);
        }
        let upper = self.fb.func.dfg.constants.insert(
            (0..16)
                .map(|i| if i % width == 0 { 0u8 } else { 255 })
                .collect(),
        );
        let upper = self.fb.ins().vconst(I8X16, upper);
        // Both arrays are bounded by eight 128-bit loads for sixteen U64s.
        // The OR tree keeps high bytes at their original byte positions.
        let mut combined = chunks;
        let mut step = width;
        while step > 1 {
            let half = step / 2;
            let m = self.fb.func.dfg.immediates.push(
                (0u8..32)
                    .filter(|&i| usize::from(i) % step < half)
                    .collect(),
            );
            for i in 0..half {
                chunks[i] = self.fb.ins().shuffle(chunks[2 * i], chunks[2 * i + 1], m);
                combined[i] = self.fb.ins().bor(combined[2 * i], combined[2 * i + 1]);
            }
            step = half;
        }
        let extra = self.fb.ins().band(combined[0], upper);
        let wide = self.fb.ins().vany_true(extra);
        let fits = self.fb.ins().icmp_imm_s(IntCC::Equal, wide, 0);
        (chunks[0], Some(fits))
    }

    // Publish all cells at the original widths. Insert zero high bytes
    // and keep the last partial group scalar, without touching padding.
    fn write_permutation(&mut self, ptr: Value, s: &Storage, width: usize, last: Value) {
        let mem = MemFlagsData::new();
        let groups = s.size as usize / 16;
        let mut parts = [last; 8];
        let mut packed = 1;
        while packed < width {
            for i in (0..packed).rev() {
                let part = parts[i];
                parts[2 * i] = self.fb.ins().uwiden_low(part);
                parts[2 * i + 1] = self.fb.ins().uwiden_high(part);
            }
            packed *= 2;
        }
        for (g, &part) in parts.iter().take(groups).enumerate() {
            self.fb.ins().store(mem, part, ptr, (g * 16) as i32);
        }
        for (i, cell) in s.cells.iter().enumerate().skip(groups * 16 / width) {
            let x = self.fb.ins().extractlane(last, i as u8);
            let ty = cell.integer_type();
            let v = if ty == I8 {
                x
            } else {
                self.fb.ins().uextend(ty, x)
            };
            self.fb.ins().store(mem, v, ptr, cell.offset as i32);
        }
    }

    pub(in crate::compiler::native::body) fn permutation(
        &mut self,
        previous: &[Stmt],
        test: &Expr,
        ops: &[Stmt],
    ) -> Result<bool> {
        if !cfg!(target_arch = "aarch64")
            || !self.loops.maps
            || !self.loops.scan
            || previous.is_empty()
            || !(1..=MAX_OPS).contains(&ops.len())
            || self.loops.visits >= self.loops.visit_limit
            || self.loops.fixed_visits + INSPECT > self.loops.fixed_budget
            || !ops
                .iter()
                .any(|s| matches!(s, Stmt::While(_, steps, _) if (5..=6).contains(&steps.len())))
        {
            return Ok(false);
        }
        let start = self.loops.measure.then(std::time::Instant::now);
        self.loops.visits += 1;
        self.loops.fixed_visits += INSPECT;
        self.loops.scan_visits += INSPECT + 1;
        let chosen = self.emit_permutation(previous, test, ops);
        if let Some(t) = start {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
        chosen
    }

    fn emit_permutation(&mut self, previous: &[Stmt], test: &Expr, ops: &[Stmt]) -> Result<bool> {
        let Some(p) = plan(self, previous, test, ops) else {
            return Ok(false);
        };
        let r = &p.reverse;
        let Local::Stack(slot, ty) = self.locals[r.root as usize] else {
            unreachable!()
        };
        let storage = self.layout.storage(ty)?;
        let Some(first) = storage.cells.first() else {
            return Ok(false);
        };
        let width = usize::from(first.bytes);
        if !matches!(width, 1 | 2 | 4 | 8)
            || storage.cells.len() != r.length as usize
            || storage.size as usize != storage.cells.len() * width
            || storage
                .cells
                .iter()
                .enumerate()
                .any(|(i, c)| c.offset as usize != i * width || usize::from(c.bytes) != width)
        {
            return Ok(false);
        }
        // Include the guard, one exchange and the per-lane pack and
        // writeback work, on top of the unchanged scalar path.
        let cost = 96 + 7 * r.length as usize + 4 * ops.len();
        if self.loops.growth + cost > self.loops.available {
            return Ok(false);
        }
        self.loops.growth += cost;
        // Scan accounting already charges 40 for a scan and 40 for a map.
        self.loops.map_extra += cost - 80;
        self.loops.mapped += 1;
        self.loops.scans += 1;
        self.record_scan(test, "permutation");
        let ptr = self.fb.ins().stack_addr(I64, slot, 0);
        let (vec, ok) = self.read_permutation(ptr, &storage, width);
        let head = self.fb.create_block();
        let fast = self.fb.create_block();
        let exit = self.fb.create_block();
        let fallback = ok.map(|fits| (fits, self.fb.create_block()));
        let order = self.fb.func.dfg.constants.insert((0_u8..16).collect());
        let lanes = self.fb.ins().vconst(I8X16, order);
        let packed = self.fb.declare_var(I8X16);
        self.fb.def_var(packed, vec);
        if let Some((fits, slow)) = fallback {
            self.fb.ins().brif(fits, head, &[], slow, &[]);
        } else {
            self.fb.ins().jump(head, &[]);
        }
        self.switch_to(head);
        let (cc, x, y) = p.condition;
        let current = self.fb.use_var(packed);
        let x = x.emit(self, current);
        let y = y.emit(self, current);
        let active = self.fb.ins().icmp(cc, x, y);
        self.fb.ins().brif(active, fast, &[], exit, &[]);
        self.switch_to(fast);
        for (i, s) in ops.iter().enumerate() {
            if let Some((id, atom)) = p.bindings[i] {
                let v = self.fb.use_var(packed);
                let value = atom.emit(self, v);
                self.set(id, &[value])?;
            } else if matches!(s, Stmt::While(..)) {
                p.exchange(self, packed, lanes);
            } else {
                self.block(std::slice::from_ref(s), None)?;
            }
        }
        self.fb.ins().jump(head, &[]);
        self.switch_to(exit);
        let last = self.fb.use_var(packed);
        self.write_permutation(ptr, &storage, width, last);
        if let Some((_, slow)) = fallback {
            let resume = self.fb.create_block();
            self.fb.ins().jump(resume, &[]);
            self.switch_to(slow);
            self.scalar_loop(test, ops)?;
            self.fb.ins().jump(resume, &[]);
            self.switch_to(resume);
        }
        Ok(true)
    }
}
