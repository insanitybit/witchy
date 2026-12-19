//! Keep a strict unsigned relation between two loop parameters across
//! dispatch. The entry and any unproved latch test the current pair.
//! An invalid pair executes an original checked iteration. It can exit,
//! repair the pair or fail, in the original order. No guard itself traps.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    entity::EntityRef,
    ir::{
        Block, BlockArg, BlockCall, Function, Inst, InstBuilder, InstructionData as Data,
        JumpTableData, Opcode as Op, Value, ValueDef, condcodes::{CondCode, IntCC}, types::I64,
    },
};

type Pair = (Value, Value);

fn result(f: &Function, v: Value) -> Option<Inst> {
    match f.dfg.value_def(f.dfg.resolve_aliases(v)) {
        ValueDef::Result(i, 0) => Some(i),
        _ => None,
    }
}

// Normalize the relation on the successful edge, including an extended
// comparison. Do not look through narrowing or signed comparisons.
fn relation(f: &Function, flag: Value, truth: bool) -> Option<Pair> {
    let d = &f.dfg;
    let mut i = result(f, flag)?;
    if let Data::Unary { opcode: Op::Uextend, arg } = d.insts[i] {
        i = result(f, arg)?;
    }
    let Data::IntCompare { cond, args: [a, b], .. } = d.insts[i] else { return None };
    if d.value_type(a) != I64 { return None; }
    let (x, y) = (d.resolve_aliases(a), d.resolve_aliases(b));
    match if truth { cond } else { cond.complement() } {
        IntCC::UnsignedLessThan => Some((x, y)),
        IntCC::UnsignedGreaterThan => Some((y, x)),
        _ => None,
    }
}

fn checked(f: &Function, i: Inst) -> Option<Pair> {
    match f.dfg.insts[i] {
        Data::CondTrap { opcode: op @ (Op::Trapnz | Op::Trapz), arg, .. } =>
            relation(f, arg, op == Op::Trapz),
        _ => None,
    }
}

fn arguments(f: &Function, jump: Inst) -> Option<Vec<Value>> {
    let d = &f.dfg;
    let Data::Jump { destination, .. } = d.insts[jump] else { return None };
    destination.args(&d.value_lists).map(|arg| Some(d.resolve_aliases(arg.as_value()?))).collect()
}

struct Graph {
    head: Block,
    preds: Vec<Vec<Inst>>,
    blocks: Vec<Block>,
}

impl Graph {
    // One entry into the region, directly from the function prologue.
    // All live values from outside the region therefore dominate both
    // copies. Ignore detached or unreachable blocks left by inlining.
    fn build(f: &Function) -> Option<Self> {
        let d = &f.dfg;
        let entry = f.layout.entry_block()?;
        let Data::Jump { destination, .. } = d.insts[f.layout.last_inst(entry)?] else { return None };
        let head = destination.block(&d.value_lists);
        if head == entry || !(2..=12).contains(&d.block_params(head).len()) { return None; }
        let mut g = Self { head, preds: vec![Vec::new(); d.num_blocks()], blocks: vec![head] };
        let mut edges = 0;
        let mut next = 0;
        while next < g.blocks.len() {
            let block = g.blocks[next];
            next += 1;
            let term = f.layout.last_inst(block)?;
            let data = d.insts[term];
            if !matches!(data.opcode(), Op::Brif | Op::BrTable | Op::Jump | Op::Return | Op::Trap) {
                return None;
            }
            for dest in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                edges += 1;
                let to = dest.block(&d.value_lists);
                if to == entry || edges > 144 || dest.len(&d.value_lists) > 16 { return None; }
                let incoming = &mut g.preds[to.index()];
                if incoming.is_empty() && to != head { g.blocks.push(to); }
                incoming.push(term);
            }
        }
        (!g.preds[head.index()].is_empty()).then_some(g)
    }

    fn proven(&self, f: &Function, block: Block, initial: Pair, next: Pair) -> bool {
        if next == initial { return true; }
        let d = &f.dfg;
        let establishes = |b| f.layout.block_insts(b).any(|i| checked(f, i) == Some(next));
        if establishes(block) { return true; }
        // A completed checked subtraction can only move left. The trap
        // remains in place, so underflow never reaches this edge.
        if next.1 == initial.1 && let Some(i) = result(f, next.0)
            && d.insts[i].opcode() == Op::UsubOverflow
            && d.resolve_aliases(d.inst_args(i)[0]) == initial.0
            && f.layout.block_insts(block).any(|t| matches!(d.insts[t],
                Data::CondTrap { opcode: Op::Trapnz, arg, .. }
                    if d.resolve_aliases(arg) == d.inst_results(i)[1]))
        {
            return true;
        }
        let [edge] = self.preds[block.index()].as_slice() else { return false };
        if block == self.head { return false; }
        let Some(pred) = f.layout.inst_block(*edge) else { return false };
        if establishes(pred) { return true; }
        if let Data::Brif { arg, blocks, .. } = d.insts[*edge] {
            let taken = blocks[0].block(&d.value_lists) == block;
            return relation(f, arg, taken) == Some(next);
        }
        false
    }
}

