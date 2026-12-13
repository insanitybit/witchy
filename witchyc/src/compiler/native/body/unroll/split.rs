//! Split two adjacent iterations of a modular sum into independent
//! recurrences. Only the scalar subset accepted by Census
//! reaches this module. Only exact scalar products may cross a helper boundary.
use super::super::Function;
use super::{Binary, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, Stmt, Value, variable};

pub(super) struct Sum {
    acc: u32,
    shadow: Option<u32>,
    modulus: u64,
    scales: Vec<Scale>,
}

enum Scale {
    Index,
    Literal(u64),
    Invariant(u32),
}

fn scale(e: &Expr, index: u32, acc: u32, functions: &[Function]) -> Option<Scale> {
    if variable(e) == Some(index) {
        return Some(Scale::Literal(1));
    }
    let (a, b) = match &e.kind {
        Logical::Binary(_, Binary::Mul, a, b) => (a.as_ref(), b.as_ref()),
        Logical::Call(c) if c.contract_site.is_none() => {
            let product = functions.get(c.instance? as usize)?.arithmetic?.product?;
            // The fast loop bypasses the call, including evaluation of
            // unused actuals. Only plain scalar reads and literals are total.
            if !c.args.iter().all(|a| variable(a).is_some() || matches!(a.kind, Logical::U64(_))) {
                return None;
            }
            match product {
                super::Product::Pair(x, y) => (c.args.get(x as usize)?, c.args.get(y as usize)?),
                super::Product::Scaled(x, k) => {
                    return (variable(c.args.get(x as usize)?) == Some(index))
                        .then_some(Scale::Literal(k));
                }
            }
        }
        _ => return None,
    };
    for (x, y) in [(a, b), (b, a)] {
        if variable(x) == Some(index) {
            if variable(y) == Some(index) {
                return Some(Scale::Index);
            }
            if let Logical::U64(k) = y.kind {
                return Some(Scale::Literal(k));
            }
            // Only index and acc are assigned in an admitted body.
            if let Some(id) = variable(y)
                && id != index
                && id != acc
            {
                return Some(Scale::Invariant(id));
            }
        }
    }
    None
}

