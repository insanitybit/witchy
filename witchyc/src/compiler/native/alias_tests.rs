//! `annotate` on small CLIF functions shaped as lowering writes them, then Cranelift's mid-end:
//! regions where the loan rule describes every access, a load of one parameter's buffer kept
//! across a store to another's, a read after a write through the same storage kept, and no
//! regions at all where any access is not described.
use super::*;
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, Signature, UserFuncName, types::I64};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::{Context, settings, settings::Configurable};

fn root(mutable: bool) -> Root {
    Root { bytes: 16, mutable, owners: [0].into() }
}

/// A function of `params` word parameters.
fn function(params: usize) -> (ir::Function, ir::Block) {
    let mut signature = Signature::new(CallConv::SystemV);
    signature.params.resize(params, AbiParam::new(I64));
    signature.returns.push(AbiParam::new(I64));
    let mut function = ir::Function::with_name_signature(UserFuncName::user(0, 0), signature);
    let block = function.dfg.make_block();
    function.layout.append_block(block);
    for _ in 0..params {
        function.dfg.append_block_param(block, I64);
    }
    (function, block)
}

/// Load the allocation pointer stored by the owner field at offset zero.
fn buffer(pos: &mut FuncCursor, record: Value) -> Value {
    pos.ins().load(I64, MemFlagsData::new(), record, 0)
}

/// The address of element `index` (a constant) of the buffer at `buffer`.
fn element(pos: &mut FuncCursor, buffer: Value, index: i64) -> Value {
    let index = pos.ins().iconst(I64, index);
    let eight = pos.ins().iconst(I64, 8);
    let offset = pos.ins().imul(index, eight);
    pos.ins().iadd(buffer, offset)
}

fn optimize(function: ir::Function) -> ir::Function {
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").expect("a setting");
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host()).expect("native ISA").finish(settings::Flags::new(flags)).expect("an isa");
    let mut context = Context::for_function(function);
    context.optimize(&*isa, &mut Default::default()).expect("optimizes");
    cranelift_codegen::verify_function(&context.func, isa.flags()).expect("verifies");
    context.func
}

/// The loads left, and how many carry a region.
fn loads(function: &ir::Function) -> (usize, usize) {
    let mut found = (0, 0);
    for block in function.layout.blocks() {
        for inst in function.layout.block_insts(block) {
            if function.dfg.insts[inst].opcode().can_load() {
                found.0 += 1;
                found.1 += usize::from(function.dfg.insts[inst].alias_region(&function.dfg).is_some());
            }
        }
    }
    found
}

/// Read `src[0]`, write `dst[1]`, read `src[0]` again: with `src` and `dst` the given values.
fn read_write_read(src_is: usize, dst_is: usize) -> (ir::Function, Vec<Value>) {
    let (mut function, block) = function(2);
    let params = function.dfg.block_params(block).to_vec();
    let mut pos = FuncCursor::new(&mut function).at_bottom(block);
    let source = buffer(&mut pos, params[src_is]);
    let at = element(&mut pos, source, 0);
    let first = pos.ins().load(I64, MemFlagsData::new(), at, 0);
    let target = buffer(&mut pos, params[dst_is]);
    let to = element(&mut pos, target, 1);
    pos.ins().store(MemFlagsData::new(), first, to, 0);
    let again = buffer(&mut pos, params[src_is]);
    let at = element(&mut pos, again, 0);
    let second = pos.ins().load(I64, MemFlagsData::new(), at, 0);
    let sum = pos.ins().iadd(first, second);
    pos.ins().return_(&[sum]);
    (function, params)
}

#[test]
fn owned_fields_split_only_while_the_allocations_stay_put() {
    for case in ["split", "one", "shared", "replace", "fence", "call", "disabled", "result", "early"] {
        let (mut f, block) = function(2);
        let [out, record] = *f.dfg.block_params(block) else { unreachable!() };
        let sig = f.import_signature(Signature::new(CallConv::SystemV));
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let mode = MemFlagsData::new();
        let a = pos.ins().load(I64, mode, record, 0);
        let first = pos.ins().load(I64, mode, a, 0);
        let b = pos.ins().load(I64, mode, record, if case == "one" { 0 } else { 8 });
        if case == "replace" { pos.ins().store(mode, a, record, 8); }
        let write = pos.ins().store(mode, first, b, 8);
        if case == "early" { pos.ins().store(mode, first, out, 0); }
        if case == "call" { pos.ins().call_indirect(sig, out, &[]); }
        if case == "fence" { pos.ins().fence(); }
        let second = pos.ins().load(I64, mode, a, 0);
        let result = pos.ins().iadd(first, second);
        let last = (case == "result").then(|| pos.ins().store(mode, result, out, 0));
        pos.ins().return_(&[result]);
        let owner = Root { bytes: 16, mutable: case != "shared", owners: [0, 8].into() };
        let flow = Flow::new(&f);
        let mut g = f.clone();
        let outcome = annotate_fields(&mut g, &[(record, owner)], &[], NumericInputs::default(),
            &flow, (case != "disabled").then_some(&Regions::default()),
            matches!(case, "result" | "early"));
        if matches!(case, "shared" | "replace" | "early") {
            assert!(outcome.is_err(), "{case}");
            assert_eq!(loads(&g).1, 0);
            continue;
        }
        assert_eq!(outcome, Ok(5), "{case}");
        let region = |i| g.dfg.insts[i].alias_region(&g.dfg);
        if let Some(last) = last { assert_eq!(region(last), None); }
        let ir::ValueDef::Result(read, _) = g.dfg.value_def(first) else { unreachable!() };
        assert_eq!(region(read) != region(write), matches!(case, "split" | "result"), "{case}");
        if matches!(case, "split" | "result") {
            assert!(loads(&optimize(g)).0 < loads(&optimize(f)).0, "{case}");
        }
    }
}

#[test]
fn direct_allocations_forward_reads_across_writes_to_a_separate_owner() {
    let (mut f, block) = function(2);
    let params = f.dfg.block_params(block).to_vec();
    let mut pos = FuncCursor::new(&mut f);
    pos.goto_bottom(block);
    let shared = pos.ins().load(I64, MemFlagsData::new(), params[0], 0);
    let first = pos.ins().load(I64, MemFlagsData::new(), shared, 0);
    let unique = pos.ins().load(I64, MemFlagsData::new(), params[1], 0);
    pos.ins().store(MemFlagsData::new(), first, unique, 0);
    let second = pos.ins().load(I64, MemFlagsData::new(), shared, 0);
    let result = pos.ins().iadd(first, second);
    pos.ins().return_(&[result]);
    let (original, _) = loads(&optimize(f.clone()));
    assert_eq!(annotate(&mut f, &[(params[0], root(false)), (params[1], root(true))]), Ok(5));
    assert!(loads(&optimize(f)).0 < original);
}

#[test]
fn a_read_of_one_parameter_survives_a_store_to_another() {
    let (mut function, params) = read_write_read(0, 1);
    let (plain, _) = loads(&optimize(function.clone()));
    let tagged = annotate(&mut function, &[(params[0], root(false)), (params[1], root(true))]).expect("every access is described");
    assert_eq!(tagged, loads(&function).0 + 1, "every load and the store carry a region");
    let (left, with_region) = loads(&optimize(function));
    assert_eq!(left, with_region);
    // The second read of `src`: the element can be forwarded across the other owner's store.
    assert!(left < plain, "{left} loads with regions, {plain} without");
}

