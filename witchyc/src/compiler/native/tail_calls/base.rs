//! Inline a branching recursion's terminal arm after helper expansion.
//! An indirect result or private slot can hide this opportunity until the
//! helpers have been inlined, promoted and simplified. Repeat only the
//! total entry test. A leaf retains all its calls, writes and failures.
use super::{Data, FuncCursor, FuncId, Function, Inst, InstBuilder, Op, Value, self_call};
use crate::compiler::native::{Result, error, inline::cheap_entry};
use cranelift_codegen::{
    Context,
    cursor::Cursor,
    inline::{Inline, InlineCommand},
    ir::FuncRef,
};
use std::borrow::Cow;

struct Base {
    body: Function,
    sites: [Inst; 2],
    shared: bool,
}

impl Inline for Base {
    fn inline(
        &mut self,
        _: &Function,
        i: Inst,
        _: Op,
        _: FuncRef,
        _: &[Value],
    ) -> InlineCommand<'_> {
        if self.sites.contains(&i) {
            InlineCommand::Inline {
                callee: Cow::Borrowed(&self.body),
                visit_callee: false,
            }
        } else {
            InlineCommand::KeepCall
        }
    }
}

// Consecutive calls on the very same SSA inputs choose the same arm.
// Only cheap_entry operations are repeated here. In particular the
// branch cannot observe writes performed by the first call. Always
// evaluate both calls in order and keep their results distinct.
fn shared_test(f: &mut Function, sites: [Inst; 2], base_on_true: bool) -> Option<[Inst; 2]> {
    let d = &f.dfg;
    let entry = f.layout.entry_block()?;
    let term = f.layout.last_inst(entry)?;
    let Data::Brif { arg, .. } = d.insts[term] else {
        return None;
    };
    if f.layout.next_inst(sites[0]) != Some(sites[1])
        || !d
            .inst_args(sites[0])
            .iter()
            .zip(d.inst_args(sites[1]))
            .all(|(&a, &b)| d.resolve_aliases(a) == d.resolve_aliases(b))
    {
        return None;
    }
    let step = f.layout.inst_block(sites[0])?;
    let rest = f.layout.next_inst(sites[1])?;
    let mut map = d
        .block_params(entry)
        .iter()
        .copied()
        .zip(d.inst_args(sites[0]).iter().copied())
        .collect::<Vec<_>>();
    // Map the absolute entry operands to their call-site values. Every
    // operand is an input or the result of an earlier entry instruction.
    let test: Vec<_> = f
        .layout
        .block_insts(entry)
        .take_while(|&i| i != term)
        .collect();
    let lookup = |map: &[(Value, Value)], value| map.iter().find(|p| p.0 == value).unwrap().1;
    let [base, recursive, join] = [(); 3].map(|_| f.dfg.make_block());
    f.layout.split_block(join, rest);
    f.layout.insert_block(base, join);
    f.layout.insert_block(recursive, join);
    for i in sites {
        f.layout.remove_inst(i);
    }
    for i in test {
        let copy = f.dfg.clone_inst(i);
        for index in 0..f.dfg.inst_args(copy).len() {
            let v = f.dfg.resolve_aliases(f.dfg.inst_args(copy)[index]);
            f.dfg.inst_args_mut(copy)[index] = lookup(&map, v);
        }
        f.layout.append_inst(copy, step);
        map.push((f.dfg.first_result(i), f.dfg.first_result(copy)));
    }
    let cond = lookup(&map, f.dfg.resolve_aliases(arg));
    let (yes, no) = if base_on_true {
        (base, recursive)
    } else {
        (recursive, base)
    };
    FuncCursor::new(f)
        .at_bottom(step)
        .ins()
        .brif(cond, yes, &[], no, &[]);
    let mut emit = |block| {
        let mut args = Vec::new();
        let calls = sites.map(|site| {
            let copy = f.dfg.clone_inst(site);
            f.set_srcloc(copy, f.srcloc(site));
            f.layout.append_inst(copy, block);
            args.extend(
                f.dfg
                    .inst_results(copy)
                    .iter()
                    .copied()
                    .map(super::BlockArg::from),
            );
            copy
        });
        FuncCursor::new(f).at_bottom(block).ins().jump(join, &args);
        calls
    };
    let copies = emit(base);
    emit(recursive);
    for site in sites {
        let old = f.dfg.inst_results(site).to_vec();
        f.dfg.clear_results(site);
        for result in old {
            let ty = f.dfg.value_type(result);
            let param = f.dfg.append_block_param(join, ty);
            f.dfg.change_to_alias(result, param);
        }
    }
    Some(copies)
}

