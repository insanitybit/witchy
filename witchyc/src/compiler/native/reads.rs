//! Equality of two already executed reads. Neither read can be moved or
//! speculated on the strength of this query. A successful earlier load
//! supplies the value and retains the original failure site.
use super::{alias::Flow, regions};
use cranelift_codegen::ir::{
    AliasRegion, Function, Inst, InstructionData as Data, MemFlags, Opcode as Op, Type, Value, ValueDef,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Read {
    base: Value,
    offset: i64,
    op: Op,
    ty: Type,
    pub flags: MemFlags,
}

// Keep only a small set of likely producers during a scalar walk. The
// index is a hint. Recompute the complete access at a hit, including
// extension, width and flags, using the latest value equivalences.
#[derive(Default)]
pub(super) struct Available {
    recent: [Option<Inst>; 32],
}

impl Available {
    pub fn previous(&mut self, f: &Function, flow: &Flow, i: Inst, fuel: &mut usize) -> Option<Inst> {
        let read = Read::at(f, flow, i)?;
        let offset = read.offset as u32;
        let key = read.base.as_u32() ^ offset ^ (offset >> 3);
        let index = key as usize % self.recent.len();
        if let Some(old) = self.recent[index]
            && Read::at(f, flow, old) == Some(read)
        {
            let region = f.dfg.mem_flags[read.flags].alias_region();
            if stable_between(f, flow, old, i, region, |_| {
                if *fuel == 0 {
                    return false;
                }
                *fuel -= 1;
                true
            }) == Some(true)
            {
                return Some(old);
            }
        }
        self.recent[index] = Some(i);
        None
    }
}

impl Read {
    pub fn at(f: &Function, flow: &Flow, inst: Inst) -> Option<Self> {
        let d = &f.dfg;
        let Data::Load { opcode, arg, offset, flags } = d.insts[inst] else {
            return None;
        };
        if d.mem_flags[flags].volatile() {
            return None;
        }
        let mut base = flow.resolved(f, arg);
        let mut offset = i64::from(i32::from(offset));
        // Lowering and inlining can put a constant field displacement
        // either in the address or in the memory instruction.
        if d.value_type(base) == cranelift_codegen::ir::types::I64
            && let ValueDef::Result(add, 0) = d.value_def(base)
            && let Data::Binary { opcode: Op::Iadd, args: [ptr, delta] } = d.insts[add]
            && let ValueDef::Result(k, 0) = d.value_def(flow.resolved(f, delta))
            && let Data::UnaryImm { opcode: Op::Iconst, imm } = d.insts[k]
        {
            base = flow.resolved(f, ptr);
            offset = offset.checked_add(imm.bits())?;
        }
        Some(Self { base, offset, op: opcode, ty: d.value_type(d.first_result(inst)), flags })
    }
}

// A tagged, ordinary write kills just its own region. All other
// potential writes and synchronization points kill every region.
pub(super) fn barrier(f: &Function, i: Inst) -> bool {
    regions::clobber(f.dfg.insts[i].opcode()) || ordered(f, i)
}

pub(super) fn ordered(f: &Function, i: Inst) -> bool {
    let data = &f.dfg.insts[i];
    let op = data.opcode();
    matches!(op, Op::Debugtrap | Op::SequencePoint)
        || (op.can_load() && data.memflags_data(&f.dfg).is_some_and(|flags| flags.volatile()))
}

pub(super) fn written_region(f: &Function, i: Inst) -> Option<AliasRegion> {
    let Data::Store { flags, .. } = f.dfg.insts[i] else {
        return None;
    };
    let mode = f.dfg.mem_flags[flags];
    if mode.volatile() {
        return None;
    }
    mode.alias_region()
}

// Search backwards from the second read, stopping each path at the
// first. An edge entering the block of the second read again must check
// the entire block, including its tail. Queue terminators separately
// from the initial partial block, and scan each at most once.
pub(super) fn stable_between(
    f: &Function,
    flow: &Flow,
    start: Inst,
    end: Inst,
    region: Option<AliasRegion>,
    mut charge: impl FnMut(Inst) -> bool,
) -> Option<bool> {
    let Some(origin) = f.layout.inst_block(start) else {
        return Some(false);
    };
    let Some(target) = f.layout.inst_block(end) else {
        return Some(false);
    };
    if !flow.domtree.is_reachable(target) || !flow.domtree.block_dominates(origin, target) {
        return Some(false);
    }
    let mut pending = [end; 12];
    let (mut next, mut len) = (0, 1);
    let mut steps = 64;
    while next < len {
        let mut at = pending[next];
        next += 1;
        loop {
            if at == start {
                break;
            }
            if steps == 0 {
                return Some(false);
            }
            steps -= 1;
            if !charge(at) {
                return None;
            }
            if barrier(f, at)
                && !matches!(
                    (region, written_region(f, at)), (Some(a), Some(b)) if a != b
                )
            {
                return Some(false);
            }
            if let Some(prev) = f.layout.prev_inst(at) {
                at = prev;
                continue;
            }
            let block = f.layout.inst_block(at)?;
            if block == origin || Some(block) == f.layout.entry_block() {
                return Some(false);
            }
            for edge in flow.cfg.pred_iter(block) {
                if steps == 0 {
                    return Some(false);
                }
                steps -= 1;
                if !charge(edge.inst) {
                    return None;
                }
                if !flow.domtree.is_reachable(edge.block) || pending[..len].contains(&edge.inst) {
                    continue;
                }
                if len == pending.len() {
                    return Some(false);
                }
                pending[len] = edge.inst;
                len += 1;
            }
            break;
        }
    }
    Some(true)
}

#[cfg(test)]
mod tests;
