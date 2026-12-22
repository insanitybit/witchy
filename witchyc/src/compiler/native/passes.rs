//! Private Cranelift passes. Work only on the target IR.
#![cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu", any(target_arch = "x86_64", target_arch = "aarch64"))))]
use cranelift_codegen::ir::{self, ExternalName};
use cranelift_module::FuncId;
use std::collections::{BTreeMap, BTreeSet};
pub mod alias;
pub mod carry;
pub mod dispatch;
pub mod edges;
pub mod frames;
pub mod guards;
pub mod induction;
pub mod loop_bounds;
pub mod ranges;
pub mod reads;
pub mod regions;
pub mod scalar;

    pub fn calls(body: &ir::Function) -> impl Iterator<Item = FuncId> + '_ {
        body.dfg.ext_funcs.values().filter_map(|function| match function.name {
            ExternalName::User(reference) => Some(&body.params.user_named_funcs()[reference]),
            _ => None,
        })
        .filter(|name| name.namespace == 0)
        .map(|name| FuncId::from_u32(name.index))
    }

// Indexed fixed-array places use a scaled offset even for literal
// subscripts. Accept only a complete, total constant expression.
pub fn scaled(dfg: &ir::DataFlowGraph, v: ir::Value, typed: bool) -> Option<i64> {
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

pub fn field_address(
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

pub fn replace_read(f: &mut ir::Function, i: ir::Inst, value: ir::Value) {
    let result = f.dfg.first_result(i);
    f.dfg.clear_results(i);
    f.dfg.change_to_alias(result, value);
    f.layout.remove_inst(i);
}

// Thread the latest assignment along each edge. A forward edge to a
// single-predecessor block can use the assignment directly. Joins and
// backwards edges receive a block parameter, filled after the walk.
pub fn carry_field(
    f: &mut ir::Function,
    entry: ir::Block,
    initial: ir::Value,
    incoming: &BTreeMap<ir::Block, usize>,
    writes: &BTreeMap<ir::Inst, ir::Value>,
    reads: &BTreeSet<ir::Inst>,
    live: Option<&BTreeSet<ir::Block>>,
    mut observers: Option<&mut BTreeMap<ir::Inst, Option<ir::Value>>>,
) {
    // An invariant already dominates every reachable use. Do not thread
    // redundant parameters around the loop or through a jump table.
    if writes.is_empty() {
        for &i in reads {
            replace_read(f, i, initial);
        }
        return;
    }
    let mut known = BTreeMap::from([(entry, initial)]);
    let mut parameters = BTreeSet::new();
    let mut branches = Vec::new();
    let mut replacements = Vec::new();
    let dfg = &mut f.stencil.dfg;
    for block in f.stencil.layout.blocks() {
        let mut current = live.is_none_or(|set| set.contains(&block)).then(|| {
            known.get(&block).copied().unwrap_or_else(|| {
                parameters.insert(block);
                dfg.append_block_param(block, dfg.value_type(initial))
            })
        });
        for i in f.stencil.layout.block_insts(block) {
            if let Some(place) = observers.as_mut().and_then(|uses| uses.get_mut(&i)) {
                *place = current;
            }
            if let Some(&value) = writes.get(&i) {
                current = Some(value);
            } else if reads.contains(&i) {
                replacements.push((i, current.expect("initialized field")));
            }
            let targets = dfg.insts[i].branch_destination(&dfg.jump_tables, &dfg.exception_tables);
            if !targets.is_empty()
                && let Some(current) = current
            {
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

pub struct Reciprocal {
    pub multiplier: u64,
    pub shift: u32,
    pub correction: bool,
}

impl Reciprocal {
    pub fn for_divisor(divisor: u64) -> Self {
        debug_assert!(divisor != 0 && !divisor.is_power_of_two());
        let shift = divisor.ilog2();
        let scale = 1u128 << (64 + shift);
        let divisor = u128::from(divisor);
        let quotient = scale / divisor;
        let remainder = scale % divisor;

        // Use the rounded-up reciprocal if its error fits this scale.
        // Otherwise use one extra bit, reconstructing its high bit in the
        // emitted quotient with q + (dividend - q) / 2 before shifting.
        let correction = divisor - remainder >= 1u128 << shift;
        let multiplier = if correction {
            quotient * 2 + (remainder * 2) / divisor
        } else {
            quotient
        };
        Self {
            multiplier: (multiplier + 1) as u64,
            shift,
            correction,
        }
    }
}

pub fn recipe(divisor: u64) -> (u64, u32, bool) {
    let r = Reciprocal::for_divisor(divisor);
    (r.multiplier, r.shift, r.correction)
}
