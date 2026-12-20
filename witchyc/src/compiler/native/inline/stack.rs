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

// When several returns feed one continuation, the last store on each
// incoming edge may define the field read there. Only inspect a bounded
// suffix of ordinary stores and pure operations. Resolve every edge
// before adding any argument. The escape scan separately decides
// whether the original stores are still observable.
fn incoming_field(
    d: &mut ir::DataFlowGraph,
    layout: &ir::Layout,
    cfg: &ControlFlowGraph,
    block: ir::Block,
    field: (ir::StackSlot, u32, u32),
    ty: ir::Type,
    left: &mut usize,
) -> Option<ir::Value> {
    use ir::{InstructionData as Data, MemFlagsData, Opcode as Op};
    if Some(block) == layout.entry_block() || d.block_params(block).len() >= 16 {
        return None;
    }
    let (slot, start, end) = field;
    let mut inputs = [None; 4];
    for (n, p) in cfg.pred_iter(block).enumerate() {
        if n == inputs.len() || p.block == block || !matches!(d.insts[p.inst], Data::Jump { .. }) {
            return None;
        }
        let mut i = p.inst;
        for _ in 0..24 {
            *left = left.checked_sub(1)?;
            i = layout.prev_inst(i)?;
            match d.insts[i] {
                Data::Store { opcode: Op::Store, flags, offset, args: [value, address] }
                    if d.mem_flags[flags] == MemFlagsData::new() =>
                {
                    let (other, base) = stack_address(d, address)?;
                    if slot != other { return None; }
                    let at = u32::try_from(base.checked_add(i64::from(i32::from(offset)))?).ok()?;
                    let stop = at.checked_add(d.value_type(value).bytes())?;
                    if stop <= start || end <= at {
                        continue;
                    }
                    if at != start || stop != end || d.value_type(value) != ty {
                        return None;
                    }
                    inputs[n] = Some((p.inst, value));
                    break;
                }
                data if matches!(data.opcode(), Op::Iconst | Op::StackAddr | Op::Iadd | Op::Uextend | Op::Ireduce) => {}
                _ => return None,
            }
        }
        inputs[n]?;
    }
    inputs[1]?;
    let joined = d.append_block_param(block, ty);
    for (edge, value) in inputs.into_iter().flatten() {
        let Data::Jump { destination, .. } = &mut d.insts[edge] else { unreachable!() };
        destination.append_argument(value, &mut d.value_lists);
    }
    Some(joined)
}

// Inlining can expose both sides of an aggregate copy. Along a linear block sequence, forward
// an exact stack load from an earlier store. Clear the tracked stores whenever
// an instruction can write through an address we cannot resolve.
pub(super) fn forward_stack_loads(
    function: &mut ir::Function, results: &[ir::StackSlot], left: &mut usize,
) -> usize {
    use ir::{InstructionData, MemFlagsData, Opcode};

    let cfg = ControlFlowGraph::with_function(function);
    let stack = &function.stencil.sized_stack_slots;
    let layout = &mut function.stencil.layout;
    let dfg = &mut function.stencil.dfg;
    let mut stores = BTreeMap::<(ir::StackSlot, u32), (ir::Value, u32)>::new();
    let mut block = layout.entry_block();
    let mut previous = None;
    let mut joined = 0;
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
        // A store, call or other effect in the continuation ends the
        // group of reloads that can use predecessor definitions.
        let mut entering = !results.is_empty() && !linear;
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
                    entering = false;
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
                } else if entering && joined < 16 && *left != 0 && results.contains(&slot)
                    && let Some(stored) = incoming_field(dfg, layout, &cfg, current,
                        (slot, start, end), dfg.value_type(value), left)
                {
                    dfg.clear_results(inst);
                    dfg.change_to_alias(value, stored);
                    layout.remove_inst(inst);
                    joined += 1;
                }
            } else {
                let opcode = data.opcode();
                if opcode.can_store() || opcode.is_call() || opcode.other_side_effects() {
                    stores.clear();
                }
                if entering && !matches!(opcode,
                    Opcode::StackAddr | Opcode::Iconst | Opcode::Iadd | Opcode::Uextend | Opcode::Ireduce)
                {
                    entering = false;
                }
            }
        }
    }
    joined
}

