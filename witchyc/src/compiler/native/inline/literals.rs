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
    let Some(entry) = f.layout.entry_block() else {
        return 0;
    };
    let mut refused = BTreeSet::new();
    let mut stores = BTreeMap::new();
    let mut loads = Vec::new();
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
                if f.sized_stack_slots[slot].size != 8 {
                    continue;
                }
                match data {
                    Data::Binary {
                        opcode: Op::Iadd, ..
                    } if j == 0 && stack_address(dfg, dfg.first_result(i)).is_some() => continue,
                    Data::Store {
                        opcode: Op::Store,
                        flags,
                        offset,
                        args,
                    } if b == entry
                        && j == 1
                        && base == 0
                        && i32::from(offset) == 0
                        && dfg.value_type(args[0]) == I64
                        && dfg.mem_flags[flags] == ir::MemFlagsData::new()
                        && !stores.contains_key(&slot) =>
                    {
                        stores.insert(slot, args[0]);
                        continue;
                    }
                    Data::Load {
                        opcode: Op::Load,
                        flags,
                        offset,
                        ..
                    } if base == 0
                        && i32::from(offset) == 0
                        && dfg.value_type(dfg.first_result(i)) == I64
                        && dfg.mem_flags[flags] == ir::MemFlagsData::new()
                        && stores.contains_key(&slot) =>
                    {
                        loads.push((slot, i));
                        continue;
                    }
                    _ => {}
                }
                refused.insert(slot);
            }
        }
    }
    let mut count = 0;
    for (slot, i) in loads {
        if refused.contains(&slot) {
            continue;
        }
        let result = f.dfg.first_result(i);
        f.dfg.clear_results(i);
        f.dfg.change_to_alias(result, stores[&slot]);
        f.layout.remove_inst(i);
        count += 1;
    }
    count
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
