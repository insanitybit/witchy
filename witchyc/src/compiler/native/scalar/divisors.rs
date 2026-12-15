//! Unsigned division by a dynamic value with at most one bit set.
use super::{Data, Flow, Function, Inst, Op, Pending, Value, ir};
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use ir::{InstBuilder, ValueDef};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bits {
    AtMostOne,
    ExactlyOne,
}

fn checked(f: &Function, i: Inst) -> bool {
    let d = &f.dfg;
    let Some(flag) = d.inst_results(i).get(1) else {
        return false;
    };
    let Some(next) = f.layout.next_inst(i) else {
        return false;
    };
    matches!(d.insts[next], Data::CondTrap { opcode: Op::Trapnz, arg, .. }
        if d.resolve_aliases(arg) == *flag)
}

// Prove the property by closure over the defining SSA graph. At each
// block parameter check every executable incoming value. A cycle is
// sound because every external seed is checked, and every operation in
// the cycle preserves the property, even when a low product wraps to 0.
pub(super) fn single_bit(
    f: &Function,
    flow: &Flow,
    pending: &Pending,
    divisor: Value,
    fuel: &mut usize,
) -> Option<Bits> {
    let root = f.dfg.resolve_aliases(divisor);
    if f.dfg.value_type(root) != ir::types::I64
        || matches!(f.dfg.value_def(root), ValueDef::Result(i, _) if f.dfg.insts[i].opcode() == Op::Iconst)
    {
        return None;
    }
    // Positive seeds, selection and checked multiplication or doubling
    // preserve nonzero on every continuing edge. A zero seed or even one
    // unchecked step weakens the result for the whole component.
    let mut bits = Bits::ExactlyOne;
    let mut work = [root; 32];
    let (mut next, mut end) = (0, 1);
    while next < end {
        if *fuel == 0 {
            return None;
        }
        *fuel -= 1;
        let v = work[next];
        next += 1;
        let mut require = |arg| {
            let x = f.dfg.resolve_aliases(arg);
            if !work[..end].contains(&x) {
                *work.get_mut(end)? = x;
                end += 1;
            }
            Some(())
        };
        let valid = match f.dfg.value_def(v) {
            ValueDef::Param(..) => pending.incoming_fact(f, flow, v, fuel, |_, x, _, _| require(x)),
            ValueDef::Result(inst, 0) => match f.dfg.insts[inst] {
                Data::UnaryImm {
                    opcode: Op::Iconst,
                    imm,
                } => {
                    if imm.bits() == 0 {
                        bits = Bits::AtMostOne;
                    }
                    (imm.bits().count_ones() <= 1).then_some(())
                }
                Data::Binary {
                    opcode: Op::Ishl | Op::Ushr,
                    args: [x, _],
                } => {
                    bits = Bits::AtMostOne;
                    require(x)
                }
                Data::Binary {
                    opcode: Op::Imul | Op::UmulOverflow,
                    args: [x, y],
                } => {
                    if !checked(f, inst) {
                        bits = Bits::AtMostOne;
                    }
                    require(x).and_then(|()| require(y))
                }
                Data::Ternary {
                    opcode: Op::Select,
                    args: [_, x, y],
                } => require(x).and_then(|()| require(y)),
                Data::Binary {
                    opcode: Op::Iadd | Op::UaddOverflow,
                    args: [x, y],
                } if f.dfg.resolve_aliases(x) == f.dfg.resolve_aliases(y) => {
                    if !checked(f, inst) {
                        bits = Bits::AtMostOne;
                    }
                    require(x)
                }
                _ => None,
            },
            _ => None,
        };
        if valid.is_none() {
            return None;
        }
    }
    Some(bits)
}

