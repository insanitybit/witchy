//! Trace the ordinary append path of a buffered byte loop and, optionally,
//! a byte whose only effect is advancing the cursor. Keep both cursors in
//! registers while the input and destination extents suffice. The original
//! loop owns other delimiters, growth, refills and errors.
use super::{AT, BYTES, END, SIZE};
use cranelift_codegen::ir::{
    self, Block, Function, Inst, InstructionData as Data, Opcode as Op, StackSlot, Value, ValueDef,
    condcodes::IntCC,
    types::{I8, I64},
};
use cranelift_module::DataId;
use std::collections::{BTreeMap, BTreeSet};

const GROWTH: usize = 256;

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
    byte_offset: i32,
}

impl<'a> Walk<'a> {
    fn new(
        f: &'a Function,
        header: Block,
        base: Value,
        cursor: Value,
        byte: Option<u8>,
        buffered: bool,
    ) -> Self {
        let mut terms: BTreeMap<_, _> = f
            .dfg
            .block_params(header)
            .iter()
            .map(|&p| (p, Term::State(p)))
            .collect();
        terms.insert(base, Term::Base);
        terms.insert(cursor, Term::Cursor);
        Self {
            f,
            terms,
            stable: Vec::new(),
            keys: Vec::new(),
            byte,
            room: None,
            fields: Vec::new(),
            output: None,
            stored: false,
            // Only a buffered stream needs a separate cursor store.
            consumed: !buffered,
            loaded: false,
            byte_offset: if buffered { BYTES } else { 0 },
        }
    }

    // Follow one scalar iteration. Every header argument must either
    // survive unchanged, advance the slice cursor by one, or (for a
    // stream) be fixed by a checked entry guard.
    fn trace(
        &mut self,
        header: Block,
        reader: Block,
        mut edge: ir::BlockCall,
        cursor: Option<Value>,
    ) -> Option<()> {
        let d = &self.f.dfg;
        let pool = &d.value_lists;
        let mut seen = BTreeSet::from([reader]);
        let mut steps = 96;
        loop {
            let next = edge.block(pool);
            let params = d.block_params(next);
            if !seen.insert(next)
                || seen.len() > 32
                || params.len() > 12
                || params.len() != edge.len(pool)
            {
                return None;
            }
            for (&p, a) in params.iter().zip(edge.args(pool)) {
                let term = self.get(a.as_value()?)?;
                if next != header {
                    self.terms.insert(p, term);
                } else if cursor == Some(p) {
                    if term != Term::Consumed {
                        return None;
                    }
                } else if term != self.get(p)? {
                    let Term::Constant(c) = term else {
                        return None;
                    };
                    self.stable.push((p, c));
                }
            }
            if next == header {
                break;
            }
            edge = self.edge(next, &mut steps)?;
        }
        self.stable.sort_unstable();
        self.stable.dedup();
        Some(())
    }

    fn descriptor(&self) -> Option<(Field, Field, Field)> {
        let base = self.output?;
        let (len, cap) = self.room?;
        if !self.loaded
            || !self.stored
            || base == len
            || base == cap
            || len == cap
            || base.0 != len.0
            || base.0 != cap.0
            || !self.fields.iter().all(|v| [base, len, cap].contains(v))
        {
            return None;
        }
        Some((base, len, cap))
    }

    fn get(&self, v: Value) -> Option<Term> {
        let v = self.f.dfg.resolve_aliases(v);
        // Value numbering can leave the slot address in a dominator
        // outside the traced path. Only recover the address itself.
        // Its contents still require a load on the path.
        self.terms.get(&v).copied().or_else(|| match self.f.dfg.insts[definition(self.f, v)?] {
            Data::UnaryImm { opcode: Op::Iconst, imm } => Some(Term::Constant(imm.bits())),
            Data::StackAddr { opcode: Op::StackAddr, stack_slot, offset } =>
                Some(Term::Address(Field(stack_slot, i32::from(offset)))),
            _ => None,
        })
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
                if ty == I8
                    && address == InputAddress
                    && i32::from(offset) == self.byte_offset
                    && !self.loaded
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
    if d.block_params(header)
        .iter()
        .any(|&p| d.value_type(p) != I64)
        || edge.len(&d.value_lists) != 1
        || edge.args(&d.value_lists).next()?.as_value()? != at
    {
        return None;
    }
    let trace = |byte| -> Option<Walk<'_>> {
        let mut w = Walk::new(f, header, buffer, at, byte, true);
        w.trace(header, reader, edge, None)?;
        Some(w)
    };
    let w = trace(None)?;
    let (base, len, cap) = w.descriptor()?;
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

mod emit;
pub(in crate::compiler::native) mod filtered;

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
    let before = f.dfg.num_insts();
    emit::emit(f, plan);
    debug_assert!(f.dfg.num_insts() - before <= GROWTH);
    *growth -= GROWTH;
    ("applied", 1)
}
