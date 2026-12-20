//! Translate a demanded check back through a join. Different predecessors
//! may have different proofs. Keep only the common conclusion about the
//! actual block arguments. Do not speculate a load or assume a loop latch.
use super::{
    BTreeMap, Block, Data, Facts, Form, Function, Graph, I64, IntCC, MAX, Op, Value, ValueDef,
};
use crate::compiler::native::alias::Flow;
use cranelift_codegen::ir::BlockCall;

#[derive(Default)]
pub(super) struct Edges {
    goals: BTreeMap<Block, Vec<Goal>>,
}

struct Goal {
    bound: Form,
    proved: usize,
}

impl Edges {
    pub(super) fn is_empty(&self) -> bool {
        self.goals.is_empty()
    }

    pub(super) fn collect(f: &Function, flow: &Flow, graph: &Graph, fuel: &mut usize) -> Self {
        let d = &f.dfg;
        let mut edges = Self::default();
        let n = d.num_insts();
        if n > (*fuel).min(768) {
            return edges;
        }
        *fuel -= n;
        let mut room = 16;
        let plain = Facts::default();
        // A fact must name at least one varying column. Every other
        // operand must be available at the join or a literal folded
        // into the constant term. Never translate by source variable.
        let owner = |v| match d.value_def(v) {
            ValueDef::Param(b, index)
                if index < 16
                    && graph[b].parent.is_some()
                    && !graph[b].backward
                    && graph[b].incoming <= 8 =>
            {
                Some(b)
            }
            _ => None,
        };
        let available = |v, join| match d.value_def(v) {
            ValueDef::Param(b, _) if b == join => true,
            ValueDef::Param(b, _) => flow.domtree.block_dominates(b, join),
            ValueDef::Result(i, _) => f
                .layout
                .inst_block(i)
                .is_some_and(|b| b != join && flow.domtree.block_dominates(b, join)),
            _ => false,
        };
        for block in f.layout.blocks() {
            for i in f.layout.block_insts(block) {
                let (args, cond) = match d.insts[i] {
                    Data::Binary {
                        opcode: Op::UaddOverflow | Op::UsubOverflow,
                        args,
                    } => (args, None),
                    Data::IntCompare { cond, args, .. } => (args, Some(cond)),
                    _ => continue,
                };
                if d.value_type(args[0]) != I64 {
                    continue;
                }
                let [a, b] = args.map(|v| d.resolve_aliases(v));
                if a == b || (owner(a).is_none() && owner(b).is_none()) {
                    continue;
                }
                let mut demand = |bound: Form| {
                    if room == 0 || bound.nonnegative() {
                        return;
                    }
                    let Some(join) = bound
                        .terms
                        .iter()
                        .filter_map(|&(v, _)| owner(v))
                        .find(|&join| bound.terms.iter().all(|&(v, _)| available(v, join)))
                    else {
                        return;
                    };
                    let goals = edges.goals.entry(join).or_default();
                    if goals.len() < 4
                        && !goals
                            .iter()
                            .any(|g| g.bound.offset == bound.offset && g.bound.terms == bound.terms)
                    {
                        goals.push(Goal { bound, proved: 0 });
                        room -= 1;
                    }
                };
                if let Some(cc) = cond {
                    for truth in [true, false] {
                        if let Some(bound) = plain.inequality(f, cc, a, b, truth) {
                            demand(bound);
                        }
                    }
                } else if d.insts[i].opcode() == Op::UsubOverflow {
                    if let Some(bound) =
                        plain.inequality(f, IntCC::UnsignedGreaterThanOrEqual, a, b, true)
                    {
                        demand(bound);
                    }
                } else if let Some(bound) = Form::constant(MAX)
                    .minus(&plain.form(f, a))
                    .and_then(|x| x.minus(&plain.form(f, b)))
                {
                    demand(bound);
                }
                if room == 0 {
                    return edges;
                }
            }
        }
        edges
    }

