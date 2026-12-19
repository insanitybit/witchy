//! Pack two isomorphic, independent scalar trees into an existing private
//! vector carrier. Build the complete recipe before emitting anything.
//! Leaves are aligned lanes from an SSA pair. No memory, checked integer
//! arithmetic, cross-lane dependency or effectful operand is admitted.
use super::{Body, Expr, InstBuilder, Logical, Ty, Value};
use crate::compiler::logical_body::{Bits, Float};
use cranelift_codegen::ir::{
    Function, Inst, InstructionData as Data, Opcode as Op, Type, ValueDef,
    types::{F64X2, I64X2},
};
use cranelift_frontend::Variable;

#[derive(Default)]
pub(in crate::compiler::native) struct Pairs {
    pub recurrences: bool,
    pub saved_seeds: bool,
    pub recurrence_masks: bool,
    pub snapshots: bool,
    pub array_moves: bool,
    pub records: bool,
    pub word_pairs: bool,
    pub compact: bool,
    pub store_pairs: bool,
    pub wide_pairs: bool,
    pub(in crate::compiler::native) words: Vec<Word>,
    pub copied: usize,
    pub initialized: usize,
    pub sites: String,
    pub limit: usize,
    pub visits: usize,
    pub packed: usize,
    pub growth: usize,
    pub declined: usize,
    pub elapsed: u128,
}

pub(in crate::compiler::native) struct Word {
    pub first: cranelift_codegen::ir::Inst,
    pub visit: usize,
    pub cells: u8,
    pub bytes: u32,
    pub bits: u64,
}

pub(in crate::compiler::native) mod bits;
pub(in crate::compiler::native) mod folds;
pub(in crate::compiler::native) mod words;

impl Pairs {
    pub(super) fn record(&mut self, detail: std::fmt::Arguments<'_>) {
        self.record_at(self.visits, detail);
    }

    fn record_at(&mut self, visit: usize, detail: std::fmt::Arguments<'_>) {
        use std::fmt::Write as _;
        if self.sites.len() >= 4096 { return; }
        if !self.sites.is_empty() { self.sites.push('|'); }
        write!(self.sites, "#{visit}={detail}").unwrap();
        if self.sites.len() >= 4096 { self.sites.push_str("|limit"); }
    }
}

fn definition(f: &Function, value: Value) -> Option<Inst> {
    match f.dfg.value_def(f.dfg.resolve_aliases(value)) {
        ValueDef::Result(inst, 0) => Some(inst),
        _ => None,
    }
}

// Never split a memory access. Both inputs must already exist as scalar
// SSA values and dominate the instruction being rewritten.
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

enum Step {
    Input(Variable),
    Float(Float),
    Integer(Bits),
}

impl Body<'_, '_> {
    fn pair_recipe(
        &mut self,
        a: &Expr,
        b: &Expr,
        carrier: Type,
        recipe: &mut Vec<Step>,
        depth: usize,
    ) -> Option<()> {
        if depth >= 8 || self.pairs.visits >= self.pairs.limit || a.ty != b.ty {
            return None;
        }
        self.pairs.visits += 1;
        if let Some(low) = self.vector_pair_lane(a, 0)
            && self.vector_pair_lane(b, 1) == Some(low)
        {
            recipe.push(Step::Input(low));
            return Some(());
        }
        let (op, left, right) = match (&a.kind, &b.kind) {
            (Logical::Float(x, l), Logical::Float(y, r))
                if carrier == F64X2
                    && a.ty == Ty::F64
                    && x == y
                    && matches!(x, Float::Add | Float::Sub | Float::Mul | Float::Div) =>
            {
                (Step::Float(*x), l, r)
            }
            (Logical::Bits(_, x, l), Logical::Bits(_, y, r))
                if carrier == I64X2
                    && a.ty == Ty::U64
                    && x == y
                    && matches!(
                        x,
                        Bits::And | Bits::Or | Bits::Xor | Bits::WrapAdd | Bits::WrapSub
                    ) =>
            {
                (Step::Integer(*x), l, r)
            }
            _ => return None,
        };
        let ([a0, a1], [b0, b1]) = (left.as_slice(), right.as_slice()) else {
            return None;
        };
        self.pair_recipe(a0, b0, carrier, recipe, depth + 1)?;
        self.pair_recipe(a1, b1, carrier, recipe, depth + 1)?;
        recipe.push(op);
        Some(())
    }

    pub(super) fn pack_scalars(&mut self, fields: &[Expr], carrier: Type) -> Option<Value> {
        let [a, b] = fields else { return None };
        if self.pairs.visits >= self.pairs.limit
            || !matches!(a.kind, Logical::Float(..) | Logical::Bits(..))
        {
            return None;
        }
        let start = self.loops.measure.then(std::time::Instant::now);
        let mut recipe = Vec::new();
        if self.pair_recipe(a, b, carrier, &mut recipe, 0).is_none() {
            self.pairs.declined += 1;
            if let Some(t) = start {
                self.pairs.elapsed += t.elapsed().as_nanos();
                self.pairs.record(format_args!("{carrier}:incompatible"));
            }
            return None;
        }
        if start.is_some() {
            let ops = recipe.len() / 2;
            self.pairs.record(format_args!("{carrier}:packed({ops})"));
        }
        let mut stack = Vec::with_capacity(8);
        for step in recipe {
            if let Step::Input(var) = step {
                stack.push(self.fb.use_var(var));
                continue;
            }
            let rhs = stack.pop().expect("right lane operand");
            let lhs = stack.pop().expect("left lane operand");
            let value = match step {
                Step::Float(Float::Add) => self.fb.ins().fadd(lhs, rhs),
                Step::Float(Float::Sub) => self.fb.ins().fsub(lhs, rhs),
                Step::Float(Float::Mul) => self.fb.ins().fmul(lhs, rhs),
                Step::Float(Float::Div) => self.fb.ins().fdiv(lhs, rhs),
                Step::Integer(Bits::WrapAdd) => self.fb.ins().iadd(lhs, rhs),
                Step::Integer(Bits::WrapSub) => self.fb.ins().isub(lhs, rhs),
                Step::Integer(Bits::And) => self.fb.ins().band(lhs, rhs),
                Step::Integer(Bits::Or) => self.fb.ins().bor(lhs, rhs),
                Step::Integer(Bits::Xor) => self.fb.ins().bxor(lhs, rhs),
                _ => unreachable!("only admitted scalar operators reach emission"),
            };
            stack.push(value);
            self.pairs.packed += 1;
        }
        debug_assert_eq!(stack.len(), 1);
        if let Some(t) = start {
            self.pairs.elapsed += t.elapsed().as_nanos();
        }
        stack.pop()
    }
}
