//! Forward a borrowed record field around an entry loop. Keep each
//! original store, including those visible on an early or failing exit.
//! An unconditional first load or an exact typed field establishes
//! initialization. A plain scalar loan establishes it for a single word,
//! including when the first use is conditional or in a nested loop.
pub(in crate::compiler::native) mod state;

use super::{Field, Flow, Root, clobber, direct_place};
use crate::compiler::native::inline::carry_field;
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        ExternalName, Function, Inst, InstBuilder, InstructionData as Data, MemFlagsData,
        Opcode as Op, Value,
    },
};
use cranelift_module::FuncId;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::compiler::native) fn candidate(
    f: &Function,
    roots: &[(Value, Root)],
    budget: usize,
) -> bool {
    let size = f.dfg.num_insts();
    (8..=384).contains(&size)
        && size <= budget
        && roots.len() <= 16
        && roots.iter().any(|(_, r)| r.mutable)
        && f.layout
            .entry_block()
            .and_then(|b| f.layout.last_inst(b))
            .is_some_and(|i| f.dfg.insts[i].opcode() == Op::Jump)
}

pub(super) fn field(f: &Function, flow: &Flow, i: Inst) -> Option<(Value, Field)> {
    let d = &f.dfg;
    let (value, addr, offset, flags) = match d.insts[i] {
        Data::Load {
            opcode: Op::Load,
            arg,
            offset,
            flags,
        } => (d.first_result(i), arg, offset, flags),
        Data::Store {
            opcode: Op::Store,
            args: [value, arg],
            offset,
            flags,
        } => (value, arg, offset, flags),
        _ => return None,
    };
    let (base, root, delta) = direct_place(f, Some(flow), addr)?;
    Some((
        base,
        Field::new((root, delta), offset.into(), d.value_type(value), flags)?,
    ))
}

pub(in crate::compiler::native) fn forward(
    f: &mut Function,
    flow: &Flow,
    roots: &[(Value, Root)],
    mutable_words: &[(Value, u64)],
    regions: &super::Regions,
    print: FuncId,
) -> Option<usize> {
    let entry = f.layout.entry_block()?;
    let jump = f.layout.last_inst(entry)?;
    let d = &f.dfg;
    let Data::Jump { destination, .. } = d.insts[jump] else {
        return None;
    };
    let header = destination.block(&d.value_lists);
    if !flow
        .cfg
        .pred_iter(header)
        .any(|p| flow.domtree.block_dominates(header, p.block))
    {
        return None;
    }
    if !mutable_words.is_empty() {
        // Select an actual loop update, not a read-only control field.
        // Track up to four destinations and carry just one word, choosing
        // the one with the largest number of reusable reads.
        let mut choices = Vec::with_capacity(4);
        for b in f.layout.blocks().filter(|&b| flow.domtree.block_dominates(header, b)) {
            for i in f.layout.block_insts(b) {
                if !matches!(d.insts[i].opcode(), Op::Load | Op::Store) { continue }
                let Some((base, cell)) = field(f, flow, i) else { continue };
                if cell.ty != cranelift_codegen::ir::types::I64 || cell.start % 8 != 0
                    || cell.start >= 512 || !mutable_words.iter().any(|&(v, mask)|
                        base == v && mask & (1 << (cell.start / 8)) != 0)
                    || d.mem_flags[cell.flags?].with_alias_region(None) != MemFlagsData::new()
                {
                    continue;
                }
                let read = d.insts[i].opcode() == Op::Load;
                if let Some((_, _, loads, stored)) = choices.iter_mut()
                    .find(|(v, c, _, _)| *v == base && *c == cell)
                {
                    *loads += usize::from(read);
                    *stored |= !read;
                } else if choices.len() < 4 {
                    choices.push((base, cell, usize::from(read), !read));
                }
            }
        }
        if let Some((base, cell, _, _)) = choices.into_iter()
            .filter(|&(_, _, loads, stored)| loads > 0 && stored)
            .max_by_key(|choice| choice.2)
        {
            return carry(f, flow, print, base, cell, true, Some((roots, regions)));
        }
    }
    // An inlined getter may put its load behind one or more jumps.
    // The first memory operation must always run on this path. Only
    // total address arithmetic and unconditional control may precede it.
    let mut block = header;
    let mut seed = None;
    for _ in 0..8 {
        let i = f
            .layout
            .block_insts(block)
            .find(|&i| !matches!(d.insts[i].opcode(), Op::Iconst | Op::Iadd))?;
        match d.insts[i] {
            Data::Jump { destination, .. } => block = destination.block(&d.value_lists),
            Data::Load {
                opcode: Op::Load, ..
            } => {
                seed = Some(i);
                break;
            }
            _ => return None,
        }
    }
    let first = seed?;
    let (base, cell) = field(f, flow, first)?;
    let (_, loan) = roots.iter().find(|(v, _)| *v == base)?;
    let flags = d.mem_flags[cell.flags?];
    if !loan.mutable
        || cell.end > i64::from(loan.bytes)
        || !cell.ty.is_int()
        || flags.with_alias_region(None) != MemFlagsData::new()
        || loan
            .owners
            .iter()
            .any(|&at| cell.start < at + 8 && at < cell.end)
    {
        return None;
    }
    carry(f, flow, print, base, cell, false, None)
}

