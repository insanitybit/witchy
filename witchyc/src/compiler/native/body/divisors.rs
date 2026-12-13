//! Exact unsigned identities after both operands have executed. Bind facts
//! to SSA results in this lowering only. Never reinterpret a wrapping imul
//! as a product certified by the source verifier.
use super::{Binary, Block, Body, CheckSite, InstBuilder, Value};

#[derive(Default)]
pub(in crate::compiler::native) struct Counts {
    pub visits: usize,
    pub reduced: usize,
    pub exhausted: bool,
    pub decisions: String,
}

enum Fact {
    Product(Value, Value, Value),
    Residue(Value, Value),
    Quotient(Block, Value, Value, Value),
}

#[derive(Default)]
pub(super) struct Facts {
    entries: Vec<Fact>,
    pub counts: Counts,
}

impl Facts {
    pub(super) fn has_facts(&self) -> bool {
        !self.entries.is_empty()
    }

    fn remember(&mut self, fact: Fact) {
        if self.entries.len() < 32 {
            self.entries.push(fact);
        } else {
            self.counts.exhausted = true;
        }
    }

    pub(super) fn product(&mut self, result: Value, a: Value, b: Value) {
        self.remember(Fact::Product(result, a, b));
    }
}

impl Body<'_, '_> {
    pub(super) fn proved_operation(&self, op: Binary, site: u32) -> bool {
        let key = match op {
            Binary::Div | Binary::Rem if !self.abi.divisors => return false,
            Binary::Div => CheckSite::Quotient(site),
            Binary::Rem => CheckSite::Remainder(site),
            _ => CheckSite::Arithmetic(site),
        };
        self.abi.proved_sites.contains(&key)
    }

    pub(super) fn proved_division(&mut self, op: Binary, left: Value, right: Value, site: u32) -> Value {
        let quotient = matches!(op, Binary::Div);
        if self.divisions.counts.visits >= 256 {
            self.divisions.counts.exhausted = true;
            return self.binary(op, left, right);
        }
        self.divisions.counts.visits += 1;
        let reduced = self.reduce(quotient, left, right);
        if self.loops.measure {
            use std::fmt::Write as _;
            let log = &mut self.divisions.counts.decisions;
            if !log.is_empty() {
                log.push(',');
            }
            let kind = if quotient { "div" } else { "rem" };
            let reason = reduced.map_or("no-identity", |(_, reason)| reason);
            let _ = write!(log, "{kind}@{site}({left}/{right})={reason}");
        }
        if let Some((result, _)) = reduced {
            self.divisions.counts.reduced += 1;
            return result;
        }
        let result = self.binary(op, left, right);
        let fact = if quotient {
            Fact::Quotient(self.fb.current_block().unwrap(), result, left, right)
        } else {
            Fact::Residue(result, right)
        };
        self.divisions.remember(fact);
        result
    }

    fn reduce(&mut self, quotient: bool, left: Value, right: Value) -> Option<(Value, &'static str)> {
        let d = &self.fb.func.dfg;
        let x = d.resolve_aliases(left);
        let y = d.resolve_aliases(right);
        if x == y {
            return Some((self.constant(u64::from(quotient)), "equal"));
        }
        if self.literal_word(x) == Some(0) {
            return Some((x, "zero"));
        }
        // Products and residues must be the dividend itself, so their
        // definitions dominate this use. A sibling quotient needs a
        // separate dominance test. Reuse only in its original block.
        for fact in self.divisions.entries.iter().rev() {
            match *fact {
                Fact::Product(v, a, b) if v == x => {
                    let other = if d.resolve_aliases(a) == y {
                        b
                    } else if d.resolve_aliases(b) == y {
                        a
                    } else {
                        continue;
                    };
                    return Some((if quotient { other } else { self.constant(0) }, "product"));
                }
                Fact::Residue(v, divisor) if v == x && d.resolve_aliases(divisor) == y => {
                    return Some((if quotient { self.constant(0) } else { x }, "residue"));
                }
                Fact::Quotient(block, q, a, b)
                    if Some(block) == self.fb.current_block()
                        && d.resolve_aliases(a) == x && d.resolve_aliases(b) == y =>
                {
                    if quotient {
                        return Some((q, "reuse-quotient"));
                    }
                    // floor(x / y) * y <= x, so neither step can overflow.
                    let product = self.fb.ins().imul(q, y);
                    let residue = self.fb.ins().isub(x, product);
                    // The fresh subtraction inherits the strict bound
                    // against this divisor. Never attach it to a reused
                    // input that might also reach an unrelated path.
                    self.divisions.remember(Fact::Residue(residue, y));
                    return Some((residue, "from-quotient"));
                }
                _ => {}
            }
        }
        None
    }
}
