use cranelift_codegen::{flowgraph::ControlFlowGraph, ir};
use std::collections::{BTreeMap, BTreeSet};

// A flattened two-word value can cross multiple inlined return slots.
// Undo only the exact reconstruction of both lanes of the same SSA value.
fn reassembled(dfg: &ir::DataFlowGraph, inst: ir::Inst) -> Option<ir::Value> {
    use ir::{InstructionData as Data, Opcode as Op, ValueDef};
    let Data::TernaryImm8 {
        opcode: Op::Insertlane,
        args: [base, high],
        imm: 1,
    } = dfg.insts[inst]
    else {
        return None;
    };
    let ty = dfg.value_type(dfg.first_result(inst));
    if ty != ir::types::I64X2 {
        return None;
    }
    let ValueDef::Result(splat, 0) = dfg.value_def(dfg.resolve_aliases(base)) else {
        return None;
    };
    let Data::Unary {
        opcode: Op::Splat,
        arg: low,
    } = dfg.insts[splat]
    else {
        return None;
    };
    let source = |v, lane| {
        let ValueDef::Result(extract, 0) = dfg.value_def(dfg.resolve_aliases(v)) else {
            return None;
        };
        let Data::BinaryImm8 {
            opcode: Op::Extractlane,
            arg,
            imm,
        } = dfg.insts[extract]
        else {
            return None;
        };
        (imm == lane && dfg.value_type(arg) == ty).then(|| dfg.resolve_aliases(arg))
    };
    let v = source(low, 0)?;
    (source(high, 1)? == v).then_some(v)
}

// Inlining can expose both sides of an aggregate copy. Along a linear block sequence, forward
// an exact stack load from an earlier store. Clear the tracked stores whenever
// an instruction can write through an address we cannot resolve.
pub(super) fn forward_stack_loads(function: &mut ir::Function) {
    use ir::{InstructionData, MemFlagsData, Opcode};

    let cfg = ControlFlowGraph::with_function(function);
    let stack = &function.stencil.sized_stack_slots;
    let layout = &mut function.stencil.layout;
    let dfg = &mut function.stencil.dfg;
    let mut stores = BTreeMap::<(ir::StackSlot, u32), (ir::Value, u32)>::new();
    let mut block = layout.entry_block();
    let mut previous = None;
    while let Some(current) = block {
        block = layout.next_block(current);
        let mut predecessors = cfg.pred_iter(current);
        let linear = previous.is_some()
            && predecessors.next().map(|p| p.block) == previous
            && predecessors.next().is_none();
        if !linear {
            stores.clear();
        }
        previous = Some(current);
        let mut instruction = layout.first_inst(current);
        while let Some(inst) = instruction {
            instruction = layout.next_inst(inst);
            if let Some(vector) = reassembled(dfg, inst) {
                let result = dfg.first_result(inst);
                dfg.clear_results(inst);
                dfg.change_to_alias(result, vector);
                layout.remove_inst(inst);
                continue;
            }
            let data = dfg.insts[inst];
            let access = match data {
                InstructionData::Load {
                    opcode: Opcode::Load,
                    arg,
                    offset,
                    flags,
                } if dfg.mem_flags[flags] == MemFlagsData::new() => {
                    Some((arg, i32::from(offset), dfg.first_result(inst), false))
                }
                InstructionData::Store {
                    opcode: Opcode::Store,
                    args,
                    offset,
                    flags,
                } if dfg.mem_flags[flags] == MemFlagsData::new() => {
                    Some((args[1], i32::from(offset), args[0], true))
                }
                _ => None,
            };
            let resolved = access.and_then(|(address, displacement, value, store)| {
                let (stack_slot, address_offset) = stack_address(dfg, address)?;
                let start =
                    u32::try_from(address_offset.checked_add(i64::from(displacement))?).ok()?;
                let end = start.checked_add(dfg.value_type(value).bytes())?;
                if end > stack[stack_slot].size {
                    return None;
                }
                Some((stack_slot, start, end, value, store))
            });
            if let Some((slot, start, end, value, is_store)) = resolved {
                if is_store {
                    stores.retain(|&(other_slot, other_start), &mut (_, other_end)| {
                        slot != other_slot || end <= other_start || other_end <= start
                    });
                    if stores.len() == 16 {
                        stores.clear();
                    }
                    stores.insert((slot, start), (value, end));
                } else if let Some(&(stored, stored_end)) = stores.get(&(slot, start))
                    && end == stored_end
                    && dfg.value_type(value) == dfg.value_type(stored)
                {
                    dfg.clear_results(inst);
                    dfg.change_to_alias(value, stored);
                    layout.remove_inst(inst);
                }
            } else {
                let opcode = data.opcode();
                if opcode.can_store() || opcode.is_call() || opcode.other_side_effects() {
                    stores.clear();
                }
            }
        }
    }
}

pub(super) fn stack_address(
    dfg: &ir::DataFlowGraph,
    base: ir::Value,
) -> Option<(ir::StackSlot, i64)> {
    field_address(dfg, base, false)
}

