//! Reassemble independent word shifts and bitwise expressions after
//! helper inlining. Prefer narrow shifts over general bitwise packing.
//! All scalar evaluation and trapping instructions remain in place.
//! A narrower element size is legal only with the exact mask that
//! discards every bit crossing that element's boundary.
use super::{definition, fields};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Endianness, Function, Inst, InstBuilder, InstructionData as Data, MemFlagsData,
        Opcode as Op, Type, Value,
        types::{I8X16, I16X8, I32X4, I64, I64X2},
    },
};

mod logic;
mod shuffle;
#[cfg(test)]
mod tests;

fn literal(f: &Function, v: Value, depth: u8) -> Option<u64> {
    let d = &f.dfg;
    if depth == 0 || d.value_type(v) != I64 {
        return None;
    }
    match d.insts[definition(f, v)?] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits() as u64),
        Data::Binary {
            opcode: op @ (Op::Imul | Op::Ishl | Op::Ushr | Op::Band),
            args: [x, y],
        } => {
            let a = literal(f, x, depth - 1)?;
            let b = literal(f, y, depth - 1)?;
            match op {
                Op::Imul => Some(a.wrapping_mul(b)),
                Op::Band => Some(a & b),
                Op::Ishl if b < 64 => Some(a << b),
                Op::Ushr if b < 64 => Some(a >> b),
                _ => None,
            }
        }
        _ => None,
    }
}

fn lanes(op: Op, n: u64, mask: u64) -> Option<Type> {
    if !matches!(op, Op::Ishl | Op::Ushr) || !(1..64).contains(&n) {
        return None;
    }
    if mask == u64::MAX {
        return Some(I64X2);
    }
    for (bits, ty) in [(8, I8X16), (16, I16X8), (32, I32X4), (64, I64X2)] {
        if n >= bits {
            continue;
        }
        let ones = u64::MAX >> (64 - bits);
        let lane = if op == Op::Ushr {
            ones >> n
        } else {
            (ones << n) & ones
        };
        if mask == lane * (u64::MAX / ones) {
            return Some(ty);
        }
    }
    None
}

fn half(f: &Function, v: Value, lane: u8) -> Option<(Value, Op, u64, Type)> {
    let d = &f.dfg;
    let (shift, mask) = match d.insts[definition(f, v)?] {
        Data::Binary {
            opcode: Op::Band,
            args: [x, y],
        } => {
            if let Some(m) = literal(f, y, 3) {
                (x, m)
            } else {
                (y, literal(f, x, 3)?)
            }
        }
        _ => (v, u64::MAX),
    };
    let Data::Binary {
        opcode,
        args: [x, count],
    } = d.insts[definition(f, shift)?]
    else {
        return None;
    };
    let Data::BinaryImm8 {
        opcode: Op::Extractlane,
        arg,
        imm,
    } = d.insts[definition(f, x)?]
    else {
        return None;
    };
    if imm != lane || d.value_type(arg) != I64X2 {
        return None;
    }
    let n = literal(f, count, 1)?;
    Some((d.resolve_aliases(arg), opcode, n, lanes(opcode, n, mask)?))
}

fn words(f: &Function, v: Value) -> Option<Value> {
    let d = &f.dfg;
    let v = d.resolve_aliases(v);
    if d.value_type(v) == I64X2 {
        return Some(v);
    }
    let Data::LoadNoOffset {
        opcode: Op::Bitcast,
        flags,
        arg,
    } = d.insts[definition(f, v)?]
    else {
        return None;
    };
    // The proof below numbers lane zero at the least significant end.
    if d.mem_flags[flags].explicit_endianness() != Some(Endianness::Little) {
        return None;
    }
    let base = d.resolve_aliases(arg);
    (d.value_type(base) == I64X2).then_some(base)
}

fn repeated_word(f: &Function, value: Value) -> Option<u64> {
    let Data::Unary {
        opcode: Op::Splat,
        arg,
    } = f.dfg.insts[definition(f, words(f, value)?)?]
    else {
        return None;
    };
    literal(f, arg, 4)
}

// Wrapping multiplication by a uniform power of two is a left
// shift in the original lane width. Never change a checked multiply.
fn scaled(f: &Function, v: Value, scale: Value) -> Option<(Value, Op, u64, Type)> {
    let ty = f.dfg.value_type(v);
    if !matches!(ty, I8X16 | I16X8 | I32X4 | I64X2) {
        return None;
    }
    let word = repeated_word(f, scale)?;
    let lane = u64::MAX >> (64 - ty.lane_type().bits());
    let factor = word & lane;
    if factor <= 1 || !factor.is_power_of_two() || word != factor * (u64::MAX / lane) {
        return None;
    }
    Some((
        words(f, v)?,
        Op::Ishl,
        u64::from(factor.trailing_zeros()),
        ty,
    ))
}

