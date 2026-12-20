//! Reuse a plain loan across a loop, or supply just the missing edge of
//! a partially redundant computation. Never split an edge, move a call,
//! assume a guard, or speculate a possibly failing access.
use super::{
    Data, Field, FieldJoin, Flow, Function, Inst, Op, Regions, Root, Value, ValueDef, clobber,
    crowded_call, cycle::state::Loans, place,
};
use crate::compiler::native::{alias, reads};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{Block, InstBuilder, MemFlagsData},
    loop_analysis::{Loop, LoopAnalysis},
};

#[derive(Default)]
pub(in crate::compiler::native) struct Counts {
    pub hoisted: usize,
    pub descriptors: usize,
    pub loads: usize,
    pub arithmetic: usize,
}

struct Context<'a> {
    flow: &'a Flow,
    regions: &'a Regions,
    roots: &'a [(Value, Root)],
    fuel: usize,
}

fn replace(f: &mut Function, i: Inst, value: Value) {
    let old = f.dfg.first_result(i);
    f.dfg.clear_results(i);
    f.dfg.change_to_alias(old, value);
    f.layout.remove_inst(i);
}

// The only new memory operation allowed is an ordinary scalar load
// within a live direct loan. Do not reconstruct the address from the
// pointer expression inside a loop or from a predecessor's local value.
fn emit(f: &mut Function, at: Inst, field: Field) -> Value {
    let entry = f.layout.entry_block().unwrap();
    let base = f.dfg.block_params(entry)[field.root.trailing_zeros() as usize];
    let flags = f.dfg.mem_flags[field.flags.unwrap()];
    FuncCursor::new(f)
        .at_inst(at)
        .ins()
        .load(field.ty, flags, base, field.start as i32)
}

