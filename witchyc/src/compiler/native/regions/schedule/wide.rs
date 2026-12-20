//! Vectorize adjacent fields in a scheduled, straight-line numeric
//! update. Pair backwards from stores. Scalar users (including ordered
//! reductions) still observe their own original lane.
use super::{Data, Field, Function, Inst, Op, Root, Value, ValueDef, plain_place};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Block, InstBuilder,
        types::{F64, F64X2, I64, I64X2},
    },
};

type Pair = [Inst; 2];

fn id(i: Inst) -> usize {
    i.as_u32() as usize
}

struct Plan<'a> {
    f: &'a Function,
    block: Block,
    order: Vec<usize>,
    fields: Vec<Option<Field>>,
    paired: Vec<Option<Pair>>,
    steps: Vec<Pair>,
    fuel: usize,
}

impl Plan<'_> {
    fn adjacent(&self, [a, b]: Pair) -> bool {
        let (Some(x), Some(y)) = (self.fields[id(a)], self.fields[id(b)]) else {
            return false;
        };
        x.end == y.start && x.flags == y.flags && x.root == y.root && x.ty == y.ty
    }

    fn inputs(&self, [a, b]: Pair, k: usize) -> [Value; 2] {
        let d = &self.f.dfg;
        [a, b].map(|i| d.resolve_aliases(d.inst_args(i)[k]))
    }

    fn trees(&mut self, [x, y]: [Value; 2], depth: usize) -> bool {
        if x == y {
            return true;
        }
        if depth == 0 || self.fuel == 0 {
            return false;
        }
        self.fuel -= 1;
        let d = &self.f.dfg;
        let [ValueDef::Result(a, 0), ValueDef::Result(b, 0)] = [x, y].map(|v| d.value_def(v))
        else {
            return false;
        };
        let pair = [a, b];
        // Shared scalar operands may come from a dominating block. A
        // paired producer, however, must be in this very same update.
        if self.f.layout.inst_block(a) != Some(self.block)
            || self.f.layout.inst_block(b) != Some(self.block)
        {
            return false;
        }
        if let Some(was) = self.paired[id(a)] {
            return was == pair;
        }
        let ty = d.value_type(x);
        if self.paired[id(b)].is_some() || !matches!(ty, F64 | I64) || d.value_type(y) != ty {
            return false;
        }
        let op = d.insts[a].opcode();
        if d.insts[b].opcode() != op {
            return false;
        }
        match op {
            Op::Load if self.adjacent(pair) => {}
            Op::Fadd
            | Op::Fsub
            | Op::Fmul
            | Op::Fdiv
            | Op::Iadd
            | Op::Isub
            | Op::Band
            | Op::Bor
            | Op::Bxor => {
                for k in 0..2 {
                    if !self.trees(self.inputs(pair, k), depth - 1) {
                        return false;
                    }
                }
            }
            _ => return false,
        }
        // A child can share a definition with another path in the tree.
        // Each instruction may contribute to just one pair.
        self.add(pair)
    }

    fn add(&mut self, pair: Pair) -> bool {
        if self.steps.len() >= 160 || pair.iter().any(|&i| self.paired[id(i)].is_some()) {
            return false;
        }
        for i in pair {
            self.paired[id(i)] = Some(pair);
        }
        self.steps.push(pair);
        true
    }

    fn anchor(&self, [a, b]: Pair) -> Inst {
        // Both loads see the initial value. All writes are disjoint.
        // Arithmetic at the later definition has both inputs available,
        // subject to the availability check below.
        let first = self.f.dfg.insts[a].opcode() == Op::Load;
        if (self.order[id(a)] < self.order[id(b)]) == first {
            a
        } else {
            b
        }
    }

    fn ready(&self, inst: Inst) -> usize {
        self.order[id(self.paired[id(inst)].map_or(inst, |p| self.anchor(p)))]
    }

    fn eligible(&self) -> bool {
        // Moving a definition later must not delay a use, including any
        // scalar side consumer or a shared scalar in a different pair.
        let d = &self.f.dfg;
        let mut arithmetic = 0;
        for &[i, _] in &self.steps {
            if !matches!(d.insts[i].opcode(), Op::Load | Op::Store) {
                arithmetic += 1;
            }
        }
        if arithmetic < 4 {
            return false;
        }
        for i in self.f.layout.block_insts(self.block) {
            let pos = self.ready(i);
            for v in d.inst_values(i) {
                if let ValueDef::Result(def, _) = d.value_def(d.resolve_aliases(v))
                    && self.paired[id(def)].is_some()
                    && self.ready(def) >= pos
                {
                    return false;
                }
            }
        }
        true
    }
}

