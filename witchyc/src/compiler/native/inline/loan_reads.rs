//! Keep a private stack word in SSA while a callee reads it. Normally the
//! stores and the borrow remain. For a private reader whose callers
//! are all still pending, we can also pass the word directly. Recheck the
//! emitted uses after inlining, including every forwarded block column.
use super::super::{Function as Abi, alias::{Flow, Root}, demand::Input, regions::Regions};
use crate::compiler::{
    logical_body::{Pointee, Ty},
    scalar::Scalar,
};
use cranelift_codegen::ir::{
    ExternalName, Function, Inst, InstructionData as Data, MemFlagsData, Opcode as Op, Value,
    ValueDef, types::I64,
};
use cranelift_module::FuncId;
use std::collections::{BTreeMap, BTreeSet};

// A direct call must name an initialized word of a local or a live
// loan. Named fields use constant projections. Never follow a raw
// address, an index with effects, or an arbitrary computed expression.
// Keep this separate from Readers, which describes physical ABI columns.
pub(in crate::compiler::native) struct Site {
    callers: Vec<usize>,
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
            callers: Vec::new(),
            slot: u8::try_from(slot).ok()?,
            valid: true,
        })
    }

    pub(in crate::compiler::native) fn call(
        &mut self,
        caller: usize,
        args: &[crate::compiler::logical_body::Expr],
    ) {
        use crate::compiler::{logical_body::Value::Address, logical_place::Projection};
        if !self.valid {
            return;
        }
        self.valid = args.get(usize::from(self.slot)).is_some_and(|a| {
            matches!(&a.kind, Address(p) if (!p.pointer || !p.mutable)
                && matches!(p.ty, Ty::Unsigned(Scalar::U64) | Ty::I64)
                && p.projections.len() <= 8
                && p.projections.iter().all(|q| matches!(q, Projection::Field { .. })))
        });
        // Source bodies are visited in order. Bound the fan-in per site
        // and invalidate every caller if even one argument is unsuitable.
        if self.valid && self.callers.last() != Some(&caller) {
            if self.callers.len() == 8 {
                self.valid = false;
            } else {
                self.callers.push(caller);
            }
        }
    }

    pub(in crate::compiler::native) fn pending(&self, callee: usize, functions: &[Abi]) -> Option<&[usize]> {
        (self.valid && !self.callers.is_empty() && self.callers.iter().all(|&i|
            i != callee && functions[i].passing == Passing::Pending
        )).then_some(&self.callers)
    }
}

// Reverse discovery often puts a shared reader after a second caller.
// Delay that caller just past the reader, without moving the reader
// ahead of its own dependencies. Scheduling is only a hint. Cycles or
// any early caller still fail pending() when the ABI is chosen.
pub(in crate::compiler::native) fn order<T>(
    rest: &mut [(usize, T)],
    sites: &BTreeMap<usize, Site>,
    functions: &[Abi],
) {
    if rest.len() > 512 {
        return;
    }
    let mut delays = BTreeMap::new();
    for (&target, site) in sites {
        if site.callers.len() < 2 || site.pending(target, functions).is_none()
            || rest.binary_search_by_key(&target, |r| r.0).is_err()
        {
            continue;
        }
        for &caller in &site.callers {
            if caller > target {
                delays.entry(caller).or_insert(target);
            }
        }
    }
    if !delays.is_empty() {
        rest.sort_by_key(|&(i, _)| delays.get(&i).map_or((i, true), |&at| (at, false)));
    }
}

// A callee can publish a word ABI only before any caller is lowered.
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
    // Certified at the final word-ABI rewrite, after templates have
    // been excluded. No writes observable outside the callee frame.
    local_writes: BTreeSet<FuncId>,
    forward: bool,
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
            Input::Fields(_) | Input::Address => return 0,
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
    inspect(f, flow, allowed, None, None)
}

struct Stability<'a> {
    readers: &'a Readers,
    regions: &'a Regions,
    roots: &'a [(Value, Root)],
    local: bool,
}

