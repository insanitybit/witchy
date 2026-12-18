use super::*;
use cranelift_codegen::ir::AbiParam;

#[test]
fn lane_masks_preserve_every_single_bit() {
    // Build the reference and mask from positions, independently of
    // the repeated-word arithmetic in the matcher.
    for ty in [I8X16, I16X8, I32X4, I64X2] {
        let width = u64::from(ty.lane_type().bits());
        for n in 1..width {
            for op in [Op::Ishl, Op::Ushr] {
                let mut mask = 0;
                for input in 0u64..64 {
                    let out = match op {
                        Op::Ishl => input + n,
                        Op::Ushr => input.wrapping_sub(n),
                        _ => unreachable!(),
                    };
                    if input / width == out / width {
                        mask |= 1u64 << out;
                    }
                }
                assert_eq!(lanes(op, n, mask), Some(ty));
                assert_eq!(lanes(op, n, u64::MAX), Some(I64X2));
            }
        }
    }
    for n in [0, 64, u64::MAX] {
        assert_eq!(lanes(Op::Ushr, n, u64::MAX), None);
    }
    assert_eq!(lanes(Op::Ushr, 5, 0x0707_0707_0707_070f), None);
    assert_eq!(lanes(Op::Sshr, 5, u64::MAX), None);
}

fn product(order: Endianness, factor: i64) -> Function {
    let mut f = Function::new();
    f.signature.params.push(AbiParam::new(I64X2));
    f.signature.returns.push(AbiParam::new(I8X16));
    let block = f.dfg.make_block();
    f.layout.append_block(block);
    let x = f.dfg.append_block_param(block, I64X2);
    let mut c = FuncCursor::new(&mut f).at_bottom(block);
    let flags = MemFlagsData::new().with_endianness(order);
    let word = c.ins().iconst(I64, factor);
    let pair = c.ins().splat(I64X2, word);
    let scale = c.ins().bitcast(I8X16, flags, pair);
    let bytes = c.ins().bitcast(I8X16, flags, x);
    let result = c.ins().imul(scale, bytes);
    c.ins().return_(&[result]);
    f
}

#[test]
fn packed_scale_requires_uniform_lanes_and_sufficient_budget() {
    use cranelift_codegen::settings;
    const SCALE: i64 = 0x0808_0808_0808_0808;
    for (order, k, budget, growth) in [
        (Endianness::Big, SCALE, 64, 64),
        (Endianness::Little, SCALE ^ 1, 64, 64),
        (Endianness::Little, SCALE + SCALE / 2, 64, 64),
        (Endianness::Little, SCALE, 1, 64),
        (Endianness::Little, SCALE, 64, 1),
    ] {
        let mut f = product(order, k);
        let before = f.clone();
        let (mut remaining, mut room) = (budget, growth);
        assert_eq!(run(&mut f, &mut remaining, &mut room, None), 0);
        assert_eq!(f, before);
        assert_eq!(room, growth);
    }
    let mut f = product(Endianness::Little, SCALE);
    let mut budget = f.dfg.num_insts();
    let mut room = 4;
    assert_eq!(run(&mut f, &mut budget, &mut room, None), 1);
    assert_eq!((budget, room), (0, 1));
    cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
}
