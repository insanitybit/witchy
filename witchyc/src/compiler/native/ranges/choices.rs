//! Order facts for unsigned choices, including diamonds which become
//! selects only after the range pass. No additional CFG or snapshots.
use super::{BTreeMap, Block, Data, Facts, Form, Function, I64, IntCC, Op, Value, ValueDef};
use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::ir::Inst;

pub(super) struct Choices {
    pub remaining: usize,
    pub explain: bool,
}

// A branch may recompute the difference it tested. Compare only the
// low word of identical operations on the same SSA operands. This
// holds even on wraparound and says nothing about the overflow flag.
fn same(f: &Function, a: Value, b: Value) -> bool {
    let d = &f.dfg;
    let (a, b) = (d.resolve_aliases(a), d.resolve_aliases(b));
    if a == b {
        return true;
    }
    let (ValueDef::Result(i, 0), ValueDef::Result(j, 0)) = (d.value_def(a), d.value_def(b)) else {
        return false;
    };
    match (d.insts[i], d.insts[j]) {
        (
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm: x,
            },
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm: y,
            },
        ) => x == y,
        (
            Data::Binary { opcode: op, args: x },
            Data::Binary {
                opcode: other,
                args: y,
            },
        ) if op == other && matches!(op, Op::Isub | Op::UsubOverflow | Op::Iadd | Op::UaddOverflow) => {
            x.map(|v| d.resolve_aliases(v)) == y.map(|v| d.resolve_aliases(v))
        }
        _ => false,
    }
}

// In the true arm x <= y. In the false arm y <= x.
fn ordered(f: &Function, test: Value) -> Option<[Value; 2]> {
    let (cond, [a, b]) = Facts::comparison(f, test)?;
    match cond {
        IntCC::UnsignedLessThan | IntCC::UnsignedLessThanOrEqual => Some([a, b]),
        IntCC::UnsignedGreaterThan | IntCC::UnsignedGreaterThanOrEqual => Some([b, a]),
        _ => None,
    }
}

impl Choices {
    fn charge(&mut self, cost: usize) -> bool {
        let Some(left) = self.remaining.checked_sub(cost) else {
            self.remaining = 0;
            return false;
        };
        self.remaining = left;
        true
    }

    fn record(&self, f: &Function, facts: &mut Facts, v: Value, pair: [Value; 2], min: bool) {
        let selected = facts.form(f, v);
        for arg in pair {
            if facts.bounds.len() >= 24 {
                break;
            }
            let operand = facts.form(f, arg);
            let (lo, hi) = if min {
                (&selected, &operand)
            } else {
                (&operand, &selected)
            };
            if let Some(bound) = hi.minus(lo)
                && !bound.nonnegative()
            {
                if self.explain {
                    let (a, b) = if min { (v, arg) } else { (arg, v) };
                    eprintln!("{} unsigned choice {a} <= {b}", f.name);
                }
                facts.bounds.push(bound);
            }
        }
    }

    fn select(&self, f: &Function, facts: &mut Facts, v: Value, pair: [Value; 2], yes: Value, no: Value) {
        let [x, y] = pair;
        if same(f, yes, x) && same(f, no, y) {
            self.record(f, facts, v, pair, true);
        } else if same(f, yes, y) && same(f, no, x) {
            self.record(f, facts, v, pair, false);
        }
    }

    pub(super) fn value(&mut self, f: &Function, i: Inst, facts: &mut Facts) {
        let d = &f.dfg;
        let v = d.inst_results(i)[0];
        if d.value_type(v) != I64 || facts.bounds.len() >= 24 || !self.charge(16) {
            return;
        }
        match (d.insts[i].opcode(), d.inst_args(i)) {
            (Op::Umin, &[x, y]) => self.record(f, facts, v, [x, y], true),
            (Op::Umax, &[x, y]) => self.record(f, facts, v, [x, y], false),
            (Op::Select, &[test, yes, no]) if let Some(pair) = ordered(f, test) => {
                self.select(f, facts, v, pair, yes, no);
            }
            _ => {}
        }
    }

