//! Independent pairs at opposite ends of a mutable byte slice. Translate
//! each input using the ordinary map recipes before exchanging the ends.
//! Keep the scalar loop for the center, for invalid bounds and for tails.
use super::*;

struct Mirror<'a> {
    slice: &'a Expr,
    left: u32,
    right: u32,
    exclusive: bool,
    values: [u32; 2],
    cells: [u32; 2],
    recipes: [Recipe; 2],
}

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

// Require a single source slice and only the current lane of that slice.
// The map recognizer bounds expression visits and accepts total operations.
fn read<'a>(functions: &[Function], expr: &'a Expr, index: u32) -> Option<(&'a Expr, Recipe)> {
    let mut recipe = Recipe::empty();
    let mut s = Sources::default();
    recipe.output = s.collect(expr, index, functions, &mut recipe, 0)?;
    if s.key.is_some() || s.extra.is_some() || s.other.is_some() {
        return None;
    }
    Some((s.first?, recipe))
}

fn write(addr: &Stmt, store: &Stmt, slice: u32, index: u32, source: u32) -> Option<u32> {
    let Stmt::Set(cell, expr) = addr else {
        return None;
    };
    let Logical::SliceAt(dst, at, Reach::Trap) = &expr.kind else {
        return None;
    };
    let Stmt::StorePlace(_, place, None, rhs) = store else {
        return None;
    };
    (root(dst)? == slice
        && root(at)? == index
        && root(rhs)? == source
        && place.root == *cell
        && place.pointer
        && place.mutable
        && place.projections.is_empty()
        && place.ty == Ty::Unsigned(Scalar::U8))
    .then_some(*cell)
}

fn recognize<'a>(
    functions: &[Function],
    test: &Expr,
    stmts: &'a [Stmt],
    canonical: bool,
) -> Option<Mirror<'a>> {
    let (lo, hi) = ascending(test, canonical)?;
    let (left, right) = (root(lo)?, root(hi)?);
    let (middle, exclusive) = match body(stmts) {
        [sub, middle @ .., add]
            if decrement(sub, right, canonical) && unit_step(add, canonical) == Some(left) =>
        {
            (middle, true)
        }
        [middle @ .., add, sub]
            if decrement(sub, right, canonical) && unit_step(add, canonical) == Some(left) =>
        {
            (middle, false)
        }
        _ => return None,
    };
    let [
        Stmt::Set(a, x),
        Stmt::Set(b, y),
        addr_a,
        store_a,
        addr_b,
        store_b,
    ] = middle
    else {
        return None;
    };
    let (slice, first) = read(functions, x, left)?;
    let (other, second) = read(functions, y, right)?;
    let source = root(slice)?;
    if root(other)? != source {
        return None;
    }
    let c = write(addr_a, store_a, source, left, *b)?;
    let d = write(addr_b, store_b, source, right, *a)?;
    let mut locals = [source, left, right, *a, *b, c, d];
    locals.sort_unstable();
    if locals.windows(2).any(|pair| pair[0] == pair[1]) {
        return None;
    }
    Some(Mirror {
        slice,
        left,
        right,
        exclusive,
        values: [*a, *b],
        cells: [c, d],
        recipes: [first, second],
    })
}

