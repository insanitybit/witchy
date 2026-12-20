//! Specialize oversized direct helpers with known tests and cheap residuals.
//! For static dispatch leaves copy only the selected constant return.
//! The original call operands are evaluated before the copied instructions.
use super::{Candidate, Candidates, EXPOSURE_ALLOWANCE, SMALL_WRAPPER, ir};
use ir::{InstructionData as Data, Opcode as Op, Value, ValueDef, condcodes::IntCC, types::I64};
use std::borrow::Cow;

mod residual;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::compiler::native) struct Work {
    pub relations: bool,
    pub residual: bool,
    pub tag_calls: bool,
    pub recursion: bool,
    pub limit: usize,
    pub budget: usize,
    pub visits: usize,
    pub clones: usize,
    pub growth: usize,
    pub attempts: usize,
    pub exhausted: usize,
    pub oversized_arguments: usize,
    pub elapsed: u128,
    pub measure: bool,
    pub decisions: String,
    known: BTreeMap<Value, i64>,
}

pub(super) fn literal(d: &ir::DataFlowGraph, v: Value) -> Option<i64> {
    let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else {
        return None;
    };
    match d.insts[i] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}

// Both the wrapper and its consumer must test the first result of a
// two-word call. This locates a potential tag dispatch. The inliner
// preserves both comparisons, even when this is an ordinary integer.
pub(super) fn tests_result(f: &ir::Function, site: ir::Inst) -> bool {
    let d = &f.dfg;
    let [tag, _] = d.inst_results(site) else {
        return false;
    };
    let Some(mut i) = f.layout.next_inst(site) else {
        return false;
    };
    if d.insts[i].opcode() == Op::Iconst {
        let Some(next) = f.layout.next_inst(i) else {
            return false;
        };
        i = next;
    }
    let Data::IntCompare {
        cond: IntCC::Equal | IntCC::NotEqual,
        args: [a, b],
        ..
    } = d.insts[i]
    else {
        return false;
    };
    let Some(term) = f.layout.next_inst(i) else {
        return false;
    };
    matches!(d.insts[term], Data::Brif { arg, .. } if d.resolve_aliases(arg) == d.first_result(i))
        && ((d.resolve_aliases(a) == *tag && literal(d, b).is_some())
            || (d.resolve_aliases(b) == *tag && literal(d, a).is_some()))
}

pub(super) struct Offer<'a> {
    pub body: &'a ir::Function,
    pub candidate: &'a Candidate,
    pub candidates: &'a Candidates,
    pub instructions: usize,
    pub frame_left: u32,
}

impl Offer<'_> {
    // A checked accessor often fits the leaf limit. A second layer of
    // tag handling can leave it hidden in a wrapper that exceeds the
    // ordinary wrapper limit. Price both bodies together at the use.
    fn tag_wrapper(
        &self,
        caller: &ir::Function,
        site: ir::Inst,
        visits: &mut usize,
    ) -> Option<usize> {
        let body = self.body;
        let cost = body.dfg.num_insts();
        if !self.candidates.selective
            || self.candidate.limit != SMALL_WRAPPER
            || cost > SMALL_WRAPPER + EXPOSURE_ALLOWANCE
            || body.dfg.ext_funcs.len() != 1
            || !body.global_values.is_empty()
            || !body.sized_stack_slots.is_empty()
            || !tests_result(caller, site)
        {
            return None;
        }
        let target = Candidates::calls(body).next()?;
        let leaf = self.candidates.bodies.get(&target)?;
        let size = leaf.body.dfg.num_insts();
        if cost + size > self.instructions.min(64)
            || size > leaf.limit
            || leaf.frame > self.frame_left
            || leaf.indirect_result
            || !leaf.body.dfg.ext_funcs.is_empty()
            || !leaf.body.global_values.is_empty()
            || !leaf.body.sized_stack_slots.is_empty()
        {
            return None;
        }
        *visits += cost;
        let mut calls = body
            .layout
            .blocks()
            .flat_map(|b| body.layout.block_insts(b))
            .filter(|&i| body.dfg.insts[i].opcode().is_call());
        let call = calls.next()?;
        (body.dfg.insts[call].opcode() == Op::Call
            && calls.next().is_none()
            && tests_result(body, call))
        .then_some(cost + size)
    }
}

