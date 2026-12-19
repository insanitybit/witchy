//! Tabulate a private byte classifier after helper inlining and range
//! simplification. Every input must reach a byte result using only known
//! operations. Keep arguments and the ordinary function body intact.
use super::{Diagnostic, error};
use cranelift_codegen::ir::{
    ExternalName, Function, GlobalValueData, InstructionData as Data, Opcode as Op, Value,
    types::{I8, I64},
};
use cranelift_module::{DataDescription, DataId, Module};
use std::{
    cell::{Cell, OnceCell},
    collections::BTreeMap,
    sync::Arc,
};

mod packed;

pub(super) struct Table {
    bytes: [u8; 256],
    id: Cell<Option<DataId>>,
    packed: OnceCell<Option<packed::Pages>>,
}

impl Table {
    // Only an actual caller needs object data. Each module owns its tables.
    pub(super) fn data(&self, module: &mut impl Module, tables: &mut super::ranges::Tables) -> Result<DataId, Diagnostic> {
        if let Some(id) = self.id.get() {
            return Ok(id);
        }
        let id = module.declare_anonymous_data(false, false).map_err(error)?;
        let mut data = DataDescription::new();
        data.define(Box::new(self.bytes));
        module.define_data(id, &data).map_err(error)?;
        tables.record(id, &self.bytes, 256);
        self.id.set(Some(id));
        Ok(id)
    }
}

// A symbolic address can only advance within one immutable literal.
// Never convert addresses to integers or consult compiler process memory.
#[derive(Clone, Copy)]
enum Atom<'a> {
    Unknown,
    Word(u64),
    Literal(&'a [u8]),
}

impl Atom<'_> {
    fn word(self) -> Option<u64> {
        match self {
            Self::Word(n) => Some(n),
            _ => None,
        }
    }
}

fn evaluate<'a>(
    f: &Function,
    symbols: &[Atom<'a>],
    values: &mut [Atom<'a>],
    input: u8,
    budget: &mut usize,
) -> Option<u8> {
    use Atom::*;
    let d = &f.dfg;
    let id = |v: Value| d.resolve_aliases(v).as_u32() as usize;
    let mut block = f.layout.entry_block()?;
    let mut seen = 0_u64;
    // Reuse scratch across inputs. In this SSA body, a value's definition
    // must execute on every path to a use, including block arguments.
    values[id(d.block_params(block)[0])] = Word(input.into());
    'visit: loop {
        seen |= 1_u64.checked_shl(block.as_u32())?;
        for inst in f.layout.block_insts(block) {
            *budget = budget.checked_sub(1)?;
            let word = |v| values[id(v)].word();
            let data = &d.insts[inst];
            let dest = match *data {
                Data::Brif { arg, blocks, .. } => Some(blocks[usize::from(word(arg)? == 0)]),
                Data::Jump { destination, .. } => Some(destination),
                Data::MultiAry {
                    opcode: Op::Return, ..
                } => {
                    let &[v] = d.inst_args(inst) else { return None };
                    // The native carrier is an i64 even for a narrow
                    // result. Wider return types require this exact fit.
                    return word(v)?.try_into().ok();
                }
                Data::CondTrap {
                    opcode: Op::Trapnz,
                    arg,
                    ..
                } if word(arg)? == 0 => continue,
                _ => None,
            };
            if let Some(call) = dest {
                block = call.block(&d.value_lists);
                if seen & 1_u64.checked_shl(block.as_u32())? != 0 {
                    return None;
                }
                let params = d.block_params(block);
                *budget = budget.checked_sub(params.len())?;
                // Acyclic path. No incoming argument can be defined by
                // the destination. A simultaneous assignment is redundant.
                for (&p, a) in params.iter().zip(call.args(&d.value_lists)) {
                    values[id(p)] = values[id(a.as_value()?)];
                }
                continue 'visit;
            }
            let &[result] = d.inst_results(inst) else {
                return None;
            };
            let ty = d.value_type(result);
            if !ty.is_int() || ty.bits() > 64 {
                return None;
            }
            let value = match *data {
                Data::UnaryImm {
                    opcode: Op::Iconst,
                    imm,
                } => Word(imm.bits() as u64),
                Data::Unary {
                    opcode: Op::Uextend | Op::Ireduce,
                    arg,
                } => Word(word(arg)?),
                Data::IntCompare {
                    cond, args: [a, b], ..
                } => Word(super::scalar::compare(
                    cond,
                    d.value_type(a).bits(),
                    word(a)? as i64,
                    word(b)? as i64,
                )? as u64),
                Data::Binary {
                    opcode: Op::Iadd,
                    args: [a, b],
                } if ty == I64 => match (values[id(a)], values[id(b)]) {
                    (Literal(bytes), Word(n)) | (Word(n), Literal(bytes)) => {
                        Literal(bytes.get(usize::try_from(n).ok()?..)?)
                    }
                    (Word(x), Word(y)) => Word(x.wrapping_add(y)),
                    _ => return None,
                },
                Data::Binary {
                    opcode,
                    args: [a, b],
                } => {
                    let (x, y) = (word(a)?, word(b)?);
                    Word(match opcode {
                        Op::Iadd => x.wrapping_add(y),
                        Op::Isub => x.wrapping_sub(y),
                        Op::Imul => x.wrapping_mul(y),
                        Op::Band => x & y,
                        Op::Bor => x | y,
                        Op::Bxor => x ^ y,
                        Op::Ishl if y < u64::from(ty.bits()) => x << y,
                        Op::Ushr if y < u64::from(ty.bits()) => x >> y,
                        _ => return None,
                    })
                }
                Data::Ternary {
                    opcode: Op::Select,
                    args: [c, a, b],
                } => values[id(if word(c)? != 0 { a } else { b })],
                Data::UnaryGlobalValue {
                    opcode: Op::SymbolValue,
                    global_value,
                } if ty == I64 => symbols[global_value.as_u32() as usize],
                Data::Load {
                    opcode: Op::Load,
                    arg,
                    offset,
                    ..
                } if ty == I8 => {
                    let Literal(bytes) = values[id(arg)] else {
                        return None;
                    };
                    Word(u64::from(
                        *bytes.get(usize::try_from(i64::from(offset)).ok()?)?,
                    ))
                }
                // Leftover, unused addresses from a promoted temporary
                // are harmless. A read through one cannot be evaluated.
                Data::StackAddr {
                    opcode: Op::StackAddr,
                    ..
                } => Unknown,
                _ => return None,
            };
            values[id(result)] = match value {
                Word(n) => Word(n & (u64::MAX >> (64 - ty.bits()))),
                other => other,
            };
        }
        return None;
    }
}

