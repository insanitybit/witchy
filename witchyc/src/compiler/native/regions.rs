//! Memory effects for post-inline private functions. Summaries are relative
//! to physical entry arguments (including any hidden result pointer).
//! They answer only the clobber question. A transparent call may still
//! trap or diverge, and is never moved or discarded here.
use super::alias::{Flow, Root};
use cranelift_codegen::ir::{
    ExternalName, Function, Inst, InstructionData as Data, Opcode as Op, Value, ValueDef,
};
use cranelift_module::FuncId;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Regions {
    writes: BTreeMap<FuncId, u64>,
    remaining: usize,
}

#[derive(Default)]
pub(super) struct Counts {
    pub visits: usize,
    pub reused: usize,
    pub barriers: usize,
}

// Only a direct borrow of plain storage and constant field offsets.
// Do not follow pointers loaded from an owner or infer provenance from
// a numeric value. The loan rule separates each mutable root from all
// other admitted roots throughout the call.
fn place(
    f: &Function,
    flow: &Flow,
    roots: &[(Value, Root)],
    addr: Value,
    write: bool,
) -> Option<(u64, i64)> {
    let d = &f.dfg;
    let mut delta = 0;
    let mut base = flow.invariant(d.resolve_aliases(addr));
    if let ValueDef::Result(i, 0) = d.value_def(base)
        && let Data::Binary {
            opcode: Op::Iadd,
            args: [ptr, offset],
        } = d.insts[i]
    {
        let ValueDef::Result(def, 0) = d.value_def(d.resolve_aliases(offset)) else {
            return None;
        };
        let Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } = d.insts[def]
        else {
            return None;
        };
        delta = imm.bits();
        base = flow.invariant(d.resolve_aliases(ptr));
    }
    let ValueDef::Param(block, index) = d.value_def(base) else {
        return None;
    };
    if Some(block) != f.layout.entry_block() || index >= 64 {
        return None;
    }
    let (_, r) = roots.iter().find(|(v, _)| *v == base)?;
    (r.owners.is_empty() && (!write || r.mutable)).then_some((1 << index, delta))
}

impl Regions {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            remaining: if enabled { 1 << 20 } else { 0 },
            ..Self::default()
        }
    }

    fn effects(
        &self,
        f: &Function,
        flow: &Flow,
        roots: &[(Value, Root)],
        inst: Inst,
    ) -> Option<u64> {
        let d = &f.dfg;
        let op = d.insts[inst].opcode();
        match &d.insts[inst] {
            Data::Call { func_ref, args, .. } => {
                let ExternalName::User(name) = d.ext_funcs[*func_ref].name else {
                    return None;
                };
                let name = &f.params.user_named_funcs()[name];
                if name.namespace != 0 {
                    return None;
                }
                let mut writes = *self.writes.get(&FuncId::from_u32(name.index))?;
                let mut mapped = 0;
                while writes != 0 {
                    let i = writes.trailing_zeros() as usize;
                    let arg = *args.as_slice(&d.value_lists).get(i)?;
                    mapped |= place(f, flow, roots, arg, true)?.0;
                    writes &= writes - 1;
                }
                Some(mapped)
            }
            Data::Store {
                opcode: Op::Store,
                args,
                ..
            } => Some(place(f, flow, roots, args[1], true)?.0),
            _ if op.can_store()
                || op.is_call()
                || matches!(op, Op::Fence | Op::AtomicLoad | Op::StackSwitch) =>
            {
                None
            }
            _ => Some(0),
        }
    }

    pub(super) fn run(
        &mut self,
        id: FuncId,
        f: &mut Function,
        flow: &Flow,
        roots: &[(Value, Root)],
        stats: &mut Counts,
    ) -> &'static str {
        let n = f.dfg.num_insts();
        if n > self.remaining || n > 4096 || roots.len() > 16 {
            return "budget";
        }
        self.remaining -= n;
        // Without any eligible local roots the only possible benefit is
        // a read-only summary for callers. A barrier rules that out too.
        let local = roots.iter().any(|(_, root)| root.owners.is_empty());
        let mut writes = Some(0);
        let mut edits = Vec::new();
        for block in f.layout.blocks() {
            let mut available = Vec::new();
            for inst in f.layout.block_insts(block) {
                stats.visits += 1;
                let d = &f.dfg;
                if let Data::Load {
                    opcode: Op::Load,
                    arg,
                    offset,
                    flags,
                } = d.insts[inst]
                {
                    if local && let Some((region, delta)) = place(f, flow, roots, arg, false) {
                        let key = (
                            region,
                            delta,
                            offset,
                            flags,
                            d.value_type(d.first_result(inst)),
                        );
                        if let Some(&(_, _, old)) = available.iter().find(|(_, k, _)| *k == key) {
                            edits.push((inst, old));
                        } else if available.len() < 8 {
                            available.push((region, key, inst));
                        }
                    }
                    continue;
                }
                match self.effects(f, flow, roots, inst) {
                    Some(mask) => {
                        if mask != 0 {
                            available.retain(|(region, _, _)| region & mask == 0);
                            if let Some(bits) = &mut writes {
                                *bits |= mask
                            }
                        }
                    }
                    None => {
                        stats.barriers += 1;
                        if !local {
                            return "barrier";
                        }
                        available.clear();
                        writes = None;
                    }
                }
            }
        }
        if let Some(mask) = writes {
            self.writes.insert(id, mask);
        }
        stats.reused = edits.len();
        for (inst, old) in edits {
            f.dfg.replace_with_aliases(inst, old);
            f.layout.remove_inst(inst);
        }
        if stats.reused != 0 {
            "applied"
        } else if writes.is_some() {
            "summarized"
        } else {
            "barrier"
        }
    }
}
