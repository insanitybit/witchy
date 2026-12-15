//! Expose the base case at both calls of a small branching recursion.
//! The inliner receives one immutable snapshot and never visits its calls.
use super::{Candidates, FuncId, ir, specialize::Work};
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use ir::{Block, Function, InstBuilder, InstructionData as Data, Opcode as Op};

pub(super) struct Peel {
    pub body: Function,
    pub frame: u32,
    pub decision: &'static str,
}

pub(super) fn candidate(f: &Function, id: FuncId, frame: u32, work: &mut Work) -> Option<Peel> {
    let d = &f.dfg;
    let size = d.num_insts();
    if work.limit < 2
        || frame > super::MAX_FRAME_BYTES / 3
        || !(1..=2).contains(&d.ext_funcs.len())
        || size > 64
        || d.num_values() > 128
        || f.signature.params.len() > 8
        || f.signature.returns.len() > 2
        || !f.sized_stack_slots.is_empty()
        || !f.dynamic_stack_slots.is_empty()
        || !f.global_values.is_empty()
        || Candidates::calls(f).filter(|&target| target == id).count() != d.ext_funcs.len()
    {
        return None;
    }
    if size + work.visits > work.budget {
        work.exhausted += 1;
        return None;
    }
    work.visits += size;
    let start = work.measure.then(std::time::Instant::now);
    let choice = peel(f, frame);
    if let Some(start) = start {
        work.elapsed += start.elapsed().as_nanos();
    }
    choice
}

struct Arm {
    calls: usize,
    tail: Block,
    bare_jumps: bool,
}

// An early return can leave a jump on the other arm. Follow straight-line
// jumps only. Reject cycles, shared tails and alternate branches.
fn arm(f: &Function, mut block: Block, seen: &mut [Block; 5], count: &mut usize) -> Option<Arm> {
    let d = &f.dfg;
    let mut calls = 0;
    let mut bare_jumps = true;
    loop {
        if seen[..*count].contains(&block) {
            return None;
        }
        *seen.get_mut(*count)? = block;
        *count += 1;
        for inst in f.layout.block_insts(block) {
            let op = d.insts[inst].opcode();
            if op.is_call() {
                if op != Op::Call {
                    return None;
                }
                calls += 1;
            }
        }
        match d.insts[f.layout.last_inst(block)?] {
            Data::Jump { destination, .. } => {
                bare_jumps &= f.layout.first_inst(block) == f.layout.last_inst(block);
                block = destination.block(&d.value_lists);
            }
            i if i.opcode() == Op::Return => {
                return Some(Arm {
                    calls,
                    tail: block,
                    bare_jumps,
                });
            }
            _ => return None,
        }
    }
}

pub(in crate::compiler::native) fn cheap_entry(f: &Function, entry: Block) -> bool {
    f.layout.block_insts(entry).count() <= 7
        && f.layout.block_insts(entry).all(|i| {
            matches!(
                f.dfg.insts[i].opcode(),
                Op::Iconst | Op::Icmp | Op::Uextend | Op::Ireduce | Op::Band | Op::Brif
            )
        })
}

fn peel(f: &Function, frame: u32) -> Option<Peel> {
    let d = &f.dfg;
    let entry = f.layout.entry_block()?;
    let Data::Brif { blocks, .. } = d.insts[f.layout.last_inst(entry)?] else {
        return None;
    };
    if f.layout
        .block_insts(entry)
        .any(|i| d.insts[i].opcode().is_call())
    {
        return None;
    }
    let [yes, no] = blocks.map(|b| b.block(&d.value_lists));
    let mut seen = [entry; 5];
    let mut count = 1;
    let left = arm(f, yes, &mut seen, &mut count)?;
    let right = arm(f, no, &mut seen, &mut count)?;
    if count != f.layout.blocks().count() {
        return None;
    }
    let recursive = match (left.calls, right.calls) {
        (2, 0) => left,
        (0, 2) => right,
        _ => return None,
    };
    // With a cheap, total entry test we can copy just the base case.
    // Otherwise inline one full level, preserving all loads, traps and
    // stores exactly once, including those before the branch.
    if !recursive.bare_jumps || !cheap_entry(f, entry) {
        return Some(Peel {
            body: f.clone(),
            frame,
            decision: "recursive-step",
        });
    }
    // In the non-base arm fall back to the original function. Only its
    // total test repeats. Use the already evaluated entry arguments.
    let tail = recursive.tail;
    let callee = f.layout.block_insts(tail).find_map(|i| match d.insts[i] {
        Data::Call { func_ref, .. } => Some(func_ref),
        _ => None,
    })?;
    if d.signatures[d.ext_funcs[callee].signature] != f.signature {
        return None;
    }
    let mut body = f.clone();
    for i in f.layout.block_insts(tail) {
        body.layout.remove_inst(i);
    }
    let mut c = FuncCursor::new(&mut body).at_bottom(tail);
    let call = c.ins().call(callee, d.block_params(entry));
    let results = c.func.dfg.inst_results(call).to_vec();
    c.ins().return_(&results);
    Some(Peel {
        body,
        frame,
        decision: "recursive-base",
    })
}
