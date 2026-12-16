//! Partially evaluate a helper for a known literal and in-bounds bytes.
//! Treat the byte as unequal to each constant compared on this path.
//! Every assumption removes a bit from the set of admissible bytes.
//! Abandon the path at any unsupported operation or possible failure.
use super::{Binary, Expr, Logical, Plan, Scalar, Stmt, Ty, loan, root};

#[derive(Clone, Copy)]
enum Atom {
    Unset,
    Word(u64),
    Sum(u8, u64),
    Literal,
    Input,
    Cursor(u32),
    Length,
    Byte,
}
use Atom::*;

impl Atom {
    fn word(self) -> Option<u64> {
        match self {
            Word(n) => Some(n),
            _ => None,
        }
    }
    fn test(self) -> Option<bool> {
        match self.word()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Scalar(u64),
    Tagged(u8, u64),
}

// Use six bits of the product for the four-byte window. A collision
// always retains the full call. The emitter uses the same multiplier.
pub(super) const MULTIPLIER: u32 = 2_654_435_769;

struct Path<'a> {
    plan: &'a Plan,
    literal: &'a [u8],
    remaining: usize,
    prefix: u32,
    offset: u32,
    exceptions: [u32; 16],
    count: usize,
}

// Reserve the first part of the module budget for short windows. They
// can also use spare capacity from the optional four-byte analysis.
pub(super) struct Fuel {
    remaining: usize,
    reserved: usize,
}