impl Work {
    // Inspect the complete CFG before the inliner starts splitting blocks.
    // A loop parameter may feed itself unchanged. Every other incoming
    // value must be a literal, and all of them must agree.
    pub(in crate::compiler::native) fn prepare(&mut self, c: &Candidates, f: &mut ir::Function) {
        let size = f.dfg.num_insts();
        if size > 512 || size > self.budget || f.dfg.ext_funcs.len() > 32 || !c.selective {
            return;
        }
        if !Candidates::calls(f).any(|id| {
            c.bodies
                .get(&id)
                .is_some_and(|b| b.body.dfg.num_insts() > b.limit)
        }) {
            return;
        }
        let start = self.measure.then(std::time::Instant::now);
        self.visits += size;
        let d = &f.dfg;
        let mut facts = BTreeMap::new();
        let mut calls = Vec::new();
        let mut entry_literals = BTreeMap::new();
        for block in f.layout.blocks() {
            for i in f.layout.block_insts(block) {
                let inst = d.insts[i];
                if Some(block) == f.layout.entry_block() && inst.opcode() == Op::Iconst {
                    let v = d.first_result(i);
                    if d.value_type(v) == I64 {
                        if let Some(n) = literal(d, v) {
                            entry_literals.entry(n).or_insert((v, i));
                        }
                    }
                }
                if inst.opcode() == Op::Call && d.inst_args(i).len() <= 16 {
                    calls.push(i);
                }
                let edges = inst.branch_destination(&d.jump_tables, &d.exception_tables);
                if edges.len() > 2 {
                    return;
                }
                for edge in edges {
                    let to = edge.block(&d.value_lists);
                    if Some(to) == f.layout.entry_block() || edge.len(&d.value_lists) > 16 {
                        return;
                    }
                    for (&p, a) in d.block_params(to).iter().zip(edge.args(&d.value_lists)) {
                        if d.value_type(p) != I64 {
                            continue;
                        }
                        let v = a.as_value().map(|v| d.resolve_aliases(v));
                        if v == Some(p) {
                            continue;
                        }
                        let n = v.and_then(|v| literal(d, v));
                        let prev = facts.entry(p).or_insert(n);
                        if *prev != n {
                            *prev = None;
                        }
                    }
                }
            }
        }
        self.known
            .extend(facts.into_iter().filter_map(|(p, n)| Some((p, n?))));
        // The scalar pass runs after inlining. Preview its arithmetic
        // here when a computed argument could resolve a dispatch. Keep
        // every original instruction (especially checked failures) and
        // publish facts only for actual full-word arguments.
        let preview = size + d.num_values();
        if self.residual && size <= 128 && d.num_values() <= 256
            && self.visits + preview <= self.budget
            && calls.iter().any(|&i| d.inst_args(i).iter().any(|&v| {
                let v = d.resolve_aliases(v);
                d.value_type(v) == I64 && matches!(d.value_def(v), ValueDef::Result(_, _))
                    && literal(d, v).is_none()
            }))
        {
            self.visits += preview;
            let at = |v: Value| v.as_u32() as usize;
            let mut values = vec![None; d.num_values()];
            for (&p, &n) in &self.known {
                values[at(p)] = Some(n);
            }
            for block in f.layout.blocks() {
                for i in f.layout.block_insts(block) {
                    super::super::scalar::preview(f, i, &mut values);
                }
            }
            for &i in &calls {
                for &v in d.inst_args(i) {
                    let v = d.resolve_aliases(v);
                    if d.value_type(v) == I64 && literal(d, v).is_none() && let Some(n) = values[at(v)] {
                        self.known.insert(v, n);
                    }
                }
            }
        }
        // Register the wrapper with the literal visible at its calls.
        // The first matching entry constant dominates calls in later
        // blocks, but can itself follow a call in the entry block. In
        // that case keep the original operand. The value fact alone
        // still lets us specialize this call without changing the SSA.
        for call in calls {
            for index in 0..f.dfg.inst_args(call).len() {
                let actual = f.dfg.resolve_aliases(f.dfg.inst_args(call)[index]);
                if let Some(value) = self.known.get(&actual)
                    && let Some(&(entry, def)) = entry_literals.get(value)
                    && (f.layout.inst_block(call) != f.layout.entry_block()
                        || f.layout.pp_cmp(def, call).is_lt())
                {
                    f.dfg.inst_args_mut(call)[index] = entry;
                }
            }
        }
        if let Some(start) = start {
            self.elapsed += start.elapsed().as_nanos();
        }
    }