#[derive(Copy, Clone, PartialEq)]
enum Limit {
    Column(usize),
    Invariant(Value),
}

impl Limit {
    fn at(self, args: &[Value]) -> Value {
        match self {
            Self::Column(i) => args[i],
            Self::Invariant(v) => v,
        }
    }

    fn find(f: &Function, params: &[Value], value: Value) -> Option<Self> {
        if let Some(i) = params.iter().position(|&v| v == value) {
            return Some(Self::Column(i));
        }
        let block = match f.dfg.value_def(value) {
            ValueDef::Param(b, _) => b,
            ValueDef::Result(inst, _) => f.layout.inst_block(inst)?,
            _ => return None,
        };
        (Some(block) == f.layout.entry_block()).then_some(Self::Invariant(value))
    }
}

fn literal(f: &Function, v: Value) -> Option<u64> {
    match f.dfg.insts[result(f, v)?] {
        Data::UnaryImm { opcode: Op::Iconst, imm } => Some(imm.bits() as u64),
        _ => None,
    }
}

// A value strictly below any U64 bound is incrementable by one.
// Leave the overflow result itself available to all other users.
fn increment_check(f: &Function, i: Inst, x: Value) -> bool {
    let d = &f.dfg;
    let Data::CondTrap { opcode: Op::Trapnz, arg, .. } = d.insts[i] else { return false };
    let ValueDef::Result(add, 1) = d.value_def(d.resolve_aliases(arg)) else { return false };
    let Data::Binary { opcode: Op::UaddOverflow, args: [a, b] } = d.insts[add] else { return false };
    (d.resolve_aliases(a) == x && literal(f, b) == Some(1))
        || (d.resolve_aliases(b) == x && literal(f, a) == Some(1))
}

struct Plan {
    checks: Vec<Inst>,
    // A slow iteration is required only when this edge's actual pair
    // fails. Arguments include every carried value, in header order.
    verify: Vec<(Inst, Vec<Value>)>,
    known: usize,
    pair: (usize, Limit),
    increments: Vec<Inst>,
    cold: Vec<Block>,
    cost: usize,
}

impl Plan {
    // Walk back through pure forwarding joins. Redirect only a jump
    // whose remaining path is a sequence of unconditional jumps, with
    // every intermediate block parameter substituted simultaneously.
    fn latch(&mut self, f: &Function, g: &Graph, jump: Inst, args: Vec<Value>, depth: u8) -> Option<()> {
        if self.known + self.verify.len() >= 32 { return None; }
        let d = &f.dfg;
        let block = f.layout.inst_block(jump)?;
        let params = d.block_params(g.head);
        let (x, n) = self.pair;
        if g.proven(f, block, (params[x], n.at(params)), (args[x], n.at(&args))) {
            self.known += 1;
            return Some(());
        }
        let preds = &g.preds[block.index()];
        if depth > 0 && block != g.head && f.layout.first_inst(block)? == jump
            && !preds.is_empty() && preds.iter().all(|&i| d.insts[i].opcode() == Op::Jump)
        {
            for &edge in preds {
                let input = arguments(f, edge)?;
                let mapped = args.iter().map(|&v| match d.value_def(v) {
                    ValueDef::Param(b, i) if b == block => input[i],
                    _ => v,
                }).collect();
                self.latch(f, g, edge, mapped, depth - 1)?;
            }
        } else {
            self.verify.push((jump, args));
        }
        Some(())
    }

