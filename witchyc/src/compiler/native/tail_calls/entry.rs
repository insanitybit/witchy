//! After a recursive fold has become a loop, the remaining child call
//! still builds a frame before it can return a base value. Split off its
//! test and base case. The private continuation receives the values already
//! computed by the successful test. No repeated load, check or evaluation.
//!
//! Original     entry -> test -> leaf | step -> test
//! Interface    entry -> test -> leaf | call continuation and return
//! Continuation entry -> step -> test -> leaf | step
//!
//! Inline the interface exactly once inside the continuation. Descendants
//! that take the base edge now avoid the call and all register saves.
use super::super::{Result, error};
use super::{
    Block, BlockArg, Data, FuncCursor, FuncId, Function, I64, Inst, InstBuilder, Op, Value,
    self_call,
};
use cranelift_codegen::{
    Context,
    cursor::Cursor,
    inline::{Inline, InlineCommand},
    ir::{AbiParam, FuncRef, ValueDef},
};
use cranelift_module::{Linkage, Module};
use cranelift_object::ObjectModule;
use std::borrow::Cow;

struct Plan {
    entry: Block,
    first: Inst,
    branch: Inst,
    edge: usize,
    step: Block,
    call: Inst,
    // A test parameter has an initial value in the original entry.
    // Other test results are new continuation arguments.
    live: Vec<(Value, Option<Value>)>,
}

fn analyze(f: &Function, id: FuncId) -> Option<Plan> {
    let d = &f.dfg;
    if f.signature.params.len() > 8
        || !f.sized_stack_slots.is_empty()
        || !f.dynamic_stack_slots.is_empty()
        || !f.global_values.is_empty()
        || f.signature.returns.len() != 1
        || f.signature
            .params
            .iter()
            .chain(&f.signature.returns)
            .any(|p| p.value_type != I64)
        || f.layout.blocks().count() != 4
    {
        return None;
    }
    let entry = f.layout.entry_block()?;
    let first = f.layout.last_inst(entry)?;
    let Data::Jump { destination, .. } = d.insts[first] else {
        return None;
    };
    let test = destination.block(&d.value_lists);
    let branch = f.layout.last_inst(test)?;
    let Data::Brif { blocks, .. } = d.insts[branch] else {
        return None;
    };
    let [a, b] = blocks.map(|call| call.block(&d.value_lists));
    let (step, leaf, edge) = match (
        d.insts[f.layout.last_inst(a)?].opcode(),
        d.insts[f.layout.last_inst(b)?].opcode(),
    ) {
        (Op::Jump, Op::Return) => (a, b, 0),
        (Op::Return, Op::Jump) => (b, a, 1),
        _ => return None,
    };
    let Data::Jump {
        destination: back, ..
    } = d.insts[f.layout.last_inst(step)?]
    else {
        return None;
    };
    if back.block(&d.value_lists) != test
        || step == entry
        || !d.block_params(step).is_empty()
        || !d.block_params(leaf).is_empty()
        || f.layout
            .block_insts(entry)
            .any(|i| i != first && d.insts[i].opcode() != Op::Iconst)
    {
        return None;
    }
    // Post-alias insertion is legal only for this closed read-only
    // recursion. Remapped regions must not hide an intervening store.
    let mut call = None;
    for block in f.layout.blocks() {
        for i in f.layout.block_insts(block) {
            let op = d.insts[i].opcode();
            if d.user_stack_map_entries(i).is_some() {
                return None;
            }
            if op.is_call() {
                if block != step || call.is_some() || !self_call(f, id, i) {
                    return None;
                }
                call = Some(i);
            } else if op.can_store()
                || (op.can_load() && op != Op::Load)
                || (op.other_side_effects() && !op.can_trap() && !op.is_terminator())
            {
                return None;
            }
        }
    }
    let call = call?;
    let initial: Vec<_> = destination
        .args(&d.value_lists)
        .map(|v| v.as_value())
        .collect::<Option<_>>()?;
    let mut live = Vec::new();
    let mut params = f.signature.params.len();
    for i in f.layout.block_insts(step) {
        for arg in d.inst_values(i) {
            let v = d.resolve_aliases(arg);
            let start = match d.value_def(v) {
                ValueDef::Param(b, n) if b == test => Some(*initial.get(n)?),
                ValueDef::Result(producer, _) if f.layout.inst_block(producer) == Some(test) => {
                    None
                }
                _ => continue,
            };
            if live.iter().any(|&(x, _)| x == v) {
                continue;
            }
            params += usize::from(start.is_none());
            if params > 8 || live.len() >= 6 || d.value_type(v) != I64 {
                return None;
            }
            live.push((v, start));
        }
    }
    Some(Plan {
        entry,
        first,
        branch,
        edge,
        step,
        call,
        live,
    })
}

