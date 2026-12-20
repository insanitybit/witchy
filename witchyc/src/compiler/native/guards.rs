//! Simplify branches and redundant conditional traps after range and alias analysis. All flow facts expire
//! when pending edits commit. No instruction preceding a branch is moved.
pub(super) mod returned;
use super::{alias::Flow, reads};
use cranelift_codegen::ir::{
    Function, InstructionData as Data, Opcode as Op, Value, ValueDef, condcodes::{CondCode, IntCC},
};

// Same-width integers have five possible joint orderings. When sign
// bits differ the signed and unsigned comparisons point opposite ways.
const EQ: u8 = 1;
const BOTH_LT: u8 = 2;
const BOTH_GT: u8 = 4;
const ONLY_SIGNED_LT: u8 = 8;
const ONLY_UNSIGNED_LT: u8 = 16;
const ALL: u8 = EQ | BOTH_LT | BOTH_GT | ONLY_SIGNED_LT | ONLY_UNSIGNED_LT;

fn orders(cc: IntCC) -> u8 {
    use IntCC::*;
    match cc {
        Equal => EQ,
        NotEqual => ALL ^ EQ,
        SignedLessThan => BOTH_LT | ONLY_SIGNED_LT,
        SignedGreaterThan => BOTH_GT | ONLY_UNSIGNED_LT,
        UnsignedLessThan => BOTH_LT | ONLY_UNSIGNED_LT,
        UnsignedGreaterThan => BOTH_GT | ONLY_SIGNED_LT,
        SignedLessThanOrEqual => EQ | BOTH_LT | ONLY_SIGNED_LT,
        SignedGreaterThanOrEqual => EQ | BOTH_GT | ONLY_UNSIGNED_LT,
        UnsignedLessThanOrEqual => EQ | BOTH_LT | ONLY_UNSIGNED_LT,
        UnsignedGreaterThanOrEqual => EQ | BOTH_GT | ONLY_SIGNED_LT,
    }
}

#[derive(Default)]
pub(super) struct Counts {
    pub visits: usize,
    pub branches: usize,
    pub removed: usize,
    pub checks: usize,
    pub sites: Option<String>,
}

impl Counts {
    fn charge(&mut self, remaining: &mut usize, i: cranelift_codegen::ir::Inst) -> bool {
        if *remaining == 0 || self.visits == 8192 {
            self.site(i, "budget");
            return false;
        }
        *remaining -= 1;
        self.visits += 1;
        true
    }

    fn site(&mut self, i: cranelift_codegen::ir::Inst, outcome: &str) {
        if let Some(sites) = &mut self.sites {
            use std::fmt::Write;
            if !sites.is_empty() {
                sites.push(',');
            }
            let _ = write!(sites, "{i}={outcome}");
        }
    }
}

// Prove just the operand used in a comparison. A loop may have many
// other parameters, including recurrences and effectful definitions.
// Follow every incoming value of this one column, through nested joins
// and latches. All seeds must be the same literal. A cycle is evidence
// only of forwarding and does not supply its own initial value.
fn carries_literal(
    f: &Function, flow: &Flow, value: Value, bits: i64,
    counts: &mut Counts, remaining: &mut usize,
) -> Option<bool> {
    let d = &f.dfg;
    let mut pending = [value; 16];
    let (mut seen, mut len) = (0, 1);
    let mut edges = 0;
    let mut seeded = false;
    while seen < len {
        let ValueDef::Param(block, column) = d.value_def(pending[seen]) else { return Some(false) };
        if Some(block) == f.layout.entry_block() || column >= 64 { return Some(false) }
        seen += 1;
        let mut found = false;
        for edge in flow.cfg.pred_iter(block) {
            if edges == 64 { return Some(false) }
            edges += 1;
            if !counts.charge(remaining, edge.inst) { return None }
            if !flow.domtree.is_reachable(edge.block) { continue }
            let data = &d.insts[edge.inst];
            if !matches!(data.opcode(), Op::Brif | Op::Jump) { return Some(false) }
            // Either arm may reach the join, with independent arguments.
            for dest in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                if dest.block(&d.value_lists) != block { continue }
                let Some(arg) = dest.args(&d.value_lists).nth(column).and_then(|arg| arg.as_value())
                    else { return Some(false) };
                let v = d.resolve_aliases(arg);
                found = true;
                match d.value_def(v) {
                    ValueDef::Result(i, 0) if matches!(d.insts[i], Data::UnaryImm {
                        opcode: Op::Iconst, imm,
                    } if imm.bits() == bits) => seeded = true,
                    ValueDef::Param(..) => {
                        if pending[..len].contains(&v) { continue }
                        if len == pending.len() { return Some(false) }
                        pending[len] = v;
                        len += 1;
                    }
                    _ => return Some(false),
                }
            }
        }
        if !found { return Some(false) }
    }
    Some(seeded)
}

