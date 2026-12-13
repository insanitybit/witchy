//! Unit-stride byte stores. Recover the ephemeral cell loan and preserve
//! every defined scalar on exit, including a rebound cell pointer.
use super::*;
use cranelift_codegen::ir::Value;
use crate::compiler::{
    instances::Plan,
    logical_body::{Bits, Reach},
    native::Function,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operand {
    First,
    Second,
    // A loop-invariant scalar is independent of the two source streams.
    Key,
    Literal(u8),
    Result(u8),
}

// In a helper these slots denote formal positions. At a loop call
// site they are substituted with actuals in source order.
const FORMALS: [Operand; 3] = [Operand::First, Operand::Second, Operand::Key];

const MAX_STEPS: usize = 4;

// Steps are topologically ordered. A result index always references
// a completed earlier step, even when a wrapper repeats a computed input.
#[derive(Clone, Copy)]
pub(in crate::compiler::native) struct Recipe {
    steps: [(Bits, [Operand; 2]); MAX_STEPS],
    len: usize,
    output: Operand,
}

impl Recipe {
    fn empty() -> Self {
        Self { steps: [(Bits::Or, [Operand::First; 2]); MAX_STEPS], len: 0, output: Operand::First }
    }

    fn push(&mut self, bits: Bits, inputs: [Operand; 2]) -> Option<Operand> {
        // Only total operations enter this list. Share identical
        // subexpressions without dropping their input access checks.
        if let Some(i) = self.steps[..self.len].iter().position(|step| *step == (bits, inputs)) {
            return Some(Operand::Result(i as u8));
        }
        *self.steps.get_mut(self.len)? = (bits, inputs);
        self.len += 1;
        Some(Operand::Result((self.len - 1) as u8))
    }

    fn helper(
        &mut self, plan: &Plan, id: usize, inputs: &[Operand], fuel: &mut usize, depth: usize,
    ) -> Option<Operand> {
        *fuel = fuel.checked_sub(1)?;
        if depth >= 8 {
            return None;
        }
        let byte = Ty::Unsigned(Scalar::U8);
        let f = &plan.instances.get(id)?.function;
        if f.result != byte || !(1..=inputs.len()).contains(&f.params.len())
            || !f.params.iter().all(|&ty| ty == byte)
            || f.suspends || f.contract.is_some() || !f.addressed.is_empty()
        {
            return None;
        }
        let [prefix @ .., Stmt::Return(expr, drops, _)] = body(&f.body) else { return None };
        if !drops.is_empty() || prefix.len() > MAX_STEPS {
            return None;
        }
        let mut bindings = [None; MAX_STEPS + FORMALS.len()];
        for (slot, &input) in bindings[..f.params.len()].iter_mut().zip(inputs) {
            *slot = Some(input);
        }
        // Even unused initializers must be total before replacing the call.
        for stmt in prefix {
            *fuel = fuel.checked_sub(1)?;
            let Stmt::Set(local, init) = stmt else { return None };
            let value = self.expr(plan, init, &bindings, fuel, depth)?;
            if bindings.get_mut(*local as usize)?.replace(value).is_some() {
                return None;
            }
        }
        self.expr(plan, expr, &bindings, fuel, depth)
    }

    fn expr(
        &mut self, plan: &Plan, e: &Expr, params: &[Option<Operand>], fuel: &mut usize, depth: usize,
    ) -> Option<Operand> {
        if e.ty != Ty::Unsigned(Scalar::U8) || depth > 8 {
            return None;
        }
        if let Logical::U64(n) = e.kind {
            return Some(Operand::Literal(u8::try_from(n).ok()?));
        }
        if let Some(i) = root(e) {
            return params.get(i as usize).copied().flatten();
        }
        let (op, args) = operation(e)?;
        let values = args.bind(|arg| self.expr(plan, arg, params, fuel, depth + 1))?;
        match op {
            Operation::Direct(bits) => self.push(bits, [values[0], values[1]]),
            Operation::Call(id) => self.helper(plan, id, &values[..args.len], fuel, depth + 1),
        }
    }
}

pub(in crate::compiler::native) fn summarize(
    plan: &Plan, functions: &mut [Function], mut fuel: usize,
) {
    for (i, target) in functions.iter_mut().enumerate() {
        if fuel == 0 {
            return;
        }
        let mut recipe = Recipe::empty();
        if let Some(output) = recipe.helper(plan, i, &FORMALS, &mut fuel, 0) {
            recipe.output = output;
            target.byte_op = Some(Box::new(recipe));
        }
    }
}

enum Operation {
    Direct(Bits),
    Call(usize),
}

struct Arguments<'a> {
    args: [&'a Expr; FORMALS.len()],
    len: usize,
}

impl<'a> Arguments<'a> {
    fn pair(a: &'a Expr, b: &'a Expr) -> Self {
        Self { args: [a, b, a], len: 2 }
    }

    // Visit every actual exactly once, even when the callee ignores it.
    fn bind(&self, mut visit: impl FnMut(&'a Expr) -> Option<Operand>) -> Option<[Operand; FORMALS.len()]> {
        let mut values = FORMALS;
        for (slot, &arg) in values.iter_mut().zip(&self.args[..self.len]) {
            *slot = visit(arg)?;
        }
        Some(values)
    }
}

// Truncation is represented as a conversion of a remainder. The low
// byte of wrapping arithmetic depends only on the two byte operands.
// Widened byte sums and products fit U64. Ordered checked subtraction
// can underflow before truncation and must stay scalar.
fn truncated(e: &Expr) -> Option<(Operation, Arguments<'_>)> {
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
    Some((Operation::Direct(op), Arguments::pair(byte(a)?, byte(b)?)))
}

fn operation(e: &Expr) -> Option<(Operation, Arguments<'_>)> {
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
        [a, b] => Some((op, Arguments::pair(a, b))),
        [a] if matches!(op, Operation::Call(_)) => Some((op, Arguments { args: [a; 3], len: 1 })),
        [a, b, c] if matches!(op, Operation::Call(_)) => {
            Some((op, Arguments { args: [a, b, c], len: 3 }))
        }
        _ => None,
    }
}

// Bind direct and helper-derived operations to the same two physical
// lane inputs. All evaluated accesses, including unused actuals, enter
// the extent and overlap plan before a recipe can be selected.
#[derive(Default)]
struct Sources<'a> {
    bindings: [Option<(u32, Operand)>; MAX_STEPS],
    first: Option<&'a Expr>,
    other: Option<&'a Expr>,
    key: Option<&'a Expr>,
}

