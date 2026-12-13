//! Summarize a total predicate on two bytes by its truth values for
//! less, equal and greater. Validate every reachable operand.
//! A short-circuit edge can exclude an ordering before its right operand.
use super::{Binary, Expr, IntCC, Logical, Scalar, Stmt, Ty, body, root};
use crate::compiler::instances::Plan;

const BYTE: Ty = Ty::Unsigned(Scalar::U8);
const LT: u8 = 1;
const EQ: u8 = 2;
const GT: u8 = 4;
const ALL: u8 = LT | EQ | GT;

fn mask(cc: IntCC) -> Option<u8> {
    Some(match cc {
        IntCC::Equal => EQ,
        IntCC::NotEqual => LT | GT,
        IntCC::UnsignedLessThan => LT,
        IntCC::UnsignedLessThanOrEqual => LT | EQ,
        IntCC::UnsignedGreaterThan => GT,
        IntCC::UnsignedGreaterThanOrEqual => GT | EQ,
        _ => return None,
    })
}

fn relation(bits: u8) -> Option<IntCC> {
    use IntCC::*;
    [
        Equal,
        NotEqual,
        UnsignedLessThan,
        UnsignedLessThanOrEqual,
        UnsignedGreaterThan,
        UnsignedGreaterThanOrEqual,
    ]
    .into_iter()
    .find(|cc| mask(*cc) == Some(bits))
}

#[derive(Clone, Copy)]
enum Fact {
    // One bit per ordering. Set means the second byte, clear the first.
    Byte(u8),
    Widened(u8),
    ByteExtension,
    Test(u8),
    BooleanTable(u8),
}

impl Fact {
    fn test(self) -> Option<u8> {
        if let Fact::Test(bits) = self {
            Some(bits)
        } else {
            None
        }
    }
}

fn compare(bits: u8, a: u8, b: u8) -> u8 {
    // Compare the selected sources separately for each ordering.
    // Equal sources make the test depend only on whether it accepts EQ.
    let reversed = (bits & EQ) | ((bits & LT) << 2) | ((bits & GT) >> 2);
    let equal = if bits & EQ != 0 { ALL } else { 0 };
    (!a & b & bits) | (a & !b & reversed) | (!(a ^ b) & equal)
}

// Substitute both actuals, even when the result always picks one.
// A selected source is meaningful relative to the callee's ordering.
fn byte<'a>(
    e: &'a Expr,
    read: &mut impl FnMut(&'a Expr) -> Option<Fact>,
    target: &mut impl FnMut(usize) -> Option<Fact>,
    work: &mut SummaryFuel,
    depth: usize,
) -> Option<u8> {
    if depth == 0 || e.ty != BYTE {
        return None;
    }
    if let Logical::Call(call) = &e.kind
        && call.contract_site.is_none()
        && let [x, y] = call.args.as_slice()
        && let Some(Fact::Byte(select)) = target(call.instance? as usize)
    {
        work.charge()?;
        let a = byte(x, read, target, work, depth - 1)?;
        let b = byte(y, read, target, work, depth - 1)?;
        let second = compare(select, a, b);
        return Some((a & !second) | (b & second));
    }
    let Fact::Byte(bits) = read(e)? else { return None };
    Some(bits)
}

fn summary(f: &super::super::super::Function) -> Option<Fact> {
    if let Some(bits) = f.boolean_table {
        return Some(Fact::BooleanTable(bits));
    }
    if let Some(bits) = f.byte_choice {
        return Some(Fact::Byte(bits));
    }
    Some(Fact::Test(mask(f.predicate?)?))
}

// Only an exact unsigned byte conversion or a copy of a proven
// conversion preserves the three orderings. A U64 local by itself
// carries no range information.
fn widened<'a>(
    e: &'a Expr,
    read: &mut impl FnMut(&'a Expr) -> Option<Fact>,
    target: &mut impl FnMut(usize) -> Option<Fact>,
    work: &mut SummaryFuel,
    depth: usize,
) -> Option<u8> {
    work.charge()?;
    if depth == 0 || e.ty != Ty::U64 {
        return None;
    }
    match &e.kind {
        Logical::Widen(x) => byte(x, read, target, work, depth),
        Logical::Call(call) if call.contract_site.is_none() => {
            let [arg] = call.args.as_slice() else { return None };
            let Fact::ByteExtension = target(call.instance? as usize)? else { return None };
            byte(arg, read, target, work, depth - 1)
        }
        Logical::ReadPlace(_) => match read(e)? {
            Fact::Widened(bits) => Some(bits),
            _ => None,
        },
        _ => None,
    }
}

