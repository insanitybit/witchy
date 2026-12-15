//! Recover independent lanes before selecting storage and expanding calls.
//! The original instances, their admission and their signatures stay authoritative.
//! Only total lane expressions over bare values are duplicated. No substituted
//! operation can use a check site or a proof from another specialization.
use super::{
    Body, Expr, InstBuilder, Layout, Local, Logical as V, LogicalFunction as Function, Place,
    Projection, Result, Stmt, Ty, Value, unroll,
};
use crate::compiler::{
    instances,
    logical_body::{Binary, Bits, Float, InstanceCall},
    logical_visit::Visit,
    semantic_types::Kind,
};
use cranelift_codegen::ir::{
    Type,
    types::{F64X2, I64X2},
};
use std::collections::BTreeSet;

mod mask;

pub(in crate::compiler::native) fn carrier(layout: &Layout, ty: Ty) -> Option<(Type, u32)> {
    let aggregate = layout.types.get(ty)?;
    let (element, n) = match aggregate.kind {
        Kind::Array(element, n @ (2 | 4 | 6 | 8)) => (element, n),
        // Keep the existing two-field ABI and all owner records intact.
        Kind::Record(_) if matches!(aggregate.fields.len(), 4 | 6 | 8) => {
            let element = aggregate.fields[0].ty;
            if !aggregate.fields.iter().all(|field| field.ty == element)
                || !matches!(element, Ty::U64 | Ty::F64)
                || !layout.types.properties(ty).copy
            {
                return None;
            }
            (element, aggregate.fields.len() as u32)
        }
        _ => return None,
    };
    match element {
        Ty::F64 => Some((F64X2, n)),
        Ty::U64 => Some((I64X2, n)),
        _ => None,
    }
}

// Decide both ends together. Ordinary numeric entry points can use up
// to four registers per argument. Larger results keep their return area.
pub(in crate::compiler::native) fn interface(layout: &Layout, f: &Function) -> bool {
    if f.params.len() > 8 {
        return false;
    }
    let mut any = carrier(layout, f.result).is_some();
    for &ty in &f.params {
        if matches!(ty, Ty::F64 | Ty::U64 | Ty::Bool) {
            continue;
        }
        if carrier(layout, ty).is_none() {
            return false;
        }
        any = true;
    }
    any
}

fn local(e: &Expr) -> Option<u32> {
    let V::ReadPlace(p) = &e.kind else {
        return None;
    };
    (!p.pointer && p.projections.is_empty()).then_some(p.root)
}