    pub(super) fn prove(
        &mut self,
        f: &Function,
        call: &BlockCall,
        branch: Option<(Value, bool)>,
        facts: &mut Facts,
        fuel: &mut usize,
    ) {
        let d = &f.dfg;
        let block = call.block(&d.value_lists);
        let Some(goals) = self.goals.get_mut(&block) else {
            return;
        };
        let charge = goals.len() * 16;
        if *fuel < charge {
            return;
        }
        *fuel -= charge;
        // Assuming a branch appends inequalities only. Roll them back
        // before considering a sibling edge from the same terminator.
        let saved = facts.bounds.len();
        if let Some((test, truth)) = branch {
            facts.assume(f, test, truth);
        }
        let actual = |v| match d.value_def(v) {
            ValueDef::Param(b, index) if b == block => {
                call.args(&d.value_lists).nth(index)?.as_value()
            }
            _ => Some(v),
        };
        for goal in goals {
            let translated = goal
                .bound
                .terms
                .iter()
                .try_fold(Form::constant(goal.bound.offset), |sum, &(v, k)| {
                    sum.combine(&facts.form(f, actual(v)?), k)
                });
            if translated.is_some_and(|g| facts.proves_range(f, &g)) {
                goal.proved += 1;
            }
        }
        facts.bounds.truncate(saved);
    }

