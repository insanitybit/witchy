//! Regression coverage for the vendored Cranelift optimizer and lowering.
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::{
    AbiParam, Function, InstBuilder, MemFlagsData, Opcode,
    types::{F64, I64},
};
use cranelift_codegen::{Context, settings, settings::Configurable};

fn optimize(f: Function) -> Function {
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    let mut context = Context::for_function(f);
    context.optimize(&*isa, &mut Default::default()).unwrap();
    // Verify both the final function and the graph used by lowering.
    assert!(context.cfg.is_valid() && context.domtree.is_valid());
    context.verify(&*isa).unwrap();
    context.func
}

#[test]
fn packed_alias_queries_distinguish_definitions_and_detect_cycles() {
    use cranelift_codegen::ir::Value;
    let mut f = Function::new();
    let block = f.dfg.make_block();
    f.layout.append_block(block);
    let param = f.dfg.append_block_param(block, I64);
    let literal = FuncCursor::new(&mut f).at_bottom(block).ins().iconst(I64, 9);
    let union = f.dfg.union(literal, param);
    for root in [param, literal, union] {
        assert!(!f.dfg.value_is_alias(root));
        assert!(f.dfg.value_is_real(root));
        assert_eq!(f.dfg.resolve_aliases(root), root);
        let mut prev = root;
        for _ in 0..5 {
            let alias = Value::with_number(f.dfg.num_values() as u32).unwrap();
            f.dfg.make_invalid_value_for_parser();
            assert!(!f.dfg.value_is_real(alias));
            f.dfg.make_value_alias_for_serialization(prev, alias);
            assert_eq!(f.dfg.value_alias_dest_for_serialization(alias), Some(prev));
            assert!(f.dfg.value_is_alias(alias));
            assert_eq!(f.dfg.resolve_aliases(alias), root);
            assert_eq!(f.dfg.value_def(alias), f.dfg.value_def(root));
            prev = alias;
        }
        let next = f.dfg.value_alias_dest_for_serialization(prev).unwrap();
        f.dfg.make_value_alias_for_serialization(prev, next);
        assert!(!f.dfg.set_alias_type_for_parser(prev));
    }
}

#[test]
fn scalar_register_class_round_trips_preserve_the_original_value() {
    use cranelift_codegen::ir::{
        Endianness,
        types::{F32, I32},
    };
    for (ty, via) in [(F32, I32), (I32, F32), (F64, I64), (I64, F64)] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(ty));
        f.signature.returns.push(AbiParam::new(ty));
        f.signature.returns.push(AbiParam::new(via));
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        let x = f.dfg.append_block_param(b, ty);
        let mut c = FuncCursor::new(&mut f).at_bottom(b);
        let flags = MemFlagsData::new();
        let y = c.ins().bitcast(via, flags.with_endianness(Endianness::Big), x);
        let z = c.ins().bitcast(ty, flags.with_endianness(Endianness::Little), y);
        c.ins().return_(&[z, y]);
        let f = optimize(f);
        let ret = f.dfg.inst_args(f.layout.last_inst(b).unwrap());
        assert_eq!(f.dfg.resolve_aliases(ret[0]), x, "{}", f.display());
        assert_eq!(f.dfg.value_type(ret[1]), via);
    }
}

#[test]
fn a_shift_can_discard_every_extended_bit() {
    use cranelift_codegen::ir::types::{I8, I16, I32};
    for (wide, narrow) in [(I64, I32), (I32, I8), (I64, I16)] {
        let width = i64::from(wide.bits());
        let discarded = width - i64::from(narrow.bits());
        for signed in [false, true] {
            for k in [discarded - 1, discarded, width - 1, width + 1] {
                let mut f = Function::new();
                f.signature.params.push(AbiParam::new(wide));
                f.signature.returns.push(AbiParam::new(wide));
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                let input = f.dfg.append_block_param(b, wide);
                let mut c = FuncCursor::new(&mut f).at_bottom(b);
                let field = c.ins().ireduce(narrow, input);
                let word = if signed {
                    c.ins().sextend(wide, field)
                } else {
                    c.ins().uextend(wide, field)
                };
                let shifted = c.ins().ishl_imm_s(word, k);
                c.ins().return_(&[shifted]);
                let f = optimize(f);
                let direct = f.layout.block_insts(b).any(|i| {
                    f.dfg.insts[i].opcode() == Opcode::Ishl
                        && f.dfg.resolve_aliases(f.dfg.inst_args(i)[0]) == input
                });
                assert_eq!(direct, k % width >= discarded, "{signed} {k} {}", f.display());
            }
        }
    }
}

