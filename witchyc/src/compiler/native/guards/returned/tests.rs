use super::*;
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{AbiParam, ExtFuncData, InstBuilder, Signature, UserExternalName, UserFuncName},
    isa::CallConv,
    settings,
};
use IntCC::*;

fn signature() -> Signature {
    let mut sig = Signature::new(CallConv::SystemV);
    sig.params = vec![AbiParam::new(I64); 2];
    sig.returns = sig.params.clone();
    sig
}

fn root() -> Root {
    Root { mutable: false, owners: [8, 16].into(), bytes: 24 }
}

fn call(c: &mut FuncCursor<'_>, id: u32, args: &[Value]) -> [Value; 2] {
    let name = c.func.declare_imported_user_function(UserExternalName::new(0, id));
    let signature = c.func.import_signature(signature());
    let callee = c.func.import_function(ExtFuncData {
        name: ExternalName::User(name), signature, colocated: true, patchable: false,
    });
    let i = c.ins().call(callee, args);
    c.func.dfg.inst_results(i).try_into().unwrap()
}

fn run(
    pass: &mut Returned, id: u32, f: &mut Function, roots: &[(Value, Root)], budget: usize,
) -> Counts {
    let mut counts = Counts::default();
    let mut budget = budget;
    pass.run(FuncId::from_u32(id), f, roots, &regions::Regions::default(), &mut budget, &mut counts);
    cranelift_codegen::verify_function(&*f, &settings::Flags::new(settings::builder())).unwrap();
    counts
}

fn publish(case: &str) -> Returned {
    let mut f = Function::with_name_signature(UserFuncName::user(0, 1), signature());
    let [entry, within, present, absent] = [(); 4].map(|_| f.dfg.make_block());
    for b in [entry, within, present, absent] { f.layout.append_block(b) }
    let [table, index] = [(); 2].map(|_| f.dfg.append_block_param(entry, I64));
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let flags = MemFlagsData::new();
    let ok = pos.ins().iconst(I64, 4);
    let err = pos.ins().iconst(I64, 3);
    let zero = pos.ins().iconst(I64, 0);
    let limit = pos.ins().load(I64, flags, table, 0);
    let fits = pos.ins().icmp(UnsignedLessThan, index, limit);
    pos.ins().brif(fits, within, &[], absent, &[]);
    pos.goto_bottom(within);
    let data = pos.ins().load(I64, flags, table, 8);
    let at = pos.ins().iadd(data, index);
    let byte = pos.ins().load(I8, flags.with_volatile(case == "volatile"), at, 0);
    let marker = pos.ins().uextend(I64, byte);
    let hit = pos.ins().icmp(NotEqual, marker, zero);
    pos.ins().brif(hit, present, &[], absent, &[]);
    pos.goto_bottom(present);
    if case == "write" { pos.ins().store(flags, zero, table, 0); }
    if case == "unknown" { call(&mut pos, 99, &[table, index]); }
    let success = if case == "selected" {
        let equal = pos.ins().icmp(Equal, index, marker);
        pos.ins().select(equal, ok, err)
    } else { ok };
    pos.ins().return_(&[success, if case == "detached" { marker } else { index }]);
    pos.goto_bottom(absent);
    pos.ins().return_(&[if case == "ambiguous" { ok } else { err }, index]);
    let mut summaries = Returned::default();
    let mut loan = root();
    if case == "untracked" { loan.owners.clear(); }
    let budget = if case == "budget" { f.dfg.num_insts() } else { 2048 };
    run(&mut summaries, 1, &mut f, &[(table, loan)], budget);
    summaries
}

#[test]
fn all_exits_agree_with_the_same_checked_item() {
    for case in ["both", "selected", "write", "unknown", "ambiguous", "detached", "volatile", "untracked", "budget"] {
        let p = publish(case);
        let facts = p.known.get(&FuncId::from_u32(1)).cloned().unwrap_or_default();
        let expected = match case { "both" | "selected" => 2, "untracked" => 1, _ => 0 };
        assert_eq!(facts.len(), expected, "{case}: {facts:?}");
        if case == "untracked" { assert_eq!(facts[0].test, Test::Word) }
    }
}

