//! Reuse the current invocation for a direct self call with no remaining
//! work, one checked unsigned addition, or a total integer fold.
//! Total folds may have several sites if they use the same operation.
//! Run before any CFG, range or alias facts for this body are published.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Block, BlockArg, ExternalName, Function, Inst, InstBuilder, InstructionData as Data,
        Opcode as Op, TrapCode, Value,
        types::{I8, I64},
    },
};
use cranelift_module::FuncId;

pub(super) mod base;
pub(super) mod entry;

#[derive(Clone, Copy)]
struct Combine {
    inst: Inst,
    term: usize,
    factor: Option<(Inst, usize)>,
    op: Op,
    failure: Option<(Inst, TrapCode)>,
}

impl Combine {
    fn identity(self) -> i64 {
        match self.op {
            Op::Imul => 1,
            Op::Band => -1,
            _ => 0,
        }
    }

    // Only commutative monoids over full-width words qualify. A total
    // operation has no failure site or evaluation order to reproduce.
    fn total(self, c: &mut FuncCursor<'_>, x: Value, y: Value) -> Value {
        match self.op {
            Op::Iadd => c.ins().iadd(x, y),
            Op::Imul => c.ins().imul(x, y),
            Op::Band => c.ins().band(x, y),
            Op::Bor => c.ins().bor(x, y),
            Op::Bxor => c.ins().bxor(x, y),
            _ => unreachable!(),
        }
    }
}

struct Tail {
    call: Inst,
    ret: Inst,
    combine: Option<Combine>,
}

fn self_call(f: &Function, id: FuncId, inst: Inst) -> bool {
    let d = &f.dfg;
    let Data::Call {
        opcode: Op::Call,
        func_ref,
        ..
    } = d.insts[inst]
    else {
        return false;
    };
    let callee = &d.ext_funcs[func_ref];
    let ExternalName::User(reference) = callee.name else {
        return false;
    };
    let name = &f.params.user_named_funcs()[reference];
    name.namespace == 0
        && name.index == id.as_u32()
        && d.signatures[callee.signature] == f.signature
}

fn tail(f: &Function, id: FuncId, ret: Inst) -> Option<Tail> {
    let d = &f.dfg;
    let prev = f.layout.prev_inst(ret)?;
    let returns = d.inst_args(ret);
    if self_call(f, id, prev)
        && returns
            .iter()
            .map(|&v| d.resolve_aliases(v))
            .eq(d.inst_results(prev).iter().copied())
    {
        return Some(Tail {
            call: prev,
            ret,
            combine: None,
        });
    }
    let [result] = *returns else { return None };
    let (combine, failure) = match d.insts[prev] {
        Data::CondTrap {
            opcode: Op::Trapnz,
            arg,
            code,
        } => {
            let add = f.layout.prev_inst(prev)?;
            if d.insts[add].opcode() != Op::UaddOverflow
                || d.resolve_aliases(arg) != d.inst_results(add)[1]
            {
                return None;
            }
            (add, Some((prev, code)))
        }
        op if matches!(
            op.opcode(),
            Op::Iadd | Op::Imul | Op::Band | Op::Bor | Op::Bxor
        ) =>
        {
            (prev, None)
        }
        _ => return None,
    };
    // The only intervening producer allowed here is a literal. It
    // stays before the accumulator, so no effect moves across a call.
    let preceding = |i| {
        let prev = f.layout.prev_inst(i)?;
        if d.insts[prev].opcode() == Op::Iconst {
            f.layout.prev_inst(prev)
        } else {
            Some(prev)
        }
    };
    let inner = preceding(combine)?;
    let affine = d.insts[combine].opcode() == Op::Iadd && d.insts[inner].opcode() == Op::Imul;
    let call = if affine { preceding(inner)? } else { inner };
    if !self_call(f, id, call) {
        return None;
    }
    let [value] = *d.inst_results(call) else {
        return None;
    };
    if d.value_type(value) != I64 || d.resolve_aliases(result) != d.first_result(combine) {
        return None;
    }
    // Each operator consumes the preceding result exactly once.
    let other = |i, v| match d.inst_args(i) {
        [x, y] if d.resolve_aliases(*x) == v && d.resolve_aliases(*y) != v => Some(1),
        [x, y] if d.resolve_aliases(*y) == v && d.resolve_aliases(*x) != v => Some(0),
        _ => None,
    };
    let (factor, term) = if affine {
        let scale = other(inner, value)?;
        let offset = other(combine, d.first_result(inner))?;
        if d.resolve_aliases(d.inst_args(combine)[offset]) == value {
            return None;
        }
        (Some((inner, scale)), offset)
    } else {
        (None, other(combine, value)?)
    };
    Some(Tail {
        call,
        ret,
        combine: Some(Combine {
            inst: combine,
            term,
            factor,
            op: d.insts[combine].opcode(),
            failure,
        }),
    })
}