impl Stability<'_> {
    // The key is an initialized shared word. An ordinary store may
    // touch this frame or a distinct, exclusive plain loan. Only the
    // former can certify a read-only summary for the caller.
    fn preserves_word(&mut self, f: &Function, flow: &Flow, i: Inst) -> bool {
        if self.regions.read_only_call(f, i) {
            return true;
        }
        if !self.readers.forward {
            return false;
        }
        let d = &f.dfg;
        if let Data::Call { opcode: Op::Call, func_ref, .. } = d.insts[i]
            && let ExternalName::User(name) = d.ext_funcs[func_ref].name
        {
            let target = &f.params.user_named_funcs()[name];
            return target.namespace == 0
                && self.readers.local_writes.contains(&FuncId::from_u32(target.index));
        }
        let Data::Store { opcode: Op::Store, args: [v, ptr], offset, flags } = d.insts[i] else {
            return false;
        };
        if d.mem_flags[flags].with_alias_region(None) != MemFlagsData::new() {
            return false;
        }
        let fits = |base: i64, size: u32| {
            base.checked_add(i64::from(i32::from(offset)))
                .and_then(|n| u32::try_from(n).ok())
                .and_then(|at| at.checked_add(d.value_type(v).bytes()))
                .is_some_and(|end| end <= size)
        };
        if let Some((slot, base)) = super::field_address(d, ptr, true) {
            let data = &f.sized_stack_slots[slot];
            return data.key.is_none() && fits(base, data.size);
        }
        self.local = false;
        let Some((bit, base)) = super::super::regions::plain_place(f, Some(flow), self.roots, ptr, true) else {
            return false;
        };
        let entry = f.layout.entry_block().unwrap();
        let root = d.block_params(entry)[bit.trailing_zeros() as usize];
        self.roots.iter().any(|(p, info)| *p == root && fits(base, info.bytes))
    }
}

// Ask for the actual loads only for a single column about to be
// promoted. In that case recheck the stability of every access.
fn inspect(
    f: &Function,
    flow: &Flow,
    mut allowed: u16,
    mut loads: Option<&mut Vec<(Inst, Value)>>,
    mut stability: Option<&mut Stability>,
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
            if loads.is_some() && super::super::regions::clobber(d.insts[i].opcode())
                && !stability.as_deref_mut().is_some_and(|facts| facts.preserves_word(f, flow, i))
            {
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
    pub(in crate::compiler::native) fn new(remaining: usize, forward: bool) -> Self {
        Self {
            remaining,
            forward,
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
    // Recheck every use in the actual emitted body. A callee already
    // taking a word lowers forwarding to a load here, one link at a time.
    // An unresolved call, pointer escape or ambiguous write ends the chain.
    // Task entry points and address-based inliner templates stay unchanged.
    pub(in crate::compiler::native) fn pass_word(
        &mut self,
        f: &mut Function,
        abi: &Abi,
        slot: usize,
        candidates: &super::Candidates,
        regions: &Regions,
        roots: &[(Value, Root)],
    ) -> Result<usize, &'static str> {
        let n = f.dfg.num_insts();
        if n > self.remaining.min(if self.forward { 512 } else { 256 }) {
            return Err("budget");
        }
        if candidates.bodies.contains_key(&abi.id) || candidates.paths.contains_key(&abi.id) {
            return Err("template");
        }
        if abi.inputs[slot] != Input::All {
            return Err("demand");
        }
        // parameters() already checked that every surviving input uses
        // exactly one lane and that there is no implicit result pointer.
        let column = abi.inputs[..slot]
            .iter()
            .filter(|&&p| p == Input::All)
            .count();
        if self.words.get(&abi.id).ok_or("not-reader")? & (1 << column) == 0 {
            return Err("not-reader");
        }
        self.remaining -= n;
        let flow = Flow::with_joins(f, true);
        let mut loads = Vec::new();
        let mut stability = Stability { readers: self, regions, roots, local: true };
        if inspect(f, &flow, 1 << column, Some(&mut loads), Some(&mut stability)) == 0 {
            return Err("unstable");
        }
        if stability.local && self.forward {
            self.local_writes.insert(abi.id);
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
        Ok(count)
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
        super::literals::promote_selected(f, 64, super::Fields::Typed, Some(self), sites)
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
                inspect(&f, &flow, 1, Some(&mut loads), None),
                u16::from(direct),
                "{usage}"
            );
            if usage == "other-store" {
                // The pointer must be a distinct, exclusive plain loan
                // with enough bytes for the full store.
                for (forward, mutable, bytes, owners, ok) in [
                    (false, true, 8, false, false),
                    (true, false, 8, false, false),
                    (true, true, 7, false, false),
                    (true, true, 8, true, false),
                    (true, true, 8, false, true),
                ] {
                    let roots = [(other, Root {
                        bytes, mutable,
                        owners: if owners { BTreeSet::from([0]) } else { BTreeSet::new() },
                    })];
                    let readers = Readers::new(512, forward);
                    let mut facts = Stability {
                        readers: &readers,
                        regions: &Regions::default(),
                        roots: &roots,
                        local: true,
                    };
                    assert_eq!(inspect(&f, &flow, 1, Some(&mut Vec::new()), Some(&mut facts)), u16::from(ok));
                    assert!(!ok || !facts.local);
                }
            }
            if direct {
                assert_eq!(loads.len(), 1);
                assert_eq!(loads[0].1, ptr);
            }
        }
    }
}
