//! Expose a short return through a function with a large alternative.
//! Use the expanded callee so the guard and leaf may themselves have
//! come from calls. When a guard reads descriptor words, pass them to
//! a private continuation instead of executing the test a second time.
use super::super::{alias::Root, regions};
use super::{Candidates, Context, FuncId, Result, error, ir};
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_module::{Linkage, Module};
use cranelift_object::ObjectModule;
use ir::{Function, InstBuilder, InstructionData as Data, MemFlagsData, Opcode as Op, Value};

pub(super) struct Path {
    pub body: Function,
    pub frame: u32,
    pub kind: PathKind,
}

#[derive(Clone, Copy)]
pub(super) enum PathKind {
    Declined,
    Short,
    Resume,
    Tested { word_pairs: bool },
}

struct Projection {
    body: Function,
    start: ir::Block,
    slow: ir::Block,
    branch: ir::Inst,
    fallback: ir::BlockCall,
    // Instruction in the original guard and the value in its projection.
    reads: Vec<(ir::Inst, Value)>,
    unlikely: bool,
}

// Equality with a single literal is weak evidence for a profitable
// shortcut, especially when the only result is a constant sentinel.
// Retain useful data paths, writes and comparisons between two fields.
fn sentinel(f: &Function, mut v: Value, hot: usize, leaf: ir::Block) -> bool {
    use ir::{ValueDef, condcodes::IntCC};
    let d = &f.dfg;
    if !f.layout.block_insts(leaf).all(|i| matches!(d.insts[i].opcode(), Op::Return | Op::Iconst)) {
        return false;
    }
    let constant = |v| matches!(d.value_def(v), ValueDef::Result(i, _) if d.insts[i].opcode() == Op::Iconst);
    if !d.inst_args(f.layout.last_inst(leaf).unwrap()).iter().copied().all(constant) {
        return false;
    }
    while let ValueDef::Result(i, _) = d.value_def(v) {
        match d.insts[i] {
            Data::Unary { opcode: Op::Uextend | Op::Sextend, arg } => v = arg,
            Data::IntCompare { cond, args, .. } => {
                return matches!((hot, cond), (0, IntCC::Equal) | (1, IntCC::NotEqual))
                    && args.into_iter().any(constant);
            }
            _ => break,
        }
    }
    false
}

// Packing and immediately unpacking scalar carriers is common after
// projecting a result. Integer pairs for adjacent memory operations
// likewise name the same two registers on the target. Count every
// instruction against expansion limits, but allow up to sixteen of
// these adapters in a short straight-line arm.
fn carrier(op: Op) -> bool {
    matches!(op, Op::Splat | Op::Insertlane | Op::Extractlane | Op::Iconcat)
}

fn total(op: Op) -> bool {
    carrier(op) || matches!(
        op,
        Op::Iconst
            | Op::Iadd
            | Op::Isub
            | Op::Imul
            | Op::Icmp
            | Op::Ireduce
            | Op::Uextend
            | Op::Sextend
            | Op::Band
            | Op::Bor
            | Op::Bxor
            | Op::Ishl
            | Op::Ushr
            | Op::Sshr
            | Op::Select
    )
}

// Follow a straight-line return through at most two join blocks. A block
// argument names exactly the value on the selected incoming edge.
fn short(f: &Function, mut edge: ir::BlockCall, limit: usize) -> bool {
    let (mut size, mut adapters) = (0, 0);
    for _ in 0..3 {
        let b = edge.block(&f.dfg.value_lists);
        for inst in f.layout.block_insts(b) {
            if carrier(f.dfg.insts[inst].opcode()) {
                adapters += 1;
            } else {
                size += 1;
            }
            if size > limit || adapters > 16 {
                return false;
            }
            match f.dfg.insts[inst] {
                Data::Jump { destination, .. } => edge = destination,
                data if data.opcode() == Op::Return => return true,
                data if total(data.opcode()) || matches!(data.opcode(), Op::Load | Op::Store) => (),
                _ => return false,
            }
        }
    }
    false
}