// Preserve the identity of the ABI inputs, including loan roots. Only
// changing arguments become new block parameters. Rewrite branch operands
// and aliases as well as ordinary instruction inputs.
fn header(f: &mut Function, entry: Block, changing: &[usize]) -> (Block, Vec<BlockArg>) {
    let d = &mut f.stencil.dfg;
    let layout = &mut f.stencil.layout;
    let header = d.make_block();
    layout.split_block(header, layout.first_inst(entry).unwrap());
    let mut start = Vec::new();
    let mut substitutions = Vec::new();
    for &k in changing {
        let param = d.block_params(entry)[k];
        start.push(param.into());
        substitutions.push((param, d.append_block_param(header, d.value_type(param))));
    }
    let mut replacement = vec![None; d.num_values()];
    for b in layout.blocks() {
        for i in layout.block_insts(b) {
            for v in d.inst_values(i) {
                let root = d.resolve_aliases(v);
                if let Some(&(_, new)) = substitutions.iter().find(|&&(old, _)| old == root) {
                    replacement[v.as_u32() as usize] = Some(new);
                }
            }
            d.map_inst_values(i, |v| replacement[v.as_u32() as usize].unwrap_or(v));
        }
    }
    (header, start)
}

fn emit(
    f: &mut Function,
    changing: &[usize],
    tails: &[Tail],
    exits: &[Inst],
    combine: Option<Combine>,
) {
    let entry = f.layout.entry_block().unwrap();
    let (head, mut start) = header(f, entry, changing);
    // If every normal base case returns a positive constant, MAX as a
    // partial sum already guarantees failure on the last addition. We can
    // saturate instead of keeping a separate carry live across every call.
    // With even one zero or unknown base, MAX can be a valid final value.
    let checked = combine.is_some_and(|a| a.failure.is_some());
    let saturate = checked
        && exits.iter().all(|&ret| {
            let value = f.dfg.resolve_aliases(f.dfg.inst_args(ret)[0]);
            let cranelift_codegen::ir::ValueDef::Result(i, 0) = f.dfg.value_def(value) else {
                return false;
            };
            matches!(f.dfg.insts[i], Data::UnaryImm { opcode: Op::Iconst, imm } if imm.bits() != 0)
        });
    let state = combine.map(|_| {
        (
            f.dfg.append_block_param(head, I64),
            (checked && !saturate).then(|| f.dfg.append_block_param(head, I8)),
        )
    });
    let scale = combine
        .and_then(|a| a.factor)
        .map(|_| f.dfg.append_block_param(head, I64));
    let mut c = FuncCursor::new(f).at_bottom(entry);
    if let (Some((_, sticky)), Some(a)) = (state, combine) {
        start.push(c.ins().iconst(I64, a.identity()).into());
        if sticky.is_some() {
            start.push(c.ins().iconst(I8, 0).into());
        }
        if scale.is_some() {
            start.push(c.ins().iconst(I64, 1).into());
        }
    }
    c.ins().jump(head, &start);
    for t in tails {
        let mut args: Vec<BlockArg> = changing
            .iter()
            .map(|&k| f.dfg.inst_args(t.call)[k].into())
            .collect();
        let mut c = FuncCursor::new(f).at_inst(t.combine.map_or(t.call, |a| a.inst));
        let mut next_scale = scale;
        if let Some((sum, overflow)) = state {
            let (sum, overflow) = if let Some(a) = t.combine {
                let term = c.func.dfg.inst_args(a.inst)[a.term];
                if let (Some(s), Some((mul, k))) = (scale, a.factor) {
                    // Compose the pending map s*x + sum with m*x + term
                    // over wrapping words, outermost first. Only the
                    // two total operations move before the recursion.
                    let m = c.func.dfg.inst_args(mul)[k];
                    let offset = c.ins().imul(s, term);
                    next_scale = Some(c.ins().imul(s, m));
                    (c.ins().iadd(sum, offset), None)
                } else if a.failure.is_none() {
                    (a.total(&mut c, sum, term), None)
                } else {
                    let (next, carry) = c.ins().uadd_overflow(sum, term);
                    if let Some(bit) = overflow {
                        (next, Some(c.ins().bor(bit, carry)))
                    } else {
                        let max = c.ins().iconst(I64, -1);
                        (c.ins().select(carry, max, next), None)
                    }
                }
            } else {
                (sum, overflow)
            };
            args.push(sum.into());
            if let Some(bit) = overflow {
                args.push(bit.into());
            }
            if let Some(s) = next_scale {
                args.push(s.into());
            }
        }
        c.ins().jump(head, &args);
        f.layout.remove_inst(t.call);
        if let Some(a) = t.combine {
            f.layout.remove_inst(a.inst);
            if let Some((mul, _)) = a.factor {
                f.layout.remove_inst(mul);
            }
            if let Some((trap, _)) = a.failure {
                f.layout.remove_inst(trap);
            }
        }
        f.layout.remove_inst(t.ret);
    }
    // Every term and the final value are unsigned. Some original suffix
    // addition overflows iff the mathematical sum exceeds MAX. Carry that
    // fact without trapping until the deepest invocation actually returns.
    // Prefix effects, divergence and earlier failures thus keep their order.
    if let (Some((sum, overflow)), Some(a)) = (state, combine) {
        let loc = f.srcloc(a.failure.map_or(a.inst, |(i, _)| i));
        for &ret in exits {
            let value = f.dfg.inst_args(ret)[0];
            let mut c = FuncCursor::new(f).at_inst(ret).with_srcloc(loc);
            let answer = if let Some((_, code)) = a.failure {
                let (answer, carry) = c.ins().uadd_overflow(sum, value);
                let failed = overflow.map_or(carry, |bit| c.ins().bor(bit, carry));
                c.ins().trapnz(failed, code);
                answer
            } else {
                let value = scale.map_or(value, |s| c.ins().imul(s, value));
                a.total(&mut c, sum, value)
            };
            f.dfg.inst_args_mut(ret)[0] = answer;
        }
    }
}