#[test]
fn a_read_after_a_write_through_the_same_storage_stays() {
    // `dst` is `src`: one `&mut` parameter, reached twice (as through a reborrow handed to an
    // inlined callee). The store must stay between the two reads.
    let (mut function, params) = read_write_read(1, 1);
    annotate(&mut function, &[(params[0], root(false)), (params[1], root(true))]).expect("every access is described");
    let optimized = optimize(function);
    let mut payload_loads = 0;
    let mut stored = false;
    for block in optimized.layout.blocks() {
        for inst in optimized.layout.block_insts(block) {
            let data = &optimized.dfg.insts[inst];
            stored |= data.opcode().can_store();
            // Element loads are after the store too: the second read is a load, not the first.
            if stored && data.opcode() == Opcode::Load {
                payload_loads += 1;
            }
        }
    }
    assert!(stored && payload_loads >= 1, "the read after the store was taken from before it");
}

#[test]
fn two_unique_parameters_get_regions_of_their_own() {
    let (mut function, params) = read_write_read(0, 1);
    annotate(&mut function, &[(params[0], root(true)), (params[1], root(true))]).expect("described");
    let regions: BTreeSet<_> = function.layout.blocks().flat_map(|b| function.layout.block_insts(b)).filter_map(|i| function.dfg.insts[i].alias_region(&function.dfg)).collect();
    // Each parameter has one region for its record and one for its allocation.
    assert_eq!(regions.len(), 4);
}

#[test]
fn an_access_the_loan_rule_does_not_describe_leaves_no_region() {
    // A pointer read from another allocation: two hops from the parameter.
    let (mut function, block) = function(1);
    let param = function.dfg.block_params(block)[0];
    let mut pos = FuncCursor::new(&mut function).at_bottom(block);
    let outer = buffer(&mut pos, param);
    let inner_record = element(&mut pos, outer, 0);
    let inner = buffer(&mut pos, inner_record);
    let at = element(&mut pos, inner, 0);
    let read = pos.ins().load(I64, MemFlagsData::new(), at, 0);
    pos.ins().return_(&[read]);
    assert!(annotate(&mut function, &[(param, root(true))]).is_err());
    assert_eq!(loads(&function).1, 0);

    // A parameter the lowering did not describe.
    let (mut function, params) = read_write_read(0, 1);
    assert!(annotate(&mut function, &[(params[0], root(false))]).is_err());
    assert_eq!(loads(&function).1, 0);

    // A store through a shared borrow.
    let (mut function, params) = read_write_read(0, 1);
    assert!(annotate(&mut function, &[(params[0], root(false)), (params[1], root(false))]).is_err());
    assert_eq!(loads(&function).1, 0);

    // A handle read from a field that is not an owner.
    let (mut function, params) = read_write_read(0, 1);
    let field = Root { bytes: 16, mutable: true, owners: [8].into() };
    assert!(annotate(&mut function, &[(params[0], root(false)), (params[1], field)]).is_err());
    assert_eq!(loads(&function).1, 0);
}

/// How the test of a tagged join's tag reaches the read of its lane.
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// `join: brif tag, done, read; read: load lane` (the `Ok` arm's tag is 0).
    Tested,
    /// The address is computed in `join`, before the test, and read after it.
    ComputedBeforeTest,
    /// The load is in `join` itself, before the test.
    ReadBeforeTest,
    /// `join: brif (tag == 1), read, done`: the test lets the `Err` arm's tag through.
    WrongTag,
    /// `join: brif tag, aside, read; aside: jump merge; read: jump merge; merge: load lane`: the
    /// load is reached from `join` through `aside` too, where the tag was not 0.
    TestedOnOnePath,
    /// `join: brif tag, done, read; read: jump next(lane); next(hop): load hop`: `hop` is the
    /// lane, received after the test on every edge.
    PassedOn,
    /// `join: brif tag, aside, read; read: jump merge(lane); aside: jump merge(lane);
    /// merge(hop): load hop`: `hop` is the lane, received from the untested arm too.
    PassedOnFromBothArms,
}

