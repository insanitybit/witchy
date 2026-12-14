//! Unit-stride byte stores. Recover the ephemeral cell loan and preserve
//! every defined scalar on exit, including a rebound cell pointer.
use super::*;
use cranelift_codegen::ir::Value;
use crate::compiler::{
    instances::Plan,
    logical_body::{Bits, Reach},
    native::Function,
};

mod mirror;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operand {
    Formal(u8),
    First,
    Second,
    // A loop-invariant scalar is independent of the two source streams.
    Key,
    Extra,
    Literal(u8),
    Result(u8),
}

// Formal positions are independent of physical streams. A helper may
// reorder or repeat inputs and receive constants alongside the lane data.
const MAX_ARGS: usize = 8;
const MAX_STEPS: usize = 4;

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Binary(Bits),
    Mask(IntCC),
    Table(u32),
    // Index of an earlier mask. Both arms are total byte expressions.
    Select(u8),
}

// Steps are topologically ordered. A result index always references
// a completed earlier step, even when a wrapper repeats a computed input.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::compiler::native) struct Recipe {
    steps: [(Step, [Operand; 2]); MAX_STEPS],
    len: usize,
    output: Operand,
}

struct Helpers<'a> {
    plan: &'a Plan,
    predicates: Option<&'a [Function]>,
}

impl Recipe {
    fn empty() -> Self {
        Self { steps: [(Step::Binary(Bits::Or), [Operand::First; 2]); MAX_STEPS], len: 0, output: Operand::First }
    }

    fn push(&mut self, bits: Step, inputs: [Operand; 2]) -> Option<Operand> {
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
        &mut self, helpers: &Helpers<'_>, id: usize, inputs: &[Operand], fuel: &mut usize, depth: usize,
    ) -> Option<Operand> {
        *fuel = fuel.checked_sub(1)?;
        if depth >= 8 {
            return None;
        }
        let byte = Ty::Unsigned(Scalar::U8);
        let f = &helpers.plan.instances.get(id)?.function;
        if f.result != byte || !(1..=inputs.len()).contains(&f.params.len())
            || !f.params.iter().all(|&ty| ty == byte)
            || f.suspends || f.contract.is_some() || !f.addressed.is_empty()
        {
            return None;
        }
        let (prefix, tail) = match body(&f.body) {
            [prefix @ .., branch @ Stmt::If(..), fallback @ Stmt::Return(..)] =>
                (prefix, (branch, Some(fallback))),
            [prefix @ .., last] => (prefix, (last, None)),
            [] => return None,
        };
        if prefix.len() > MAX_STEPS {
            return None;
        }
        let mut bindings = [None; MAX_STEPS + MAX_ARGS];
        for (slot, &input) in bindings[..f.params.len()].iter_mut().zip(inputs) {
            *slot = Some(input);
        }
        // Even unused initializers must be total before replacing the call.
        for stmt in prefix {
            *fuel = fuel.checked_sub(1)?;
            let Stmt::Set(local, init) = stmt else { return None };
            let value = self.expr(helpers, init, &bindings, fuel, depth)?;
            if bindings.get_mut(*local as usize)?.replace(value).is_some() {
                return None;
            }
        }
        let returned = |recipe: &mut Self, stmt: &Stmt, fuel: &mut usize| {
            let Stmt::Return(expr, drops, _) = stmt else { return None };
            if !drops.is_empty() { return None; }
            recipe.expr(helpers, expr, &bindings, fuel, depth)
        };
        let (last, fallback) = tail;
        let Stmt::If(test, yes, no) = last else { return returned(self, last, fuel) };
        let [taken] = body(yes) else { return None };
        let skipped = match (body(no), fallback) {
            ([], Some(stmt)) | ([stmt], None) => stmt,
            _ => return None,
        };
        let (cc, x, y) = match &test.kind {
            Logical::Binary(_, op, left, right) if super::relation(op).is_some() => (
                super::relation(op)?,
                self.expr(helpers, left, &bindings, fuel, depth)?,
                self.expr(helpers, right, &bindings, fuel, depth)?,
            ),
            _ => super::condition::pair(helpers.predicates?, test, |e| {
                self.expr(helpers, e, &bindings, fuel, depth)
            })?,
        };
        let Operand::Result(mask) = self.push(Step::Mask(cc), [x, y])? else { return None };
        // Speculation is limited to the same total operations as straight-line
        // recipes. A failure, effect or unsupported arm rejects the entire call.
        let a = returned(self, taken, fuel)?;
        let b = returned(self, skipped, fuel)?;
        self.push(Step::Select(mask), [a, b])
    }