pub(super) fn run(
    f: &mut Function,
    id: FuncId,
    // Slots that only hold a record for the one call they were made for.
    argument_slots: &[cranelift_codegen::ir::StackSlot],
    budget: &mut usize,
    room: &mut usize,
    sites: Option<&mut String>,
) -> (&'static str, usize) {
    let d = &f.dfg;
    let cost = d.num_insts() + d.num_values();
    if d.num_insts() > 512
        || d.num_values() > 1536
        || f.signature.params.len() > 12
        || f.signature.returns.len() > 2
    {
        return ("size", 0);
    }
    if cost > *budget {
        return ("budget", 0);
    }
    *budget -= cost;
    if f.sized_stack_slots.keys().any(|slot| !argument_slots.contains(&slot))
        || !f.dynamic_stack_slots.is_empty()
        || !f.global_values.is_empty()
    {
        return ("storage", 0);
    }
    let entry = f.layout.entry_block().unwrap();
    let params = d.block_params(entry);
    let mut tails = Vec::new();
    let mut exits = Vec::new();
    let mut combine = None;
    let mut calls = 0;
    for block in f.layout.blocks() {
        for inst in f.layout.block_insts(block) {
            calls += usize::from(self_call(f, id, inst));
        }
        let Some(ret) = f.layout.last_inst(block) else {
            continue;
        };
        if d.insts[ret].opcode() != Op::Return {
            continue;
        }
        if let Some(t) = tail(f, id, ret) {
            // The next invocation would fill the slot it reads from.
            if d.inst_args(t.call).iter().any(|&v| matches!(d.value_def(d.resolve_aliases(v)),
                cranelift_codegen::ir::ValueDef::Result(i, _) if matches!(d.insts[i], Data::StackAddr { .. })))
            {
                return ("storage", 0);
            }
            if let Some(a) = t.combine
                && let Some(prior) = combine.replace(a)
                && (prior.op != a.op
                    || prior.factor.is_some() != a.factor.is_some()
                    || a.failure.is_some())
            {
                return ("different-folds", 0);
            }
            tails.push(t);
        } else {
            exits.push(ret);
        }
    }
    if tails.is_empty() || exits.is_empty() {
        return ("no-tail", 0);
    }
    if tails.len() > 4 || exits.len() > 16 {
        return ("size", 0);
    }
    // Keep the existing base-case inliner for small branching builders
    // and arithmetic recursions with a cheap, register-only entry test.
    if calls == 2
        && tails.len() == 1
        && d.num_insts() <= 64
        && d.ext_funcs.len() == 2
        && (f.signature.returns.is_empty()
            || (combine.is_some() && super::inline::cheap_entry(f, entry)))
    {
        return ("prefer-inline", 0);
    }
    let changing: Vec<_> = (0..params.len())
        .filter(|&k| {
            tails
                .iter()
                .any(|t| d.resolve_aliases(d.inst_args(t.call)[k]) != params[k])
        })
        .collect();
    if changing.is_empty() {
        return ("same-arguments", 0);
    }
    let growth = if combine.is_some_and(|a| a.factor.is_some()) {
        3 + 4 * tails.len() + 2 * exits.len()
    } else {
        1 + tails.len()
            + if combine.is_some() {
                4 + 3 * exits.len()
            } else {
                0
            }
    };
    if growth > *room {
        return ("budget", 0);
    }
    *room -= growth;
    if let Some(s) = sites {
        use std::fmt::Write;
        for t in &tails {
            let kind = match t.combine {
                None => "tail",
                Some(a) if a.failure.is_some() => "checked-sum",
                Some(a) if a.factor.is_some() => "affine-fold",
                Some(_) => "word-fold",
            };
            if !s.is_empty() {
                s.push(',');
            }
            write!(s, "{}={kind}", t.call).unwrap();
        }
    }
    emit(f, &changing, &tails, &exits, combine);
    ("applied", tails.len())
}