impl Fuel {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            remaining: limit,
            reserved: limit.min(1 << 15),
        }
    }
    fn charge(&mut self, n: usize) {
        self.remaining -= n;
        self.reserved = self.reserved.saturating_sub(n);
    }
    pub(super) fn admit(&mut self) -> bool {
        if self.remaining < 128 {
            return false;
        }
        self.charge(128);
        true
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Filter {
    pub buckets: u64,
    pub keys: u64,
}

pub(super) fn classify(
    plan: &Plan,
    target: usize,
    input: usize,
    literal: usize,
    bytes: &[u8],
    max_log: usize,
    budget: &mut Fuel,
) -> Option<(Outcome, [Filter; 3])> {
    let limit = budget.remaining.min(8192);
    let mut path = Path {
        plan,
        literal: bytes,
        remaining: limit,
        prefix: 0,
        offset: 0,
        exceptions: [0; 16],
        count: 0,
    };
    let mut args = [Cursor(0); 3];
    args[input] = Input;
    args[literal] = Literal;
    let attempt = path.outcome(target, &args);
    let mut masks = [Filter::default(); 3];
    if let Some(outcome) = attempt
        && path.count != 0
    {
        masks[0] = path.mask();
        if max_log >= 1 && path.extend(target, &args, outcome) {
            masks[1] = path.mask();
        }
    }
    budget.charge(limit - path.remaining);
    let outcome = attempt?;
    if masks[0].buckets == 0 {
        return None;
    }
    let extra = (budget.remaining - budget.reserved).min(12_288);
    if max_log >= 2 && masks[1].buckets != 0 && path.count != 0 && extra != 0 {
        path.remaining = extra;
        if path.extend(target, &args, outcome) && path.extend(target, &args, outcome) {
            masks[2] = path.mask();
        }
        budget.remaining -= extra - path.remaining;
    }
    Some((outcome, masks))
}

impl Path<'_> {
    fn outcome(&mut self, id: usize, args: &[Atom]) -> Option<Outcome> {
        match self.invoke(id, args, 48)? {
            Word(n) => Some(Outcome::Scalar(n)),
            Sum(tag, n) => Some(Outcome::Tagged(tag, n)),
            _ => None,
        }
    }

    // An exception is an exact prefix that may change the answer. For
    // every such prefix, follow the path that excludes each value tested
    // for the next byte. Any unsupported path abandons this entire width.
    fn extend(&mut self, id: usize, args: &[Atom], outcome: Outcome) -> bool {
        let previous = self.exceptions;
        let count = self.count;
        self.count = 0;
        self.offset += 1;
        for &prefix in &previous[..count] {
            self.prefix = prefix;
            if self.outcome(id, args) != Some(outcome) {
                return false;
            }
        }
        true
    }

    fn mask(&self) -> Filter {
        let mut mask = u64::MAX;
        for &v in &self.exceptions[..self.count] {
            let key = match self.offset {
                0 => v,
                1 => v ^ (v >> 6),
                3 => v.wrapping_mul(MULTIPLIER) >> 26,
                _ => return Filter::default(),
            };
            mask &= !(1_u64 << (key & 63));
        }
        // Up to four exceptions fit in the same private ABI word. Each
        // lane holds an exact byte or pair, or a fingerprint of four
        // bytes. Duplicate real keys to fill unused lanes. Zero denotes
        // an unavailable encoding and falls back to the bucket filter.
        let mut keys = 0u64;
        if (1..=4).contains(&self.count) {
            for i in 0..4 {
                let v = self.exceptions[i % self.count];
                let key = if self.offset == 3 {
                    v.wrapping_mul(MULTIPLIER) >> 16
                } else {
                    v
                };
                keys |= u64::from(key) << (16 * i);
            }
        }
        Filter {
            buckets: mask,
            keys,
        }
    }

    fn spend(&mut self, n: usize) -> Option<()> {
        if self.remaining < n {
            self.remaining = 0;
            return None;
        }
        self.remaining -= n;
        Some(())
    }

    fn invoke(&mut self, id: usize, args: &[Atom], depth: usize) -> Option<Atom> {
        let f = &self.plan.instances.get(id)?.function;
        let n = f.locals.len();
        self.spend(8 + n.min(48))?;
        if depth == 0
            || n > 48
            || args.len() != f.params.len()
            || f.suspends
            || !f.addressed.is_empty()
        {
            return None;
        }
        // Only local scalar state can change. No owned object or cleanup
        // obligation can be introduced by entry or exit, including Expire.
        for (i, l) in f.locals.iter().enumerate() {
            if !matches!(
                l.ty,
                Ty::Unit | Ty::Bool | Ty::U64 | Ty::Unsigned(Scalar::U8)
            ) && !loan(self.plan, f, i as u32)
            {
                return None;
            }
        }
        let mut storage = [Unset; 48];
        let locals = &mut storage[..n];
        locals.get_mut(..args.len())?.copy_from_slice(args);
        self.block(locals, &f.body, depth - 1)?
    }

    fn binary(&mut self, op: Binary, a: Atom, b: Atom, ty: Ty) -> Option<Atom> {
        use Binary::*;
        let test = |b| Word(u64::from(b));
        Some(match (op, a, b) {
            (Eq | Ne, Byte, Word(v)) | (Eq | Ne, Word(v), Byte) => {
                let byte = u8::try_from(v).ok()?;
                let prefix = self.prefix | (u32::from(byte) << (8 * self.offset));
                if !self.exceptions[..self.count].contains(&prefix) {
                    *self.exceptions.get_mut(self.count)? = prefix;
                    self.count += 1;
                }
                test(op == Ne)
            }
            (Eq | Ne | Lt | Ge, Cursor(_), Length) => test(matches!(op, Ne | Lt)),
            (Eq | Ne, Length, Cursor(_)) => test(op == Ne),
            (Add, Cursor(i), Word(n)) if ty == Ty::U64 => {
                let j = i.checked_add(u32::try_from(n).ok()?)?;
                if j > self.offset {
                    return None;
                }
                Cursor(j)
            }
            (Eq, Word(a), Word(b)) => test(a == b),
            (Ne, Word(a), Word(b)) => test(a != b),
            (Lt, Word(a), Word(b)) => test(a < b),
            (Ge, Word(a), Word(b)) => test(a >= b),
            (Add, Word(a), Word(b)) if ty == Ty::U64 => Word(a.checked_add(b)?),
            (Sub, Word(a), Word(b)) if ty == Ty::U64 => Word(a.checked_sub(b)?),
            _ => return None,
        })
    }

    // Most operands in a repeated path are literals or local reads. Keep
    // those out of the recursive evaluator's frame, including its call
    // arguments. Charge the same visit and depth even for these leaves.
    #[inline(always)]
    fn expr(&mut self, locals: &[Atom], e: &Expr, depth: usize) -> Option<Atom> {
        self.spend(1)?;
        let depth = depth.checked_sub(1)?;
        match &e.kind {
            Logical::U64(n) if matches!(e.ty, Ty::U64 | Ty::Unsigned(Scalar::U8)) => Some(Word(*n)),
            Logical::Unit => Some(Word(0)),
            Logical::Bool(b) => Some(Word(u64::from(*b))),
            Logical::ReadPlace(_) => locals.get(root(e)? as usize).copied(),
            _ => self.composite(locals, e, depth),
        }
    }

    fn composite(&mut self, locals: &[Atom], e: &Expr, depth: usize) -> Option<Atom> {
        let sub = |s: &mut Self, v| s.expr(locals, v, depth);
        Some(match &e.kind {
            Logical::SliceLen(slice) => match sub(self, slice)? {
                Literal => Word(self.literal.len() as u64),
                Input => Length,
                _ => return None,
            },
            Logical::SliceIndex(slice, at, _) if e.ty == Ty::Unsigned(Scalar::U8) => {
                match (sub(self, slice)?, sub(self, at)?) {
                    (Literal, Word(i)) => {
                        Word(u64::from(*self.literal.get(usize::try_from(i).ok()?)?))
                    }
                    (Input, Cursor(i)) if i == self.offset => Byte,
                    (Input, Cursor(i)) if i < self.offset => {
                        Word(u64::from((self.prefix >> (8 * i)) & 255))
                    }
                    _ => return None,
                }
            }
            Logical::Sum { arm, payload } => Sum(*arm, sub(self, payload)?.word()?),
            Logical::Not(x) => Word(u64::from(!sub(self, x)?.test()?)),
            Logical::Binary(_, op, a, b) => {
                let lhs = sub(self, a)?;
                match op {
                    Binary::And if !lhs.test()? => Word(0),
                    Binary::Or if lhs.test()? => Word(1),
                    Binary::And | Binary::Or => sub(self, b)?,
                    _ => {
                        let rhs = sub(self, b)?;
                        self.binary(*op, lhs, rhs, a.ty)?
                    }
                }
            }
            Logical::Call(call) if call.args.len() <= 8 => {
                let mut args = [Unset; 8];
                for (slot, arg) in args.iter_mut().zip(&call.args) {
                    *slot = sub(self, arg)?;
                }
                self.invoke(call.instance? as usize, &args[..call.args.len()], depth)?
            }
            _ => return None,
        })
    }

    // Outer None means unknown. An inner None is ordinary fall-through.
    fn block(&mut self, locals: &mut [Atom], body: &[Stmt], depth: usize) -> Option<Option<Atom>> {
        let depth = depth.checked_sub(1)?;
        for stmt in body {
            self.spend(1)?;
            match stmt {
                Stmt::Set(id, e) => locals[*id as usize] = self.expr(locals, e, depth)?,
                Stmt::StorePlace(_, p, op, e) if !p.pointer && p.projections.is_empty() => {
                    let i = p.root as usize;
                    let v = self.expr(locals, e, depth)?;
                    locals[i] = match op {
                        None => v,
                        Some(op) => self.binary(*op, locals[i], v, p.ty)?,
                    };
                }
                Stmt::Expire(ids) => {
                    self.spend(ids.len())?;
                    for id in ids {
                        locals[*id as usize] = Unset;
                    }
                }
                Stmt::Eval(e) => {
                    self.expr(locals, e, depth)?;
                }
                Stmt::Return(e, ..) => return Some(Some(self.expr(locals, e, depth)?)),
                Stmt::If(test, yes, no) => {
                    let branch = if self.expr(locals, test, depth)?.test()? {
                        yes
                    } else {
                        no
                    };
                    if let Some(v) = self.block(locals, branch, depth)? {
                        return Some(Some(v));
                    }
                }
                Stmt::While(test, body, _) => {
                    while self.expr(locals, test, depth)?.test()? {
                        if let Some(v) = self.block(locals, body, depth)? {
                            return Some(Some(v));
                        }
                    }
                }
                Stmt::Match { value, arms } => {
                    let Sum(tag, n) = self.expr(locals, value, depth)? else {
                        return None;
                    };
                    let arm = arms.get(usize::from(tag))?;
                    if let Some(id) = arm.binding {
                        locals[id as usize] = Word(n);
                    }
                    if let Some(v) = self.block(locals, &arm.body, depth)? {
                        return Some(Some(v));
                    }
                }
                _ => return None,
            }
        }
        Some(None)
    }
}
