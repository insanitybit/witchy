//! A small leaf selecting static data with a known argument can fold to
//! a constant. CLIF's symbol indices are private to each function.
use super::{Candidates, ExternalName, FuncId, ir, stack_address};
use ir::{InstructionData as Data, Opcode as Op, types::I64};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn same_names(caller: &ir::Function, body: &ir::Function) -> bool {
    body.global_values.values().all(|gv| {
        let ir::GlobalValueData::Symbol {
            name: ExternalName::User(r),
            ..
        } = gv
        else {
            return false;
        };
        let wanted = body.params.user_named_funcs().get(*r);
        wanted.is_some() && caller.params.user_named_funcs().get(*r) == wanted
    })
}

pub(super) fn constant(dfg: &ir::DataFlowGraph, v: ir::Value) -> bool {
    matches!(dfg.value_def(dfg.resolve_aliases(v)),ir::ValueDef::Result(i,0) if dfg.insts[i].opcode()==Op::Iconst)
}

impl Candidates {
    pub(in crate::compiler::native) fn prepare_literals(
        &self,
        f: &mut ir::Function,
        stats: &mut super::super::optimize::Stats,
    ) -> BTreeMap<FuncId, ir::Function> {
        let mut prepared = BTreeMap::new();
        stats.visits += f.dfg.ext_funcs.len();
        for call in f.dfg.ext_funcs.values() {
            let ExternalName::User(r) = call.name else {
                continue;
            };
            let name = &f.params.user_named_funcs()[r];
            if name.namespace != 0 {
                continue;
            }
            let id = FuncId::from_u32(name.index);
            let Some(candidate) = self.bodies.get(&id) else {
                continue;
            };
            let leaf = &candidate.body;
            if !leaf.dfg.ext_funcs.is_empty()
                || leaf.signature.params.len() != 1
                || leaf.global_values.is_empty()
                || leaf.global_values.len() > 8
                || same_names(f, leaf)
            {
                continue;
            }
            prepared.insert(id, leaf.clone());
            if prepared.len() >= 4 {
                break;
            }
        }
        if prepared.is_empty() {
            return prepared;
        }
        stats.visits += f.dfg.num_insts();
        stats.loads += promote(f);
        stats.prepared = prepared.len();
        for body in prepared.values_mut() {
            stats.visits += body.dfg.num_insts();
            stats.loads += promote(body);
            for gv in body.stencil.global_values.values_mut() {
                let ir::GlobalValueData::Symbol {
                    name: ExternalName::User(r),
                    ..
                } = gv
                else {
                    unreachable!()
                };
                *r = f
                    .params
                    .ensure_user_func_name(body.params.user_named_funcs()[*r].clone());
            }
        }
        prepared
    }
}

// Only an ordinary, unaliased word initialized once in the entry block.
// Reject other uses of its address including passing it as a block argument.
fn promote(f: &mut ir::Function) -> usize {
    promote_words(f, 8)
}

// A capture record may contain several words. Each must be initialized
// separately, and any escape or overlapping access rejects the entire slot.
pub(super) fn promote_words(f: &mut ir::Function, max_bytes: u32) -> usize {
    let Some(entry) = f.layout.entry_block() else {
        return 0;
    };
    let mut refused = BTreeSet::new();
    let mut stores = BTreeMap::new();
    let mut loads = Vec::new();
    let mut updates = BTreeMap::<_, BTreeMap<_, _>>::new();
    let dfg = &f.dfg;
    for b in f.layout.blocks() {
        for i in f.layout.block_insts(b) {
            let data = dfg.insts[i];
            if let Some(slot) = data.stack_slot()
                && data.opcode() != Op::StackAddr
            {
                refused.insert(slot);
            }
            for (j, v) in dfg.inst_values(i).enumerate() {
                let Some((slot, base)) = stack_address(dfg, v) else {
                    continue;
                };
                let size = f.sized_stack_slots[slot].size;
                if size > max_bytes || size % 8 != 0 {
                    continue;
                }
                let word = |offset: ir::immediates::Offset32| {
                    let start =
                        u32::try_from(base.checked_add(i64::from(i32::from(offset)))?).ok()?;
                    (start % 8 == 0 && start.checked_add(8)? <= size).then_some((slot, start))
                };
                match data {
                    Data::Binary {
                        opcode: Op::Iadd, ..
                    } if j == 0 && stack_address(dfg, dfg.first_result(i)).is_some() => continue,
                    Data::Store {
                        opcode: Op::Store,
                        flags,
                        offset,
                        args,
                    } if j == 1
                        && dfg.value_type(args[0]) == I64
                        && dfg.mem_flags[flags] == ir::MemFlagsData::new() =>
                    {
                        if let Some(key) = word(offset) {
                            if b == entry {
                                if stores.insert(key, args[0]).is_none() {
                                    continue;
                                }
                            } else if max_bytes > 8 && stores.contains_key(&key) {
                                updates.entry(key).or_default().insert(i, args[0]);
                                continue;
                            }
                        }
                    }
                    Data::Load {
                        opcode: Op::Load,
                        flags,
                        offset,
                        ..
                    } if dfg.value_type(dfg.first_result(i)) == I64
                        && dfg.mem_flags[flags] == ir::MemFlagsData::new() =>
                    {
                        if let Some(key) = word(offset)
                            && let Some(&value) = stores.get(&key)
                        {
                            loads.push((key, i, value));
                            continue;
                        }
                    }
                    _ => {}
                }
                refused.insert(slot);
            }
        }
    }
    // A changing field needs a value at every control-flow join. Bound
    // growth independently of the number of possible environment fields.
    updates.retain(|(slot, _), _| !refused.contains(slot));
    let mut count = 0;
    if !updates.is_empty() {
        let mut incoming = BTreeMap::<_, usize>::new();
        let mut edges = 0;
        for block in f.layout.blocks() {
            for inst in f.layout.block_insts(block) {
                let data = dfg.insts[inst];
                let targets = data.branch_destination(&dfg.jump_tables, &dfg.exception_tables);
                if !targets.is_empty() && !matches!(data, Data::Jump { .. } | Data::Brif { .. }) {
                    return 0;
                }
                for target in targets {
                    *incoming.entry(target.block(&dfg.value_lists)).or_default() += 1;
                    edges += 1;
                }
            }
        }
        if incoming.contains_key(&entry) || updates.len() > 4 || edges * updates.len() > 128 {
            return 0;
        }
        for (&key, writes) in &updates {
            let reads: BTreeSet<_> = loads
                .iter()
                .filter_map(|&(k, i, _)| (k == key).then_some(i))
                .collect();
            if reads.is_empty() {
                continue;
            }
            carry_word(f, entry, stores[&key], &incoming, writes, &reads);
            count += reads.len();
        }
    }
    for (key, i, value) in loads {
        if refused.contains(&key.0) || updates.contains_key(&key) {
            continue;
        }
        replace_read(f, i, value);
        count += 1;
    }
    count
}