pub(super) fn simplify(
    f: &mut Function,
    flow: &Flow,
    counts: &mut Counts,
    remaining: &mut usize,
    across_joins: bool,
    checks: bool,
    bound_inputs: bool,
) -> &'static str {
    // Keep both loads and their possible faults. Only the second test
    // is redundant, and only if the location cannot have changed.
    let bound_inputs = bound_inputs && across_joins && checks;
    let mut read_only = true;
    let mut written = 0u64;
    let mut traps = Vec::new();
    let mut pending = Vec::new();
    for b in f.layout.blocks() {
        // A discarded arm cannot clobber loads on an executable path.
        // Match the scope of the dominance walk below.
        if across_joins && !flow.domtree.is_reachable(b) {
            continue;
        }
        for i in f.layout.block_insts(b) {
            if !counts.charge(remaining, i) {
                return "budget";
            }
            let op = f.dfg.insts[i].opcode();
            if reads::barrier(f, i) {
                read_only = false;
                // Only plain writes with a trusted disjoint region can be
                // ignored. All unknown effects fence every region.
                if bound_inputs && written != u64::MAX {
                    written |= reads::written_region(f, i)
                        .and_then(|r| 1u64.checked_shl(r.as_u32())).unwrap_or(u64::MAX);
                }
            }
            if op == Op::Brif {
                counts.branches += 1;
            } else if checks && across_joins && traps.len() < 16
                && let Data::CondTrap { opcode: Op::Trapz | Op::Trapnz, arg, .. } = f.dfg.insts[i]
                && let ValueDef::Result(cmp, 0) = f.dfg.value_def(f.dfg.resolve_aliases(arg))
                && f.dfg.insts[cmp].opcode() == Op::Icmp
            {
                // Only the scalar success of an existing comparison. This
                // excludes overflow flags, unconditional traps and vectors.
                traps.push((b, i, arg));
            }
        }
    }
    if counts.branches + traps.len() < 2 {
        return "few-branches";
    }
    let canonical = |v| flow.resolved(f, v);
    let def = |v| match f.dfg.value_def(canonical(v)) {
        ValueDef::Result(i, 0) => Some(&f.dfg.insts[i]),
        _ => None,
    };
    let comparison = |mut v| {
        if let Some(Data::Unary {
            opcode: Op::Uextend,
            arg,
        }) = def(v)
        {
            v = *arg;
        }
        match def(v)? {
            Data::IntCompare {
                cond, args: [a, b], ..
            } if f.dfg.value_type(*a).is_int() => Some((*cond, canonical(*a), canonical(*b))),
            _ => None,
        }
    };
    let load = |v| match f.dfg.value_def(v) {
        ValueDef::Result(i, 0) if f.dfg.insts[i].opcode() == Op::Load =>
            reads::Read::at(f, flow, i).map(|place| (i, place)),
        _ => None,
    };
    let literal = |v| match def(v)? {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    };
    let align = |(cc, a, b): (IntCC, Value, Value), test: (IntCC, Value, Value),
                 counts: &mut Counts, remaining: &mut usize| {
        let mut exhausted = false;
        let mut equal = |x, y| {
            if x == y { return true }
            if f.dfg.value_type(x) != f.dfg.value_type(y) { return false }
            let left = literal(x);
            match (left, literal(y)) {
                (Some(a), Some(b)) => return a == b,
                (Some(bits), None) | (None, Some(bits)) => {
                    if !bound_inputs || exhausted { return false }
                    let param = if left.is_some() { y } else { x };
                    if !matches!(f.dfg.value_def(param), ValueDef::Param(..)) { return false }
                    return match carries_literal(f, flow, param, bits, counts, remaining) {
                        Some(same) => same,
                        None => { exhausted = true; false }
                    };
                }
                _ => {}
            }
            let (Some((start, place)), Some((end, other))) = (load(x), load(y)) else { return false };
            if place != other { return false }
            if read_only { return true }
            let region = if bound_inputs { f.dfg.mem_flags[place.flags].alias_region() } else { None };
            if region
                .and_then(|r| 1u64.checked_shl(r.as_u32())).is_some_and(|mask| mask & written == 0)
            {
                return true;
            }
            if !across_joins || exhausted { return false }
            match reads::stable_between(f, flow, start, end, region, |i| counts.charge(remaining, i)) {
                Some(same) => same,
                None => { exhausted = true; false }
            }
        };
        let cc = if equal(a, test.1) && equal(b, test.2) {
            Some(cc)
        } else if equal(a, test.2) && equal(b, test.1) {
            Some(cc.swap_args())
        } else {
            None
        };
        if exhausted { Err(()) } else { Ok(cc) }
    };
    // Keep the existing branch walk first. An identical pair of length
    // reads may be visible only after the scalar pass unified two addresses.
    // Check traps against the very same pre-edit CFG and value versions.
    let branches = f.layout.blocks().filter_map(|block| {
        if across_joins && !flow.domtree.is_reachable(block) {
            return None;
        }
        let i = f.layout.last_inst(block)?;
        let Data::Brif { arg, .. } = f.dfg.insts[i] else { return None };
        Some((block, i, arg))
    });
    for (block, i, arg) in branches.chain(traps.iter().copied()) {
        let Some(test) = comparison(arg) else {
            counts.site(i, "unsupported-test");
            continue;
        };
        // Only a unique incoming edge proves an outcome. At a join skip
        // both arms and resume at the common dominator. No conclusion
        // about the direction taken at the fork survives the join.
        let before = pending.len();
        let mut possible = ALL;
        let mut offset = if bound_inputs { super::ranges::Offset::new(f, test) } else { None };
        let mut child = block;
        // Inlined helpers often add several forwarding jumps between
        // a window bound and its element check. Charge every edge, but
        // keep the same cap on the number of usable premises.
        for _ in 0..if offset.is_some() { 24 } else { 8 } {
            let mut incoming = None;
            let mut joined = false;
            for edge in flow.cfg.pred_iter(child) {
                // The original single-predecessor walk retains its
                // historical instruction-only budget under group opt-out.
                if across_joins {
                    if !counts.charge(remaining, i) {
                        return "budget";
                    }
                    if !flow.domtree.is_reachable(edge.block) {
                        continue;
                    }
                }
                if incoming.is_some() {
                    joined = true;
                    break;
                }
                incoming = Some(edge);
            }
            let Some(pred) = incoming else { break };
            if joined {
                if across_joins && flow.domtree.is_reachable(child)
                    && let Some(parent) = flow.domtree.idom(child)
                {
                    child = parent;
                    continue;
                }
                break;
            }
            if pred.block == block {
                break;
            }
            match f.dfg.insts[pred.inst] {
                Data::Jump { .. } => child = pred.block,
                Data::Brif {
                    arg, blocks: arms, ..
                } => {
                    let [yes, no] = arms.map(|a| a.block(&f.dfg.value_lists));
                    if yes == no {
                        break;
                    }
                    if let Some((cc, a, b)) = comparison(arg) {
                        if let Some(goal) = &mut offset {
                            goal.record(f, (cc, a, b), child == yes);
                        }
                        let Ok(cc) = align((cc, a, b), test, counts, remaining) else { return "budget" };
                        if let Some(cc) = cc {
                            let known = if child == yes { cc } else { cc.complement() };
                            if across_joins {
                                possible &= orders(known);
                                let accepted = possible & orders(test.0);
                                if possible == 0 {
                                    break;
                                }
                                if accepted == 0 || accepted == possible {
                                    pending.push((i, accepted != 0));
                                    break;
                                }
                            } else if test.0 == known || test.0 == known.complement() {
                                pending.push((i, test.0 == known));
                                break;
                            }
                        }
                    }
                    child = pred.block;
                }
                _ => break,
            }
        }
        // A conditional trap that dominates this instruction has already
        // succeeded. Use instruction dominance even within a single block.
        // Keep the first fault, and never turn a predicted failure into an
        // unconditional trap. Intersect all available success conditions.
        if pending.len() == before && possible != 0 && !traps.is_empty() {
            for &(_, prior, condition) in &traps {
                if !counts.charge(remaining, i) { return "budget" }
                if prior == i || !flow.domtree.dominates(prior, i, &f.layout) { continue }
                let Some(premise) = comparison(condition) else { continue };
                if let Some(goal) = &mut offset {
                    goal.record(f, premise, f.dfg.insts[prior].opcode() == Op::Trapz);
                }
                let Ok(cc) = align(premise, test, counts, remaining) else { return "budget" };
                if let Some(cc) = cc {
                    let success = if f.dfg.insts[prior].opcode() == Op::Trapz { cc } else { cc.complement() };
                    possible &= orders(success);
                    if possible == 0 { break }
                }
            }
            let accepted = possible & orders(test.0);
            if possible != 0 && (accepted == 0 || accepted == possible) {
                pending.push((i, accepted != 0));
            }
        }
        if pending.len() == before && possible != 0 && let Some(goal) = offset {
            if !counts.charge(remaining, i) { return "budget" }
            if let Some(truth) = goal.prove(f, flow) {
                counts.site(i, "bounded-offset");
                pending.push((i, truth));
            }
        }
        if pending.len() == before {
            counts.site(i, if across_joins && possible == ALL { "no-premise" } else { "inconclusive" });
        }
    }
    // No success records until the entire walk has fit the budget.
    for (i, truth) in pending {
        if let Data::CondTrap { opcode, .. } = f.dfg.insts[i] {
            if truth == (opcode == Op::Trapz) {
                counts.checks += 1;
                counts.site(i, "proved-check");
                f.layout.remove_inst(i);
            } else {
                // Never speculate a failure or move it past other effects.
                counts.site(i, "required-check");
            }
            continue;
        }
        counts.removed += 1;
        let Data::Brif { blocks, .. } = f.dfg.insts[i] else {
            unreachable!("pending branches are unique and unchanged until commit");
        };
        counts.site(i, if truth { "taken" } else { "fallthrough" });
        let destination = blocks[usize::from(!truth)];
        f.dfg.insts[i] = Data::Jump {
            opcode: Op::Jump,
            destination,
        };
    }
    if counts.removed + counts.checks > 0 {
        "applied"
    } else if !read_only {
        "no-match-with-barrier"
    } else {
        "no-match"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, MemFlagsData, condcodes::IntCC::UnsignedLessThan, types::I64},
    };

    #[test]
    fn signed_and_unsigned_order_intersections_match_scalar_comparisons() {
        use IntCC::*;
        let conditions = [
            Equal, NotEqual, SignedLessThan, SignedGreaterThan, UnsignedLessThan,
            UnsignedGreaterThan, SignedLessThanOrEqual, SignedGreaterThanOrEqual,
            UnsignedLessThanOrEqual, UnsignedGreaterThanOrEqual,
        ];
        for width in [8, 16, 32, 64] {
            let sign = 1i64 << (width - 1);
            let samples = [0, 1, sign.wrapping_sub(1), sign, -1];
            let mut covered = 0;
            for a in samples {
                for b in samples {
                    let holds = |cc| super::super::scalar::compare(cc, width, a, b).unwrap();
                    let mut possible = ALL;
                    for cc in conditions {
                        possible &= orders(if holds(cc) { cc } else { cc.complement() });
                    }
                    assert_eq!(possible.count_ones(), 1);
                    covered |= possible;
                }
            }
            assert_eq!(covered, ALL);
        }
    }

    #[test]
    fn prove_one_loop_input_only_with_a_uniform_seed_and_all_backedges() {
        for case in ["fixed", "reseed", "changed", "mixed", "disabled", "work"] {
            let mut f = Function::new();
            let [entry, header, body, exit] = [(); 4].map(|_| f.dfg.make_block());
            for b in [entry, header, body, exit] { f.layout.append_block(b) }
            let x = f.dfg.append_block_param(entry, I64);
            let args = [(); 20].map(|_| f.dfg.append_block_param(header, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let cap = pos.ins().iconst(I64, 29);
            let mut seed = [x.into(); 20];
            seed[17] = cap.into();
            pos.ins().jump(header, &seed);
            pos.goto_bottom(header);
            let pass = pos.ins().icmp(UnsignedLessThan, args[0], args[17]);
            pos.ins().brif(pass, body, &[], exit, &[]);
            pos.goto_bottom(body);
            let again = pos.ins().iconst(I64, 29);
            let fail = pos.ins().icmp(UnsignedLessThan.complement(), args[0], again);
            let trap = pos.ins().trapnz(fail, cranelift_codegen::ir::TrapCode::unwrap_user(1));
            let mut latch = args.map(Into::into);
            latch[0] = pos.ins().iadd(args[0], x).into();
            if case == "reseed" { latch[17] = again.into(); }
            if case == "changed" { latch[17] = x.into(); }
            let mut other = latch;
            if case == "mixed" { other[17] = x.into(); }
            pos.ins().brif(x, header, &latch, header, &other);
            pos.goto_bottom(exit);
            pos.ins().return_(&[]);
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            let mut budget = 2048;
            if case == "work" {
                assert_eq!(carries_literal(&f, &flow, args[17], 29, &mut counts, &mut 1), None);
                continue;
            }
            simplify(&mut f, &flow, &mut counts, &mut budget, true, true, case != "disabled");
            assert_eq!(f.layout.inst_block(trap).is_none(), matches!(case, "fixed" | "reseed"), "{case}");
        }
    }

    #[test]
    fn a_descriptor_reload_needs_a_separate_unmodified_region() {
        for case in ["distinct", "same", "unknown", "fence", "disabled"] {
            let mut f = Function::new();
            let [entry, body, exit] = [(); 3].map(|_| f.dfg.make_block());
            for b in [entry, body, exit] { f.layout.append_block(b) }
            let [i, a, b] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
            let [first, second] = [0, 1].map(|user_id| {
                let region = f.dfg.alias_regions.insert(cranelift_codegen::ir::AliasRegionData {
                    user_id, description: "test region".into(),
                });
                MemFlagsData::new().with_alias_region(Some(region))
            });
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let n = pos.ins().load(I64, first, a, 0);
            let pass = pos.ins().icmp(UnsignedLessThan, i, n);
            pos.ins().brif(pass, body, &[], exit, &[]);
            pos.goto_bottom(body);
            match case {
                "same" => pos.ins().store(first, i, a, 0),
                "unknown" => pos.ins().store(MemFlagsData::new(), i, b, 0),
                "fence" => pos.ins().fence(),
                _ => pos.ins().store(second, i, b, 0),
            };
            let n = pos.ins().load(I64, first, a, 0);
            let fail = pos.ins().icmp(UnsignedLessThan.complement(), i, n);
            let trap = pos.ins().trapnz(fail, cranelift_codegen::ir::TrapCode::unwrap_user(1));
            pos.ins().jump(exit, &[]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[]);
            let flow = Flow::new(&f);
            simplify(&mut f, &flow, &mut Counts::default(), &mut 512, true, true, case != "disabled");
            assert_eq!(f.layout.inst_block(trap).is_none(), case == "distinct", "{case}");
        }
    }

    #[test]
    fn predecessor_exhaustion_discards_pending_guards() {
        let mut f = Function::new();
        let [start, next, last, exit] = [(); 4].map(|_| f.dfg.make_block());
        for block in [start, next, last, exit] {
            f.layout.append_block(block);
        }
        let [a, b] = [(); 2].map(|_| f.dfg.append_block_param(start, I64));
        let mut pos = FuncCursor::new(&mut f).at_bottom(start);
        let test = pos.ins().icmp(UnsignedLessThan, a, b);
        pos.ins().brif(test, next, &[], exit, &[]);
        pos.goto_bottom(next);
        let first = pos.ins().brif(test, last, &[], exit, &[]);
        pos.goto_bottom(last);
        let second = pos.ins().brif(test, exit, &[], exit, &[]);
        pos.goto_bottom(exit);
        pos.ins().return_(&[]);
        let flow = Flow::new(&f);
        for extra in [1, 2] {
            let mut budget = f.dfg.num_insts() + extra;
            let mut counts = Counts { sites: Some(String::new()), ..Default::default() };
            let outcome = simplify(&mut f, &flow, &mut counts, &mut budget, true, true, true);
            assert_eq!(budget, 0);
            let sites = counts.sites.unwrap();
            if extra == 1 {
                assert_eq!(outcome, "budget");
                assert_eq!(counts.removed, 0);
                assert!(sites.contains(&format!("{second}=budget")));
                assert!(!sites.contains("=taken"));
                assert_eq!(f.dfg.insts[first].opcode(), Op::Brif);
            } else {
                assert_eq!(outcome, "applied");
                assert_eq!(counts.removed, 2);
                assert!(sites.contains(&format!("{first}=taken")));
                assert!(sites.contains(&format!("{second}=taken")));
            }
        }
    }

    #[test]
    fn outer_guard_dominates_both_arms_but_inner_test_does_not() {
        for outer in [true, false] {
            let mut f = Function::new();
            let [start, fork, left, right, join, hit, miss] =
                [(); 7].map(|_| f.dfg.make_block());
            for block in [start, fork, left, right, join, hit, miss] {
                f.layout.append_block(block);
            }
            let [a, b, c] = [(); 3].map(|_| f.dfg.append_block_param(start, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(start);
            let test = pos.ins().icmp(UnsignedLessThan, a, b);
            pos.ins().brif(test, fork, &[], miss, &[]);
            pos.goto_bottom(fork);
            let inner = pos.ins().icmp(UnsignedLessThan, a, c);
            pos.ins().brif(inner, left, &[], right, &[]);
            for arm in [left, right] {
                pos.goto_bottom(arm);
                pos.ins().jump(join, &[]);
            }
            pos.goto_bottom(join);
            let branch = pos.ins().brif(if outer { test } else { inner }, hit, &[], miss, &[]);
            for exit in [hit, miss] {
                pos.goto_bottom(exit);
                pos.ins().return_(&[]);
            }
            let flow = Flow::new(&f);
            let mut budget = 100;
            simplify(&mut f, &flow, &mut Counts::default(), &mut budget, true, true, true);
            assert_eq!(f.dfg.insts[branch].opcode(), if outer { Op::Jump } else { Op::Brif });
        }
    }

    #[test]
    fn window_and_lane_prove_only_the_mathematical_in_bounds_sum() {
        use IntCC::*;
        for case in ["plain", "forwarded", "inverse", "checked", "underflow",
                     "inclusive", "signed", "other", "bypass", "budget", "disabled"] {
            let mut f = Function::new();
            let [entry, span, offset, lane, ok, miss] = [(); 6].map(|_| f.dfg.make_block());
            let chain = [(); 11].map(|_| f.dfg.make_block());
            for b in [entry, span, offset].into_iter().chain(chain).chain([lane, ok, miss]) {
                f.layout.append_block(b);
            }
            let [limit, start, width, index, other] = [(); 5].map(|_| f.dfg.append_block_param(entry, I64));
            let bound = f.dfg.append_block_param(span, I64);
            let code = cranelift_codegen::ir::TrapCode::unwrap_user(1);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let enough = pos.ins().icmp(UnsignedGreaterThanOrEqual, limit, width);
            let failure = if case == "bypass" { lane } else { miss };
            if case == "underflow" {
                pos.ins().jump(span, &[limit.into()]);
            } else {
                pos.ins().brif(enough, span, &[limit.into()], failure, &[]);
            }
            pos.goto_bottom(span);
            let base = if case == "forwarded" { bound } else { limit };
            let max = pos.ins().isub(base, width);
            let too_far = pos.ins().icmp(UnsignedGreaterThan, start, max);
            pos.ins().brif(too_far, miss, &[], offset, &[]);
            pos.goto_bottom(offset);
            let cond = match case {
                "inclusive" => UnsignedLessThanOrEqual,
                "signed" => SignedLessThan,
                _ => UnsignedLessThan,
            };
            let within = pos.ins().icmp(cond, index, width);
            pos.ins().brif(within, chain[0], &[], miss, &[]);
            for (i, block) in chain.iter().enumerate() {
                pos.goto_bottom(*block);
                pos.ins().jump(*chain.get(i + 1).unwrap_or(&lane), &[]);
            }
            pos.goto_bottom(lane);
            let mut flag = None;
            let sum = if case == "checked" {
                let (word, overflow) = pos.ins().uadd_overflow(start, index);
                flag = Some(pos.ins().trapnz(overflow, code));
                word
            } else {
                pos.ins().iadd(index, start)
            };
            let target = if case == "inverse" {
                let fail = pos.ins().icmp(UnsignedLessThanOrEqual, limit, sum);
                let trap = pos.ins().trapnz(fail, code);
                pos.ins().jump(ok, &[]);
                trap
            } else {
                let n = if case == "other" { other } else { limit };
                let good = pos.ins().icmp(UnsignedLessThan, sum, n);
                pos.ins().brif(good, ok, &[], miss, &[])
            };
            for b in [miss, ok] {
                pos.goto_bottom(b);
                pos.ins().return_(&[]);
            }
            let mut counts = Counts::default();
            let mut fuel = if case == "budget" { f.dfg.num_insts() + 5 } else { 512 };
            let flow = Flow::new(&f);
            let status = simplify(&mut f, &flow, &mut counts, &mut fuel, true, true, case != "disabled");
            assert_eq!(status == "budget", case == "budget", "{case}");
            if let Some(inst) = flag {
                assert!(f.layout.inst_block(inst).is_some());
            }
            if case == "inverse" {
                assert!(f.layout.inst_block(target).is_none());
            } else {
                let taken = matches!(case, "plain" | "forwarded" | "checked");
                assert_eq!(f.dfg.insts[target].opcode() == Op::Jump, taken, "{case}");
            }
        }
    }

    #[test]
    fn forwarded_guard_tracks_scalar_reuse_without_a_cfg_edit() {
        for distinct in [false, true] {
            let mut f = Function::new();
            let [entry, pass, join, hit, miss] = [(); 5].map(|_| f.dfg.make_block());
            for b in [entry, pass, join, hit, miss] {
                f.layout.append_block(b);
            }
            let x = f.dfg.append_block_param(entry, I64);
            let y = f.dfg.append_block_param(entry, I64);
            let limit = f.dfg.append_block_param(entry, I64);
            let forwarded = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let first = pos.ins().bxor(x, y);
            let condition = pos.ins().icmp(UnsignedLessThan, first, limit);
            pos.ins().brif(condition, pass, &[], miss, &[]);
            pos.goto_bottom(pass);
            let second = pos.ins().bxor(x, if distinct { limit } else { y });
            pos.ins().jump(join, &[second.into()]);
            pos.goto_bottom(join);
            let test = pos.ins().icmp(UnsignedLessThan, forwarded, limit);
            let branch = pos.ins().brif(test, hit, &[], miss, &[]);
            for b in [hit, miss] {
                pos.goto_bottom(b);
                pos.ins().return_(&[]);
            }
            let flow = Flow::new(&f);
            assert_eq!(flow.invariant(forwarded), second);
            let mut values = super::super::scalar::Counts::default();
            super::super::scalar::run(&mut f, &flow, &mut values, &mut 512, true, false);
            assert_eq!(values.branches + values.pruned, 0);
            assert_eq!(f.dfg.resolve_aliases(second) == first, !distinct);
            simplify(&mut f, &flow, &mut Counts::default(), &mut 512, true, true, true);
            assert_eq!(f.dfg.insts[branch].opcode(), if distinct { Op::Brif } else { Op::Jump });
        }
    }

    #[test]
    fn repeated_test_through_reverse_numbered_forwarders() {
        for (canonical, changed) in [(true, false), (false, false), (true, true)] {
            let mut f = Function::new();
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let root = f.dfg.append_block_param(entry, I64);
            let other = f.dfg.append_block_param(entry, I64);
            let limit = f.dfg.append_block_param(entry, I64);
            let chain: Vec<_> = (0..64).map(|_| f.dfg.make_block()).collect();
            let mut from = entry;
            let mut input = root;
            for &block in chain.iter().rev() {
                f.layout.append_block(block);
                let param = f.dfg.append_block_param(block, I64);
                let mut pos = FuncCursor::new(&mut f).at_bottom(from);
                if changed && from == entry {
                    pos.ins().brif(limit, block, &[root.into()], block, &[other.into()]);
                } else {
                    pos.ins().jump(block, &[input.into()]);
                }
                from = block;
                input = param;
            }
            let [next, hit, miss] = [(); 3].map(|_| f.dfg.make_block());
            for block in [next, hit, miss] {
                f.layout.append_block(block);
            }
            let mut pos = FuncCursor::new(&mut f).at_bottom(from);
            let first = pos.ins().icmp(UnsignedLessThan, root, limit);
            pos.ins().brif(first, next, &[], miss, &[]);
            pos.goto_bottom(next);
            let second = pos.ins().icmp(UnsignedLessThan, input, limit);
            let branch = pos.ins().brif(second, hit, &[], miss, &[]);
            for block in [hit, miss] {
                pos.goto_bottom(block);
                pos.ins().return_(&[]);
            }
            let mut flow = Flow::with_joins(&f, canonical);
            for refresh in [false, true] {
                flow.refresh_scalar(&f, refresh);
                assert_eq!(flow.invariant(input) == root, canonical && !changed);
            }
            simplify(&mut f, &flow, &mut Counts::default(), &mut 4096, true, true, true);
            let expected = if canonical && !changed { Op::Jump } else { Op::Brif };
            assert_eq!(f.dfg.insts[branch].opcode(), expected);
        }
    }

    #[test]
    fn successful_traps_constrain_later_tests_only_on_the_same_path_and_version() {
        for case in ["same", "across", "side", "clobber", "disabled", "budget", "signed"] {
            let mut f = Function::new();
            let [entry, checked, join, yes, no] = [(); 5].map(|_| f.dfg.make_block());
            for b in [entry, checked, join, yes, no] { f.layout.append_block(b) }
            let [index, base] = [(); 2].map(|_| f.dfg.append_block_param(entry, I64));
            let code = cranelift_codegen::ir::TrapCode::unwrap_user(1);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            if case == "side" {
                pos.ins().brif(index, checked, &[], join, &[]);
            } else {
                pos.ins().jump(checked, &[]);
            }
            pos.goto_bottom(checked);
            let length = pos.ins().load(I64, MemFlagsData::new(), base, 8);
            let outside = pos.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, length);
            let first = pos.ins().trapnz(outside, code);
            let (_, overflow) = pos.ins().uadd_overflow(index, length);
            let flag = pos.ins().trapnz(overflow, code);
            if case == "clobber" { pos.ins().store(MemFlagsData::new(), index, base, 8); }
            if case != "same" {
                pos.ins().jump(join, &[]);
                pos.goto_bottom(join);
            }
            let again = pos.ins().load(I64, MemFlagsData::new(), base, 8);
            let cc = if case == "signed" { IntCC::SignedGreaterThan } else { IntCC::UnsignedGreaterThan };
            let inside = pos.ins().icmp(cc, again, index);
            let redundant = pos.ins().trapz(inside, code);
            let next = pos.ins().icmp(IntCC::Equal, index, again);
            let branch = pos.ins().brif(next, yes, &[], no, &[]);
            if case == "same" {
                pos.goto_bottom(join);
                pos.ins().return_(&[]);
            }
            for b in [yes, no] { pos.goto_bottom(b); pos.ins().return_(&[]); }
            let flow = Flow::new(&f);
            let mut count = Counts::default();
            let mut budget = if case == "budget" { f.dfg.num_insts() + 4 } else { 512 };
            let status = simplify(&mut f, &flow, &mut count, &mut budget, true, case != "disabled", true);
            assert_eq!(status == "budget", case == "budget", "{case}");
            for inst in [first, flag] { assert!(f.layout.inst_block(inst).is_some()); }
            assert_eq!(f.layout.inst_block(redundant).is_none(), matches!(case, "same" | "across"), "{case}");
            // Either signed or unsigned strict comparison excludes equality,
            // including the paths where only the second check dominates.
            let folded = !matches!(case, "disabled" | "budget");
            assert_eq!(count.removed, usize::from(folded), "{case}");
            if folded {
                let Data::Jump { destination, .. } = f.dfg.insts[branch] else { panic!("{case}") };
                assert_eq!(destination.block(&f.dfg.value_lists), no);
            }
        }
    }

    #[test]
    fn repeat_requires_the_same_edge_and_stable_operands() {
        for truth in [false, true] {
            for case in [
                "same", "inverse", "swapped", "write", "dead-write", "other", "join", "budget",
                "earlier-write", "later-write", "other-arm", "fence",
            ] {
                let mut f = Function::new();
                let [entry, next, hit, miss] = [(); 4].map(|_| f.dfg.make_block());
                for b in [entry, next, hit, miss] {
                    f.layout.append_block(b);
                }
                let [index, base, other] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
                let mut pos = FuncCursor::new(&mut f);
                pos.goto_bottom(entry);
                let length = pos.ins().load(I64, MemFlagsData::new(), base, 8);
                let first = pos.ins().icmp(UnsignedLessThan, index, length);
                if case == "earlier-write" {
                    pos.ins().store(MemFlagsData::new(), index, base, 8);
                }
                let fallback = if case == "join" { next } else { miss };
                let (yes, no) = if truth {
                    (next, fallback)
                } else {
                    (fallback, next)
                };
                pos.ins().brif(first, yes, &[], no, &[]);
                pos.goto_bottom(next);
                if case == "write" {
                    pos.ins().store(MemFlagsData::new(), index, base, 8);
                }
                if case == "fence" {
                    pos.ins().fence();
                }
                let pointer = if case == "other" { other } else { base };
                let again = pos.ins().load(I64, MemFlagsData::new(), pointer, 8);
                if case == "later-write" {
                    pos.ins().store(MemFlagsData::new(), index, base, 8);
                }
                let second = match case {
                    "inverse" => pos.ins().icmp(UnsignedLessThan.complement(), index, again),
                    "swapped" => pos.ins().icmp(UnsignedLessThan.swap_args(), again, index),
                    _ => pos.ins().icmp(UnsignedLessThan, index, again),
                };
                let code = cranelift_codegen::ir::TrapCode::unwrap_user(1);
                let (safe, needed) = if truth != (case == "inverse") {
                    (pos.ins().trapz(second, code), pos.ins().trapnz(second, code))
                } else {
                    (pos.ins().trapnz(second, code), pos.ins().trapz(second, code))
                };
                let branch = pos.ins().brif(second, hit, &[], miss, &[]);
                for exit in [hit, miss] {
                    pos.goto_bottom(exit);
                    if case == "other-arm" && exit == miss {
                        pos.ins().store(MemFlagsData::new(), index, base, 8);
                    }
                    pos.ins().return_(&[]);
                }
                if case == "dead-write" {
                    let dead = f.dfg.make_block();
                    f.layout.append_block(dead);
                    let mut pos = FuncCursor::new(&mut f).at_bottom(dead);
                    pos.ins().store(MemFlagsData::new(), index, base, 8);
                    pos.ins().jump(next, &[]);
                }
                let flow = Flow::new(&f);
                let mut counts = Counts::default();
                let mut budget = if case == "budget" { 4 } else { 100 };
                let status = simplify(&mut f, &flow, &mut counts, &mut budget, true, true, true);
                assert_eq!(status == "budget", case == "budget");
                let stable = matches!(case, "same" | "inverse" | "swapped" | "dead-write"
                    | "later-write" | "other-arm");
                assert_eq!(f.layout.inst_block(safe).is_none(), stable, "{case}");
                assert!(f.layout.inst_block(needed).is_some(), "{case}");
                assert_eq!(counts.checks, usize::from(stable));
                match f.dfg.insts[branch] {
                    Data::Jump { destination, .. } => {
                        assert!(stable, "{case}");
                        assert_eq!(
                            destination.block(&f.dfg.value_lists),
                            if truth != (case == "inverse") {
                                hit
                            } else {
                                miss
                            }
                        );
                    }
                    Data::Brif { .. } => assert!(!stable, "{case}"),
                    _ => panic!("unexpected terminator"),
                }
            }
        }
    }
}
