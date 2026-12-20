//! Keep initialized fields of an exclusive loan in SSA across dispatch
//! and nested loops. Publish before an observer or retain each store. At a
//! call that could modify the field, end the old value's lifetime. Keep
//! the first subsequent read or refresh on a live outgoing edge.
use super::super::Regions;
use super::{Field, Flow, Root, carry_field, clobber, field};
use crate::compiler::native::alias::{self, NumericInputs};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Block, ExternalName, Function, Inst, InstBuilder, InstructionData as Data, MemFlagsData, Opcode as Op,
        Value, types::I64,
    },
};
use cranelift_module::FuncId;
use std::collections::{BTreeMap, BTreeSet};
mod publish;

pub(in crate::compiler::native) struct Loans<'a> {
    pub roots: &'a [(Value, Root)],
    pub views: &'a [(Value, Root)],
    pub numbers: NumericInputs,
    pub words: &'a [(Value, u64)],
    pub descriptors: bool,
    pub publish: bool,
    pub synchronous: &'a dyn Fn(FuncId) -> bool,
}

impl Loans<'_> {
    pub(in crate::compiler::native) fn eligible(&self, f: &Function, budget: usize) -> bool {
        !self.words.is_empty()
            && self.roots.len() <= 16
            && (10..=640).contains(&f.dfg.num_insts())
            && f.dfg.num_insts() <= budget
    }

    pub(in crate::compiler::native::regions) fn selected(&self, base: Value, cell: Field, root: &Root) -> bool {
        cell.ty == I64
            && cell.start % 8 == 0
            && cell.end <= 512
            && self.words.iter().any(|&(v, mask)| v == base
                && (mask & (1 << (cell.start / 8)) != 0
                    // Only direct allocations of plain elements are
                    // admitted on exclusive roots. Forward the handle,
                    // never a load through it or an inactive variant.
                    || self.descriptors && root.mutable && root.owners.contains(&cell.start)))
    }
}

#[derive(Default)]
struct Graph {
    incoming: BTreeMap<Block, usize>,
    // A jump table can pass a dominating SSA value to a forward
    // single-predecessor arm, but cannot supply a new block argument.
    table_joins: BTreeSet<Block>,
    headers: Vec<Block>,
}

impl Graph {
    fn new(f: &Function, flow: &Flow) -> Option<Self> {
        let d = &f.dfg;
        let mut graph = Self::default();
        let mut seen = BTreeSet::new();
        let mut tables = BTreeSet::new();
        let mut edges = 0;
        for block in f.layout.blocks() {
            if seen.len() == 128 {
                return None;
            }
            seen.insert(block);
            let term = d.insts[f.layout.last_inst(block)?];
            let targets = term.branch_destination(&d.jump_tables, &d.exception_tables);
            if targets.is_empty() {
                continue;
            }
            if !matches!(term.opcode(), Op::Jump | Op::Brif | Op::BrTable) {
                return None;
            }
            edges += targets.len();
            if edges > 160 {
                return None;
            }
            for target in targets {
                let dest = target.block(&d.value_lists);
                *graph.incoming.entry(dest).or_default() += 1;
                if term.opcode() == Op::BrTable {
                    tables.insert(dest);
                    if seen.contains(&dest) {
                        graph.table_joins.insert(dest);
                    }
                }
                if flow.domtree.is_reachable(block)
                    && flow.domtree.block_dominates(dest, block)
                    && !graph.headers.contains(&dest)
                {
                    if graph.headers.len() == 8 {
                        return None;
                    }
                    graph.headers.push(dest);
                }
            }
        }
        if graph.headers.is_empty() || graph.incoming.contains_key(&f.layout.entry_block()?) {
            return None;
        }
        graph.table_joins.extend(tables.into_iter().filter(|b| graph.incoming[b] != 1));
        Some(graph)
    }
}

struct Candidate {
    base: Value,
    field: Field,
    loads: usize,
    changed: bool,
}

enum Event {
    Read(Field),
    Store(Field, Value),
    Call(Option<super::super::Writes>),
}

struct Accesses {
    fields: Vec<Candidate>,
    events: Vec<(Block, Inst, Event)>,
}

