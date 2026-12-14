//! Trace the ordinary append path of a buffered byte loop and, optionally,
//! a byte whose only effect is advancing the cursor. Keep both cursors in
//! registers while the input and destination extents suffice. The original
//! loop owns other delimiters, growth, refills and errors.
use super::{AT, BYTES, END, SIZE};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        self, Block, Function, Inst, InstBuilder, InstructionData as Data, Opcode as Op, StackSlot,
        Value, ValueDef,
        condcodes::IntCC,
        types::{I8, I8X16, I64},
    },
};
use cranelift_module::DataId;
use std::collections::{BTreeMap, BTreeSet};

const WIDTH: i64 = 16;
const GROWTH: usize = 160;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Field(StackSlot, i32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Term {
    Constant(i64),
    State(Value),
    Base,
    Cursor,
    InputAddress,
    Byte,
    Consumed,
    Address(Field),
    Word(Field),
    Room(Field, Field),
    Output(Field, Field),
    Incremented(Field),
}

struct Plan {
    header: Block,
    guard: Inst,
    buffer: Value,
    limit: Value,
    borrowed_grant: Option<Value>,
    stable: Vec<(Value, i64)>,
    delimiters: Vec<u8>,
    ignore: Option<u8>,
    base: Field,
    len: Field,
    cap: Field,
}

fn definition(f: &Function, v: Value) -> Option<Inst> {
    let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(v)) else {
        return None;
    };
    Some(i)
}

fn constant(f: &Function, v: Value) -> Option<i64> {
    let Data::UnaryImm {
        opcode: Op::Iconst,
        imm,
    } = f.dfg.insts[definition(f, v)?]
    else {
        return None;
    };
    Some(imm.bits())
}

struct Walk<'a> {
    f: &'a Function,
    terms: BTreeMap<Value, Term>,
    stable: Vec<(Value, i64)>,
    keys: Vec<u8>,
    byte: Option<u8>,
    room: Option<(Field, Field)>,
    fields: Vec<Field>,
    output: Option<Field>,
    stored: bool,
    consumed: bool,
    loaded: bool,
}

