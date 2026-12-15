//! Lower byte writes to the private producer's existing runtime buffer.
//! Defer until after call and loop optimization so the original call
//! remains a barrier to those passes and serves as the exact slow path.
use super::{Result, error, inline::Candidates};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    entity::EntityRef,
    ir::{
        self, ExternalName, Function, InstBuilder, InstructionData as Data, MemFlagsData,
        Opcode as Op, ValueDef,
        condcodes::IntCC,
        types::{I8, I64},
    },
};
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

mod adjacent;
#[path = "../../../runtime/native/console/window.rs"]
mod window;
use window::Window;

const GROWTH: usize = 24;
const _: () = assert!(core::mem::offset_of!(Window, length) == 0);
const _: () = assert!(core::mem::size_of::<core::sync::atomic::AtomicUsize>() == 8);
const _: () = assert!(core::mem::align_of::<Window>() >= 8);

pub(super) fn lower(
    f: &mut Function,
    module: &mut ObjectModule,
    print: FuncId,
    workers: bool,
    combine: bool,
    budget: &mut usize,
    room: &mut usize,
) -> Result<(usize, usize)> {
    let d = &f.dfg;
    let size = d.num_insts();
    let blocks = d.num_blocks();
    if *room < GROWTH
        || size > 2048
        || blocks > 1024
        || size + blocks > *budget
        || d.ext_funcs.len() > 128
        || !Candidates::calls(f).any(|id| id == print)
    {
        return Ok((0, 0));
    }
    *budget -= size + blocks;
    // A guarded append costs several blocks. Reserve that growth for
    // writes that may repeat. For each destination remember the last
    // layout position branching to it. Only a backwards or self edge
    // can cover a block during the second walk. This is a cost hint,
    // never evidence that a path executes or a grant is valid.
    let mut small = [0u16; 32];
    let mut large;
    let through = if blocks <= small.len() {
        &mut small[..blocks]
    } else {
        large = vec![0u16; blocks];
        &mut large[..]
    };
    for (pos, b) in f.layout.blocks().enumerate() {
        let Some(term) = f.layout.last_inst(b) else {
            continue;
        };
        let branch = &d.insts[term];
        if matches!(branch.opcode(), Op::Jump | Op::Brif) {
            for dest in branch.branch_destination(&d.jump_tables, &d.exception_tables) {
                through[dest.block(&d.value_lists).index()] = (pos + 1) as u16;
            }
        }
    }
    let mut sites = Vec::new();
    let mut combined = Vec::new();
    let mut end = 0;
    'blocks: for (pos, b) in f.layout.blocks().enumerate() {
        end = end.max(through[b.index()]);
        if pos >= usize::from(end) {
            continue;
        }
        for site in f.layout.block_insts(b) {
            let Data::Call {
                opcode: Op::Call,
                func_ref,
                args,
            } = d.insts[site]
            else {
                continue;
            };
            let ExternalName::User(reference) = d.ext_funcs[func_ref].name else {
                continue;
            };
            let name = &f.params.user_named_funcs()[reference];
            if name.namespace != 0 || FuncId::from_u32(name.index) != print {
                continue;
            }
            let &[grant, byte, mode, _] = args.as_slice(&d.value_lists) else {
                continue;
            };
            let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(mode)) else {
                continue;
            };
            if let Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } = d.insts[i]
                && imm.bits() == 0
            {
                if combine && let Some(write) = adjacent::find(f, print, site, grant, byte) {
                    combined.push(write);
                } else if !workers || cfg!(target_arch = "aarch64") {
                    // ARM64 publishes with STLR. Keep the runtime's release
                    // store on x86-64 to avoid a full fence on each byte.
                    sites.push((site, grant, byte));
                    *room -= GROWTH;
                }
                if sites.len() + combined.len() == 4 || *room < GROWTH {
                    break 'blocks;
                }
            }
        }
    }
    adjacent::emit(f, module, &combined)?;
    if sites.is_empty() {
        return Ok((0, combined.len()));
    }
    let state = module
        .declare_data("witchy_output_window", Linkage::Import, true, false)
        .map_err(error)?;
    let symbol = module.declare_data_in_func(state, f);
    for &(site, grant, byte) in &sites {
        emit(f, symbol, site, grant, byte, workers);
    }
    Ok((sites.len(), combined.len()))
}

fn emit(
    f: &mut Function,
    symbol: ir::GlobalValue,
    site: ir::Inst,
    grant: ir::Value,
    byte: ir::Value,
    workers: bool,
) {
    let start = f.layout.inst_block(site).unwrap();
    let next = f.layout.next_inst(site).unwrap();
    let [fast, slow, end] = [(); 3].map(|_| f.dfg.make_block());
    f.layout.split_block(slow, site);
    f.layout.split_block(end, next);
    f.layout.insert_block(fast, slow);
    f.layout.set_cold(slow);
    let mut c = FuncCursor::new(f).at_bottom(start);
    let mem = MemFlagsData::new();
    let base = c.ins().symbol_value(I64, symbol);
    // The sole producer is also the only thread that can reset the
    // length. A worker exiting the process can drain the published
    // prefix. As in console/buffer.rs, the final drain never resets it.
    let at = if workers {
        c.ins().atomic_load(I64, mem, base)
    } else {
        c.ins().load(I64, mem, base, 0)
    };
    // The launcher sets limit to capacity only for coalesced stdout and
    // never changes it after entry. Zero sends every call to the runtime.
    let limit = c.ins().load(
        I64,
        mem.with_readonly(true),
        base,
        core::mem::offset_of!(Window, limit) as i32,
    );
    let stdout = c.ins().icmp_imm_u(IntCC::Equal, grant, 1);
    let byte_bound = match c.func.dfg.value_def(c.func.dfg.resolve_aliases(byte)) {
        ValueDef::Result(i, 0) => match c.func.dfg.insts[i] {
            Data::Unary {
                opcode: Op::Uextend,
                arg,
            } => c.func.dfg.value_type(arg) == I8,
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } => (0..256).contains(&imm.bits()),
            _ => false,
        },
        _ => false,
    };
    let valid = if byte_bound {
        stdout
    } else {
        let fits = c
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, byte, i64::from(u8::MAX));
        c.ins().band(stdout, fits)
    };
    let zero = c.ins().iconst(I64, 0);
    let limit = c.ins().select(valid, limit, zero);
    let ok = c.ins().icmp(IntCC::UnsignedLessThan, at, limit);
    c.ins().brif(ok, fast, &[], slow, &[]);

    c.goto_bottom(fast);
    let dst = c.ins().iadd(base, at);
    let low = c.ins().ireduce(I8, byte);
    c.ins()
        .store(mem, low, dst, core::mem::offset_of!(Window, data) as i32);
    let length = c.ins().iadd_imm_s(at, 1);
    if workers {
        // Publish the initialized byte before an acquire in finish().
        c.ins().atomic_store(mem, length, base);
    } else {
        c.ins().store(mem, length, base, 0);
    }
    c.ins().jump(end, &[]);
    c.goto_bottom(slow);
    c.ins().jump(end, &[]);
}
