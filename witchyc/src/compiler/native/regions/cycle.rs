//! Forward a borrowed record field around an entry loop. Keep each
//! original store, including those visible on an early or failing exit.
//! The first load still executes on the original edge into the loop.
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

fn field(f: &Function, flow: &Flow, i: Inst) -> Option<(Value, Field)> {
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
                    args: [value, _],
                    ..
                } => {
                    if field(f, flow, i)? != (base, cell) {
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
    if writes.is_empty() || incoming.contains_key(&entry) {
        return None;
    }
    let mut c = FuncCursor::new(f).at_inst(jump);
    let initial = c.ins().load(cell.ty, flags, base, cell.start as i32);
    carry_field(f, entry, initial, &incoming, &writes, &reads, None);
    Some(reads.len())
}
