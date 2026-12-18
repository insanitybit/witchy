//! Advance a scalar cursor to the next set or clear bit of an invariant word.
//! The only possible failure is an evaluated shift past the width of the word.
use super::{
    Binary, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, Stmt, Ty, ascending, root,
    unit_step,
};
use crate::compiler::logical_body::Bits;
use cranelift_frontend::Variable;

struct Run<'a> {
    cursor: Variable,
    end: &'a Expr,
    word: &'a Expr,
    invert: bool,
    site: u32,
    left: bool,
}

fn shifted<'a>(shift: &'a Expr, mask: &'a Expr, index: u32) -> Option<(u32, bool, &'a Expr)> {
    let Logical::Bits(site, op, args) = &shift.kind else {
        return None;
    };
    let [value, amount] = args.as_slice() else {
        return None;
    };
    if shift.ty != Ty::U64 || root(amount) != Some(index) {
        return None;
    }
    match op {
        Bits::Shl if matches!(value.kind, Logical::U64(1)) => Some((*site, true, mask)),
        Bits::Shr if matches!(mask.kind, Logical::U64(1)) => Some((*site, false, value)),
        _ => None,
    }
}

impl Body<'_, '_> {
    fn bit_run<'a>(&self, test: &'a Expr, stmts: &[Stmt]) -> Option<Run<'a>> {
        let Logical::Binary(_, Binary::And, count, test) = &test.kind else {
            return None;
        };
        let [step] = stmts else { return None };
        let (index, end) = ascending(count, self.loops.canonical)?;
        let index = root(index)?;
        if unit_step(step, self.loops.canonical)? != index {
            return None;
        }
        let Local::Scalar(cursor, I64) = self.locals[index as usize] else {
            return None;
        };
        let Logical::Binary(_, op @ (Binary::Eq | Binary::Ne), a, b) = &test.kind else {
            return None;
        };
        let masked = match (&a.kind, &b.kind) {
            (Logical::U64(0), _) => b,
            (_, Logical::U64(0)) => a,
            _ => return None,
        };
        let Logical::Bits(_, Bits::And, operands) = &masked.kind else {
            return None;
        };
        let [x, y] = operands.as_slice() else {
            return None;
        };
        let (site, left, word) = shifted(x, y, index).or_else(|| shifted(y, x, index))?;
        // Do not speculate an expression, dereference or load on the empty path.
        for e in [word, end] {
            if e.ty != Ty::U64 {
                return None;
            }
            if !matches!(e.kind, Logical::U64(_)) {
                let id = root(e)?;
                if id == index || !matches!(self.locals[id as usize], Local::Scalar(_, I64)) {
                    return None;
                }
            }
        }
        Some(Run {
            cursor,
            end,
            word,
            invert: *op == Binary::Ne,
            site,
            left,
        })
    }

    pub(super) fn scan_word(&mut self, test: &Expr, stmts: &[Stmt]) -> super::Result<bool> {
        let Some(run) = self.bit_run(test, stmts) else {
            return Ok(false);
        };
        let start = self.fb.use_var(run.cursor);
        let end = self.one(run.end)?;
        let word = self.one(run.word)?;
        let searched = if run.invert {
            self.fb.ins().bnot(word)
        } else {
            word
        };
        let ones = self.fb.ins().iconst(I64, -1);
        // CLIF shifts mask their count. For a start past the word, max below
        // restores start regardless of the synthetic mask's value.
        let suffix = self.fb.ins().ishl(ones, start);
        let hits = self.fb.ins().band(searched, suffix);
        let next = self.fb.ins().ctz(hits); // 64 on a miss.
        let bounded = self.fb.ins().umin(next, end);
        let result = self.fb.ins().umax(bounded, start);
        // Reaching 64 is legal if the original guard would stop there. If
        // the loop continues, its very next operation is the failing shift.
        if !self.shift_proved(run.site, run.left, 64)
            && !matches!(run.end.kind, Logical::U64(0..=64))
        {
            let active = self.fb.ins().icmp(IntCC::UnsignedLessThan, result, end);
            let past = self
                .fb
                .ins()
                .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, result, 64);
            let invalid = self.fb.ins().band(active, past);
            self.fb.ins().trapnz(invalid, super::super::TRAP);
        }
        self.fb.def_var(run.cursor, result);
        self.loops.growth += 40;
        self.loops.scans += 1;
        self.record_scan(test, if run.invert { "next-zero" } else { "next-one" });
        Ok(true)
    }
}