// Private stack storage cannot overlap an incoming borrow. Only follow
// the address operand of a typed local projection, never a loaded pointer.
fn in_frame(f: &Function, flow: &Flow, mut address: Value) -> bool {
    for _ in 0..6 {
        let v = flow.resolved(f, address);
        let cranelift_codegen::ir::ValueDef::Result(i, 0) = f.dfg.value_def(v) else {
            return false;
        };
        match f.dfg.insts[i] {
            Data::StackAddr {
                opcode: Op::StackAddr,
                ..
            } => return true,
            Data::Binary {
                opcode: Op::Iadd,
                args: [base, _],
            } => address = base,
            _ => return false,
        }
    }
    false
}

pub(in crate::compiler::native) fn word(
    f: &mut Function,
    flow: &Flow,
    views: &[(Value, Root)],
    print: FuncId,
) -> Option<usize> {
    // Carry at most one word. Do not grow branch signatures for an
    // acyclic sequence or a read-only loan.
    let mut cycle = false;
    let mut seed = None;
    for b in f.layout.blocks().filter(|&b| flow.domtree.is_reachable(b)) {
        cycle |= flow
            .cfg
            .pred_iter(b)
            .any(|p| flow.domtree.block_dominates(b, p.block));
        for i in f.layout.block_insts(b) {
            if f.dfg.insts[i].opcode() == Op::Load
                && let Some((base, cell)) = field(f, flow, i)
                && cell.start == 0
                && cell.end == 8
                && views
                    .iter()
                    .any(|(v, root)| *v == base && root.mutable && root.bytes == 8)
                && f.dfg.mem_flags[cell.flags?] == MemFlagsData::new()
            {
                seed = Some((base, cell));
                break;
            }
        }
        if cycle && seed.is_some() {
            break;
        }
    }
    if !cycle {
        return None;
    }
    let (base, cell) = seed?;
    carry(f, flow, print, base, cell, true, None)
}

fn carry(
    f: &mut Function,
    flow: &Flow,
    print: FuncId,
    base: Value,
    cell: Field,
    allow_frame: bool,
    record: Option<(&[(Value, Root)], &super::Regions)>,
) -> Option<usize> {
    let entry = f.layout.entry_block()?;
    let d = &f.dfg;
    let flags = d.mem_flags[cell.flags?];
    let mut incoming = BTreeMap::new();
    let mut edges = 0;
    let mut reads = BTreeSet::new();
    let mut writes = BTreeMap::new();
    for block in f.layout.blocks() {
        let live = block != entry && flow.domtree.is_reachable(block);
        for i in f.layout.block_insts(block) {
            let data = d.insts[i];
            let op = data.opcode();
            let dests = data.branch_destination(&d.jump_tables, &d.exception_tables);
            if !dests.is_empty() && !matches!(op, Op::Jump | Op::Brif) {
                return None;
            }
            edges += dests.len();
            if edges > 96 {
                return None;
            }
            for target in dests {
                *incoming.entry(target.block(&d.value_lists)).or_default() += 1;
            }
            if !live {
                continue;
            }
            match data {
                Data::Load {
                    opcode: Op::Load, ..
                } if field(f, flow, i) == Some((base, cell)) => {
                    reads.insert(i);
                }
                Data::Store {
                    opcode: Op::Store,
                    args: [value, address],
                    ..
                } => {
                    if allow_frame && in_frame(f, flow, address) {
                        continue;
                    }
                    let (other_base, other_cell) = field(f, flow, i)?;
                    if (other_base, other_cell) != (base, cell) {
                        if let Some((roots, _)) = record
                            && !cell.overlaps(other_cell)
                            && other_cell.within_loan(f, roots)
                            && super::plain_place(f, Some(flow), roots, address, true).is_some()
                        {
                            continue;
                        }
                        return None;
                    }
                    writes.insert(i, value);
                }
                // The synchronous print ABI borrows any guest bytes for
                // reading only. Calls, including failures, stay in place.
                Data::Call {
                    opcode: Op::Call,
                    func_ref,
                    ..
                } => {
                    if let Some((roots, regions)) = record
                        && regions.call_writes(f, Some(flow), roots, i)
                            .is_some_and(|writes| !writes.clobbers(cell))
                    {
                        continue;
                    }
                    let ExternalName::User(r) = d.ext_funcs[func_ref].name else {
                        return None;
                    };
                    let name = &f.params.user_named_funcs()[r];
                    if name.namespace != 0 || FuncId::from_u32(name.index) != print {
                        return None;
                    }
                }
                _ if clobber(op) => return None,
                _ => {}
            }
        }
    }
    if reads.is_empty() || writes.is_empty() || incoming.contains_key(&entry) {
        return None;
    }
    // We model the outgoing state of the entry block. In particular a
    // store or mutating call before the loop can initialize the word.
    let before = f.layout.last_inst(entry)?;
    let mut c = FuncCursor::new(f).at_inst(before);
    let initial = c.ins().load(cell.ty, flags, base, cell.start as i32);
    carry_field(f, entry, initial, &incoming, &writes, &reads, None, None);
    Some(reads.len())
}