// An inlined result initially joins both the successful and failing
// stores. Threading the known tag can then expose a single definition
// along one arm. Follow only unique reachable edges, keeping the exact
// width and refusing mixed stores, overlaps and unknown clobbers.
pub(in crate::compiler::native) fn forward_arm_fields(
    f: &mut ir::Function, flow: &crate::compiler::native::alias::Flow,
    slots: &[ir::StackSlot], left: &mut usize,
) -> usize {
    use ir::{InstructionData as Data, MemFlagsData, Opcode as Op};
    let d = &f.dfg;
    let cost = d.num_insts();
    if slots.is_empty() || 2 * cost > *left { return 0 }
    *left -= 2 * cost;
    let mut pending = Vec::new();
    let range = |addr, offset: i32, ty: ir::Type| {
        let (slot, base) = stack_address(d, addr)?;
        let start = u32::try_from(base.checked_add(i64::from(offset))?).ok()?;
        let end = start.checked_add(ty.bytes())?;
        (end <= f.sized_stack_slots[slot].size).then_some((slot, start, end))
    };
    'walk: for b in f.layout.blocks() {
        if !flow.domtree.is_reachable(b) { continue }
        for load in f.layout.block_insts(b) {
            let Data::Load { opcode: Op::Load, arg, flags, offset } = d.insts[load] else { continue };
            if d.mem_flags[flags] != MemFlagsData::new() { continue }
            let result = d.first_result(load);
            let ty = d.value_type(result);
            let Some((slot, start, end)) = range(arg, offset.into(), ty) else { continue };
            if !slots.contains(&slot) { continue }
            let (mut block, mut cursor) = (b, load);
            for _ in 0..40 {
                if *left == 0 { break 'walk }
                *left -= 1;
                if let Some(prev) = f.layout.prev_inst(cursor) {
                    cursor = prev;
                } else {
                    let mut pred = None;
                    for edge in flow.cfg.pred_iter(block) {
                        if *left == 0 { break 'walk }
                        *left -= 1;
                        if !flow.domtree.is_reachable(edge.block) { continue }
                        if pred.replace(edge).is_some() { pred = None; break }
                    }
                    let Some(edge) = pred else { break };
                    block = edge.block;
                    cursor = edge.inst;
                }
                if let Data::Store { opcode: Op::Store, flags, args: [value, addr], offset } = d.insts[cursor]
                    && d.mem_flags[flags] == MemFlagsData::new()
                {
                    let Some((other, at, stop)) = range(addr, offset.into(), d.value_type(value)) else { break };
                    if other != slot || end <= at || stop <= start { continue }
                    if start == at && end == stop && ty == d.value_type(value)
                        && flow.domtree.dominates(cursor, load, &f.layout)
                    {
                        pending.push((load, value));
                    }
                    break;
                }
                if crate::compiler::native::reads::barrier(f, cursor) { break }
            }
            if pending.len() >= 16 { break 'walk }
        }
    }
    let removed = pending.len();
    for (load, source) in pending {
        let result = f.dfg.first_result(load);
        let source = f.dfg.resolve_aliases(source);
        f.dfg.clear_results(load);
        f.dfg.change_to_alias(result, source);
        f.layout.remove_inst(load);
    }
    if removed != 0 { remove_unobserved_stack_stores(f, false); }
    removed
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
            if let Some(stack_slot) = data.stack_slot()
                && data.opcode() != Opcode::StackAddr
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
        if stencil.sized_stack_slots[slot].key.is_none() && !observed.contains(&slot) {
            stencil.layout.remove_inst(inst);
        }
    }
}

#[test]
fn active_payload_needs_one_reaching_store_of_the_exact_width() {
    use crate::compiler::native::alias::Flow;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, types::I64},
        isa::CallConv, settings, verify_function,
    };
    let flags = settings::Flags::new(settings::builder());
    for case in ["exact", "dead", "join", "partial", "overlap", "unknown", "call", "fence", "unlisted", "budget"] {
        let mut f = ir::Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let callee = f.import_signature(Signature::new(CallConv::SystemV));
        let [entry, hit, miss, use_field] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let arg = f.dfg.append_block_param(entry, I64);
        let mode = MemFlagsData::new();
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let base = pos.ins().stack_addr(I64, slot, 0);
        if case == "dead" {
            pos.ins().jump(hit, &[]);
        } else {
            pos.ins().brif(arg, hit, &[], miss, &[]);
        }
        pos.goto_bottom(hit);
        let value = pos.ins().iadd(arg, arg);
        pos.ins().store(mode, value, base, 8);
        pos.ins().store(mode, arg, base, 0);
        match case {
            "partial" => { pos.ins().istore32(mode, arg, base, 8); }
            "overlap" => { pos.ins().store(mode, arg, base, 4); }
            "unknown" => { pos.ins().store(mode, value, arg, 0); }
            "call" => { pos.ins().call_indirect(callee, arg, &[]); }
            _ => {}
        }
        pos.ins().jump(use_field, &[]);
        pos.goto_bottom(miss);
        if matches!(case, "join" | "dead") {
            pos.ins().jump(use_field, &[]);
        } else {
            pos.ins().return_(&[arg]);
        }
        pos.goto_bottom(use_field);
        if case == "fence" { pos.ins().fence(); }
        let read = pos.ins().load(I64, mode, base, 8);
        pos.ins().return_(&[read]);
        verify_function(&f, &flags).unwrap();
        let original = f.display().to_string();
        let flow = Flow::control_only(&f);
        let slots = [slot];
        let mut budget = if case == "budget" { 3 } else { 128 };
        let count = forward_arm_fields(&mut f, &flow, if case == "unlisted" { &[] } else { &slots }, &mut budget);
        assert_eq!(count, usize::from(matches!(case, "exact" | "dead")), "{case}");
        verify_function(&f, &flags).unwrap();
        if count != 0 {
            assert_eq!(f.dfg.resolve_aliases(read), value);
        } else {
            assert_eq!(f.display().to_string(), original, "{case}");
        }
    }
}