impl Walk<'_> {
    fn get(&self, v: Value) -> Option<Term> {
        let v = self.f.dfg.resolve_aliases(v);
        self.terms
            .get(&v)
            .copied()
            .or_else(|| constant(self.f, v).map(Term::Constant))
    }

    fn field(&mut self, addr: Term, offset: i32) -> Option<Field> {
        let Term::Address(Field(ss, start)) = addr else {
            return None;
        };
        let at = start.checked_add(offset)?;
        if at < 0 || at % 8 != 0 || (at as u32) + 8 > self.f.sized_stack_slots[ss].size {
            return None;
        }
        Some(Field(ss, at))
    }

    // With no concrete byte, follow the path distinct from every key.
    // A concrete byte replays just its own decisions. Both walks refuse
    // every operation outside this total scalar subset.
    fn eval(&mut self, i: Inst) -> Option<Term> {
        use Term::*;
        let d = &self.f.dfg;
        let ty = d.value_type(d.first_result(i));
        match d.insts[i] {
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } if ty == I64 => Some(Constant(imm.bits())),
            Data::StackAddr {
                opcode: Op::StackAddr,
                stack_slot,
                offset,
            } => Some(Address(Field(stack_slot, i32::from(offset)))),
            Data::Load {
                opcode: Op::Load,
                arg,
                offset,
                ..
            } if !self.stored && self.output.is_none() => {
                let address = self.get(arg)?;
                if ty == I8 && address == InputAddress && i32::from(offset) == BYTES && !self.loaded
                {
                    self.loaded = true;
                    return Some(Byte);
                }
                if ty != I64 || self.fields.len() == 8 {
                    return None;
                }
                let slot = self.field(address, i32::from(offset))?;
                self.fields.push(slot);
                Some(Word(slot))
            }
            Data::Unary {
                opcode: Op::Uextend,
                arg,
            } if ty == I64 => match self.get(arg)? {
                x @ (Byte | Room(..) | Constant(0 | 1)) => Some(x),
                _ => None,
            },
            Data::Unary {
                opcode: Op::Ireduce,
                arg,
            } if ty == I8 && self.get(arg)? == Byte => Some(Byte),
            Data::Binary {
                opcode,
                args: [a, b],
            } if ty == I64 => match (opcode, self.get(a)?, self.get(b)?) {
                (Op::Iadd, Base, Cursor) => Some(InputAddress),
                (Op::Iadd, Cursor, Constant(1)) => Some(Consumed),
                (Op::Iadd, Address(Field(ss, off)), Constant(n)) => {
                    Some(Address(Field(ss, off.checked_add(n.try_into().ok()?)?)))
                }
                (Op::Iadd, Word(x), Constant(1)) => Some(Incremented(x)),
                (Op::Iadd, Word(x), Word(y)) => Some(Output(x, y)),
                (Op::Ishl, x, Constant(0)) => Some(x),
                (Op::Band, Byte, Constant(255)) => Some(Byte),
                _ => None,
            },
            Data::IntCompare {
                opcode: Op::Icmp,
                cond,
                args: [a, b],
            } if d.value_type(a) == I64 => match (cond, self.get(a)?, self.get(b)?) {
                (IntCC::UnsignedLessThan, Word(a), Word(b)) => Some(Room(a, b)),
                (IntCC::Equal | IntCC::NotEqual, Byte, Constant(c))
                    if self.keys.len() < 4 && self.fields.is_empty() =>
                {
                    let key = u8::try_from(c).ok()?;
                    self.keys.push(key);
                    let equal = self.byte == Some(key);
                    Some(Constant(i64::from(equal == (cond == IntCC::Equal))))
                }
                (IntCC::Equal, Constant(x), Constant(y)) => Some(Constant(i64::from(x == y))),
                (IntCC::NotEqual, Constant(x), Constant(y)) => Some(Constant(i64::from(x != y))),
                _ => None,
            },
            _ => None,
        }
    }

    fn write(&mut self, value: Value, base: Value, off: i32) -> Option<()> {
        use Term::*;
        let ty = self.f.dfg.value_type(value);
        match (self.get(base)?, self.get(value)?) {
            (Base, Consumed)
                if ty == I64
                    && off == AT
                    && self.loaded
                    && !self.consumed
                    && self.fields.is_empty() =>
            {
                self.consumed = true
            }
            (Output(ptr, n), Byte)
                if ty == I8
                    && off == 0
                    && self.consumed
                    && self.output.is_none()
                    && self.room?.0 == n =>
            {
                self.output = Some(ptr)
            }
            (a @ Address(_), Incremented(n))
                if ty == I64
                    && self.output.is_some()
                    && !self.stored
                    && self.room?.0 == n
                    && self.field(a, off)? == n =>
            {
                self.stored = true
            }
            _ => return None,
        }
        Some(())
    }

    fn edge(&mut self, block: Block, steps: &mut usize) -> Option<ir::BlockCall> {
        let d = &self.f.dfg;
        for i in self.f.layout.block_insts(block) {
            *steps = steps.checked_sub(1)?;
            match d.insts[i] {
                Data::Jump { destination, .. } => return Some(destination),
                Data::Brif { arg, blocks, .. } => {
                    let yes = match self.get(arg)? {
                        Term::Constant(v) => v != 0,
                        Term::State(v) if self.stable.len() < 8 => {
                            self.stable.push((v, 0));
                            false
                        }
                        Term::Room(a, b)
                            if self.output.is_none()
                                && self.room.is_none_or(|pair| pair == (a, b)) =>
                        {
                            self.room = Some((a, b));
                            true
                        }
                        _ => return None,
                    };
                    return Some(blocks[usize::from(!yes)]);
                }
                Data::Store {
                    opcode: Op::Store,
                    args: [v, a],
                    offset,
                    ..
                } => self.write(v, a, offset.into())?,
                _ => {
                    let [result] = d.inst_results(i) else {
                        return None;
                    };
                    let val = self.eval(i)?;
                    self.terms.insert(*result, val);
                }
            }
        }
        None
    }
}

