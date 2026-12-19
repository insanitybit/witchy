//! Once calls and private stores disappear a loop can still test tags
//! and pass a cursor through several joins. Only bypass a finite traversal
//! whose every path advances by one and has no other observable effect.
use super::{Block, Data, Flow, Function, Header, I64, Inst, Op, ValueDef, literal};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{BlockCall, InstBuilder, MemFlagsData, Value, condcodes::IntCC},
};

struct Walk<'a> {
    f: &'a Function,
    flow: &'a Flow,
    header: Block,
    exit: Block,
    visiting: Vec<Block>,
    finished: Vec<Block>,
    left: &'a mut usize,
}

impl Walk<'_> {
    // All reachable paths lead back to the header. A second cycle
    // might diverge even in the absence of a call or a memory write.
    fn reaches_latch(&mut self, b: Block) -> Option<()> {
        if self.finished.contains(&b) {
            return Some(());
        }
        if self.visiting.len() + self.finished.len() >= 24
            || self.visiting.contains(&b)
            || b == self.exit
            || !self.flow.domtree.block_dominates(self.header, b)
        {
            return None;
        }
        self.visiting.push(b);
        let d = &self.f.dfg;
        let mut branch = false;
        for i in self.f.layout.block_insts(b) {
            *self.left = self.left.checked_sub(1)?;
            let data = d.insts[i];
            match data.opcode() {
                Op::Brif | Op::Jump => {
                    branch = true;
                    for target in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                        let to = target.block(&d.value_lists);
                        if to != self.header {
                            self.reaches_latch(to)?;
                        }
                    }
                }
                // The original location is accessible. Nothing is
                // hoisted across the check establishing that fact.
                Op::Load
                    if data.memflags_data(d)?.with_alias_region(None) == MemFlagsData::new().with_notrap() => {}
                Op::Iconst
                | Op::Icmp
                | Op::Iadd
                | Op::Isub
                | Op::Imul
                | Op::Ishl
                | Op::Ushr
                | Op::Band
                | Op::Bor
                | Op::Bxor
                | Op::Uextend
                | Op::Ireduce
                | Op::Select => {}
                _ => return None,
            }
        }
        self.visiting.pop();
        self.finished.push(b);
        branch.then_some(())
    }
}

struct Loop {
    term: Inst,
    exit: BlockCall,
    cmp: Inst,
    cursor: Value,
    limit: Value,
}

fn plan(f: &Function, flow: &Flow, block: Block, left: &mut usize) -> Option<Loop> {
    let d = &f.dfg;
    let term = f.layout.last_inst(block)?;
    let Data::Brif { arg, blocks: [body, exit], .. } = d.insts[term] else { return None };
    let header = Header::incoming(f, flow, block, |b| flow.domtree.block_dominates(block, b))?;
    if header.inputs.len() != 2 || header.inputs.iter().filter(|edge| edge.latch).count() != 1 {
        return None;
    }
    let edge = header.inputs.iter().find(|edge| edge.latch)?;
    let def = |v| match d.value_def(d.resolve_aliases(v)) {
        ValueDef::Result(i, 0) => Some(i),
        _ => None,
    };
    let flag = def(arg)?;
    let cmp = if d.insts[flag].opcode() == Op::Uextend { def(d.inst_args(flag)[0])? } else { flag };
    let Data::IntCompare { cond: IntCC::UnsignedLessThan, args, .. } = d.insts[cmp] else { return None };
    let [cursor, limit] = args.map(|v| d.resolve_aliases(v));
    let ValueDef::Param(owner, slot) = d.value_def(cursor) else { return None };
    if owner != block
        || cursor == limit
        || d.value_type(cursor) != I64
        || f.layout.inst_block(cmp) != Some(block)
        || f.layout.inst_block(flag) != Some(block)
        || !f
            .layout
            .block_insts(block)
            .all(|i| [cmp, flag, term].contains(&i) || d.insts[i].opcode() == Op::Iconst)
    {
        return None;
    }
    // No updated accumulator or changing endpoint can escape through
    // the exit. Resolve joins only over reachable predecessors.
    for (j, &param) in d.block_params(block).iter().enumerate() {
        let next = flow.resolved(f, edge.values[j]);
        if j == usize::from(slot) {
            let update = def(next)?;
            let Data::Binary { opcode: Op::Iadd, args: [base, step] } = d.insts[update] else { return None };
            if flow.resolved(f, base) != cursor || literal(f, step) != Some(1) {
                return None;
            }
        } else if next != param {
            return None;
        }
    }
    let start = body.block(&d.value_lists);
    if start == block || exit.block(&d.value_lists) == block {
        return None;
    }
    Walk {
        f,
        flow,
        header: block,
        exit: exit.block(&d.value_lists),
        visiting: Vec::new(),
        finished: Vec::new(),
        left,
    }
    .reaches_latch(start)?;
    Some(Loop { term, exit, cmp, cursor, limit })
}