impl Context<'_> {
    fn visit(&mut self) -> Option<()> {
        self.fuel = self.fuel.checked_sub(1)?;
        Some(())
    }

    fn access(&self, f: &Function, i: Inst) -> Option<(Field, Value)> {
        let d = &f.dfg;
        let (ptr, offset, flags, v, write) = match d.insts[i] {
            Data::Load {
                opcode: Op::Load,
                arg,
                offset,
                flags,
            } => (arg, offset, flags, d.first_result(i), false),
            Data::Store {
                opcode: Op::Store,
                args: [v, arg],
                offset,
                flags,
            } => (arg, offset, flags, v, true),
            _ => return None,
        };
        let at = place(f, self.flow, self.roots, ptr, write)?;
        let field = Field::new(at, offset.into(), d.value_type(v), flags)?;
        (field.ty.bytes() <= 8 && field.within_loan(f, self.roots)).then_some((field, v))
    }

    fn preserves(&mut self, f: &Function, i: Inst, field: Field) -> bool {
        let op = f.dfg.insts[i].opcode();
        if !clobber(op) {
            return true;
        }
        if op == Op::Store {
            return self
                .access(f, i)
                .is_some_and(|(other, _)| !field.overlaps(other));
        }
        self.regions
            .effects(f, self.flow, self.roots, i)
            .is_some_and(|writes| !writes.clobbers(field))
            && (!op.is_call() || !crowded_call(f, i, &mut self.fuel))
    }

    // The handle and scalar metadata of a live exclusive record are
    // initialized even if none of its elements are. Use the same word
    // inventory as state forwarding. Never speculate a payload load.
    fn descriptor(&self, f: &Function, i: Inst, loans: &Loans) -> Option<Field> {
        let (base, field) = super::cycle::field(f, self.flow, i)?;
        let (_, root) = self.roots.iter().find(|(v, _)| *v == base)?;
        (root.mutable
            && !root.owners.is_empty()
            && field.end <= i64::from(root.bytes)
            && loans.selected(base, field, root)
            && f.dfg.mem_flags[field.flags?].with_alias_region(None) == MemFlagsData::new())
        .then_some(field)
    }

    // A write through a checked payload loan cannot resize or exchange
    // its owner. Any direct record store, call or unknown destination
    // keeps the original descriptor loads. Check every latch together.
    fn stable_records(&mut self, f: &Function, loans: &Loans, writes: &[Inst]) -> bool {
        let mut stores = Vec::new();
        for &i in writes {
            let Data::Store {
                opcode: Op::Store,
                args: [_, addr],
                flags,
                ..
            } = f.dfg.insts[i]
            else {
                return false;
            };
            if f.dfg.mem_flags[flags].with_alias_region(None) != MemFlagsData::new() {
                return false;
            }
            stores.push((i, addr));
        }
        alias::outside_records(
            f,
            self.flow,
            self.roots,
            loans.views,
            loans.numbers,
            &stores,
        )
    }

    fn hoist(
        &mut self,
        f: &mut Function,
        loops: &LoopAnalysis,
        lp: Loop,
        loans: Option<&Loans>,
        stats: &mut Counts,
    ) -> Option<()> {
        let header = loops.loop_header(lp);
        let mut jump = None;
        for edge in self.flow.cfg.pred_iter(header) {
            self.visit()?;
            if !loops.is_in_loop(edge.block, lp)
                && (jump.replace(edge.inst).is_some()
                    || f.dfg.insts[edge.inst].opcode() != Op::Jump
                    || !self.flow.domtree.block_dominates(edge.block, header))
            {
                return None;
            }
        }
        let at = jump?;
        let mut reads = Vec::new();
        let mut descriptors = Vec::new();
        let mut writes = Vec::new();
        // Check every block of the natural loop, including nested loops
        // and all latches. Reject side entrances and unknown effects.
        for block in f.layout.blocks() {
            self.visit()?;
            if !loops.is_in_loop(block, lp) {
                continue;
            }
            if !self.flow.domtree.block_dominates(header, block) {
                return None;
            }
            if block != header {
                for pred in self.flow.cfg.pred_iter(block) {
                    self.visit()?;
                    if !loops.is_in_loop(pred.block, lp) {
                        return None;
                    }
                }
            }
            for i in f.layout.block_insts(block) {
                self.visit()?;
                if reads::ordered(f, i) {
                    return None;
                }
                let op = f.dfg.insts[i].opcode();
                if clobber(op) {
                    if writes.len() == 16 {
                        return None;
                    }
                    writes.push(i);
                } else if op == Op::Load
                    && reads.len() < 8
                    && let Some((field, _)) = self.access(f, i)
                {
                    reads.push((i, field));
                } else if op == Op::Load
                    && descriptors.len() < 8
                    && let Some(loans) = loans
                    && let Some(field) = self.descriptor(f, i, loans)
                {
                    descriptors.push((i, field));
                }
            }
        }
        // Prefer groups of related reads. Limit additional register
        // pressure independently of the ordinary plain-field budget.
        if descriptors.len() >= 2
            && let Some(loans) = loans
            && self.stable_records(f, loans, &writes)
        {
            let mut words = Vec::new();
            for (i, field) in descriptors {
                let v = if let Some(&(_, v)) = words.iter().find(|(other, _)| *other == field) {
                    v
                } else if words.len() < 4 {
                    let v = emit(f, at, field);
                    words.push((field, v));
                    v
                } else {
                    continue;
                };
                replace(f, i, v);
                stats.hoisted += 1;
                stats.descriptors += 1;
            }
        }
        let mut available = Vec::new();
        for (i, field) in reads {
            if let Some(&(_, v)) = available.iter().find(|(other, _)| *other == field) {
                replace(f, i, v);
                stats.hoisted += 1;
            } else if available.len() < 2
                && writes
                    .iter()
                    .all(|&w| self.visit().is_some() && self.preserves(f, w, field))
            {
                let v = emit(f, at, field);
                replace(f, i, v);
                stats.hoisted += 1;
                available.push((field, v));
            }
        }
        Some(())
    }

    // Translate only actual block arguments or already dominating SSA
    // definitions. Nothing that produces an operand is duplicated.
    fn incoming(&self, f: &Function, block: Block, jump: Inst, value: Value) -> Option<Value> {
        let d = &f.dfg;
        let value = d.resolve_aliases(value);
        let owner = match d.value_def(value) {
            ValueDef::Param(b, n) if b == block => {
                let Data::Jump { destination, .. } = d.insts[jump] else {
                    return None;
                };
                let arg = destination.args(&d.value_lists).nth(n)?.as_value()?;
                return Some(d.resolve_aliases(arg));
            }
            ValueDef::Param(b, _) => b,
            ValueDef::Result(i, _) => f.layout.inst_block(i)?,
            _ => return None,
        };
        (owner != block
            && self
                .flow
                .domtree
                .block_dominates(owner, f.layout.inst_block(jump)?))
        .then_some(value)
    }

    fn partial(
        &mut self,
        f: &mut Function,
        block: Block,
        inst: Inst,
        jumps: [Inst; 2],
        stats: &mut Counts,
    ) -> Option<()> {
        let d = &f.dfg;
        let op = d.insts[inst].opcode();
        let mut args = [[None; 2]; 2];
        let mut inputs = [None; 2];
        let field = match d.insts[inst] {
            Data::Load {
                opcode: Op::Load, ..
            } if !self.roots.is_empty() => {
                let (field, _) = self.access(f, inst)?;
                for i in f.layout.block_insts(block).take_while(|&i| i != inst) {
                    self.visit()?;
                    if !self.preserves(f, i, field) {
                        return None;
                    }
                }
                Some(field)
            }
            Data::Binary {
                opcode: Op::Imul | Op::Fmul | Op::Fadd | Op::Fsub | Op::Bxor,
                args: pair,
            } if d.value_type(d.first_result(inst)).bytes() <= 8 => {
                for (k, jump) in jumps.into_iter().enumerate() {
                    for (slot, v) in pair.into_iter().enumerate() {
                        args[k][slot] = Some(self.incoming(f, block, jump, v)?);
                    }
                }
                None
            }
            _ => return None,
        };
        for (k, jump) in jumps.into_iter().enumerate() {
            let mut cursor = jump;
            for _ in 0..24 {
                self.visit()?;
                let Some(i) = f.layout.prev_inst(cursor) else {
                    break;
                };
                cursor = i;
                if let Some(field) = field {
                    if let Some((other, v)) = self.access(f, i)
                        && field == other
                    {
                        inputs[k] = Some(v);
                        break;
                    }
                    if !self.preserves(f, i, field) {
                        break;
                    }
                } else if let Data::Binary { opcode, args: pair } = d.insts[i]
                    && op == opcode
                    && args[k] == pair.map(|v| Some(d.resolve_aliases(v)))
                {
                    inputs[k] = Some(d.first_result(i));
                    break;
                }
            }
        }
        if inputs == [None, None] {
            return None;
        }
        // Each predecessor has a single, unconditional successor. New
        // work on a missing edge simply replaces the original evaluation.
        let inputs = jumps
            .into_iter()
            .enumerate()
            .map(|(k, j)| {
                let v = inputs[k].unwrap_or_else(|| {
                    if let Some(field) = field {
                        return emit(f, j, field);
                    }
                    let copy = f.dfg.clone_inst(inst);
                    f.dfg
                        .inst_args_mut(copy)
                        .copy_from_slice(&args[k].map(Option::unwrap));
                    f.layout.insert_inst(copy, j);
                    f.dfg.first_result(copy)
                });
                (j, v)
            })
            .collect();
        let value = FieldJoin {
            block,
            load: inst,
            inputs,
        }
        .apply(f);
        replace(f, inst, value);
        if field.is_some() {
            stats.loads += 1
        } else {
            stats.arithmetic += 1
        }
        Some(())
    }

    fn join(&mut self, f: &mut Function, block: Block, stats: &mut Counts) -> Option<()> {
        let mut pred = self.flow.cfg.pred_iter(block);
        let edges = [pred.next()?, pred.next()?];
        if pred.next().is_some()
            || edges.iter().any(|p| {
                !self.flow.domtree.is_reachable(p.block)
                    || self.flow.domtree.block_dominates(block, p.block)
                    || f.dfg.insts[p.inst].opcode() != Op::Jump
            })
        {
            return None;
        }
        let jumps = edges.map(|p| p.inst);
        let mut cursor = f.layout.first_inst(block);
        let mut edits = 0;
        for _ in 0..12 {
            let Some(i) = cursor else { break };
            self.visit()?;
            cursor = f.layout.next_inst(i);
            if f.dfg.block_params(block).len() >= 10 {
                break;
            }
            if self.partial(f, block, i, jumps, stats).is_some() {
                edits += 1;
                if edits == 2 {
                    break;
                }
            }
        }
        Some(())
    }
}