fn constant(e: &Expr) -> bool {
    match &e.kind {
        V::U64(_) => true,
        V::Float(Float::FromBits, v) if v.len() == 1 => matches!(v[0].kind, V::U64(_)),
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Op {
    Float(Float),
    Bits(Bits),
}

impl Op {
    pub(super) fn emit(self, body: &mut Body<'_, '_>, x: Value, y: Value) -> Value {
        match self {
            Op::Float(Float::Add) => body.fb.ins().fadd(x, y),
            Op::Float(Float::Sub) => body.fb.ins().fsub(x, y),
            Op::Float(Float::Mul) => body.fb.ins().fmul(x, y),
            Op::Float(Float::Div) => body.fb.ins().fdiv(x, y),
            Op::Bits(Bits::WrapAdd) => body.fb.ins().iadd(x, y),
            Op::Bits(Bits::WrapSub) => body.fb.ins().isub(x, y),
            Op::Bits(Bits::And) => body.fb.ins().band(x, y),
            Op::Bits(Bits::Or) => body.fb.ins().bor(x, y),
            Op::Bits(Bits::Xor) => body.fb.ins().bxor(x, y),
            _ => unreachable!(),
        }
    }
}

pub(super) fn operation(e: &Expr) -> Option<(Op, &[Expr])> {
    match &e.kind {
        V::Float(op @ (Float::Add | Float::Sub | Float::Mul | Float::Div), args)
            if e.ty == Ty::F64 && args.len() == 2 =>
        {
            Some((Op::Float(*op), args))
        }
        V::Bits(
            _,
            op @ (Bits::WrapAdd | Bits::WrapSub | Bits::And | Bits::Or | Bits::Xor),
            args,
        ) if e.ty == Ty::U64 && args.len() == 2 => Some((Op::Bits(*op), args)),
        _ => None,
    }
}

// The checker marks the counter of a counting range. Keep the saved
// iteration variable separate from the two synthetic bounds.
struct Counted<'a> {
    index: u32,
    limit: u32,
    counter: u32,
    last: u32,
    action: &'a Stmt,
}

fn word(n: u64) -> Expr {
    Expr {
        ty: Ty::U64,
        kind: V::U64(n),
    }
}

impl<'a> Counted<'a> {
    fn parse(s: &'a [Stmt], steps: &BTreeSet<u32>) -> Option<Self> {
        let [
            Stmt::Set(counter, zero),
            Stmt::Set(end, n),
            Stmt::While(test, body, _),
        ] = s
        else {
            return None;
        };
        let (i, stop) = unroll::ascending(test, true)?;
        let [Stmt::Set(index, saved), step, action] = body.as_slice() else {
            return None;
        };
        let V::U64(limit @ (2 | 4 | 6 | 8)) = n.kind else {
            return None;
        };
        if !steps.contains(counter)
            || !matches!(zero.kind, V::U64(0))
            || local(i)? != *counter
            || local(stop)? != *end
            || local(saved)? != *counter
            || unroll::increment(step, true)? != *counter
            || index == counter
            || counter == end
            || index == end
        {
            return None;
        }
        Some(Self {
            index: *index,
            limit: limit as u32,
            counter: *counter,
            last: *end,
            action,
        })
    }

    fn finish(&self, site: u32, p: Place, value: Expr) -> [Stmt; 3] {
        [
            Stmt::Set(self.counter, word(self.limit.into())),
            Stmt::Set(self.last, word(self.limit.into())),
            Stmt::StorePlace(site, p, None, value),
        ]
    }

    fn map(&self, layout: &Layout) -> Option<Map<'a>> {
        let Stmt::StorePlace(site, p, None, rhs) = self.action else {
            return None;
        };
        let [Projection::Index { value, length, .. }] = p.projections.as_slice() else {
            return None;
        };
        if p.pointer
            || *length != self.limit
            || carrier(layout, p.root_ty)?.1 != self.limit
            || local(value)? != self.index
        {
            return None;
        }
        Some(Map {
            index: self.index,
            limit: self.limit,
            counter: self.counter,
            last: self.last,
            dest: p,
            rhs,
            site: *site,
        })
    }
}

struct Map<'a> {
    index: u32,
    limit: u32,
    counter: u32,
    last: u32,
    dest: &'a Place,
    rhs: &'a Expr,
    site: u32,
}

// Inline only after bounding the residual expression, accounting for
// each use of a scalar parameter. The lane number is present only for
// a map, while literal aggregate constructors already name their fields.
fn lane(
    map: Option<&Map<'_>>,
    expr: &Expr,
    args: Option<&[Expr]>,
    n: u64,
    left: &mut usize,
) -> Option<Expr> {
    *left = left.checked_sub(1)?;
    if constant(expr) {
        return Some(expr.clone());
    }
    let mut e = Expr {
        ty: expr.ty,
        kind: V::Unit,
    };
    if let Some((op, parts)) = operation(expr) {
        let operands = vec![
            lane(map, &parts[0], args, n, left)?,
            lane(map, &parts[1], args, n, left)?,
        ];
        e.kind = match op {
            Op::Float(op) => V::Float(op, operands),
            Op::Bits(op) => V::Bits(u32::MAX, op, operands),
        };
    } else {
        let V::ReadPlace(p) = &expr.kind else {
            return None;
        };
        if map.is_some_and(|m| [m.index, m.counter, m.last].contains(&p.root)) {
            return None;
        }
        let mut source = if let Some(args) = args {
            let arg = args.get(p.root as usize)?;
            match &arg.kind {
                V::Address(q)
                    if p.pointer
                        && !q.pointer
                        && q.projections.is_empty()
                        && p.root_ty == q.ty
                        && matches!(arg.ty, Ty::Borrow { mutable: false, .. }) =>
                {
                    q.clone()
                }
                V::ReadPlace(q)
                    if !p.pointer
                        && !q.pointer
                        && q.projections.is_empty()
                        && p.root_ty == q.ty =>
                {
                    q.clone()
                }
                _ if !p.pointer && p.projections.is_empty() && constant(arg) => {
                    return Some(arg.clone());
                }
                _ => return None,
            }
        } else {
            p.clone()
        };
        source.projections.clear();
        match p.projections.as_slice() {
            [] if !p.pointer && matches!(p.ty, Ty::U64 | Ty::F64) => {}
            [Projection::Field { ordinal }] if map.is_none() => {
                source
                    .projections
                    .push(Projection::Field { ordinal: *ordinal });
            }
            [Projection::Index { value, length, .. }]
                if map.is_none() && matches!(value.kind,V::U64(i) if i < u64::from(*length)) =>
            {
                source.projections.push(Projection::Index {
                    value: value.clone(),
                    length: *length,
                    site: u32::MAX,
                });
            }
            [Projection::Index { value, length, .. }]
                if map.is_some_and(|m| *length == m.limit && local(value) == Some(m.index)) =>
            {
                source.projections.push(Projection::Index {
                    value: Expr {
                        ty: Ty::U64,
                        kind: V::U64(n),
                    },
                    length: *length,
                    site: u32::MAX,
                });
            }
            _ => return None,
        }
        source.ty = p.ty;
        e.kind = V::ReadPlace(source);
    }
    Some(e)
}

