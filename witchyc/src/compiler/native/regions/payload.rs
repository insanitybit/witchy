//! A taken record may be matched after its owner updates a cursor.
//! Separate that update while the typed allocation is still available.
//! After inlining, delay each accessible field until the branch using it.
//! Both steps preserve the original range, tag and initialization checks.
use super::{Block, Data, Function, Inst, Op, Value, ValueDef, direct_place};
use crate::compiler::native::reads;
use cranelift_codegen::ir::MemFlagsData;

pub(in crate::compiler::native) struct Take {
    pub handle: Value,
    pub address: Value,
    pub last: Value,
}

fn load(f: &Function, i: Inst) -> Option<Value> {
    let Data::Load { opcode: Op::Load, flags, arg, .. } = f.dfg.insts[i] else {
        return None;
    };
    (f.dfg.mem_flags[flags].with_alias_region(None) == MemFlagsData::new().with_notrap()).then_some(arg)
}

// This runs on freshly lowered instructions, before any rewriting or
// inlining. An allocation cannot contain the record that owns it. The
// two addresses must be constant projections of the same parameter.
// Do not infer disjointness from an arbitrary pair of integer addresses.
fn separate(f: &mut Function, take: &Take) -> Option<usize> {
    let d = &f.dfg;
    let ValueDef::Result(handle, 0) = d.value_def(d.resolve_aliases(take.handle)) else { return None };
    let Data::Load { opcode: Op::Load, arg, offset, .. } = d.insts[handle] else { return None };
    let (base, _, start) = direct_place(f, None, arg)?;
    let owner = start.checked_add(i64::from(i32::from(offset)))?;
    let ValueDef::Result(last, 0) = d.value_def(take.last) else { return None };
    let mut group = Vec::new();
    let mut prev = Some(last);
    while let Some(i) = prev {
        if group.len() == 16 || load(f, i) != Some(take.address) {
            break;
        }
        group.push(i);
        prev = f.layout.prev_inst(i);
    }
    if group.is_empty() {
        return None;
    }
    let mut cursor = last;
    for _ in 0..8 {
        cursor = f.layout.next_inst(cursor)?;
        if d.inst_values(cursor).any(|v| {
            matches!(d.value_def(d.resolve_aliases(v)),
            ValueDef::Result(i, _) if group.contains(&i))
        }) {
            return None;
        }
        let data = d.insts[cursor];
        if matches!(data.opcode(), Op::Iconst | Op::Iadd | Op::Isub) {
            continue;
        }
        let Data::Store { opcode: Op::Store, args: [value, addr], flags, offset } = data else { return None };
        if d.mem_flags[flags] != MemFlagsData::new() {
            return None;
        }
        let (root, _, delta) = direct_place(f, None, addr)?;
        let at = delta.checked_add(i64::from(i32::from(offset)))?;
        if root != base
            || at < 0
            || owner < 0
            || (at < owner.checked_add(8)? && owner < at.checked_add(i64::from(d.value_type(value).bytes()))?)
        {
            return None;
        }
        let before = f.layout.next_inst(cursor)?;
        for &i in group.iter().rev() {
            f.layout.remove_inst(i);
            f.layout.insert_inst(i, before);
        }
        return Some(group.len());
    }
    None
}

pub(in crate::compiler::native) fn prepare(f: &mut Function, takes: &[Take], budget: &mut usize) -> usize {
    let mut separated = 0;
    for take in takes {
        let Some(remaining) = budget.checked_sub(48) else { break };
        *budget = remaining;
        separated += separate(f, take).unwrap_or(0);
    }
    separated
}

#[derive(Default, Clone, Copy)]
enum Use {
    #[default]
    None,
    Arm(Block),
    Many,
}

fn conditional(f: &Function, start: Inst, arm: Block, incoming: &[u8], budget: &mut usize) -> Option<Inst> {
    let d = &f.dfg;
    let mut next = f.layout.next_inst(start);
    for _ in 0..48 {
        *budget = budget.checked_sub(1)?;
        let i = next?;
        let data = d.insts[i];
        let targets = data.branch_destination(&d.jump_tables, &d.exception_tables);
        match data.opcode() {
            Op::Jump => {
                let dest = targets[0].block(&d.value_lists);
                if dest == arm || incoming[dest.as_u32() as usize] != 1 {
                    return None;
                }
                next = f.layout.first_inst(dest);
            }
            Op::Brif => {
                if incoming[arm.as_u32() as usize] == 1 && targets.iter().any(|t| t.block(&d.value_lists) == arm) {
                    return f.layout.first_inst(arm);
                }
                return None;
            }
            op if op.is_terminator() || reads::barrier(f, i) || op.other_side_effects() => return None,
            _ => next = f.layout.next_inst(i),
        }
    }
    None
}