struct Prefix<'a> {
    at: Inst,
    wrapper: &'a Function,
}
impl Inline for Prefix<'_> {
    fn inline(
        &mut self,
        _: &Function,
        i: Inst,
        _: Op,
        _: FuncRef,
        _: &[Value],
    ) -> InlineCommand<'_> {
        if self.at == i {
            InlineCommand::Inline {
                callee: Cow::Borrowed(self.wrapper),
                visit_callee: false,
            }
        } else {
            InlineCommand::KeepCall
        }
    }
}

pub(in crate::compiler::native) struct Continuation {
    id: FuncId,
    work: Function,
    at: Inst,
}

impl Continuation {
    pub(in crate::compiler::native) fn inline(
        self,
        wrapper: &Function,
    ) -> Result<(FuncId, Context)> {
        let mut context = Context::for_function(self.work);
        context
            .inline(Prefix {
                at: self.at,
                wrapper,
            })
            .map_err(error)?;
        Ok((self.id, context))
    }
}

impl Plan {
    fn split(
        self,
        f: &mut Function,
        module: &mut ObjectModule,
        index: usize,
    ) -> Result<Continuation> {
        let mut work = f.clone();
        let mut args = work.dfg.block_params(self.entry).to_vec();
        let mut start = Vec::<BlockArg>::new();
        let mut renames = Vec::new();
        for (v, init) in self.live {
            let value = if let Some(init) = init {
                init
            } else {
                args.push(v);
                work.signature.params.push(AbiParam::new(I64));
                work.dfg.append_block_param(self.entry, I64)
            };
            start.push(value.into());
            let d = &mut work.dfg;
            let param = d.append_block_param(self.step, I64);
            renames.push((v, param));
            let Data::Brif { blocks, .. } = &mut d.insts[self.branch] else {
                unreachable!()
            };
            blocks[self.edge].append_argument(v, &mut d.value_lists);
        }
        // The old arguments and constants still dominate the whole loop.
        // Replace only uses of the original test's results in the step.
        let mut remap = vec![None; work.dfg.num_values()];
        for i in work.layout.block_insts(self.step) {
            for v in work.dfg.inst_values(i) {
                let root = work.dfg.resolve_aliases(v);
                if let Some(&(_, new)) = renames.iter().find(|&&(old, _)| old == root) {
                    remap[v.as_u32() as usize] = Some(new);
                }
            }
        }
        {
            let (layout, d) = (&work.stencil.layout, &mut work.stencil.dfg);
            for i in layout.block_insts(self.step) {
                d.map_inst_values(i, |v| remap[v.as_u32() as usize].unwrap_or(v));
            }
        }
        work.layout.remove_inst(self.first);
        FuncCursor::new(&mut work)
            .at_bottom(self.entry)
            .ins()
            .jump(self.step, &start);
        // The original cursor often dies at the end of the header.
        // Drop it from the private interface only after the complete
        // body, including new edge arguments, has been constructed.
        let mut needed = vec![false; work.dfg.num_values()];
        for block in work.layout.blocks() {
            for i in work.layout.block_insts(block) {
                for v in work.dfg.inst_values(i) {
                    needed[work.dfg.resolve_aliases(v).as_u32() as usize] = true;
                }
            }
        }
        for k in (0..args.len()).rev() {
            let param = work.dfg.block_params(self.entry)[k];
            if !needed[param.as_u32() as usize] {
                work.dfg.remove_block_param(param);
                work.signature.params.remove(k);
                args.remove(k);
            }
        }
        let symbol = format!("witchy_nonleaf_{index}");
        let id = module
            .declare_function(&symbol, Linkage::Local, &work.signature)
            .map_err(error)?;
        let reference = module.declare_func_in_func(id, f);
        while let Some(i) = f.layout.first_inst(self.step) {
            f.layout.remove_inst(i);
        }
        let mut c = FuncCursor::new(f).at_bottom(self.step);
        let call = c.ins().call(reference, &args);
        let result = c.func.dfg.first_result(call);
        c.ins().return_(&[result]);
        Ok(Continuation {
            id,
            work,
            at: self.call,
        })
    }
}

pub(in crate::compiler::native) fn split(
    f: &mut Function,
    id: FuncId,
    module: &mut ObjectModule,
    index: usize,
    budget: &mut usize,
    room: &mut usize,
) -> Result<Option<Continuation>> {
    let cost = f.dfg.num_insts() + f.dfg.num_values();
    if cost > 256 || cost > *budget || 2 * cost > *room {
        return Ok(None);
    }
    *budget -= cost;
    let Some(plan) = analyze(f, id) else {
        return Ok(None);
    };
    *room -= 2 * cost;
    plan.split(f, module, index).map(Some)
}