impl<'a> Sources<'a> {
    fn transform(
        &mut self, expr: &'a Expr, index: u32, functions: &[Function], zip: bool,
    ) -> Option<Recipe> {
        let mut recipe = Recipe::empty();
        let output = self.collect(expr, index, functions, &mut recipe, 0)?;
        recipe.output = output;
        if !zip && (self.other.is_some() || recipe.steps[..recipe.len].iter().any(|(bits, _)|
            matches!(bits, Bits::WrapAdd | Bits::WrapSub | Bits::WrapMul)))
        {
            return None;
        }
        Some(recipe)
    }

    fn collect(
        &mut self, expr: &'a Expr, index: u32, functions: &[Function],
        recipe: &mut Recipe, depth: usize,
    ) -> Option<Operand> {
        if depth > MAX_STEPS || expr.ty != Ty::Unsigned(Scalar::U8) {
            return None;
        }
        if let Logical::U64(n) = expr.kind {
            return Some(Operand::Literal(u8::try_from(n).ok()?));
        }
        if let Logical::SliceIndex(src, pos, _) = &expr.kind {
            if root(pos)? != index {
                return None;
            }
            let id = root(src)?;
            if root(self.first.get_or_insert(src)) == Some(id) {
                return Some(Operand::First);
            }
            return (root(self.other.get_or_insert(src)) == Some(id))
                .then_some(Operand::Second);
        }
        if let Some(id) = root(expr) {
            for &(local, value) in self.bindings.iter().flatten() {
                if local == id {
                    return Some(value);
                }
            }
            return (root(self.key.get_or_insert(expr)) == Some(id))
                .then_some(Operand::Key);
        }
        let (op, args) = operation(expr)?;
        let [left, right, third] = args.bind(|arg| {
            self.collect(arg, index, functions, recipe, depth + 1)
        })?;
        match op {
            Operation::Direct(bits) => recipe.push(bits, [left, right]),
            Operation::Call(id) => {
                let callee = functions.get(id)?.byte_op.as_deref()?;
                let mut results = [left; MAX_STEPS];
                let remap = |arg, results: &[Operand; MAX_STEPS]| match arg {
                    Operand::First => left,
                    Operand::Second => right,
                    Operand::Key => third,
                    Operand::Literal(_) => arg,
                    Operand::Result(j) => results[usize::from(j)],
                };
                for (i, &(bits, args)) in callee.steps[..callee.len].iter().enumerate() {
                    let inputs = args.map(|arg| remap(arg, &results));
                    results[i] = recipe.push(bits, inputs)?;
                }
                Some(remap(callee.output, &results))
            }
        }
    }
}