impl Accesses {
    fn collect(
        f: &Function,
        flow: &Flow,
        graph: &Graph,
        loans: &Loans,
        regions: &Regions,
        print: FuncId,
    ) -> Option<Self> {
        let d = &f.dfg;
        let mut fields: Vec<Candidate> = vec![];
        let mut indirect = vec![];
        let mut events = vec![];
        for block in f.layout.blocks().filter(|&b| flow.domtree.is_reachable(b)) {
            let in_loop = graph.headers.iter().any(|&h| flow.domtree.block_dominates(h, block));
            for i in f.layout.block_insts(block) {
                let data = d.insts[i];
                let op = data.opcode();
                if crate::compiler::native::reads::ordered(f, i) {
                    return None;
                }
                let event = match data {
                    Data::Call { opcode: Op::Call, func_ref, .. } => {
                        let ExternalName::User(r) = d.ext_funcs[func_ref].name else { return None };
                        let name = &f.params.user_named_funcs()[r];
                        if name.namespace != 0 {
                            return None;
                        }
                        let id = FuncId::from_u32(name.index);
                        if id == print {
                            continue;
                        }
                        if !(loans.synchronous)(id) {
                            return None;
                        }
                        Event::Call(regions.call_writes(f, Some(flow), loans.roots, i))
                    }
                    Data::Load { opcode: Op::Load, .. } | Data::Store { .. } => {
                        let store = matches!(data, Data::Store { .. });
                        let known = field(f, flow, i).and_then(|(base, cell)| {
                            let (_, root) = loans.roots.iter().find(|(v, _)| *v == base)?;
                            Some((base, cell, root))
                        });
                        let Some((base, cell, root)) = known else {
                            if let Data::Store { args: [_, addr], flags, .. } = data {
                                if indirect.len() == 32
                                    || d.mem_flags[flags].with_alias_region(None) != MemFlagsData::new()
                                {
                                    return None;
                                }
                                indirect.push((i, addr));
                            }
                            continue;
                        };
                        if store {
                            // Do not classify payloads across a possible owner exchange.
                            if !root.mutable
                                || cell.end > i64::from(root.bytes)
                                || root
                                    .owners
                                    .iter()
                                    .any(|&offset| offset < cell.end && cell.start < offset + 8)
                            {
                                return None;
                            }
                        }
                        if !store && !loans.selected(base, cell, root) {
                            continue;
                        }
                        let mode = d.mem_flags[cell.flags?].with_alias_region(None);
                        // A proven nontrapping projection cannot change a
                        // field. Keep its flags and site separate from
                        // ordinary loads and stores in the same record.
                        if !store && mode == MemFlagsData::new().with_notrap() {
                            continue;
                        }
                        if mode != MemFlagsData::new() {
                            return None;
                        }
                        if in_loop && loans.selected(base, cell, root) {
                            if let Some(c) = fields.iter_mut().find(|c| c.field == cell) {
                                c.loads += usize::from(!store);
                                c.changed |= store;
                            } else if fields.len() < 8 {
                                fields.push(Candidate {
                                    base,
                                    field: cell,
                                    loads: usize::from(!store),
                                    changed: store,
                                });
                            }
                        }
                        if let Data::Store { args: [value, _], .. } = data {
                            Event::Store(cell, value)
                        } else {
                            Event::Read(cell)
                        }
                    }
                    _ if clobber(op) => return None,
                    _ => continue,
                };
                events.push((block, i, event));
            }
        }
        fields.retain(|c| c.loads != 0);
        if !fields.iter().any(|c| c.changed)
            || !alias::outside_records(f, flow, loans.roots, loans.views, loans.numbers, &indirect)
        {
            return None;
        }
        fields.sort_by_key(|c| std::cmp::Reverse((c.changed, c.loads)));
        Some(Self { fields, events })
    }
}

#[derive(Default)]
struct Edits {
    live: BTreeSet<Block>,
    refresh: BTreeSet<Block>,
    writes: BTreeMap<Inst, Value>,
    reads: BTreeSet<Inst>,
}

#[derive(Clone, Copy)]
enum Last {
    Written,
    Clobbered,
}

