//! A successful private call can carry a checked relation between its
//! result and the storage it borrowed. Prove it from every return of a
//! tag, then consume it only on the corresponding edge of that call.
//! Facts have no lifetime beyond the next possible write or reentry.
use super::{CondCode, Data, Flow, Function, IntCC, Op, Value, ValueDef, reads};
use crate::compiler::native::{alias::Root, inline::Candidates, regions};
use cranelift_codegen::ir::{Block, ExternalName, Inst, MemFlagsData, types::{I8, I64}};
use cranelift_module::FuncId;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::compiler::native) struct Returned {
    known: BTreeMap<FuncId, Vec<Fact>>,
}

#[derive(Default)]
pub(in crate::compiler::native) struct Counts {
    pub facts: usize,
    pub bounds: usize,
    pub bytes: usize,
    pub loads: usize,
}

// Internal signatures are final. Keep no SSA names from the callee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field {
    argument: usize,
    offset: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Test {
    // The second result compared with a full word in the record.
    Word,
    // The byte indexed by the second result in a buffer named by
    // the record, compared with zero.
    Byte,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fact {
    tag: i64,
    field: Field,
    test: Test,
    cond: IntCC,
}

struct Observation {
    field: Field,
    test: Test,
    cond: IntCC,
    reads: [Inst; 2],
}

struct Body<'a> {
    f: &'a Function,
    flow: Flow,
    roots: &'a [(Value, Root)],
    summaries: &'a Returned,
}

fn target(f: &Function, i: Inst) -> Option<FuncId> {
    let Data::Call { opcode: Op::Call, func_ref, .. } = f.dfg.insts[i] else { return None };
    if f.dfg.ext_funcs[func_ref].patchable { return None }
    let ExternalName::User(reference) = f.dfg.ext_funcs[func_ref].name else { return None };
    let name = &f.params.user_named_funcs()[reference];
    (name.namespace == 0).then(|| FuncId::from_u32(name.index))
}