    fn expr(
        &mut self, helpers: &Helpers<'_>, e: &Expr, params: &[Option<Operand>], fuel: &mut usize, depth: usize,
    ) -> Option<Operand> {
        *fuel = fuel.checked_sub(1)?;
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
        let values = args.bind(|arg| self.expr(helpers, arg, params, fuel, depth + 1))?;
        match op {
            Operation::Direct(bits) => self.push(Step::Binary(bits), [values[0], values[1]]),
            Operation::Call(id) => self.helper(helpers, id, &values[..args.len], fuel, depth + 1),
        }
    }
}

pub(in crate::compiler::native) fn summarize(
    plan: &Plan, functions: &mut [Function], mut fuel: usize, conditions: bool,
) {
    let formals: [_; MAX_ARGS] = std::array::from_fn(|i| Operand::Formal(i as u8));
    for i in 0..functions.len() {
        if fuel == 0 {
            return;
        }
        let mut recipe = Recipe::empty();
        let helpers = Helpers { plan, predicates: conditions.then_some(&*functions) };
        if let Some(output) = recipe.helper(&helpers, i, &formals, &mut fuel, 0) {
            recipe.output = output;
            functions[i].byte_op = Some(Box::new(recipe));
        }
    }
}

enum Operation {
    Direct(Bits),
    Call(usize),
}

struct Arguments<'a> {
    args: [&'a Expr; MAX_ARGS],
    len: usize,
}

impl<'a> Arguments<'a> {
    fn pair(a: &'a Expr, b: &'a Expr) -> Self {
        let mut args = [a; MAX_ARGS];
        args[1] = b;
        Self { args, len: 2 }
    }

    // Visit every actual exactly once, even when the callee ignores it.
    fn bind(&self, mut visit: impl FnMut(&'a Expr) -> Option<Operand>) -> Option<[Operand; MAX_ARGS]> {
        let mut values = [Operand::First; MAX_ARGS];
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
    if args.is_empty() || args.len() > MAX_ARGS
        || matches!(op, Operation::Direct(_)) && args.len() != 2
    {
        return None;
    }
    let mut actuals = [args.first()?; MAX_ARGS];
    for (slot, arg) in actuals.iter_mut().zip(args) {
        *slot = arg;
    }
    Some((op, Arguments { args: actuals, len: args.len() }))
}

// Bind direct and helper-derived operations to the same two physical
// lane inputs. All evaluated accesses, including unused actuals, enter
// the extent and overlap plan before a recipe can be selected.
#[derive(Default)]
struct Sources<'a> {
    visits: usize,
    bindings: [Option<(u32, Operand)>; MAX_STEPS],
    first: Option<&'a Expr>,
    other: Option<&'a Expr>,
    key: Option<&'a Expr>,
    extra: Option<&'a Expr>,
}

impl<'a> Sources<'a> {
    fn transform(
        &mut self, expr: &'a Expr, index: u32, functions: &[Function], zip: bool,
    ) -> Option<Recipe> {
        let mut recipe = Recipe::empty();
        let output = self.collect(expr, index, functions, &mut recipe, 0)?;
        recipe.output = output;
        if !zip && (self.extra.is_some() || self.other.is_some() || recipe.steps[..recipe.len].iter().any(|(bits, _)|
            matches!(bits, Step::Binary(Bits::WrapAdd | Bits::WrapSub | Bits::WrapMul))))
        {
            return None;
        }
        Some(recipe)
    }

