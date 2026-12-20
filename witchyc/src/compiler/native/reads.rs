//! Equality of two already executed reads. Neither read can be moved or
//! speculated on the strength of this query. A successful earlier load
//! supplies the value and retains the original failure site.
use super::{alias::Flow, regions};
use cranelift_codegen::entity::packed_option::PackedOption;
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
    // A nearby payload read can hash to the same bucket as its
    // descriptor. Keep two candidates in the space of one Option.
    recent: [[PackedOption<Inst>; 2]; 32],
}

impl Available {
    pub fn previous(&mut self, f: &Function, flow: &Flow, i: Inst, fuel: &mut usize) -> Option<Inst> {
        let read = Read::at(f, flow, i)?;
        let offset = read.offset as u32;
        let key = read.base.as_u32() ^ offset ^ (offset >> 3);
        let index = key as usize % self.recent.len();
        let bucket = &mut self.recent[index];
        if let Some(old) = bucket.iter().filter_map(|entry| entry.expand())
            .find(|&inst| Read::at(f, flow, inst) == Some(read))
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
        *bucket = [i.into(), bucket[0]];
        None
    }
}

fn address(f: &Function, flow: &Flow, arg: Value, offset: i32) -> Option<(Value, i64)> {
    let d = &f.dfg;
    let mut base = flow.resolved(f, arg);
    let mut offset = i64::from(offset);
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
    Some((base, offset))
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
        let (base, offset) = address(f, flow, arg, offset.into())?;
        Some(Self { base, offset, op: opcode, ty: d.value_type(d.first_result(inst)), flags })
    }
}

// Only ordinary tagged stores can be cleared by a disjointness proof.
// All other potential writes and synchronization points kill every region.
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

// Within one region, a store to another field or another proven
// byte index leaves this read intact. Every other write still kills it.
// Never infer disjointness of wider accesses just from unequal indices.
fn separate_store(
    f: &Function,
    flow: &Flow,
    read: Inst,
    write: Inst,
    steps: &mut usize,
    charge: &mut impl FnMut(Inst) -> bool,
) -> Option<bool> {
    use cranelift_codegen::ir::{condcodes::IntCC, types::{I8, I64}};
    let d = &f.dfg;
    let Data::Store { opcode: Op::Store, args: [value, ptr], offset, .. } = d.insts[write] else {
        return Some(false);
    };
    let Some(load) = Read::at(f, flow, read) else { return Some(false) };
    if load.op != Op::Load || d.value_type(ptr) != I64 || d.value_type(load.base) != I64 {
        return Some(false);
    }
    let Some((base, offset)) = address(f, flow, ptr, offset.into()) else { return Some(false) };
    let stored = d.value_type(value);
    if load.base == base {
        // Compare the two directed distances in the address ring so
        // neither a negative offset nor a wrapped address can hide overlap.
        let delta = (offset as u64).wrapping_sub(load.offset as u64);
        return Some(delta >= u64::from(load.ty.bytes()) && delta.wrapping_neg() >= u64::from(stored.bytes()));
    }
    if stored != I8 || load.ty != I8 || offset != load.offset {
        return Some(false);
    }
    let resolve = |v| flow.resolved(f, v);
    let definition = |v| {
        let ValueDef::Result(i, 0) = d.value_def(resolve(v)) else { return None };
        Some(&d.insts[i])
    };
    let terms = |v| {
        let Data::Binary { opcode: Op::Iadd, args } = definition(v)? else { return None };
        Some(args.map(resolve))
    };
    let (Some([a, b]), Some([x, y])) = (terms(load.base), terms(base)) else {
        return Some(false);
    };
    // Addition of the same word to each index is injective even modulo
    // the pointer width. Require exactly the same byte displacement.
    let indices = if a == x { [b, y] } else if a == y { [b, x] }
        else if b == x { [a, y] } else if b == y { [a, x] } else { return Some(false) };
    if indices[0] == indices[1] { return Some(false); }
    let Some(mut child) = f.layout.inst_block(write) else { return Some(false) };
    for _ in 0..12 {
        let Some(parent) = flow.domtree.idom(child) else { break };
        let Some(term) = f.layout.last_inst(parent) else { break };
        if *steps == 0 { break }
        *steps -= 1;
        if !charge(term) { return None }
        let target = child;
        child = parent;
        let Data::Brif { arg, blocks, .. } = d.insts[term] else { continue };
        let [yes, no] = blocks.map(|edge| edge.block(&d.value_lists));
        if yes == no || target != yes && target != no { continue }
        let mut incoming = flow.cfg.pred_iter(target);
        if incoming.next().is_none_or(|edge| edge.inst != term) || incoming.next().is_some() {
            continue;
        }
        let mut cmp = definition(arg);
        if let Some(Data::Unary { opcode: Op::Uextend, arg }) = cmp { cmp = definition(*arg) }
        let Some(Data::IntCompare { cond, args, .. }) = cmp else { continue };
        let [l, r] = args.map(resolve);
        if indices != [l, r] && indices != [r, l] { continue }
        if (*cond == IntCC::NotEqual && target == yes) || (*cond == IntCC::Equal && target == no) {
            return Some(true);
        }
    }
    Some(false)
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
            if barrier(f, at) {
                let (Some(a), Some(b)) = (region, written_region(f, at)) else {
                    return Some(false);
                };
                if a == b && !separate_store(f, flow, start, at, &mut steps, &mut charge)? {
                    return Some(false);
                }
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
