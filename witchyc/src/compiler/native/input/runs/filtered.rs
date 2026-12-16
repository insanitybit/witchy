//! Copy a run of bytes whose only effect is a spare-capacity append.
//! The checked byte-pair filter supplies a sufficient condition for one
//! result of a pure helper. After inlining, trace that result to the latch.
//! The scalar path retains growth, calls, failures and all short tails.
use super::{
    Block, Data, Field, Function, I64, Inst, IntCC, Op, Value, ValueDef, Walk, definition, ir,
};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    flowgraph::ControlFlowGraph,
    ir::{
        Endianness, InstBuilder, MemFlagsData,
        types::{I8X16, I16, I16X8},
    },
};

pub(in crate::compiler::native) const GROWTH: usize = 160;
const WIDTH: i64 = 16;

// The identity of a single guarded call in the original function. The
// arguments and terminators must still belong to that CFG after inlining
// and simplification. Sites are never carried into a copy of a function.
#[derive(Clone, Copy)]
pub(in crate::compiler::native) struct Site {
    pub base: Value,
    pub len: Value,
    pub cursor: Value,
    pub mask: Value,
    pub mixed: bool,
    pub guard: Inst,
    pub eligible: Value,
    pub bytes: Value,
    pub branch: Inst,
    pub skip: Value,
}

struct Plan {
    site: Site,
    header: Block,
    base: Field,
    len: Field,
    cap: Field,
    source: MemFlagsData,
}

fn branch(f: &Function, b: Block, test: Option<Value>) -> Option<(Value, ir::BlockCall)> {
    let d = &f.dfg;
    let term = f.layout.last_inst(b)?;
    let Data::Brif { arg, blocks, .. } = d.insts[term] else {
        return None;
    };
    if test.is_some_and(|x| d.resolve_aliases(arg) != d.resolve_aliases(x)) {
        return None;
    }
    Some((d.resolve_aliases(arg), blocks[0]))
}

// None of the iterations subsumed by a copy may skip a call, trap,
// write or additional read before reaching the proven result.
fn pure(f: &Function, b: Block, read: Option<Inst>) -> bool {
    f.layout.block_insts(b).all(|i| {
        Some(i) == read
            || matches!(
                f.dfg.insts[i].opcode(),
                Op::Iconst
                    | Op::Band
                    | Op::Uextend
                    | Op::Ireduce
                    | Op::Icmp
                    | Op::Iadd
                    | Op::Isub
                    | Op::Bitcast
                    | Op::Splat
                    | Op::VanyTrue
                    | Op::Select
                    | Op::Brif
            )
    })
}

fn identify(f: &Function, mut s: Site) -> Option<Plan> {
    let d = &f.dfg;
    let pool = &d.value_lists;
    for v in [
        &mut s.cursor,
        &mut s.base,
        &mut s.len,
        &mut s.mask,
        &mut s.eligible,
        &mut s.bytes,
        &mut s.skip,
    ] {
        if !d.value_is_valid(*v) {
            return None;
        }
        *v = d.resolve_aliases(*v);
        if !d.value_is_attached(*v) {
            return None;
        }
    }
    let entry = f.layout.entry_block()?;
    let ValueDef::Param(header, _) = d.value_def(s.cursor) else {
        return None;
    };
    let params = d.block_params(header);
    if header == entry
        || s.cursor == s.base
        || s.cursor == s.len
        || params.len() > 12
        || !d.block_params(entry).contains(&s.mask)
        || [s.base, s.len]
            .iter()
            .any(|v| !params.contains(v) && !d.block_params(entry).contains(v))
        || [s.cursor, s.len, s.base, s.mask]
            .iter()
            .any(|&v| d.value_type(v) != I64)
        || d.value_type(s.bytes) != I16
        || !d.inst_is_valid(s.guard)
        || !d.inst_is_valid(s.branch)
    {
        return None;
    }
    let guard = f.layout.inst_block(s.guard)?;
    let reader = f.layout.inst_block(s.branch)?;
    let (mut test, start) = branch(f, header, None)?;
    if let Data::Unary {
        opcode: Op::Uextend,
        arg,
    } = d.insts[definition(f, test)?]
    {
        test = arg;
    }
    let Data::IntCompare {
        cond: IntCC::UnsignedLessThan,
        args,
        ..
    } = d.insts[definition(f, test)?]
    else {
        return None;
    };
    let (_, read) = branch(f, guard, Some(s.eligible))?;
    let (_, edge) = branch(f, reader, Some(s.skip))?;
    let load = definition(f, s.bytes)?;
    let Data::Load {
        opcode: Op::Load,
        arg,
        offset,
        flags,
    } = d.insts[load]
    else {
        return None;
    };
    let Data::Binary {
        opcode: Op::Iadd,
        args: addr,
    } = d.insts[definition(f, arg)?]
    else {
        return None;
    };
    if args.map(|v| d.resolve_aliases(v)) != [s.cursor, s.len]
        || addr.map(|v| d.resolve_aliases(v)) != [s.base, s.cursor]
        || i32::from(offset) != 0
        || f.layout.inst_block(load) != Some(reader)
        || start.block(pool) != guard
        || read.block(pool) != reader
        || f.layout.last_inst(guard)? != s.guard
        || f.layout.last_inst(reader)? != s.branch
        || start.len(pool) != 0
        || read.len(pool) != 0
        || edge.len(pool) != 0
        || !pure(f, header, None)
        || !pure(f, guard, None)
        || !pure(f, reader, Some(load))
    {
        return None;
    }
    let cfg = ControlFlowGraph::with_function(f);
    if [guard, reader]
        .iter()
        .any(|&b| b == entry || cfg.pred_iter(b).count() != 1)
    {
        return None;
    }
    let mut walk = Walk::new(f, header, s.base, s.cursor, None, false);
    walk.trace(header, reader, edge, Some(s.cursor))?;
    let (base, len, cap) = walk.descriptor()?;
    if !walk.stable.is_empty() || !walk.keys.is_empty() {
        return None;
    }
    let source = MemFlagsData::new().with_alias_region(d.mem_flags[flags].alias_region());
    Some(Plan {
        site: s,
        header,
        base,
        len,
        cap,
        source,
    })
}