    // Merge one branch-local update into an existing per-iteration binding.
    // Read both arms against the incoming environment. Every source load
    // joins the extent and overlap checks, even if only one arm uses it.
    fn update(
        &mut self, stmt: &'a Stmt, index: u32, functions: &[Function], recipe: &mut Recipe,
        guards: &mut super::condition::Bounds, end: &Expr,
    ) -> Option<()> {
        fn assignment(stmts: &[Stmt]) -> Option<(u32, &Expr)> {
            let [Stmt::StorePlace(_, p, None, rhs)] = body(stmts) else { return None };
            (!p.pointer && p.projections.is_empty() && p.ty == Ty::Unsigned(Scalar::U8))
                .then_some((p.root, rhs))
        }
        let Stmt::If(test, yes, no) = stmt else { return None };
        let test = guards.residual(test, index, end);
        let (id, taken) = assignment(yes)?;
        let slot = self.bindings.iter().position(|v| v.is_some_and(|(local, _)| local == id))?;
        let (cc, left, right) = super::condition::pair(functions, test, |expr| {
            self.collect(expr, index, functions, recipe, 0)
        })?;
        let Operand::Result(mask) = recipe.push(Step::Mask(cc), [left, right])? else { return None };
        let a = self.collect(taken, index, functions, recipe, 0)?;
        let b = if body(no).is_empty() {
            self.bindings[slot]?.1
        } else {
            let (other, skipped) = assignment(no)?;
            if other != id { return None; }
            self.collect(skipped, index, functions, recipe, 0)?
        };
        let merged = recipe.push(Step::Select(mask), [a, b])?;
        self.bindings[slot] = Some((id, merged));
        Some(())
    }

    fn collect(
        &mut self, expr: &'a Expr, index: u32, functions: &[Function],
        recipe: &mut Recipe, depth: usize,
    ) -> Option<Operand> {
        // Bound nested calls even when every actual is ignored.
        self.visits += 1;
        if self.visits > 64 || depth > MAX_STEPS || expr.ty != Ty::Unsigned(Scalar::U8) {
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
            if root(self.key.get_or_insert(expr)) == Some(id) {
                return Some(Operand::Key);
            }
            return (root(self.extra.get_or_insert(expr)) == Some(id)).then_some(Operand::Extra);
        }
        let (op, args) = operation(expr)?;
        let actuals = args.bind(|arg| {
            self.collect(arg, index, functions, recipe, depth + 1)
        })?;
        match op {
            Operation::Direct(bits) => recipe.push(Step::Binary(bits), [actuals[0], actuals[1]]),
            Operation::Call(id) => {
                let function = functions.get(id)?;
                if function.byte_op.is_none() && args.len == 1
                    && function.byte_table.as_ref().is_some_and(|t| t.vectorizable())
                {
                    return recipe.push(Step::Table(id as u32), [actuals[0]; 2]);
                }
                let callee = function.byte_op.as_deref()?;
                let mut results = [actuals[0]; MAX_STEPS];
                let remap = |arg, results: &[Operand; MAX_STEPS]| match arg {
                    Operand::Formal(i) => actuals[usize::from(i)],
                    Operand::First | Operand::Second | Operand::Key | Operand::Extra =>
                        unreachable!("physical source in helper summary"),
                    Operand::Literal(_) => arg,
                    Operand::Result(j) => results[usize::from(j)],
                };
                for (i, &(bits, args)) in callee.steps[..callee.len].iter().enumerate() {
                    let inputs = args.map(|arg| remap(arg, &results));
                    let step = match bits {
                        Step::Select(mask) => {
                            let Operand::Result(mapped) = results[usize::from(mask)] else { return None };
                            Step::Select(mapped)
                        }
                        other => other,
                    };
                    results[i] = recipe.push(step, inputs)?;
                }
                Some(remap(callee.output, &results))
            }
        }
    }
}

struct Kernel<'a> {
    guards: super::condition::Bounds,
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
    extra: Option<&'a Expr>,
    op: Option<Recipe>,
}