    fn select(f: &Function, g: &Graph) -> Option<Self> {
        let d = &f.dfg;
        let params = d.block_params(g.head);
        let mut checks = Vec::new();
        for &b in &g.blocks {
            for i in f.layout.block_insts(b) {
                if let Some((x, n)) = checked(f, i)
                    && x != n
                    && let Some(a) = params.iter().position(|&v| v == x)
                    && let Some(c) = Limit::find(f, params, n)
                {
                    if checks.len() == 16 { return None; }
                    checks.push(((a, c), i));
                }
            }
        }
        if checks.len() < 2 { return None; }
        let pair = checks.iter().map(|&(p, _)| p)
            .max_by_key(|&p| checks.iter().filter(|&&(q, _)| p == q).count())?;
        let matches: Vec<_> = checks.iter().filter_map(|&(p, i)| (p == pair).then_some(i)).collect();
        if matches.len() < 2 { return None; }
        let mut p = Self {
            checks: matches, verify: Vec::new(), known: 0, pair,
            increments: Vec::new(), cold: vec![g.head], cost: 2,
        };
        for &jump in &g.preds[g.head.index()] {
            p.latch(f, g, jump, arguments(f, jump)?, 6)?;
        }
        for &b in &g.blocks {
            p.increments.extend(f.layout.block_insts(b).filter(|&i| increment_check(f, i, params[pair.0])));
        }
        if p.verify.is_empty() {
            let entry = f.layout.entry_block()?;
            let args = arguments(f, f.layout.last_inst(entry)?)?;
            let start = (args[pair.0], pair.1.at(&args));
            if f.layout.block_insts(entry).any(|i| checked(f, i) == Some(start))
                || matches!((literal(f, start.0), literal(f, start.1)), (Some(x), Some(n)) if x < n)
            {
                p.cost = 0;
                return Some(p);
            }
        }
        if p.known < 2 || p.verify.len() >= p.known { return None; }
        // Stop copying at a check known to fail on this iteration. Any
        // effects leading to that first failure still have to execute.
        let mut next = 0;
        while next < p.cold.len() {
            let b = p.cold[next];
            next += 1;
            for i in f.layout.block_insts(b) {
                p.cost += 1;
                if p.cost > (64 * p.checks.len()).min(192) || d.user_stack_map_entries(i).is_some()
                    || d.insts[i].exception_table().is_some() { return None; }
                if p.checks.contains(&i) { break; }
                let term = d.insts[i];
                for edge in term.branch_destination(&d.jump_tables, &d.exception_tables) {
                    let dest = edge.block(&d.value_lists);
                    if !p.cold.contains(&dest) { p.cold.push(dest); }
                }
            }
        }
        Some(p)
    }
}

// A branch owns its argument lists and its jump table. Cloning only
// the instruction would share those mutable tables with the hot copy.
fn copy_inst(f: &mut Function, old: Inst, targets: &[Option<Block>]) -> Inst {
    let d = &mut f.stencil.dfg;
    let mut data = d.insts[old];
    if !data.opcode().is_branch() { return d.clone_inst(old); }
    if let Data::BranchTable { table, .. } = &mut data {
        let original = &d.jump_tables[*table];
        *table = d.jump_tables.push(JumpTableData::new(original.default_block(), original.as_slice()));
    }
    for edge in data.branch_destination_mut(&mut d.jump_tables, &mut d.exception_tables) {
        let target = targets[edge.block(&d.value_lists).index()].unwrap();
        *edge = edge.deep_clone(&mut d.value_lists);
        edge.set_block(target, &mut d.value_lists);
    }
    d.make_inst(data)
}