impl Body<'_, '_> {
    pub(in crate::compiler::native::body::scan) fn mirror_prefix(
        &mut self,
        test: &Expr,
        stmts: &[Stmt],
    ) -> Result<bool> {
        if !cfg!(target_arch = "aarch64") || !(8..=9).contains(&stmts.len()) {
            return Ok(false);
        }
        let Some(m) = recognize(self.functions, test, stmts, self.loops.canonical) else {
            return Ok(false);
        };
        let scalar = |id: u32| match self.locals[id as usize] {
            Local::Scalar(v, I64) => Some(v),
            _ => None,
        };
        let [Some(left), Some(right)] = [m.left, m.right].map(scalar) else {
            return Ok(false);
        };
        let [Some(a), Some(b)] = m.values.map(scalar) else {
            return Ok(false);
        };
        let [Some(c), Some(d)] = m.cells.map(scalar) else {
            return Ok(false);
        };
        let id = root(m.slice).unwrap();
        if !matches!(self.locals[id as usize], Local::Words(..))
            || self.element_stride(m.slice.ty)? != 1
        {
            return Ok(false);
        }
        let extra = m.recipes.iter().map(Recipe::cost).sum::<usize>();
        if self.loops.growth + extra + 80 > self.loops.available {
            self.loops.map_limits += 1;
            return Ok(false);
        }
        self.loops.growth += extra;
        self.loops.map_extra += extra;
        let (base, len) = self.slice(m.slice)?;
        let lo = self.fb.use_var(left);
        let hi = self.fb.use_var(right);
        // The two 16-byte intervals must fit and be disjoint. An inclusive
        // right cursor needs distance 31, an exclusive one needs 32.
        let width = if m.exclusive { 32 } else { 31 };
        let bound = if m.exclusive {
            IntCC::UnsignedLessThanOrEqual
        } else {
            IntCC::UnsignedLessThan
        };
        let fits = self.fb.ins().icmp(bound, hi, len);
        let ordered = self.fb.ins().icmp(IntCC::UnsignedLessThan, lo, hi);
        let delta = self.fb.ins().isub(hi, lo);
        let enough = self
            .fb
            .ins()
            .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, delta, width);
        let range = self.fb.ins().band(ordered, enough);
        let safe = self.fb.ins().band(fits, range);
        let [first, second] = m.recipes.map(|r| r.prepare(self, [None; 2]));
        let order = self
            .fb
            .func
            .dfg
            .constants
            .insert((0_u8..16).rev().collect());
        let reverse = self.fb.ins().vconst(I8X16, order);
        let run = self.fb.create_block();
        let tail = self.fb.create_block();
        self.fb.ins().brif(safe, run, &[], tail, &[]);
        self.switch_to(run);
        let lo = self.fb.use_var(left);
        let hi = self.fb.use_var(right);
        let start = self.fb.ins().iadd(base, lo);
        let end = self.fb.ins().iadd(base, hi);
        let last = self
            .fb
            .ins()
            .iadd_imm_s(end, if m.exclusive { -16 } else { -15 });
        let mem = MemFlagsData::new();
        let x = self.fb.ins().load(I8X16, mem, start, 0);
        let y = self.fb.ins().load(I8X16, mem, last, 0);
        let x = first.transform(self, x, None);
        let y = second.transform(self, y, None);
        let to_left = self.fb.ins().swizzle(y, reverse);
        let to_right = self.fb.ins().swizzle(x, reverse);
        self.fb.ins().store(mem, to_left, start, 0);
        self.fb.ins().store(mem, to_right, last, 0);
        // Preserve both lane temporaries and both ephemeral addresses
        // exactly as in the last completed scalar iteration.
        let value = self.fb.ins().extractlane(x, 15);
        let value = self.fb.ins().uextend(I64, value);
        self.fb.def_var(a, value);
        let value = self.fb.ins().extractlane(y, 0);
        let value = self.fb.ins().uextend(I64, value);
        self.fb.def_var(b, value);
        let addr = self.fb.ins().iadd_imm_s(start, 15);
        self.fb.def_var(c, addr);
        self.fb.def_var(d, last);
        let next = self.fb.ins().iadd_imm_s(lo, 16);
        let prev = self.fb.ins().iadd_imm_s(hi, -16);
        self.fb.def_var(left, next);
        self.fb.def_var(right, prev);
        let before = self.fb.ins().isub(hi, lo);
        let more = self
            .fb
            .ins()
            .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, before, width + 32);
        self.fb.ins().brif(more, run, &[], tail, &[]);
        self.switch_to(tail);
        Ok(true)
    }
}
