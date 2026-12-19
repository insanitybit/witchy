//! Comparisons exposed by scalar forwarding. An unsigned remainder is
//! strictly smaller than its divisor on normal completion. Keep the
//! operation itself, including the failure when the divisor is zero.
use super::{Data, Flow, Function, Inst, Op, Pending, Value, ir};
use ir::condcodes::{CondCode, IntCC};
use ir::{MemFlagsData, ValueDef};

// Two reads of the same plain location may survive until Cranelift's
// memory pass. Prove equality for this query only. Follow a bounded
// single-predecessor chain and stop at every possible memory clobber.
fn stable(f: &Function, flow: &Flow, a: Inst, b: Inst, fuel: &mut usize) -> bool {
    let d = &f.dfg;
    let read = |i: Inst| {
        let Data::Load {
            opcode: Op::Load,
            arg,
            offset,
            flags,
        } = d.insts[i]
        else {
            return None;
        };
        (d.mem_flags[flags].with_alias_region(None) == MemFlagsData::new())
            .then(|| (flow.resolved(f, arg), offset, flags))
    };
    let Some(first) = read(a) else { return false };
    if Some(first) != read(b) {
        return false;
    }
    let mut at = b;
    for _ in 0..48 {
        if *fuel == 0 {
            return false;
        }
        *fuel -= 1;
        if let Some(prev) = f.layout.prev_inst(at) {
            at = prev;
        } else {
            let Some(block) = f.layout.inst_block(at) else {
                return false;
            };
            let mut incoming = flow.cfg.pred_iter(block);
            let Some(pred) = incoming.next() else {
                return false;
            };
            if incoming.next().is_some() || !flow.domtree.block_dominates(pred.block, block) {
                return false;
            }
            at = pred.inst;
        }
        if at == a {
            return true;
        }
        if super::super::regions::clobber(d.insts[at].opcode()) {
            return false;
        }
    }
    false
}

pub(super) fn remainder(
    f: &Function,
    flow: &Flow,
    pending: &Pending,
    block: ir::Block,
    cc: IntCC,
    [x, y]: [Value; 2],
    fuel: &mut usize,
) -> Option<i64> {
    use IntCC::*;
    for (a, b, relation) in [(x, y, cc), (y, x, cc.swap_args())] {
        let below = match relation {
            UnsignedLessThan | UnsignedLessThanOrEqual | NotEqual => 1,
            UnsignedGreaterThan | UnsignedGreaterThanOrEqual | Equal => 0,
            _ => return None,
        };
        if let ValueDef::Result(i, 0) = f.dfg.value_def(a) {
            let Data::Binary {
                opcode: Op::Urem,
                args: [_, divisor],
            } = f.dfg.insts[i]
            else {
                continue;
            };
            *fuel = fuel.checked_sub(1)?;
            let bound = flow.resolved(f, divisor);
            if bound == b
                || matches!((f.dfg.value_def(bound), f.dfg.value_def(b)),
                (ValueDef::Result(old, 0), ValueDef::Result(new, 0)) if stable(f, flow, old, new, fuel))
            {
                return Some(below);
            }
        } else if pending
            .joined_residue(f, flow, block, [a, b], fuel)
            .is_some()
        {
            // Require the same pairing on every executable predecessor.
            return Some(below);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, types::I64};

    #[test]
    fn reloads_must_agree_without_writes_or_synchronization() {
        use IntCC::*;
        for change in ["none", "store", "offset", "other", "fence"] {
            let mut f = Function::new();
            let [entry, test] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(entry);
            f.layout.append_block(test);
            let [n, p, q] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let flags = MemFlagsData::new();
            let divisor = pos.ins().load(I64, flags, p, 0);
            let r = pos.ins().urem(n, divisor);
            match change {
                "store" => {
                    pos.ins().store(flags, n, p, 0);
                }
                "fence" => {
                    pos.ins().fence();
                }
                _ => {}
            }
            pos.ins().jump(test, &[]);
            pos.goto_bottom(test);
            let ptr = if change == "other" { q } else { p };
            let len = pos
                .ins()
                .load(I64, flags, ptr, if change == "offset" { 8 } else { 0 });
            let cmp = pos.ins().icmp(UnsignedLessThan, r, len);
            pos.ins().return_(&[cmp]);
            let flow = Flow::new(&f);
            let decide = |cc, args, mut fuel| {
                remainder(&f, &flow, &Pending::default(), test, cc, args, &mut fuel)
            };
            assert_eq!(decide(UnsignedLessThan, [r, len], 0), None);
            assert_eq!(
                decide(UnsignedLessThan, [r, len], 24),
                (change == "none").then_some(1)
            );
            assert_eq!(decide(Equal, [len, r], 24), (change == "none").then_some(0));
            assert_eq!(decide(SignedLessThan, [r, divisor], 24), None);
            assert_eq!(decide(UnsignedLessThanOrEqual, [divisor, r], 24), Some(0));
        }
    }
}
