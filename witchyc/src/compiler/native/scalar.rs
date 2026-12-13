//! Value numbering over admitted scalar operations. Only total integer
//! expressions are candidates. A checked operation stays checked whenever
//! its overflow flag is observed, including by a trap or block argument.
use super::alias::Flow;
use cranelift_codegen::ir::{
    self, Function, Inst, InstructionData as Data, Opcode as Op, Type, Value,
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Counts {
    pub visits: usize,
    pub reused: usize,
    pub folded: usize,
    pub dead: usize,
    pub branches: usize,
    pub repeated_checks: usize,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Key {
    Constant(Type, i64),
    Passed(Op, Value),
    Binary(Op, Value, Value),
    Compare(ir::condcodes::IntCC, Value, Value),
}

fn key(f: &Function, i: Inst, checked: bool) -> Option<Key> {
    let dfg = &f.dfg;
    if checked && let Data::Binary {
        opcode: op @ (Op::UaddOverflow | Op::SaddOverflow | Op::UsubOverflow
            | Op::SsubOverflow | Op::UmulOverflow | Op::SmulOverflow),
        args,
    } = dfg.insts[i] {
        let [mut a, mut b] = args.map(|v| dfg.resolve_aliases(v));
        let ty = dfg.value_type(a);
        if !ty.is_int() || ty.bits() > 64 {
            return None;
        }
        if a > b && !matches!(op, Op::UsubOverflow | Op::SsubOverflow) {
            std::mem::swap(&mut a, &mut b);
        }
        return Some(Key::Binary(op, a, b));
    }
    let [result] = dfg.inst_results(i) else {
        return None;
    };
    let ty = dfg.value_type(*result);
    if !ty.is_int() || ty.bits() > 64 {
        return None;
    }
    let resolve = |v| dfg.resolve_aliases(v);
    match dfg.insts[i] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(Key::Constant(ty, imm.bits())),
        Data::Binary {
            opcode: op @ (Op::Iadd | Op::Isub | Op::Imul | Op::Band | Op::Bor | Op::Bxor),
            args,
        } => {
            let [mut a, mut b] = args.map(resolve);
            if a > b && op != Op::Isub {
                std::mem::swap(&mut a, &mut b)
            }
            Some(Key::Binary(op, a, b))
        }
        Data::IntCompare {
            opcode: Op::Icmp,
            cond,
            args,
        } => {
            let [a, b] = args.map(resolve);
            Some(Key::Compare(cond, a, b))
        }
        _ => None,
    }
}

// Constants can cross a join even when the incoming definitions are
// distinct. Read every edge, including both arms targeting the same block.
// A back edge without a known value prevents the deduction.
fn incoming(f: &Function, flow: &Flow, block: ir::Block, known: &mut [Option<i64>], executable: bool) {
    let params = f.dfg.block_params(block);
    if params.is_empty() || params.len() > 16 {
        return;
    }
    let mut values = [None; 16];
    let mut first = true;
    for edge in flow.cfg.pred_iter(block) {
        if executable && !flow.domtree.is_reachable(edge.block) {
            continue;
        }
        let data = &f.dfg.insts[edge.inst];
        if !matches!(data.opcode(), Op::Jump | Op::Brif) {
            return;
        }
        for call in data.branch_destination(&f.dfg.jump_tables, &f.dfg.exception_tables) {
            if call.block(&f.dfg.value_lists) != block {
                continue;
            }
            for (slot, arg) in values.iter_mut().zip(call.args(&f.dfg.value_lists)) {
                let value = arg
                    .as_value()
                    .and_then(|v| known[f.dfg.resolve_aliases(v).as_u32() as usize]);
                if first {
                    *slot = value
                } else if *slot != value {
                    *slot = None
                }
            }
            first = false;
        }
    }
    for (&v, n) in params.iter().zip(values) {
        known[v.as_u32() as usize] = n;
    }
}

pub(super) fn compare(cc: ir::condcodes::IntCC, bits: u32, a: i64, b: i64) -> Option<bool> {
    use ir::condcodes::IntCC::*;
    if bits == 0 || bits > 64 {
        return None;
    }
    let shift = 64 - bits;
    let x = (a as u64) << shift;
    let y = (b as u64) << shift;
    let (sx, sy) = (x as i64, y as i64);
    Some(match cc {
        Equal => x == y,
        NotEqual => x != y,
        SignedLessThan => sx < sy,
        SignedLessThanOrEqual => sx <= sy,
        SignedGreaterThan => sx > sy,
        SignedGreaterThanOrEqual => sx >= sy,
        UnsignedLessThan => x < y,
        UnsignedLessThanOrEqual => x <= y,
        UnsignedGreaterThan => x > y,
        UnsignedGreaterThanOrEqual => x >= y,
    })
}

fn fold(f: &Function, k: Key, known: &[Option<i64>]) -> Option<i64> {
    let read = |v: Value| known[v.as_u32() as usize];
    if let Key::Compare(cc, a, b) = k {
        return compare(cc, f.dfg.value_type(a).bits(), read(a)?, read(b)?).map(i64::from);
    }
    let Key::Binary(op, a, b) = k else {
        return None;
    };
    let (x, y) = (read(a)?, read(b)?);
    let n = match op {
        Op::Iadd => x.wrapping_add(y),
        Op::Isub => x.wrapping_sub(y),
        Op::Imul => x.wrapping_mul(y),
        Op::Band => x & y,
        Op::Bor => x | y,
        Op::Bxor => x ^ y,
        _ => return None,
    };
    let bits = f.dfg.value_type(a).bits();
    Some(if bits == 64 {
        n
    } else {
        n & ((1i64 << bits) - 1)
    })
}

// A range proof can remove a trap while leaving its producer in place.
// The low word of these CLIF operations is exactly the wrapping result.
// Check all uses before editing, even in unreachable blocks.
fn discard_unused_flag(f: &mut Function, i: Inst, uses: &[u16]) -> bool {
    let Data::Binary { opcode, args } = f.dfg.insts[i] else {
        return false;
    };
    let opcode = match opcode {
        Op::UaddOverflow | Op::SaddOverflow => Op::Iadd,
        Op::UsubOverflow | Op::SsubOverflow => Op::Isub,
        Op::UmulOverflow | Op::SmulOverflow => Op::Imul,
        _ => return false,
    };
    let &[low, flag] = f.dfg.inst_results(i) else {
        return false;
    };
    if uses[flag.as_u32() as usize] != 0 {
        return false;
    }
    let ty = f.dfg.value_type(low);
    f.dfg.insts[i] = Data::Binary { opcode, args };
    f.dfg
        .make_inst_results_reusing(i, ty, std::iter::once(Some(low)));
    true
}

// CLIF immediates may have high bits set above the operand width.
fn integer(f: &Function, known: &[Option<i64>], v: Value) -> Option<i64> {
    let v = f.dfg.resolve_aliases(v);
    let ty = f.dfg.value_type(v);
    if !ty.is_int() || ty.bits() > 64 {
        return None;
    }
    let mask = u64::MAX >> (64 - ty.bits());
    Some(known[v.as_u32() as usize]? & mask as i64)
}

fn remove_inputs(f: &Function, i: Inst, uses: &mut [u16]) {
    for v in f.dfg.inst_values(i) {
        uses[f.dfg.resolve_aliases(v).as_u32() as usize] -= 1;
    }
}

// Preflight the full region, including variadic arguments and block edges,
// before committing any decisions. Commit edge edits last, expiring Flow.
pub(super) fn run(
    f: &mut Function,
    flow: &Flow,
    counts: &mut Counts,
    left: &mut usize,
    executable: bool,
    checked: bool,
) -> &'static str {
    let n = f.dfg.num_insts();
    if n < 6 {
        return "tiny";
    }
    if n > 4096 || f.dfg.num_values() > 8192 || n > *left {
        return "budget";
    }
    let mut charge = n;
    // Preflight charges every operand, including block arguments. At
    // most 16384 references exist and edits only remove or redirect them.
    let mut uses = vec![0u16; f.dfg.num_values()];
    for b in f.layout.blocks() {
        for i in f.layout.block_insts(b) {
            for (pos, v) in f.dfg.inst_values(i).enumerate() {
                charge += 1;
                if charge > 16384 || charge > *left || pos >= 256 {
                    return "budget";
                }
                uses[f.dfg.resolve_aliases(v).as_u32() as usize] += 1;
            }
        }
    }
    *left -= charge;
    let mut seen = HashMap::<Key, (ir::Block, Inst)>::new();
    let mut pure = Vec::new();
    let mut branches = Vec::new();
    let mut known = vec![None; f.dfg.num_values()];
    for &block in flow.domtree.cfg_postorder().iter().rev() {
        incoming(f, flow, block, &mut known, executable);
        let mut cursor = f.layout.first_inst(block);
        while let Some(i) = cursor {
            cursor = f.layout.next_inst(i);
            counts.visits += 1;
            counts.dead += usize::from(discard_unused_flag(f, i, &uses));
            if executable {
                match f.dfg.insts[i] {
                    Data::Brif { arg, blocks, .. } => {
                        if let Some(n) = integer(f, &known, arg) {
                            branches.push((i, blocks[usize::from(n == 0)]));
                        }
                    }
                    Data::Unary { opcode: Op::Uextend, arg } => {
                        let result = f.dfg.first_result(i);
                        let ty = f.dfg.value_type(result);
                        if ty.is_int() && ty.bits() <= 64 {
                            known[result.as_u32() as usize] = integer(f, &known, arg);
                        }
                    }
                    _ => {}
                }
            }
            // A normally completed trap proves its predicate for every
            // dominated use of that same SSA flag, even across calls.
            if checked && matches!(f.dfg.insts[i].opcode(), Op::Trapnz | Op::Trapz) {
                let flag = f.dfg.resolve_aliases(f.dfg.inst_args(i)[0]);
                let k = Key::Passed(f.dfg.insts[i].opcode(), flag);
                if seen.get(&k).is_some_and(|&(origin, _)| {
                    origin == block || flow.domtree.block_dominates(origin, block)
                }) {
                    remove_inputs(f, i, &mut uses);
                    f.layout.remove_inst(i);
                    counts.repeated_checks += 1;
                    counts.dead += 1;
                } else {
                    seen.insert(k, (block, i));
                }
                continue;
            }
            let Some(mut k) = key(f, i, checked) else { continue };
            if let Some(n) = fold(f, k, &known) {
                let ty = f.dfg.value_type(f.dfg.first_result(i));
                remove_inputs(f, i, &mut uses);
                f.dfg.insts[i] = Data::UnaryImm {
                    opcode: Op::Iconst,
                    imm: n.into(),
                };
                counts.folded += 1;
                k = Key::Constant(ty, n);
            }
            if let Key::Constant(_, n) = k {
                known[f.dfg.first_result(i).as_u32() as usize] = Some(n);
            }
            if let Some(&(origin, old)) = seen.get(&k)
                && (origin == block || flow.domtree.block_dominates(origin, block))
            {
                // Existing uses now resolve to the dominating definition.
                // A folded instruction has already lost its inputs.
                remove_inputs(f, i, &mut uses);
                // Overflow arithmetic carries both the low word and a flag.
                // Matching opcodes and operands imply identical result lists.
                for (&replaced, &kept) in f.dfg.inst_results(i).iter().zip(f.dfg.inst_results(old)) {
                    let transferred = std::mem::take(&mut uses[replaced.as_u32() as usize]);
                    uses[kept.as_u32() as usize] += transferred;
                }
                f.dfg.replace_with_aliases(i, old);
                f.layout.remove_inst(i);
                counts.reused += 1;
            } else {
                seen.insert(k, (block, i));
                pure.push(i);
            }
        }
    }
    // Each operand definition dominates its use. Reverse postorder thus
    // lets one backwards sweep retire dead chains. Branch arguments, memory,
    // calls and every instruction outside the whitelist are observable roots.
    #[cfg(test)]
    {
        let mut expected = vec![0u16; f.dfg.num_values()];
        for block in f.layout.blocks() {
            for i in f.layout.block_insts(block) {
                for v in f.dfg.inst_values(i) {
                    expected[f.dfg.resolve_aliases(v).as_u32() as usize] += 1;
                }
            }
        }
        assert_eq!(uses, expected);
    }
    for i in pure.into_iter().rev() {
        if f.dfg.inst_results(i).iter().all(|v| uses[v.as_u32() as usize] == 0) {
            remove_inputs(f, i, &mut uses);
            f.layout.remove_inst(i);
            counts.dead += 1;
        }
    }
    counts.branches = branches.len();
    for (i, destination) in branches {
        f.dfg.insts[i] = Data::Jump { opcode: Op::Jump, destination };
    }
    if counts.dead + counts.reused + counts.folded + counts.branches > 0 {
        "applied"
    } else {
        "no-match"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{
        InstBuilder,
        condcodes::IntCC,
        types::{I8, I64},
    };

    #[test]
    fn checked_values_include_the_flag_and_respect_dominance() {
        for enabled in [false, true] {
            let mut f = Function::new();
            let [start, taken, join] = std::array::from_fn(|_| {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                block
            });
            let x = f.dfg.append_block_param(start, I64);
            let y = f.dfg.append_block_param(start, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(start);
            pos.ins().brif(x, taken, &[], join, &[]);
            pos.goto_bottom(taken);
            let (_, flag) = pos.ins().uadd_overflow(x, y);
            pos.ins().trapnz(flag, ir::TrapCode::unwrap_user(1));
            pos.ins().jump(join, &[]);
            pos.goto_bottom(join);
            let (first, a) = pos.ins().uadd_overflow(x, y);
            let check = pos.ins().trapnz(a, ir::TrapCode::unwrap_user(2));
            let (second, b) = pos.ins().uadd_overflow(y, x);
            let repeat = pos.ins().trapnz(b, ir::TrapCode::unwrap_user(3));
            let (signed, c) = pos.ins().sadd_overflow(x, y);
            let other = pos.ins().trapnz(c, ir::TrapCode::unwrap_user(4));
            pos.ins().return_(&[first, second, signed, a, b]);
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            run(&mut f, &flow, &mut counts, &mut 512, true, enabled);
            assert_eq!(f.dfg.resolve_aliases(second) == first, enabled);
            assert_eq!(f.dfg.resolve_aliases(b) == a, enabled);
            assert_eq!(f.layout.inst_block(repeat).is_none(), enabled);
            assert!(f.layout.inst_block(check).is_some());
            assert!(f.layout.inst_block(other).is_some());
            assert_eq!(counts.repeated_checks, usize::from(enabled));
        }
    }

    #[test]
    fn merging_a_folded_value_keeps_all_edge_and_overflow_uses() {
        let mut f = Function::new();
        let entry = f.dfg.make_block();
        let join = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(join);
        let input = f.dfg.append_block_param(entry, I64);
        let output = f.dfg.append_block_param(join, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let two = pos.ins().iconst(I64, 2);
        let one = pos.ins().iconst(I64, 1);
        let folded = pos.ins().iadd(one, one);
        let a = pos.ins().iadd(input, two);
        let b = pos.ins().iadd(folded, input);
        let (checked, overflow) = pos.ins().uadd_overflow(a, b);
        pos.ins().brif(overflow, join, &[b.into()], join, &[checked.into()]);
        pos.goto_bottom(join);
        pos.ins().return_(&[output]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        run(&mut f, &flow, &mut counts, &mut 128, true, true);
        assert_eq!(f.dfg.resolve_aliases(folded), two);
        assert_eq!(f.dfg.resolve_aliases(b), a);
        assert_eq!(counts.reused, 2);
        assert_eq!(counts.dead, 1);
        assert!(f.display().to_string().contains("uadd_overflow"));
    }

    #[test]
    fn only_rebuilt_flow_excludes_the_dead_predecessor() {
        let mut f = Function::new();
        let [entry, live, dead, join, yes, no] = [(); 6].map(|_| f.dfg.make_block());
        for block in [entry, live, dead, join, yes, no] {
            f.layout.append_block(block);
        }
        let param = f.dfg.append_block_param(join, I8);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let x = pos.ins().iconst(I8, 255);
        let y = pos.ins().iconst(I8, 1);
        let less = pos.ins().icmp(IntCC::UnsignedLessThan, x, y);
        let wide = pos.ins().uextend(I64, less);
        let first = pos.ins().brif(wide, dead, &[], live, &[]);
        pos.goto_bottom(live);
        pos.ins().jump(join, &[x.into()]);
        pos.goto_bottom(dead);
        pos.ins().jump(join, &[y.into()]);
        pos.goto_bottom(join);
        let match_x = pos.ins().icmp(IntCC::Equal, param, x);
        let second = pos.ins().brif(match_x, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        pos.ins().return_(&[x]);
        pos.goto_bottom(no);
        pos.ins().return_(&[y]);

        let mut budget = 256;
        for (inst, target) in [(first, live), (second, yes)] {
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            run(&mut f, &flow, &mut counts, &mut budget, true, true);
            assert_eq!(counts.branches, 1);
            let Data::Jump { destination, .. } = f.dfg.insts[inst] else { panic!() };
            assert_eq!(destination.block(&f.dfg.value_lists), target);
        }
    }

    #[test]
    fn join_requires_agreement_and_preserves_integer_width() {
        for same in [false, true] {
            let mut f = Function::new();
            let [start, join] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(start);
            f.layout.append_block(join);
            let flag = f.dfg.append_block_param(start, I8);
            let arg = f.dfg.append_block_param(join, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(start);
            let a = pos.ins().iconst(I8, 255);
            let b = pos.ins().iconst(I8, if same { 255 } else { 1 });
            pos.ins().brif(flag, join, &[a.into()], join, &[b.into()]);
            pos.goto_bottom(join);
            let one = pos.ins().iconst(I8, 1);
            let signed = pos.ins().icmp(IntCC::SignedLessThan, arg, one);
            let unsigned = pos.ins().icmp(IntCC::UnsignedLessThan, arg, one);
            let sum = pos.ins().iadd(arg, one);
            pos.ins().return_(&[signed, unsigned, sum]);
            let flow = Flow::new(&f);
            let mut c = Counts::default();
            let mut budget = 100;
            run(&mut f, &flow, &mut c, &mut budget, true, true);
            assert_eq!(c.folded, if same { 3 } else { 0 });
            if same {
                for (v, n) in [(signed, 1), (unsigned, 0), (sum, 0)] {
                    let ir::ValueDef::Result(i, _) = f.dfg.value_def(f.dfg.resolve_aliases(v))
                    else {
                        panic!()
                    };
                    assert!(matches!(key(&f,i,true),Some(Key::Constant(I8,m)) if n==m));
                }
            }
        }
    }

    #[test]
    fn reuse_requires_dominance_and_keeps_checked_operations() {
        let mut f = Function::new();
        let [start, yes, no] = [(); 3].map(|_| f.dfg.make_block());
        for b in [start, yes, no] {
            f.layout.append_block(b)
        }
        let x = f.dfg.append_block_param(start, I64);
        let y = f.dfg.append_block_param(start, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(start);
        let (live, _) = pos.ins().uadd_overflow(x, y);
        let dead = pos.ins().imul(x, y);
        pos.ins().isub(dead, y);
        pos.ins().brif(x, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        let z = pos.ins().iadd(y, x);
        let a = pos.ins().isub(z, y);
        pos.ins().return_(&[a]);
        pos.goto_bottom(no);
        let b = pos.ins().isub(live, y);
        let (_, overflow) = pos.ins().uadd_overflow(x, y);
        pos.ins().trapnz(overflow, ir::TrapCode::unwrap_user(1));
        pos.ins().return_(&[b]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        let before = f.display().to_string();
        let mut budget = 1;
        assert_eq!(run(&mut f, &flow, &mut counts, &mut budget, true, true), "budget");
        assert_eq!(f.display().to_string(), before);
        budget = 100;
        run(&mut f, &flow, &mut counts, &mut budget, true, true);
        assert_eq!(counts.dead, 3);
        assert_eq!(counts.reused, 1);
        assert_eq!(f.dfg.resolve_aliases(z), live);
        assert_ne!(f.dfg.resolve_aliases(a), f.dfg.resolve_aliases(b));
        assert!(f.display().to_string().contains("trapnz"));
    }
}