fn plan(f: &mut Function, id: FuncId, room: &mut usize) -> Option<Base> {
    let d = &f.dfg;
    let entry = f.layout.entry_block()?;
    let Data::Brif { blocks, .. } = d.insts[f.layout.last_inst(entry)?] else {
        return None;
    };
    if !cheap_entry(f, entry) {
        return None;
    }
    let mut tagged = Vec::new();
    let mut sites = Vec::new();
    for block in f.layout.blocks() {
        for i in f.layout.block_insts(block) {
            let data = &d.insts[i];
            if let Some(flags) = data.memflags_data(d)
                && flags.alias_region().is_some()
            {
                tagged.push((i, flags.with_alias_region(None)));
            }
            if d.user_stack_map_entries(i).is_some()
                || (data.opcode().is_call() && data.opcode() != Op::Call)
            {
                return None;
            }
            if self_call(f, id, i) {
                sites.push(i);
            }
        }
    }
    let sites: [Inst; 2] = sites.try_into().ok()?;
    let step = f.layout.inst_block(sites[0])?;
    let [a, b] = blocks.map(|call| call.block(&d.value_lists));
    if a == b || step == entry || f.layout.inst_block(sites[1])? != step || (step != a && step != b)
    {
        return None;
    }
    let mut keep = vec![if step == a { b } else { a }];
    let mut size = 0;
    let mut index = 0;
    let mut returns = false;
    while index < keep.len() {
        let block = keep[index];
        if block == step || block == entry || index >= 12 {
            return None;
        }
        size += f.layout.block_insts(block).count();
        if size > 48 {
            return None;
        }
        let last = d.insts[f.layout.last_inst(block)?];
        match last.opcode() {
            Op::Return => returns = true,
            Op::Trap | Op::Jump | Op::Brif => (),
            _ => return None,
        }
        for target in last.branch_destination(&d.jump_tables, &d.exception_tables) {
            let to = target.block(&d.value_lists);
            if !keep.contains(&to) {
                keep.push(to);
            }
        }
        index += 1;
    }
    if !returns || size < 3 {
        return None;
    }
    let growth = (size + f.layout.block_insts(entry).count() + 4) * 2;
    if growth > *room {
        return None;
    }
    let Data::Call { func_ref, .. } = d.insts[sites[0]] else {
        return None;
    };
    // Region numbers were assigned relative to the original parameters.
    // A child might swap or project them. Drop the labels on both sides
    // before copying, retaining the access widths, trap and align flags.
    // Plan the full edit first. A partially marked function is unsound.
    let d = &mut f.dfg;
    let mut plain = Vec::with_capacity(tagged.len());
    for (i, flags) in tagged {
        plain.push((i, d.mem_flags.insert(flags).ok()?));
    }
    for (i, flags) in plain {
        *d.insts[i].memflags_mut().unwrap() = flags;
    }
    let mut body = f.clone();
    // The shared path adds one guard, two copies of the calls and
    // two continuation jumps before the ordinary inline expansion.
    let extra = f.layout.block_insts(entry).count() + 4;
    let grouped = if growth + extra <= *room {
        shared_test(f, sites, step == b)
    } else {
        None
    };
    if grouped.is_some() {
        let term = body.layout.last_inst(entry).unwrap();
        body.dfg.insts[term] = Data::Jump {
            opcode: Op::Jump,
            destination: blocks[usize::from(step == a)],
        };
    }
    let body_blocks: Vec<_> = body.layout.blocks().collect();
    for b in body_blocks {
        if b == step && grouped.is_none() {
            for i in f.layout.block_insts(b) {
                body.layout.remove_inst(i);
            }
        } else if b != entry && !keep.contains(&b) {
            body.layout.remove_block_and_insts(b);
        }
    }
    *room -= growth;
    if let Some(sites) = grouped {
        *room -= extra;
        return Some(Base {
            body,
            sites,
            shared: true,
        });
    }
    let d = &f.dfg;
    let mut c = FuncCursor::new(&mut body).at_bottom(step);
    let call = c.ins().call(func_ref, d.block_params(entry));
    let results = c.func.dfg.inst_results(call).to_vec();
    c.ins().return_(&results);
    Some(Base {
        body,
        sites,
        shared: false,
    })
}

pub(in crate::compiler::native) fn expose(
    ctx: &mut Context,
    id: FuncId,
    fuel: &mut usize,
    room: &mut usize,
) -> Result<Option<&'static str>> {
    let f = &mut ctx.func;
    let cost = f.dfg.num_insts() + f.dfg.num_values();
    if cost > 768
        || cost > *fuel
        || *room < 16
        || f.signature.params.len() > 8
        || f.signature.returns.len() > 2
        || !f.sized_stack_slots.is_empty()
        || !f.dynamic_stack_slots.is_empty()
        || !f.global_values.is_empty()
        || !f.dfg.jump_tables.is_empty()
        || !f.dfg.exception_tables.is_empty()
    {
        return Ok(None);
    }
    *fuel -= cost;
    let Some(base) = plan(f, id, room) else {
        return Ok(None);
    };
    let decision = if base.shared {
        "guarded-base+shared-test"
    } else {
        "guarded-base"
    };
    ctx.inline(base).map_err(error)?;
    Ok(Some(decision))
}