fn evaluate<'a>(
    e: &'a Expr,
    live: u8,
    read: &mut impl FnMut(&'a Expr) -> Option<Fact>,
    target: &mut impl FnMut(usize) -> Option<Fact>,
    work: &mut SummaryFuel,
    depth: usize,
) -> Option<u8> {
    work.charge()?;
    if depth == 0 || e.ty != Ty::Bool {
        return None;
    }
    // Results are meaningful only on incoming orderings.
    let (bits, x, y) = match &e.kind {
        Logical::Bool(v) => return Some(if *v { live } else { 0 }),
        Logical::ReadPlace(_) => return read(e)?.test(),
        Logical::Not(inner) => return Some(live & !evaluate(inner, live, read, target, work, depth - 1)?),
        Logical::Binary(_, op @ (Binary::And | Binary::Or), a, b) => {
            let left = live & evaluate(a, live, read, target, work, depth - 1)?;
            let and = matches!(op, Binary::And);
            let next = if and { left } else { live & !left };
            if next == 0 {
                return Some(left);
            }
            let right = next & evaluate(b, next, read, target, work, depth - 1)?;
            return Some(if and { right } else { left | right });
        }
        Logical::Binary(_, op, a, b) => {
            let bits = mask(super::relation(op)?)?;
            if a.ty == Ty::U64 && b.ty == Ty::U64 {
                let left = widened(a, read, target, work, depth)?;
                let right = widened(b, read, target, work, depth)?;
                return Some(compare(bits, left, right));
            }
            (bits, a.as_ref(), b.as_ref())
        }
        Logical::Call(call) if call.contract_site.is_none() => {
            let callee = target(call.instance? as usize)?;
            if let Fact::BooleanTable(table) = callee {
                // Call arguments are eager even when the table ignores a column.
                let (first, rest) = call.args.split_first()?;
                let a = evaluate(first, live, read, target, work, depth - 1)?;
                let b = match rest {
                    [] => 0,
                    [second] => evaluate(second, live, read, target, work, depth - 1)?,
                    _ => return None,
                };
                let mut result = 0;
                for (i, row) in [!a & !b, a & !b, !a & b, a & b].into_iter().enumerate() {
                    if table & (1 << i) != 0 {
                        result |= row;
                    }
                }
                return Some(result & live);
            }
            let [a, b] = call.args.as_slice() else {
                return None;
            };
            (callee.test()?, a, b)
        }
        _ => return None,
    };
    let a = byte(x, read, target, work, depth)?;
    let b = byte(y, read, target, work, depth)?;
    Some(compare(bits, a, b))
}

// Acyclic wrappers only. Resolve exact checked targets, without relying on
// traversal order or recursively expanding an entire call graph.
struct Summaries<'a> {
    plan: &'a Plan,
    functions: &'a [super::super::super::Function],
    compose: bool,
}

// Consuming the final unit is legal. Report exhaustion only when a
// further summary or operand visit was actually refused.
pub(super) struct SummaryFuel {
    left: usize,
    refused: bool,
}

impl SummaryFuel {
    fn new(left: usize) -> Self {
        Self { left, refused: false }
    }