#[test]
fn forwarding_a_result_at_a_join_requires_every_definition() {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, types::I64},
        isa::CallConv, settings, verify_function,
    };
    let flags = settings::Flags::new(settings::builder());
    for case in ["both", "observer", "missing", "partial", "unknown", "call", "fence", "unlisted", "budget"] {
        let mut f = ir::Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let callee = f.import_signature(Signature::new(CallConv::SystemV));
        let [entry, left, right, joined] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let arg = f.dfg.append_block_param(entry, I64);
        let mode = MemFlagsData::new();
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let base = pos.ins().stack_addr(I64, slot, 0);
        pos.ins().brif(arg, left, &[], right, &[]);
        let edges = [left, right].map(|b| {
            pos.goto_bottom(b);
            let value = pos.ins().iconst(I64, if b == left { 3 } else { 8 });
            if b == left || case != "missing" {
                pos.ins().store(mode, value, base, 0);
            }
            pos.ins().store(mode, arg, base, 8);
            if b == right {
                match case {
                    "partial" => { pos.ins().istore32(mode, arg, base, 4); }
                    "unknown" => { pos.ins().store(mode, value, arg, 0); }
                    "call" => { pos.ins().call_indirect(callee, arg, &[]); }
                    _ => {}
                }
            }
            (pos.ins().jump(joined, &[]), value)
        });
        pos.goto_bottom(joined);
        if case == "fence" {
            pos.ins().fence();
        }
        let read = pos.ins().load(I64, mode, base, 0);
        let result = if case == "observer" {
            let other = pos.ins().stack_load(I64, I64, slot, 8);
            pos.ins().iadd(read, other)
        } else {
            read
        };
        pos.ins().return_(&[result]);
        verify_function(&f, &flags).unwrap();
        let original = f.display().to_string();
        let mut budget = if case == "budget" { 3 } else { 128 };
        let slots = [slot];
        let count = forward_stack_loads(&mut f, if case == "unlisted" { &[] } else { &slots }, &mut budget);
        assert_eq!(count, usize::from(matches!(case, "both" | "observer")), "{case}");
        verify_function(&f, &flags).unwrap();
        if count == 1 {
            assert_eq!(f.dfg.block_params(joined), &[f.dfg.resolve_aliases(read)]);
            for (edge, value) in edges {
                let ir::InstructionData::Jump { destination, .. } = f.dfg.insts[edge] else { panic!() };
                assert!(destination.args(&f.dfg.value_lists).eq([value.into()]));
            }
            remove_unobserved_stack_stores(&mut f, false);
            let stores = f.layout.blocks().flat_map(|b| f.layout.block_insts(b))
                .filter(|&i| f.dfg.insts[i].opcode() == ir::Opcode::Store).count();
            assert_eq!(stores, if case == "observer" { 4 } else { 0 });
            verify_function(&f, &flags).unwrap();
        } else {
            assert_eq!(f.display().to_string(), original, "{case}");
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
        forward_stack_loads(&mut f, &[], &mut 0);
        assert_eq!(
            f.dfg.resolve_aliases(result) == a,
            same && lo == 0 && hi == 1
        );
    }
}