impl Sum {
    // The caller established one unit step and no changes to the bound.
    // Every other definition must be the same recurrence, and all terms
    // must read the original index. Accept at most four terms per iteration.
    pub(super) fn of(stmts: &[Stmt], index: u32, functions: &[Function], canonical: bool) -> Result<Self, &'static str> {
        let mut sum: Option<Self> = None;
        let mut stepped = false;
        // Range iteration may snapshot the index before the unit step.
        // Only a leading copy qualifies. Preserve its final value too.
        let (shadow, stmts) = match stmts {
            [Stmt::Set(id, e), rest @ ..] if *id != index && variable(e) == Some(index) => {
                (Some(*id), rest)
            }
            _ => (None, stmts),
        };
        let visible = shadow.unwrap_or(index);
        for s in stmts {
            let (id, value) = match s {
                Stmt::Expire(ids) if ids.is_empty() => continue,
                _ if super::increment(s, canonical) == Some(index) => {
                    stepped = true;
                    continue;
                }
                Stmt::StorePlace(_, p, None, e) => (p.root, e),
                _ => return Err("statement"),
            };
            if (stepped && shadow.is_none()) || id == index || id == visible {
                return Err("index-update");
            }
            let Logical::Binary(_, Binary::Rem, add, divisor) = &value.kind else {
                return Err("missing-remainder");
            };
            let Logical::U64(m) = divisor.kind else {
                return Err("dynamic-modulus");
            };
            // The horizontal addition of two residues must fit. Powers
            // of two already compile to a single mask.
            if m < 2 || m.is_power_of_two() {
                return Err("trivial-modulus");
            }
            if (m - 1).checked_mul(2).is_none() {
                return Err("combine-overflow");
            }
            let Logical::Binary(_, Binary::Add, a, b) = &add.kind else {
                return Err("missing-add");
            };
            let k = if variable(a) == Some(id) {
                scale(b, visible, id, functions).ok_or("unsupported-product")?
            } else if variable(b) == Some(id) {
                scale(a, visible, id, functions).ok_or("unsupported-product")?
            } else {
                return Err("missing-accumulator");
            };
            if matches!(k, Scale::Invariant(id) if id == index) {
                return Err("changing-scale");
            }
            let plan = sum.get_or_insert_with(|| Self {
                acc: id,
                shadow,
                modulus: m,
                scales: Vec::new(),
            });
            if id != plan.acc
                || m != plan.modulus
                || plan.scales.len() == 4
                || matches!(k, Scale::Literal(0))
            {
                return Err("incompatible-terms");
            }
            plan.scales.push(k);
        }
        sum.ok_or("empty")
    }

    // Charge entry checks, the latch and final reduction, plus both
    // lanes and the possible dynamic-product guard for every term.
    pub(super) fn expansion(&self) -> usize {
        48 + 32 * self.scales.len()
    }

    pub(super) fn emit(&self, body: &mut Body<'_, '_>, index: u32, start: Value, limit: Value) {
        let Local::Scalar(counter, _) = body.locals[index as usize] else {
            unreachable!()
        };
        let Local::Scalar(acc, _) = body.locals[self.acc as usize] else {
            unreachable!()
        };
        let initial = body.fb.use_var(acc);
        let head = body.fb.create_block();
        let combine = body.fb.create_block();
        let tail = body.fb.create_block();
        let second = body.fb.append_block_param(head, I64);
        let zero = body.constant(0);
        let room = u64::MAX - (self.modulus - 1);
        let mut last = u64::MAX;
        let mut scales = Vec::with_capacity(self.scales.len());
        let divisor = body.constant(self.modulus);
        // Guard before changing either variable. An ordered range with
        // at least eight elements amortizes setup and the final modulus.
        let ordered = body.fb.ins().icmp(IntCC::UnsignedLessThan, start, limit);
        let left = body.fb.ins().isub(limit, start);
        let long = body
            .fb
            .ins()
            .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, left, 8);
        let enough = body.fb.ins().band(ordered, long);
        let mut extent = enough;
        for scale in &self.scales {
            let factor = match *scale {
                Scale::Index => {
                    // Every original and regrouped addition has a residue
                    // below the modulus. Bound both products with the exact
                    // integer square root, including the last scalar index.
                    last = last.min(room.isqrt());
                    None
                }
                Scale::Literal(k) => {
                    last = last.min(room / k);
                    Some(body.constant(k))
                }
                Scale::Invariant(id) => {
                    let Local::Scalar(var, _) = body.locals[id as usize] else {
                        unreachable!()
                    };
                    let k = body.fb.use_var(var);
                    // Internal wrapping arithmetic is total even when
                    // limit is zero. The ordered guard excludes that case.
                    let max_index = body.fb.ins().iadd_imm_s(limit, -1);
                    let high = body.fb.ins().umulhi(max_index, k);
                    let low = body.fb.ins().imul(max_index, k);
                    let fits = body.fb.ins().icmp_imm_s(IntCC::Equal, high, 0);
                    let bound = body.constant(room);
                    let space = body
                        .fb
                        .ins()
                        .icmp(IntCC::UnsignedLessThanOrEqual, low, bound);
                    let legal = body.fb.ins().band(fits, space);
                    extent = body.fb.ins().band(extent, legal);
                    Some(k)
                }
            };
            scales.push(factor);
        }
        if last < u64::MAX {
            let maximum = body.constant(last + 1);
            let bounded = body
                .fb
                .ins()
                .icmp(IntCC::UnsignedLessThanOrEqual, limit, maximum);
            extent = body.fb.ins().band(extent, bounded);
        }
        let seed = body
            .fb
            .ins()
            .icmp(IntCC::UnsignedLessThan, initial, divisor);
        let fast = body.fb.ins().band(extent, seed);
        let stop = body.chunk_stop(limit, 2);
        body.fb.ins().brif(fast, head, &[zero.into()], tail, &[]);
        body.switch_to(head);
        let i = body.fb.use_var(counter);
        let j = body.fb.ins().iadd_imm_s(i, 1);
        let mut first = body.fb.use_var(acc);
        let mut other = second;
        // Both indices are below limit. Each product plus any incoming
        // residue fits, proving all original and transformed checks.
        for scale in scales {
            let x = body.fb.ins().imul(i, scale.unwrap_or(i));
            let y = body.fb.ins().imul(j, scale.unwrap_or(j));
            let a = body.fb.ins().iadd(first, x);
            let b = body.fb.ins().iadd(other, y);
            first = body.unsigned_constant_division(Binary::Rem, a, self.modulus);
            other = body.unsigned_constant_division(Binary::Rem, b, self.modulus);
        }
        let next = body.fb.ins().iadd_imm_s(i, 2);
        body.fb.def_var(counter, next);
        if let Some(id) = self.shadow {
            let Local::Scalar(var, _) = body.locals[id as usize] else {
                unreachable!()
            };
            body.fb.def_var(var, j);
        }
        body.fb.def_var(acc, first);
        let more = body.another_chunk(next, limit, 2, stop);
        body.fb
            .ins()
            .brif(more, head, &[other.into()], combine, &[]);
        body.switch_to(combine);
        let combined = body.fb.ins().iadd(first, other);
        let total = body.unsigned_constant_division(Binary::Rem, combined, self.modulus);
        body.fb.def_var(acc, total);
        body.fb.ins().jump(tail, &[]);
        body.switch_to(tail);
    }
}