impl Edits {
    // A loop updating one field often tests another on every iteration.
    // Exact, initialized scalar projections of the same exclusive loan
    // are safe to read even on a zero-trip path. Avoid extending a live
    // range through calls or lifting a read used only on the way out.
    fn invariant(flow: &Flow, graph: &Graph, accesses: &Accesses, cell: Field) -> Option<Self> {
        let mut edits = Self::default();
        let mut on_cycle = false;
        for &(b, i, ref ev) in &accesses.events {
            match ev {
                Event::Store(other, _) if cell.overlaps(*other) => return None,
                Event::Call(_) => return None,
                Event::Read(other) if *other == cell => {
                    edits.reads.insert(i);
                    on_cycle = on_cycle || graph.headers.iter().any(|&h| {
                        flow.domtree.block_dominates(h, b)
                            && flow.cfg.pred_iter(h).any(|p| flow.domtree.block_dominates(b, p.block))
                    });
                }
                _ => {}
            }
        }
        on_cycle.then_some(edits)
    }

    fn plan(f: &Function, flow: &Flow, graph: &Graph, accesses: &Accesses, cell: Field,
        sibling: Option<&Self>) -> Option<Self> {
        let mut edits = Self::default();
        let mut last = BTreeMap::new();
        for &(b, i, ref ev) in &accesses.events {
            match ev {
                Event::Read(other) if *other == cell => match last.get(&b) {
                    Some(Last::Clobbered) => {
                        // Reuse this original load, avoiding a speculative refresh.
                        edits.writes.insert(i, f.dfg.first_result(i));
                        last.insert(b, Last::Written);
                    }
                    state => {
                        if state.is_none() {
                            edits.live.insert(b);
                        }
                        edits.reads.insert(i);
                    }
                },
                Event::Store(other, value) if *other == cell => {
                    edits.writes.insert(i, *value);
                    last.insert(b, Last::Written);
                }
                Event::Store(other, _) if cell.overlaps(*other) => return None,
                Event::Call(writes) if writes.as_ref().is_none_or(|w| w.clobbers(cell)) => {
                    last.insert(b, Last::Clobbered);
                }
                _ => {}
            }
        }
        // Include dead predecessors of live joins so every edge has the
        // right arity even before unreachable blocks are removed.
        let mut stack = edits.live.iter().copied().collect::<Vec<_>>();
        while let Some(b) = stack.pop() {
            for pred in flow.cfg.pred_iter(b) {
                match last.get(&pred.block) {
                    Some(Last::Written) => {}
                    Some(Last::Clobbered) => {
                        edits.refresh.insert(pred.block);
                    }
                    None if edits.live.insert(pred.block) => stack.push(pred.block),
                    None => {}
                }
            }
        }
        // A conditional refill can replace the allocation and every
        // adjacent word at once. It pays for one refresh per word only
        // on the slow edge. Look for a sibling already carried across
        // these same calls and a loop path that can bypass each one.
        let guarded = sibling.is_some_and(|prior| {
            !edits.refresh.is_empty() && edits.refresh.is_subset(&prior.refresh)
                && edits.refresh.iter().all(|&b| {
                    graph.headers.iter().any(|&h| flow.domtree.block_dominates(h, b)
                        && flow.cfg.pred_iter(h).any(|p| flow.domtree.block_dominates(h, p.block)
                            && !flow.domtree.block_dominates(b, p.block)))
                })
        });
        if !edits.live.is_disjoint(&graph.table_joins)
            || !graph.headers.iter().any(|h| edits.live.contains(h))
            || edits.refresh.len() > 4
            // An entry read runs once. Count the refreshes on the
            // cycle against the remaining reads after value numbering.
            // Allow equal static size when work leaves the loop.
            || (edits.reads.len() <= edits.refresh.len() && !guarded)
            // With only a single read site, require an existing
            // definition on every path into the live range.
            || edits.reads.len() == 1 && edits.live.contains(&f.layout.entry_block()?) && !guarded
        {
            return None;
        }
        Some(edits)
    }

