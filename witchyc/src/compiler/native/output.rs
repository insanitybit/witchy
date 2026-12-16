//! Lower small writes to the private producer's existing runtime buffer.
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
        types::{I8, I8X16, I16, I32, I64},
    },
};
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;

mod adjacent;
mod prefix;
#[path = "../../../runtime/native/console/window.rs"]
mod window;
use window::Window;

const GROWTH: usize = 24;
const PREFIX_GROWTH: usize = 56;

struct Prefix {
    ptr: ir::Value,
    count: ir::Value,
    size: i32,
}

struct Append {
    site: ir::Inst,
    grant: ir::Value,
    byte: Option<ir::Value>,
    prefix: Option<Prefix>,
}

#[derive(Default)]
pub(super) struct Counts {
    pub singles: usize,
    pub pairs: usize,
    pub copies: usize,
    // A copied pair uses a single output site.
    pub sites: usize,
}

const _: () = assert!(core::mem::offset_of!(Window, length) == 0);
const _: () = assert!(core::mem::size_of::<core::sync::atomic::AtomicUsize>() == 8);
const _: () = assert!(core::mem::align_of::<Window>() >= 8);

pub(super) fn lower(
    f: &mut Function,
    module: &mut ObjectModule,
    print: FuncId,
    workers: bool,
    combine: bool,
    copies: bool,
    budget: &mut usize,
    room: &mut usize,
) -> Result<Counts> {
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
        return Ok(Counts::default());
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
    let inline = !workers || cfg!(target_arch = "aarch64");
    let mut slices = Vec::new();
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
            let &[grant, value, mode, count] = args.as_slice(&d.value_lists) else {
                continue;
            };
            let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(mode)) else {
                continue;
            };
            let Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } = d.insts[i]
            else {
                continue;
            };
            if imm.bits() == 3
                && inline
                && copies
                && slices.len() < 4
                && d.user_stack_map_entries(site).is_none()
                && let Some(prefix) = Prefix::new(f, value, count)
            {
                slices.push(Append {
                    site,
                    grant,
                    byte: None,
                    prefix: Some(prefix),
                });
            } else if imm.bits() == 0 {
                if combine && let Some(write) = adjacent::find(f, print, site, grant, value) {
                    combined.push(write);
                } else if inline {
                    // ARM64 publishes with STLR. Keep the runtime's release
                    // store on x86-64 to avoid a full fence on each byte.
                    sites.push(Append {
                        site,
                        grant,
                        byte: Some(value),
                        prefix: None,
                    });
                    *room -= GROWTH;
                }
                if sites.len() + combined.len() == 4 || *room < GROWTH {
                    break 'blocks;
                }
            }
        }
    }
    let singles = sites.len();
    if copies && inline {
        for write in &combined {
            if *room >= PREFIX_GROWTH
                && let Some(site) = write.append(f)
            {
                sites.push(site);
                *room -= PREFIX_GROWTH;
            }
        }
    }
    // An adjacent pair owns the original slice call, even if its
    // prefix cannot be inlined. Give it priority over standalone copies.
    let mut count = singles + combined.len();
    for slice in slices {
        if count == 4 || *room < PREFIX_GROWTH {
            break;
        }
        if !combined.iter().any(|write| write.slice == slice.site) {
            sites.push(slice);
            count += 1;
            *room -= PREFIX_GROWTH;
        }
    }
    let counts = Counts {
        singles,
        pairs: combined.len(),
        copies: sites.len() - singles,
        sites: count,
    };
    adjacent::emit(f, module, &combined)?;
    if sites.is_empty() {
        return Ok(counts);
    }
    let state = module
        .declare_data("witchy_output_window", Linkage::Import, true, false)
        .map_err(error)?;
    let symbol = module.declare_data_in_func(state, f);
    for site in sites {
        emit(f, symbol, site, workers);
    }
    Ok(counts)
}

fn emit(
    f: &mut Function,
    symbol: ir::GlobalValue,
    Append {
        site,
        grant,
        byte,
        prefix,
    }: Append,
    workers: bool,
) {
    debug_assert!(byte.is_some() || prefix.is_some());
    let before = f.dfg.num_insts();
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
    let valid = if let Some(byte) = byte
        && !byte_bound(c.func, byte)
    {
        let fits = c
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, byte, i64::from(u8::MAX));
        c.ins().band(stdout, fits)
    } else {
        stdout
    };
    let (valid, last) = if let Some(p) = &prefix {
        let exact = c.ins().icmp_imm_s(IntCC::Equal, p.count, i64::from(p.size));
        let nonnull = c.ins().icmp_imm_s(IntCC::NotEqual, p.ptr, 0);
        let slice = c.ins().band(exact, nonnull);
        // 'at' is a published window length, always at most CAPACITY.
        (
            c.ins().band(valid, slice),
            c.ins().iadd_imm_s(at, i64::from(p.size)),
        )
    } else {
        (valid, at)
    };
    let zero = c.ins().iconst(I64, 0);
    let limit = c.ins().select(valid, limit, zero);
    // A stand-alone slice can fill the buffer exactly. If a byte
    // follows there must also be space for that byte.
    let fits = if byte.is_some() {
        IntCC::UnsignedLessThan
    } else {
        IntCC::UnsignedLessThanOrEqual
    };
    let ok = c.ins().icmp(fits, last, limit);
    c.ins().brif(ok, fast, &[], slow, &[]);

    c.goto_bottom(fast);

    if let Some(p) = &prefix {
        let first = c.ins().iadd(base, at);
        p.copy(&mut c, first);
        // A worker's final drain can observe the slice on its own.
        publish(&mut c, base, last, workers);
    }
    if let Some(byte) = byte {
        let dst = c.ins().iadd(base, last);
        let low = c.ins().ireduce(I8, byte);
        c.ins()
            .store(mem, low, dst, core::mem::offset_of!(Window, data) as i32);
        let length = c.ins().iadd_imm_s(last, 1);
        publish(&mut c, base, length, workers);
    }
    c.ins().jump(end, &[]);
    c.goto_bottom(slow);
    c.ins().jump(end, &[]);
    debug_assert!(
        f.dfg.num_insts() - before
            <= if prefix.is_some() {
                PREFIX_GROWTH
            } else {
                GROWTH
            }
    );
}

fn publish(c: &mut FuncCursor, base: ir::Value, length: ir::Value, workers: bool) {
    let mem = MemFlagsData::new();
    if workers {
        c.ins().atomic_store(mem, length, base);
    } else {
        c.ins().store(mem, length, base, 0);
    }
}

fn byte_bound(f: &Function, byte: ir::Value) -> bool {
    match f.dfg.value_def(f.dfg.resolve_aliases(byte)) {
        ValueDef::Result(i, 0) => match f.dfg.insts[i] {
            Data::Unary {
                opcode: Op::Uextend,
                arg,
            } => f.dfg.value_type(arg) == I8,
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } => (0..256).contains(&imm.bits()),
            _ => false,
        },
        _ => false,
    }
}