fn project(
    f: &Function,
    roots: &[(Value, Root)],
    words: &[(Value, u64)],
    split: bool,
) -> Option<Projection> {
    let d = &f.dfg;
    let entry = f.layout.entry_block()?;
    let branch = f.layout.last_inst(entry)?;
    let Data::Brif { arg, blocks, .. } = d.insts[branch] else {
        return None;
    };
    let mut cost = 0;
    if f.layout.block_insts(entry).count() > 20
        || f.layout.block_insts(entry).any(|i| {
            cost += usize::from(!carrier(d.insts[i].opcode()));
            cost > 12 || (i != branch && !total(d.insts[i].opcode())
                && !regions::entry_read(f, roots, words, i))
        })
    {
        return None;
    }
    let limit = if split && f.signature.params.len() > 8 { 20 } else { 16 };
    let hot = match blocks.map(|edge| short(f, edge, limit)) {
        [true, false] => 0,
        [false, true] => 1,
        _ => return None,
    };
    let mut g = Function::with_name_signature(f.name.clone(), f.signature.clone());
    let [start, leaf, slow] = std::array::from_fn(|_| {
        let b = g.dfg.make_block();
        g.layout.append_block(b);
        b
    });
    let mut map = vec![None; d.num_values()];
    let index = |v: Value| d.resolve_aliases(v).as_u32() as usize;
    for &v in d.block_params(entry) {
        map[index(v)] = Some(g.dfg.append_block_param(start, d.value_type(v)));
    }
    // Every allowed non-terminator has fixed arguments. Rebuild memory
    // flags without the callee's region IDs. The caller will infer its own.
    let mut old = entry;
    let mut new = start;
    let mut reads = vec![];
    'path: loop {
        for i in f.layout.block_insts(old) {
            if d.user_stack_map_entries(i).is_some() {
                return None;
            }
            let mut data = d.insts[i];
            let edge = if i == branch {
                let arms = [leaf, slow];
                FuncCursor::new(&mut g).at_bottom(start).ins().brif(
                    map[index(arg)]?,
                    arms[hot],
                    &[],
                    arms[1 - hot],
                    &[],
                );
                blocks[hot]
            } else if let Data::Jump { destination, .. } = data {
                destination
            } else if data.opcode() == Op::Return {
                let ret = d
                    .inst_args(i)
                    .iter()
                    .map(|&v| map[index(v)])
                    .collect::<Option<Vec<_>>>()?;
                FuncCursor::new(&mut g).at_bottom(leaf).ins().return_(&ret);
                break 'path;
            } else {
                if let Some(flags) = data.memflags_mut() {
                    let plain = d.mem_flags[*flags].with_alias_region(None);
                    if plain != MemFlagsData::new() && !(old == entry && plain == MemFlagsData::new().with_notrap()) {
                        return None;
                    }
                    // Facts that hold at the callee's entry need not
                    // hold above the guard in an enclosing caller.
                    *flags = g.dfg.mem_flags.insert(MemFlagsData::new()).ok()?;
                }
                for v in data.arguments_mut(&mut g.dfg.value_lists) {
                    *v = map[index(*v)]?;
                }
                let j = g.dfg.make_inst(data);
                g.dfg.make_inst_results(j, d.ctrl_typevar(i));
                g.layout.append_inst(j, new);
                if old == entry && data.opcode() == Op::Load {
                    reads.push((i, g.dfg.first_result(j)));
                }
                for (&v, &w) in d.inst_results(i).iter().zip(g.dfg.inst_results(j)) {
                    map[index(v)] = Some(w);
                }
                continue;
            };
            old = edge.block(&d.value_lists);
            for (&v, a) in d.block_params(old).iter().zip(edge.args(&d.value_lists)) {
                map[index(v)] = Some(map[index(a.as_value()?)]?);
            }
            new = leaf;
            continue 'path;
        }
        return None;
    }
    let unlikely = !reads.is_empty() && sentinel(&g, map[index(arg)]?, hot, leaf);
    Some(Projection { body: g, start, slow, branch, fallback: blocks[1 - hot], reads, unlikely })
}

