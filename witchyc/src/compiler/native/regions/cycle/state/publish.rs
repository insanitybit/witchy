//! Delay a private counter update until its next possible observer.
//! Only an already initialized, exclusively borrowed scalar can be
//! written back. An allocation handle is never a deferred store.
use super::{
    BTreeMap, Candidate, Counts, Data, Edits, Flow, FuncCursor, Function, Graph, Inst, InstBuilder, Loans, Op,
    Value, field,
};
use cranelift_codegen::{cursor::Cursor, ir::MemFlagsData};

pub(super) struct Plan {
    base: Value,
    offset: i32,
    flags: MemFlagsData,
    stores: Vec<Inst>,
    pub observers: BTreeMap<Inst, Option<Value>>,
}

pub(super) fn plan(
    f: &Function,
    flow: &Flow,
    loans: &Loans,
    graph: &Graph,
    candidate: &Candidate,
    edits: &Edits,
) -> Option<Plan> {
    let d = &f.dfg;
    let base = candidate.base;
    let cell = candidate.field;
    let flags = d.mem_flags[cell.flags?];
    let region = flags.alias_region()?;
    let entry = f.layout.entry_block()?;
    let (_, root) = loans.roots.iter().find(|(v, _)| *v == base)?;
    if !candidate.changed
        || !root.mutable
        || root.owners.is_empty()
        || root.owners.contains(&cell.start)
        || graph.incoming.len() > 80
        || edits.refresh.len() > 2
        || !graph.table_joins.is_empty()
    {
        return None;
    }
    // The earlier state analysis established plain, initialized words
    // and synchronous calls. Also prove that no indirect read can observe
    // a deferred store. A tag is useful only on a fully classified body.
    let mut stores = vec![];
    let mut observers = BTreeMap::new();
    let mut seeded = false;
    let mut guards = 0;
    // Inlining can leave several jumps on the path to the first
    // test. Every block in this prefix executes exactly once.
    let mut prefix = vec![entry];
    for _ in 0..12 {
        let Data::Jump { destination, .. } = d.insts[f.layout.last_inst(*prefix.last()?)?] else { break };
        let next = destination.block(&d.value_lists);
        if graph.incoming.get(&next) != Some(&1) {
            break;
        }
        prefix.push(next);
    }
    for b in f.layout.blocks() {
        let mut after_call = false;
        for i in f.layout.block_insts(b) {
            let data = d.insts[i];
            let op = data.opcode();
            if op == Op::BrTable {
                return None;
            }
            if !flow.domtree.is_reachable(b) {
                continue;
            }
            if op == Op::Call {
                // Every call reads the published value. Require a fresh
                // definition at the end of its block before any further
                // use, check, exit, or transfer to another observer.
                if !seeded || after_call || !edits.refresh.contains(&b) {
                    return None;
                }
                observers.insert(i, None);
                after_call = true;
            } else if op.can_load() || op.can_store() {
                if d.mem_flags[data.memflags()?].alias_region()? != region {
                    continue;
                }
                let (_, other) = field(f, flow, i)?;
                if !cell.overlaps(other) {
                    continue;
                }
                if after_call {
                    return None;
                }
                if op == Op::Store && edits.writes.contains_key(&i) && cell == other {
                    if prefix.contains(&b) {
                        // Keep this unconditional write. Even a path
                        // with no loop trips already writes the field.
                        seeded = true;
                    } else {
                        stores.push(i);
                    }
                } else if !prefix.contains(&b) && !edits.reads.contains(&i) {
                    return None;
                }
            } else if op == Op::Return || op.can_trap() {
                if after_call {
                    return None;
                }
                if !prefix.contains(&b) {
                    guards += usize::from(matches!(op, Op::Trapz | Op::Trapnz));
                    observers.insert(i, None);
                }
            } else if op.is_call() || op.other_side_effects() && !op.is_terminator() {
                return None;
            }
        }
    }
    if !seeded || stores.is_empty() || guards > 12 || observers.len() > guards + 8 {
        return None;
    }
    Some(Plan { base, offset: cell.start as i32, flags, stores, observers })
}

