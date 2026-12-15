//! A private stack word can remain in SSA while a callee observes its
//! storage. Keep the stores and the borrow itself. Check the callee's
//! actual uses after inlining, including every forwarded block column.
use super::super::{Function as Abi, alias::Flow, demand::Input};
use crate::compiler::{
    logical_body::{Pointee, Ty},
    scalar::Scalar,
};
use cranelift_codegen::ir::{
    ExternalName, Function, Inst, InstructionData as Data, MemFlagsData, Opcode as Op, Value,
    ValueDef, types::I64,
};
use cranelift_module::FuncId;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::compiler::native) struct Readers {
    words: BTreeMap<FuncId, u16>,
    pub(in crate::compiler::native) remaining: usize,
}

// Only one physical argument per retained source value. Decline hidden
// carriers, result pointers, task adapters and aggregate projections.
fn parameters(abi: &Abi, types: &[Ty]) -> u16 {
    if abi.indirect_result() || types.len() != abi.inputs.len() || types.len() > 16 {
        return 0;
    }
    let (mut mask, mut index) = (0, 0);
    for (ty, input) in types.iter().zip(&abi.inputs) {
        match input {
            Input::Omit | Input::Constant(_) => continue,
            Input::Fields(_) => return 0,
            Input::All => {}
        }
        match ty {
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Unsigned(Scalar::U64) | Pointee::I64,
            } => mask |= 1 << index,
            Ty::Unsigned(_)
            | Ty::I64
            | Ty::Bool
            | Ty::Borrow {
                pointee: Pointee::Aggregate(_) | Pointee::Unsigned(_) | Pointee::I64,
                ..
            } => {}
            _ => return 0,
        }
        index += 1;
    }
    if abi.signature.params.len() == index {
        mask
    } else {
        0
    }
}

fn checked(f: &Function, flow: &Flow, mut allowed: u16) -> u16 {
    let d = &f.dfg;
    let entry = f.layout.entry_block().unwrap();
    let origin = |v: Value| match d.value_def(flow.resolved(f, v)) {
        ValueDef::Param(b, k) if b == entry && k < 16 => 1u16 << k,
        _ => 0,
    };
    let mut read = 0;
    for b in f.layout.blocks() {
        for i in f.layout.block_insts(b) {
            if allowed == 0 || d.user_stack_map_entries(i).is_some() {
                return 0;
            }
            match d.insts[i] {
                Data::Load {
                    opcode: Op::Load,
                    arg,
                    offset,
                    flags,
                } if i32::from(offset) == 0
                    && d.value_type(d.first_result(i)) == I64
                    && d.mem_flags[flags] == MemFlagsData::new() =>
                {
                    read |= origin(arg);
                }
                Data::Jump { .. } | Data::Brif { .. } => {
                    if let Data::Brif { arg, .. } = d.insts[i] {
                        allowed &= !origin(arg);
                    }
                    for edge in d.insts[i].branch_destination(&d.jump_tables, &d.exception_tables) {
                        let params = d.block_params(edge.block(&d.value_lists));
                        for (param, arg) in params.iter().zip(edge.args(&d.value_lists)) {
                            let Some(v) = arg.as_value() else { return 0 };
                            let bit = origin(v);
                            if bit != 0 && origin(*param) != bit {
                                allowed &= !bit;
                            }
                        }
                    }
                }
                // Reject all other uses, including a returned address,
                // arithmetic on the pointer or forwarding it to a call.
                _ => {
                    for v in d.inst_values(i) {
                        allowed &= !origin(v);
                    }
                }
            }
        }
    }
    allowed & read
}

impl Readers {
    pub(in crate::compiler::native) fn new(remaining: usize) -> Self {
        Self {
            remaining,
            ..Self::default()
        }
    }

    pub(in crate::compiler::native) fn observe(
        &mut self,
        f: &Function,
        flow: &Flow,
        abi: &Abi,
        types: &[Ty],
    ) {
        let n = f.dfg.num_insts();
        if n > self.remaining || n > 512 || self.words.len() == 128 {
            return;
        }
        let candidates = parameters(abi, types);
        if candidates == 0 {
            return;
        }
        self.remaining -= n;
        let mask = checked(f, flow, candidates);
        if mask != 0 {
            self.words.insert(abi.id, mask);
        }
    }

    fn mask(&self, f: &Function, name: &ExternalName) -> u16 {
        let ExternalName::User(name) = name else {
            return 0;
        };
        let name = &f.params.user_named_funcs()[*name];
        if name.namespace != 0 {
            return 0;
        }
        self.words
            .get(&FuncId::from_u32(name.index))
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn observes(&self, f: &Function, i: Inst, column: usize) -> bool {
        let Data::Call {
            opcode: Op::Call,
            func_ref,
            ..
        } = f.dfg.insts[i]
        else {
            return false;
        };
        column < 16 && self.mask(f, &f.dfg.ext_funcs[func_ref].name) & (1 << column) != 0
    }

    pub(in crate::compiler::native) fn carry(
        &mut self,
        f: &mut Function,
        sites: Option<&mut String>,
    ) -> usize {
        let n = f.dfg.num_insts();
        if self.words.is_empty()
            || n > self.remaining
            || n > 512
            || f.dfg.ext_funcs.is_empty()
            || f.dfg.ext_funcs.len() > 128
            || f.sized_stack_slots.len() > 16
            || !f
                .sized_stack_slots
                .values()
                .any(|s| s.size == 8 && s.key.is_none())
            || !f
                .dfg
                .ext_funcs
                .values()
                .any(|callee| self.mask(f, &callee.name) != 0)
        {
            return 0;
        }
        self.remaining -= n;
        super::literals::promote_selected(f, 64, true, false, false, Some(self), sites)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use cranelift_codegen::ir::{AbiParam, InstBuilder, types::I32};

    #[test]
    fn only_non_escaping_reads_of_a_single_origin_qualify() {
        for usage in [
            "read", "join", "mixed", "return", "write", "narrow", "offset",
        ] {
            let mut f = Function::new();
            f.signature.params.resize(3, AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let arg = f.dfg.append_block_param(entry, I64);
            let other = f.dfg.append_block_param(entry, I64);
            let condition = f.dfg.append_block_param(entry, I64);
            let dest = if matches!(usage, "join" | "mixed") {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                let param = f.dfg.append_block_param(block, I64);
                let alt = if usage == "mixed" { other } else { arg };
                FuncCursor::new(&mut f).at_bottom(entry).ins().brif(
                    condition,
                    block,
                    &[arg.into()],
                    block,
                    &[alt.into()],
                );
                (block, param)
            } else {
                (entry, arg)
            };
            let (block, ptr) = dest;
            let mut pos = FuncCursor::new(&mut f).at_bottom(block);
            let flags = MemFlagsData::new();
            let value = pos.ins().load(I64, flags, ptr, 0);
            let result = match usage {
                "return" => ptr,
                "write" => {
                    pos.ins().store(flags, other, ptr, 0);
                    value
                }
                "narrow" => {
                    pos.ins().load(I32, flags, ptr, 0);
                    value
                }
                "offset" => pos.ins().load(I64, flags, ptr, 8),
                _ => value,
            };
            pos.ins().return_(&[result]);
            let mask = checked(&f, &Flow::new(&f), 3);
            assert_eq!(mask, u16::from(matches!(usage, "read" | "join")), "{usage}");
        }
    }
}