    pub(super) fn bounded<T>(
        remaining: &mut usize, ceiling: usize, run: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Result<Option<T>, ()> {
        let limit = (*remaining).min(ceiling);
        let mut work = Self::new(limit);
        let result = run(&mut work);
        *remaining -= limit - work.left;
        if work.refused { Err(()) } else { Ok(result) }
    }

    fn charge(&mut self) -> Option<()> {
        if self.left == 0 {
            self.refused = true;
            return None;
        }
        self.left -= 1;
        Some(())
    }
}

fn summarize(ctx: &Summaries<'_>, i: usize, path: &mut Vec<usize>, fuel: &mut SummaryFuel) -> Option<Fact> {
    fuel.charge()?;
    if path.len() >= 8 || path.contains(&i) {
        return None;
    }
    let f = &ctx.plan.instances.get(i)?.function;
    use super::super::super::demand::Input;
    let specialized = |id: usize| ctx.functions[id].inputs.iter()
        .any(|input| matches!(input, Input::Constant(_)));
    // A constant in the enclosing path may remove a comparison operand
    // before inlining. Reuse the fold pass's total unary forwarding proof
    // while both typed arguments are still visible.
    if ctx.compose && f.params.as_slice() == [BYTE]
        && matches!(ctx.functions[i].widen, Some(super::fold::Widen::Byte))
        && path.iter().copied().any(specialized)
    {
        return Some(Fact::ByteExtension);
    }
    path.push(i);
    let result = interpret(f, &mut |id| summarize(ctx, id, path, fuel), &mut SummaryFuel::new(48));
    path.pop();
    // Resolve a constant-specialized callee at the point of use. Its
    // standalone summary may be scheduled after this wrapper. Read only
    // the fixed ABI and original typed body, never partially built facts.
    result.or_else(|| {
        if (!path.is_empty() && !ctx.compose) || !eligible(f) {
            return None;
        }
        // Swapped calls can keep both callee arguments dynamic while
        // the wrapper itself has lost an input. Either case needs the
        // original typed comparison. No value is assumed constant here.
        if !specialized(i) && !path.iter().copied().any(specialized) {
            return None;
        }
        Some(Fact::Test(mask(specialized_relation(ctx.plan, i, fuel)?)?))
    })
}

// Once a dependency has published a relation, interpret only this
// wrapper. Never recursively lower a callee or retain its CLIF values.
pub(in crate::compiler::native) fn revisit(
    source: &crate::compiler::logical_body::Function,
    functions: &[super::super::super::Function],
    remaining: &mut usize,
    mut lookup: impl FnMut(usize, bool),
) -> Result<Option<IntCC>, ()> {
    // Each step is charged before use. Publish only a completed
    // interpretation, even when the final visit consumes the last unit.
    SummaryFuel::bounded(remaining, 48, |work| {
        let mut used = false;
        let fact = interpret(source, &mut |id| {
            let fact = functions.get(id).and_then(summary);
            lookup(id, fact.is_some());
            let fact = fact?;
            used = true;
            Some(fact)
        }, work)?;
        if !used { return None; }
        relation(fact.test()?)
    })
}

fn interpret(
    f: &crate::compiler::logical_body::Function,
    target: &mut impl FnMut(usize) -> Option<Fact>,
    work: &mut SummaryFuel,
) -> Option<Fact> {
    let boolean = matches!(f.params.as_slice(), [Ty::Bool] | [Ty::Bool, Ty::Bool]);
    if (!boolean && f.params.as_slice() != [BYTE, BYTE])
        || (f.result != Ty::Bool && (boolean || f.result != BYTE))
        || f.contract.is_some()
        || f.suspends
        || !f.addressed.is_empty()
        || f.body.len() > 10
        || f.locals.len() > 12
        || f.locals.iter().any(|l| l.ty != Ty::Bool && (boolean || (l.ty != BYTE && l.ty != Ty::U64)))
    {
        return None;
    }
    let mut slots = [None; 12];
    let live = if boolean {
        // Row index = first + 2 * second. Unary functions repeat both rows.
        slots[0] = Some(Fact::Test(0b1010));
        if f.params.len() == 2 {
            slots[1] = Some(Fact::Test(0b1100));
        }
        0b1111
    } else {
        slots[0] = Some(Fact::Byte(0));
        slots[1] = Some(Fact::Byte(ALL));
        ALL
    };
    let mut accepted = 0;
    let pending = paths(
        &f.body, &mut slots, live, &mut accepted,
        target, work, 8,
    );
    if pending? != 0 {
        return None;
    }
    if boolean {
        return Some(Fact::BooleanTable(accepted));
    }
    Some(if f.result == BYTE { Fact::Byte(accepted) } else { Fact::Test(accepted) })
}

// Each bit denotes one byte ordering or Boolean input combination.
// A return consumes its incoming orderings. Only fallthrough bits
// reach the suffix. Branch-local definitions never escape their arm.
fn paths(
    stmts: &[Stmt],
    slots: &mut [Option<Fact>; 12],
    mut live: u8,
    accepted: &mut u8,
    target: &mut impl FnMut(usize) -> Option<Fact>,
    work: &mut SummaryFuel,
    depth: usize,
) -> Option<u8> {
    if depth == 0 {
        return None;
    }
    for stmt in body(stmts) {
        if live == 0 {
            break;
        }
        work.charge()?;
        let mut read = |e: &Expr| *slots.get(root(e)? as usize)?;
        let mut test = |e: &Expr| match e.kind {
            Logical::Bool(v) => Some(if v { live } else { 0 }),
            _ => evaluate(e, live, &mut read, target, work, 10),
        };
        match stmt {
            Stmt::Set(id, e) => {
                let fact = if e.ty == BYTE {
                    Fact::Byte(byte(e, &mut read, target, work, 10)?)
                } else if e.ty == Ty::U64 {
                    Fact::Widened(widened(e, &mut read, target, work, 10)?)
                } else {
                    Fact::Test(test(e)?)
                };
                if slots.get_mut(*id as usize)?.replace(fact).is_some() {
                    return None;
                }
            }
            Stmt::StorePlace(_, p, None, e)
                if !p.pointer && p.projections.is_empty() && p.ty == BYTE =>
            {
                let bits = byte(e, &mut read, target, work, 10)?;
                let slot = slots.get_mut(p.root as usize)?;
                let Some(Fact::Byte(_)) = slot else { return None };
                *slot = Some(Fact::Byte(bits));
            }
            Stmt::StorePlace(_, p, None, e)
                if !p.pointer && p.projections.is_empty() && p.ty == Ty::Bool =>
            {
                let bits = test(e)?;
                let slot = slots.get_mut(p.root as usize)?;
                (*slot)?.test()?;
                *slot = Some(Fact::Test(bits));
            }
            Stmt::Return(e, drops, _) if drops.is_empty() => {
                let bits = if e.ty == BYTE {
                    byte(e, &mut read, target, work, 10)?
                } else {
                    test(e)?
                };
                *accepted |= live & bits;
                return Some(0);
            }
            Stmt::If(e, yes, no) => {
                let bits = test(e)?;
                let mut left = *slots;
                let mut right = *slots;
                let taken = paths(yes, &mut left, live & bits, accepted, target, work, depth - 1)?;
                let skipped = paths(no, &mut right, live & !bits, accepted, target, work, depth - 1)?;
                // A local assigned on one arm keeps its incoming value
                // on the other. Exclude returned and impossible orderings.
                // Only bindings present before the split survive the join.
                for (i, slot) in slots.iter_mut().enumerate() {
                    match (slot, left[i], right[i]) {
                        (None, _, _) => {}
                        (Some(Fact::Test(value)), Some(Fact::Test(a)), Some(Fact::Test(b)))
                        | (Some(Fact::Widened(value)), Some(Fact::Widened(a)), Some(Fact::Widened(b)))
                        | (Some(Fact::Byte(value)), Some(Fact::Byte(a)), Some(Fact::Byte(b))) => {
                            *value = (taken & a) | (skipped & b);
                        }
                        _ => return None,
                    }
                }
                live = taken | skipped;
            }
            _ => return None,
        }
    }
    Some(live)
}

// Seed the same ordering analysis with the item and a single immutable
// byte copied from the environment. No fact represents the environment
// itself, so a second field or another use of the receiver fails closed.
fn captured(ctx: &Summaries<'_>, i: usize, path: &mut Vec<usize>, fuel: &mut SummaryFuel) -> Option<(IntCC, u32)> {
    use crate::compiler::{logical_body::Pointee, logical_place::Projection};
    fuel.charge()?;
    let f = &ctx.plan.instances[i].function;
    if !matches!(f.params.as_slice(), [Ty::Borrow {
        mutable: false, pointee: Pointee::Aggregate(_),
    }, BYTE]) || f.result != Ty::Bool || f.contract.is_some() || f.suspends
        || !f.addressed.is_empty() || f.body.len() > 10 || f.locals.len() > 12
        || f.locals.iter().skip(1).any(|l| l.ty != BYTE && l.ty != Ty::Bool && l.ty != Ty::U64)
    {
        return None;
    }
    let [Stmt::Set(id, read), rest @ ..] = f.body.as_slice() else { return None };
    let Logical::ReadPlace(p) = &read.kind else { return None };
    let [Projection::Field { ordinal }] = p.projections.as_slice() else { return None };
    if *id < 2 || p.root != 0 || !p.pointer || p.mutable || read.ty != BYTE {
        return None;
    }
    let mut slots = [None; 12];
    slots[1] = Some(Fact::Byte(0));
    *slots.get_mut(*id as usize)? = Some(Fact::Byte(ALL));
    let mut accepted = 0;
    path.push(i);
    let pending = paths(rest, &mut slots, ALL, &mut accepted,
        &mut |id| summarize(ctx, id, path, fuel), &mut SummaryFuel::new(48), 8);
    path.pop();
    if pending? != 0 {
        return None;
    }
    Some((relation(accepted)?, *ordinal))
}

// A private constant erases a formal from CLIF. Recover the original
// relation only from typed operands, never by matching an equal literal.
fn widened_operand(plan: &Plan, e: &Expr, fuel: &mut SummaryFuel, depth: usize) -> Option<u32> {
    fuel.charge()?;
    if depth == 0 || e.ty != Ty::U64 {
        return None;
    }
    match &e.kind {
        Logical::Widen(x) if x.ty == BYTE => root(x),
        Logical::Call(call) if call.contract_site.is_none() => {
            let [arg] = call.args.as_slice() else { return None };
            let f = &plan.instances.get(call.instance? as usize)?.function;
            if f.params.as_slice() != [BYTE] || f.result != Ty::U64 || f.contract.is_some()
                || f.suspends || !f.addressed.is_empty() || arg.ty != BYTE
            {
                return None;
            }
            let [Stmt::Return(value, drops, _)] = f.body.as_slice() else { return None };
            if !drops.is_empty() || widened_operand(plan, value, fuel, depth - 1)? != 0 {
                return None;
            }
            root(arg)
        }
        _ => None,
    }
}

fn specialized_relation(plan: &Plan, i: usize, fuel: &mut SummaryFuel) -> Option<IntCC> {
    use cranelift_codegen::ir::condcodes::CondCode;
    let f = &plan.instances[i].function;
    if !eligible(f) || f.suspends || !f.addressed.is_empty() {
        return None;
    }
    let [Stmt::Return(e, drops, _)] = f.body.as_slice() else { return None };
    if !drops.is_empty() {
        return None;
    }
    let Logical::Binary(_, op, a, b) = &e.kind else { return None };
    let cc = super::relation(op)?;
    mask(cc)?;
    match (widened_operand(plan, a, fuel, 8)?, widened_operand(plan, b, fuel, 8)?) {
        (0, 1) => Some(cc),
        (1, 0) => Some(cc.swap_args()),
        _ => None,
    }
}

pub(in crate::compiler::native) fn extend(
    plan: &Plan,
    functions: &mut [super::super::super::Function],
    captures: bool,
    compose: bool,
    mut remaining: usize,
    measure: bool,
    mut record: impl FnMut(usize, &'static str, usize, usize, u128) -> super::super::super::Result<()>,
) -> super::super::super::Result<usize> {
    let mut path = Vec::new();
    for i in 0..functions.len() {
        let func = &functions[i];
        if remaining == 0 && !measure {
            break;
        }
        let f = &plan.instances[i].function;
        let plain = matches!(f.params.as_slice(), [BYTE, BYTE] | [Ty::Bool] | [Ty::Bool, Ty::Bool]);
        if plain {
            if func.predicate.is_some() {
                continue;
            }
        } else if !captures || func.captured_predicate.is_some()
            || !matches!(f.params.as_slice(), [Ty::Borrow { mutable: false, .. }, BYTE])
        {
            continue;
        }
        if remaining == 0 {
            record(i, "budget", 0, 0, 0)?;
            continue;
        }
        let start = measure.then(std::time::Instant::now);
        path.clear();
        let limit = remaining.min(16);
        let mut fuel = SummaryFuel::new(limit);
        let ctx = Summaries { plan, functions, compose };
        if plain {
            match summarize(&ctx, i, &mut path, &mut fuel) {
                Some(Fact::BooleanTable(bits)) => functions[i].boolean_table = Some(bits),
                Some(Fact::Byte(bits)) => functions[i].byte_choice = Some(bits),
                Some(Fact::Test(bits)) => functions[i].predicate = relation(bits),
                Some(Fact::Widened(_) | Fact::ByteExtension) | None => {}
            }
        } else {
            functions[i].captured_predicate = captured(&ctx, i, &mut path, &mut fuel);
        }
        let func = &functions[i];
        let visits = limit - fuel.left;
        remaining -= visits;
        if let Some(start) = start {
            let kind = if plain {
                if func.boolean_table.is_some() { "boolean" }
                else if func.byte_choice.is_some() { "selector" }
                else if func.predicate.is_some() { "relation" }
                else { "unsupported" }
            } else if func.captured_predicate.is_some() { "capture" }
            else { "unsupported" };
            let kind = if kind == "unsupported" && fuel.refused { "budget" } else { kind };
            record(i, kind, visits, remaining, start.elapsed().as_nanos())?;
        }
    }
    Ok(remaining)
}

// After private inlining a wrapper may reduce to a comparison even when
// its logical operations were outside the source summary language. Require
// the entire executable body, including the exact return and argument ABI.
// Publish only an order relation, never a CLIF value from this context.
pub(in crate::compiler::native) fn lowered(
    f: &cranelift_codegen::ir::Function,
) -> Result<IntCC, &'static str> {
    use cranelift_codegen::ir::{InstructionData as Data, Opcode, types::I64};
    use cranelift_codegen::ir::condcodes::CondCode;
    let block = f.layout.entry_block().ok_or("entry")?;
    if f.layout.next_block(block).is_some() {
        return Err("blocks");
    }
    let d = &f.dfg;
    let &[left, right] = d.block_params(block) else { return Err("arity") };
    if d.value_type(left) != I64 || d.value_type(right) != I64 {
        return Err("input-width");
    }
    // A direct return from each arm can become select(test, 1, 0)
    // after linear merging. Constants can precede the comparison through
    // value numbering. Ignore only total integer constants in the stream.
    let mut insts = f.layout.block_insts(block).filter(|&i| d.insts[i].opcode() != Opcode::Iconst);
    let cmp = insts.next().ok_or("comparison")?;
    let extend = insts.next().ok_or("extension")?;
    let Data::IntCompare { mut cond, args: [a, b], .. } = d.insts[cmp] else { return Err("comparison") };
    let Data::Unary { opcode: Opcode::Uextend, arg } = d.insts[extend] else { return Err("extension") };
    if d.resolve_aliases(arg) != d.first_result(cmp) {
        return Err("extension-input");
    }
    let mut value = d.first_result(extend);
    let mut ret = insts.next().ok_or("return")?;
    if let Data::Ternary { opcode: Opcode::Select, args: [test, yes, no] } = d.insts[ret] {
        if d.resolve_aliases(test) != value {
            return Err("select-test");
        }
        let literal = |v| {
            let i = d.value_def(d.resolve_aliases(v)).inst()?;
            let Data::UnaryImm { opcode: Opcode::Iconst, imm } = d.insts[i] else { return None };
            Some(imm.bits())
        };
        match (literal(yes).ok_or("select-arms")?, literal(no).ok_or("select-arms")?) {
            (1, 0) => {}
            (0, 1) => cond = cond.complement(),
            _ => return Err("select-arms"),
        }
        value = d.first_result(ret);
        ret = insts.next().ok_or("return")?;
    }
    let &[result] = d.inst_args(ret) else { return Err("return-arity") };
    if insts.next().is_some() || d.insts[ret].opcode() != Opcode::Return
        || d.resolve_aliases(result) != value || d.value_type(result) != I64
    {
        return Err("return");
    }
    let inputs = [d.resolve_aliases(a), d.resolve_aliases(b)];
    let order = if inputs == [left, right] { cond }
        else if inputs == [right, left] { cond.swap_args() }
        else { return Err("operands") };
    mask(order).ok_or("relation")?;
    Ok(order)
}

pub(in crate::compiler::native) fn eligible(f: &crate::compiler::logical_body::Function) -> bool {
    f.params.as_slice() == [BYTE, BYTE] && f.result == Ty::Bool && f.contract.is_none()
}

// Normalize a total predicate over at most two symbolic byte values.
// The caller validates each reachable byte expression and supplies its
// identity after substitution, so reordered and repeated operands agree.
pub(super) fn pair<'a, T: Copy + Eq>(
    functions: &[super::super::super::Function],
    check: &'a Expr,
    operand: impl FnMut(&'a Expr) -> Option<T>,
) -> Option<(IntCC, T, T)> {
    pair_with_fuel(functions, check, operand, &mut SummaryFuel::new(32))
}

pub(super) fn pair_with_fuel<'a, T: Copy + Eq>(
    functions: &[super::super::super::Function],
    check: &'a Expr,
    mut operand: impl FnMut(&'a Expr) -> Option<T>,
    work: &mut SummaryFuel,
) -> Option<(IntCC, T, T)> {
    let mut values = [None; 2];
    let bits = evaluate(
        check,
        ALL,
        &mut |expr| {
            let value = operand(expr)?;
            let slot = values.iter().position(|v| v.is_none() || *v == Some(value))?;
            values[slot] = Some(value);
            Some(Fact::Byte(if slot == 0 { 0 } else { ALL }))
        },
        &mut |i| summary(functions.get(i)?),
        work,
        10,
    )?;
    Some((relation(bits)?, values[0]?, values[1]?))
}

// A range can snapshot the endpoint into a private local. Defer the
// identity check until the complete set of written locals is known.
#[derive(Clone, Copy, PartialEq)]
enum Endpoint {
    Word(u32),
    Length(u32),
}

impl Endpoint {
    fn of(e: &Expr) -> Option<Self> {
        match &e.kind {
            Logical::SliceLen(slice) => Some(Self::Length(root(slice)?)),
            _ => Some(Self::Word(root(e)?)),
        }
    }

