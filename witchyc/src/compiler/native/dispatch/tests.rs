use super::*;
use cranelift_codegen::{
    ir::{AbiParam, BlockCall, JumpTableData, TrapCode, types::I32},
    settings, verify_function,
};

#[test]
fn packed_lane_is_exact_and_has_a_common_destination() {
    for values in [
        [0, 255, 127, 123, 3, 7, 42, 1],
        [-5, 5, -1, 1, 7, 9, 0, -3],
        [i64::MIN, i64::MIN + 1, i64::MIN + 3, i64::MIN, i64::MIN + 2, i64::MIN, i64::MIN, i64::MIN],
        [i64::MAX, i64::MAX - 1, i64::MAX - 2, i64::MAX - 1, i64::MAX, i64::MAX, i64::MAX, i64::MAX],
    ] {
        let mut exits = values.map(|v| Some(Exit { join: None, words: [9, v, 0, 0], count: 2 }));
        let pack = Packed::plan(&exits).unwrap();
        assert_eq!(pack.lane, 1);
        assert_eq!(pack.common.words[0], 9);
        assert!(values.len() * pack.bits <= 64);
        for (i, v) in values.into_iter().enumerate() {
            let offset = (pack.word >> (i * pack.bits)) & ((1_u64 << pack.bits) - 1);
            assert_eq!(pack.common.words[pack.lane].wrapping_add(offset as i64), v);
        }
        let old = exits[5].unwrap();
        exits[5].as_mut().unwrap().words[0] = 4;
        assert!(Packed::plan(&exits).is_none());
        exits[5] = Some(Exit { join: Some(Function::new().dfg.make_block()), ..old });
        assert!(Packed::plan(&exits).is_none());
        exits[5] = None;
        assert!(Packed::plan(&exits).is_none());
    }
    let exits = [i64::MIN, i64::MAX, 0, 1, 2].map(|v| Some(Exit { join: None, words: [v, 0, 0, 0], count: 1 }));
    assert!(Packed::plan(&exits).is_none());
}

#[test]
fn only_replace_matching_high_guard_and_never_bypass_an_effect() {
    let flags = settings::Flags::new(settings::builder());
    for case in ["plain", "signed", "limit", "different", "effect", "budget", "growth", "ranges"] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, dispatch, invalid, a, b, c, d, e] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let tag = f.dfg.append_block_param(entry, I64);
        let [default, first, second, third, fourth, fifth] =
            [invalid, a, b, c, d, e].map(|block| BlockCall::new(block, [], &mut f.dfg.value_lists));
        let table = f.create_jump_table(JumpTableData::new(default, &[first, second, third, fourth, fifth]));
        let mut p = FuncCursor::new(&mut f).at_bottom(entry);
        let limit = p.ins().iconst(I64, if case == "limit" { 3 } else { i64::from(u32::MAX) });
        let cc = if case == "signed" { IntCC::SignedGreaterThan } else { IntCC::UnsignedGreaterThan };
        let high = p.ins().icmp(cc, tag, limit);
        let guard = p.ins().brif(high, if case == "different" { a } else { invalid }, &[], dispatch, &[]);
        p.goto_bottom(dispatch);
        let index = p.ins().ireduce(I32, tag);
        if case == "effect" {
            p.ins().sequence_point();
        }
        p.ins().br_table(index, table);
        p.goto_bottom(invalid);
        p.ins().trap(TrapCode::unwrap_user(1));
        let trap = TrapCode::unwrap_user(2);
        for (block, value) in [(a, 4), (b, 4), (c, 4), (d, 13), (e, 19)] {
            p.goto_bottom(block);
            if case == "ranges" && block == c {
                p.ins().trapz(tag, trap);
            }
            let number = p.ins().iconst(I64, value);
            p.ins().return_(&[number]);
        }
        verify_function(&f, &flags).unwrap();
        let original = f.display().to_string();
        let mut log = String::new();
        let mut budget = if case == "budget" { 1 } else { 4096 };
        let mut growth = if case == "growth" { 1 } else { 128 };
        let (status, changed) = run(&mut f, &mut budget, &mut growth, Some(&mut log));
        verify_function(&f, &flags).unwrap();
        if matches!(case, "budget" | "growth") {
            assert_eq!(changed, 0);
            assert_eq!(status, case);
            assert_eq!(original, f.display().to_string());
            continue;
        }
        assert_eq!(changed, 1);
        let wide = matches!(case, "plain" | "ranges");
        assert_eq!(f.dfg.insts[guard].opcode() == Op::Jump, wide, "{case}");
        assert_eq!(log.contains("bits="), case != "ranges");
        let mut block = dispatch;
        for (i, dest) in [a, c, d, e, invalid].into_iter().enumerate() {
            let end = f.layout.last_inst(block).unwrap();
            let Data::Brif { arg, blocks, .. } = f.dfg.insts[end] else { panic!() };
            let ValueDef::Result(compare, 0) = f.dfg.value_def(arg) else { panic!() };
            let Data::IntCompare { cond: IntCC::UnsignedLessThan, args: [input, k], .. } = f.dfg.insts[compare] else {
                panic!()
            };
            assert_eq!(input, if wide { tag } else { index });
            let [yes, no] = blocks.map(|edge| edge.block(&f.dfg.value_lists));
            if case != "ranges" {
                assert_eq!(constant(&f, k), Some(5));
                assert_eq!(no, invalid);
                break;
            }
            assert_eq!(constant(&f, k), Some((i + 2) as i64));
            assert_eq!(yes, dest);
            if no == invalid {
                assert_eq!(i, 3);
                break;
            }
            block = no;
        }
    }
}
