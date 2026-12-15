//! Shorten live ranges in large straight-line updates.
//! Cranelift sinks pure operations to the store using them, leaving
//! their loads at the top of the block. Sink those reads as well, only
//! across disjoint fields or independent checked loans.
use super::{Data, Field, Function, Inst, Op, Root, Value, ValueDef, plain_place};

mod wide;

const MAX_STORES: usize = 64;
const MAX_READS: usize = 96;

// A read may slide past an interval of stores up to its first user
// or the first overlapping store. Count how many such intervals are
// live together. A long block of isolated reads needs no scheduling.
struct Pressure {
    integers: [i16; MAX_STORES + 1],
    floats: [i16; MAX_STORES + 1],
}

impl Pressure {
    fn record(&mut self, float: bool, target: usize, here: usize) {
        let bank = if float {
            &mut self.floats
        } else {
            &mut self.integers
        };
        bank[target] += 1;
        bank[here] -= 1;
    }

    fn peak(bank: &[i16]) -> i16 {
        let mut live = 0;
        bank.iter()
            .map(|delta| {
                live += delta;
                live
            })
            .max()
            .unwrap_or(0)
    }
}

pub(in crate::compiler::native) fn run(
    f: &mut Function,
    roots: &[(Value, Root)],
    budget: &mut usize,
    mut sites: Option<&mut String>,
    pack: bool,
) -> (&'static str, usize) {
    let d = &f.dfg;
    let n = d.num_insts();
    if n > 2048
        || d.num_values() > 3072
        || roots.len() > 4
        || !roots.iter().any(|(_, loan)| loan.mutable)
        || roots.iter().any(|(_, loan)| !loan.owners.is_empty())
        || !f.sized_stack_slots.is_empty()
    {
        return ("shape", 0);
    }
    let block = f.layout.entry_block().unwrap();
    let Some(ret) = f.layout.last_inst(block) else {
        return ("empty", 0);
    };
    if d.insts[ret].opcode() != Op::Return {
        return ("control", 0);
    }
    if n > *budget {
        return ("budget", 0);
    }
    *budget -= n;
    let mut anchors = vec![ret];
    let mut stores = Vec::new();
    let mut plan = Vec::new();
    let mut targets = vec![0u8; n];
    let mut reads = 0;
    let mut pressure = Pressure {
        integers: [0; MAX_STORES + 1],
        floats: [0; MAX_STORES + 1],
    };
    let mut moved = 0;
    // Number the stores backwards. A larger number means an earlier
    // deadline. Propagate deadlines to producers in one reverse walk.
    for inst in f.layout.block_insts(block).rev() {
        let ordinal = inst.as_u32() as usize;
        let mut target = targets[ordinal] as usize;
        let mut read = false;
        let here = stores.len();
        match d.insts[inst] {
            Data::Store {
                opcode: Op::Store,
                args: [v, ptr],
                offset,
                flags,
            } => {
                if here == MAX_STORES {
                    return ("limit", 0);
                }
                let Some(field) = plain_place(f, None, roots, ptr, true)
                    .and_then(|p| Field::new(p, offset.into(), d.value_type(v), flags))
                    .filter(|field| field.within_loan(f, roots))
                else {
                    return ("storage", 0);
                };
                stores.push(field);
                anchors.push(inst);
                target = stores.len();
            }
            Data::Load {
                opcode: Op::Load,
                arg,
                offset,
                flags,
            } => {
                reads += 1;
                if reads > MAX_READS {
                    return ("limit", 0);
                }
                let ty = d.value_type(d.first_result(inst));
                let Some(field) = plain_place(f, None, roots, arg, false)
                    .and_then(|p| Field::new(p, offset.into(), ty, flags))
                    .filter(|field| field.within_loan(f, roots))
                else {
                    return ("storage", 0);
                };
                // A use beyond a write must see the original value. Keep the
                // entire read before the first even partially overlapping store.
                if let Some(k) = stores.iter().rposition(|&s| field.overlaps(s)) {
                    target = target.max(k + 1);
                }
                read = true;
                if target < here {
                    pressure.record(ty.lane_type().is_float() || ty.is_vector(), target, here);
                    moved += 1;
                }
            }
            _ if inst == ret => {}
            _ if matches!(
                d.insts[inst].opcode(),
                Op::Iconst
                    | Op::F32const
                    | Op::F64const
                    | Op::Iadd
                    | Op::Ishl
                    | Op::Ushr
                    | Op::Sshr
                    | Op::Imul
                    | Op::Isub
                    | Op::Band
                    | Op::Bor
                    | Op::Bxor
                    | Op::Bnot
                    | Op::Rotl
                    | Op::Rotr
                    | Op::Uextend
                    | Op::Sextend
                    | Op::Ireduce
                    | Op::Bitcast
                    | Op::Fadd
                    | Op::Fsub
                    | Op::Fmul
                    | Op::Fdiv
                    | Op::Fneg
                    | Op::Fabs
                    | Op::Sqrt
            ) => {}
            _ => return ("barrier", 0),
        }
        if inst != ret && target <= here {
            plan.push((inst, anchors[target], read && target < here));
        }
        for &v in d.inst_args(inst) {
            if let ValueDef::Result(def, _) = d.value_def(d.resolve_aliases(v)) {
                let rank = &mut targets[def.as_u32() as usize];
                *rank = (*rank).max(target as u8);
            }
        }
    }
    // For small working sets leave reads early to hide load latency.
    let integers = Pressure::peak(&pressure.integers);
    let floats = Pressure::peak(&pressure.floats);
    if integers < 12 && (floats < 12 || reads < 24) {
        return ("pressure", 0);
    }
    if let Some(log) = sites.as_deref_mut() {
        use std::fmt::Write;
        write!(log, "live-int={integers},live-vector={floats}").unwrap();
    }
    apply(f, plan, sites.as_deref_mut());
    if pack {
        let paired = wide::pack(f, roots, budget);
        if paired > 0
            && let Some(s) = sites
        {
            use std::fmt::Write;
            write!(s, ",paired={paired}").unwrap();
        }
    }
    ("applied", moved)
}