fn kernel<'a>(
    functions: &[Function],
    zip: bool,
    conditions: bool,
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
    let mut guards = super::condition::Bounds::default();
    let ops = if conditions { guards.reached(ops, visible, end) } else { ops };
    let [
        prefix @ ..,
        Stmt::Set(cell, addr),
        Stmt::StorePlace(_, p, None, rhs),
    ] = ops
    else {
        return None;
    };
    let Logical::SliceAt(dst, at, Reach::Trap(_)) = &addr.kind else {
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
            if conditions && matches!(stmt, Stmt::If(..)) {
                sources.update(stmt, visible, functions, &mut recipe, &mut guards, end)?;
                continue;
            }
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
        if !zip && (sources.extra.is_some() || sources.other.is_some() || recipe.steps[..recipe.len].iter().any(|(bits, _)|
            matches!(bits, Step::Binary(Bits::WrapAdd | Bits::WrapSub | Bits::WrapMul))))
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
    for key in [key, sources.extra].into_iter().flatten() {
        if key.ty != byte || (!matches!(key.kind, Logical::U64(_)) && !stable(root(key)?)) {
            return None;
        }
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
        guards,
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
        extra: sources.extra,
        op,
    })
}

impl Body<'_, '_> {
    pub(super) fn map_prefix(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        let Some(k) = kernel(
            self.functions, self.loops.zipmaps, self.loops.conditions, self.loops.canonical, test, stmts,
        ) else {
            return Ok(false);
        };
        let writes = [k.index, k.visible, k.cell].into_iter().chain(k.saved)
            .chain(k.bindings.iter().flatten().map(|&(id, _)| id));
        if !k.guards.valid(self, writes) {
            return Ok(false);
        }
        let scalar = |id: u32| match self.locals[id as usize] {
            Local::Scalar(v, I64) => Some(v),
            _ => None,
        };
        let (Some(index), Some(copy), Some(cell)) =
            (scalar(k.index), scalar(k.visible), scalar(k.cell))
        else {
            return Ok(false);
        };
        if [k.saved, k.key.and_then(root), k.extra.and_then(root), root(k.end)]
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
        if self.short_byte_range(index, k.end) {
            self.loops.scan_short += 1;
            return Ok(false);
        }
        let extra = 8 * usize::from(k.extra.is_some()) + k.op.map_or(0, |op| op.cost().saturating_sub(24))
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
        let keys = scalar_keys(self, [k.key, k.extra])?;
        let prepared = k.op.map(|recipe| recipe.prepare(self, keys));
        let fill = if prepared.is_none() {
            keys[0].map(|byte| self.fb.ins().splat(I8X16, byte))
        } else {
            None
        };
        let start = self.fb.use_var(index);
        let (ready, stop) = self.chunk_entry(start, end, 16);
        let go = self.fb.ins().band(safe, ready);
        let run = self.fb.create_block();
        let tail = self.fb.create_block();
        self.fb.ins().brif(go, run, &[], tail, &[]);
        self.switch_to(run);
        let at = self.fb.use_var(index);
        let target = self.fb.ins().iadd(dst, at);
        let mut load = |base| {
            let addr = self.fb.ins().iadd(base, at);
            self.fb.ins().load(I8X16, MemFlagsData::new(), addr, 0)
        };
        let result = if let Some(map) = prepared {
            let bytes = k.source.map(|_| load(bases[0]));
            let other = k.other.map(|_| {
                if bases[0] == bases[1] { bytes.expect("first stream") } else { load(bases[1]) }
            });
            map.emit(self, bytes, other, &bindings)
        } else {
            fill.unwrap_or_else(|| load(bases[0]))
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
        let more = self.another_chunk(next, end, 16, stop);
        self.fb.ins().brif(more, run, &[], tail, &[]);
        self.switch_to(tail);
        Ok(true)
    }
}

pub(super) struct Transform<'a> {
    pub(super) other: Option<&'a Expr>,
    recipe: Recipe,
    key: Option<&'a Expr>,
    extra: Option<&'a Expr>,
}

pub(super) struct Prepared {
    recipe: Recipe,
    keys: [Option<Value>; 2],
    constants: [[Option<Value>; 2]; MAX_STEPS],
    invariant: [Option<Value>; MAX_STEPS],
    output_literal: Option<Value>,
}