fn loop_header(f: &Function, reader: Block, grant: Value) -> Option<(Block, Option<Value>)> {
    let d = &f.dfg;
    // Inlining can leave single-entry jumps, stack addresses and a load
    // of a borrowed grant between the loop test and a read. Require the
    // header to dominate the reader on every incoming edge.
    let mut target = reader;
    let mut borrowed_grant = None;
    let mut chain = vec![reader];
    let header = loop {
        let b = f.layout.prev_block(target)?;
        let last = f.layout.last_inst(b)?;
        match d.insts[last] {
            Data::Brif {
                blocks: [yes, _], ..
            } if yes.block(&d.value_lists) == target
                && f.layout.first_inst(b)? == last
                && d.block_params(b).len() <= 8 =>
            {
                break b;
            }
            Data::Jump { destination, .. }
                if destination.block(&d.value_lists) == target
                    && chain.len() < 5
                    && d.block_params(b).is_empty() =>
            {
                for i in f.layout.block_insts(b).take_while(|&i| i != last) {
                    match d.insts[i] {
                        Data::StackAddr {
                            opcode: Op::StackAddr,
                            ..
                        } => {}
                        // In a helper a shared input parameter is dereferenced
                        // at each read. Prove its address invariant and guard
                        // it against the three stores in the new loop.
                        Data::Load {
                            opcode: Op::Load,
                            arg,
                            offset,
                            ..
                        } if definition(f, grant) == Some(i)
                            && i32::from(offset) == 0
                            && borrowed_grant.is_none() =>
                        {
                            let ptr = d.resolve_aliases(arg);
                            if !matches!(d.value_def(ptr), ValueDef::Param(..)) {
                                return None;
                            }
                            borrowed_grant = Some(ptr);
                        }
                        _ => return None,
                    }
                }
                chain.push(b);
                target = b;
            }
            _ => return None,
        }
    };
    if definition(f, grant).is_some_and(|i| f.layout.inst_block(i) == Some(reader)) {
        return None;
    }
    let mut incoming = 0;
    // Count edges separately. A jump table can have many targets even in
    // a small function.
    let mut edges = f.dfg.num_insts() * 2;
    for b in f.layout.blocks() {
        let last = f.layout.last_inst(b)?;
        for e in d.insts[last].branch_destination(&d.jump_tables, &d.exception_tables) {
            edges = edges.checked_sub(1)?;
            if chain.contains(&e.block(&d.value_lists)) {
                incoming += 1;
            }
        }
    }
    (incoming == chain.len()).then_some((header, borrowed_grant))
}

fn identify(f: &Function, reader: Block, state: DataId) -> Option<Plan> {
    let d = &f.dfg;
    let guard = f.layout.last_inst(reader)?;
    let Data::Brif {
        arg,
        blocks: [edge, _],
        ..
    } = d.insts[guard]
    else {
        return None;
    };
    let Data::IntCompare {
        cond: IntCC::UnsignedLessThan,
        args: [at, limit],
        ..
    } = d.insts[definition(f, arg)?]
    else {
        return None;
    };
    let Data::Load {
        opcode: Op::Load,
        arg: buffer,
        offset,
        ..
    } = d.insts[definition(f, at)?]
    else {
        return None;
    };
    let Data::UnaryGlobalValue {
        opcode: Op::SymbolValue,
        global_value: g,
    } = d.insts[definition(f, buffer)?]
    else {
        return None;
    };
    let ir::GlobalValueData::Symbol {
        name: ir::ExternalName::User(r),
        offset: delta,
        ..
    } = f.global_values[g]
    else {
        return None;
    };
    let n = &f.params.user_named_funcs()[r];
    if n.namespace != 1 || n.index != state.as_u32() || delta.bits() != 0 || i32::from(offset) != AT
    {
        return None;
    }
    let Data::Ternary {
        opcode: Op::Select,
        args: [granted, end, zero],
    } = d.insts[definition(f, limit)?]
    else {
        return None;
    };
    let Data::Load {
        opcode: Op::Load,
        arg: other,
        offset,
        ..
    } = d.insts[definition(f, end)?]
    else {
        return None;
    };
    if buffer != other
        || i32::from(offset) != END
        || constant(f, zero) != Some(0)
        || d.value_type(at) != I64
        || d.value_type(end) != I64
        || !d.block_params(reader).is_empty()
    {
        return None;
    }
    let Data::IntCompare {
        opcode: Op::Icmp,
        cond: IntCC::Equal,
        args: [grant, eight],
    } = d.insts[definition(f, granted)?]
    else {
        return None;
    };
    if constant(f, eight) != Some(8) || d.value_type(grant) != I64 {
        return None;
    }
    let (header, borrowed_grant) = loop_header(f, reader, grant)?;
    for i in f.layout.block_insts(reader) {
        if !matches!(
            d.insts[i].opcode(),
            Op::Iconst | Op::SymbolValue | Op::Band | Op::Select | Op::Icmp | Op::Brif
        ) && i != definition(f, at)?
            && i != definition(f, end)?
        {
            return None;
        }
    }
    // Read a fresh cursor and limit on every iteration.
    if [at, end, limit, arg]
        .iter()
        .any(|&v| definition(f, v).and_then(|i| f.layout.inst_block(i)) != Some(reader))
    {
        return None;
    }
    let trace = |byte| -> Option<Walk<'_>> {
        let mut edge = edge;
        let mut w = Walk {
            f,
            terms: BTreeMap::from([(buffer, Term::Base), (at, Term::Cursor)]),
            stable: Vec::new(),
            keys: Vec::new(),
            byte,
            room: None,
            fields: Vec::new(),
            output: None,
            stored: false,
            consumed: false,
            loaded: false,
        };
        for &p in d.block_params(header) {
            if d.value_type(p) != I64 {
                return None;
            }
            w.terms.insert(p, Term::State(p));
        }
        if edge.args(&d.value_lists).count() != 1
            || edge.args(&d.value_lists).next()?.as_value()? != at
        {
            return None;
        }
        let mut seen = BTreeSet::from([reader]);
        let mut steps = 96;
        loop {
            let next = edge.block(&d.value_lists);
            if !seen.insert(next) || seen.len() > 32 || d.block_params(next).len() > 12 {
                return None;
            }
            for (&p, a) in d.block_params(next).iter().zip(edge.args(&d.value_lists)) {
                let term = w.get(a.as_value()?)?;
                if next == header {
                    match term {
                        Term::State(v) if v == p => {}
                        Term::Constant(c) => w.stable.push((p, c)),
                        _ => return None,
                    }
                } else {
                    w.terms.insert(p, term);
                }
            }
            if next == header {
                break;
            }
            edge = w.edge(next, &mut steps)?;
        }

        w.stable.sort_unstable();
        w.stable.dedup();
        Some(w)
    };
    let w = trace(None)?;
    let base = w.output?;
    let (len, cap) = w.room?;
    if !w.stored
        || w.keys.is_empty()
        || base == len
        || base == cap
        || len == cap
        || base.0 != len.0
        || base.0 != cap.0
        || !w.fields.iter().all(|v| [base, len, cap].contains(v))
    {
        return None;
    }
    // A separate walk with a known delimiter may prove that its entire
    // effect is advancing the input cursor. No extra state guard, load
    // from the descriptor, or append is allowed on that path.
    let ignore = w.keys.iter().copied().find(|&k| {
        trace(Some(k)).is_some_and(|other| {
            other.consumed
                && other.output.is_none()
                && other.fields.is_empty()
                && other.stable.iter().all(|fact| w.stable.contains(fact))
        })
    });
    if w.stable.len() > 4 {
        return None;
    }
    Some(Plan {
        header,
        guard,
        buffer,
        limit,
        borrowed_grant,
        stable: w.stable,
        delimiters: w.keys,
        ignore,
        base,
        len,
        cap,
    })
}