// Indexed fixed-array places use a scaled offset even for literal
// subscripts. Accept only a complete, total constant expression.
pub(in crate::compiler::native) fn scaled(dfg: &ir::DataFlowGraph, v: ir::Value, typed: bool) -> Option<i64> {
    use ir::{InstructionData as Data, Opcode as Op, ValueDef};
    let literal = |x| {
        let ValueDef::Result(i, _) = dfg.value_def(dfg.resolve_aliases(x)) else {
            return None;
        };
        let Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } = dfg.insts[i]
        else {
            return None;
        };
        Some(i64::from(imm))
    };
    if let Some(value) = literal(v) {
        return Some(value);
    }
    if !typed || dfg.value_type(v) != ir::types::I64 {
        return None;
    }
    let ValueDef::Result(i, _) = dfg.value_def(dfg.resolve_aliases(v)) else {
        return None;
    };
    let Data::Binary { opcode, args } = dfg.insts[i] else {
        return None;
    };
    let index = literal(args[0])?;
    let amount = literal(args[1])?;
    match opcode {
        Op::Ishl if (0..63).contains(&amount) => index.checked_mul(1i64 << amount),
        Op::Imul => index.checked_mul(amount),
        _ => None,
    }
}

pub(in crate::compiler::native) fn field_address(
    dfg: &ir::DataFlowGraph,
    mut base: ir::Value,
    typed: bool,
) -> Option<(ir::StackSlot, i64)> {
    use ir::{InstructionData, Opcode, ValueDef};

    let mut displacement = 0_i64;
    // Stack places normally have one constant index. Bound the amount of
    // address analysis per operand even for deeply nested source places.
    for _ in 0..8 {
        let ValueDef::Result(inst, _) = dfg.value_def(dfg.resolve_aliases(base)) else {
            return None;
        };
        match dfg.insts[inst] {
            InstructionData::StackAddr {
                opcode: Opcode::StackAddr,
                stack_slot,
                offset,
            } => {
                return Some((
                    stack_slot,
                    displacement.checked_add(i64::from(i32::from(offset)))?,
                ));
            }
            InstructionData::Binary {
                opcode: Opcode::Iadd,
                args,
            } => {
                displacement = displacement.checked_add(scaled(dfg, args[1], typed)?)?;
                base = args[0];
            }
            _ => return None,
        }
    }
    None
}

// A stack temporary with no reads and no escaping addresses is private to this
// function. Drop only ordinary stores wholly within such a slot.
pub(super) fn remove_unobserved_stack_stores(function: &mut ir::Function, typed: bool) {
    use ir::{InstructionData, MemFlagsData, Opcode};

    let stencil = &mut function.stencil;
    let mut observed = BTreeSet::new();
    let mut stores = Vec::new();
    for block in stencil.layout.blocks() {
        for inst in stencil.layout.block_insts(block) {
            let data = stencil.dfg.insts[inst];
            // Any instruction directly naming a slot other than stack_addr
            // may observe it without going through an SSA address.
            if let InstructionData::StackAddr {
                opcode, stack_slot, ..
            } = data
                && opcode != Opcode::StackAddr
            {
                observed.insert(stack_slot);
            }
            for (index, argument) in stencil.dfg.inst_values(inst).enumerate() {
                let Some((slot, base)) = field_address(&stencil.dfg, argument, typed) else {
                    continue;
                };
                match data {
                    InstructionData::Binary {
                        opcode: Opcode::Iadd,
                        ..
                    } if index == 0
                        && field_address(&stencil.dfg, stencil.dfg.first_result(inst), typed)
                            .is_some() => {}
                    InstructionData::Store {
                        opcode: Opcode::Store,
                        args,
                        offset,
                        flags,
                    } if index == 1
                        && stencil.dfg.mem_flags[flags] == MemFlagsData::new()
                        && base
                            .checked_add(i64::from(i32::from(offset)))
                            .and_then(|start| u32::try_from(start).ok())
                            .and_then(|start| {
                                start.checked_add(stencil.dfg.value_type(args[0]).bytes())
                            })
                            .is_some_and(|end| end <= stencil.sized_stack_slots[slot].size) =>
                    {
                        stores.push((inst, slot));
                    }
                    _ => {
                        observed.insert(slot);
                    }
                }
            }
        }
    }
    for (inst, slot) in stores {
        if !observed.contains(&slot) {
            stencil.layout.remove_inst(inst);
        }
    }
}

#[test]
fn reconstruct_only_matching_vector_lanes() {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, types::I64X2},
    };
    for (lo, hi, same) in [(0, 1, true), (0, 1, false), (1, 0, true), (0, 0, true)] {
        let mut f = ir::Function::new();
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        let a = f.dfg.append_block_param(block, I64X2);
        let b = f.dfg.append_block_param(block, I64X2);
        let mut cursor = FuncCursor::new(&mut f);
        cursor.goto_bottom(block);
        let low = cursor.ins().extractlane(a, lo);
        let high = cursor.ins().extractlane(if same { a } else { b }, hi);
        let base = cursor.ins().splat(I64X2, low);
        let result = cursor.ins().insertlane(base, high, 1);
        cursor.ins().return_(&[result]);
        forward_stack_loads(&mut f);
        assert_eq!(
            f.dfg.resolve_aliases(result) == a,
            same && lo == 0 && hi == 1
        );
    }
}