impl<'a> Transform<'a> {
    // The caller checks the primary slice and induction variable.
    // Include unused inputs because their extents can still fail.
    pub(super) fn same_inputs_and_steps(&self, rhs: &Self) -> bool {
        self.recipe == rhs.recipe
            && [self.other, self.key, self.extra].map(|e| e.and_then(root))
                == [rhs.other, rhs.key, rhs.extra].map(|e| e.and_then(root))
    }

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
        Some(Self { recipe, key: sources.key, extra: sources.extra, other: None })
    }

    // Keep both read extents even when a helper ignores an argument.
    pub(super) fn analyze(
        expr: &'a Expr, index: u32, functions: &[Function], zip: bool,
    ) -> Option<(&'a Expr, Self)> {
        let mut sources = Sources::default();
        let recipe = sources.transform(expr, index, functions, zip)?;
        Some((sources.first?, Self { recipe, key: sources.key, extra: sources.extra, other: sources.other }))
    }

    pub(super) fn producer(
        self, mut captures: [Option<(u32, u32)>; 2],
    ) -> Option<(Recipe, [Option<u32>; 2])> {
        if self.other.is_some() {
            return None;
        }
        // Capture layout and first use need not have the same order.
        // Consume each source binding exactly once by logical local ID.
        let mut fields = [None; 2];
        for (slot, key) in fields.iter_mut().zip([self.key, self.extra]) {
            if let Some(e) = key {
                let id = root(e)?;
                let entry = captures.iter_mut().find(|c| c.is_some_and(|(local, _)| local == id))?;
                *slot = Some(entry.take()?.1);
            }
        }
        captures.iter().all(Option::is_none).then_some((self.recipe, fields))
    }

    pub(super) fn cost(&self) -> usize {
        self.recipe.cost() + 8 * usize::from(self.extra.is_some()) + 16 * usize::from(self.other.is_some())
    }

    pub(super) fn stable(&self, b: &Body<'_, '_>, changed: &[u32]) -> bool {
        [self.key, self.extra].into_iter().flatten().all(|e| root(e).is_some_and(|id| !changed.contains(&id)
            && matches!(b.locals[id as usize], Local::Scalar(_, I64))))
    }

    pub(super) fn prepare(self, b: &mut Body<'_, '_>) -> Result<Prepared> {
        let keys = scalar_keys(b, [self.key, self.extra])?;
        Ok(self.recipe.prepare(b, keys))
    }
}

fn scalar_keys(b: &mut Body<'_, '_>, keys: [Option<&Expr>; 2]) -> Result<[Option<Value>; 2]> {
    let mut values = [None; 2];
    for (slot, key) in values.iter_mut().zip(keys) {
        if let Some(e) = key {
            let word = b.one(e)?;
            *slot = Some(b.fb.ins().ireduce(I8, word));
        }
    }
    Ok(values)
}

impl Recipe {
    pub(super) fn cost(&self) -> usize {
        let tables = self.steps[..self.len].iter().filter(|(op, _)| matches!(op, Step::Table(_))).count();
        8 + 16 * (self.len + tables)
    }