pub(super) fn reduce(f: &mut Function, inst: Inst, bits: Bits) {
    let Data::Binary {
        opcode,
        args: [x, y],
    } = f.dfg.insts[inst]
    else {
        unreachable!()
    };
    // Preserve the original division's failure and its position relative
    // to all other checks. The divisor can be zero on a valid path.
    let loc = f.srcloc(inst);
    let mut p = FuncCursor::new(f).with_srcloc(loc).at_inst(inst);
    if bits == Bits::AtMostOne {
        p.ins().trapz(y, ir::TrapCode::INTEGER_DIVISION_BY_ZERO);
    }
    let (opcode, rhs) = match opcode {
        Op::Urem => (Op::Band, p.ins().iadd_imm_s(y, -1)),
        Op::Udiv => (Op::Ushr, p.ins().ctz(y)),
        _ => unreachable!(),
    };
    f.dfg.insts[inst] = Data::Binary {
        opcode,
        args: [x, rhs],
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use ir::types::{I8, I64};

    #[test]
    fn every_edge_must_preserve_the_bit_bound() {
        for seed in [0, 1, 3, i64::MIN] {
            let mut f = Function::new();
            let [entry, header, exit] = [(); 3].map(|_| f.dfg.make_block());
            for b in [entry, header, exit] {
                f.layout.append_block(b);
            }
            let condition = f.dfg.append_block_param(entry, I8);
            let x = f.dfg.append_block_param(entry, I64);
            let y = f.dfg.append_block_param(header, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let a = pos.ins().iconst(I64, 2);
            let b = pos.ins().iconst(I64, seed);
            pos.ins()
                .brif(condition, header, &[a.into()], header, &[b.into()]);
            pos.goto_bottom(header);
            let next = pos.ins().ishl(y, x);
            pos.ins().brif(condition, header, &[next.into()], exit, &[]);
            pos.goto_bottom(exit);
            let word = pos.ins().select(condition, a, next);
            let unknown = pos.ins().select(condition, word, x);
            let mut deep = a;
            for _ in 0..32 {
                deep = pos.ins().ushr(deep, x);
            }
            pos.ins().return_(&[word]);
            let flow = Flow::new(&f);
            let prove =
                |value, mut fuel| single_bit(&f, &flow, &Pending::default(), value, &mut fuel);
            assert_eq!(prove(word, 64), (seed != 3).then_some(Bits::AtMostOne));
            assert!(prove(word, 1).is_none());
            assert!(prove(unknown, 64).is_none());
            assert!(prove(deep, 128).is_none());
        }
    }

    #[test]
    fn only_a_checked_positive_chain_proves_nonzero() {
        for case in [
            "checked",
            "zero",
            "wrapped",
            "wrong-flag",
            "later",
            "missing",
        ] {
            let mut f = Function::new();
            let [entry, header] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(entry);
            f.layout.append_block(header);
            let flag = f.dfg.append_block_param(entry, I8);
            let x = f.dfg.append_block_param(header, I64);
            let mut p = FuncCursor::new(&mut f).at_bottom(entry);
            let a = p.ins().iconst(I64, if case == "zero" { 0 } else { 1 });
            let b = p.ins().iconst(I64, 4);
            p.ins().jump(header, &[a.into()]);
            p.goto_bottom(header);
            let (mul, overflow) = p.ins().umul_overflow(x, b);
            if case == "later" {
                p.ins().iconst(I64, 1);
            }
            if case != "missing" {
                p.ins().trapnz(
                    if case == "wrong-flag" { flag } else { overflow },
                    ir::TrapCode::unwrap_user(1),
                );
            }
            let y = if case == "wrapped" {
                p.ins().iadd(mul, mul)
            } else {
                mul
            };
            p.ins().jump(header, &[y.into()]);
            let flow = Flow::new(&f);
            let expected = if case == "checked" {
                Bits::ExactlyOne
            } else {
                Bits::AtMostOne
            };
            let mut budget = 128;
            assert_eq!(
                single_bit(&f, &flow, &Pending::default(), x, &mut budget),
                Some(expected),
                "{case}"
            );
        }
    }
}