fn apply(f: &mut Function, plan: Vec<(Inst, Inst, bool)>, mut sites: Option<&mut String>) {
    // Store order is fixed. Retain the original order between all
    // definitions with equal deadlines, including address computations.
    for (inst, before, moved) in plan.into_iter().rev() {
        f.layout.remove_inst(inst);
        f.layout.insert_inst(inst, before);
        if moved && let Some(s) = sites.as_deref_mut() {
            use std::fmt::Write;
            if !s.is_empty() {
                s.push(',');
            }
            write!(s, "{inst}=before({before})").unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{
            AbiParam, InstBuilder, MemFlagsData,
            types::{F64, I64},
        },
    };

    // In-order observations remain valid even for partial overwrites.
    // The first store overwrites half of both the first and second cells.
    #[test]
    fn reads_stop_before_overlapping_bytes_and_declines_are_atomic() {
        for case in [
            "plain", "packed", "short", "shared", "fence", "budget", "flags",
        ] {
            let mut f = Function::new();
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            f.signature.params.push(AbiParam::new(I64));
            let base = f.dfg.append_block_param(block, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(block);
            let flags = MemFlagsData::new();
            let values: Vec<_> = (0..24)
                .map(|k| {
                    let flags = if k == 0 && case == "flags" {
                        flags.with_aligned(true)
                    } else {
                        flags
                    };
                    pos.ins().load(F64, flags, base, 8 * k)
                })
                .collect();
            if case == "fence" {
                pos.ins().fence();
            }
            for k in 0..23 {
                let v = pos.ins().fadd(values[k], values[0]);
                pos.ins().store(flags, v, base, 4 + 8 * k as i32);
            }
            pos.ins().return_(&[values[23]]);
            f.signature.returns.push(AbiParam::new(F64));
            let before = f.display().to_string();
            let root = Root {
                bytes: if case == "short" { 191 } else { 192 },
                mutable: case != "shared",
                owners: Default::default(),
            };
            let mut budget = if case == "budget" { 1 } else { 1024 };
            let packed = case == "packed";
            let (status, moved) = run(&mut f, &[(base, root)], &mut budget, None, packed);
            if case == "plain" || packed {
                assert_eq!((status, moved), ("applied", 22));
                let reads = f
                    .layout
                    .block_insts(block)
                    .take_while(|&i| f.dfg.insts[i].opcode() != Op::Store)
                    .filter(|&i| f.dfg.insts[i].opcode() == Op::Load)
                    .map(|i| f.dfg.first_result(i))
                    .collect::<Vec<_>>();
                if packed {
                    // The first combined store modifies bytes [4,20).
                    // Read both vectors covering those bytes first.
                    assert_eq!(reads.len(), 2);
                    for (v, expected) in reads.into_iter().zip([0, 16]) {
                        let ValueDef::Result(i, _) = f.dfg.value_def(v) else {
                            panic!()
                        };
                        let Data::Load { offset, .. } = f.dfg.insts[i] else {
                            panic!()
                        };
                        assert_eq!(i32::from(offset), expected);
                        assert_eq!(f.dfg.value_type(v).bytes(), 16);
                    }
                } else {
                    assert_eq!(reads, values[..2]);
                }
                let flags =
                    cranelift_codegen::settings::Flags::new(cranelift_codegen::settings::builder());
                cranelift_codegen::verify_function(&f, &flags).unwrap();
            } else {
                assert_eq!(moved, 0, "{case}");
                assert_eq!(f.display().to_string(), before, "{case}");
            }
        }
    }
}
