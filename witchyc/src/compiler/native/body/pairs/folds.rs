//! Keep independent scalar sums when packing a pair of divides would
//! serialize both accumulators behind a lane insert. Match after inlining,
//! when the origin of both division operands is visible.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Block, Function, Inst, InstBuilder, InstructionData as Data, Opcode as Op, Value, ValueDef,
        types::{F64, F64X2},
    },
};

struct Fold {
    param: Value,
    header: Block,
    slot: usize,
    seed: Value,
    entry: Inst,
    back: Inst,
    sum: Inst,
    divide: Inst,
    first: bool,
    numerators: [Value; 2],
    denominators: [Value; 2],
    projections: Vec<(Inst, usize)>,
}

fn definition(f: &Function, value: Value) -> Option<Inst> {
    match f.dfg.value_def(f.dfg.resolve_aliases(value)) {
        ValueDef::Result(inst, 0) => Some(inst),
        _ => None,
    }
}

// Never split a memory access. Both inputs already exist as scalar SSA
// values and dominate the original division, even after block merging.
fn fields(f: &Function, value: Value) -> Option<[Value; 2]> {
    let d = &f.dfg;
    let data = &d.insts[definition(f, value)?];
    let (splat, lane) = match *data {
        Data::TernaryImm8 {
            opcode: Op::Insertlane,
            args: [base, v],
            imm: n @ 0..=1,
        } => (&d.insts[definition(f, base)?], Some((n, v))),
        _ => (data, None),
    };
    let Data::Unary {
        opcode: Op::Splat,
        arg,
    } = *splat
    else {
        return None;
    };
    let mut pair = [arg; 2];
    if let Some((n, v)) = lane {
        pair[n as usize] = v;
    }
    Some(pair.map(|v| d.resolve_aliases(v)))
}

// Profitability only. Two divides and two adds use more arithmetic
// instructions than a packed divide and add. Prefer the scalar schedule
// when one integer divisor feeds the calculation of the other. A scalar
// conversion and divide can then start before the second lane is ready.
// Look through at most two local operations. Keep the original checked
// instructions, their results and their trap sites intact.
fn staggered_divisors(f: &Function, block: Block, divisors: [Value; 2]) -> bool {
    fn depends(f: &Function, block: Block, later: Value, earlier: Value, depth: u8) -> bool {
        let Some(inst) = definition(f, later) else {
            return false;
        };
        if f.layout.inst_block(inst) != Some(block) {
            return false;
        }
        let Data::Binary {
            opcode:
                Op::Iadd
                | Op::Isub
                | Op::Imul
                | Op::Ishl
                | Op::Ushr
                | Op::Sshr
                | Op::UaddOverflow
                | Op::SaddOverflow
                | Op::UsubOverflow
                | Op::SsubOverflow
                | Op::UmulOverflow
                | Op::SmulOverflow,
            args,
        } = f.dfg.insts[inst]
        else {
            return false;
        };
        args.into_iter().any(|v| {
            let v = f.dfg.resolve_aliases(v);
            v == earlier || depth > 1 && depends(f, block, v, earlier, depth - 1)
        })
    }
    let [Some(a), Some(b)] = divisors.map(|v| {
        let inst = definition(f, v)?;
        let Data::Unary {
            opcode: Op::FcvtFromUint | Op::FcvtFromSint,
            arg,
        } = f.dfg.insts[inst]
        else {
            return None;
        };
        (f.layout.inst_block(inst) == Some(block)).then(|| f.dfg.resolve_aliases(arg))
    }) else {
        return false;
    };
    a != b && (depends(f, block, a, b, 2) || depends(f, block, b, a, 2))
}