pub(in crate::compiler::native) fn run(
    f: &mut Function,
    flow: &Flow,
    loans: &Loans,
    regions: &Regions,
    remaining: &mut usize,
    lift: bool,
    pre: bool,
    stats: &mut Counts,
) -> &'static str {
    let roots = loans.roots;
    let n = f.dfg.num_insts();
    if n < 7 || n > 768 || roots.len() > 16 || f.layout.blocks().nth(2).is_none() {
        return "shape";
    }
    if n > *remaining {
        return "budget";
    }
    let limit = (*remaining).min(4096);
    let mut ctx = Context {
        flow,
        regions,
        roots,
        fuel: limit - n,
    };
    let owners = loans.descriptors
        && !loans.words.is_empty()
        && roots.iter().any(|(_, r)| r.mutable && !r.owners.is_empty());
    if lift
        && (owners || roots.iter().any(|(_, r)| r.bytes > 0 && super::readable(r)))
        && f.layout.blocks().any(|b| {
            flow.cfg
                .pred_iter(b)
                .any(|p| flow.domtree.block_dominates(b, p.block))
        })
    {
        let mut loops = LoopAnalysis::new();
        loops.compute(f, &flow.cfg, &flow.domtree);
        for lp in loops.loops().take(12) {
            if ctx.fuel == 0 || stats.hoisted >= 6 {
                break;
            }
            ctx.hoist(f, &loops, lp, owners.then_some(loans), stats);
        }
    }
    if pre {
        let mut cursor = f.layout.entry_block();
        while let Some(block) = cursor {
            if ctx.visit().is_none() || stats.loads + stats.arithmetic >= 6 {
                break;
            }
            cursor = f.layout.next_block(block);
            ctx.join(f, block, stats);
        }
    }
    *remaining -= limit - ctx.fuel;
    if stats.hoisted + stats.loads + stats.arithmetic > 0 {
        "applied"
    } else if ctx.fuel == 0 {
        "budget"
    } else {
        "no-match"
    }
}