    fn root(self) -> u32 {
        match self {
            Self::Word(id) | Self::Length(id) => id,
        }
    }

    fn value(self, body: &mut super::Body<'_, '_>) -> Option<cranelift_codegen::ir::Value> {
        let var = match (self, &body.locals[self.root() as usize]) {
            (Self::Word(_), super::Local::Scalar(v, super::I64)) => *v,
            // A slice descriptor contains its base followed by its extent.
            (Self::Length(_), super::Local::Words(start, end)) if end - start == 2 => {
                body.words[start + 1]
            }
            _ => return None,
        };
        let value = body.fb.use_var(var);
        Some(body.fb.func.dfg.resolve_aliases(value))
    }
}

#[derive(Default)]
pub(super) struct Bounds(Option<(Endpoint, Endpoint)>);

impl Bounds {
    pub(super) fn valid(&self, body: &mut super::Body<'_, '_>, writes: impl IntoIterator<Item = u32>) -> bool {
        let Some((a, b)) = self.0 else { return true };
        if writes.into_iter().any(|v| v == a.root() || v == b.root()) {
            return false;
        }
        a.value(body).is_some_and(|x| b.value(body) == Some(x))
    }

    // The loop test established visible < limit. In a range loop visible
    // is the pre-step copy, never the advanced counter. Both consumers check
    // that the limit is a stable scalar, literal or matching slice extent.
    fn established(&mut self, test: &Expr, visible: u32, limit: &Expr) -> Option<bool> {
        // Commit endpoint dependencies only for a fully established test.
        // A failed probe may still leave the opposite operand removable.
        let saved = self.0;
        let result = self.evaluate_guard(test, visible, limit, &mut 16);
        if result.is_none() {
            self.0 = saved;
        }
        result
    }

