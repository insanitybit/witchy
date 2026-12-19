use super::*;
use crate::compiler::native::scalar;
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{AbiParam, AliasRegionData, Endianness, InstBuilder, MemFlagsData, Signature, TrapCode, types::I64},
    isa::CallConv,
    settings, verify_function,
};

fn run(f: &mut Function, enabled: bool, budget: usize) -> scalar::Counts {
    let flags = settings::Flags::new(settings::builder());
    verify_function(&*f, &flags).unwrap();
    let mut counts = scalar::Counts { joined: true, read_reuse: enabled, ..Default::default() };
    let mut left = budget;
    scalar::run(f, &Flow::new(f), &mut counts, &mut left, true, true);
    assert!(counts.visits <= budget);
    verify_function(&*f, &flags).unwrap();
    counts
}

#[test]
fn reuse_requires_the_same_access_and_stable_memory_on_every_path() {
    for case in [
        "same",
        "disjoint",
        "store",
        "unknown",
        "atomic",
        "fence",
        "volatile",
        "volatile-store",
        "call",
        "sequence",
        "different",
        "other-region",
        "long",
        "endian",
        "narrow",
        "signed",
        "volatile-read",
        "trap",
        "disabled",
        "budget",
        "sibling",
    ] {
        let mut f = Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let sig = f.import_signature(Signature::new(CallConv::SystemV));
        let [entry, left, right, join] = [(); 4].map(|_| f.dfg.make_block());
        for b in [entry, left, right, join] {
            f.layout.append_block(b)
        }
        let [base, key] = [(); 2].map(|_| f.dfg.append_block_param(entry, I64));
        let forwarded = f.dfg.append_block_param(join, I64);
        let [a, b] = [0, 1].map(|user_id| {
            MemFlagsData::new().with_alias_region(Some(
                f.dfg.alias_regions.insert(AliasRegionData { user_id, description: "field".into() }),
            ))
        });
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let offset = pos.ins().iconst(I64, 8);
        let field = pos.ins().iadd(base, offset);
        let load = |p: &mut FuncCursor<'_>| match case {
            "signed" => p.ins().sload8(I64, a, field, 0),
            _ => p.ins().load(I64, a, field, 0),
        };
        let first = (case != "sibling").then(|| load(&mut pos));
        pos.ins().brif(key, left, &[], right, &[]);
        pos.goto_bottom(left);
        let first = first.unwrap_or_else(|| load(&mut pos));
        match case {
            "store" => {
                pos.ins().store(a, key, base, 8);
            }
            "disjoint" => {
                pos.ins().store(b, base, key, 8);
            }
            "unknown" => {
                pos.ins().store(MemFlagsData::new(), key, base, 8);
            }
            "volatile-store" => {
                pos.ins().store(b.with_volatile(true), base, key, 8);
            }
            "atomic" => {
                pos.ins().atomic_load(I64, b, key);
            }
            "volatile" => {
                pos.ins().load(I64, b.with_volatile(true), key, 0);
            }
            "fence" => {
                pos.ins().fence();
            }
            "sequence" => {
                pos.ins().sequence_point();
            }
            "call" => {
                pos.ins().call_indirect(sig, key, &[]);
            }
            "trap" => {
                pos.ins().trapz(key, TrapCode::unwrap_user(1));
            }
            "long" => {
                // Repeated identical checks would already have folded.
                let mut value = key;
                for _ in 0..65 {
                    value = pos.ins().iadd(value, offset);
                }
                pos.ins().trapz(value, TrapCode::unwrap_user(1));
            }
            _ => {}
        }
        pos.ins().jump(join, &[base.into()]);
        pos.goto_bottom(right);
        pos.ins().jump(join, &[base.into()]);
        pos.goto_bottom(join);
        let second = match case {
            "different" => pos.ins().load(I64, a, forwarded, 0),
            "other-region" => pos.ins().load(I64, b, forwarded, 8),
            "endian" => pos.ins().load(I64, a.with_endianness(Endianness::Big), forwarded, 8),
            "narrow" | "signed" => pos.ins().uload8(I64, a, forwarded, 8),
            "volatile-read" => pos.ins().load(I64, a.with_volatile(true), forwarded, 8),
            _ => pos.ins().load(I64, a, forwarded, 8),
        };
        pos.ins().return_(&[second]);
        let counts = run(&mut f, case != "disabled", if case == "budget" { 1 } else { 4096 });
        let expected = matches!(case, "same" | "disjoint" | "trap");
        assert_eq!(f.dfg.resolve_aliases(second) == first, expected, "{case}");
        assert_eq!(counts.removed_read, expected, "{case}");
        // The first, potentially trapping read remains even without a use.
        let ValueDef::Result(read, _) = f.dfg.value_def(first) else { panic!() };
        assert!(f.layout.inst_block(read).is_some());
        if case == "trap" {
            assert_eq!(f.dfg.insts[f.layout.first_inst(left).unwrap()].opcode(), Op::Trapz);
        }
    }
}

#[test]
fn ordered_address_terms_and_cache_misses_preserve_distinct_values() {
    let mut f = Function::new();
    f.signature.params.resize(2, AbiParam::new(I64));
    f.signature.returns.resize(4, AbiParam::new(I64));
    let block = f.dfg.make_block();
    f.layout.append_block(block);
    let [x, n] = [(); 2].map(|_| f.dfg.append_block_param(block, I64));
    let mut c = FuncCursor::new(&mut f).at_bottom(block);
    let flags = MemFlagsData::new();
    let p = c.ins().ishl(x, n);
    let first = c.ins().load(I64, flags, p, 0);
    let q = c.ins().ishl(x, n);
    let second = c.ins().load(I64, flags, q, 0);
    let swapped = c.ins().ishl(n, x);
    let unsigned = c.ins().ushr(x, n);
    let signed = c.ins().sshr(x, n);
    // Same cache index, different displacement.
    let other = c.ins().load(I64, flags, p, 256);
    let result = c.ins().iadd(second, other);
    c.ins().return_(&[result, swapped, unsigned, signed]);
    let flow = Flow::new(&f);
    let inst = |v| match f.dfg.value_def(v) {
        ValueDef::Result(i, _) => i,
        _ => unreachable!(),
    };
    let (start, end) = (inst(first), inst(second));
    assert_eq!(stable_between(&f, &flow, start, end, None, |_| false), None);
    run(&mut f, true, 4096);
    assert_eq!(f.dfg.resolve_aliases(q), p);
    assert_eq!(f.dfg.resolve_aliases(second), first);
    for v in [swapped, unsigned, signed, other] {
        assert_eq!(f.dfg.resolve_aliases(v), v);
    }
}

#[test]
fn loop_backedge_checks_the_tail_after_the_repeated_read() {
    for writes in [false, true] {
        let mut f = Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, header, exit] = [(); 3].map(|_| f.dfg.make_block());
        for b in [entry, header, exit] {
            f.layout.append_block(b)
        }
        let p = f.dfg.append_block_param(entry, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let flags = MemFlagsData::new();
        let first = pos.ins().load(I64, flags, p, 0);
        pos.ins().jump(header, &[]);
        pos.goto_bottom(header);
        let second = pos.ins().load(I64, flags, p, 0);
        let next = pos.ins().iadd(second, first);
        if writes {
            pos.ins().store(flags, next, p, 0);
        }
        pos.ins().brif(next, header, &[], exit, &[]);
        pos.goto_bottom(exit);
        pos.ins().return_(&[second]);
        run(&mut f, true, 4096);
        assert_eq!(f.dfg.resolve_aliases(second) == first, !writes);
    }
}