// The destination cannot overlap the descriptor or the private input state.
// With those dependences excluded, the two induction variables can stay
// private until the first interesting byte, refill or capacity boundary.
fn emit(f: &mut Function, p: Plan) {
    let [
        gate,
        check,
        room,
        address,
        scan,
        full,
        lane,
        append,
        advance,
        next,
        finish,
    ] = [(); 11].map(|_| {
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        b
    });
    let at = f.dfg.append_block_param(gate, I64);
    let offset = f.dfg.append_block_param(scan, I64);
    let kept = f.dfg.append_block_param(scan, I64);
    let pos = f.dfg.append_block_param(lane, I64);
    let wrote = f.dfg.append_block_param(lane, I64);
    let length = f.dfg.append_block_param(advance, I64);
    let filled = f.dfg.append_block_param(next, I64);
    let d = &mut f.dfg;
    let Data::Brif { blocks, .. } = &mut d.insts[p.guard] else {
        unreachable!()
    };
    let scalar = blocks[0].block(&d.value_lists);
    blocks[0].set_block(gate, &mut d.value_lists);
    let header_args: Vec<ir::BlockArg> =
        d.block_params(p.header).iter().map(|&v| v.into()).collect();
    let size = i64::from(f.sized_stack_slots[p.base.0].size);
    let mem = ir::MemFlagsData::new();
    let mut c = FuncCursor::new(f).at_bottom(gate);
    let left = c.ins().isub(p.limit, at);
    let mut ok = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, left, WIDTH);
    // A borrowed grant must also be stable when we only skip bytes.
    if let Some(ptr) = p.borrowed_grant {
        let end = c.ins().iadd_imm_s(ptr, 8);
        let past = c.ins().iadd_imm_s(p.buffer, BYTES as i64 + SIZE as i64);
        let below = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, p.buffer);
        let above = c.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, ptr, past);
        let disjoint = c.ins().bor(below, above);
        ok = c.ins().band(ok, disjoint);
    }
    for (v, expected) in p.stable {
        let same = c.ins().icmp_imm_s(IntCC::Equal, v, expected);
        ok = c.ins().band(ok, same);
    }
    c.ins().brif(ok, check, &[], scalar, &[at.into()]);

    // Prove that the first ordinary iteration actually consults the
    // descriptor before loading even its length or capacity.
    let mut c = FuncCursor::new(f).at_bottom(check);
    let src = c.ins().iadd(p.buffer, at);
    let first = c.ins().uload8(I64, mem, src, BYTES);
    let mut regular = None;
    for &k in &p.delimiters {
        let ne = c.ins().icmp_imm_s(IntCC::NotEqual, first, i64::from(k));
        regular = Some(match regular {
            Some(prev) => c.ins().band(prev, ne),
            None => ne,
        });
    }
    if let Some(k) = p.ignore {
        // Consecutive separators need no valid output descriptor.
        let check_group = c.func.dfg.make_block();
        let skip = c.func.dfg.make_block();
        c.func.layout.append_block(check_group);
        c.func.layout.append_block(skip);
        c.ins().brif(regular.unwrap(), room, &[], check_group, &[]);
        c.goto_bottom(check_group);
        let group = c.ins().load(I8X16, mem, src, BYTES);
        let value = c.ins().iconst(I8, i64::from(k));
        let key = c.ins().splat(I8X16, value);
        let equal = c.ins().icmp(IntCC::Equal, group, key);
        let all = c.ins().vall_true(equal);
        c.ins().brif(all, skip, &[], scalar, &[at.into()]);
        c.goto_bottom(skip);
        let consumed = c.ins().iadd_imm_s(at, WIDTH);
        c.ins().store(mem, consumed, p.buffer, AT);
        c.ins().jump(p.header, &header_args);
    } else {
        c.ins()
            .brif(regular.unwrap(), room, &[], scalar, &[at.into()]);
    }
    let mut c = FuncCursor::new(f).at_bottom(room);
    let stack = c.ins().stack_addr(I64, p.base.0, 0);
    let len = c.ins().load(I64, mem, stack, p.len.1);
    let cap = c.ins().load(I64, mem, stack, p.cap.1);
    let valid = c.ins().icmp(IntCC::UnsignedLessThan, len, cap);
    let spare = c.ins().isub(cap, len);
    let fits = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, spare, WIDTH);
    let safe = c.ins().band(valid, fits);
    c.ins().brif(safe, address, &[], scalar, &[at.into()]);
    let mut c = FuncCursor::new(f).at_bottom(address);
    let data = c.ins().load(I64, mem, stack, p.base.1);
    let dst = c.ins().iadd(data, len);
    let span = c.ins().umin(left, spare);
    let end = c.ins().iadd(dst, span);
    let mut disjoint = c.ins().icmp(IntCC::UnsignedGreaterThan, end, dst);
    for (base, n) in [(stack, size), (p.buffer, i64::from(BYTES) + SIZE as i64)] {
        let after = c.ins().iadd_imm_s(base, n);
        let above = c.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, dst, after);
        let below = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, base);
        let outside = c.ins().bor(above, below);
        disjoint = c.ins().band(disjoint, outside);
    }
    if let Some(ptr) = p.borrowed_grant {
        let past = c.ins().iadd_imm_s(ptr, 8);
        for (start, stop) in [(dst, end), (stack, c.ins().iadd_imm_s(stack, size))] {
            let below = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, past, start);
            let above = c.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, ptr, stop);
            let outside = c.ins().bor(above, below);
            disjoint = c.ins().band(disjoint, outside);
        }
    }
    let zero = c.ins().iconst(I64, 0);
    c.ins().brif(
        disjoint,
        scan,
        &[zero.into(), zero.into()],
        scalar,
        &[at.into()],
    );

    let mut c = FuncCursor::new(f).at_bottom(scan);
    let from = c.ins().iadd(src, offset);
    let to = c.ins().iadd(dst, kept);
    let step = c.ins().iadd_imm_s(offset, WIDTH);
    let bytes = c.ins().load(I8X16, mem, from, BYTES);
    let mut hit = None;
    for &k in &p.delimiters {
        let v = c.ins().iconst(I8, i64::from(k));
        let key = c.ins().splat(I8X16, v);
        let eq = c.ins().icmp(IntCC::Equal, bytes, key);
        hit = Some(match hit {
            None => eq,
            Some(other) => c.ins().bor(other, eq),
        });
    }
    let hit = hit.unwrap();
    let special = c.ins().vany_true(hit);
    c.ins()
        .brif(special, lane, &[offset.into(), kept.into()], full, &[]);
    let mut c = FuncCursor::new(f).at_bottom(full);
    c.ins().store(mem, bytes, to, 0);
    let all = c.ins().iadd_imm_s(kept, WIDTH);
    c.ins().jump(next, &[all.into()]);

    // A mixed group runs once with private cursors. Never pay the
    // descriptor and alias checks again for each successive delimiter.
    let mut c = FuncCursor::new(f).at_bottom(lane);
    let ptr = c.ins().iadd(src, pos);
    let byte = c.ins().uload8(I64, mem, ptr, BYTES);
    let mut stop = None;
    for &k in &p.delimiters {
        if Some(k) == p.ignore {
            continue;
        }
        let eq = c.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(k));
        stop = Some(match stop {
            Some(x) => c.ins().bor(x, eq),
            None => eq,
        });
    }
    if let Some(stop) = stop {
        let check = c.func.dfg.make_block();
        let resume = c.func.dfg.make_block();
        c.func.layout.append_block(check);
        c.func.layout.append_block(resume);
        c.ins().brif(stop, resume, &[], check, &[]);
        // Leave this exceptional byte unconsumed for the original path.
        c.goto_bottom(resume);
        let consumed = c.ins().iadd(at, pos);
        let written = c.ins().iadd(len, wrote);
        c.ins().store(mem, consumed, p.buffer, AT);
        c.ins().store(mem, written, stack, p.len.1);
        c.ins().jump(scalar, &[consumed.into()]);
        c.goto_bottom(check);
    }
    if let Some(k) = p.ignore {
        let discard = c.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(k));
        c.ins().brif(discard, advance, &[wrote.into()], append, &[]);
    } else {
        c.ins().jump(append, &[]);
    }
    let mut c = FuncCursor::new(f).at_bottom(append);
    let destination = c.ins().iadd(dst, wrote);
    c.ins().istore8(mem, byte, destination, 0);
    let one_more = c.ins().iadd_imm_s(wrote, 1);
    c.ins().jump(advance, &[one_more.into()]);
    let mut c = FuncCursor::new(f).at_bottom(advance);
    let later = c.ins().iadd_imm_s(pos, 1);
    let pending = c.ins().icmp(IntCC::UnsignedLessThan, later, step);
    c.ins().brif(
        pending,
        lane,
        &[later.into(), length.into()],
        next,
        &[length.into()],
    );
    let mut c = FuncCursor::new(f).at_bottom(next);
    let remaining = c.ins().isub(span, step);
    let more = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, remaining, WIDTH);
    c.ins()
        .brif(more, scan, &[step.into(), filled.into()], finish, &[]);

    // At either extent boundary re-enter through the full loop test.
    let mut c = FuncCursor::new(f).at_bottom(finish);
    let consumed = c.ins().iadd(at, step);
    let written = c.ins().iadd(len, filled);
    c.ins().store(mem, consumed, p.buffer, AT);
    c.ins().store(mem, written, stack, p.len.1);
    c.ins().jump(p.header, &header_args);
}

pub(in crate::compiler::native) fn copy_runs(
    f: &mut Function,
    state: DataId,
    budget: &mut usize,
    growth: &mut usize,
) -> (&'static str, usize) {
    let n = f.dfg.num_insts();
    if !(20..=2048).contains(&n) {
        return ("size", 0);
    }
    if *budget < n || *growth < GROWTH {
        return ("budget", 0);
    }
    *budget -= n;
    let mut found = None;
    let mut attempts = 0;
    for block in f.layout.blocks() {
        if !f
            .layout
            .block_insts(block)
            .any(|i| f.dfg.insts[i].opcode() == Op::SymbolValue)
        {
            continue;
        }
        // Bound the predecessor walk as well as symbolic evaluation.
        let cost = 512 + 2 * n;
        if attempts == 4 || *budget < cost {
            break;
        }
        attempts += 1;
        *budget -= cost;
        if let Some(plan) = identify(f, block, state) {
            found = Some(plan);
            break;
        }
    }
    let Some(plan) = found else {
        return ("no-match", 0);
    };
    emit(f, plan);
    *growth -= GROWTH;
    ("applied", 1)
}