impl Body<'_> {
    fn name(&self, v: Value) -> Value {
        self.flow.resolved(self.f, v)
    }

    fn definition(&self, v: Value) -> Option<Inst> {
        match self.f.dfg.value_def(self.name(v)) {
            ValueDef::Result(i, 0) => Some(i),
            _ => None,
        }
    }

    fn constant(&self, v: Value) -> Option<i64> {
        match self.f.dfg.insts[self.definition(v)?] {
            Data::UnaryImm { opcode: Op::Iconst, imm } => Some(imm.bits()),
            _ => None,
        }
    }

    fn unextend(&self, v: Value) -> Value {
        let v = self.name(v);
        if let Some(i) = self.definition(v)
            && let Data::Unary { opcode: Op::Uextend, arg } = self.f.dfg.insts[i]
        {
            self.name(arg)
        } else {
            v
        }
    }

    fn comparison(&self, v: Value) -> Option<(IntCC, Value, Value)> {
        let i = self.definition(self.unextend(v))?;
        let Data::IntCompare { cond, args: [a, b], .. } = self.f.dfg.insts[i] else { return None };
        Some((cond, self.name(a), self.name(b)))
    }

    // Both the producer and the consumer must identify a checked
    // record loan. A pointer-shaped integer conveys no such right.
    fn field(&self, addr: Value, offset: i64, test: Test) -> Option<Field> {
        let (value, mask, delta) = regions::direct_place(self.f, Some(&self.flow), addr)?;
        let root = &self.roots.iter().find(|(v, _)| *v == value)?.1;
        let offset = delta.checked_add(offset)?;
        if offset < 0 || offset.checked_add(8)? > i64::from(root.bytes)
            || (test == Test::Byte && !root.owners.contains(&offset))
        {
            return None;
        }
        Some(Field { argument: mask.trailing_zeros() as usize, offset })
    }

    fn load(&self, v: Value, after: Option<Inst>) -> Option<(Inst, Value, i64)> {
        let i = self.definition(v)?;
        let Data::Load { opcode: Op::Load, arg, flags, offset } = self.f.dfg.insts[i] else { return None };
        let mode = self.f.dfg.mem_flags[flags].with_alias_region(None);
        if (mode != MemFlagsData::new() && mode != MemFlagsData::new().with_notrap())
            || after.is_some_and(|edge| !self.flow.domtree.dominates(edge, i, &self.f.layout))
        {
            return None;
        }
        Some((i, self.name(arg), i64::from(offset)))
    }

    fn tested(&self, condition: Value, item: Value, after: Option<Inst>) -> Option<Observation> {
        let (cc, a, b) = self.comparison(condition)?;
        for (cond, x, y) in [(cc, a, b), (cc.swap_args(), b, a)] {
            if x == item && self.f.dfg.value_type(y) == I64 {
                let (load, base, offset) = self.load(y, after)?;
                return Some(Observation {
                    field: self.field(base, offset, Test::Word)?, test: Test::Word, cond, reads: [load; 2],
                });
            }
            if !matches!(cond, IntCC::Equal | IntCC::NotEqual) || self.constant(y) != Some(0) {
                continue;
            }
            let byte = self.unextend(x);
            if self.f.dfg.value_type(byte) != I8 { continue }
            let (read, address, displacement) = self.load(byte, after)?;
            if displacement != 0 { continue }
            let Data::Binary { opcode: Op::Iadd, args: [l, r] } =
                self.f.dfg.insts[self.definition(address)?] else { continue };
            let (l, r) = (self.name(l), self.name(r));
            let pointer = if l == item { r } else if r == item { l } else { continue };
            let (ptr, base, offset) = self.load(pointer, after)?;
            return Some(Observation {
                field: self.field(base, offset, Test::Byte)?, test: Test::Byte, cond, reads: [ptr, read],
            });
        }
        None
    }

    // Rebase the callee's field into a checked argument of this body.
    fn map(&self, call: Inst, fact: Fact) -> Option<Fact> {
        let base = *self.f.dfg.inst_args(call).get(fact.field.argument)?;
        let field = self.field(base, fact.field.offset, fact.test)?;
        Some(Fact { field, ..fact })
    }

    // Only follow a unique incoming edge. A true and a false edge
    // reaching the same block do not prove a condition.
    fn predecessor(&self, b: Block) -> Option<(Block, Inst)> {
        let mut incoming = self.flow.cfg.pred_iter(b);
        let pred = incoming.next()?;
        if incoming.next().is_some() { return None }
        Some((pred.block, pred.inst))
    }

    fn exit(&self, mut block: Block, tag: Value, item: Value) -> Option<(Option<i64>, Vec<Fact>)> {
        let item = self.name(item);
        let Some(tag) = self.constant(tag) else {
            // A forwarded pair must be the two original results of
            // one call. A tag detached from its payload is insufficient.
            let call = self.definition(tag)?;
            let source = self.summaries.known.get(&target(self.f, call)?)?;
            if self.f.dfg.inst_results(call).get(1) != Some(&item) { return None }
            return Some((None, source.iter().filter_map(|&fact| self.map(call, fact)).collect()));
        };
        let mut facts = Vec::new();
        for _ in 0..24 {
            let Some((pred, i)) = self.predecessor(block) else { break };
            match self.f.dfg.insts[i] {
                Data::Brif { arg, blocks, .. } => {
                    let [yes, no] = blocks.map(|dest| dest.block(&self.f.dfg.value_lists));
                    if yes == no { break }
                    if let Some(Observation { field, test, cond, .. }) = self.tested(arg, item, None) {
                        let cond = if block == yes { cond } else { cond.complement() };
                        facts.push(Fact { tag, field, test, cond });
                        if facts.len() == 4 { break }
                    }
                }
                Data::Jump { .. } => {}
                _ => break,
            }
            block = pred;
        }
        Some((Some(tag), facts))
    }

    fn publish(&self, exits: &[(Block, Inst)]) -> Option<Vec<Fact>> {
        let mut rows = Vec::new();
        for &(block, i) in exits {
            if !self.flow.domtree.is_reachable(block) { continue }
            let &[tag, item] = self.f.dfg.inst_args(i) else { return None };
            // Converting a diamond to a select can leave the same
            // payload and different tags. Treat both arms as possible.
            if let Some(def) = self.definition(tag)
                && let Data::Ternary { opcode: Op::Select, args: [_, a, b] } = self.f.dfg.insts[def]
            {
                rows.push(self.exit(block, a, item)?);
                rows.push(self.exit(block, b, item)?);
            } else {
                rows.push(self.exit(block, tag, item)?);
            }
        }
        let mut result = Vec::new();
        for &fact in rows.iter().flat_map(|(_, items)| items) {
            if !result.contains(&fact) && rows.iter().all(|(tag, items)| {
                tag.is_some_and(|t| t != fact.tag) || items.contains(&fact)
            }) {
                result.push(fact);
                if result.len() == 8 { break }
            }
        }
        Some(result)
    }

    fn accepts(&self, v: Value, tag: Value, expected: i64) -> Option<bool> {
        if self.name(v) == tag && expected == 0 { return Some(false) }
        let (cc, a, b) = self.comparison(v)?;
        let value = if a == tag { b } else if b == tag { a } else { return None };
        if self.constant(value)? != expected { return None }
        match cc {
            IntCC::Equal => Some(true),
            IntCC::NotEqual => Some(false),
            _ => None,
        }
    }

    // The postcondition is available only on the exact tag edge.
    // Require an unbroken path from the call through all dependent
    // reads. Even the first load must follow the successful tag test.
    fn consume(&self, call: Inst, source: &[Fact], edits: &mut BTreeMap<Inst, (bool, Observation)>) {
        let f = self.f;
        let &[tag, item] = f.dfg.inst_results(call) else { return };
        let mut cursor = f.layout.next_inst(call);
        let mut accepted = None;
        for _ in 0..64 {
            let Some(i) = cursor else { break };
            let dest = match f.dfg.insts[i] {
                Data::Jump { destination, .. } => destination,
                Data::Brif { arg, blocks, .. } => {
                    if blocks[0].block(&f.dfg.value_lists) == blocks[1].block(&f.dfg.value_lists) { break }
                    let taken = if let Some((expected, edge)) = accepted {
                        let Some(observed) = self.tested(arg, item, Some(edge)) else { break };
                        let Observation { field, test, cond, .. } = observed;
                        let Some(fact) = source.iter().find(|fact| {
                            fact.tag == expected && fact.test == test
                                && (cond == fact.cond || cond == fact.cond.complement())
                                && self.map(call, **fact).is_some_and(|mapped| mapped.field == field)
                        }) else { break };
                        let yes = cond == fact.cond;
                        edits.insert(i, (yes, observed));
                        yes
                    } else {
                        let Some((expected, yes)) = source.iter().find_map(|fact| {
                            Some((fact.tag, self.accepts(arg, tag, fact.tag)?))
                        }) else { break };
                        accepted = Some((expected, i));
                        yes
                    };
                    blocks[usize::from(!taken)]
                }
                _ if reads::barrier(f, i) => break,
                _ => {
                    cursor = f.layout.next_inst(i);
                    continue;
                }
            };
            let block = dest.block(&f.dfg.value_lists);
            if self.predecessor(block).is_none_or(|(_, pred)| pred != i) { break }
            cursor = f.layout.first_inst(block);
        }
    }
}