#[test]
fn cheap_vector_stays_in_calling_loop_but_leaves_inner_loop() {
    use cranelift_codegen::ir::{Signature, types::I8X16};
    for (call, splat) in [(false, true), (true, false), (true, true)] {
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        let sig = Signature::new(f.signature.call_conv);
        let sig = f.import_signature(sig);
        let [entry, outer, choose, check, prepare, inner, advance, done] =
            std::array::from_fn(|_| {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                block
            });
        let ptr = f.dfg.append_block_param(entry, I64);
        let n = f.dfg.append_block_param(entry, I64);
        let i = f.dfg.append_block_param(outer, I64);
        let j = f.dfg.append_block_param(inner, I64);
        let mut data = vec![27; 16];
        if !splat {
            data[9] = 14;
        }
        let key = f.dfg.constants.insert(data.into());
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        c.ins().jump(outer, &[n.into()]);
        c.goto_bottom(outer);
        c.ins().brif(i, choose, &[], done, &[]);
        c.goto_bottom(choose);
        let odd = c.ins().band_imm_s(i, 1);
        c.ins().brif(odd, check, &[], prepare, &[]);
        c.goto_bottom(check);
        let early = c.ins().vconst(I8X16, key);
        c.ins().store(MemFlagsData::new(), early, ptr, 0);
        if call {
            c.ins().call_indirect(sig, ptr, &[]);
        }
        c.ins().jump(advance, &[]);
        c.goto_bottom(prepare);
        c.ins().jump(inner, &[n.into()]);
        c.goto_bottom(inner);
        let word = c.ins().vconst(I8X16, key);
        c.ins().store(MemFlagsData::new(), word, ptr, 16);
        let step = c.ins().iadd_imm_s(j, -1);
        c.ins().brif(step, inner, &[step.into()], advance, &[]);
        c.goto_bottom(advance);
        let step = c.ins().iadd_imm_s(i, -1);
        c.ins().jump(outer, &[step.into()]);
        c.goto_bottom(done);
        c.ins().return_(&[]);

        let f = optimize(f);
        let contains = |b| {
            f.layout
                .block_insts(b)
                .any(|inst| f.dfg.insts[inst].opcode() == Opcode::Vconst)
        };
        assert_eq!(contains(entry), !(call && splat), "{}", f.display());
        assert!(!contains(inner), "{}", f.display());
        if call && splat {
            assert!(contains(check), "{}", f.display());
            assert!(contains(prepare), "{}", f.display());
        }
    }
}

