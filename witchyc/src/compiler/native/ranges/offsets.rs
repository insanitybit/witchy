//! After inlining and load forwarding, a formerly unrelated capacity
//! check may compare the very same SSA values. Replay just the path to a
//! candidate offset test, using the affine domain of the range pass.
use super::{Data, Facts, Form, Function, I64, IntCC, Op, SmallVec, Value, ValueDef};
use crate::compiler::native::alias::Flow;
use cranelift_codegen::ir::condcodes::CondCode;

type Comparison = (IntCC, Value, Value);

pub(in crate::compiler::native) struct Offset {
    addends: [Value; 2],
    limit: Value,
    strict: bool,
    truth: bool,
    path: SmallVec<[Comparison; 8]>,
}

impl Offset {
    pub(in crate::compiler::native) fn new(f: &Function, (cc, a, b): Comparison) -> Option<Self> {
        use IntCC::*;
        if f.dfg.value_type(a) != I64
            || !matches!(
                cc,
                UnsignedLessThan
                    | UnsignedLessThanOrEqual
                    | UnsignedGreaterThan
                    | UnsignedGreaterThanOrEqual
            )
        {
            return None;
        }
        for (order, sum, limit) in [(cc, a, b), (cc.swap_args(), b, a)] {
            if let ValueDef::Result(i, 0) = f.dfg.value_def(sum)
                && let Data::Binary {
                    opcode: Op::Iadd | Op::UaddOverflow,
                    args,
                } = f.dfg.insts[i]
            {
                return Some(Self {
                    addends: args,
                    limit,
                    strict: matches!(order, UnsignedLessThan | UnsignedGreaterThanOrEqual),
                    truth: matches!(order, UnsignedLessThan | UnsignedLessThanOrEqual),
                    path: SmallVec::new(),
                });
            }
        }
        None
    }

    pub(in crate::compiler::native) fn record(
        &mut self,
        f: &Function,
        (cc, x, y): Comparison,
        taken: bool,
    ) {
        if self.path.len() < 8 && f.dfg.value_type(x) == I64 {
            self.path
                .push((if taken { cc } else { cc.complement() }, x, y));
        }
    }

    pub(in crate::compiler::native) fn prove(&self, f: &Function, flow: &Flow) -> Option<bool> {
        if self.path.is_empty() {
            return None;
        }
        let mut known = Facts {
            directed: true,
            ..Facts::default()
        };
        // Make the order in which we visited branch and trap premises
        // irrelevant. First keep even wrapped differences as opaque values.
        for &(cc, x, y) in self.path.iter().rev() {
            if let Some(bound) = known.inequality(f, cc, x, y, true) {
                known.bounds.push(bound);
            }
        }
        // Expand a difference only if its unsigned subtraction cannot
        // wrap. Resolve forwarded block arguments on *both* sides.
        let form = |facts: &Facts, v| facts.form(f, flow.resolved(f, v));
        for &(cc, x, y) in self.path.iter().rev() {
            let mut expanded = false;
            for v in [x, y] {
                if let ValueDef::Result(i, 0) = f.dfg.value_def(v)
                    && let Data::Binary {
                        opcode: Op::Isub | Op::UsubOverflow,
                        args: [a, b],
                    } = f.dfg.insts[i]
                    && let Some(diff) = form(&known, a).minus(&form(&known, b))
                    && known.proves_range(f, &diff)
                {
                    known.remember(v, diff);
                    expanded = true;
                }
            }
            if expanded && let Some(bound) = known.inequality(f, cc, x, y, true) {
                known.bounds.push(bound);
            }
        }
        // Prove the *mathematical* sum <= limit (or < limit), so
        // the sum cannot wrap either. Never replace an overflow flag.
        let [x, y] = self.addends.map(|v| form(&known, v));
        let goal = known
            .form(f, self.limit)
            .minus(&x)?
            .minus(&y)?
            .minus(&Form::constant(i128::from(self.strict)))?;
        known.proves_range(f, &goal).then_some(self.truth)
    }
}