    fn evaluate_guard(&mut self, test: &Expr, visible: u32, limit: &Expr, fuel: &mut usize) -> Option<bool> {
        *fuel = fuel.checked_sub(1)?;
        match &test.kind {
            Logical::Bool(value) => return Some(*value),
            Logical::Not(inner) => return Some(!self.evaluate_guard(inner, visible, limit, fuel)?),
            Logical::Binary(_, op @ (Binary::And | Binary::Or), a, b) => {
                // Follow source evaluation order. An unknown left operand
                // may fail even when the right operand decides the result.
                let left = self.evaluate_guard(a, visible, limit, fuel)?;
                if left == matches!(op, Binary::Or) {
                    return Some(left);
                }
                return self.evaluate_guard(b, visible, limit, fuel);
            }
            _ => {}
        }
        let Logical::Binary(_, op, a, b) = &test.kind else { return None };
        if a.ty != Ty::U64 || b.ty != Ty::U64 {
            return None;
        }
        let (bound, reversed) = if root(a) == Some(visible) {
            (b, false)
        } else if root(b) == Some(visible) {
            (a, true)
        } else {
            return None;
        };
        let same = match (&bound.kind, &limit.kind) {
            (Logical::U64(x), Logical::U64(y)) => x == y,
            _ => {
                let (candidate, endpoint) = (Endpoint::of(bound)?, Endpoint::of(limit)?);
                if candidate != endpoint {
                    if self.0.is_some_and(|pair| pair != (candidate, endpoint)) {
                        return None;
                    }
                    self.0 = Some((candidate, endpoint));
                }
                true
            }
        };
        if !same {
            return None;
        }
        Some(match op {
            Binary::Lt | Binary::Le => !reversed,
            Binary::Gt | Binary::Ge => reversed,
            Binary::Eq => false,
            Binary::Ne => true,
            _ => return None,
        })
    }