fn replace_read(f: &mut ir::Function, i: ir::Inst, value: ir::Value) {
    let result = f.dfg.first_result(i);
    f.dfg.clear_results(i);
    f.dfg.change_to_alias(result, value);
    f.layout.remove_inst(i);
}

// Thread the latest assignment along each edge. A forward edge to a
// single-predecessor block can use the assignment directly. Joins and
// backwards edges receive a block parameter, filled after the walk.
fn carry_word(
    f: &mut ir::Function,
    entry: ir::Block,
    initial: ir::Value,
    incoming: &BTreeMap<ir::Block, usize>,
    writes: &BTreeMap<ir::Inst, ir::Value>,
    reads: &BTreeSet<ir::Inst>,
) {
    let mut known = BTreeMap::from([(entry, initial)]);
    let mut parameters = BTreeSet::new();
    let mut branches = Vec::new();
    let mut replacements = Vec::new();
    let dfg = &mut f.stencil.dfg;
    for block in f.stencil.layout.blocks() {
        let mut current = known.get(&block).copied().unwrap_or_else(|| {
            parameters.insert(block);
            dfg.append_block_param(block, I64)
        });
        for i in f.stencil.layout.block_insts(block) {
            if let Some(&value) = writes.get(&i) {
                current = value;
            } else if reads.contains(&i) {
                replacements.push((i, current));
            }
            let targets = dfg.insts[i].branch_destination(&dfg.jump_tables, &dfg.exception_tables);
            if !targets.is_empty() {
                branches.push((i, current));
                for target in targets {
                    let dest = target.block(&dfg.value_lists);
                    if incoming[&dest] == 1 {
                        known.insert(dest, current);
                    }
                }
            }
        }
    }
    for (i, value) in branches {
        for target in
            dfg.insts[i].branch_destination_mut(&mut dfg.jump_tables, &mut dfg.exception_tables)
        {
            if parameters.contains(&target.block(&dfg.value_lists)) {
                target.append_argument(value, &mut dfg.value_lists);
            }
        }
    }
    for (i, value) in replacements {
        replace_read(f, i, value);
    }
}

#[test]
fn forward_only_private_initialized_words() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, MemFlagsData, StackSlotData, StackSlotKind};
    for case in ["private", "reassign", "partial", "escape", "late", "alias"] {
        let mut f = ir::Function::new();
        let entry = f.dfg.make_block();
        let next = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(next);
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let ptr = pos.ins().stack_addr(I64, slot, 0);
        let value = pos.ins().iconst(I64, 37);
        let flags = MemFlagsData::new();
        if case != "late" {
            pos.ins().store(flags, value, ptr, 0);
        }
        pos.ins().jump(next, &[]);
        pos.goto_bottom(next);
        match case {
            "reassign" | "late" => {
                pos.ins().store(flags, value, ptr, 0);
            }
            "partial" => {
                pos.ins().istore8(flags, value, ptr, 1);
            }
            "escape" => {
                pos.ins().store(flags, ptr, value, 0);
            }
            "alias" => {
                let other = pos.ins().iadd(ptr, value);
                pos.ins().store(flags, value, other, 0);
            }
            _ => {}
        }
        let read = pos.ins().load(I64, flags, ptr, 0);
        pos.ins().return_(&[read]);
        assert_eq!(promote(&mut f), usize::from(case == "private"), "{case}");
        assert_eq!(f.dfg.resolve_aliases(read) == value, case == "private");
    }
}