pub(in crate::compiler::native) fn run(f: &mut Function, site: Site) -> &'static str {
    let Some(plan) = identify(f, site) else {
        return "no-match";
    };
    let before = f.dfg.num_insts();
    emit(f, plan);
    debug_assert!(f.dfg.num_insts() - before <= GROWTH);
    "applied"
}

fn emit(f: &mut Function, p: Plan) {
    let s = p.site;
    let [gate, address, scan, write, stop, finish] = [(); 6].map(|_| {
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        b
    });
    let pos = f.dfg.append_block_param(scan, I64);
    let used = f.dfg.append_block_param(finish, I64);
    let d = &mut f.dfg;
    let Data::Brif { blocks, .. } = &mut d.insts[s.branch] else {
        unreachable!()
    };
    let scalar = blocks[0].block(&d.value_lists);
    blocks[0].set_block(gate, &mut d.value_lists);
    let params = d.block_params(p.header).to_vec();
    let size = f.sized_stack_slots[p.base.0].size;
    let mem = MemFlagsData::new();
    let mut c = FuncCursor::new(f).at_bottom(gate);
    // We are on the proven result edge. The current scalar iteration
    // consults length and capacity unconditionally. Preserve that order.
    let stack = c.ins().stack_addr(I64, p.len.0, 0);
    let len = c.ins().load(I64, mem, stack, p.len.1);
    let cap = c.ins().load(I64, mem, stack, p.cap.1);
    let room = c.ins().icmp(IntCC::UnsignedLessThan, len, cap);
    let free = c.ins().isub(cap, len);
    let avail = c.ins().isub(s.len, s.cursor);
    let last = c.ins().iadd_imm_s(avail, -1);
    let limit = c.ins().umin(free, last);
    let fits = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, limit, WIDTH);
    let can_copy = c.ins().band(room, fits);
    c.ins().brif(can_copy, address, &[], scalar, &[]);
    c.goto_bottom(address);
    let data = c.ins().load(I64, mem, stack, p.base.1);
    let start = c.ins().iadd(data, len);
    let past = c.ins().iadd(start, limit);
    let src = c.ins().iadd(s.base, s.cursor);
    let after = c.ins().iadd(src, limit);
    let end = c.ins().iadd_imm_s(after, 1);
    let stack_end = c.ins().iadd_imm_s(stack, i64::from(size));
    let a = c.ins().icmp(IntCC::UnsignedLessThan, start, past);
    let b = c.ins().icmp(IntCC::UnsignedLessThan, src, end);
    let mut safe = c.ins().band(a, b);
    for (x, y, u, v) in [
        (src, end, start, past),
        (src, end, stack, stack_end),
        (start, past, stack, stack_end),
    ] {
        let left = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, y, u);
        let right = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, v, x);
        let disjoint = c.ins().bor(left, right);
        safe = c.ins().band(safe, disjoint);
    }
    let mask = if s.mixed {
        let high = c.ins().band_imm_s(s.mask, 0xff00_ff00_ff00_ff00_u64 as i64);
        let short = c.ins().iconst(I16, 255);
        let pair = c.ins().iconst(I16, -1);
        let select = c.ins().select(high, pair, short);
        Some(c.ins().splat(I16X8, select))
    } else {
        None
    };
    let keys = [0, 16, 32, 48].map(|shift| {
        let n = c.ins().ushr_imm_s(s.mask, shift);
        let n = c.ins().ireduce(I16, n);
        c.ins().splat(I16X8, n)
    });
    let zero = c.ins().iconst(I64, 0);
    c.ins().brif(safe, scan, &[zero.into()], scalar, &[]);
    c.goto_bottom(scan);
    // The two overlapping loads cover each possible pair start once.
    let ptr = c.ins().iadd(src, pos);
    let first = c.ins().load(I8X16, p.source, ptr, 0);
    let second = c.ins().load(I8X16, p.source, ptr, 1);
    let flags = mem.with_endianness(Endianness::Little);
    let [even, odd] = [first, second].map(|bytes| {
        let mut pairs = c.ins().bitcast(I16X8, flags, bytes);
        if let Some(mask) = mask {
            pairs = c.ins().band(pairs, mask);
        }
        keys.map(|key| c.ins().icmp(IntCC::Equal, pairs, key))
            .into_iter()
            .reduce(|a, b| c.ins().bor(a, b))
            .unwrap()
    });
    let both = c.ins().bor(even, odd);
    let hit = c.ins().vany_true(both);
    c.ins().brif(hit, stop, &[], write, &[]);
    c.goto_bottom(write);
    let dst = c.ins().iadd(start, pos);
    c.ins().store(mem, first, dst, 0);
    let next = c.ins().iadd_imm_s(pos, WIDTH);
    let remaining = c.ins().isub(limit, next);
    let more = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, remaining, WIDTH);
    c.ins()
        .brif(more, scan, &[next.into()], finish, &[next.into()]);
    c.goto_bottom(stop);
    // Interleave the even and odd predicates in memory order. Copy only
    // the proven prefix, including when the first hit is in a later group.
    let low = c.ins().iconst(I16, 255);
    let even_bytes = c.ins().splat(I16X8, low);
    let hits = c.ins().bitselect(even_bytes, even, odd);
    let hits = c.ins().bitcast(I8X16, flags, hits);
    let bits = c.ins().vhigh_bits(I16, hits);
    let first_hit = c.ins().ctz(bits);
    let n = c.ins().uextend(I64, first_hit);
    let total = c.ins().iadd(pos, n);
    let target = c.ins().iadd(start, pos);
    // Two overlapping stores of size k cover every prefix in [k, 2*k).
    for ty in [I64, ir::types::I32, I16, ir::types::I8] {
        let [copy, smaller] = [(); 2].map(|_| {
            let b = c.func.dfg.make_block();
            c.func.layout.append_block(b);
            b
        });
        let k = i64::from(ty.bytes());
        let fits = c.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, n, k);
        c.ins().brif(fits, copy, &[], smaller, &[]);
        c.goto_bottom(copy);
        let left = c.ins().load(ty, p.source, ptr, 0);
        c.ins().store(mem, left, target, 0);
        if k != 1 {
            let off = c.ins().iadd_imm_s(n, -k);
            let at = c.ins().iadd(ptr, off);
            let last = c.ins().iadd(target, off);
            let right = c.ins().load(ty, p.source, at, 0);
            c.ins().store(mem, right, last, 0);
        }
        c.ins().jump(finish, &[total.into()]);
        c.goto_bottom(smaller);
    }
    c.ins().brif(pos, finish, &[pos.into()], scalar, &[]);
    c.goto_bottom(finish);
    let count = c.ins().iadd(len, used);
    let cursor = c.ins().iadd(s.cursor, used);
    c.ins().store(mem, count, stack, p.len.1);
    let args: Vec<ir::BlockArg> = params
        .into_iter()
        .map(|v| if v == s.cursor { cursor } else { v })
        .map(Into::into)
        .collect();
    c.ins().jump(p.header, &args);
}
