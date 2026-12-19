//! Expose a short return through a function with a large alternative.
//! Use the expanded callee so the guard and leaf may themselves have
//! come from calls. Only the guard can run twice, on the fallback arm.
use super::super::{alias::Root, regions};
use super::{Candidates, FuncId, ir};
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use ir::{Function, InstBuilder, InstructionData as Data, MemFlagsData, Opcode as Op, Value};

pub(super) struct Path {
    pub body: Function,
    pub frame: u32,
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
fn short(f: &Function, mut edge: ir::BlockCall) -> bool {
    let (mut size, mut adapters) = (0, 0);
    for _ in 0..3 {
        let b = edge.block(&f.dfg.value_lists);
        for inst in f.layout.block_insts(b) {
            if carrier(f.dfg.insts[inst].opcode()) {
                adapters += 1;
            } else {
                size += 1;
            }
            if size > 16 || adapters > 16 {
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
    id: FuncId,
    roots: &[(Value, Root)],
    words: &[(Value, u64)],
) -> Option<Function> {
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
    let hot = match blocks.map(|edge| short(f, edge)) {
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
                    if plain != MemFlagsData::new() {
                        return None;
                    }
                    *flags = g.dfg.mem_flags.insert(plain).ok()?;
                }
                for v in data.arguments_mut(&mut g.dfg.value_lists) {
                    *v = map[index(*v)]?;
                }
                let j = g.dfg.make_inst(data);
                g.dfg.make_inst_results(j, d.ctrl_typevar(i));
                g.layout.append_inst(j, new);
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
    let name = g.declare_imported_user_function(ir::UserExternalName::new(0, id.as_u32()));
    let signature = g.import_signature(f.signature.clone());
    let target = g.import_function(ir::ExtFuncData {
        name: ir::ExternalName::User(name),
        signature,
        colocated: true,
        patchable: false,
    });
    let args = g.dfg.block_params(start).to_vec();
    let mut c = FuncCursor::new(&mut g).at_bottom(slow);
    let call = c.ins().call(target, &args);
    let results = c.func.dfg.inst_results(call).to_vec();
    c.ins().return_(&results);
    Some(g)
}

impl Candidates {
    pub(in crate::compiler::native) fn partial(
        &mut self,
        id: FuncId,
        f: &Function,
        frame: u32,
        roots: &[(Value, Root)],
        words: &[(Value, u64)],
        budget: &mut usize,
    ) {
        let size = f.dfg.num_insts();
        if !self.selective()
            || size > (*budget).min(256)
            || size < 32
            || f.dfg.num_values() > 512
            || f.signature.params.len() > 8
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
            return;
        }
        *budget -= size;
        if let Some(body) = project(f, id, roots, words)
            && body.dfg.num_insts() * 2 <= size
        {
            self.paths.insert(id, Path { body, frame });
        }
    }
}