fn version(f: &mut Function, head: Block, plan: &mut Plan) {
    let gate = f.dfg.make_block();
    f.layout.insert_block(gate, head);
    let mut blocks = vec![None; f.dfg.num_blocks()];
    let mut values = vec![None; f.dfg.num_values()];
    let mut copies = Vec::with_capacity(plan.cost);
    for &b in &plan.cold {
        let copy = f.dfg.make_block();
        f.layout.append_block(copy);
        f.layout.set_cold(copy);
        blocks[b.index()] = Some(copy);
        for v in f.dfg.block_params(b).to_vec() {
            let ty = f.dfg.value_type(v);
            values[v.index()] = Some(f.dfg.append_block_param(copy, ty));
        }
    }
    let slow = blocks[head.index()].replace(gate).unwrap();
    for &b in &plan.cold {
        let dest = if b == head { slow } else { blocks[b.index()].unwrap() };
        let mut inst = f.layout.first_inst(b);
        while let Some(i) = inst {
            if plan.checks.contains(&i) {
                let code = f.dfg.insts[i].trap_code().unwrap();
                let trap = FuncCursor::new(f).at_bottom(dest).ins().trap(code);
                f.set_srcloc(trap, f.srcloc(i));
                break;
            }
            let copy = copy_inst(f, i, &blocks);
            f.set_srcloc(copy, f.srcloc(i));
            f.layout.append_inst(copy, dest);
            copies.push((i, copy));
            for (&v, &new) in f.dfg.inst_results(i).iter().zip(f.dfg.inst_results(copy)) {
                values[v.index()] = Some(new);
            }
            inst = f.layout.next_inst(i);
        }
    }
    // A use may precede its definition in layout order. Resolve it
    // only after all block parameters and instruction results exist.
    let mut operands = Vec::new();
    for (old, new) in copies {
        operands.clear();
        operands.extend(f.dfg.inst_values(old).map(|v| {
            let v = f.dfg.resolve_aliases(v);
            values[v.index()].unwrap_or(v)
        }));
        f.dfg.overwrite_inst_values(new, operands.iter().copied());
    }
    let mut params = Vec::new();
    for v in f.dfg.block_params(head).to_vec() {
        let ty = f.dfg.value_type(v);
        params.push(f.dfg.append_block_param(gate, ty));
    }
    let actual: Vec<BlockArg> = params.iter().copied().map(Into::into).collect();
    let (x, n) = plan.pair;
    let mut pos = FuncCursor::new(f).at_bottom(gate);
    let safe = pos.ins().icmp(IntCC::UnsignedLessThan, params[x], n.at(&params));
    pos.ins().brif(safe, head, &actual, slow, &actual);
    let entry = f.layout.last_inst(f.layout.entry_block().unwrap()).unwrap();
    let d = &mut f.stencil.dfg;
    let Data::Jump { destination, .. } = &mut d.insts[entry] else { unreachable!() };
    destination.set_block(gate, &mut d.value_lists);
    for (jump, args) in plan.verify.drain(..) {
        let destination = BlockCall::new(gate, args.into_iter().map(Into::into), &mut d.value_lists);
        d.insts[jump] = Data::Jump { opcode: Op::Jump, destination };
    }
}

