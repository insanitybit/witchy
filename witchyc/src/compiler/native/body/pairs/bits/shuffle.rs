//! Recover constant shuffles and broadcasts once the consumer of the
//! vector is visible. Only the extracted word can ignore the other half.
//! A second user of the swizzle still sees all its original lanes.
use super::{
    Cursor, Data, Endianness, FuncCursor, Function, I8X16, I16X8, I32X4, I64X2, Inst, InstBuilder,
    MemFlagsData, Op, Type, Value, definition, fields, literal, words,
};

// A two-input shuffle of the same vector selects the even or odd lanes
// twice. The native backend can lower that directly to UZP1 or UZP2.
fn unzip(indices: [u8; 8]) -> Option<(u8, u8)> {
    for width in [1, 2, 4] {
        let start = indices[0];
        if (start == 0 || start == width)
            && (0..8).all(|i| indices[i as usize] == start + (i / width) * 2 * width + i % width)
        {
            return Some((width, start));
        }
    }
    None
}

fn extract(f: &Function, arg: Value, lane: u8) -> Option<(Value, u8, u8)> {
    let d = &f.dfg;
    if d.value_type(arg) != I64X2 {
        return None;
    }
    let Data::LoadNoOffset {
        opcode: Op::Bitcast,
        arg,
        flags,
    } = d.insts[definition(f, arg)?]
    else {
        return None;
    };
    if d.mem_flags[flags].explicit_endianness() != Some(Endianness::Little) {
        return None;
    }
    let Data::Binary {
        opcode: Op::Swizzle,
        args: [bytes, indices],
    } = d.insts[definition(f, arg)?]
    else {
        return None;
    };
    let selected = fields(f, words(f, indices)?)?[usize::from(lane)];
    let (width, start) = unzip(literal(f, selected, 3)?.to_le_bytes())?;
    Some((bytes, width, start))
}

// Multiplication by a repeating one broadcasts a single lane to a
// word only if no bits of the input extend past that lane.
fn broadcast(f: &Function, v: Value, ty: Type) -> Option<Value> {
    let d = &f.dfg;
    if !matches!(ty, I8X16 | I16X8 | I32X4) {
        return None;
    }
    let [low, high] = fields(f, v)?;
    if low != high {
        return None;
    }
    let Data::Binary {
        opcode: Op::Imul,
        args: [a, b],
    } = d.insts[definition(f, low)?]
    else {
        return None;
    };
    let bits = ty.lane_type().bits();
    let mask = u64::MAX >> (64 - bits);
    let factor = u64::MAX / mask;
    let x = if literal(f, b, 1) == Some(factor) {
        a
    } else if literal(f, a, 1) == Some(factor) {
        b
    } else {
        return None;
    };
    match d.insts[definition(f, x)?] {
        Data::Unary {
            opcode: Op::Uextend,
            arg,
        } if d.value_type(arg).bits() <= bits => Some(x),
        Data::Binary {
            opcode: Op::Band,
            args,
        } if args
            .iter()
            .any(|&m| literal(f, m, 1).is_some_and(|n| n <= mask)) =>
        {
            Some(x)
        }
        _ => None,
    }
}

pub(super) fn fold(f: &mut Function, i: Inst) -> Option<(&'static str, usize)> {
    let d = &f.dfg;
    let (result, kind, cost) = match d.insts[i] {
        Data::BinaryImm8 {
            opcode: Op::Extractlane,
            arg,
            imm,
        } => {
            let (bytes, width, start) = extract(f, arg, imm)?;
            let indices = shuffle_indices(width, start);
            let mask = f.dfg.immediates.push(indices.collect());
            let mut c = FuncCursor::new(f).at_inst(i);
            let selected = c.ins().shuffle(bytes, bytes, mask);
            let order = MemFlagsData::new().with_endianness(Endianness::Little);
            let pair = c.ins().bitcast(I64X2, order, selected);
            (c.ins().extractlane(pair, 0), "unzip", 3)
        }
        Data::LoadNoOffset {
            opcode: Op::Bitcast,
            flags,
            arg,
        } if d.value_type(arg) == I64X2
            && d.mem_flags[flags].explicit_endianness() == Some(Endianness::Little) =>
        {
            let ty = d.value_type(d.first_result(i));
            let x = broadcast(f, arg, ty)?;
            let mut c = FuncCursor::new(f).at_inst(i);
            let lane = c.ins().ireduce(ty.lane_type(), x);
            (c.ins().splat(ty, lane), "broadcast", 2)
        }
        Data::TernaryImm8 {
            opcode: Op::Insertlane,
            args: [base, _],
            ..
        } if d.value_type(base) == I64X2 => {
            let [a, b] = fields(f, d.first_result(i))?;
            if a != b {
                return None;
            }
            (d.resolve_aliases(base), "splat", 0)
        }
        _ => return None,
    };
    let old = f.dfg.first_result(i);
    f.dfg.clear_results(i);
    f.dfg.change_to_alias(old, result);
    f.layout.remove_inst(i);
    Some((kind, cost))
}

fn shuffle_indices(width: u8, start: u8) -> impl Iterator<Item = u8> {
    (0..16).map(move |i| start + (i / width) * 2 * width + i % width)
}

#[test]
fn both_parities_preserve_each_selected_byte() {
    for width in [1, 2, 4] {
        for start in [0, width] {
            let mut expected = Vec::new();
            for lane in (start..16).step_by(usize::from(2 * width)) {
                expected.extend(lane..lane + width);
            }
            let indices: [u8; 8] = expected.try_into().unwrap();
            assert_eq!(unzip(indices), Some((width, start)));
            let both = shuffle_indices(width, start)
                .map(|b| b % 16)
                .collect::<Vec<_>>();
            assert_eq!(both, indices.repeat(2));
            for i in 0..8 {
                for replacement in 0..=255 {
                    if replacement != indices[i] {
                        let mut wrong = indices;
                        wrong[i] = replacement;
                        assert_eq!(unzip(wrong), None);
                    }
                }
            }
        }
    }
}