struct Kernel<'a> {
    index: u32,
    visible: u32,
    end: &'a Expr,
    dst: &'a Expr,
    cell: u32,
    saved: Option<u32>,
    bindings: [Option<(u32, Operand)>; MAX_STEPS],
    source: Option<&'a Expr>,
    other: Option<&'a Expr>,
    key: Option<&'a Expr>,
    op: Option<Recipe>,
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
    let (prefix, saved, expr) = match prefix {
        [rest @ .., Stmt::Set(id, e)] if root(rhs) == Some(*id) => (rest, Some(*id), e),
        _ => (prefix, None, rhs),
    };
    let mut sources = Sources::default();
    let (source, other, key, op) = if !prefix.is_empty() || operation(expr).is_some() {
        let mut recipe = Recipe::empty();
        if prefix.len() > MAX_STEPS {
            return None;
        }
        for (i, stmt) in prefix.iter().enumerate() {
            let Stmt::Set(id, init) = stmt else { return None };
            if [visible, index, *cell].contains(id) || Some(*id) == saved
                || sources.bindings.iter().flatten().any(|(bound, _)| bound == id)
            {
                return None;
            }
            let value = sources.collect(init, visible, functions, &mut recipe, 0)?;
            sources.bindings[i] = Some((*id, value));
        }
        let output = sources.collect(expr, visible, functions, &mut recipe, 0)?;
        recipe.output = output;
        if !zip && (sources.other.is_some() || recipe.steps[..recipe.len].iter().any(|(bits, _)|
            matches!(bits, Bits::WrapAdd | Bits::WrapSub | Bits::WrapMul)))
        {
            return None;
        }
        (sources.first, sources.other, sources.key, Some(recipe))
    } else if let Logical::SliceIndex(src, pos, _) = &expr.kind {
        if !zip || expr.ty != byte || root(pos)? != visible {
            return None;
        }
        (Some(src.as_ref()), None, None, None)
    } else {
        (None, None, Some(expr), None)
    };
    let stable = |id| id != visible && id != index && id != *cell && Some(id) != saved
        && !sources.bindings.iter().flatten().any(|&(bound, _)| bound == id);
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
        bindings: sources.bindings,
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
        let mut bindings = [None; MAX_STEPS];
        for (slot, &(id, value)) in bindings.iter_mut().zip(k.bindings.iter().flatten()) {
            let Some(var) = scalar(id) else { return Ok(false) };
            *slot = Some((var, value));
        }
        for e in [Some(k.dst), k.source, k.other].into_iter().flatten() {
            let id = root(e).unwrap();
            if (id < 64 && self.loops.short_slices & (1 << id) != 0)
                || !matches!(self.locals[id as usize], Local::Words(..))
                || self.element_stride(e.ty)? != 1
            {
                return Ok(false);
            }
        }
        let extra = k.op.map_or(0, |op| op.len.saturating_sub(1) * 16)
            + k.bindings.iter().flatten().count() * 2;
        if self.loops.growth + extra + 80 + 32 * usize::from(k.other.is_some()) > self.loops.available {
            self.loops.map_limits += 1;
            return Ok(false);
        }
        self.loops.growth += extra;
        self.loops.map_extra += extra;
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
        if k.other.is_some() {
            self.loops.zipped += 1;
            self.loops.growth += 32;
        } else if k.op.is_none() && k.key.is_none() {
            self.loops.copied += 1;
        }
        let key = if let Some(key) = k.key {
            let word = self.one(key)?;
            Some(self.fb.ins().ireduce(I8, word))
        } else {
            None
        };
        // Without source streams every input is a stable byte or literal.
        // Evaluate total operations once, but commit locals only inside run.
        let mut locals = [None; MAX_STEPS];
        let (prepared, fill) = if k.source.is_none() {
            let byte = match k.op {
                Some(recipe) => recipe.fill(self, key, &bindings, &mut locals),
                None => key.expect("scalar fill"),
            };
            (None, Some(self.fb.ins().splat(I8X16, byte)))
        } else {
            let vector = key.map(|byte| self.fb.ins().splat(I8X16, byte));
            (k.op.map(|recipe| recipe.prepare(self, vector)), None)
        };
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
        let result = if let Some(map) = prepared {
            let bytes = load(bases[0]);
            let other = k.other.map(|_| {
                if bases[0] == bases[1] { bytes } else { load(bases[1]) }
            });
            map.emit(self, bytes, other, &bindings)
        } else {
            fill.unwrap_or_else(|| load(bases[0]))
        };
        self.fb.ins().store(MemFlagsData::new(), result, target, 0);
        let last = self.fb.ins().iadd_imm_s(target, 15);
        self.fb.def_var(cell, last);
        for (var, value) in locals.into_iter().flatten() {
            self.fb.def_var(var, value);
        }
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