// The scheduler established disjoint plain loans, bounded offsets and
// no trapping computations or effects beyond the stores in this block.
pub(super) fn pack(f: &mut Function, block: Block, roots: &[(Value, Root)], budget: &mut usize) -> usize {
    let n = f.dfg.num_insts();
    if *budget < n * 2 {
        return 0;
    }
    *budget -= n * 2;
    let mut p = Plan {
        f,
        block,
        order: vec![0; n],
        fields: vec![None; n],
        paired: vec![None; n],
        steps: Vec::new(),
        fuel: n,
    };
    let mut stores = Vec::new();
    for (pos, i) in f.layout.block_insts(block).enumerate() {
        p.order[id(i)] = pos;
        let d = &f.dfg;
        let (ptr, flags, offset, writing, ty) = match d.insts[i] {
            Data::Load {
                arg, flags, offset, ..
            } => (arg, flags, offset, false, d.value_type(d.first_result(i))),
            Data::Store {
                args: [v, ptr],
                flags,
                offset,
                ..
            } => (ptr, flags, offset, true, d.value_type(v)),
            _ => continue,
        };
        if !matches!(ty, I64 | F64) {
            return 0;
        }
        let Some(field) = plain_place(f, None, roots, ptr, writing)
            .and_then(|r| Field::new(r, offset.into(), ty, flags))
            .filter(|a| a.within_loan(f, roots))
        else {
            return 0;
        };
        if stores
            .iter()
            .any(|&s| field.overlaps(p.fields[id(s)].unwrap()))
        {
            return 0;
        }
        p.fields[id(i)] = Some(field);
        if writing {
            stores.push(i);
        }
    }
    let mut count = 0;
    for w in stores.windows(2) {
        let pair = [w[0], w[1]];
        if p.paired[id(w[0])].is_some() || !p.adjacent(pair) {
            continue;
        }
        let saved = p.steps.len();
        let values = p.inputs(pair, 0);
        if values[0] != values[1] && p.trees(values, 24) && p.add(pair) {
            count += 1;
        } else {
            for pair in p.steps.drain(saved..) {
                for i in pair {
                    p.paired[id(i)] = None;
                }
            }
        }
    }
    if count < 2 || !p.eligible() {
        return 0;
    }
    let edits: Vec<_> = p.steps.iter().map(|&pair| (pair, p.anchor(pair))).collect();
    let fields = p.fields;
    emit(f, &edits, &fields);
    count
}