/// `entry: brif param, ok, err; ok: jump join(0, element); err: jump join(1, 1)`, then `shape`.
fn tagged(shape: Shape) -> (ir::Function, Value) {
    let (mut function, entry) = function(1);
    let param = function.dfg.block_params(entry)[0];
    let [ok, err, join, read, done, aside, merge] = std::array::from_fn(|_| function.dfg.make_block());
    for block in [ok, err, join, read, done, aside, merge] {
        function.layout.append_block(block);
    }
    let tag = function.dfg.append_block_param(join, I64);
    let lane = function.dfg.append_block_param(join, I64);
    let hop = function.dfg.append_block_param(merge, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    pos.ins().brif(param, ok, &[], err, &[]);
    pos.goto_bottom(ok);
    let source = buffer(&mut pos, param);
    let at = element(&mut pos, source, 2);
    let zero = pos.ins().iconst(I64, 0);
    pos.ins().jump(join, &[zero.into(), at.into()]);
    pos.goto_bottom(err);
    let one = pos.ins().iconst(I64, 1);
    pos.ins().jump(join, &[one.into(), one.into()]);
    pos.goto_bottom(join);
    let mut early = None;
    let mut address = lane;
    match shape {
        Shape::ComputedBeforeTest => address = pos.ins().iadd_imm_s(lane, 0),
        Shape::ReadBeforeTest => early = Some(pos.ins().load(I64, MemFlagsData::new(), lane, 0)),
        _ => {}
    }
    match shape {
        Shape::WrongTag => {
            let is_err = pos.ins().icmp_imm_s(ir::condcodes::IntCC::Equal, tag, 1);
            pos.ins().brif(is_err, read, &[], done, &[]);
        }
        Shape::TestedOnOnePath | Shape::PassedOnFromBothArms => {
            pos.ins().brif(tag, aside, &[], read, &[]);
        }
        _ => {
            pos.ins().brif(tag, done, &[], read, &[]);
        }
    }
    pos.goto_bottom(read);
    match shape {
        Shape::TestedOnOnePath => {
            pos.ins().jump(merge, &[one.into()]);
            pos.goto_bottom(aside);
            pos.ins().jump(merge, &[one.into()]);
            pos.goto_bottom(merge);
            let value = pos.ins().load(I64, MemFlagsData::new(), lane, 0);
            pos.ins().return_(&[value]);
        }
        Shape::PassedOnFromBothArms => {
            pos.ins().jump(merge, &[lane.into()]);
            pos.goto_bottom(aside);
            pos.ins().jump(merge, &[lane.into()]);
            pos.goto_bottom(merge);
            let value = pos.ins().load(I64, MemFlagsData::new(), hop, 0);
            pos.ins().return_(&[value]);
        }
        Shape::PassedOn => {
            pos.ins().jump(merge, &[lane.into()]);
            pos.goto_bottom(merge);
            let value = pos.ins().load(I64, MemFlagsData::new(), hop, 0);
            pos.ins().return_(&[value]);
            pos.goto_bottom(aside);
            pos.ins().return_(&[one]);
        }
        _ => {
            let value = early.unwrap_or_else(|| pos.ins().load(I64, MemFlagsData::new(), address, 0));
            pos.ins().return_(&[value]);
            pos.goto_bottom(aside);
            pos.ins().return_(&[one]);
            pos.goto_bottom(merge);
            pos.ins().return_(&[one]);
        }
    }
    pos.goto_bottom(done);
    pos.ins().return_(&[one]);
    (function, param)
}

#[test]
fn a_lane_is_its_address_after_a_test_that_excludes_the_other_arm() {
    // Read where it is tested, or passed on after the test to a block that only the tested arm
    // reaches (as an inlined accessor's result is: `cell_mut` then a store through it).
    for shape in [Shape::Tested, Shape::PassedOn] {
        let (mut function, param) = tagged(shape);
        assert!(annotate(&mut function, &[(param, root(false))]).is_ok(), "{shape:?}");
        assert_eq!(loads(&function).0, loads(&function).1, "{shape:?}");
    }
}

#[test]
fn a_lane_used_where_its_tag_is_not_known_is_no_address() {
    // Each shape reaches a use of the lane on a path where the `Err` arm may have given it.
    let mut described = Vec::new();
    for shape in [Shape::ComputedBeforeTest, Shape::ReadBeforeTest, Shape::WrongTag, Shape::TestedOnOnePath, Shape::PassedOnFromBothArms] {
        let (mut function, param) = tagged(shape);
        if annotate(&mut function, &[(param, root(false))]).is_ok() || loads(&function).1 != 0 {
            described.push(shape);
        }
    }
    assert!(described.is_empty(), "described: {described:?}");
}

#[test]
fn a_loop_offset_that_starts_at_a_constant_is_an_index() {
    // `off` starts at 0 and grows by 8 each time round: it is not the address it is added to.
    // From the review: an earlier rule took the start for a filler and the walk never ended.
    let (mut function, entry) = function(1);
    let param = function.dfg.block_params(entry)[0];
    let (head, exit) = (function.dfg.make_block(), function.dfg.make_block());
    function.layout.append_block(head);
    function.layout.append_block(exit);
    let off = function.dfg.append_block_param(head, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    let zero = pos.ins().iconst(I64, 0);
    pos.ins().jump(head, &[zero.into()]);
    pos.goto_bottom(head);
    let at = pos.ins().iadd(param, off);
    let value = pos.ins().load(I64, MemFlagsData::new(), at, 0);
    let eight = pos.ins().iconst(I64, 8);
    let next = pos.ins().iadd(off, eight);
    pos.ins().brif(value, head, &[next.into()], exit, &[]);
    pos.goto_bottom(exit);
    pos.ins().return_(&[value]);
    // Within the record, at an offset that varies: the record's region, and no endless walk.
    assert!(annotate(&mut function, &[(param, root(true))]).is_ok());
}

/// Read `place`, write the read plus one there, read it again: the second read must give the
/// written value, not the first read's.
fn write_between(payload: bool) -> ir::Function {
    let (mut function, block) = function(1);
    let param = function.dfg.block_params(block)[0];
    let mut pos = FuncCursor::new(&mut function).at_bottom(block);
    let (base, offset) = if payload { (buffer(&mut pos, param), 16) } else { (param, 8) };
    let first = pos.ins().load(I64, MemFlagsData::new(), base, offset);
    let one = pos.ins().iconst(I64, 1);
    let written = pos.ins().iadd(first, one);
    let base = if payload { buffer(&mut pos, param) } else { param };
    pos.ins().store(MemFlagsData::new(), written, base, offset);
    let base = if payload { buffer(&mut pos, param) } else { param };
    let second = pos.ins().load(I64, MemFlagsData::new(), base, offset);
    pos.ins().return_(&[second]);
    annotate(&mut function, &[(param, root(true))]).expect("described");
    optimize(function)
}

#[test]
fn a_write_to_a_record_or_a_payload_is_seen_by_the_next_read() {
    for payload in [false, true] {
        let optimized = write_between(payload);
        let returned = optimized.layout.blocks().flat_map(|b| optimized.layout.block_insts(b)).find(|&i| optimized.dfg.insts[i].opcode() == Opcode::Return).expect("a return");
        let value = optimized.dfg.resolve_aliases(optimized.dfg.inst_args(returned)[0]);
        // Either loaded again after the store, or the stored sum itself: never the first load.
        let ir::ValueDef::Result(def, _) = optimized.dfg.value_def(value) else { panic!("a result") };
        let first_load = optimized.layout.blocks().flat_map(|b| optimized.layout.block_insts(b)).find(|&i| {
            let data = &optimized.dfg.insts[i];
            data.opcode().can_load() && matches!(*data, InstructionData::Load { offset, .. } if i32::from(offset) == if payload { 16 } else { 8 })
        });
        assert_ne!(Some(def), first_load, "payload {payload}: the read after the write gave the value from before it");
    }
}

/// `entry: brif param, a, b; a: jump join(first); b: jump join(second); join(lane): ...`, with
/// `first` and `second` made by `arms` in the entry block, and `body` making the access.
fn diamond(arms: impl FnOnce(&mut FuncCursor, Value) -> (Value, Value), body: impl FnOnce(&mut FuncCursor, Value, Value) -> Value) -> (ir::Function, Value) {
    let (mut function, entry) = function(1);
    let param = function.dfg.block_params(entry)[0];
    let (a, b, join) = (function.dfg.make_block(), function.dfg.make_block(), function.dfg.make_block());
    for block in [a, b, join] {
        function.layout.append_block(block);
    }
    let lane = function.dfg.append_block_param(join, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    let (first, second) = arms(&mut pos, param);
    pos.ins().brif(param, a, &[], b, &[]);
    pos.goto_bottom(a);
    pos.ins().jump(join, &[first.into()]);
    pos.goto_bottom(b);
    pos.ins().jump(join, &[second.into()]);
    pos.goto_bottom(join);
    let value = body(&mut pos, param, lane);
    pos.ins().return_(&[value]);
    (function, param)
}

#[test]
fn a_lane_with_no_tag_is_never_an_address() {
    // `join(lane)` gets an address on one arm and a constant on the other, and nothing tells
    // the arms apart: whatever the constant, the access is not described. (The pass no longer
    // reasons about what an access at a small constant address would do.)
    for (filler, past) in [(1, 8), (4096, 8), (1, 4096)] {
        let (mut function, param) = diamond(
            |pos, param| {
                let source = buffer(pos, param);
                (pos.ins().iconst(I64, filler), element(pos, source, 0))
            },
            |pos, _, lane| pos.ins().load(I64, MemFlagsData::new(), lane, past as i32),
        );
        assert!(annotate(&mut function, &[(param, root(true))]).is_err(), "filler {filler}, {past} past it");
        assert_eq!(loads(&function).1, 0);
    }
}

#[test]
fn an_offset_from_a_join_is_an_index_like_any_other() {
    // From the third review round: `buf + imul(lane, 8)` with `lane` an index or a constant.
    // Nothing is resolved through the join: the lane is an unknown index into the payload, as any
    // index is, and the access is the payload's whichever arm gave it.
    let (mut function, param) = diamond(
        |pos, param| (pos.ins().iconst(I64, 1), pos.ins().load(I64, MemFlagsData::new(), param, 8)),
        |pos, param, lane| {
            let source = buffer(pos, param);
            let eight = pos.ins().iconst(I64, 8);
            let offset = pos.ins().imul(lane, eight);
            let at = pos.ins().iadd(source, offset);
            pos.ins().load(I64, MemFlagsData::new(), at, 0)
        },
    );
    assert!(annotate(&mut function, &[(param, root(true))]).is_ok());
    let regions: BTreeSet<String> = function.layout.blocks().flat_map(|b| function.layout.block_insts(b)).filter_map(|i| function.dfg.insts[i].alias_region(&function.dfg)).map(|r| function.dfg.alias_regions[r].description.to_string()).collect();
    assert!(regions.contains("Payload(Unique(0))"), "{regions:?}");
}

#[test]
fn a_join_passed_on_to_another_stays_unresolved() {
    // From the automated review: `join(p1)` has a constant on one arm and no tag; a later
    // `next(p2)` receives only `p1`. `p2` is `p1`, which is no single value: the pointer is refused.
    let (mut function, param) = diamond(
        |pos, param| (pos.ins().iconst(I64, 1), pos.ins().load(I64, MemFlagsData::new(), param, 0)),
        |_, _, lane| lane,
    );
    // Replace the return with a hop to `next(lane)`, where the pointer is used.
    let join = function.layout.blocks().last().expect("the join");
    let ret = function.layout.last_inst(join).expect("a return");
    function.layout.remove_inst(ret);
    let next = function.dfg.make_block();
    function.layout.append_block(next);
    let hop = function.dfg.append_block_param(next, I64);
    let lane = function.dfg.block_params(join)[0];
    let mut pos = FuncCursor::new(&mut function).at_bottom(join);
    pos.ins().jump(next, &[lane.into()]);
    pos.goto_bottom(next);
    let read = pos.ins().load(I64, MemFlagsData::new(), hop, 0);
    pos.ins().return_(&[read]);
    assert!(annotate(&mut function, &[(param, root(true))]).is_err());
    assert_eq!(loads(&function).1, 0);
}

#[test]
fn a_pointer_carried_around_a_loop_with_a_counter_is_its_parameter() {
    // `entry: jump head(0, param); head(i, p): read p + 8; brif .., head(i + 1, p2), exit` with
    // `p2` a parameter of a second block that receives `p`. `head` gets a constant counter on
    // the entry edge, so it looks like a tagged join while `p2` is still unresolved: `p` must be
    // found to be `param` first (from the spread loop: the whole function lost its regions).
    let (mut function, entry) = function(1);
    let param = function.dfg.block_params(entry)[0];
    let (head, body, exit) = (function.dfg.make_block(), function.dfg.make_block(), function.dfg.make_block());
    for block in [head, body, exit] {
        function.layout.append_block(block);
    }
    let i = function.dfg.append_block_param(head, I64);
    let p = function.dfg.append_block_param(head, I64);
    let p2 = function.dfg.append_block_param(body, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    let zero = pos.ins().iconst(I64, 0);
    pos.ins().jump(head, &[zero.into(), param.into()]);
    pos.goto_bottom(head);
    let value = pos.ins().load(I64, MemFlagsData::new(), p, 8);
    pos.ins().brif(value, body, &[p.into()], exit, &[]);
    pos.goto_bottom(body);
    let next = pos.ins().iadd_imm_s(i, 1);
    pos.ins().jump(head, &[next.into(), p2.into()]);
    pos.goto_bottom(exit);
    pos.ins().return_(&[value]);
    assert!(annotate(&mut function, &[(param, root(true))]).is_ok());
    assert_eq!(loads(&function).0, loads(&function).1);
}

#[test]
fn a_back_edge_that_retags_a_carried_lane_is_another_arm() {
    // From the review of the strict rule: `a: jump join(x, a); b: jump join(0, b);
    // join(tag, lane): brif tag == 1, then, other; other: jump join(1, lane)`. The back edge
    // carries `lane` unchanged but sets the tag to 1, so after `b, other, join` the test passes
    // with `lane` still `b`. The store through `lane` was tagged as `a`'s record and the second
    // read of `b` was taken from the first.
    let (mut function, entry) = function(3);
    let params = function.dfg.block_params(entry).to_vec();
    let (a, b, x) = (params[0], params[1], params[2]);
    let [arm_a, arm_b, join, then, other] = std::array::from_fn(|_| function.dfg.make_block());
    for block in [arm_a, arm_b, join, then, other] {
        function.layout.append_block(block);
    }
    let tag = function.dfg.append_block_param(join, I64);
    let lane = function.dfg.append_block_param(join, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    pos.ins().brif(x, arm_a, &[], arm_b, &[]);
    pos.goto_bottom(arm_a);
    pos.ins().jump(join, &[x.into(), a.into()]);
    pos.goto_bottom(arm_b);
    let zero = pos.ins().iconst(I64, 0);
    pos.ins().jump(join, &[zero.into(), b.into()]);
    pos.goto_bottom(join);
    let is_one = pos.ins().icmp_imm_s(ir::condcodes::IntCC::Equal, tag, 1);
    pos.ins().brif(is_one, then, &[], other, &[]);
    pos.goto_bottom(other);
    let one = pos.ins().iconst(I64, 1);
    pos.ins().jump(join, &[one.into(), lane.into()]);
    pos.goto_bottom(then);
    let first = pos.ins().load(I64, MemFlagsData::new(), b, 0);
    let seven = pos.ins().iconst(I64, 7);
    pos.ins().store(MemFlagsData::new(), seven, lane, 0);
    let second = pos.ins().load(I64, MemFlagsData::new(), b, 0);
    let sum = pos.ins().iadd(first, second);
    pos.ins().return_(&[sum]);
    assert!(annotate(&mut function, &[(a, root(true)), (b, root(true))]).is_err());
    assert_eq!(loads(&function).1, 0);
}

#[test]
fn a_back_edge_that_carries_both_tag_and_lane_keeps_them_together() {
    // As above, but the back edge passes the tag through too: the pair stays one entry's.
    let (mut function, entry) = function(2);
    let params = function.dfg.block_params(entry).to_vec();
    let (param, x) = (params[0], params[1]);
    let [ok, err, join, read, other, done] = std::array::from_fn(|_| function.dfg.make_block());
    for block in [ok, err, join, read, other, done] {
        function.layout.append_block(block);
    }
    let tag = function.dfg.append_block_param(join, I64);
    let lane = function.dfg.append_block_param(join, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    pos.ins().brif(x, ok, &[], err, &[]);
    pos.goto_bottom(ok);
    let source = buffer(&mut pos, param);
    let at = element(&mut pos, source, 2);
    let zero = pos.ins().iconst(I64, 0);
    pos.ins().jump(join, &[zero.into(), at.into()]);
    pos.goto_bottom(err);
    let one = pos.ins().iconst(I64, 1);
    pos.ins().jump(join, &[one.into(), one.into()]);
    pos.goto_bottom(join);
    pos.ins().brif(tag, done, &[], read, &[]);
    pos.goto_bottom(read);
    let value = pos.ins().load(I64, MemFlagsData::new(), lane, 0);
    pos.ins().brif(value, other, &[], done, &[]);
    pos.goto_bottom(other);
    pos.ins().jump(join, &[tag.into(), lane.into()]);
    pos.goto_bottom(done);
    pos.ins().return_(&[one]);
    assert!(annotate(&mut function, &[(param, root(false))]).is_ok());
    assert_eq!(loads(&function).0, loads(&function).1);
}

#[test]
fn a_lane_whose_value_is_another_joins_lane_is_no_address() {
    // entry(p, q): jump j2(0, 0)
    // j2(l2, t2): x = t2 + 7; jump j(p, x)
    // j(l, t): brif t2 == 1, b, c
    // c: brif t == 0, a, d      a: jump j2(l, 1)      d: jump j(q, 0)
    // b: brif t == 8, u, y      u: load q; store 7 -> l2; load q
    // Run: j2(0,0) j(p,7) c d j(q,0) c a j2(q,1) j(p,8) b u: l2 is q. From the second review of
    // the strict rule: `l2` was a tagged lane standing for `l`, and `l` was tested where `l2` is
    // used, not where `l2` copied it, so the store was tagged as `p`'s record.
    let (mut function, entry) = function(2);
    let params = function.dfg.block_params(entry).to_vec();
    let (p, q) = (params[0], params[1]);
    let [j2, j, a, b, c, d, u, y] = std::array::from_fn(|_| function.dfg.make_block());
    for block in [j2, j, a, b, c, d, u, y] {
        function.layout.append_block(block);
    }
    let l2 = function.dfg.append_block_param(j2, I64);
    let t2 = function.dfg.append_block_param(j2, I64);
    let l = function.dfg.append_block_param(j, I64);
    let t = function.dfg.append_block_param(j, I64);
    let mut pos = FuncCursor::new(&mut function).at_bottom(entry);
    let zero = pos.ins().iconst(I64, 0);
    pos.ins().jump(j2, &[zero.into(), zero.into()]);
    pos.goto_bottom(j2);
    let x = pos.ins().iadd_imm_s(t2, 7);
    pos.ins().jump(j, &[p.into(), x.into()]);
    pos.goto_bottom(j);
    let one = pos.ins().iconst(I64, 1);
    let is_one = pos.ins().icmp(ir::condcodes::IntCC::Equal, t2, one);
    pos.ins().brif(is_one, b, &[], c, &[]);
    pos.goto_bottom(c);
    let zero_c = pos.ins().iconst(I64, 0);
    let is_zero = pos.ins().icmp(ir::condcodes::IntCC::Equal, t, zero_c);
    pos.ins().brif(is_zero, a, &[], d, &[]);
    pos.goto_bottom(a);
    let one_a = pos.ins().iconst(I64, 1);
    pos.ins().jump(j2, &[l.into(), one_a.into()]);
    pos.goto_bottom(d);
    let zero_d = pos.ins().iconst(I64, 0);
    pos.ins().jump(j, &[q.into(), zero_d.into()]);
    pos.goto_bottom(b);
    let eight = pos.ins().iconst(I64, 8);
    let is_eight = pos.ins().icmp(ir::condcodes::IntCC::Equal, t, eight);
    pos.ins().brif(is_eight, u, &[], y, &[]);
    pos.goto_bottom(u);
    let first = pos.ins().load(I64, MemFlagsData::new(), q, 0);
    let seven = pos.ins().iconst(I64, 7);
    pos.ins().store(MemFlagsData::new(), seven, l2, 0);
    let second = pos.ins().load(I64, MemFlagsData::new(), q, 0);
    let sum = pos.ins().iadd(first, second);
    pos.ins().return_(&[sum]);
    pos.goto_bottom(y);
    pos.ins().return_(&[zero]);
    let outcome = annotate(&mut function, &[(p, root(true)), (q, root(true))]);
    assert!(outcome.is_err(), "the store through l2 (really q) was tagged");
    assert_eq!(loads(&function).1, 0);
}

/// Swap the owner fields at `a + 0` and `b + 0` (`memory.exchange` lowers to plain loads and stores).
fn exchange(pos: &mut FuncCursor, a: Value, b: Value) {
    let x = pos.ins().load(I64, MemFlagsData::new(), a, 0);
    let y = pos.ins().load(I64, MemFlagsData::new(), b, 0);
    pos.ins().store(MemFlagsData::new(), y, a, 0);
    pos.ins().store(MemFlagsData::new(), x, b, 0);
}

#[test]
fn a_buffer_moved_between_owners_leaves_no_region() {
    // From the third review of the strict rule: read `b.items[0]`, exchange `a.items` and
    // `b.items`, write `a.items[0]` (which is `b`'s old buffer), exchange back, read
    // `b.items[0]` again. An allocation's region belongs to the parameter whose owner field
    // supplied the pointer, as if a buffer never changed owner within a function: the write
    // was `a`'s payload, the reads `b`'s, and the second read was taken from the first.
    let (mut function, block) = function(2);
    let params = function.dfg.block_params(block).to_vec();
    let (a, b) = (params[0], params[1]);
    let mut pos = FuncCursor::new(&mut function).at_bottom(block);
    let source = buffer(&mut pos, b);
    let at = element(&mut pos, source, 0);
    let first = pos.ins().load(I64, MemFlagsData::new(), at, 0);
    exchange(&mut pos, a, b);
    let through_a = buffer(&mut pos, a);
    let to = element(&mut pos, through_a, 0);
    let seven = pos.ins().iconst(I64, 7);
    pos.ins().store(MemFlagsData::new(), seven, to, 0);
    exchange(&mut pos, a, b);
    let again = buffer(&mut pos, b);
    let at = element(&mut pos, again, 0);
    let second = pos.ins().load(I64, MemFlagsData::new(), at, 0);
    let both = pos.ins().iadd(first, second);
    pos.ins().return_(&[both]);
    assert!(annotate(&mut function, &[(a, root(true)), (b, root(true))]).is_err());
    assert_eq!(loads(&function).1, 0);
}

#[test]
fn a_store_at_a_variable_offset_into_a_record_with_no_owner_keeps_its_regions() {
    // A fixed array of numbers written at a computed index: no owner field to overwrite.
    let (mut function, block) = function(1);
    let param = function.dfg.block_params(block)[0];
    let mut pos = FuncCursor::new(&mut function).at_bottom(block);
    let index = pos.ins().load(I64, MemFlagsData::new(), param, 0);
    let eight = pos.ins().iconst(I64, 8);
    let offset = pos.ins().imul(index, eight);
    let at = pos.ins().iadd(param, offset);
    pos.ins().store(MemFlagsData::new(), index, at, 8);
    pos.ins().return_(&[index]);
    let numbers = Root { bytes: 16, mutable: true, owners: BTreeSet::new() };
    assert!(annotate(&mut function.clone(), &[(param, numbers)]).is_ok());
    // With an owner field the same store could overwrite it.
    assert!(annotate(&mut function, &[(param, root(true))]).is_err());
}

#[test]
fn field_versions_respect_width_overlap_and_unknown_pointers() {
    use super::super::regions::{Counts, Regions};
    use cranelift_codegen::ir::types::I32;
    use cranelift_module::FuncId;
    for (offset, unknown, expected) in [(0, false, 0), (6, false, 0), (8, false, 1), (8, true, 0)] {
        let (mut f, block) = function(2);
        let [base, other] = *f.dfg.block_params(block) else { unreachable!() };
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let first = pos.ins().iconst(I64, 23);
        let next = pos.ins().iconst(I32, 7);
        pos.ins().store(MemFlagsData::new(), first, base, 0);
        pos.ins().store(MemFlagsData::new(), next, if unknown { other } else { base }, offset);
        let read = pos.ins().load(I64, MemFlagsData::new(), base, 0);
        pos.ins().return_(&[read]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        let roots = [(base, Root { bytes: 16, mutable: true, owners: Default::default() })];
        Regions::new(true, true, true, true, true, usize::MAX).run(FuncId::from_u32(0), &mut f, &flow, &roots, &mut counts);
        assert_eq!((counts.reused, counts.stores), (expected, 0));
        assert_eq!(f.dfg.resolve_aliases(read) == first, expected == 1);
        optimize(f);
    }
}

#[test]
fn exclusive_overwrites_stop_at_a_possible_observation() {
    use super::super::regions::{Counts, Regions};
    use cranelift_module::FuncId;
    for fence in 0..11 {
        let (mut f, block) = function(2);
        let [base, other] = *f.dfg.block_params(block) else { unreachable!() };
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let first = pos.ins().iconst(I64, 5);
        let second = pos.ins().iconst(I64, 11);
        let old = pos.ins().store(MemFlagsData::new(), first, base, 0);
        match fence {
            1 => { pos.ins().trapz(other, ir::TrapCode::unwrap_user(1)); }
            2 => { pos.ins().load(I64, MemFlagsData::new(), other, 0); }
            7..=10 => {
                let offset = match fence { 8 => 4, 9 => 16, _ => 8 };
                pos.ins().load(I64, MemFlagsData::new(), base, offset);
            }
            4 | 5 | 6 => {
                // Adjacent, partially overlapping, and adjacent with the pass off.
                let offset = if fence == 5 { 4 } else { 8 };
                pos.ins().store(MemFlagsData::new(), second, base, offset);
            }
            _ => {}
        }
        let new = pos.ins().store(MemFlagsData::new(), if fence == 3 { first } else { second }, base, 0);
        pos.ins().return_(&[other]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        let roots = [(base, Root { bytes: 16, mutable: true, owners: Default::default() })];
        Regions::new(true, true, true, true, !matches!(fence, 6 | 10), usize::MAX).run(FuncId::from_u32(0), &mut f, &flow, &roots, &mut counts);
        assert_eq!(f.layout.inst_block(old).is_none(), matches!(fence, 0 | 4 | 7));
        assert_eq!(f.layout.inst_block(new).is_none(), fence == 3);
        optimize(f);
    }
}

#[test]
fn field_continuations_require_unique_edges_and_valid_versions() {
    use super::super::regions::{Counts, Regions};
    use cranelift_module::FuncId;
    for case in ["straight", "reordered", "disabled", "join", "backedge", "loop-exit", "overwrite", "unknown", "disjoint"] {
        let (mut f, entry) = function(2);
        let [base, input] = *f.dfg.block_params(entry) else { unreachable!() };
        let [middle, end] = [f.dfg.make_block(), f.dfg.make_block()];
        if case == "reordered" {
            f.layout.append_block(end);
            f.layout.append_block(middle);
        } else {
            f.layout.append_block(middle);
            f.layout.append_block(end);
        }
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let initial = pos.ins().load(I64, MemFlagsData::new(), base, 0);
        if case == "join" {
            pos.ins().brif(input, middle, &[], end, &[]);
        } else {
            pos.ins().jump(middle, &[]);
        }
        pos.goto_bottom(middle);
        let mut header = None;
        match case {
            "unknown" => { pos.ins().store(MemFlagsData::new(), initial, input, 0); }
            "overwrite" | "join" => { pos.ins().store(MemFlagsData::new(), input, base, 0); }
            "disjoint" => { pos.ins().store(MemFlagsData::new(), input, base, 8); }
            "backedge" | "loop-exit" => {
                let read = pos.ins().load(I64, MemFlagsData::new(), base, 0);
                pos.ins().store(MemFlagsData::new(), input, base, 0);
                header = Some(read);
                pos.ins().brif(read, middle, &[], end, &[]);
            }
            _ => {}
        }
        if header.is_none() {
            pos.ins().jump(end, &[]);
        }
        pos.goto_bottom(end);
        let last = pos.ins().load(I64, MemFlagsData::new(), base, 0);
        pos.ins().return_(&[last]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        let roots = [(base, Root { bytes: 16, mutable: true, owners: Default::default() })];
        Regions::new(true, true, case != "disabled", case != "backedge", true, usize::MAX)
            .run(FuncId::from_u32(0), &mut f, &flow, &roots, &mut counts);
        let expected = match case {
            "straight" | "reordered" | "disjoint" => initial,
            // The store dominates the loop exit, but not the header read.
            "overwrite" | "loop-exit" => input,
            "join" => {
                assert_eq!(counts.parameters, 1);
                let d = &f.dfg;
                let test = f.layout.last_inst(entry).unwrap();
                let arms = d.insts[test].branch_destination(&d.jump_tables, &d.exception_tables);
                assert_eq!(arms[0].args(&d.value_lists).count(), 0);
                assert_eq!(arms[1].args(&d.value_lists).next().unwrap().as_value(), Some(initial));
                let jump = f.layout.last_inst(middle).unwrap();
                let dest = &d.insts[jump].branch_destination(&d.jump_tables, &d.exception_tables)[0];
                assert_eq!(dest.args(&d.value_lists).next().unwrap().as_value(), Some(input));
                d.block_params(end)[0]
            }
            _ => last,
        };
        if let Some(read) = header {
            if case == "loop-exit" {
                let d = &f.dfg;
                let param = d.block_params(middle)[0];
                assert_eq!(d.resolve_aliases(read), param);
                let jump = f.layout.last_inst(entry).unwrap();
                let seed = &d.insts[jump].branch_destination(&d.jump_tables, &d.exception_tables)[0];
                assert_eq!(seed.args(&d.value_lists).next().unwrap().as_value(), Some(initial));
                let test = f.layout.last_inst(middle).unwrap();
                let arms = d.insts[test].branch_destination(&d.jump_tables, &d.exception_tables);
                assert_eq!(arms[0].args(&d.value_lists).next().unwrap().as_value(), Some(input));
                assert_eq!(arms[1].args(&d.value_lists).count(), 0);
            } else {
                assert_eq!(f.dfg.resolve_aliases(read), read, "{case}");
            }
        }
        assert_eq!(f.dfg.resolve_aliases(last), expected, "{case}");
        assert_eq!(counts.reused, usize::from(expected != last) + usize::from(case == "loop-exit"), "{case}");
        assert_eq!(counts.stores, 0);
        optimize(f);
    }
}

#[test]
fn joined_fields_require_available_versions_on_all_paths() {
    use super::super::regions::{Counts, Regions};
    use cranelift_module::FuncId;
    for mode in ["same", "changed", "unknown", "disabled", "budget", "both", "partial"] {
        let (mut f, entry) = function(2);
        let [base, x] = *f.dfg.block_params(entry) else { unreachable!() };
        let [a, b, end] = [f.dfg.make_block(), f.dfg.make_block(), f.dfg.make_block()];
        for block in [end, a, b] {
            f.layout.append_block(block);
        }
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let initial = pos.ins().load(I64, MemFlagsData::new(), base, 0);
        pos.ins().brif(x, a, &[], b, &[]);
        pos.goto_bottom(a);
        let offset = if mode == "both" { 0 } else { 8 };
        pos.ins().store(MemFlagsData::new(), x, base, offset);
        let left = pos.ins().jump(end, &[]);
        pos.goto_bottom(b);
        let offset = match mode {
            "both" | "changed" => 0,
            "partial" => 4,
            _ => 16,
        };
        let address = if mode == "unknown" { x } else { base };
        pos.ins().store(MemFlagsData::new(), x, address, offset);
        let right = pos.ins().jump(end, &[]);
        pos.goto_bottom(end);
        let last = pos.ins().load(I64, MemFlagsData::new(), base, 0);
        pos.ins().return_(&[last]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        let roots = [(base, Root { bytes: 16, mutable: true, owners: Default::default() })];
        let ceiling = if mode == "budget" { f.dfg.num_insts() } else { usize::MAX };
        Regions::new(true, true, true, mode != "disabled", true, ceiling)
            .run(FuncId::from_u32(0), &mut f, &flow, &roots, &mut counts);
        let expected = match mode {
            "same" => initial,
            "both" => x,
            "changed" => {
                assert_eq!(counts.parameters, 1);
                for (inst, value) in [(left, initial), (right, x)] {
                    let d = &f.dfg;
                    let dest = &d.insts[inst].branch_destination(&d.jump_tables, &d.exception_tables)[0];
                    assert_eq!(dest.args(&d.value_lists).next().unwrap().as_value(), Some(value));
                }
                f.dfg.block_params(end)[0]
            }
            _ => last,
        };
        assert_eq!(f.dfg.resolve_aliases(last), expected, "{mode}");
        assert_eq!(counts.stores, 0);
        optimize(f);
    }
}

#[test]
fn argument_and_successor_edits_refresh_distinct_facts() {
    let (mut f, entry) = function(2);
    let x = f.dfg.block_params(entry)[0];
    let y = f.dfg.block_params(entry)[1];
    let other = f.dfg.make_block();
    let join = f.dfg.make_block();
    f.layout.append_block(other);
    f.layout.append_block(join);
    let value = f.dfg.append_block_param(join, I64);
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let branch = pos.ins().brif(x, join, &[x.into()], other, &[]);
    pos.goto_bottom(other);
    let jump = pos.ins().jump(join, &[x.into()]);
    pos.goto_bottom(join);
    pos.ins().return_(&[value]);

    let mut flow = Flow::new(&f);
    assert_eq!(flow.invariant(value), x);
    let destination = f.dfg.block_call(join, &[y.into()]);
    f.dfg.insts[jump] = InstructionData::Jump { opcode: Opcode::Jump, destination };
    flow.refresh_arguments(&f);
    assert_eq!(flow.invariant(value), value);
    assert!(flow.domtree.is_reachable(other));

    let destination = f.dfg.block_call(join, &[x.into()]);
    f.dfg.insts[branch] = InstructionData::Jump { opcode: Opcode::Jump, destination };
    flow.refresh_scalar(&f, true);
    assert!(!flow.domtree.is_reachable(other));
    assert_eq!(flow.cfg.pred_iter(other).count(), 0);
    assert_eq!(flow.invariant(value), x);
    // The all-predecessor contract must still see the unreachable input.
    flow.refresh_arguments(&f);
    assert_eq!(flow.invariant(value), value);
    flow.refresh_scalar(&f, false);
    assert_eq!(flow.invariant(value), x);
}

#[test]
fn reverse_order_diamonds_wake_only_after_their_inputs_agree() {
    // Allocate in reverse order so a dense sweep would resolve only
    // one more block on each iteration. Both arms target the same join.
    for conflict in [false, true] {
        let (mut f, entry) = function(2);
        let root = f.dfg.block_params(entry)[0];
        let other = f.dfg.block_params(entry)[1];
        let blocks: Vec<_> = (0..128).map(|_| f.dfg.make_block()).collect();
        let mut from = entry;
        let mut incoming = if conflict { other } else { root };
        for &block in blocks.iter().rev() {
            f.layout.append_block(block);
            let param = f.dfg.append_block_param(block, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(from);
            pos.ins().brif(root, block, &[incoming.into()], block, &[root.into()]);
            from = block;
            incoming = param;
        }
        FuncCursor::new(&mut f).at_bottom(from).ins().return_(&[incoming]);
        let mut flow = Flow::new(&f);
        for live in [false, true] {
            if live {
                flow.refresh_scalar(&f, false);
            }
            for &block in &blocks {
                let param = f.dfg.block_params(block)[0];
                assert_eq!(flow.invariant(param), if conflict { param } else { root });
            }
        }
    }
}

// A slice contributes only its pointer. The length and dynamic subscript
// are runtime integers, never independent loan roots.
fn slice_root(mutable: bool) -> Root {
    Root { mutable, bytes: 0, owners: Default::default() }
}

#[test]
fn slice_loan_separates_a_dynamic_store_only_from_a_different_borrow() {
    for separate in [true, false] {
        let (mut f, block) = function(5);
        let p = f.dfg.block_params(block).to_vec();
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let at = element(&mut pos, p[0], 1);
        let first = pos.ins().load(I64, MemFlagsData::new(), at, 0);
        let stride = pos.ins().iconst(I64, 8);
        let delta = pos.ins().imul(p[4], stride);
        let write = pos.ins().iadd(if separate { p[2] } else { p[0] }, delta);
        pos.ins().store(MemFlagsData::new(), first, write, 0);
        let second = pos.ins().load(I64, MemFlagsData::new(), at, 0);
        let sum = pos.ins().iadd(first, second);
        pos.ins().return_(&[sum]);
        assert_eq!(loads(&optimize(f.clone())).0, 2);
        let slices = [(p[0], slice_root(!separate)), (p[2], slice_root(true))];
        let flow = Flow::new(&f);
        assert_eq!(annotate_with(&mut f, &[], &slices, NumericInputs::default(), &flow), Ok(3));
        let expected = if separate { 1 } else { 2 };
        assert_eq!(loads(&optimize(f)), (expected, expected));
    }
}

#[test]
fn numeric_arguments_are_offsets_in_both_orders_but_only_a_loan_separates_storage() {
    for separate in [false, true] {
        let (mut f, block) = function(6);
        let p = f.dfg.block_params(block).to_vec();
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let at = pos.ins().iadd(p[0], p[4]);
        let first = buffer(&mut pos, at);
        let write = pos.ins().iadd(p[5], if separate { p[2] } else { p[0] });
        pos.ins().store(MemFlagsData::new(), first, write, 0);
        let second = buffer(&mut pos, at);
        let sum = pos.ins().iadd(first, second);
        pos.ins().return_(&[sum]);
        let flow = Flow::new(&f);
        let views = [(p[0], slice_root(!separate)), (p[2], slice_root(true))];
        // Without both facts the write could have a different origin.
        let mut numbers = NumericInputs::default();
        numbers.insert(p[4]);
        assert!(annotate_with(&mut f, &[], &views, numbers, &flow).is_err());
        assert_eq!(loads(&f), (2, 0));
        numbers.insert(p[5]);
        assert_eq!(annotate_with(&mut f, &[], &views, numbers, &flow), Ok(3));
        let n = if separate { 1 } else { 2 };
        assert_eq!(loads(&optimize(f)), (n, n));
    }
}

#[test]
fn numeric_inputs_never_authorize_a_dereference_or_a_dynamic_owner_write() {
    for mutates_owner in [false, true] {
        let (mut f, block) = function(3);
        let p = f.dfg.block_params(block).to_vec();
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let first = buffer(&mut pos, p[0]);
        let address = if mutates_owner { pos.ins().iadd(p[0], p[1]) } else { p[1] };
        pos.ins().store(MemFlagsData::new(), first, address, 0);
        pos.ins().return_(&[first]);
        let flow = Flow::new(&f);
        let mut numbers = NumericInputs::default();
        numbers.insert(p[1]);
        assert!(annotate_with(&mut f, &[(p[0], root(true))], &[], numbers, &flow).is_err());
        assert_eq!(loads(&f), (1, 0));
        assert_eq!(f.dfg.alias_regions.len(), 0);
    }
    // Values beyond the mask must not wrap and mark earlier pointers.
    let (f, block) = function(65);
    let p = f.dfg.block_params(block);
    let mut numbers = NumericInputs::default();
    numbers.insert(p[63]);
    numbers.insert(p[64]);
    assert!(numbers.contains(p[63]));
    assert!(!numbers.contains(p[0]) && !numbers.contains(p[64]));
}

#[test]
fn shared_views_can_overlap_one_another_and_an_owners_buffer() {
    let (mut f, block) = function(5);
    let p = f.dfg.block_params(block).to_vec();
    let mut pos = FuncCursor::new(&mut f).at_bottom(block);
    let owner = buffer(&mut pos, p[4]);
    let x = buffer(&mut pos, owner);
    let y = buffer(&mut pos, p[0]);
    let z = buffer(&mut pos, p[2]);
    let xy = pos.ins().iadd(x, y);
    let sum = pos.ins().iadd(xy, z);
    pos.ins().return_(&[sum]);
    let slices = [(p[0], slice_root(false)), (p[2], slice_root(false))];
    let flow = Flow::new(&f);
    assert_eq!(annotate_with(&mut f, &[(p[4], root(false))], &slices, NumericInputs::default(), &flow), Ok(4));
    assert_eq!(f.dfg.alias_regions.len(), 1);
}

#[test]
fn a_store_to_a_shared_slice_or_a_length_abandons_all_tags() {
    for dst in [0, 1] {
        let (mut f, block) = function(2);
        let p = f.dfg.block_params(block).to_vec();
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let first = buffer(&mut pos, p[0]);
        pos.ins().store(MemFlagsData::new(), first, p[dst], 0);
        pos.ins().return_(&[first]);
        let flow = Flow::new(&f);
        assert!(annotate_with(&mut f, &[], &[(p[0], slice_root(false))], NumericInputs::default(), &flow).is_err());
        assert_eq!(loads(&f), (1, 0));
        assert_eq!(f.dfg.alias_regions.len(), 0);
    }
}

#[test]
fn a_shared_record_describes_the_data_lane_but_never_the_adjacent_length() {
    for offset in [8, 16] {
        let (mut f, block) = function(2);
        let p = f.dfg.block_params(block).to_vec();
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let pointer = pos.ins().load(I64, MemFlagsData::new(), p[0], offset);
        let x = buffer(&mut pos, pointer);
        pos.ins().store(MemFlagsData::new(), x, p[1], 0);
        let y = buffer(&mut pos, pointer);
        let sum = pos.ins().iadd(x, y);
        pos.ins().return_(&[sum]);
        let source = Root { mutable: false, bytes: 24, owners: [8].into() };
        let flow = Flow::new(&f);
        let result = annotate_with(&mut f, &[(p[0], source)], &[(p[1], slice_root(true))], NumericInputs::default(), &flow);
        if offset == 8 {
            assert_eq!(result, Ok(4));
            assert_eq!(loads(&optimize(f)), (2, 2));
        } else {
            assert!(result.is_err());
            assert_eq!(loads(&f), (3, 0));
            assert_eq!(f.dfg.alias_regions.len(), 0);
        }
    }
}

fn slots(f: &mut ir::Function, n: usize) -> Vec<ir::StackSlot> {
    (0..n).map(|_| f.create_sized_stack_slot(ir::StackSlotData::new(
        ir::StackSlotKind::ExplicitSlot, 32, 3,
    ))).collect()
}

#[test]
fn inlined_loans_on_local_arrays_keep_separate_slots_and_merge_sibling_views() {
    for (count, separate) in [(2, false), (2, true), (16, true), (17, true)] {
        let (mut f, block) = function(1);
        let frames = slots(&mut f, count);
        let at = f.dfg.block_params(block)[0];
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let a = pos.ins().stack_addr(I64, frames[0], 0);
        let b = pos.ins().stack_addr(I64, frames[if separate { count - 1 } else { 0 }], 0);
        let mask = pos.ins().iconst(I64, 24);
        let off = pos.ins().band(at, mask);
        let dst = pos.ins().iadd(b, off);
        let x = buffer(&mut pos, a);
        pos.ins().store(MemFlagsData::new(), at, dst, 0);
        let y = buffer(&mut pos, a);
        let result = pos.ins().iadd(x, y);
        pos.ins().return_(&[result]);
        let bounded = count <= 16;
        assert_eq!(annotate(&mut f, &[]), Ok(if bounded { 3 } else { 0 }));
        assert_eq!(loads(&optimize(f)).0, if bounded && separate { 1 } else { 2 });
    }
}

#[test]
fn cranelifts_stack_builders_and_sibling_views_use_the_same_region() {
    let (mut f, block) = function(0);
    let frames = slots(&mut f, 2);
    let mut pos = FuncCursor::new(&mut f).at_bottom(block);
    let a = pos.ins().stack_addr(I64, frames[0], 8);
    let b = pos.ins().stack_addr(I64, frames[1], 0);
    let x = buffer(&mut pos, a);
    let y = buffer(&mut pos, b);
    let store = pos.ins().stack_store(I64, y, frames[0], 8);
    let z = pos.ins().stack_load(I64, I64, frames[0], 8);
    let sum = pos.ins().iadd(x, z);
    pos.ins().return_(&[sum]);
    assert_eq!(annotate(&mut f, &[]), Ok(4));
    let tag = |i: ir::Inst| f.dfg.insts[i].alias_region(&f.dfg).unwrap();
    let load = |v| tag(f.dfg.value_def(v).unwrap_inst());
    assert_eq!(load(x), tag(store));
    assert_eq!(load(x), load(z));
    assert_ne!(load(x), load(y));
    // Preserve the access properties the stack builder supplied.
    assert!(f.dfg.insts[store].memflags_data(&f.dfg).unwrap().notrap());
}

#[test]
fn region_budgets_and_overflow_leave_the_entire_function_untagged() {
    let (mut f, entry) = function(65);
    let roots: Vec<_> = f.dfg.block_params(entry).iter().map(|&v| (v, slice_root(true))).collect();
    for _ in 0..1024 { f.dfg.make_block(); }
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    for (v, _) in &roots { buffer(&mut pos, *v); }
    pos.ins().return_(&[roots[0].0]);
    assert_eq!(annotate(&mut f, &roots), Err("alias region table budget".into()));
    assert_eq!(loads(&f), (65, 0));
    assert_eq!(f.dfg.alias_regions.len(), 0);

    let (mut f, entry) = function(1);
    let p = f.dfg.block_params(entry)[0];
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    buffer(&mut pos, p);
    let delta = pos.ins().iconst(I64, i64::MAX);
    let far = pos.ins().iadd(p, delta);
    let x = pos.ins().load(I64, MemFlagsData::new(), far, 1);
    pos.ins().return_(&[x]);
    assert!(annotate(&mut f, &[(p, slice_root(false))]).is_err());
    assert_eq!(loads(&f), (2, 0));
    assert_eq!(f.dfg.alias_regions.len(), 0);
}

#[test]
fn heap_tags_keep_all_distinct_exclusions_beyond_the_inline_set() {
    for expected in [9, 3, -1, 0] {
        let (mut f, entry) = function(4);
        let p = f.dfg.block_params(entry)[0];
        let [join, yes, no, a, b, c] = [(); 6].map(|_| f.dfg.make_block());
        for block in [c, b, a, join, yes, no] { f.layout.append_block(block); }
        let lane = f.dfg.append_block_param(join, I64);
        let tag = f.dfg.append_block_param(join, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let zero = pos.ins().iconst(I64, 0);
        let live = pos.ins().iconst(I64, 9);
        pos.ins().brif(p, join, &[p.into(), live.into()], a, &[]);
        for (j, (start, next, k)) in [(a, b, 3), (b, c, -1), (c, join, 3)].into_iter().enumerate() {
            pos.goto_bottom(start);
            let condition = pos.func.dfg.block_params(entry)[j + 1];
            let value = pos.ins().iconst(I64, k);
            let empty: [ir::BlockArg; 2] = [zero.into(), zero.into()];
            let rest = if next == join { &empty[..] } else { &[] };
            pos.ins().brif(condition, join, &[zero.into(), value.into()], next, rest);
        }
        pos.goto_bottom(join);
        let wanted = pos.ins().iconst(I64, expected);
        let selected = pos.ins().icmp(ir::condcodes::IntCC::Equal, tag, wanted);
        pos.ins().brif(selected, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        let value = buffer(&mut pos, lane);
        pos.ins().return_(&[value]);
        pos.goto_bottom(no);
        pos.ins().return_(&[zero]);
        let full = Flow::new(&f);
        let Some(Tagged { tags, .. }) = full.same.lanes.get(&lane) else { panic!() };
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].1.as_slice(), &[-1, 0, 3]);
        assert!(Flow::for_scalars(&f).same.lanes.is_empty());
        assert_eq!(annotate(&mut f, &[(p, root(false))]).is_ok(), expected == 9);
    }
}

#[test]
fn deep_address_and_wide_tagged_join_give_up_without_partial_tags() {
    let (mut f, entry) = function(1);
    let p = f.dfg.block_params(entry)[0];
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let earlier = buffer(&mut pos, p);
    let zero = pos.ins().iconst(I64, 0);
    let mut address = p;
    for _ in 0..MAX_ADDRESS_DEPTH {
        address = pos.ins().iadd(address, zero);
    }
    // The other side has a known base. Hitting the depth limit must not
    // let it win by default.
    let sum = pos.ins().iadd(p, address);
    buffer(&mut pos, sum);
    pos.ins().return_(&[earlier]);
    assert!(annotate(&mut f, &[(p, slice_root(false))]).is_err());
    assert_eq!(loads(&f), (2, 0));
    assert_eq!(f.dfg.alias_regions.len(), 0);

    for (width, keep) in [(8, true), (192, false)] {
        let (mut f, entry) = function(1);
        let p = f.dfg.block_params(entry)[0];
        let join = f.dfg.make_block();
        f.layout.append_block(join);
        for _ in 0..=width { f.dfg.append_block_param(join, I64); }
        let lane = f.dfg.block_params(join)[0];
        let independent = f.dfg.block_params(join)[width];
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let zero = pos.ins().iconst(I64, 0);
        let mut alternative = vec![zero.into(); width];
        alternative.push(p.into());
        pos.ins().brif(p, join, &vec![p.into(); width+1], join, &alternative);
        pos.goto_bottom(join);
        pos.ins().return_(&[lane]);
        let flow = Flow::new(&f);
        assert_eq!(flow.same.lanes.contains_key(&lane), keep);
        assert_eq!(flow.invariant(independent), p);
    }
}