pub(super) struct Transform<'a> {
    pub(super) other: Option<&'a Expr>,
    recipe: Recipe,
    key: Option<&'a Expr>,
}

pub(super) struct Prepared {
    recipe: Recipe,
    key: Option<Value>,
    constants: [[Option<Value>; 2]; MAX_STEPS],
    output_literal: Option<Value>,
}

impl<'a> Transform<'a> {
    // The iterator adapter has already established the input extent.
    // Bind both the yielded value and its accepted copy to that load.
    // Reject any additional access, including an unused argument.
    pub(super) fn yielded(
        expr: &'a Expr, item: u32, accepted: u32, functions: &[Function], zip: bool,
    ) -> Option<Self> {
        let mut sources = Sources::default();
        sources.bindings[0] = Some((item, Operand::First));
        sources.bindings[1] = Some((accepted, Operand::First));
        let recipe = sources.transform(expr, item, functions, zip)?;
        if sources.first.is_some() {
            return None;
        }
        Some(Self { recipe, key: sources.key, other: None })
    }

    // Keep both read extents even when a helper ignores an argument.
    pub(super) fn analyze(
        expr: &'a Expr, index: u32, functions: &[Function], zip: bool,
    ) -> Option<(&'a Expr, Self)> {
        let mut sources = Sources::default();
        let recipe = sources.transform(expr, index, functions, zip)?;
        Some((sources.first?, Self { recipe, key: sources.key, other: sources.other }))
    }

    pub(super) fn producer(self, key: Option<(u32, u32)>) -> Option<(Recipe, Option<u32>)> {
        if self.other.is_some() {
            return None;
        }
        let capture = match (self.key, key) {
            (None, None) => None,
            (Some(e), Some((id, field))) if root(e) == Some(id) => Some(field),
            _ => return None,
        };
        Some((self.recipe, capture))
    }

    pub(super) fn cost(&self) -> usize {
        self.recipe.cost() + 16 * usize::from(self.other.is_some())
    }

    pub(super) fn stable(&self, b: &Body<'_, '_>, changed: &[u32]) -> bool {
        self.key.is_none_or(|e| root(e).is_some_and(|id| !changed.contains(&id)
            && matches!(b.locals[id as usize], Local::Scalar(_, I64))))
    }

    pub(super) fn prepare(self, b: &mut Body<'_, '_>) -> Result<Prepared> {
        let key = if let Some(e) = self.key {
            let word = b.one(e)?;
            let byte = b.fb.ins().ireduce(I8, word);
            Some(b.fb.ins().splat(I8X16, byte))
        } else {
            None
        };
        Ok(self.recipe.prepare(b, key))
    }
}