// Stores into this frame cannot modify an incoming record or one
// of its existing allocations. Unlocated writes are always barriers.
fn private_store(f: &Function, i: Inst) -> bool {
    let Data::Store { opcode: Op::Store, args: [_, addr], offset, flags } = f.dfg.insts[i] else { return false };
    if f.dfg.mem_flags[flags].volatile() { return false }
    let ValueDef::Result(def, 0) = f.dfg.value_def(f.dfg.resolve_aliases(addr)) else { return false };
    let Data::StackAddr { opcode: Op::StackAddr, stack_slot, offset: base } = f.dfg.insts[def]
        else { return false };
    let start = i64::from(base) + i64::from(offset);
    let bytes = f.dfg.value_type(f.dfg.inst_args(i)[0]).bytes();
    start >= 0 && start + i64::from(bytes) <= i64::from(f.sized_stack_slots[stack_slot].size)
}

// A repeated ordinary load in the proven predicate already succeeded
// at the identical address in the callee. Retire only dead instructions
// in this expression. Do not mark a surviving load safe to speculate.
fn retire(
    f: &mut Function, budget: &mut usize, mut dead: Vec<Value>, reads: &[Inst],
) -> usize {
    let cost = f.dfg.num_values() + f.dfg.num_insts();
    if cost > *budget || cost > 8192 { return 0 }
    *budget -= cost;
    let mut uses = vec![0usize; f.dfg.num_values()];
    for block in f.layout.blocks() {
        for i in f.layout.block_insts(block) {
            for v in f.dfg.inst_values(i) {
                if *budget == 0 { return 0 }
                *budget -= 1;
                uses[f.dfg.resolve_aliases(v).as_u32() as usize] += 1;
            }
        }
    }
    let mut removed = 0;
    while let Some(v) = dead.pop() {
        let v = f.dfg.resolve_aliases(v);
        if uses[v.as_u32() as usize] != 0 { continue }
        let ValueDef::Result(i, 0) = f.dfg.value_def(v) else { continue };
        if f.layout.inst_block(i).is_none() { continue }
        match f.dfg.insts[i].opcode() {
            Op::Icmp | Op::Iadd | Op::Uextend => {}
            Op::Load if reads.contains(&i) => removed += 1,
            _ => continue,
        }
        for a in f.dfg.inst_values(i) {
            let a = f.dfg.resolve_aliases(a);
            let count = &mut uses[a.as_u32() as usize];
            *count -= 1;
            if *count == 0 { dead.push(a); }
        }
        f.layout.remove_inst(i);
    }
    removed
}