impl Map<'_> {
    fn expand(&self, args: Option<&[Expr]>, budget: &mut usize) -> Option<Expr> {
        let mut fields = Vec::with_capacity(self.limit as usize);
        let mut left_over = *budget;
        for i in 0..self.limit {
            let mut left = 15;
            let v = lane(Some(self), self.rhs, args, i.into(), &mut left)?;
            left_over = left_over.checked_sub(15 - left)?;
            fields.push(v);
        }
        *budget = left_over;
        Some(Expr {
            ty: self.dest.root_ty,
            kind: V::Aggregate(fields),
        })
    }
}

#[derive(Default)]
pub(in crate::compiler::native) struct Stats {
    pub maps: usize,
    pub calls: usize,
    pub masks: usize,
    pub charge: u32,
    pub growth: usize,
}

struct Rewrite<'a> {
    layout: &'a Layout<'a>,
    plan: &'a instances::Plan,
    inline: bool,
    steps: &'a BTreeSet<u32>,
    growth: usize,
    stats: Stats,
    borrowed: BTreeSet<u32>,
}

impl Rewrite<'_> {
    fn apply(&mut self, call: &InstanceCall) -> Option<Expr> {
        if !self.inline || call.args.len() > 6 || call.contract_site.is_some() {
            return None;
        }
        let (_, count) = carrier(self.layout, call.result)?;
        let f = &self.plan.instances[call.instance? as usize].function;
        if f.checked_nodes > 128
            || f.params.len() != call.args.len()
            || f.suspends
            || f.contract.is_some()
            || !f.addressed.is_empty()
        {
            return None;
        }
        for arg in &call.args {
            if constant(arg) {
                continue;
            }
            let (V::ReadPlace(p) | V::Address(p)) = &arg.kind else {
                return None;
            };
            if p.pointer
                || !p.projections.is_empty()
                || !(matches!(p.ty, Ty::U64 | Ty::F64) || carrier(self.layout, p.ty).is_some())
                || matches!(arg.ty, Ty::Borrow { mutable: true, .. })
            {
                return None;
            }
        }
        // Commit code growth only for a complete expansion. An unsuitable
        // field must not consume the allowance for a later call.
        let mut remaining = self.growth;
        let value = match f.body.as_slice() {
            [
                Stmt::Return(
                    Expr {
                        kind: V::Aggregate(v),
                        ..
                    },
                    ..,
                ),
            ] if v.len() == count as usize => {
                let mut fields = Vec::with_capacity(v.len());
                for op in v {
                    let mut left = 15;
                    fields.push(lane(None, op, Some(&call.args), 0, &mut left)?);
                    remaining = remaining.checked_sub(15 - left)?;
                }
                Expr {
                    ty: call.result,
                    kind: V::Aggregate(fields),
                }
            }
            [
                Stmt::Set(output, init),
                range @ ..,
                Stmt::Return(result, ..),
            ] if matches!(&init.kind,V::Repeat(v,_) if constant(v))
                && local(result)? == *output
                && (*output as usize) >= f.params.len() =>
            {
                let map = Counted::parse(range, &f.steps)?.map(self.layout)?;
                if map.dest.root != *output || map.dest.root_ty != call.result {
                    return None;
                }
                map.expand(Some(&call.args), &mut remaining)?
            }
            _ => return None,
        };
        for arg in &call.args {
            if let V::Address(p) = &arg.kind {
                self.borrowed.insert(p.root);
            }
        }
        if count > super::super::DIRECT_RESULT_WORDS {
            self.stats.charge += count;
        }
        self.growth = remaining;
        self.stats.calls += 1;
        Some(value)
    }

    fn block(&mut self, stmts: &mut [Stmt]) {
        let mut pos = 0;
        while pos < stmts.len() && self.growth != 0 {
            if let Some(triple) = stmts.get_mut(pos..pos + 3)
                && let Some(range) = Counted::parse(triple, self.steps)
            {
                let replace = if let Some(map) = range.map(self.layout)
                    && let Some(value) = map.expand(None, &mut self.growth)
                {
                    // The complete right side reads only invariant scalars
                    // and the corresponding old lane.
                    let mut p = map.dest.clone();
                    p.projections.clear();
                    p.ty = p.root_ty;
                    self.stats.maps += 1;
                    range.finish(map.site, p, value)
                } else if let Some(replace) = range.mask(self.layout, &mut self.growth) {
                    self.stats.masks += 1;
                    replace
                } else {
                    pos += 1;
                    continue;
                };
                for (s, new) in triple.iter_mut().zip(replace) {
                    *s = new;
                }
                pos += 3;
                continue;
            }
            match &mut stmts[pos] {
                Stmt::Set(_, e) | Stmt::StorePlace(_, _, None, e) | Stmt::Return(e, ..) => {
                    if let V::Call(call) = &e.kind
                        && let Some(value) = self.apply(call)
                    {
                        *e = value;
                    }
                }
                Stmt::While(_, body, _) => self.block(body),
                Stmt::If(_, a, b) => {
                    self.block(a);
                    self.block(b);
                }
                Stmt::Match { arms, .. } => {
                    for a in arms {
                        self.block(&mut a.body);
                    }
                }
                _ => {}
            }
            pos += 1;
        }
    }
}

