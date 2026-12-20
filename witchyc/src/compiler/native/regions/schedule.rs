//! Shorten live ranges within large straight-line updates, including
//! a guarded arm or the body of a loop.
//! Cranelift sinks pure operations to the store using them, leaving
//! their loads at the top of the block. Sink those reads as well, only
//! across disjoint fields or independent checked loans.
use super::{Data, Field, Function, Inst, Op, Root, Value, ValueDef, plain_place};

mod wide;

const MAX_STORES: usize = 64;
const MAX_READS: usize = 96;
const MAX_LIVE: usize = 2048;
const MAX_ALLOCATED: usize = 3072;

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
    if n > MAX_ALLOCATED
        || d.num_values() > MAX_ALLOCATED
        || roots.len() > 4
        || !roots.iter().any(|(_, loan)| loan.mutable)
        || roots.iter().any(|(_, loan)| !loan.owners.is_empty())
        || !f.sized_stack_slots.is_empty()
    {
        return ("shape", 0);
    }
    // Inlining and unrolling leave dead handles in the DFG. Price the
    // remaining work by layout, but bound and charge the full side tables.
    if n > MAX_LIVE {
        if *budget < n {
            return ("budget", 0);
        }
        *budget -= n;
        if f.layout.blocks().flat_map(|b| f.layout.block_insts(b)).nth(MAX_LIVE).is_some() {
            return ("shape", 0);
        }
    }
    if f.layout.blocks().nth(1).is_some() {
        // Never move a read across an edge. A value used by another
        // block is due at the terminator. Packing leaves extracted
        // scalar definitions in the same block for those users.
        if n > *budget {
            return ("budget", 0);
        }
        *budget -= n;
        let mut next = f.layout.entry_block();
        let mut moved = 0;
        let mut attempts = 0;
        while let Some(block) = next {
            next = f.layout.next_block(block);
            if attempts == 4 || f.dfg.num_insts() > (*budget).min(MAX_ALLOCATED)
                || f.dfg.num_values() > MAX_ALLOCATED {
                break;
            }
            if f.layout.block_insts(block).nth(47).is_none() {
                continue;
            }
            attempts += 1;
            let (_, count) = schedule(f, block, roots, budget, sites.as_deref_mut(), pack);
            moved += count;
        }
        return (if moved > 0 { "applied" } else { "no-window" }, moved);
    }
    schedule(
        f,
        f.layout.entry_block().unwrap(),
        roots,
        budget,
        sites,
        pack,
    )
}