    fn apply(mut self, f: &mut Function, graph: &Graph, candidate: &Candidate,
        publication: Option<&mut publish::Plan>) {
        let entry = f.layout.entry_block().unwrap();
        let flags = f.dfg.mem_flags[candidate.field.flags.unwrap()];
        let load = |f: &mut Function, before| {
            FuncCursor::new(f).at_inst(before).ins().load(
                I64,
                flags,
                candidate.base,
                candidate.field.start as i32,
            )
        };
        let initial = if publication.is_some() || self.writes.is_empty() || self.live.contains(&entry) {
            load(f, f.layout.first_inst(entry).unwrap())
        } else {
            // No incoming state: the SSA builder uses only the word type.
            *self.writes.values().next().unwrap()
        };
        for b in self.refresh {
            let before = f.layout.last_inst(b).unwrap();
            let value = load(f, before);
            let inst = f.dfg.value_def(value).unwrap_inst();
            self.writes.insert(inst, value);
        }
        // An observer can use the last value even when no subsequent
        // load in this function is live. Thread it along every edge.
        let live = publication.is_none().then_some(&self.live);
        carry_field(f, entry, initial, &graph.incoming, &self.writes, &self.reads,
            live, publication.map(|p| &mut p.observers));
    }
}

#[derive(Default)]
pub(in crate::compiler::native) struct Counts {
    pub fields: usize,
    pub reads: usize,
    pub refreshes: usize,
    pub deferred: usize,
    pub exits: usize,
}

pub(in crate::compiler::native) fn forward(
    f: &mut Function,
    flow: &Flow,
    loans: &Loans,
    regions: &Regions,
    print: FuncId,
) -> Option<Counts> {
    let graph = Graph::new(f, flow)?;
    let accesses = Accesses::collect(f, flow, &graph, loans, regions, print)?;
    // Plan before editing any edge operands or changing any definitions.
    let mut plans: Vec<(&Candidate, Edits)> = vec![];
    let mut counts = Counts::default();
    for candidate in &accesses.fields {
        let descriptor = loans.descriptors && loans.roots.iter()
            .any(|(v, r)| *v == candidate.base && r.mutable && !r.owners.is_empty());
        if plans.len() == 2 && (!descriptor || candidate.changed
            || !plans.iter().all(|(c, _)| c.base == candidate.base)) {
            continue;
        }
        let edits = if candidate.changed {
            Edits::plan(f, flow, &graph, &accesses, candidate.field, None)
        } else if let Some((_, prior)) = plans.iter().find(|(c, _)| c.changed && c.base == candidate.base) {
            Edits::invariant(flow, &graph, &accesses, candidate.field).or_else(|| {
                if !descriptor || prior.refresh.is_empty() {
                    return None;
                }
                Edits::plan(f, flow, &graph, &accesses, candidate.field, Some(prior))
            })
        } else {
            None
        };
        if let Some(edits) = edits {
            counts.fields += 1;
            counts.reads += edits.reads.len();
            counts.refreshes += edits.refresh.len();
            plans.push((candidate, edits));
            if plans.len() == 3 {
                break;
            }
        }
    }
    let mut publication = if loans.publish && plans.len() >= 2 {
        let (candidate, edits) = &plans[0];
        publish::plan(f, flow, loans, &graph, candidate, edits)
    } else {
        None
    };
    for (index, (candidate, edits)) in plans.into_iter().enumerate() {
        edits.apply(f, &graph, candidate, publication.as_mut().filter(|_| index == 0));
    }
    if let Some(plan) = publication {
        plan.apply(f, &mut counts);
    }
    Some(counts)
}