pub(in crate::compiler::native) fn place(f: &mut Function, budget: &mut usize) -> usize {
    let d = &f.dfg;
    let n = d.num_insts();
    if !(10..=2048).contains(&n)
        || n > *budget
        || !(3..=512).contains(&d.num_blocks())
        || d.num_values() > 4096
        || d.mem_flags.get(MemFlagsData::new().with_notrap()).is_none()
    {
        return 0;
    }
    *budget -= n;
    let mut uses = vec![Use::None; d.num_values()];
    let mut incoming = vec![0u8; d.num_blocks()];
    let mut reads = Vec::new();
    for block in f.layout.blocks() {
        for i in f.layout.block_insts(block) {
            if reads.len() < 128 && load(f, i).is_some() {
                reads.push((block, i));
            }
            for v in d.inst_values(i) {
                if *budget == 0 {
                    return 0;
                }
                *budget -= 1;
                let cell = &mut uses[d.resolve_aliases(v).as_u32() as usize];
                match *cell {
                    Use::None => *cell = Use::Arm(block),
                    Use::Arm(b) if b != block => *cell = Use::Many,
                    _ => {}
                }
            }
        }
        let Some(last) = f.layout.last_inst(block) else { return 0 };
        for target in d.insts[last].branch_destination(&d.jump_tables, &d.exception_tables) {
            if *budget == 0 {
                return 0;
            }
            *budget -= 1;
            let cell = &mut incoming[target.block(&d.value_lists).as_u32() as usize];
            *cell = cell.saturating_add(1);
        }
    }
    let mut changes = Vec::new();
    for (block, i) in reads {
        if let Use::Arm(arm) = uses[d.first_result(i).as_u32() as usize]
            && arm != block
            && Some(arm) != f.layout.entry_block()
            && conditional(f, i, arm, &incoming, budget).is_some()
        {
            changes.push((i, arm));
        }
    }
    // Re-read the insertion point because the old first instruction
    // may itself move into a nested arm.
    for &(i, arm) in changes.iter().rev() {
        let before = f.layout.first_inst(arm).unwrap();
        f.layout.remove_inst(i);
        f.layout.insert_inst(i, before);
    }
    changes.len()
}

#[test]
fn delay_only_accessible_loads_with_one_exclusive_arm_and_no_intervening_observer() {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{AbiParam, ExtFuncData, ExternalName, InstBuilder, Signature, condcodes::IntCC, types::I64},
        settings,
    };
    for case in ["safe", "trapping", "volatile", "store", "call", "fence", "both", "join", "edge", "budget"] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, test, taken, other] = std::array::from_fn(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let base = f.dfg.append_block_param(entry, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let tag = pos.ins().load(I64, MemFlagsData::new(), base, 0);
        let flags = if case == "trapping" {
            MemFlagsData::new()
        } else {
            MemFlagsData::new().with_notrap().with_volatile(case == "volatile")
        };
        let word = pos.ins().load(I64, flags, base, 8);
        let inst = pos.func.dfg.value_def(word).unwrap_inst();
        pos.ins().jump(test, &[]);
        pos.goto_bottom(test);
        match case {
            "store" => {
                pos.ins().store(flags, tag, base, 8);
            }
            "call" => {
                let convention = pos.func.signature.call_conv;
                let signature = pos.func.import_signature(Signature::new(convention));
                let callee = pos.func.import_function(ExtFuncData {
                    name: ExternalName::testcase("observe"),
                    signature,
                    colocated: false,
                    patchable: false,
                });
                pos.ins().call(callee, &[]);
            }
            "fence" => {
                pos.ins().fence();
            }
            _ => {}
        }
        let one = pos.ins().iconst(I64, 1);
        let bit = pos.ins().band(tag, one);
        let valid = pos.ins().icmp(IntCC::Equal, bit, one);
        if case == "edge" {
            pos.func.dfg.append_block_param(other, I64);
            pos.ins().brif(valid, taken, &[], other, &[word.into()]);
        } else {
            pos.ins().brif(valid, taken, &[], other, &[]);
        }
        pos.goto_bottom(taken);
        let value = pos.ins().iadd(word, one);
        pos.ins().return_(&[value]);
        pos.goto_bottom(other);
        if case == "join" {
            pos.ins().jump(taken, &[]);
        } else {
            pos.ins().return_(&[if case == "both" { word } else { tag }]);
        }
        let mut budget = if case == "budget" { 12 } else { 128 };
        assert_eq!(place(&mut f, &mut budget), usize::from(case == "safe"), "{case}");
        assert_eq!(f.layout.inst_block(inst), Some(if case == "safe" { taken } else { entry }));
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }
}