pub(in crate::compiler::native) fn bypass(f: &mut Function, budget: &mut usize) -> usize {
    let d = &f.dfg;
    let n = d.num_insts();
    if !(8..=512).contains(&n)
        || d.num_blocks() > 96
        || d.num_values() > 1024
        || *budget < n
        || !f.layout.blocks().any(|b| {
            !d.block_params(b).is_empty() && f.layout.last_inst(b).is_some_and(|i| d.insts[i].opcode() == Op::Brif)
        })
    {
        return 0;
    }
    *budget -= n;
    let mut flow = Flow::control_only(f);
    flow.refresh_scalar(f, false);
    let mut left = (*budget).min(256);
    let before = left;
    let plans: Vec<_> = flow
        .domtree
        .cfg_postorder()
        .iter()
        .filter(|&&b| !d.block_params(b).is_empty())
        .filter_map(|&b| plan(f, &flow, b, &mut left))
        .take(4)
        .collect();
    *budget -= before - left;
    // The strict unsigned comparison proves that the increment fits.
    // Reconstruct the final cursor even when the loop has zero trips.
    for p in &plans {
        let start = f.dfg.replace_block_param(p.cursor, I64);
        let last = FuncCursor::new(f).at_inst(p.cmp).ins().umax(start, p.limit);
        f.dfg.change_to_alias(p.cursor, last);
        f.dfg.insts[p.term] = Data::Jump { opcode: Op::Jump, destination: p.exit };
    }
    plans.len()
}

#[test]
fn bypass_requires_a_total_traversal_and_recovers_the_last_cursor() {
    use cranelift_codegen::{
        ir::{AbiParam, TrapCode},
        settings,
    };
    for case in ["live", "unknown", "write", "trap", "cycle", "break", "stride", "stall", "budget"] {
        let mut f = Function::new();
        f.signature.params.resize(3, AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, header, test, taken, latch, exit] = std::array::from_fn(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let [first, end, addr] = std::array::from_fn(|_| f.dfg.append_block_param(entry, I64));
        let index = f.dfg.append_block_param(header, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        pos.ins().jump(header, &[first.into()]);
        pos.goto_bottom(header);
        let more = pos.ins().icmp(IntCC::UnsignedLessThan, index, end);
        let branch = pos.ins().brif(more, test, &[], exit, &[]);
        pos.goto_bottom(test);
        let flags = MemFlagsData::new();
        let read = if case == "unknown" { flags } else { flags.with_notrap() };
        let tag = pos.ins().load(I64, read, addr, 0);
        pos.ins().brif(tag, taken, &[], latch, &[]);
        pos.goto_bottom(taken);
        if case == "write" {
            pos.ins().store(flags, index, addr, 0);
        }
        if case == "trap" {
            pos.ins().trapnz(index, TrapCode::unwrap_user(1));
        }
        let target = match case {
            "cycle" => test,
            "break" => exit,
            _ => latch,
        };
        pos.ins().jump(target, &[]);
        pos.goto_bottom(latch);
        let step = match case {
            "stride" => 2,
            "stall" => 0,
            _ => 1,
        };
        let next = pos.ins().iadd_imm_s(index, step);
        pos.ins().jump(header, &[next.into()]);
        pos.goto_bottom(exit);
        pos.ins().return_(&[index]);

        let before = f.display().to_string();
        let mut fuel = if case == "budget" { f.dfg.num_insts() } else { 1024 };
        assert_eq!(bypass(&mut f, &mut fuel), usize::from(case == "live"), "{case}");
        if case == "live" {
            assert_eq!(f.dfg.insts[branch].opcode(), Op::Jump);
            let value = f.dfg.value_def(f.dfg.resolve_aliases(index)).unwrap_inst();
            assert_eq!(f.dfg.insts[value].opcode(), Op::Umax);
            assert_eq!(f.dfg.inst_args(value), &[f.dfg.block_params(header)[0], end]);
        } else {
            assert_eq!(before, f.display().to_string(), "{case}");
        }
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }
}