pub(super) fn analyze(
    f: &Function,
    literals: &BTreeMap<Arc<str>, DataId>,
    budget: &mut usize,
) -> Result<Box<Table>, &'static str> {
    let d = &f.dfg;
    if d.num_insts() > 192
        || d.num_blocks() > 64
        || d.num_values() > 384
        || f.global_values.len() > 16
        || literals.len() > 512
    {
        return Err("size");
    }
    let entry = f.layout.entry_block().ok_or("entry")?;
    if !matches!(d.block_params(entry), [arg] if d.value_type(*arg) == I64) {
        return Err("signature");
    }
    let scan = d.num_insts() + d.num_values() + literals.len() * f.global_values.len();
    *budget = budget.checked_sub(scan).ok_or("budget")?;
    // Keep simple arithmetic, masks and one comparison in registers.
    let branches = f
        .layout
        .blocks()
        .filter(|&b| {
            f.layout
                .last_inst(b)
                .is_some_and(|i| d.insts[i].opcode() == Op::Brif)
        })
        .take(4)
        .count();
    if branches < 4 && (branches < 2 || f.global_values.is_empty()) {
        return Err("cost");
    }
    let mut symbols = vec![Atom::Unknown; f.global_values.len()];
    for (g, global) in f.global_values.iter() {
        if let GlobalValueData::Symbol {
            name: ExternalName::User(r),
            offset,
            tls: false,
            ..
        } = global
            && offset.bits() == 0
            && let Some(name) = f.params.user_named_funcs().get(*r)
            && name.namespace == 1
            && let Some((text, _)) = literals.iter().find(|(_, id)| id.as_u32() == name.index)
        {
            symbols[g.as_u32() as usize] = Atom::Literal(text.as_bytes());
        }
    }
    let mut values = vec![Atom::Unknown; d.num_values()];
    let mut bytes = [0; 256];
    for input in u8::MIN..=u8::MAX {
        bytes[usize::from(input)] =
            evaluate(f, &symbols, &mut values, input, budget).ok_or(if *budget == 0 {
                "budget"
            } else {
                "unsupported"
            })?;
    }
    Ok(Box::new(Table {
        bytes,
        id: Cell::new(None),
        packed: OnceCell::new(),
    }))
}