impl Returned {
    pub(in crate::compiler::native) fn run(
        &mut self, id: FuncId, f: &mut Function, roots: &[(Value, Root)],
        regions: &regions::Regions, budget: &mut usize, counts: &mut Counts,
    ) -> &'static str {
        if roots.is_empty() || roots.len() > 32 { return "no-loan" }
        let mut publish = matches!(&f.signature.returns[..], [a, b] if a.value_type == I64 && b.value_type == I64);
        let n = f.dfg.num_insts();
        if n > 1536 || f.dfg.num_values() > 4096 || f.dfg.num_blocks() > 384 || f.dfg.ext_funcs.len() > 256 {
            return "size";
        }
        let consumes = !self.known.is_empty() && Candidates::calls(f).any(|id| self.known.contains_key(&id));
        if !publish && !consumes {
            return "no-pair";
        }
        if *budget < n { return "budget" }
        *budget -= n;
        let mut exits = Vec::new();
        let mut callers = Vec::new();
        for b in f.layout.blocks() {
            for i in f.layout.block_insts(b) {
                if consumes && let Some(source) = target(f, i).and_then(|callee| self.known.get(&callee)) {
                    if callers.len() < 16 { callers.push((i, source)); }
                } else if publish && reads::barrier(f, i) && !private_store(f, i)
                    && !regions.read_only_call(f, i)
                {
                    if !consumes { return "no-source" }
                    publish = false;
                }
                let op = f.dfg.insts[i].opcode();
                if publish && op.is_return() {
                    if op != Op::Return || exits.len() >= 16 { publish = false }
                    else { exits.push((b, i)); }
                }
            }
        }
        if !publish { exits.clear() }
        if callers.is_empty() && exits.is_empty() { return "no-source" }
        let charge = n + exits.len() * 48 + callers.len() * 64;
        if *budget < charge { return "budget" }
        *budget -= charge;
        let body = Body { f, flow: Flow::for_scalars(f), roots, summaries: self };
        let mut edits = BTreeMap::new();
        for (call, source) in callers {
            if f.layout.inst_block(call).is_some_and(|block| body.flow.domtree.is_reachable(block)) {
                body.consume(call, source, &mut edits);
            }
        }
        // Infer against the original graph. A caller never needs to
        // assume the result of a pending or future transformation.
        if let Some(facts) = body.publish(&exits) && !facts.is_empty() {
            counts.facts = facts.len();
            self.known.insert(id, facts);
        }
        let mut dead = Vec::new();
        let mut reads = Vec::new();
        for (i, (taken, observed)) in edits {
            let Data::Brif { arg, blocks, .. } = f.dfg.insts[i] else { unreachable!() };
            f.dfg.insts[i] = Data::Jump { opcode: Op::Jump, destination: blocks[usize::from(!taken)] };
            dead.push(arg);
            reads.extend(observed.reads);
            match observed.test {
                Test::Word => counts.bounds += 1,
                Test::Byte => counts.bytes += 1,
            }
        }
        if !dead.is_empty() {
            counts.loads = retire(f, budget, dead, &reads);
            "applied"
        }
        else if counts.facts != 0 { "published" }
        else { "no-match" }
    }
}

#[cfg(test)]
mod tests;