#[test]
fn exclusive_descriptors_cross_payload_updates_only() {
    use cranelift_codegen::{
        ir::{AbiParam, ExtFuncData, ExternalName, Signature, types::I64},
        settings,
    };
    for case in [
        "payload", "record", "exchange", "untyped", "unknown", "volatile", "fence", "call",
        "disabled", "budget",
    ] {
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        let [entry, head, body, exit] = std::array::from_fn(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let record = f.dfg.append_block_param(entry, I64);
        let other = f.dfg.append_block_param(entry, I64);
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let flags = MemFlagsData::new();
        c.ins().jump(head, &[]);
        c.goto_bottom(head);
        let count = c.ins().load(I64, flags, record, 8);
        c.ins().brif(count, body, &[], exit, &[]);
        c.goto_bottom(body);
        let data = c.ins().load(I64, flags, record, 0);
        // Even when the handle moves, the first element may not be
        // initialized (or even allocated) on the zero-trip path.
        let first = c.ins().load(I64, flags, data, 0);
        let dest = match case {
            "record" => {
                c.ins().store(flags, other, record, 8);
                data
            }
            "exchange" => record,
            "unknown" => other,
            "fence" => {
                c.ins().fence();
                data
            }
            "call" => {
                let convention = c.func.signature.call_conv;
                let signature = c.func.import_signature(Signature::new(convention));
                let callee = c.func.import_function(ExtFuncData {
                    name: ExternalName::testcase("change"),
                    signature,
                    colocated: false,
                    patchable: false,
                });
                c.ins().call(callee, &[]);
                data
            }
            _ => data,
        };
        let update = c
            .ins()
            .store(flags.with_volatile(case == "volatile"), first, dest, 0);
        c.ins().jump(head, &[]);
        c.goto_bottom(exit);
        c.ins().return_(&[]);
        let flow = Flow::new(&f);
        let loans = Loans {
            roots: &[(
                record,
                Root {
                    mutable: true,
                    owners: [0].into(),
                    bytes: 16,
                },
            )],
            views: &[],
            numbers: Default::default(),
            words: &[(record, if case == "untyped" { 0 } else { 2 })],
            descriptors: case != "disabled",
            publish: false,
            synchronous: &|_| false,
        };
        let mut stats = Counts::default();
        let mut budget = if case == "budget" { 1 } else { 2048 };
        run(
            &mut f,
            &flow,
            &loans,
            &Regions::default(),
            &mut budget,
            true,
            false,
            &mut stats,
        );
        let home = |v| {
            f.layout
                .inst_block(f.dfg.value_def(f.dfg.resolve_aliases(v)).unwrap_inst())
        };
        let moved = case == "payload";
        assert_eq!(stats.descriptors, if moved { 2 } else { 0 }, "{case}");
        assert_eq!(home(count), Some(if moved { entry } else { head }));
        assert_eq!(home(data), Some(if moved { entry } else { body }));
        assert_eq!(home(first), Some(body));
        assert_eq!(f.layout.inst_block(update), Some(body));
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }
}