#[test]
fn nested_loop_exits_preserve_each_hoist_point() {
    let mut f = Function::new();
    f.signature.params.resize(2, AbiParam::new(I64));
    let [entry, outer, prepare, inner, body, advance, done] = std::array::from_fn(|_| {
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        block
    });
    let ptr = f.dfg.append_block_param(entry, I64);
    let n = f.dfg.append_block_param(entry, I64);
    let i = f.dfg.append_block_param(outer, I64);
    let j = f.dfg.append_block_param(inner, I64);

    // All divisions are used only in body. A rematerialized constant
    // must let each move exactly as far as its varying operand permits.
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let scale = pos.ins().fcvt_from_uint(F64, n);
    let divisor = pos
        .ins()
        .f64const(cranelift_codegen::ir::immediates::Ieee64::with_float(7.0));
    let shared = pos.ins().fdiv(scale, divisor);
    pos.ins().jump(outer, &[n.into()]);
    pos.goto_bottom(outer);
    pos.ins().brif(i, prepare, &[], done, &[]);
    pos.goto_bottom(prepare);
    let value = pos.ins().fcvt_from_uint(F64, i);
    let ratio = pos.ins().fdiv(value, scale);
    pos.ins().jump(inner, &[n.into()]);
    pos.goto_bottom(inner);
    pos.ins().brif(j, body, &[], advance, &[]);
    pos.goto_bottom(body);
    let inner_value = pos.ins().fcvt_from_uint(F64, j);
    let changing = pos.ins().fdiv(inner_value, divisor);
    pos.ins().store(MemFlagsData::new(), ratio, ptr, 0);
    pos.ins().store(MemFlagsData::new(), shared, ptr, 8);
    pos.ins().store(MemFlagsData::new(), changing, ptr, 16);
    let scaled = pos.ins().imul_imm_s(n, 113);
    pos.ins().store(MemFlagsData::new(), scaled, ptr, 24);
    let next = pos.ins().iadd_imm_s(j, -1);
    pos.ins().jump(inner, &[next.into()]);
    pos.goto_bottom(advance);
    let next = pos.ins().iadd_imm_s(i, -1);
    pos.ins().jump(outer, &[next.into()]);
    pos.goto_bottom(done);
    pos.ins().return_(&[]);

    let f = &optimize(f);
    let locations = |opcode| {
        f.layout
            .blocks()
            .flat_map(|block| {
                f.layout
                    .block_insts(block)
                    .filter(move |&inst| f.dfg.insts[inst].opcode() == opcode)
                    .map(move |_| block)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        locations(Opcode::Fdiv),
        [entry, prepare, body],
        "{}",
        f.display()
    );
    assert_eq!(locations(Opcode::FcvtFromUint), [entry, prepare, body]);
    assert_eq!(locations(Opcode::Imul), [entry]);
}

#[test]
fn loop_exit_reuses_a_hoisted_division_in_both_branch_orders() {
    use cranelift_codegen::ir::{ValueDef, condcodes::IntCC};
    for flipped in [false, true] {
        let mut f = Function::new();
        for ty in [I64, I64, F64, F64] {
            f.signature.params.push(AbiParam::new(ty));
        }
        f.signature.returns.resize(2, AbiParam::new(F64));
        let [entry, test, body, done] = std::array::from_fn(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let ptr = f.dfg.append_block_param(entry, I64);
        let n = f.dfg.append_block_param(entry, I64);
        let a = f.dfg.append_block_param(entry, F64);
        let b = f.dfg.append_block_param(entry, F64);
        let index = f.dfg.append_block_param(test, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let shared = pos.ins().fdiv(a, b);
        pos.ins().jump(test, &[n.into()]);
        pos.goto_bottom(test);
        if flipped {
            let end = pos.ins().icmp_imm_s(IntCC::Equal, index, 0);
            pos.ins().brif(end, done, &[], body, &[]);
        } else {
            pos.ins().brif(index, body, &[], done, &[]);
        }
        pos.goto_bottom(body);
        pos.ins().store(MemFlagsData::new(), shared, ptr, 0);
        let next = pos.ins().iadd_imm_s(index, -1);
        pos.ins().jump(test, &[next.into()]);
        pos.goto_bottom(done);
        let on_exit = pos.ins().fdiv(b, a);
        pos.ins().return_(&[shared, on_exit]);

        let f = optimize(f);
        let ret = f.layout.last_inst(done).unwrap();
        let locations = f
            .dfg
            .inst_args(ret)
            .iter()
            .map(|&v| {
                let ValueDef::Result(i, 0) = f.dfg.value_def(v) else {
                    panic!()
                };
                assert_eq!(f.dfg.insts[i].opcode(), Opcode::Fdiv);
                f.layout.inst_block(i).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(locations, [entry, done], "{}", f.display());
        let count = f
            .layout
            .blocks()
            .flat_map(|b| f.layout.block_insts(b))
            .filter(|&i| f.dfg.insts[i].opcode() == Opcode::Fdiv)
            .count();
        assert_eq!(count, 2, "{}", f.display());
    }
}

// A private two-word result, such as the halves of a widening multiply,
// can be packed and immediately unpacked when its producer is inlined.
#[test]
fn extract_from_splat_and_insert_reads_the_correct_scalar() {
    use cranelift_codegen::ir::types::{F64X2, I8X16, I64X2};
    for (vector, changed, other) in [(I64X2, 1, 0), (F64X2, 0, 1), (I8X16, 15, 7)] {
        let scalar = vector.lane_type();
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(scalar));
        f.signature.params.push(AbiParam::new(vector));
        f.signature.returns.resize(4, AbiParam::new(scalar));
        let entry = f.dfg.make_block();
        f.layout.append_block(entry);
        let a = f.dfg.append_block_param(entry, scalar);
        let b = f.dfg.append_block_param(entry, scalar);
        let v = f.dfg.append_block_param(entry, vector);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let base = pos.ins().splat(vector, a);
        let pair = pos.ins().insertlane(base, b, changed);
        let x = pos.ins().extractlane(base, changed);
        let y = pos.ins().extractlane(pair, changed);
        let z = pos.ins().extractlane(pair, other);
        let patched = pos.ins().insertlane(v, b, changed);
        let w = pos.ins().extractlane(patched, changed);
        pos.ins().return_(&[x, y, z, w]);

        let f = optimize(f);
        let ret = f.layout.last_inst(entry).unwrap();
        let args = f
            .dfg
            .inst_args(ret)
            .iter()
            .map(|&arg| f.dfg.resolve_aliases(arg));
        assert!(args.eq([a, b, a, b]), "{}", f.display());
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn vector_zero_branches_test_all_reduced_bits() {
    use cranelift_codegen::ir::{
        condcodes::IntCC,
        types::{I8X8, I8X16},
    };
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(settings::builder()))
        .unwrap();
    for (ty, invert) in [(I8X8, false), (I8X16, false), (I8X16, true)] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, yes, no] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let ptr = f.dfg.append_block_param(entry, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let bytes = pos.ins().load(ty, MemFlagsData::new(), ptr, 0);
        let any = pos.ins().vany_true(bytes);
        let test = if invert {
            pos.ins().icmp_imm_s(IntCC::Equal, any, 0)
        } else {
            any
        };
        pos.ins().brif(test, yes, &[], no, &[]);
        for (block, n) in [(yes, 7), (no, 11)] {
            pos.goto_bottom(block);
            let result = pos.ins().iconst(I64, n);
            pos.ins().return_(&[result]);
        }
        let mut context = Context::for_function(f);
        context.set_disasm(true);
        let code = context.compile(&*isa, &mut Default::default()).unwrap();
        let asm = code.vcode.as_ref().unwrap();
        assert_eq!(asm.contains("umaxp"), ty == I8X16, "{asm}");
        assert!(asm.contains("cbz x") || asm.contains("cbnz x"), "{asm}");
        assert!(!asm.contains("cset "), "{asm}");
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn broadcast_keeps_the_selected_lane_in_vector_registers() {
    use cranelift_codegen::ir::types::{I8X16, I16X8, I32X4, I64X2};
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(settings::builder()))
        .unwrap();
    for (vector, lane) in [(I8X16, 15), (I16X8, 7), (I32X4, 3), (I64X2, 1)] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(vector));
        f.signature.returns.push(AbiParam::new(vector));
        let entry = f.dfg.make_block();
        f.layout.append_block(entry);
        let input = f.dfg.append_block_param(entry, vector);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let scalar = pos.ins().extractlane(input, lane);
        let result = pos.ins().splat(vector, scalar);
        pos.ins().return_(&[result]);
        let mut context = Context::for_function(f);
        context.set_disasm(true);
        let code = context.compile(&*isa, &mut Default::default()).unwrap();
        let asm = code.vcode.as_ref().unwrap();
        let select = format!("[{lane}]");
        assert!(
            asm.lines()
                .any(|line| line.contains("dup ") && line.contains(&select)),
            "{asm}"
        );
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn build_double_pairs_directly_when_both_lanes_are_defined() {
    use cranelift_codegen::ir::types::{F32X4, F64X2};
    let mut flags = settings::builder();
    flags.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    for (ty, lane, zeroed) in [
        (F64X2, 0, false),
        (F64X2, 1, false),
        (F64X2, 1, true),
        (F32X4, 1, false),
    ] {
        let mut f = Function::new();
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        f.signature.params.resize(2, AbiParam::new(ty.lane_type()));
        f.signature.returns.push(AbiParam::new(ty));
        let [x, y] = std::array::from_fn(|_| f.dfg.append_block_param(b, ty.lane_type()));
        let mut c = FuncCursor::new(&mut f).at_bottom(b);
        let base = if zeroed {
            c.ins().scalar_to_vector(ty, x)
        } else {
            c.ins().splat(ty, x)
        };
        let z = c.ins().insertlane(base, y, lane);
        c.ins().return_(&[z]);
        let mut ctx = Context::for_function(f);
        ctx.set_disasm(true);
        let code = ctx.compile(&*isa, &mut Default::default()).unwrap();
        let asm = code.vcode.as_ref().unwrap();
        assert_eq!(asm.contains("dup "), ty == F32X4, "{asm}");
        assert!(asm.contains("[1]"), "{asm}");
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn vector_multiply_uses_the_right_lane_without_a_broadcast() {
    use cranelift_codegen::ir::types::{F32X4, F64X2};
    let mut flags = settings::builder();
    flags.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    // Mask out only the three register numbers. Include both the high
    // and low selector bits, and distinguish FMUL from fused operations.
    for (ty, encodings) in [
        (F64X2, &[0x4fc09000_u32, 0x4fc09800][..]),
        (F32X4, &[0x4f809000, 0x4fa09000, 0x4f809800, 0x4fa09800][..]),
    ] {
        for (lane, &expected) in encodings.iter().enumerate() {
            for reversed in [false, true] {
                let mut f = Function::new();
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                let [x, y] = std::array::from_fn(|_| {
                    f.signature.params.push(AbiParam::new(ty));
                    f.dfg.append_block_param(b, ty)
                });
                f.signature.returns.push(AbiParam::new(ty));
                let mut c = FuncCursor::new(&mut f).at_bottom(b);
                let s = c.ins().extractlane(y, lane as u8);
                let v = c.ins().splat(ty, s);
                let z = if reversed { c.ins().fmul(v, x) } else { c.ins().fmul(x, v) };
                c.ins().return_(&[z]);
                let mut context = Context::for_function(f);
                context.set_disasm(true);
                let code = context.compile(&*isa, &mut Default::default()).unwrap();
                let asm = code.vcode.as_ref().unwrap();
                let indexed = code.buffer.data().chunks_exact(4).any(|word| {
                    u32::from_le_bytes(word.try_into().unwrap()) & 0xffe0_fc00 == expected
                });
                assert_eq!(indexed, !reversed, "{ty} lane {lane} {asm}");
                assert_eq!(asm.contains("dup "), reversed, "{ty} lane {lane} {asm}");
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn select_comparisons_share_only_identical_operands() {
    use cranelift_codegen::ir::{condcodes::IntCC, types::I32};
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(settings::builder()))
        .unwrap();
    for (input, result, first, different) in [
        (I64, I64, false, false),
        (I32, I64, true, false),
        (I64, I32, true, false),
        (I32, I32, false, true),
    ] {
        let mut f = Function::new();
        let entry = f.dfg.make_block();
        f.layout.append_block(entry);
        let [x, y, z, other] = [input, input, input, result].map(|ty| {
            f.signature.params.push(AbiParam::new(ty));
            f.dfg.append_block_param(entry, ty)
        });
        f.signature.returns.push(AbiParam::new(result));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let test = pos.ins().icmp(IntCC::Equal, x, y);
        let less = pos
            .ins()
            .icmp(IntCC::UnsignedLessThan, x, if different { z } else { y });
        let bit = pos.ins().uextend(result, less);
        let (yes, no) = if first { (bit, other) } else { (other, bit) };
        let output = pos.ins().select(test, yes, no);
        pos.ins().return_(&[output]);
        let mut context = Context::for_function(f);
        context.set_disasm(true);
        let code = context.compile(&*isa, &mut Default::default()).unwrap();
        let asm = code.vcode.as_ref().unwrap();
        let compares = asm
            .lines()
            .filter(|s| s.contains("cmp ") || s.contains("subs "))
            .count();
        assert_eq!(compares, 1 + usize::from(different), "{asm}");
        assert!(asm.contains("cset ") && asm.contains("csel "), "{asm}");
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn chain_wide_products_only_when_the_high_word_cannot_wrap() {
    use cranelift_codegen::ir::{condcodes::IntCC, types::I128};
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").unwrap();
    flags.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    for case in ["chain", "observed", "unknown", "comparison"] {
        let mut f = Function::new();
        let entry = f.dfg.make_block();
        f.layout.append_block(entry);
        let [base, factor, seed] = std::array::from_fn(|_| {
            f.signature.params.push(AbiParam::new(I64));
            f.dfg.append_block_param(entry, I64)
        });
        f.signature.returns.push(AbiParam::new(I64));
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let mem = MemFlagsData::new();
        let mut carry = seed;
        for at in [0, 8, 16, 24] {
            let x = c.ins().load(I64, mem, base, at);
            let low = c.ins().imul(x, factor);
            let high = if case == "unknown" { x } else { c.ins().umulhi(x, factor) };
            let pair = c.ins().iconcat(low, high);
            let addend = c.ins().uextend(I128, carry);
            let total = c.ins().iadd(pair, addend);
            let (value, next) = c.ins().isplit(total);
            c.ins().store(mem, value, base, at);
            carry = next;
            if case == "observed" {
                c.ins().store(mem, carry, base, at + 32);
            } else if case == "comparison" {
                let cmp = c.ins().icmp(IntCC::UnsignedLessThan, x, factor);
                let bit = c.ins().uextend(I64, cmp);
                c.ins().store(mem, bit, base, at + 32);
            }
        }
        c.ins().return_(&[carry]);
        let mut ctx = Context::for_function(f);
        ctx.set_disasm(true);
        let code = ctx.compile(&*isa, &mut Default::default()).unwrap();
        let asm = code.vcode.as_ref().unwrap();
        assert_eq!(asm.matches("adcs ").count(), if case == "chain" { 3 } else { 0 }, "{case} {asm}");
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn keep_only_live_unsigned_carries_in_flags() {
    use cranelift_codegen::ir::{Block, Value, condcodes::IntCC};
    let mut settings = settings::builder();
    settings.set("opt_level", "speed").unwrap();
    settings.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(settings))
        .unwrap();
    for add in [false, true] {
        for case in ["chain", "observed", "comparison", "wrong-seed"] {
            let mut f = Function::new();
            let [entry, body, exit]: [Block; 3] = std::array::from_fn(|_| {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                block
            });
            let [base, count, seed] = std::array::from_fn(|_| {
                f.signature.params.push(AbiParam::new(I64));
                f.dfg.append_block_param(entry, I64)
            });
            f.signature.returns.push(AbiParam::new(I64));
            let flag = f.dfg.append_block_param(body, I64);
            let left = f.dfg.append_block_param(body, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let limb = |c: &mut FuncCursor, at: i32, previous: Value| {
                let flags = MemFlagsData::new();
                let x = c.ins().load(I64, flags, base, at);
                let y = c.ins().load(I64, flags, base, at + 8);
                let bias = if case == "wrong-seed" {
                    2
                } else if add {
                    -1
                } else {
                    0
                };
                let constant = c.ins().iconst(I64, bias);
                let a = c.ins().iconcat(constant, x);
                let b = c.ins().iconcat(previous, y);
                let (result, bit) =
                    if add { c.ins().uadd_overflow(a, b) } else { c.ins().usub_overflow(a, b) };
                let (_, high) = c.ins().isplit(result);
                c.ins().store(flags, high, base, at);
                c.ins().uextend(I64, bit)
            };
            let first = limb(&mut c, 0, seed);
            c.ins().jump(body, &[first.into(), count.into()]);
            c.goto_bottom(body);
            let mid = limb(&mut c, 16, flag);
            if case == "observed" {
                c.ins().store(MemFlagsData::new(), mid, base, 64);
            }
            let last = limb(&mut c, 32, mid);
            let next = c.ins().iadd_imm_s(left, -1);
            let test = if case == "comparison" {
                c.ins().icmp(IntCC::UnsignedGreaterThan, next, seed)
            } else {
                next
            };
            c.ins().brif(test, body, &[last.into(), next.into()], exit, &[]);
            c.goto_bottom(exit);
            c.ins().return_(&[last]);
            let mut ctx = Context::for_function(f);
            ctx.set_disasm(true);
            let code = ctx.compile(&*isa, &mut Default::default()).unwrap();
            let asm = code.vcode.as_ref().unwrap();
            let flagged = if add { "adcs " } else { "sbcs " };
            let restore = if add { "adds " } else { "subs " };
            assert_eq!(asm.matches(flagged).count(), 3, "{case} {asm}");
            let restores = asm.matches(restore).count();
            if case == "chain" {
                assert_eq!(restores, 1, "{case} {asm}");
            } else {
                assert!(restores >= 2, "{case} {asm}");
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn checked_power_of_two_products_test_exactly_the_discarded_bits() {
    use cranelift_codegen::ir::TrapCode;
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").unwrap();
    flags.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    for (factor, observed) in [1, 2, 11, 31, 32, 63]
        .map(|k| (1u64 << k, false))
        .into_iter()
        .chain([(0, false), (1, false), (3, false), (u64::MAX, false), (8, true)])
    {
        for left in [true, false] {
            let mut f = Function::new();
            f.signature.params.push(AbiParam::new(I64));
            f.signature.returns.resize(if observed { 2 } else { 1 }, AbiParam::new(I64));
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            let x = f.dfg.append_block_param(block, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(block);
            let y = c.ins().iconst(I64, factor as i64);
            let (a, b) = if left { (y, x) } else { (x, y) };
            let (lo, flag) = c.ins().umul_overflow(a, b);
            if observed {
                let high = c.ins().uextend(I64, flag);
                c.ins().return_(&[lo, high]);
            } else {
                c.ins().trapnz(flag, TrapCode::INTEGER_OVERFLOW);
                c.ins().return_(&[lo]);
            }
            let mut ctx = Context::for_function(f);
            ctx.set_disasm(true);
            let code = ctx.compile(&*isa, &mut Default::default()).unwrap();
            let asm = code.vcode.as_ref().unwrap();
            let words = code.buffer.data().chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap()));
            let mask = words.clone().find(|w| w & 0xffc0_001f == 0xf240_001f);
            if !observed && factor > 1 && factor.is_power_of_two() {
                let k = factor.trailing_zeros();
                // TST uses a logical immediate of k low ones rotated right by k.
                let test = 0xf240_001f | (k << 16) | ((k - 1) << 10);
                assert_eq!(mask.map(|w| w & !0x3e0), Some(test), "{factor} {asm}");
                let lsl = 0xd340_0000 | ((64 - k) << 16) | ((63 - k) << 10);
                assert!(words.into_iter().any(|w| w & 0xffff_fc00 == lsl), "{factor} {asm}");
                assert!(!asm.contains("umulh "), "{asm}");
            } else {
                assert!(mask.is_none(), "{factor} {asm}");
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn narrow_loads_clear_the_high_bits_even_when_the_load_cannot_move() {
    use cranelift_codegen::ir::types::{I8, I16, I32};
    let mut flags = settings::builder();
    flags.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    for ty in [I8, I16, I32] {
        for computed in [true, false] {
            let mut f = Function::new();
            f.signature.params.push(AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            let p = f.dfg.append_block_param(block, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(block);
            let flags = MemFlagsData::new();
            let old = c.ins().load(ty, flags, p, 0);
            let new = c.ins().iadd(old, old);
            c.ins().store(flags, new, p, 0);
            let wide = c.ins().uextend(I64, if computed { new } else { old });
            c.ins().return_(&[wide]);
            let mut ctx = Context::for_function(f);
            ctx.set_disasm(true);
            let code = ctx.compile(&*isa, &mut Default::default()).unwrap();
            let asm = code.vcode.as_ref().unwrap();
            assert!(asm.find("ldr").unwrap() < asm.find("str").unwrap(), "{asm}");
            // A wrapping narrow add may leave bits above the declared width.
            if ty != I32 {
                let extend = if ty == I8 { "uxtb " } else { "uxth " };
                assert_eq!(asm.contains(extend), computed, "{ty} {asm}");
            } else if !computed {
                assert!(!asm.contains("uxtw "), "{asm}");
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn checked_register_arithmetic_branches_on_the_original_flags() {
    use cranelift_codegen::ir::{TrapCode, types::I32};
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").unwrap();
    flags.set("regalloc_checker", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    for ty in [I32, I64] {
        for (op, condition) in [
            (Opcode::UsubOverflow, 3), // LO
            (Opcode::SsubOverflow, 6), // VS
            (Opcode::SaddOverflow, 6),
        ] {
            for observed in [false, true] {
                let mut f = Function::new();
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                f.signature.params.resize(2, AbiParam::new(ty));
                f.signature.returns.resize(if observed { 2 } else { 1 }, AbiParam::new(ty));
                let [a, b] = [(); 2].map(|_| f.dfg.append_block_param(block, ty));
                let mut c = FuncCursor::new(&mut f).at_bottom(block);
                let (low, bit) = match op {
                    Opcode::UsubOverflow => c.ins().usub_overflow(a, b),
                    Opcode::SsubOverflow => c.ins().ssub_overflow(a, b),
                    _ => c.ins().sadd_overflow(a, b),
                };
                if observed {
                    let out = c.ins().uextend(ty, bit);
                    c.ins().return_(&[low, out]);
                } else {
                    c.ins().trapnz(bit, TrapCode::INTEGER_OVERFLOW);
                    c.ins().return_(&[low]);
                }
                let mut ctx = Context::for_function(f);
                ctx.set_disasm(true);
                let code = ctx.compile(&*isa, &mut Default::default()).unwrap();
                let asm = code.vcode.as_ref().unwrap();
                assert_eq!(asm.contains("cset "), observed, "{op} {asm}");
                if !observed {
                    let mut words = code.buffer.data().chunks_exact(4)
                        .map(|w| u32::from_le_bytes(w.try_into().unwrap()));
                    assert!(words.any(|w| w & 0xff00_001f == 0x5400_0000 | condition), "{op} {asm}");
                    assert_eq!(asm.matches(if op == Opcode::SaddOverflow { "adds " } else { "subs " }).count(), 1, "{op} {asm}");
                }
            }
        }
    }
}

#[test]
fn a_narrow_store_reuses_the_arithmetic_already_checked_in_its_block() {
    use cranelift_codegen::ir::{TrapCode, condcodes::IntCC, types::{I8, I16, I32}};
    for ty in [I8, I16, I32] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(I64));
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        let ptr = f.dfg.append_block_param(block, I64);
        let mut c = FuncCursor::new(&mut f).at_bottom(block);
        let byte = c.ins().load(ty, MemFlagsData::new(), ptr, 0);
        let word = c.ins().uextend(I64, byte);
        let one = c.ins().iconst(I64, 1);
        let sum = c.ins().iadd(word, one);
        let past = c.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, sum, (1i64 << ty.bits()) - 1);
        c.ins().trapnz(past, TrapCode::INTEGER_OVERFLOW);
        let narrow = c.ins().ireduce(ty, sum);
        c.ins().store(MemFlagsData::new(), narrow, ptr, 0);
        c.ins().return_(&[]);
        let f = optimize(f);
        let ops = |op| f.layout.block_insts(block).filter(|&i| f.dfg.insts[i].opcode() == op).count();
        assert_eq!(ops(Opcode::Trapnz), 1, "{}", f.display());
        assert_eq!(ops(Opcode::Iadd), 1, "{}", f.display());
        assert_eq!(ops(Opcode::Ireduce), 1, "{}", f.display());
    }
}

#[test]
fn native_verifier_checks_input_stale_edges_and_phi_edits() {
    let mut flags = settings::builder();
    flags.set("enable_verifier", "true").unwrap();
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .unwrap()
        .finish(settings::Flags::new(flags))
        .unwrap();
    let branch = |left: bool| {
        let mut f = Function::new();
        let [entry, a, b] = [(); 3].map(|_| f.dfg.make_block());
        for block in [entry, a, b] {
            f.layout.append_block(block);
        }
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        c.ins().jump(if left { a } else { b }, &[]);
        for block in [a, b] {
            c.goto_bottom(block);
            c.ins().return_(&[]);
        }
        f
    };
    let mut ctx = Context::for_function(branch(true));
    ctx.compute_cfg();
    ctx.verify(&*isa).unwrap();
    ctx.func = branch(false);
    let errors = ctx.verify(&*isa).unwrap_err().to_string();
    assert!(errors.contains("successor") && errors.contains("predecessor"), "{errors}");
    assert!(ctx.compile(&*isa, &mut Default::default()).is_err());

    let mut malformed = branch(true);
    malformed.signature.returns.push(AbiParam::new(I64));
    let mut ctx = Context::for_function(malformed);
    assert!(ctx.optimize(&*isa, &mut Default::default()).is_err());
    ctx.flowgraph();
    assert!(ctx.remove_constant_phis(&*isa).is_err());

    let mut f = Function::new();
    f.signature.returns.push(AbiParam::new(I64));
    let [entry, exit] = [(); 2].map(|_| f.dfg.make_block());
    f.layout.append_block(entry);
    f.layout.append_block(exit);
    let carried = f.dfg.append_block_param(exit, I64);
    let mut c = FuncCursor::new(&mut f).at_bottom(entry);
    let v = c.ins().iconst(I64, 42);
    c.ins().jump(exit, &[v.into()]);
    c.goto_bottom(exit);
    c.ins().return_(&[carried]);
    let mut rebuilt = Context::for_function(f.clone());
    rebuilt.flowgraph();
    rebuilt.optimize(&*isa, &mut Default::default()).unwrap();
    let mut ctx = Context::for_function(f);
    ctx.optimize(&*isa, &mut Default::default()).unwrap();
    assert!(ctx.func.dfg.block_params(exit).is_empty());
    ctx.verify(&*isa).unwrap();
    assert_eq!(rebuilt.func.display().to_string(), ctx.func.display().to_string());
}

#[test]
fn fresh_graph_preserves_reachability_and_clears_orphan_tables() {
    use cranelift_codegen::ir::{BlockCall, JumpTableData};
    for dead in [false, true] {
        let mut f = Function::new();
        let [entry, exit] = [(); 2].map(|_| f.dfg.make_block());
        f.layout.append_block(entry);
        f.layout.append_block(exit);
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        c.ins().jump(exit, &[]);
        c.goto_bottom(exit);
        c.ins().return_(&[]);
        let call = BlockCall::new(exit, [], &mut f.dfg.value_lists);
        let orphan = if dead {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            FuncCursor::new(&mut f).at_bottom(b).ins().return_(&[]);
            None
        } else {
            Some(f.create_jump_table(JumpTableData::new(call, &[call])))
        };
        let f = optimize(f);
        assert_eq!(f.layout.blocks().count(), 2);
        if let Some(table) = orphan {
            assert!(f.dfg.jump_tables[table].as_slice().is_empty());
        }
    }
}