fn narrower(f: &Function, v: Value, mask: Value) -> Option<(Value, Op, u64, Type)> {
    let d = &f.dfg;
    let Data::Binary {
        opcode,
        args: [source, count],
    } = d.insts[definition(f, words(f, v)?)?]
    else {
        return None;
    };
    if !matches!(opcode, Op::Ushr | Op::Ishl) {
        return None;
    }
    let n = literal(f, count, 1)?;
    Some((
        source,
        opcode,
        n,
        lanes(opcode, n, repeated_word(f, mask)?)?,
    ))
}

fn plan(f: &Function, i: Inst) -> Option<(Value, Op, u64, Type)> {
    let d = &f.dfg;
    match d.insts[i] {
        Data::TernaryImm8 {
            opcode: Op::Insertlane,
            ..
        } if d.value_type(d.first_result(i)) == I64X2 => {
            let [a, b] = fields(f, d.first_result(i))?;
            let low = half(f, a, 0)?;
            (low == half(f, b, 1)?).then_some(low)
        }
        Data::Binary {
            opcode: Op::Band,
            args: [x, y],
        } if d.value_type(x).is_vector() => narrower(f, x, y).or_else(|| narrower(f, y, x)),
        Data::Binary {
            opcode: Op::Imul,
            args: [x, y],
        } if d.value_type(x).is_vector() => scaled(f, x, y).or_else(|| scaled(f, y, x)),
        _ => None,
    }
}

fn record(log: &mut String, site: std::fmt::Arguments<'_>) {
    use std::fmt::Write as _;
    if log.len() >= 4096 {
        return;
    }
    if !log.is_empty() {
        log.push('|');
    }
    write!(log, "{site}").unwrap();
}

// Visit only the original layout. Insert the replacement immediately
// before the old result, where all operands dominate. Users in this
// pass can follow the alias, including the outer mask of a word shift.
pub(in crate::compiler::native) fn run(
    f: &mut Function,
    budget: &mut usize,
    growth: &mut usize,
    mut sites: Option<&mut String>,
) -> usize {
    let cost = f.dfg.num_insts();
    if cost > (*budget).min(2048) || *growth < 4 {
        return 0;
    }
    *budget -= cost;
    let mut packed = 0;
    let flags = MemFlagsData::new().with_endianness(Endianness::Little);
    let mut next_block = f.layout.entry_block();
    while let Some(block) = next_block {
        next_block = f.layout.next_block(block);
        let mut next = f.layout.first_inst(block);
        while let Some(i) = next {
            next = f.layout.next_inst(i);
            if *growth < 4 {
                return packed;
            }
            let Some((source, op, n, ty)) = plan(f, i) else {
                if cfg!(all(target_arch = "aarch64", target_endian = "little"))
                    && let Some((kind, cost)) = shuffle::fold(f, i)
                {
                    *growth -= cost;
                    packed += 1;
                    if let Some(log) = sites.as_deref_mut() {
                        record(log, format_args!("{i}={kind}"));
                    }
                } else if let Some(cost) = logic::pack(f, i, *growth) {
                    *growth -= cost;
                    packed += 1;
                    if let Some(log) = sites.as_deref_mut() {
                        record(log, format_args!("{i}=logic.i64x2({cost})"));
                    }
                }
                continue;
            };
            let old = f.dfg.first_result(i);
            let ty_out = f.dfg.value_type(old);
            let mut c = FuncCursor::new(f).at_inst(i);
            let v = if ty == I64X2 {
                source
            } else {
                c.ins().bitcast(ty, flags, source)
            };
            let count = c.ins().iconst(I64, n as i64);
            let result = if op == Op::Ushr {
                c.ins().ushr(v, count)
            } else {
                c.ins().ishl(v, count)
            };
            let result = if ty_out == ty {
                result
            } else {
                c.ins().bitcast(ty_out, flags, result)
            };
            f.dfg.clear_results(i);
            f.dfg.change_to_alias(old, result);
            f.layout.remove_inst(i);
            let charge = 2 + usize::from(ty != I64X2) + usize::from(ty != ty_out);
            *growth -= charge;
            packed += 1;
            if let Some(log) = sites.as_deref_mut() {
                record(log, format_args!("{i}={op}.{ty}({n})"));
            }
        }
    }
    packed
}