fn emit(f: &mut Function, edits: &[(Pair, Inst)], fields: &[Option<Field>]) {
    let mut vectors = vec![None; f.dfg.num_insts()];
    let mut replaced = Vec::new();
    for &(pair @ [a, b], anchor) in edits {
        let op = f.dfg.insts[a].opcode();
        let field = fields[id(a)].map(|x| {
            let entry = f.layout.entry_block().unwrap();
            let base = f.dfg.block_params(entry)[x.root.trailing_zeros() as usize];
            (base, f.dfg.mem_flags[x.flags.unwrap()], x.start as i32)
        });
        let lane = fields[id(a)].map_or_else(|| f.dfg.value_type(f.dfg.first_result(a)), |x| x.ty);
        let ty = if lane == F64 { F64X2 } else { I64X2 };
        let mut c = FuncCursor::new(f).at_inst(anchor);
        let mut operand = |k: usize| {
            let d = &c.func.dfg;
            let [x, y] = pair.map(|i| d.resolve_aliases(d.inst_args(i)[k]));
            if x == y {
                c.ins().splat(ty, x)
            } else {
                let ValueDef::Result(i, _) = d.value_def(x) else {
                    unreachable!()
                };
                vectors[id(i)].unwrap()
            }
        };
        let vector = match op {
            Op::Load => {
                let (base, flags, offset) = field.unwrap();
                c.ins().load(ty, flags, base, offset)
            }
            Op::Store => {
                let v = operand(0);
                let (base, flags, offset) = field.unwrap();
                c.ins().store(flags, v, base, offset);
                continue;
            }
            _ => {
                let x = operand(0);
                let y = operand(1);
                match op {
                    Op::Fadd => c.ins().fadd(x, y),
                    Op::Fsub => c.ins().fsub(x, y),
                    Op::Fmul => c.ins().fmul(x, y),
                    Op::Fdiv => c.ins().fdiv(x, y),
                    Op::Iadd => c.ins().iadd(x, y),
                    Op::Isub => c.ins().isub(x, y),
                    Op::Band => c.ins().band(x, y),
                    Op::Bor => c.ins().bor(x, y),
                    Op::Bxor => c.ins().bxor(x, y),
                    _ => unreachable!(),
                }
            }
        };
        vectors[id(a)] = Some(vector);
        let lo = c.ins().extractlane(vector, 0);
        let hi = c.ins().extractlane(vector, 1);
        replaced.extend([(a, lo), (b, hi)]);
    }
    for (i, v) in replaced {
        let old = f.dfg.first_result(i);
        f.dfg.clear_results(i);
        f.dfg.change_to_alias(old, v);
    }
    for &(pair, _) in edits {
        for i in pair {
            f.layout.remove_inst(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        ir::{AbiParam, MemFlagsData},
        settings::{Flags, builder},
    };

    #[test]
    fn pairing_needs_disjoint_writes_and_available_lanes() {
        for case in [
            "packed",
            "overlap",
            "readback",
            "early",
            "budget",
            "different",
        ] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            f.signature.params.push(AbiParam::new(I64));
            f.signature.params.push(AbiParam::new(F64));
            f.signature.returns.push(AbiParam::new(F64));
            let base = f.dfg.append_block_param(b, I64);
            let factor = f.dfg.append_block_param(b, F64);
            let mut c = FuncCursor::new(&mut f).at_bottom(b);
            let flags = MemFlagsData::new();
            let mut result = None;
            for k in 0..8 {
                let v = c.ins().load(F64, flags, base, k * 8);
                let x = if case == "different" && k % 2 == 0 {
                    c.ins().fsub(v, factor)
                } else {
                    c.ins().fadd(v, factor)
                };
                if case == "early" && k == 0 {
                    result = Some(c.ins().fneg(x));
                }
                let offset = if case == "overlap" && k == 2 {
                    12
                } else {
                    k * 8
                };
                c.ins().store(flags, x, base, offset);
                if k == 3 && case == "readback" {
                    c.ins().load(F64, flags, base, 12);
                }
                result.get_or_insert(x);
            }
            c.ins().return_(&[result.unwrap()]);
            let before = f.display().to_string();
            let mut budget = if case == "budget" { 1 } else { 1024 };
            let loan = Root {
                bytes: 64,
                mutable: true,
                owners: Default::default(),
            };
            let pairs = pack(&mut f, b, &[(base, loan)], &mut budget);
            if case == "packed" {
                assert_eq!(pairs, 4);
                assert_eq!(f.display().to_string().matches("load.f64x2").count(), 4);
                cranelift_codegen::verify_function(&f, &Flags::new(builder())).unwrap();
            } else {
                assert_eq!(pairs, 0, "{case}");
                assert_eq!(f.display().to_string(), before, "{case}");
            }
        }
    }
}