struct Retained<'a>(&'a mut BTreeSet<u32>);
impl Visit for Retained<'_> {
    fn operation(&mut self, e: &Expr) {
        if let V::Address(p) | V::Stored(p, _) | V::SliceOf(p, _) = &e.kind {
            self.0.remove(&p.root);
        }
    }
    fn call(&mut self, c: &InstanceCall, _: bool) {
        for arg in &c.args {
            self.expr(arg);
        }
    }
}

pub(in crate::compiler::native) fn normalize(
    f: &Function,
    plan: &instances::Plan,
    layout: &Layout,
    inline: bool,
    budget: &mut usize,
) -> Option<(Function, Stats)> {
    let cost = f.checked_nodes.saturating_add(f.locals.len());
    if cost > (*budget).min(1024)
        || f.locals.len() > 128
        || f.body.is_empty()
        || !f
            .locals
            .iter()
            .any(|l| matches!(l.ty, Ty::Aggregate(_)) && carrier(layout, l.ty).is_some())
    {
        return None;
    }
    *budget -= cost;
    let growth = (*budget).min(384);
    let mut pass = Rewrite {
        layout,
        plan,
        inline,
        steps: &f.steps,
        growth,
        stats: Stats::default(),
        borrowed: BTreeSet::new(),
    };
    let mut copy = f.clone();
    pass.block(&mut copy.body);
    pass.stats.growth = growth - pass.growth;
    *budget -= pass.stats.growth;
    if pass.stats.maps + pass.stats.calls + pass.stats.masks == 0 {
        return None;
    }
    if !pass.borrowed.is_empty() {
        Retained(&mut pass.borrowed).block(&copy.body);
        for id in pass.borrowed {
            copy.addressed.remove(&id);
        }
    }
    copy.checked_nodes += pass.stats.growth;
    Some((copy, pass.stats))
}

