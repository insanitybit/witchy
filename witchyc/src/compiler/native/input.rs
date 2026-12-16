//! A private, byte-only input stream may keep its entire read-ahead
//! cursor in the generated program. Every reader, inlined or otherwise,
//! must resolve to this same object. Mixed reads retain the runtime cursor.
use super::{Result, error, inline::Candidates};
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, MemFlagsData,
    condcodes::IntCC,
    types::{I8, I64},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

mod runs;
pub(super) use runs::{copy_runs, filtered};

const SIZE: usize = 8192;
const AT: i32 = 0;
const END: i32 = 8;
const BYTES: i32 = 16;

#[derive(Clone, Copy)]
pub(super) enum Input {
    Shared,
    Local,
    Buffered(FuncId, DataId),
}

pub(super) fn reader(module: &mut ObjectModule, candidates: &mut Candidates) -> Result<Input> {
    // Match the byte reader's read-ahead exactly. A refill performs only
    // one successful read, even when a pipe supplies a short prefix.
    let state = module.declare_anonymous_data(true, false).map_err(error)?;
    let mut data = DataDescription::new();
    data.set_align(8);
    data.define_zeroinit(BYTES as usize + SIZE);
    module.define_data(state, &data).map_err(error)?;

    let mut signature = module.make_signature();
    signature.params.push(AbiParam::new(I64));
    signature.returns.push(AbiParam::new(I64));
    let id = module
        .declare_anonymous_function(&signature)
        .map_err(error)?;
    let mut ctx = module.make_context();
    ctx.func.signature = signature.clone();
    signature.params.resize(3, AbiParam::new(I64));
    let bulk = module
        .declare_function("witchy_read_input_bulk", Linkage::Import, &signature)
        .map_err(error)?;
    let read = module.declare_func_in_func(bulk, &mut ctx.func);
    let buffer = module.declare_data_in_func(state, &mut ctx.func);
    let mut builder = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut builder);
    let [entry, take, refill, eof] = [(); 4].map(|_| b.create_block());
    let grant = b.append_block_param(entry, I64);
    let index = b.append_block_param(take, I64);
    b.set_cold_block(refill);
    b.set_cold_block(eof);
    b.switch_to_block(entry);
    let mem = MemFlagsData::new();
    let base = b.ins().symbol_value(I64, buffer);
    let at = b.ins().load(I64, mem, base, AT);
    let end = b.ins().load(I64, mem, base, END);
    // Make an invalid grant expose an empty range. The refill then
    // checks the grant. Keep the branch on a single unsigned comparison.
    let zero = b.ins().iconst(I64, 0);
    let granted = b.ins().icmp_imm_u(IntCC::Equal, grant, 8);
    let limit = b.ins().select(granted, end, zero);
    let ready = b.ins().icmp(IntCC::UnsignedLessThan, at, limit);
    b.ins().brif(ready, take, &[at.into()], refill, &[]);

    // The only bound producer is the runtime's checked bulk read into
    // exactly SIZE bytes. Each path to take establishes index < end.
    b.switch_to_block(take);
    let address = b.ins().iadd(base, index);
    let byte = b.ins().load(I8, mem, address, BYTES);
    let next = b.ins().iadd_imm_s(index, 1);
    b.ins().store(mem, next, base, AT);
    let value = b.ins().uextend(I64, byte);
    b.ins().return_(&[value]);

    b.switch_to_block(refill);
    let bytes = b.ins().iadd_imm_s(base, i64::from(BYTES));
    let size = b.ins().iconst(I64, SIZE as i64);
    // An invalid grant always reaches the runtime check before consuming
    // input. No guest code runs between a refill and the cursor update.
    let call = b.ins().call(read, &[grant, bytes, size]);
    let count = b.inst_results(call)[0];
    b.ins().store(mem, count, base, END);
    b.ins().brif(count, take, &[zero.into()], eof, &[]);

    b.switch_to_block(eof);
    let sentinel = b.ins().iconst(I64, 256);
    b.ins().return_(&[sentinel]);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    candidates.input_reader(id, &ctx.func);
    module.define_function(id, &mut ctx).map_err(error)?;
    Ok(Input::Buffered(id, state))
}