fn schedule(
    f: &mut Function,
    block: cranelift_codegen::ir::Block,
    roots: &[(Value, Root)],
    budget: &mut usize,
    mut sites: Option<&mut String>,
    pack: bool,
) -> (&'static str, usize) {
    let d = &f.dfg;
    let n = d.num_insts();
    let Some(ret) = f.layout.last_inst(block) else {
        return ("empty", 0);
    };
    if !matches!(d.insts[ret].opcode(), Op::Return | Op::Jump | Op::Brif) {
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
                    | Op::Icmp
                    | Op::Fcmp
                    | Op::Select
                    | Op::Umin
                    | Op::Umax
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
    // The baseline x86-64 allocator has fewer general and SIMD
    // registers. Leave room for address operands and arithmetic.
    let (gpr, simd, minimum_reads) = if cfg!(target_arch = "x86_64") {
        (10, 10, 16)
    } else {
        (12, 12, 24)
    };
    if integers < gpr && (floats < simd || reads < minimum_reads) {
        return ("pressure", 0);
    }
    if let Some(log) = sites.as_deref_mut() {
        use std::fmt::Write;
        if !log.is_empty() {
            log.push(',');
        }
        write!(log, "live-int={integers},live-vector={floats}").unwrap();
    }
    apply(f, plan, sites.as_deref_mut());
    if pack {
        let paired = wide::pack(f, block, roots, budget);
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

    #[test]
    fn price_live_updates_and_keep_packed_lanes_available_at_the_exit() {
        use cranelift_codegen::{ir::condcodes::IntCC, settings, verify_function};
        for case in ["sparse", "full", "oversize", "budget"] {
            let mut f = Function::new();
            let [entry, body, exit] = [(); 3].map(|_| f.dfg.make_block());
            for block in [entry, body, exit] {
                f.layout.append_block(block);
            }
            f.signature.params.push(AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let base = f.dfg.append_block_param(entry, I64);
            let remaining = f.dfg.append_block_param(body, I64);
            let out = f.dfg.append_block_param(exit, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let extra = if case == "oversize" { MAX_ALLOCATED } else { MAX_LIVE };
            for _ in 0..extra {
                let value = pos.ins().iconst(I64, 0);
                if case != "full" {
                    let ValueDef::Result(i, _) = pos.func.dfg.value_def(value) else { unreachable!() };
                    pos.func.layout.remove_inst(i);
                }
            }
            let step = pos.ins().iconst(I64, 1);
            pos.ins().jump(body, &[step.into()]);
            pos.goto_bottom(body);
            let flags = MemFlagsData::new();
            let values: Vec<_> = (0..24)
                .map(|k| pos.ins().load(I64, flags, base, k * 8))
                .collect();
            let mut last = step;
            for (k, value) in values.into_iter().enumerate() {
                last = pos.ins().bxor(value, step);
                pos.ins().store(flags, last, base, k as i32 * 8);
            }
            let next = pos.ins().isub(remaining, step);
            let again = pos.ins().icmp(IntCC::UnsignedGreaterThan, remaining, step);
            pos.ins().brif(again, body, &[next.into()], exit, &[last.into()]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[out]);
            let root = Root { bytes: 192, mutable: true, owners: Default::default() };
            let mut budget = if case == "budget" { MAX_LIVE } else { 65536 };
            let (status, moved) = run(&mut f, &[(base, root)], &mut budget, None, true);
            if case == "sparse" {
                assert_eq!(status, "applied");
                assert_eq!(moved, 23);
                assert!(f.dfg.value_type(f.dfg.resolve_aliases(last)) == I64);
                assert_eq!(f.display().to_string().matches("load.i64x2").count(), 12);
            } else {
                assert_eq!(moved, 0);
                assert_eq!(status, if case == "budget" { "budget" } else { "shape" });
            }
            verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
        }
    }

    #[test]
    fn a_loop_keeps_the_branch_and_the_live_out_in_the_original_block() {
        use cranelift_codegen::{ir::condcodes::IntCC, settings, verify_function};
        for barrier in [false, true] {
            let mut f = Function::new();
            let [entry, body, exit] = [(); 3].map(|_| f.dfg.make_block());
            for block in [entry, body, exit] {
                f.layout.append_block(block);
            }
            f.signature.params.push(AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let base = f.dfg.append_block_param(entry, I64);
            let remaining = f.dfg.append_block_param(body, I64);
            let out = f.dfg.append_block_param(exit, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let four = pos.ins().iconst(I64, 4);
            pos.ins().jump(body, &[four.into()]);
            pos.goto_bottom(body);
            let flags = MemFlagsData::new();
            let values: Vec<_> = (0..24)
                .map(|k| pos.ins().load(I64, flags, base, 8 * k))
                .collect();
            if barrier {
                pos.ins().fence();
            }
            for (k, &v) in values.iter().enumerate() {
                pos.ins().store(flags, v, base, 192 + 8 * k as i32);
            }
            let one = pos.ins().iconst(I64, 1);
            let next = pos.ins().isub(remaining, one);
            let more = pos.ins().icmp(IntCC::UnsignedGreaterThan, remaining, one);
            let terminator = pos
                .ins()
                .brif(more, body, &[next.into()], exit, &[values[23].into()]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[out]);
            let before = f.display().to_string();
            let root = Root {
                bytes: 384,
                mutable: true,
                owners: Default::default(),
            };
            let (_, moved) = run(&mut f, &[(base, root)], &mut 1024, None, true);
            if barrier {
                assert_eq!(moved, 0);
                assert_eq!(before, f.display().to_string());
            } else {
                assert_eq!(moved, 23);
                assert_eq!(f.layout.last_inst(body), Some(terminator));
                assert_eq!(
                    f.layout
                        .block_insts(body)
                        .filter(|&i| f.dfg.insts[i].opcode() == Op::Load)
                        .count(),
                    24
                );
            }
            verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
        }
    }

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
