//! Regression coverage for loop tracking in the vendored Cranelift mid-end.
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::{
    AbiParam, Function, InstBuilder, MemFlagsData, Opcode,
    types::{F64, I64},
};
use cranelift_codegen::{Context, settings, settings::Configurable};

#[test]
fn visiting_loop_exits_first_preserves_nested_hoist_points() {
    let mut f = Function::new();
    f.signature.params.resize(2, AbiParam::new(I64));
    let [entry, outer, prepare, inner, body, advance, done] = std::array::from_fn(|_| {
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        block
    });
    let ptr = f.dfg.append_block_param(entry, I64);
    let n = f.dfg.append_block_param(entry, I64);
    let i = f.dfg.append_block_param(outer, I64);
    let j = f.dfg.append_block_param(inner, I64);

    // The dominator walk visits done before prepare and advance before body.
    // Both computations are used only in body, but depend on different loops.
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let scale = pos.ins().fcvt_from_uint(F64, n);
    pos.ins().jump(outer, &[n.into()]);
    pos.goto_bottom(outer);
    pos.ins().brif(i, prepare, &[], done, &[]);
    pos.goto_bottom(prepare);
    let value = pos.ins().fcvt_from_uint(F64, i);
    let ratio = pos.ins().fdiv(value, scale);
    pos.ins().jump(inner, &[n.into()]);
    pos.goto_bottom(inner);
    pos.ins().brif(j, body, &[], advance, &[]);
    pos.goto_bottom(body);
    pos.ins().store(MemFlagsData::new(), ratio, ptr, 0);
    let next = pos.ins().iadd_imm_s(j, -1);
    pos.ins().jump(inner, &[next.into()]);
    pos.goto_bottom(advance);
    let next = pos.ins().iadd_imm_s(i, -1);
    pos.ins().jump(outer, &[next.into()]);
    pos.goto_bottom(done);
    pos.ins().return_(&[]);

    let mut flags = settings::builder();
    flags.set("opt_level", "speed").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    let mut context = Context::for_function(f);
    context.optimize(&*isa, &mut Default::default()).unwrap();
    let f = &context.func;
    cranelift_codegen::verify_function(f, isa.flags()).unwrap();
    let locations = |opcode| {
        f.layout
            .blocks()
            .flat_map(|block| {
                f.layout
                    .block_insts(block)
                    .filter(move |&inst| f.dfg.insts[inst].opcode() == opcode)
                    .map(move |_| block)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(locations(Opcode::Fdiv), [prepare]);
    assert_eq!(locations(Opcode::FcvtFromUint), [entry, prepare]);
}