    // Only skip a branch when its test is total and has a known outcome.
    // Keep the scalar loop unchanged for every failed entry guard and tail.
    pub(super) fn reached<'a>(&mut self, mut ops: &'a [Stmt], visible: u32, limit: &Expr) -> &'a [Stmt] {
        for _ in 0..4 {
            let [Stmt::If(test, yes, no)] = ops else { break };
            let Some(taken) = self.established(test, visible, limit) else { break };
            ops = body(if taken { yes } else { no });
        }
        ops
    }

    pub(super) fn residual<'a>(&mut self, mut test: &'a Expr, visible: u32, limit: &Expr) -> &'a Expr {
        for _ in 0..4 {
            let Logical::Binary(_, op @ (Binary::And | Binary::Or), a, b) = &test.kind else { break };
            let identity = Some(matches!(op, Binary::And));
            if self.established(a, visible, limit) == identity {
                test = b;
            } else if self.established(b, visible, limit) == identity {
                test = a;
            } else {
                break;
            }
        }
        test
    }
}

pub(super) fn direct<'a>(
    functions: &[super::super::super::Function],
    check: &'a Expr,
    binding: Option<u32>,
    index: u32,
) -> Option<(IntCC, &'a Expr, Option<&'a Expr>)> {
    let mut source: Option<&Expr> = None;
    let mut needle: Option<&Expr> = None;
    let mut read = |e: &'a Expr| {
        if binding.is_some() && root(e) == binding {
            return Some(Fact::Byte(0));
        }
        if let Logical::SliceIndex(slice, at, _) = &e.kind {
            let data = root(slice)?;
            if binding.is_some()
                || root(at)? != index
                || source.is_some_and(|s| root(s) != Some(data))
            {
                return None;
            }
            source = Some(slice);
            return Some(Fact::Byte(0));
        }
        if !matches!(e.kind, Logical::U64(_)) && root(e).is_none() {
            return None;
        }
        if let Some(n) = needle {
            match (&e.kind, &n.kind) {
                (Logical::U64(a), Logical::U64(b)) if a == b => {}
                _ if root(e)? == root(n)? => {}
                _ => return None,
            }
        }
        needle = Some(e);
        Some(Fact::Byte(ALL))
    };
    let bits = evaluate(
        check,
        ALL,
        &mut read,
        &mut |i| summary(functions.get(i)?),
        &mut SummaryFuel::new(32),
        10,
    )?;
    Some((relation(bits)?, needle?, source))
}