fn candidate(f: &Function, sum: Inst, fuel: &mut usize) -> Option<Fold> {
    let d = &f.dfg;
    let Data::Binary {
        opcode: Op::Fadd | Op::Fsub,
        args,
    } = d.insts[sum]
    else {
        return None;
    };
    let result = d.first_result(sum);
    if d.value_type(result) != F64X2 {
        return None;
    }
    let [a, b] = args.map(|v| d.resolve_aliases(v));
    let (param, term) = if matches!(d.value_def(a), ValueDef::Param(..)) {
        (a, b)
    } else {
        (b, a)
    };
    let ValueDef::Param(header, col) = d.value_def(param) else {
        return None;
    };
    if f.layout.entry_block() == Some(header) || d.block_params(header).len() > 12 {
        return None;
    }
    let divide = definition(f, term)?;
    let Data::Binary {
        opcode: Op::Fdiv,
        args: [num, den],
    } = d.insts[divide]
    else {
        return None;
    };
    let numerators = fields(f, num)?;
    let denominators = fields(f, den)?;
    let body = f.layout.inst_block(sum)?;
    if f.layout.inst_block(divide)? != body || !staggered_divisors(f, body, denominators) {
        return None;
    }
    let back = f.layout.last_inst(body)?;
    let slot = col as usize;
    let mut entry = None;
    let mut latch = false;
    let mut projections = Vec::new();
    // Inspect every use, including edge arguments and unreachable blocks,
    // before changing parameter positions. Require exactly one seed and
    // one complete update. Other uses must be scalar reads of the sum.
    for block in f.layout.blocks() {
        for inst in f.layout.block_insts(block) {
            *fuel = fuel.checked_sub(1)?;
            let data = &d.insts[inst];
            if block == body && data.opcode().is_call() {
                return None;
            }
            for call in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                *fuel = fuel.checked_sub(1)?;
                if call.block(&d.value_lists) != header {
                    continue;
                }
                if data.opcode() != Op::Jump {
                    return None;
                }
                let value = d.resolve_aliases(call.args(&d.value_lists).nth(slot)?.as_value()?);
                if inst == back && value == result {
                    latch = true;
                } else if inst == back || entry.replace((inst, value)).is_some() {
                    return None;
                }
            }
            for v in d.inst_values(inst) {
                *fuel = fuel.checked_sub(1)?;
                let v = d.resolve_aliases(v);
                if v == term && inst != sum || v == result && inst != back {
                    return None;
                }
                if v == param && inst != sum {
                    let Data::BinaryImm8 {
                        opcode: Op::Extractlane,
                        imm,
                        ..
                    } = *data
                    else {
                        return None;
                    };
                    if projections.len() == 8 {
                        return None;
                    }
                    projections.push((inst, imm as usize));
                }
            }
        }
    }
    let (entry, seed) = entry?;
    if !latch
        || projections.is_empty()
        || d.inst_values(back)
            .filter(|&v| d.resolve_aliases(v) == result)
            .count()
            != 1
    {
        return None;
    }
    Some(Fold {
        param,
        header,
        slot,
        seed,
        entry,
        back,
        sum,
        divide,
        first: a == param,
        numerators,
        denominators,
        projections,
    })
}

fn update(f: &mut Function, jump: Inst, slot: usize, args: [Value; 2]) {
    let d = &mut f.dfg;
    let Data::Jump { destination, .. } = &mut d.insts[jump] else {
        unreachable!()
    };
    destination.remove(slot, &mut d.value_lists);
    destination.extend(args, &mut d.value_lists);
}

impl Fold {
    fn apply(self, f: &mut Function) {
        let add = f.dfg.insts[self.sum].opcode() == Op::Fadd;
        f.dfg.remove_block_param(self.param);
        let incoming = [0, 1].map(|_| f.dfg.append_block_param(self.header, F64));
        let mut seed = FuncCursor::new(f).at_inst(self.entry);
        let initial = [0, 1].map(|i| seed.ins().extractlane(self.seed, i));
        update(f, self.entry, self.slot, initial);

        // The two lanes have the original seed, exact operand order and
        // one division and update per trip. No memory or checked operation
        // moves, and zero trips observe the original seed directly.
        let mut cursor = FuncCursor::new(f).at_inst(self.sum);
        let next = [0, 1].map(|i| {
            let term = cursor.ins().fdiv(self.numerators[i], self.denominators[i]);
            let (a, b) = if self.first {
                (incoming[i], term)
            } else {
                (term, incoming[i])
            };
            if add {
                cursor.ins().fadd(a, b)
            } else {
                cursor.ins().fsub(a, b)
            }
        });
        update(f, self.back, self.slot, next);
        for (inst, lane) in self.projections {
            let old = f.dfg.first_result(inst);
            f.dfg.clear_results(inst);
            f.dfg.change_to_alias(old, incoming[lane]);
            f.layout.remove_inst(inst);
        }
        f.layout.remove_inst(self.sum);
        f.layout.remove_inst(self.divide);
    }
}

pub(in crate::compiler::native) fn run(f: &mut Function, budget: &mut usize) -> Option<Inst> {
    let cost = f.dfg.num_insts();
    if !(8..=512).contains(&cost) || cost > *budget {
        return None;
    }
    if !f.layout.blocks().skip(1).any(|block| {
        let params = f.dfg.block_params(block);
        params.len() <= 12 && params.iter().any(|&v| f.dfg.value_type(v) == F64X2)
    }) {
        return None;
    }
    *budget -= cost;
    let start = (*budget).min(4096);
    let mut fuel = start;
    let plan = f
        .layout
        .blocks()
        .flat_map(|b| f.layout.block_insts(b))
        .find_map(|inst| candidate(f, inst, &mut fuel));
    *budget -= start - fuel;
    let plan = plan?;
    let site = plan.sum;
    plan.apply(f);
    Some(site)
}