impl Recipe {
    // The same bounded recipe as a lane map, evaluated at scalar byte
    // width. The collector admits only total operations modulo 256.
    fn fill(
        self,
        b: &mut Body<'_, '_>,
        key: Option<Value>,
        bindings: &[Option<(cranelift_frontend::Variable, Operand)>],
        locals: &mut [Option<(cranelift_frontend::Variable, Value)>],
    ) -> Value {
        let mut results = [None; MAX_STEPS];
        let resolve = |b: &mut Body<'_, '_>, operand, results: &[Option<Value>; MAX_STEPS]| match operand {
            Operand::Literal(n) => b.fb.ins().iconst(I8, i64::from(n)),
            Operand::Key => key.expect("invariant byte"),
            Operand::Result(i) => results[usize::from(i)].expect("earlier step"),
            Operand::First | Operand::Second => unreachable!("fill has no input streams"),
        };
        for (step, &(op, inputs)) in self.steps[..self.len].iter().enumerate() {
            let [x, y] = inputs.map(|arg| resolve(b, arg, &results));
            results[step] = Some(match op {
                Bits::WrapAdd => b.fb.ins().iadd(x, y),
                Bits::WrapSub => b.fb.ins().isub(x, y),
                Bits::WrapMul => b.fb.ins().imul(x, y),
                Bits::Xor => b.fb.ins().bxor(x, y),
                Bits::And => b.fb.ins().band(x, y),
                Bits::Or => b.fb.ins().bor(x, y),
                _ => unreachable!(),
            });
        }
        for (slot, &(var, operand)) in locals.iter_mut().zip(bindings.iter().flatten()) {
            let byte = resolve(b, operand, &results);
            *slot = Some((var, b.fb.ins().uextend(I64, byte)));
        }
        resolve(b, self.output, &results)
    }

    pub(super) fn cost(&self) -> usize {
        8 + 16 * self.len
    }

    pub(super) fn prepare(self, b: &mut Body<'_, '_>, key: Option<Value>) -> Prepared {
        let mut literal = |operand| match operand {
            Operand::Literal(n) => {
                let byte = b.fb.ins().iconst(I8, i64::from(n));
                Some(b.fb.ins().splat(I8X16, byte))
            }
            _ => None,
        };
        let mut constants = [[None; 2]; MAX_STEPS];
        for (slot, (_, inputs)) in constants.iter_mut().zip(&self.steps[..self.len]) {
            *slot = inputs.map(&mut literal);
        }
        Prepared { recipe: self, key, constants, output_literal: literal(self.output) }
    }
}

impl Prepared {
    pub(super) fn transform(self, b: &mut Body<'_, '_>, bytes: Value, other: Option<Value>) -> Value {
        self.emit(b, bytes, other, &[])
    }

    fn emit(
        self, b: &mut Body<'_, '_>, bytes: Value, other: Option<Value>,
        bindings: &[Option<(cranelift_frontend::Variable, Operand)>],
    ) -> Value {
        let Self { recipe, key, constants, output_literal } = self;
        let resolve = |operand, results: &[Value; MAX_STEPS], literal: Option<Value>| {
            match operand {
                Operand::First => bytes,
                Operand::Second => other.expect("second source"),
                Operand::Key => key.expect("invariant key"),
                Operand::Result(i) => results[usize::from(i)],
                Operand::Literal(_) => literal.expect("prepared literal"),
            }
        };
        let mut results = [bytes; MAX_STEPS];
        for (step, &(op, inputs)) in recipe.steps[..recipe.len].iter().enumerate() {
            let [bytes, key] = [0, 1].map(|i| resolve(inputs[i], &results, constants[step][i]));
            results[step] = match op {
                Bits::WrapAdd => b.fb.ins().iadd(bytes, key),
                Bits::WrapSub => b.fb.ins().isub(bytes, key),
                Bits::WrapMul => b.byte_product(bytes, key),
                Bits::Xor => b.fb.ins().bxor(bytes, key),
                Bits::And => b.fb.ins().band(bytes, key),
                Bits::Or => b.fb.ins().bor(bytes, key),
                _ => unreachable!(),
            };
        }
        // Restore every local at the last completed scalar iteration.
        // SSA cleanup removes dead lanes when a binding stays local.
        for &(var, operand) in bindings.iter().flatten() {
            let wide = if let Operand::Literal(n) = operand {
                b.fb.ins().iconst(I64, i64::from(n))
            } else {
                let vector = resolve(operand, &results, None);
                let lane = b.fb.ins().extractlane(vector, 15);
                b.fb.ins().uextend(I64, lane)
            };
            b.fb.def_var(var, wide);
        }
        resolve(recipe.output, &results, output_literal)
    }
}