    pub(super) fn publish(
        &mut self,
        f: &Function,
        block: Block,
        count: usize,
        facts: &mut Facts,
        explain: bool,
    ) {
        // Count *edges*, including both destinations of the same brif.
        // An unsupported terminator, a missing predecessor, a later latch
        // or an exhausted proof budget therefore blocks publication.
        let Some(goals) = self.goals.remove(&block) else {
            return;
        };
        for goal in goals {
            if goal.proved != count || facts.bounds.len() >= 24 {
                continue;
            }
            if explain {
                eprintln!(
                    "{} {block} proved on all {count} edges {:?}",
                    f.name, goal.bound
                );
            }
            facts.bounds.push(goal.bound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{AbiParam, InstBuilder, TrapCode},
        settings,
    };

    fn optimize(f: &mut Function, mut budget: usize) {
        let flow = Flow::new(f);
        super::super::eliminate_with_tables(
            f,
            &flow,
            "",
            &mut 1024,
            &mut 1024,
            &mut budget,
            &[],
            true,
            &Default::default(),
            &[],
            &Default::default(),
        );
        cranelift_codegen::verify_function(f, &settings::Flags::new(settings::builder())).unwrap();
    }

    #[test]
    fn a_delayed_checked_update_requires_every_edge_including_both_arms() {
        for case in [
            "positive", "zero", "budget", "backedge", "addition", "maximum",
        ] {
            let mut f = Function::new();
            f.signature.params.push(AbiParam::new(I64));
            let [entry, join, use_it, exit] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let x = f.dfg.append_block_param(entry, I64);
            let chosen = f.dfg.append_block_param(join, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let add = matches!(case, "addition" | "maximum");
            let one = c.ins().iconst(I64, 1);
            let limit = c.ins().iconst(I64, if add { -1 } else { 0 });
            let check = c.ins().icmp(
                if add {
                    IntCC::UnsignedLessThan
                } else {
                    IntCC::UnsignedGreaterThan
                },
                x,
                limit,
            );
            let fallback = if matches!(case, "zero" | "maximum") {
                limit
            } else {
                one
            };
            c.ins()
                .brif(check, join, &[x.into()], join, &[fallback.into()]);
            c.goto_bottom(join);
            c.ins().jump(use_it, &[]);
            c.goto_bottom(use_it);
            let step = c.ins().iconst(I64, 1);
            let (next, overflow) = if add {
                c.ins().uadd_overflow(chosen, step)
            } else {
                c.ins().usub_overflow(chosen, step)
            };
            let trap = c.ins().trapnz(overflow, TrapCode::unwrap_user(1));
            if case == "backedge" {
                c.ins().brif(x, join, &[next.into()], exit, &[]);
            } else {
                c.ins().jump(exit, &[]);
            }
            c.goto_bottom(exit);
            c.ins().return_(&[]);
            let budget = if case == "budget" {
                f.dfg.num_insts() + 16
            } else {
                1024
            };
            optimize(&mut f, budget);
            assert_eq!(
                f.layout.inst_block(trap).is_none(),
                matches!(case, "positive" | "addition"),
                "{case}"
            );
        }
    }

    #[test]
    fn equal_extents_before_a_loop_cover_only_the_original_lengths() {
        for case in ["equal", "changed", "budget"] {
            let mut f = Function::new();
            f.signature.params.resize(3, AbiParam::new(I64));
            let [entry, start, header, body, step, exit] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let [a, b, fresh] = std::array::from_fn(|_| f.dfg.append_block_param(entry, I64));
            let index = f.dfg.append_block_param(header, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let different = c.ins().icmp(IntCC::NotEqual, a, b);
            c.ins().brif(different, exit, &[], start, &[]);
            c.goto_bottom(start);
            let zero = c.ins().iconst(I64, 0);
            c.ins().jump(header, &[zero.into()]);
            c.goto_bottom(header);
            let more = c.ins().icmp(IntCC::UnsignedLessThan, index, a);
            c.ins().brif(more, body, &[], exit, &[]);
            c.goto_bottom(body);
            let other = if case == "changed" { fresh } else { b };
            let test = c.ins().icmp(IntCC::UnsignedLessThan, index, other);
            let branch = c.ins().brif(test, step, &[], exit, &[]);
            c.goto_bottom(step);
            let next = c.ins().iadd_imm_s(index, 1);
            c.ins().jump(header, &[next.into()]);
            c.goto_bottom(exit);
            c.ins().return_(&[]);
            optimize(&mut f, if case == "budget" { 0 } else { 1024 });
            let Data::Brif { arg, .. } = f.dfg.insts[branch] else {
                panic!()
            };
            if case == "equal" {
                assert!(matches!(f.dfg.insts[f.dfg.value_def(arg).unwrap_inst()],
                    Data::UnaryImm { opcode: Op::Iconst, imm } if imm.bits() == 1));
            } else {
                assert_eq!(arg, test, "{case}");
            }
        }
    }

    #[test]
    fn independent_pairs_must_prove_the_actual_index_and_extent() {
        for case in ["both", "wrong-limit", "equal"] {
            let mut f = Function::new();
            f.signature.params.resize(2, AbiParam::new(I64));
            let [entry, join, yes, no] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let x = f.dfg.append_block_param(entry, I64);
            let n = f.dfg.append_block_param(entry, I64);
            let at = f.dfg.append_block_param(join, I64);
            let len = f.dfg.append_block_param(join, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let one = c.ins().iconst(I64, 1);
            let zero = c.ins().iconst(I64, 0);
            let test = c.ins().icmp(IntCC::UnsignedLessThan, x, n);
            let limit = if case == "wrong-limit" { one } else { n };
            let alternate = if case == "equal" { zero } else { one };
            c.ins().brif(
                test,
                join,
                &[x.into(), limit.into()],
                join,
                &[zero.into(), alternate.into()],
            );
            c.goto_bottom(join);
            let check = c.ins().icmp(IntCC::UnsignedLessThan, at, len);
            let branch = c.ins().brif(check, yes, &[], no, &[]);
            for b in [yes, no] {
                c.goto_bottom(b);
                c.ins().return_(&[]);
            }
            optimize(&mut f, 1024);
            let Data::Brif { arg, .. } = f.dfg.insts[branch] else {
                panic!()
            };
            if case == "both" {
                assert!(matches!(f.dfg.insts[f.dfg.value_def(arg).unwrap_inst()],
                    Data::UnaryImm { opcode: Op::Iconst, imm } if imm.bits() == 1));
            } else {
                assert_eq!(arg, check, "{case}");
            }
        }
    }
}