    // A successful unsigned remainder is strictly below its divisor.
    // Prove the same strict bound on the other arm using only facts
    // common to the fork. In particular a mask of length - 1 needs a
    // proof that the subtraction cannot wrap there.
    fn reduction(
        &self, f: &Function, tree: &DominatorTree, parent: Block,
        facts: &mut Facts, v: Value, [a, b]: [Value; 2],
    ) {
        let d = &f.dfg;
        let divisor = |word| {
            let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(word)) else { return None };
            let Data::Binary { opcode: Op::Urem, args: [_, limit] } = d.insts[i] else { return None };
            Some(d.resolve_aliases(limit))
        };
        let Some((limit, other)) = divisor(a).map(|n| (n, b)).or_else(|| divisor(b).map(|n| (n, a))) else {
            return;
        };
        // An expression available only on the remainder arm cannot
        // supply the limit for a fact after the merge.
        let owner = match d.value_def(limit) {
            ValueDef::Param(block, _) => block,
            ValueDef::Result(i, _) => match f.layout.inst_block(i) {
                Some(block) => block,
                None => return,
            },
            _ => return,
        };
        if !tree.block_dominates(owner, parent) {
            return;
        }
        let lt = |word| facts.inequality(f, IntCC::UnsignedLessThan, word, limit, true);
        if lt(other).is_some_and(|g| facts.proves_range(f, &g))
            && let Some(bound) = lt(v)
        {
            if self.explain {
                eprintln!("{} reduced index {v} < {limit} on both arms", f.name);
            }
            facts.bounds.push(bound);
        }
    }

    pub(super) fn join(
        &mut self,
        f: &Function,
        b: Block,
        parent: Block,
        tree: &DominatorTree,
        incoming: &BTreeMap<Block, usize>,
        facts: &mut Facts,
    ) {
        let d = &f.dfg;
        let params = d.block_params(b);
        if !(1..=8).contains(&params.len())
            || incoming[&b] != 2
            || Some(b) == f.layout.entry_block()
            || facts.bounds.len() >= 24
            || !self.charge(12 + 8 * params.len())
        {
            return;
        }
        let Some(i) = f.layout.last_inst(parent) else {
            return;
        };
        let Data::Brif { arg, blocks, .. } = d.insts[i] else {
            return;
        };
        let pair = ordered(f, arg);
        if pair.is_none() && !facts.directed {
            return;
        }
        // Both jumps must come from the corresponding arm alone. In
        // particular a loop latch cannot double as one of the arms.
        let jump = |arm: Block| {
            if arm == b
                || arm == parent
                || Some(arm) == f.layout.entry_block()
                || incoming.get(&arm) != Some(&1)
            {
                return None;
            }
            let Data::Jump { destination, .. } = d.insts[f.layout.last_inst(arm)?] else {
                return None;
            };
            Some(destination)
        };
        let edge = |arm| {
            let mut call = jump(arm)?;
            // After inlining an else arm can start with an empty jump.
            // Follow at most one, subject to the same predecessor check.
            if call.block(&d.value_lists) != b {
                if !d.block_params(arm).is_empty() || f.layout.first_inst(arm) != f.layout.last_inst(arm) {
                    return None;
                }
                call = jump(call.block(&d.value_lists))?;
            }
            (call.block(&d.value_lists) == b).then_some(call)
        };
        let [Some(yes), Some(no)] = blocks.map(|call| edge(call.block(&d.value_lists))) else {
            return;
        };
        let args = yes.args(&d.value_lists).zip(no.args(&d.value_lists));
        for (&v, (a, b)) in params.iter().zip(args) {
            if d.value_type(v) == I64
                && let (Some(a), Some(b)) = (a.as_value(), b.as_value())
            {
                if let Some(pair) = pair {
                    self.select(f, facts, v, pair, a, b);
                }
                if facts.directed && facts.bounds.len() < 24 {
                    self.reduction(f, tree, parent, facts, v, [a, b]);
                }
            }
        }
    }

    pub(super) fn combined_clear(&mut self, f: &Function, flag: Value, facts: &Facts) -> bool {
        let ValueDef::Result(i, 0) = f.dfg.value_def(flag) else {
            return false;
        };
        let Data::Binary { opcode, args, .. } = f.dfg.insts[i] else {
            return false;
        };
        let clear = |v| facts.condition(f, v, false).is_some_and(|goal| facts.proves(&goal));
        match opcode {
            Op::Bor => self.charge(64) && args.into_iter().all(clear),
            Op::Band if facts.directed && self.charge(96) => {
                if args.into_iter().any(clear) {
                    return true;
                }
                // When both conditions hold, both forms and their sum
                // must be nonnegative. For example, i < n and i >= k
                // require n - k - 1 >= 0. A dominating n <= k rules
                // out the conjunction even when i itself is unknown.
                let [Some(a), Some(b)] = args.map(|v| facts.condition(f, v, true)) else {
                    return false;
                };
                a.combine(&b, 1)
                    .and_then(|sum| Form::constant(-1).minus(&sum))
                    .is_some_and(|goal| facts.proves_range(f, &goal))
            }
            _ => false,
        }
    }
}