    pub(super) fn prepare(self, b: &mut Body<'_, '_>, keys: [Option<Value>; 2]) -> Prepared {
        // Evaluate total byte subexpressions before the loop. Dependence
        // follows the recipe DAG, so invariant steps may follow lane steps.
        // The original stream checks and scalar tail remain authoritative.
        let mut scalar = [None; MAX_STEPS];
        let mut invariant = [None; MAX_STEPS];
        let mut constants = [[None; 2]; MAX_STEPS];
        let literal = |b: &mut Body<'_, '_>, operand| match operand {
            Operand::Literal(n) => Some(b.fb.ins().iconst(I8, i64::from(n))),
            _ => None,
        };
        for (i, &(op, inputs)) in self.steps[..self.len].iter().enumerate() {
            let values = inputs.map(|arg| match arg {
                Operand::Key => keys[0],
                Operand::Extra => keys[1],
                Operand::Result(j) => scalar[usize::from(j)],
                _ => literal(b, arg),
            });
            if let [Some(x), Some(y)] = values
                && !matches!(op, Step::Table(_))
                && !matches!(op, Step::Select(mask) if scalar[usize::from(mask)].is_none())
            {
                let byte = match op {
                    Step::Mask(cc) => {
                        let bit = b.fb.ins().icmp(cc, x, y);
                        b.fb.ins().ineg(bit)
                    }
                    Step::Select(mask) => b.fb.ins().select(scalar[usize::from(mask)].unwrap(), x, y),
                    Step::Binary(Bits::WrapAdd) => b.fb.ins().iadd(x, y),
                    Step::Binary(Bits::WrapSub) => b.fb.ins().isub(x, y),
                    Step::Binary(Bits::WrapMul) => b.fb.ins().imul(x, y),
                    Step::Binary(Bits::Xor) => b.fb.ins().bxor(x, y),
                    Step::Binary(Bits::And) => b.fb.ins().band(x, y),
                    Step::Binary(Bits::Or) => b.fb.ins().bor(x, y),
                    _ => unreachable!(),
                };
                scalar[i] = Some(byte);
                invariant[i] = Some(b.fb.ins().splat(I8X16, byte));
            } else {
                for j in 0..2 {
                    if matches!(inputs[j], Operand::Literal(_)) {
                        constants[i][j] = values[j].map(|v| b.fb.ins().splat(I8X16, v));
                    }
                }
            }
        }
        let keys = keys.map(|key| key.map(|v| b.fb.ins().splat(I8X16, v)));
        let output_literal = literal(b, self.output).map(|v| b.fb.ins().splat(I8X16, v));
        Prepared { recipe: self, keys, constants, invariant, output_literal }
    }
}

impl Prepared {
    pub(super) fn transform(self, b: &mut Body<'_, '_>, bytes: Value, other: Option<Value>) -> Value {
        self.emit(b, Some(bytes), other, &[])
    }

    fn emit(
        self, b: &mut Body<'_, '_>, bytes: Option<Value>, other: Option<Value>,
        bindings: &[Option<(cranelift_frontend::Variable, Operand)>],
    ) -> Value {
        let Self { recipe, keys, constants, invariant, output_literal } = self;
        let resolve = |operand, results: &[Option<Value>; MAX_STEPS], literal: Option<Value>| {
            match operand {
                Operand::Formal(_) => unreachable!("unbound helper operand"),
                Operand::First => bytes.expect("first source"),
                Operand::Second => other.expect("second source"),
                Operand::Key => keys[0].expect("invariant key"),
                Operand::Extra => keys[1].expect("second invariant key"),
                Operand::Result(i) => results[usize::from(i)].expect("earlier step"),
                Operand::Literal(_) => literal.expect("prepared literal"),
            }
        };
        let mut results = invariant;
        for (step, &(op, inputs)) in recipe.steps[..recipe.len].iter().enumerate() {
            if results[step].is_some() { continue; }
            let [bytes, key] = [0, 1].map(|i| resolve(inputs[i], &results, constants[step][i]));
            results[step] = Some(match op {
                Step::Table(id) => b.functions[id as usize].byte_table.as_ref()
                    .expect("selected byte table").translate(&mut b.fb, bytes),
                Step::Mask(cc) => b.fb.ins().icmp(cc, bytes, key),
                Step::Select(mask) => b.fb.ins().bitselect(results[usize::from(mask)].unwrap(), bytes, key),
                Step::Binary(Bits::WrapAdd) => b.fb.ins().iadd(bytes, key),
                Step::Binary(Bits::WrapSub) => b.fb.ins().isub(bytes, key),
                Step::Binary(Bits::WrapMul) => b.byte_product(bytes, key),
                Step::Binary(Bits::Xor) => b.fb.ins().bxor(bytes, key),
                Step::Binary(Bits::And) => b.fb.ins().band(bytes, key),
                Step::Binary(Bits::Or) => b.fb.ins().bor(bytes, key),
                _ => unreachable!(),
            });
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
