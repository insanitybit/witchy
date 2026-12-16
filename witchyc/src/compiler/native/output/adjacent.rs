//! Fuse a slice and an immediately following byte at a single producer.
//! Retain both publication points, even when both fit in the window.
use super::*;
use ir::{Inst, Value};

pub(super) struct Write {
    pub(super) slice: Inst,
    byte: Inst,
    arguments: [Value; 4],
}

fn grant_load(f: &Function, value: Value) -> Option<(Inst, Value)> {
    let d = &f.dfg;
    let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(value)) else {
        return None;
    };
    let Data::Load {
        opcode: Op::Load,
        flags,
        arg,
        offset,
    } = d.insts[i]
    else {
        return None;
    };
    (i32::from(offset) == 0
        && d.mem_flags[flags] == MemFlagsData::new()
        && d.value_type(value) == I64)
        .then(|| (i, d.resolve_aliases(arg)))
}

pub(super) fn find(
    f: &Function,
    print: FuncId,
    byte: Inst,
    grant: Value,
    value: Value,
) -> Option<Write> {
    let d = &f.dfg;
    if d.user_stack_map_entries(byte).is_some() {
        return None;
    }
    let mut prev = byte;
    let mut reload = None;
    // Materializing a constant cannot fail. The only other operation
    // permitted is a re-read of the same, already loaded grant. Local
    // output never writes guest memory, calls guest code or suspends.
    for _ in 0..=6 {
        prev = f.layout.prev_inst(prev)?;
        match d.insts[prev] {
            Data::UnaryImm {
                opcode: Op::Iconst, ..
            } => {}
            Data::Load { .. } if reload.is_none() => {
                let (i, address) = grant_load(f, grant)?;
                if i != prev {
                    return None;
                }
                reload = Some(address);
            }
            Data::Call {
                opcode: Op::Call,
                func_ref,
                args,
            } => {
                let ExternalName::User(reference) = d.ext_funcs[func_ref].name else {
                    return None;
                };
                let name = &f.params.user_named_funcs()[reference];
                if name.namespace != 0
                    || FuncId::from_u32(name.index) != print
                    || d.user_stack_map_entries(prev).is_some()
                {
                    return None;
                }
                let &[first, ptr, mode, count] = args.as_slice(&d.value_lists) else {
                    return None;
                };
                let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(mode)) else {
                    return None;
                };
                if !matches!(d.insts[i], Data::UnaryImm { opcode: Op::Iconst, imm } if imm.bits() == 3)
                {
                    return None;
                }
                if let Some(address) = reload {
                    let (load, original) = grant_load(f, first)?;
                    if original != address || f.layout.prev_inst(prev) != Some(load) {
                        return None;
                    }
                } else if d.resolve_aliases(first) != d.resolve_aliases(grant) {
                    return None;
                }
                return Some(Write {
                    slice: prev,
                    byte,
                    arguments: [first, ptr, value, count],
                });
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn emit(f: &mut Function, module: &mut ObjectModule, writes: &[Write]) -> Result<()> {
    if writes.is_empty() {
        return Ok(());
    }
    let mut signature = module.make_signature();
    signature.params.resize(4, ir::AbiParam::new(I64));
    let combined = module
        .declare_function("witchy_print_local_slice_byte", Linkage::Import, &signature)
        .map_err(error)?;
    let target = module.declare_func_in_func(combined, f);
    for write in writes {
        let Data::Call { func_ref, .. } = &mut f.dfg.insts[write.byte] else {
            unreachable!()
        };
        *func_ref = target;
        f.dfg
            .inst_args_mut(write.byte)
            .copy_from_slice(&write.arguments);
        f.layout.remove_inst(write.slice);
    }
    Ok(())
}

impl Write {
    pub(super) fn append(&self, f: &Function) -> Option<Append> {
        let [grant, ptr, byte, count] = self.arguments;
        let prefix = Prefix::new(f, ptr, count)?;
        Some(Append {
            site: self.byte,
            grant,
            byte: Some(byte),
            prefix: Some(prefix),
        })
    }
}
