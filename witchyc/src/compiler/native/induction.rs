//! Post-inline natural loop queries. Equivalence is a simultaneous
//! invariant on the header's incoming edges. Never remove an evaluation
//! (including the overflow result of a checked latch operation) here.
use super::alias::Flow;
use cranelift_codegen::{
    ir::{
        Block, Function, Inst, InstructionData as Data, Opcode as Op, Value, ValueDef, types::I64,
    },
    loop_analysis::{Loop, LoopAnalysis},
};

#[derive(Default)]
pub(super) struct Counts {
    pub visits: usize,
    pub oriented: Vec<Inst>,
    pub headers: usize,
    pub merged: usize,
    pub declined: usize,
}

struct Incoming {
    inst: Inst,
    latch: bool,
    values: Vec<Value>,
}

struct Header {
    block: Block,
    inputs: Vec<Incoming>,
}

impl Header {
    fn discover(f: &Function, flow: &Flow, loops: &LoopAnalysis, lp: Loop) -> Option<Self> {
        let block = loops.loop_header(lp);
        let d = &f.dfg;
        let width = d.block_params(block).len();
        if !(2..=12).contains(&width) {
            return None;
        }
        let mut inputs = Vec::new();
        for edge in flow.cfg.pred_iter(block) {
            let data = &d.insts[edge.inst];
            if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                return None;
            }
            let latch = loops.is_in_loop(edge.block, lp);
            for call in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                if call.block(&d.value_lists) != block {
                    continue;
                }
                if inputs.len() == 8 {
                    return None;
                }
                let values = call
                    .args(&d.value_lists)
                    .map(|v| v.as_value().map(|arg| d.resolve_aliases(arg)))
                    .collect::<Option<Vec<_>>>()?;
                if values.len() != width {
                    return None;
                }
                inputs.push(Incoming {
                    inst: edge.inst,
                    latch,
                    values,
                });
            }
        }
        (inputs.iter().any(|e| e.latch) && inputs.iter().any(|e| !e.latch))
            .then_some(Self { block, inputs })
    }

    fn equivalent(&self, f: &Function, a: usize, b: usize) -> bool {
        let params = f.dfg.block_params(self.block);
        self.inputs.iter().all(|edge| {
            let x = edge.values[a];
            let y = edge.values[b];
            if same(f, x, y) {
                return true;
            }
            if !edge.latch {
                return false;
            }
            if x == params[a] && y == params[b] {
                return true;
            }
            let (Some((add, step)), Some((other, by))) =
                (update(f, x, params[a]), update(f, y, params[b]))
            else {
                return false;
            };
            add == other && same(f, step, by)
        })
    }

    fn apply(&self, f: &mut Function, edits: &[(usize, usize)]) {
        let d = &mut f.dfg;
        for &(from, to) in edits.iter().rev() {
            let params = d.block_params(self.block);
            let (remove, keep) = (params[from], params[to]);
            // A brif can supply both incoming edges. Visit its instruction
            // once, and edit every arm which targets this header.
            for (i, edge) in self.inputs.iter().enumerate() {
                if self.inputs[..i].iter().any(|e| e.inst == edge.inst) {
                    continue;
                }
                for call in d.insts[edge.inst]
                    .branch_destination_mut(&mut d.jump_tables, &mut d.exception_tables)
                {
                    if call.block(&d.value_lists) == self.block {
                        call.remove(from, &mut d.value_lists);
                    }
                }
            }
            d.remove_block_param(remove);
            d.change_to_alias(remove, keep);
        }
    }
}

fn same(f: &Function, x: Value, y: Value) -> bool {
    let literal = |v| {
        let ValueDef::Result(i, 0) = f.dfg.value_def(v) else {
            return None;
        };
        match f.dfg.insts[i] {
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } => Some(imm.bits()),
            _ => None,
        }
    };
    x == y || literal(x).is_some_and(|n| literal(y) == Some(n))
}

// The low word is identical for checked and wrapping arithmetic.
// Neither an overflow flag nor a trap is substituted.
fn update(f: &Function, v: Value, base: Value) -> Option<(bool, Value)> {
    let d = &f.dfg;
    let ValueDef::Result(i, 0) = d.value_def(v) else {
        return None;
    };
    let add = match d.insts[i].opcode() {
        Op::Iadd | Op::UaddOverflow | Op::SaddOverflow => true,
        Op::Isub | Op::UsubOverflow | Op::SsubOverflow => false,
        _ => return None,
    };
    let [x, y] = d.inst_args(i) else { return None };
    let (x, y) = (d.resolve_aliases(*x), d.resolve_aliases(*y));
    if x == base {
        Some((add, y))
    } else if add && y == base {
        Some((true, x))
    } else {
        None
    }
}