// Pair adjacent expression trees only if every leaf is total. Reordering
// a checked index, a call, or an effectful operand would change failures.
fn compatible(a: &Expr, b: &Expr, depth: u8) -> bool {
    if depth == 0 || a.ty != b.ty {
        return false;
    }
    if let Some((x, left)) = operation(a) {
        return operation(b).is_some_and(|(y, right)| {
            x == y
                && left
                    .iter()
                    .zip(right)
                    .all(|(l, r)| compatible(l, r, depth - 1))
        });
    }
    [a, b].into_iter().all(|e| {
        constant(e)
            || matches!(&e.kind,
        V::ReadPlace(p) if !p.pointer && (p.projections.is_empty()
        || matches!(&p.projections[..], [Projection::Field{..}])
        || matches!(&p.projections[..], [Projection::Index { value,length,.. }]
            if matches!(value.kind,V::U64(i) if i < u64::from(*length)))))
    })
}

impl Body<'_, '_> {
    fn pair_lane(&self, e: &Expr, side: u64) -> Option<usize> {
        let V::ReadPlace(p) = &e.kind else {
            return None;
        };
        if p.pointer {
            return None;
        }
        let Local::Bundle(start, end, _) = self.locals[p.root as usize] else {
            return None;
        };
        let i = match &p.projections[..] {
            [Projection::Index { value, .. }] if let V::U64(i) = value.kind => i,
            [Projection::Field { ordinal }] => u64::from(*ordinal),
            _ => return None,
        };
        let k = start + i as usize / 2;
        (i % 2 == side && k < end).then_some(k)
    }

    fn emit_pair(&mut self, a: &Expr, b: &Expr, carrier: Type) -> Result<Value> {
        if let (Some((op, left)), Some((_, right))) = (operation(a), operation(b)) {
            let x = self.emit_pair(&left[0], &right[0], carrier)?;
            let y = self.emit_pair(&left[1], &right[1], carrier)?;
            self.pairs.packed += 1;
            return Ok(op.emit(self, x, y));
        }
        if let Some(k) = self.pair_lane(a, 0)
            && self.pair_lane(b, 1) == Some(k)
        {
            return Ok(self.fb.use_var(self.words[k]));
        }
        let lo = self.one(a)?;
        let hi = self.one(b)?;
        Ok(self.pack_pair_values(&[lo, hi], carrier))
    }

    pub(super) fn bundle(&mut self, e: &Expr, carrier: Type) -> Result<Vec<Value>> {
        if let Some(root) = local(e)
            && let Local::Bundle(start, end, _) = self.locals[root as usize]
        {
            return Ok(self.words[start..end]
                .iter()
                .map(|v| self.fb.use_var(*v))
                .collect());
        }
        if let V::Call(c) = &e.kind
            && self.functions[c.instance.unwrap() as usize].bundle_result
        {
            return self.emit_call_carriers(c, None);
        }
        if let V::Aggregate(fields) = &e.kind
            && fields.len() % 2 == 0
            && fields.len() <= 8
            && self.pairs.limit.saturating_sub(self.pairs.visits) >= fields.len()
            && fields.chunks_exact(2).all(|p| compatible(&p[0], &p[1], 8))
        {
            self.pairs.visits += fields.len();
            if self.loops.measure {
                self.pairs.record(format_args!("array({})", fields.len()));
            }
            return fields
                .chunks_exact(2)
                .map(|p| self.emit_pair(&p[0], &p[1], carrier))
                .collect();
        }
        let words = self.expr(e)?;
        Ok(words
            .chunks_exact(2)
            .map(|pair| self.pack_pair_values(pair, carrier))
            .collect())
    }

    pub(super) fn set_bundle(&mut self, start: usize, end: usize, values: &[Value]) {
        debug_assert_eq!(end - start, values.len());
        for (&var, &value) in self.words[start..end].iter().zip(values) {
            self.fb.def_var(var, value);
        }
    }
}