    pub(super) fn record(&mut self, site: ir::Inst, reason: &str) {
        if self.measure {
            use std::fmt::Write;
            if !self.decisions.is_empty() {
                self.decisions.push(',');
            }
            write!(self.decisions, "{site}={reason}").expect("formatting into a string");
        }
    }

    pub(super) fn specialize<'a>(
        &mut self,
        caller: &ir::Function,
        site: ir::Inst,
        args: &[Value],
        offer: Offer<'a>,
    ) -> Option<Cow<'a, ir::Function>> {
        let body = offer.body;
        let limit = offer.candidate.limit.min(offer.instructions);
        let static_dispatch = offer.candidate.static_dispatch();
        let cost = body.dfg.num_insts();
        if self.clones >= self.limit || self.visits + cost > self.budget || args.len() > 16 {
            if self.measure {
                if self.clones >= self.limit || self.visits + cost > self.budget {
                    self.exhausted += 1;
                } else {
                    self.oversized_arguments += 1;
                }
            }
            self.record(
                site,
                if self.clones >= self.limit {
                    "clone-limit"
                } else if self.visits + cost > self.budget {
                    "work-limit"
                } else {
                    "argument-limit"
                },
            );
            return None;
        }
        self.visits += cost;
        self.attempts += 1;
        let start = self.measure.then(std::time::Instant::now);
        let choice = if static_dispatch {
            self.select(caller, args, body, limit).map(|copy| {
                let cost = copy.dfg.num_insts();
                (copy, cost)
            })
        } else {
            self.choose(caller, args, body, limit)
                .map(|(term, target, remaining)| {
                    let mut copy = body.clone();
                    copy.dfg.insts[term] = Data::Jump {
                        opcode: Op::Jump,
                        destination: target,
                    };
                    (copy, remaining)
                })
        };
        // Prefer a smaller residual. Only reconsider the full wrapper
        // when its tag tests could disappear after both calls are copied.
        let result = match choice {
            Ok((copy, remaining)) => {
                self.record(
                    site,
                    if static_dispatch {
                        "static-result"
                    } else {
                        "applied"
                    },
                );
                Some((Cow::Owned(copy), remaining))
            }
            Err(reason) => {
                if self.residual
                    && !static_dispatch
                    && let Some((copy, remaining)) = self.residual_body(caller, args, body, limit)
                {
                    self.record(site, "residual");
                    Some((Cow::Owned(copy), remaining))
                } else if self.tag_calls
                    && args.len() <= 8
                    && self.visits + cost <= self.budget
                    && let Some(growth) = offer.tag_wrapper(caller, site, &mut self.visits)
                {
                    self.record(site, "tag-wrapper");
                    Some((Cow::Borrowed(body), growth))
                } else {
                    self.record(site, reason);
                    None
                }
            }
        };
        if let Some(start) = start {
            self.elapsed += start.elapsed().as_nanos();
        }
        result.map(|(copy, bound)| {
            self.clones += 1;
            self.growth += bound;
            copy
        })
    }

    fn choose(
        &self,
        caller: &ir::Function,
        args: &[Value],
        body: &ir::Function,
        limit: usize,
    ) -> Result<(ir::Inst, ir::BlockCall, usize), &'static str> {
        let d = &body.dfg;
        let entry = body.layout.entry_block().ok_or("missing-entry")?;
        // Follow a bounded straight-line prefix. Only entry arguments and
        // literals are constant here, even if a backedge targets the test.
        // Keep every prefix instruction, including calls and failures.
        let mut block = entry;
        let mut prefix = BTreeSet::new();
        let mut remaining = 0;
        let term = loop {
            if prefix.len() == 8 || !prefix.insert(block) {
                return Err("prefix-limit-or-cycle");
            }
            remaining += body.layout.block_insts(block).count();
            if remaining > limit {
                return Err("prefix-cost");
            }
            let inst = body.layout.last_inst(block).ok_or("no-terminator")?;
            if self.relations && let Data::Jump { destination, .. } = d.insts[inst] {
                block = destination.block(&d.value_lists);
            } else {
                break inst;
            }
        };
        let target = self.target(caller, args, body, term)?;
        let mut todo = vec![target.block(&d.value_lists)];
        let mut visited = prefix;
        while let Some(b) = todo.pop() {
            if !visited.insert(b) {
                continue;
            }
            remaining += body.layout.block_insts(b).count();
            if remaining > limit {
                return Err("residual-cost");
            }
            let exits = d.insts[body.layout.last_inst(b).ok_or("no-terminator")?]
                .branch_destination(&d.jump_tables, &d.exception_tables);
            if exits.len() > 2 {
                return Err("fanout");
            }
            todo.extend(exits.iter().map(|e| e.block(&d.value_lists)));
        }
        (remaining <= limit && remaining * 2 <= body.dfg.num_insts())
            .then_some((term, target, remaining)).ok_or("insufficient-shrinkage")
    }

    fn target(
        &self,
        caller: &ir::Function,
        args: &[Value],
        body: &ir::Function,
        term: ir::Inst,
    ) -> Result<ir::BlockCall, &'static str> {
        let d = &body.dfg;
        let entry = body.layout.entry_block().ok_or("missing-entry")?;
        let Data::Brif { arg, blocks, .. } = d.insts[term] else {
            return Err("no-condition");
        };
        let value = |v: Value| {
            let v = d.resolve_aliases(v);
            if d.value_type(v) != I64 {
                return None;
            }
            if let Some(n) = literal(d, v) {
                return Some(n);
            }
            let k = d.block_params(entry).iter().position(|&p| p == v)?;
            let actual = caller.dfg.resolve_aliases(*args.get(k)?);
            literal(&caller.dfg, actual).or_else(|| self.known.get(&actual).copied())
        };
        let mut test = d.resolve_aliases(arg);
        if let ValueDef::Result(i, 0) = d.value_def(test)
            && let Data::Unary {
                opcode: Op::Uextend,
                arg,
                ..
            } = d.insts[i]
        {
            test = d.resolve_aliases(arg);
        }
        let yes = if let Some(n) = value(test) {
            n != 0
        } else {
            let ValueDef::Result(i, 0) = d.value_def(test) else {
                return Err("unknown-test");
            };
            let Data::IntCompare {
                opcode: Op::Icmp,
                cond,
                args: [x, y],
            } = d.insts[i]
            else {
                return Err("unsupported-test");
            };
            if !self.relations && !matches!(cond, IntCC::Equal | IntCC::NotEqual) {
                return Err("relation-disabled");
            }
            super::super::scalar::compare(cond, 64, value(x).ok_or("unknown-left")?, value(y).ok_or("unknown-right")?).ok_or("width")?
        };
        Ok(blocks[usize::from(!yes)])
    }

    // Only discard pure, total operands of a resolved dispatch. In
    // particular a load, trap or call on the selected path rejects it.
    // Do not copy the original slot, dead arms or unrelated symbols.
    fn select(
        &self,
        caller: &ir::Function,
        args: &[Value],
        body: &ir::Function,
        limit: usize,
    ) -> Result<ir::Function, &'static str> {
        use cranelift_codegen::cursor::{Cursor, FuncCursor};
        use ir::{ExternalName, GlobalValueData, InstBuilder};
        let d = &body.dfg;
        let mut block = body.layout.entry_block().ok_or("missing-entry")?;
        let mut seen = BTreeSet::new();
        let ret = 'path: loop {
            if seen.len() == 16 || !seen.insert(block) {
                return Err("dispatch-depth-or-cycle");
            }
            for i in body.layout.block_insts(block) {
                let edge = match d.insts[i] {
                    // Promotion can leave a slot base plus a constant offset.
                    op if matches!(op.opcode(), Op::Iconst | Op::StackAddr | Op::Iadd |
                        Op::SymbolValue | Op::Uextend | Op::Icmp) => continue,
                    Data::Jump { destination, .. } => destination,
                    Data::Brif { .. } => self.target(caller, args, body, i)?,
                    Data::MultiAry { opcode: Op::Return, .. } => break 'path i,
                    _ => return Err("dispatch-operation"),
                };
                block = edge.block(&d.value_lists);
                if !d.block_params(block).is_empty() {
                    return Err("dispatch-parameters");
                }
                continue 'path;
            }
            return Err("no-terminator");
        };
        if d.inst_args(ret).len() + 1 > limit {
            return Err("residual-cost");
        }
        let mut copy = ir::Function::with_name_signature(body.name.clone(), body.signature.clone());
        let entry = copy.dfg.make_block();
        copy.layout.append_block(entry);
        copy.dfg.append_block_param(entry, I64);
        let mut pos = FuncCursor::new(&mut copy).at_bottom(entry);
        let mut values = Vec::new();
        for &v in d.inst_args(ret) {
            if let Some(n) = literal(d, v) {
                values.push(pos.ins().iconst(I64, n));
                continue;
            }
            let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else {
                return Err("nonconstant-result");
            };
            let Data::UnaryGlobalValue { opcode: Op::SymbolValue, global_value } = d.insts[i] else {
                return Err("nonconstant-result");
            };
            let mut symbol = body.global_values[global_value].clone();
            let GlobalValueData::Symbol { name: ExternalName::User(r), tls: false, .. } = &mut symbol else {
                return Err("unsupported-symbol");
            };
            *r = pos.func.declare_imported_user_function(body.params.user_named_funcs()[*r].clone());
            let gv = pos.func.create_global_value(symbol);
            values.push(pos.ins().symbol_value(I64, gv));
        }
        pos.ins().return_(&values);
        Ok(copy)
    }
}