#[test]
fn one_read_needs_a_definition_and_only_a_stable_live_sibling_can_move() {
    use cranelift_codegen::{ir::AbiParam, settings};
    for case in ["seed", "unseeded", "outside", "written", "untyped", "volatile", "fence"] {
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, head, body, exit] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let record = f.dfg.append_block_param(entry, I64);
        let n = f.dfg.append_block_param(entry, I64);
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let flags = MemFlagsData::new();
        let before = c.ins().load(I64, flags.with_notrap(), record, 8);
        if case != "unseeded" {
            c.ins().store(flags, n, record, 8);
        }
        if case == "written" {
            c.ins().store(flags, n, record, 16);
        }
        c.ins().jump(head, &[]);
        c.goto_bottom(head);
        let count = c.ins().load(I64, flags, record, 8);
        c.ins().brif(count, body, &[], exit, &[]);
        c.goto_bottom(body);
        if case == "fence" {
            c.ins().fence();
        }
        let step = if case == "outside" {
            n
        } else {
            let mode = if case == "volatile" { flags.with_volatile(true) } else { flags };
            c.ins().load(I64, mode, record, 16)
        };
        let next = c.ins().isub(count, step);
        let update = c.ins().store(flags, next, record, 8);
        c.ins().jump(head, &[]);
        c.goto_bottom(exit);
        let after = c.ins().load(I64, flags, record, 16);
        let sum = c.ins().iadd(before, after);
        c.ins().return_(&[sum]);
        let flow = Flow::new(&f);
        let original = f.display().to_string();
        let loans = Loans {
            roots: &[(record, Root { mutable: true, owners: [0].into(), bytes: 24 })],
            views: &[],
            numbers: Default::default(),
            words: &[(record, if case == "untyped" { 2 } else { 6 })],
            descriptors: true,
            publish: true,
            synchronous: &|_| false,
        };
        let counts =
            forward(&mut f, &flow, &loans, &Regions::default(), FuncId::from_u32(0)).unwrap_or_default();
        let fields = match case {
            "seed" => 2,
            "unseeded" | "volatile" | "fence" => 0,
            _ => 1,
        };
        assert_eq!(counts.fields, fields, "{case}");
        let home = |v| f.layout.inst_block(f.dfg.value_def(f.dfg.resolve_aliases(v)).unwrap_inst());
        assert_eq!(home(before), Some(entry));
        assert_eq!(home(after), Some(if fields == 2 { entry } else { exit }));
        assert_eq!(f.layout.inst_block(update), Some(body));
        if fields == 0 {
            assert_eq!(original, f.display().to_string(), "{case}");
        }
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }
}

#[test]
fn private_state_keeps_all_stores_and_requires_independent_destinations() {
    use cranelift_codegen::ir::AbiParam;
    use cranelift_codegen::settings;
    for case in ["payload", "view", "unknown", "exchange", "partial", "fence", "shared", "scalar"] {
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, header, body, exit] = std::array::from_fn(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let record = f.dfg.append_block_param(entry, I64);
        let input = f.dfg.append_block_param(entry, I64);
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let flags = MemFlagsData::new();
        c.ins().jump(header, &[]);
        c.goto_bottom(header);
        let n = c.ins().load(I64, flags, record, 8);
        c.ins().brif(n, body, &[], exit, &[]);
        c.goto_bottom(body);
        let old = c.ins().load(I64, flags, record, 8);
        let ptr = c.ins().load(I64, flags, record, 0);
        let side = match case {
            "payload" | "scalar" => c.ins().store(flags, old, ptr, 0),
            "exchange" => c.ins().store(flags, input, record, 0),
            "partial" => c.ins().istore8(flags, old, record, 9),
            "fence" => c.ins().fence(),
            _ => c.ins().store(flags, old, input, 0),
        };
        let next = c.ins().iadd_imm_s(old, -1);
        let update = c.ins().store(flags, next, record, 8);
        c.ins().jump(header, &[]);
        c.goto_bottom(exit);
        c.ins().return_(&[n]);
        let flow = Flow::new(&f);
        let before = f.display().to_string();
        let mut views = Vec::new();
        if matches!(case, "view" | "shared") {
            views.push((input, Root { mutable: case == "view", owners: Default::default(), bytes: 0 }));
        }
        let loans = Loans {
            roots: &[(record, Root { mutable: true, owners: [0].into(), bytes: 16 })],
            views: &views,
            numbers: Default::default(),
            words: &[(record, 2)],
            descriptors: case != "scalar",
            publish: true,
            synchronous: &|_| false,
        };
        let counts =
            forward(&mut f, &flow, &loans, &Regions::default(), FuncId::from_u32(0)).unwrap_or_default();
        if matches!(case, "payload" | "view" | "scalar") {
            let scalar = case == "scalar";
            assert_eq!(counts.reads, if scalar { 2 } else { 3 }, "{case}");
            let pointer = f.dfg.value_def(f.dfg.resolve_aliases(ptr)).unwrap_inst();
            assert_eq!(f.layout.inst_block(pointer), Some(if scalar { body } else { entry }));
            assert_eq!(f.layout.inst_block(side), Some(body));
            assert_eq!(f.layout.inst_block(update), Some(body));
        } else {
            assert_eq!(before, f.display().to_string(), "{case}");
        }
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }
}