impl Plan {
    // All field plans have been applied. The only structural edits
    // split conditional traps at their existing program points.
    pub(super) fn apply(self, f: &mut Function, counts: &mut Counts) {
        for (i, value) in self.observers {
            let value = value.expect("field carried to every observer");
            let loc = f.srcloc(i);
            if let Data::CondTrap { opcode, arg, code } = f.dfg.insts[i] {
                let before = f.layout.inst_block(i).unwrap();
                let next = f.layout.next_inst(i).unwrap();
                let after = f.dfg.make_block();
                let fail = f.dfg.make_block();
                f.layout.split_block(after, next);
                f.layout.append_block(fail);
                f.layout.set_cold(fail);
                f.layout.remove_inst(i);
                let (yes, no) = if opcode == Op::Trapnz { (fail, after) } else { (after, fail) };
                FuncCursor::new(f).at_bottom(before).with_srcloc(loc).ins().brif(arg, yes, &[], no, &[]);
                let mut c = FuncCursor::new(f).at_bottom(fail).with_srcloc(loc);
                c.ins().store(self.flags, value, self.base, self.offset);
                c.ins().trap(code);
                counts.exits += 1;
            } else {
                FuncCursor::new(f).at_inst(i).with_srcloc(loc).ins().store(
                    self.flags,
                    value,
                    self.base,
                    self.offset,
                );
            }
        }
        for i in self.stores {
            f.layout.remove_inst(i);
            counts.deferred += 1;
        }
    }
}

#[test]
fn defer_only_an_exclusive_seed_and_publish_the_current_value_at_each_failure() {
    use super::{Regions, Root, forward};
    use cranelift_codegen::{
        ir::{AbiParam, AliasRegionData, SourceLoc, TrapCode, types::I64},
        settings,
    };
    use cranelift_module::FuncId;
    for case in ["trapnz", "trapz", "unseeded", "untagged", "opaque", "disabled"] {
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        let [entry, header, body, exit] = std::array::from_fn(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let base = f.dfg.append_block_param(entry, I64);
        let n = f.dfg.append_block_param(entry, I64);
        let region = f.dfg.alias_regions.insert(AliasRegionData { user_id: 0, description: "exclusive".into() });
        let flags = MemFlagsData::new().with_alias_region((case != "untagged").then_some(region));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        if case != "unseeded" {
            pos.ins().store(flags, n, base, 8);
        }
        pos.ins().jump(header, &[]);
        pos.goto_bottom(header);
        let len = pos.ins().load(I64, flags, base, 8);
        let cap = pos.ins().load(I64, flags, base, 16);
        pos.ins().brif(len, body, &[], exit, &[]);
        pos.goto_bottom(body);
        let same = pos.ins().load(I64, flags, base, 8);
        let next = pos.ins().iadd_imm_s(same, -1);
        let store = pos.ins().store(flags, next, base, 8);
        if case == "opaque" {
            pos.ins().load(I64, MemFlagsData::new(), base, 8);
        }
        let loc = SourceLoc::new(81);
        let code = TrapCode::unwrap_user(1);
        pos.set_srcloc(loc);
        let trap = if case == "trapz" { pos.ins().trapz(cap, code) } else { pos.ins().trapnz(cap, code) };
        pos.ins().jump(header, &[]);
        pos.goto_bottom(exit);
        let ret = pos.ins().return_(&[]);
        let loans = Loans {
            roots: &[(base, Root { mutable: true, bytes: 24, owners: [0].into() })],
            views: &[],
            numbers: Default::default(),
            words: &[(base, 6)],
            descriptors: true,
            publish: case != "disabled",
            synchronous: &|_| false,
        };
        let flow = Flow::new(&f);
        let counts = forward(&mut f, &flow, &loans, &Regions::default(), FuncId::from_u32(0)).unwrap_or_default();
        if matches!(case, "trapnz" | "trapz") {
            assert_eq!((counts.deferred, counts.exits), (1, 1), "{case}");
            assert!(f.layout.inst_block(store).is_none());
            assert!(f.layout.inst_block(trap).is_none());
            let branch = f.layout.last_inst(body).unwrap();
            let Data::Brif { blocks, .. } = f.dfg.insts[branch] else { panic!() };
            let fail = blocks[usize::from(case == "trapz")].block(&f.dfg.value_lists);
            let last = f.layout.last_inst(fail).unwrap();
            assert_eq!(f.dfg.insts[last].opcode(), Op::Trap);
            assert_eq!(f.dfg.insts[last].trap_code(), Some(code));
            assert_eq!(f.srcloc(last), loc);
            let publish = f.layout.prev_inst(last).unwrap();
            assert_eq!(f.dfg.inst_args(publish), &[next, base]);
            assert_eq!(f.dfg.insts[f.layout.prev_inst(ret).unwrap()].opcode(), Op::Store);
        } else {
            assert_eq!(counts.deferred, 0, "{case}");
            assert_eq!(f.layout.inst_block(store), Some(body));
            assert_eq!(f.layout.inst_block(trap), Some(body));
        }
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }
}