pub(super) fn run(
    f: &mut Function, budget: &mut usize, available: &mut usize, detail: Option<&mut String>,
) -> (&'static str, usize) {
    let n = f.dfg.num_insts();
    if !(8..=96).contains(&f.dfg.num_blocks()) || n > 768 || f.dfg.num_values() > 1536 {
        return ("size", 0);
    }
    if *budget < n || *available < 8 { return ("budget", 0); }
    *budget -= n;
    let Some(g) = Graph::build(f) else { return ("no-entry-loop", 0) };
    let Some(mut plan) = Plan::select(f, &g) else { return ("no-recurrence", 0) };
    if *available < plan.cost { return ("budget", 0); }
    *available -= plan.cost;
    let removed = plan.checks.len() + plan.increments.len();
    if let Some(detail) = detail {
        use std::fmt::Write;
        write!(detail, "{}:known={},revalidate={},checks={},increments={}", g.head, plan.known,
            plan.verify.len(), plan.checks.len(), plan.increments.len()).unwrap();
    }
    if plan.cost != 0 {
        version(f, g.head, &mut plan);
    }
    for check in plan.checks.into_iter().chain(plan.increments) {
        f.layout.remove_inst(check);
    }
    ("applied", removed)
}

#[test]
fn checked_iteration_keeps_its_own_table_and_validates_unproved_edges() {
    use cranelift_codegen::{
        ir::{AbiParam, TrapCode, types::I32},
        settings, verify_function,
    };
    let flags = settings::Flags::new(settings::builder());
    let code = TrapCode::unwrap_user(1);
    for case in ["dynamic", "proven", "signed", "wrapping", "budget"] {
        let mut f = Function::new();
        f.signature.params.extend([AbiParam::new(I64), AbiParam::new(I32)]);
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, head, select, a, b, step, join, exit] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let start = f.dfg.append_block_param(entry, I64);
        let index = f.dfg.append_block_param(entry, I32);
        let [x, n] = [(); 2].map(|_| f.dfg.append_block_param(head, I64));
        let next = f.dfg.append_block_param(join, I64);
        let [first, second, last] = [a, b, step].map(|block|
            BlockCall::new(block, [], &mut f.dfg.value_lists));
        let table = f.create_jump_table(JumpTableData::new(last, &[first, second]));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let end = pos.ins().iconst(I64, 8);
        let one = pos.ins().iconst(I64, 1);
        let initial = if case == "proven" { one } else { start };
        pos.ins().jump(head, &[initial.into(), end.into()]);
        pos.goto_bottom(head);
        pos.ins().brif(index, select, &[], exit, &[]);
        pos.goto_bottom(select);
        pos.ins().br_table(index, table);
        for arm in [a, b] {
            pos.goto_bottom(arm);
            let cc = if case == "signed" { IntCC::SignedLessThan } else { IntCC::UnsignedLessThan };
            let good = pos.ins().icmp(cc, x, n);
            pos.ins().trapz(good, code);
            pos.ins().jump(join, &[x.into()]);
        }
        pos.goto_bottom(step);
        let delta = if case == "wrapping" {
            pos.ins().isub(x, one)
        } else {
            let (low, borrow) = pos.ins().usub_overflow(x, one);
            pos.ins().trapnz(borrow, code);
            low
        };
        pos.ins().jump(join, &[delta.into()]);
        pos.goto_bottom(join);
        pos.ins().jump(head, &[next.into(), n.into()]);
        pos.goto_bottom(exit);
        pos.ins().return_(&[x]);
        verify_function(&f, &flags).unwrap();
        let original = f.display().to_string();
        let mut available = if case == "budget" { 8 } else { 256 };
        let mut budget = 2048;
        let mut detail = String::new();
        let (status, count) = run(&mut f, &mut budget, &mut available, Some(&mut detail));
        verify_function(&f, &flags).unwrap();
        if matches!(case, "signed" | "budget") {
            assert_eq!(count, 0);
            assert_eq!(original, f.display().to_string());
            continue;
        }
        assert_eq!((status, count), ("applied", 2));
        assert_eq!(f.dfg.jump_tables[table].default_block().block(&f.dfg.value_lists), step);
        assert_eq!(f.dfg.jump_tables.len(), if case == "proven" { 1 } else { 2 });
        assert_eq!(detail.contains("revalidate=1"), case == "wrapping");
    }
}