// Once the slow edge has been selected, its predicate and some of the
// loads feeding it can be dead. Count edge arguments too. A passed load
// needs no address calculation inside the continuation. All other live
// computations in the original entry remain in their original order.
fn residual(
    f: &Function, fallback: ir::BlockCall, reads: &[(ir::Inst, Value)],
) -> Option<(Vec<bool>, Vec<ir::Inst>)> {
    let d = &f.dfg;
    let entry = f.layout.entry_block()?;
    let index = |v| d.resolve_aliases(v).as_u32() as usize;
    let mut live = vec![false; d.num_values()];
    let mut left = 1024usize;
    for b in f.layout.blocks().filter(|&b| b != entry) {
        for i in f.layout.block_insts(b) {
            for v in d.inst_values(i) {
                left = left.checked_sub(1)?;
                live[index(v)] = true;
            }
        }
    }
    for arg in fallback.args(&d.value_lists) {
        live[index(arg.as_value()?)] = true;
    }
    let mut dead = vec![];
    for i in f.layout.block_insts(entry).rev().skip(1) {
        if !d.inst_results(i).iter().any(|&v| live[index(v)]) {
            dead.push(i);
        } else if d.insts[i].opcode() != Op::Load {
            for v in d.inst_values(i) { live[index(v)] = true; }
        }
    }
    let inputs = d.block_params(entry).iter().filter(|&&v| live[index(v)]).count();
    let forwarded = reads.iter().filter(|&&(i, _)| live[index(d.first_result(i))]).count();
    // Keep ordinary calls inside the register budget. A call already
    // passing some arguments on the stack may carry up to two more.
    let limit = if f.signature.params.len() > 8 { (f.signature.params.len() + 2).min(12) } else { 8 };
    (inputs + forwarded <= limit).then_some((live, dead))
}

impl Candidates {
    // A checked accessor may already have an outlined fallback. Copy
    // the direct, data-bearing returns only at a tag test. The other
    // exit passes through one private call, which remains a call. This
    // keeps the original arguments, any checks and the order of reads.
    pub(in crate::compiler::native) fn returned_call(
        &mut self, id: FuncId, f: &Function, frame: u32, word_pairs: bool, budget: &mut usize,
    ) {
        let d = &f.dfg;
        let cost = d.num_insts();
        if !self.selective() || cost > (*budget).min(128) || d.num_blocks() > 64
            || f.signature.returns.len() != 2 || f.signature.params.len() > 8
            || f.signature.returns.iter().any(|a| a.value_type != ir::types::I64)
            || !(1..=8).contains(&d.ext_funcs.len()) || d.num_values() > 256
            || !f.sized_stack_slots.is_empty() || !f.global_values.is_empty()
            || d.alias_regions.len() != 0 || self.bodies.contains_key(&id)
            || frame > super::MAX_FRAME_BYTES / 4
        {
            return;
        }
        *budget -= cost;
        let mut fallback = false;
        let mut payload = false;
        let mut seen = 0u64;
        let mut branches = 0;
        for block in f.layout.blocks() {
            seen |= 1u64 << block.as_u32();
            for i in f.layout.block_insts(block) {
                let inst = &d.insts[i];
                let op = inst.opcode();
                if op.is_call() {
                    let Data::Call { opcode: Op::Call, func_ref, .. } = *inst else { return };
                    let ir::ExternalName::User(r) = d.ext_funcs[func_ref].name else { return };
                    let name = &f.params.user_named_funcs()[r];
                    if fallback || name.namespace != 0 || name.index == id.as_u32() { return }
                    let Some(ret) = f.layout.next_inst(i) else { return };
                    if d.insts[ret].opcode() != Op::Return || d.inst_args(ret) != d.inst_results(i) { return }
                    fallback = true;
                } else if op == Op::Return {
                    let [tag, value] = d.inst_args(i) else { return };
                    payload |= super::specialize::literal(d, *tag).is_some()
                        && super::specialize::literal(d, *value).is_none();
                } else if op.is_branch() {
                    branches += usize::from(op == Op::Brif);
                    if branches > 8 || !matches!(op, Op::Jump | Op::Brif)
                        || inst.branch_destination(&d.jump_tables, &d.exception_tables).iter()
                            .any(|e| seen & (1 << e.block(&d.value_lists).as_u32()) != 0)
                    {
                        return;
                    }
                } else if op.can_store() {
                    return;
                }
            }
        }
        if fallback && payload {
            self.paths.insert(id, Path { body: f.clone(), frame, kind: PathKind::Tested { word_pairs } });
        }
    }

