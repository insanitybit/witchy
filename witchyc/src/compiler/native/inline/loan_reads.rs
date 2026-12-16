//! Keep a private stack word in SSA while a callee reads it. Normally the
//! stores and the borrow remain. For an isolated private reader whose sole
//! caller is still pending, we can also pass the word directly. Recheck the
//! emitted uses after inlining, including every forwarded block column.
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

// A source slot at every direct call must be an initialized plain local.
// Keep this separate from Readers, which describes physical ABI columns.
pub(in crate::compiler::native) struct Site {
    pub caller: Option<usize>,
    pub slot: u8,
    valid: bool,
}

impl Site {
    pub(in crate::compiler::native) fn new(ty: Ty, slot: usize) -> Option<Self> {
        matches!(
            ty,
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Unsigned(Scalar::U64) | Pointee::I64,
            }
        )
        .then_some(Self {
            caller: None,
            slot: u8::try_from(slot).ok()?,
            valid: true,
        })
    }

    pub(in crate::compiler::native) fn call(
        &mut self,
        caller: usize,
        args: &[crate::compiler::logical_body::Expr],
    ) {
        use crate::compiler::logical_body::Value::Address;
        if !self.valid {
            return;
        }
        self.valid = self.caller.is_none_or(|prev| prev == caller)
            && args.get(usize::from(self.slot)).is_some_and(|a| {
                matches!(&a.kind,
                Address(p) if !p.pointer && p.projections.is_empty()
                    && matches!(p.root_ty, Ty::Unsigned(Scalar::U64) | Ty::I64))
            });
        self.caller = self.valid.then_some(caller);
    }
}

// A callee can publish a word ABI only before its sole caller is lowered.
// A previous caller, a cycle or an unused routine keeps the address ABI.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::compiler::native) enum Passing {
    Pending,
    Address,
    Word(u8),
}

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

fn checked(f: &Function, flow: &Flow, allowed: u16) -> u16 {
    inspect(f, flow, allowed, None)
}

// Ask for the actual loads only for a single column about to be
// promoted. That case also requires a body with no other writer.
fn inspect(
    f: &Function,
    flow: &Flow,
    mut allowed: u16,
    mut loads: Option<&mut Vec<(Inst, Value)>>,
) -> u16 {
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
            if loads.is_some() && super::super::regions::clobber(d.insts[i].opcode()) {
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
                    && (d.mem_flags[flags] == MemFlagsData::new()
                        || loads.is_some()
                            && d.mem_flags[flags].with_alias_region(None)
                                == MemFlagsData::new()) =>
                {
                    let bit = origin(arg);
                    read |= bit;
                    if allowed & bit != 0
                        && let Some(list) = &mut loads
                    {
                        list.push((i, arg));
                    }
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

    // At the end of optimization the stored reader proof is only a filter.
    // Recheck every use in the actual emitted body. Reject any possible
    // writer or call and any use of the argument besides a plain word load.
    // Task entry points and address-based inliner templates stay unchanged.
    pub(in crate::compiler::native) fn pass_word(
        &mut self,
        f: &mut Function,
        abi: &Abi,
        slot: usize,
        candidates: &super::Candidates,
    ) -> Option<usize> {
        let n = f.dfg.num_insts();
        if n > self.remaining.min(256)
            || candidates.bodies.contains_key(&abi.id)
            || candidates.paths.contains_key(&abi.id)
            || abi.inputs[slot] != Input::All
        {
            return None;
        }
        // parameters() already checked that every surviving input uses
        // exactly one lane and that there is no implicit result pointer.
        let column = abi.inputs[..slot]
            .iter()
            .filter(|&&p| p == Input::All)
            .count();
        if self.words.get(&abi.id)? & (1 << column) == 0 {
            return None;
        }
        self.remaining -= n;
        let flow = Flow::with_joins(f, true);
        let mut loads = Vec::new();
        if inspect(f, &flow, 1 << column, Some(&mut loads)) == 0 {
            return None;
        }
        let count = loads.len();
        for (i, arg) in loads {
            let old = f.dfg.first_result(i);
            f.dfg.clear_results(i);
            f.dfg.change_to_alias(old, arg);
            f.layout.remove_inst(i);
        }
        // The caller now passes data instead of storage in this column.
        *self.words.get_mut(&abi.id).unwrap() &= !(1 << column);
        Some(count)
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
            "read",
            "join",
            "mixed",
            "return",
            "write",
            "narrow",
            "offset",
            "other-store",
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
                "other-store" => {
                    pos.ins().store(flags, value, other, 0);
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
            let flow = Flow::with_joins(&f, true);
            let mask = checked(&f, &flow, 3);
            let direct = matches!(usage, "read" | "join");
            assert_eq!(mask, u16::from(direct || usage == "other-store"), "{usage}");
            let mut loads = Vec::new();
            assert_eq!(
                inspect(&f, &flow, 1, Some(&mut loads)),
                u16::from(direct),
                "{usage}"
            );
            if direct {
                assert_eq!(loads.len(), 1);
                assert_eq!(loads[0].1, ptr);
            }
        }
    }
}