#[test]
fn static_dispatch_keeps_effects_and_charges_the_selected_return() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{AbiParam, InstBuilder, TrapCode};

    let mut leaf = ir::Function::new();
    leaf.signature.params.push(AbiParam::new(I64));
    leaf.signature.returns.push(AbiParam::new(I64));
    let [entry, hit, miss] = [(); 3].map(|_| {
        let b = leaf.dfg.make_block();
        leaf.layout.append_block(b);
        b
    });
    let key = leaf.dfg.append_block_param(entry, I64);
    let mut p = FuncCursor::new(&mut leaf).at_bottom(entry);
    let one = p.ins().iconst(I64, 1);
    let test = p.ins().icmp(IntCC::Equal, key, one);
    p.ins().brif(test, hit, &[], miss, &[]);
    p.goto_bottom(hit);
    p.ins().return_(&[one]);
    p.goto_bottom(miss);
    p.ins().trapnz(one, TrapCode::unwrap_user(1));
    p.ins().return_(&[one]);

    let mut f = ir::Function::new();
    let start = f.dfg.make_block();
    f.layout.append_block(start);
    let dynamic = f.dfg.append_block_param(start, I64);
    let mut p = FuncCursor::new(&mut f).at_bottom(start);
    let good = p.ins().iconst(I64, 1);
    let bad = p.ins().iconst(I64, 0);
    let work = Work::default();
    assert_eq!(work.select(&f, &[good], &leaf, 2).unwrap().dfg.num_insts(), 2);
    assert_eq!(work.select(&f, &[good], &leaf, 1).unwrap_err(), "residual-cost");
    assert_eq!(work.select(&f, &[bad], &leaf, 2).unwrap_err(), "dispatch-operation");
    assert_eq!(work.select(&f, &[dynamic], &leaf, 2).unwrap_err(), "unknown-left");
}