    pub(in crate::compiler::native) fn partial(
        &mut self,
        id: FuncId,
        f: &mut Function,
        frame: u32,
        roots: &[(Value, Root)],
        words: &[(Value, u64)],
        budget: &mut usize,
        module: &mut ObjectModule,
        split: bool,
        growth: &mut usize,
    ) -> Result<Option<(FuncId, Context)>> {
        let size = f.dfg.num_insts();
        if !self.selective()
            || size > (*budget).min(256)
            || size < 32
            || f.dfg.num_values() > 512
            || f.signature.params.len() > if split { 12 } else { 8 }
            || f.signature.returns.len() > 2
            || self
                .bodies
                .get(&id)
                .is_some_and(|c| c.body.dfg.num_insts() <= c.limit)
            || !f
                .layout
                .entry_block()
                .and_then(|b| f.layout.last_inst(b))
                .is_some_and(|i| f.dfg.insts[i].opcode() == Op::Brif)
        {
            return Ok(None);
        }
        *budget -= size;
        let Some(Projection { mut body, start, slow, branch, fallback, reads, unlikely }) = project(f, roots, words, split) else {
            return Ok(None);
        };
        let cost = body.dfg.num_insts() + 2;
        if cost * 2 > size {
            return Ok(None);
        }
        let mut args = body.dfg.block_params(start).to_vec();
        // Only scalar descriptor words already loaded at this exact
        // entry are eligible. Decline a split with an expensive replay.
        let plan = if split && !unlikely && !reads.is_empty() && reads.len() <= 3
            && cost <= *growth && reads.iter().all(|&(_, v)| body.dfg.value_type(v) == ir::types::I64)
        {
            residual(f, fallback, &reads)
        } else { None };
        let resume = plan.is_some();
        let decline = split && !resume && (!reads.is_empty() || args.len() > 8);
        // An expensive replay must not displace an existing alternative
        // that forwards the already outlined call.
        if decline && self.paths.contains_key(&id) {
            return Ok(None);
        }
        let target = if let Some((live, dead)) = plan {
            let entry = f.layout.entry_block().unwrap();
            f.dfg.insts[branch] = Data::Jump { opcode: Op::Jump, destination: fallback };
            for i in dead { f.layout.remove_inst(i); }
            for k in (0..args.len()).rev() {
                let param = f.dfg.block_params(entry)[k];
                if !live[param.as_u32() as usize] {
                    f.dfg.remove_block_param(param);
                    f.signature.params.remove(k);
                    args.remove(k);
                }
            }
            for (load, v) in reads {
                let old = f.dfg.first_result(load);
                if !live[old.as_u32() as usize] { continue }
                let param = f.dfg.append_block_param(entry, ir::types::I64);
                f.signature.params.push(ir::AbiParam::new(ir::types::I64));
                f.dfg.clear_results(load);
                f.dfg.change_to_alias(old, param);
                f.layout.remove_inst(load);
                args.push(v);
            }
            *growth -= cost;
            let name = format!("witchy_resume_{}", id.as_u32());
            module.declare_function(&name, Linkage::Local, &f.signature).map_err(error)?
        } else {
            id
        };
        let reference = module.declare_func_in_func(target, &mut body);
        let mut c = FuncCursor::new(&mut body).at_bottom(slow);
        let call = c.ins().call(reference, &args);
        let results = c.func.dfg.inst_results(call).to_vec();
        c.ins().return_(&results);
        let kind = if decline { PathKind::Declined } else if resume { PathKind::Resume } else { PathKind::Short };
        let work = resume.then(|| Context::for_function(std::mem::replace(f, body.clone())));
        self.paths.insert(id, Path { body, frame, kind });
        Ok(work.map(|ctx| (target, ctx)))
    }
}
