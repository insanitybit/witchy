//! Recover two-word wrapping arithmetic after inlining and select folding.
//! For B = 2^64, (x + y) mod B < x iff x + y >= B. Likewise x < y
//! is the borrow of x - y. Joining these computations lets the target
//! keep the flag between the low and high operations.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Function, Inst, InstBuilder, InstructionData as Data, Opcode as Op, Value, ValueDef,
        condcodes::IntCC,
        types::{I64, I128},
    },
};

fn definition(f: &Function, value: Value) -> Option<Inst> {
    let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(value)) else {
        return None;
    };
    Some(i)
}

// Private two-word aggregates are often packed on return and unpacked
// more than once by the caller. An extracted high word may occur after
// the low addition even though both scalar inputs were ready before it.
fn word(f: &Function, value: Value) -> Value {
    let d = &f.dfg;
    let v = d.resolve_aliases(value);
    if let Some(extract) = definition(f, v)
        && let Data::BinaryImm8 {
            opcode: Op::Extractlane,
            arg,
            imm: lane,
        } = d.insts[extract]
        && d.value_type(arg) == cranelift_codegen::ir::types::I64X2
        && let Some(insert) = definition(f, arg)
        && let Data::TernaryImm8 {
            opcode: Op::Insertlane,
            args: [base, high],
            imm: 1,
        } = d.insts[insert]
    {
        if lane == 1 {
            return d.resolve_aliases(high);
        }
        if let Some(splat) = definition(f, base)
            && let Data::Unary {
                opcode: Op::Splat,
                arg,
            } = d.insts[splat]
        {
            return d.resolve_aliases(arg);
        }
    }
    v
}

pub(super) fn comparison(f: &Function, flag: Value) -> Option<(Value, Value)> {
    let d = &f.dfg;
    let mut i = definition(f, flag)?;
    if let Data::Ternary {
        opcode: Op::Select,
        args: [test, yes, no],
    } = d.insts[i]
    {
        for (v, want) in [(yes, 1), (no, 0)] {
            let Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } = d.insts[definition(f, v)?]
            else {
                return None;
            };
            if imm.bits() != want {
                return None;
            }
        }
        i = definition(f, test)?;
    }
    if let Data::Unary {
        opcode: Op::Uextend,
        arg,
    } = d.insts[i]
    {
        i = definition(f, arg)?;
    }
    let Data::IntCompare {
        opcode: Op::Icmp,
        cond,
        args,
    } = d.insts[i]
    else {
        return None;
    };
    let [x, y] = args.map(|v| word(f, v));
    if d.value_type(x) != I64 {
        return None;
    }
    match cond {
        IntCC::UnsignedLessThan => Some((x, y)),
        IntCC::UnsignedGreaterThan => Some((y, x)),
        _ => None,
    }
}

fn low_word(f: &Function, high: Inst, op: Op, flag: Value) -> Option<Inst> {
    let (x, y) = comparison(f, flag)?;
    let d = &f.dfg;
    if op == Op::Iadd {
        let low = definition(f, x)?;
        let Data::Binary {
            opcode: Op::Iadd,
            args,
        } = d.insts[low]
        else {
            return None;
        };
        if f.layout.inst_block(low) == f.layout.inst_block(high)
            && args.iter().any(|&v| word(f, v) == y)
        {
            return Some(low);
        }
    } else {
        // A borrow compares the inputs, so there is no direct use of
        // the low result. Only pair it with a nearby matching subtraction.
        let mut cursor = high;
        for _ in 0..12 {
            cursor = f.layout.prev_inst(cursor)?;
            if let Data::Binary {
                opcode: Op::Isub,
                args,
            } = d.insts[cursor]
                && args.map(|v| word(f, v)) == [x, y]
            {
                return Some(cursor);
            }
        }
    }
    None
}

pub(super) fn combine(
    f: &mut Function,
    budget: &mut usize,
    mut sites: Option<&mut String>,
) -> (&'static str, usize) {
    let size = f.dfg.num_insts();
    if !(4..=2048).contains(&size) {
        return ("size", 0);
    }
    if size > *budget {
        return ("budget", 0);
    }
    *budget -= size;
    let mut changed = 0;
    let mut block = f.layout.entry_block();
    while let Some(b) = block {
        block = f.layout.next_block(b);
        let mut cursor = f.layout.first_inst(b);
        while let Some(high) = cursor {
            cursor = f.layout.next_inst(high);
            let Data::Binary {
                opcode: op @ (Op::Iadd | Op::Isub),
                args: [a, b],
            } = f.dfg.insts[high]
            else {
                continue;
            };
            if f.dfg.value_type(a) != I64 {
                continue;
            }
            let (low, upper) = if let Some(i) = low_word(f, high, op, b) {
                (i, a)
            } else if op == Op::Iadd
                && let Some(i) = low_word(f, high, op, a)
            {
                (i, b)
            } else {
                continue;
            };
            // Both words are in one block. Any incoming SSA value is
            // available at both. A local definition must precede the low
            // operation, including a secondary result or forwarded alias.
            let upper = word(f, upper);
            if let ValueDef::Result(def, _) = f.dfg.value_def(upper)
                && f.layout.inst_block(def) == f.layout.inst_block(low)
                && !f.layout.pp_cmp(def, low).is_lt()
            {
                continue;
            }
            let Data::Binary { args: [x, y], .. } = f.dfg.insts[low] else {
                unreachable!()
            };
            let (x, y) = (word(f, x), word(f, y));
            let mut pos = FuncCursor::new(f).at_inst(low);
            let lhs = pos.ins().iconcat(x, upper);
            let rhs = pos.ins().uextend(I128, y);
            let wide = if op == Op::Iadd {
                pos.ins().iadd(lhs, rhs)
            } else {
                pos.ins().isub(lhs, rhs)
            };
            let (lo, hi) = pos.ins().isplit(wide);
            for (old, new) in [(low, lo), (high, hi)] {
                let result = f.dfg.first_result(old);
                f.dfg.clear_results(old);
                f.dfg.change_to_alias(result, new);
                f.layout.remove_inst(old);
            }
            if let Some(sites) = sites.as_deref_mut() {
                use std::fmt::Write as _;
                if !sites.is_empty() {
                    sites.push(',');
                }
                write!(sites, "{low}+{high}={op}").unwrap();
            }
            changed += 1;
            if changed == 16 {
                return ("applied", changed);
            }
        }
    }
    (if changed == 0 { "no-match" } else { "applied" }, changed)
}