// Cranelift elaborates dominator children in order. Visiting a loop exit
// before its sibling body can end the hoisting scope early. Invert only
// the final test, keeping each argument list attached to its destination.
fn orient(f: &Function, h: &Header, loops: &LoopAnalysis, lp: Loop) -> bool {
    let Some(i) = f.layout.last_inst(h.block) else {
        return false;
    };
    let d = &f.dfg;
    let Data::Brif { blocks, .. } = d.insts[i] else {
        return false;
    };
    if !loops.is_in_loop(blocks[0].block(&d.value_lists), lp)
        || loops.is_in_loop(blocks[1].block(&d.value_lists), lp)
    {
        return false;
    }
    let Some(first) = h.inputs.iter().find(|e| !e.latch) else {
        return false;
    };
    d
        .block_params(h.block)
        .iter()
        .enumerate()
        .any(|(index, &param)| {
            let seed = first.values[index];
            let ValueDef::Result(inst, 0) = d.value_def(seed) else {
                return false;
            };
            matches!(d.insts[inst].opcode(), Op::Imul | Op::Fmul | Op::Fdiv)
                && h.inputs.iter().all(|edge| {
                    edge.values[index] == seed || (edge.latch && edge.values[index] == param)
                })
        })
}

pub(super) fn invert(f: &mut Function, i: Inst) -> bool {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, condcodes::IntCC},
    };
    if f.layout.inst_block(i).is_none() {
        return false;
    }
    let Data::Brif {
        arg,
        mut blocks,
        opcode,
    } = f.dfg.insts[i]
    else {
        return false;
    };
    blocks.swap(0, 1);
    let inverse = FuncCursor::new(f)
        .at_inst(i)
        .ins()
        .icmp_imm_u(IntCC::Equal, arg, 0);
    f.dfg.insts[i] = Data::Brif {
        arg: inverse,
        blocks,
        opcode,
    };
    true
}

pub(super) fn run(
    placement: bool,
    f: &mut Function,
    flow: &Flow,
    remaining: &mut usize,
    stats: &mut Counts,
) -> &'static str {
    let n = f.dfg.num_insts();
    if n < 6 {
        return "tiny";
    }
    if n > 2048 || n > *remaining {
        return "budget";
    }
    *remaining -= n;
    stats.visits = n;
    if !f.layout.blocks().any(|b| {
        f.dfg.block_params(b).len() >= 2
            && flow
                .cfg
                .pred_iter(b)
                .any(|p| flow.domtree.block_dominates(b, p.block))
    }) {
        return "no-header";
    }
    let mut loops = LoopAnalysis::new();
    loops.compute(f, &flow.cfg, &flow.domtree);
    let mut fuel = 2048.min(*remaining);
    for lp in loops.loops().take(32) {
        stats.headers += 1;
        let Some(header) = Header::discover(f, flow, &loops, lp) else {
            stats.declined += 1;
            continue;
        };
        let params = f.dfg.block_params(header.block);
        let cost = params.len() * (params.len() - 1) / 2 * header.inputs.len();
        if cost > fuel {
            return "budget";
        }
        fuel -= cost;
        *remaining -= cost;
        stats.visits += cost;
        let mut edits = Vec::new();
        for b in 1..params.len() {
            if f.dfg.value_type(params[b]) != I64 {
                continue;
            }
            for a in 0..b {
                if f.dfg.value_type(params[a]) == I64 && header.equivalent(f, a, b) {
                    edits.push((b, a));
                    break;
                }
            }
        }
        if placement && edits.is_empty() && orient(f, &header, &loops, lp) {
            stats
                .oriented
                .push(f.layout.last_inst(header.block).unwrap());
        }
        stats.merged += edits.len();
        header.apply(f, &edits);
    }
    if stats.merged > 0 {
        "applied"
    } else {
        "different-recurrences"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{AbiParam, InstBuilder, Signature, UserFuncName},
        isa::CallConv,
        settings,
    };

    #[test]
    fn both_arms_and_every_latch_must_preserve_equality() {
        for case in 0..5 {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, left, right] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let cond = f.dfg.append_block_param(entry, I64);
            let a = f.dfg.append_block_param(header, I64);
            let b = f.dfg.append_block_param(header, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I64, 0);
            let one = pos.ins().iconst(I64, 1);
            let seed = if case == 1 { one } else { zero };
            pos.ins().brif(
                cond,
                header,
                &[zero.into(), zero.into()],
                header,
                &[zero.into(), seed.into()],
            );
            let mut pos = FuncCursor::new(&mut f).at_bottom(header);
            pos.ins().brif(a, left, &[], right, &[]);
            for block in [left, right] {
                let mut pos = FuncCursor::new(&mut f).at_bottom(block);
                let x = pos.ins().iadd(a, one);
                let y = if case == 2 && block == right {
                    pos.ins().isub(b, one)
                } else {
                    pos.ins().iadd(one, b)
                };
                pos.ins().jump(header, &[x.into(), y.into()]);
            }
            let flow = Flow::new(&f);
            let mut fuel = match case {
                3 => 0,
                4 => f.dfg.num_insts(),
                _ => 512,
            };
            let before = f.display().to_string();
            let mut stats = Counts::default();
            let status = run(true, &mut f, &flow, &mut fuel, &mut stats);
            if case == 0 {
                assert_eq!(status, "applied");
                assert_eq!(f.dfg.block_params(header), &[a]);
                assert_eq!(f.dfg.resolve_aliases(b), a);
            } else {
                assert_eq!(before, f.display().to_string());
                if case >= 3 {
                    assert_eq!(status, "budget");
                }
            }
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder()))
                .unwrap();
        }
    }
}