#[test]
fn tail_forwarding_keeps_the_tag_and_item_together() {
    for case in ["pair", "wrong", "other", "clobber"] {
        let mut p = publish("both");
        let mut f = Function::with_name_signature(UserFuncName::user(0, 2), signature());
        let entry = f.dfg.make_block();
        f.layout.append_block(entry);
        let [table, index] = [(); 2].map(|_| f.dfg.append_block_param(entry, I64));
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let [tag, item] = call(&mut c, 1, &[table, index]);
        let payload = match case {
            "wrong" => index,
            "other" => call(&mut c, 1, &[table, item])[1],
            "clobber" => { c.ins().store(MemFlagsData::new(), item, table, 8); item }
            _ => item,
        };
        c.ins().return_(&[tag, payload]);
        let counts = run(&mut p, 2, &mut f, &[(table, root())], 2048);
        assert_eq!(counts.facts, if case == "pair" { 2 } else { 0 }, "{case}");
    }
}

#[test]
fn consumers_need_the_success_edge_same_storage_and_no_interference() {
    for case in ["both", "other", "field", "wrong", "index", "write", "unknown", "volatile",
                 "live", "early", "joined", "budget"] {
        let mut pass = publish("both");
        let mut f = Function::with_name_signature(UserFuncName::user(0, 2), signature());
        let [entry, success, within, yes, no] = [(); 5].map(|_| f.dfg.make_block());
        for b in [entry, success, within, yes, no] { f.layout.append_block(b) }
        let [table, other] = [(); 2].map(|_| f.dfg.append_block_param(entry, I64));
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let flags = MemFlagsData::new();
        let expected = c.ins().iconst(I64, if case == "wrong" { 3 } else { 4 });
        let [tag, item] = call(&mut c, 1, &[table, other]);
        let early = (case == "early").then(|| c.ins().load(I64, flags, table, 0));
        let missed = c.ins().icmp(NotEqual, expected, tag);
        c.ins().brif(missed, if case == "joined" { success } else { no }, &[], success, &[]);
        c.goto_bottom(success);
        if case == "write" { c.ins().store(flags, other, table, 0); }
        if case == "unknown" { call(&mut c, 99, &[table, item]); }
        let base = if case == "other" { other } else { table };
        let limit = early.unwrap_or_else(|| c.ins().load(I64, flags, base, 0));
        let cmp = c.ins().icmp(UnsignedGreaterThan, limit, item);
        let branch = c.ins().brif(cmp, within, &[], no, &[]);
        c.goto_bottom(within);
        let ptr = c.ins().load(I64, flags, table, if case == "field" { 16 } else { 8 });
        let at = c.ins().iadd(if case == "index" { other } else { item }, ptr);
        let marker = c.ins().load(I8, flags.with_volatile(case == "volatile"), at, 0);
        let zero = c.ins().iconst(I8, 0);
        let empty = c.ins().icmp(Equal, marker, zero);
        let second = c.ins().brif(empty, no, &[], yes, &[]);
        c.goto_bottom(yes);
        c.ins().return_(&[expected, if case == "live" { limit } else { item }]);
        c.goto_bottom(no);
        c.ins().return_(&[tag, item]);
        let budget = if case == "budget" { 32 } else { 2048 };
        let counts = run(&mut pass, 2, &mut f, &[(table, root()), (other, root())], budget);
        let both = matches!(case, "both" | "live");
        let first = both || matches!(case, "field" | "index" | "volatile");
        assert_eq!(counts.bounds, usize::from(first), "{case}");
        assert_eq!(counts.bytes, usize::from(both), "{case}");
        assert_eq!(counts.loads, usize::from(first && case != "live") + 2 * usize::from(both), "{case}");
        for (inst, removed, dest) in [(branch, first, within), (second, both, yes)] {
            match f.dfg.insts[inst] {
                Data::Jump { destination, .. } if removed => assert_eq!(destination.block(&f.dfg.value_lists), dest),
                Data::Brif { .. } if !removed => {}
                _ => panic!("unexpected rewrite for {case}"),
            }
        }
    }
}
