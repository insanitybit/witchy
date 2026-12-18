//! Bounded, typed data flow for a single element. Each accepted node
//! either reads one guarded lane, is a scalar SSA input, or has a total
//! interpretation on both scalar and vector values.
use super::*;
use crate::compiler::logical_body::{Binary, Float, InstanceCall, Pointee, Reach};
use crate::compiler::native::body::{lanes, numbers};
use crate::compiler::scalar::Scalar;

impl Body<'_, '_> {
    fn numeric_stream(&self, e: &Expr, element: Ty) -> Option<u32> {
        let id = root(e)?;
        let Ty::Borrow {
            pointee: Pointee::Slice(s),
            ..
        } = e.ty
        else {
            return None;
        };
        if self.layout.types.slice_element(s) != element
            || !matches!(self.locals[id as usize], Local::Words(a, b) if b == a + 2)
        {
            return None;
        }
        Some(id)
    }

    pub(super) fn recognize_numeric(&mut self, test: &Expr, stmts: &[Stmt]) -> Option<Plan> {
        let remaining = self.loops.numeric_fuel - self.loops.numeric_work;
        if remaining < 4 {
            return None;
        }
        let mut fuel = remaining.min(96);
        let before = fuel;
        let plan = Plan::parse(self, test, stmts, &mut fuel);
        self.loops.numeric_work += before - fuel;
        plan
    }
}

impl Plan {
    fn parse<'a>(
        b: &Body<'_, '_>,
        test: &Expr,
        stmts: &'a [Stmt],
        fuel: &mut usize,
    ) -> Option<Self> {
        let (from, end) = ascending(test, b.loops.canonical)?;
        let counter = root(from)?;
        let (visible, ops) = match body(stmts) {
            [ops @ .., step] if unit_step(step, b.loops.canonical) == Some(counter) => {
                (counter, ops)
            }
            [Stmt::Set(id, e), step, ops @ ..]
                if *id != counter
                    && root(e) == Some(counter)
                    && unit_step(step, b.loops.canonical) == Some(counter) =>
            {
                (*id, ops)
            }
            _ => return None,
        };
        let [prefix @ .., Stmt::StorePlace(_, p, update, rhs)] = ops else {
            return None;
        };
        if !p.mutable
            || !p.projections.is_empty()
            || !matches!(p.ty, Ty::U64 | Ty::F64)
            || prefix.len() > 5
            || [counter, visible].contains(&p.root)
        {
            return None;
        }
        *fuel -= 1;
        let mut checked = false;
        let (prefix, output, reduce, expr) = if p.pointer && update.is_none() && b.loops.maps {
            let [prefix @ .., Stmt::Set(cell, addr)] = prefix else {
                return None;
            };
            let Logical::SliceAt(dst, index, Reach::Trap(_)) = &addr.kind else {
                return None;
            };
            if *cell != p.root || root(index)? != visible {
                return None;
            }
            (
                prefix,
                Some((b.numeric_stream(dst, p.ty)?, *cell)),
                None,
                rhs,
            )
        } else if !p.pointer
            && update.is_none()
            && b.loops.reductions
            && b.loops.fold
            && p.ty == Ty::F64
        {
            // Preserve the accumulator's operand position, including
            // for signed zero and NaNs. No identity or reassociation.
            let (op @ Op::Float(Float::Add | Float::Sub | Float::Mul), [x, term]) =
                lanes::operation(rhs)?
            else {
                return None;
            };
            if root(x)? != p.root {
                return None;
            }
            (prefix, None, Some((p.root, op)), term)
        } else if !p.pointer && b.loops.reductions && b.loops.fold && p.ty == Ty::U64 {
            let other = |x: &'a Expr, y: &'a Expr| {
                if root(x) == Some(p.root) {
                    Some(y)
                } else if root(y) == Some(p.root) {
                    Some(x)
                } else {
                    None
                }
            };
            let (op, expr) = match (update, &rhs.kind) {
                (Some(Binary::Add), _) if b.loops.checked_sums => {
                    checked = true;
                    (Op::Bits(Bits::WrapAdd), rhs)
                }
                (None, Logical::Binary(_, Binary::Add, x, y)) if b.loops.checked_sums => {
                    checked = true;
                    (Op::Bits(Bits::WrapAdd), other(x, y)?)
                }
                (None, _) => {
                    let (op @ Op::Bits(Bits::WrapAdd | Bits::Or | Bits::And | Bits::Xor), [x, y]) =
                        lanes::operation(rhs)?
                    else {
                        return None;
                    };
                    (op, other(x, y)?)
                }
                _ => return None,
            };
            (prefix, None, Some((p.root, op)), expr)
        } else {
            return None;
        };
        let mut plan = Plan {
            counter,
            visible,
            output,
            reduce,
            sum_bound: None,
            ty: p.ty,
            nodes: vec![],
            sources: vec![],
            locals: vec![],
            result: 0,
            helpers: 0,
        };
        let mut written = vec![counter, visible, p.root];
        for stmt in prefix {
            let Stmt::Set(id, _) = stmt else { return None };
            if written.contains(id) {
                return None;
            }
            written.push(*id);
        }
        let scalar = |id: u32| matches!(b.locals[id as usize], Local::Scalar(..));
        if !written.iter().all(|&id| scalar(id)) {
            return None;
        }
        // Neither the trip limit nor an invariant scalar may be one
        // of the values assigned by this loop, even through a helper.
        match &end.kind {
            Logical::U64(_) => {}
            Logical::SliceLen(e) if matches!(b.locals[root(e)? as usize], Local::Words(..)) => {}
            _ if scalar(root(end)?) && !written.contains(&root(end)?) => {}
            _ => return None,
        }
        for stmt in prefix {
            let Stmt::Set(id, value) = stmt else {
                return None;
            };
            let v = plan.expr(b, value, None, fuel, 0)?;
            plan.locals.push((*id, v));
        }
        plan.result = plan.expr(b, expr, None, fuel, 0)?;
        // A bare scalar sum has no independent arithmetic to pack.
        if plan.ordered().is_some() && !matches!(plan.nodes[plan.result], Node::Combine(..)) {
            return None;
        }
        if plan.sources.is_empty() && plan.output.is_none()
            || plan.sources.len() > 1 && !b.loops.zipmaps
            || plan
                .nodes
                .iter()
                .any(|n| matches!(n, Node::Scalar(id) if written.contains(id)))
        {
            return None;
        }
        if checked {
            plan.sum_bound = Some(plan.term_bound());
        }
        Some(plan)
    }

    fn source(&mut self, id: u32) -> Option<()> {
        if !self.sources.contains(&id) {
            if self.sources.len() >= 2 {
                return None;
            }
            self.sources.push(id);
        }
        Some(())
    }

    fn helper(
        &mut self,
        b: &Body<'_, '_>,
        call: &InstanceCall,
        outer: Option<&[usize]>,
        fuel: &mut usize,
        depth: usize,
    ) -> Option<usize> {
        if !b.loops.numeric_helpers
            || call.args.len() > 5
            || call.contract_site.is_some()
            || self.helpers >= 4
        {
            return None;
        }
        let f = &b.plan.instances.get(call.instance? as usize)?.function;
        if f.params.len() != call.args.len()
            || f.params.iter().any(|&ty| ty != self.ty)
            || f.suspends
            || f.contract.is_some()
            || !f.addressed.is_empty()
        {
            return None;
        }
        let [prefix @ .., Stmt::Return(ret, cleanup, _)] = f.body.as_slice() else {
            return None;
        };
        if prefix.len() > 4 || !cleanup.is_empty() {
            return None;
        }
        self.helpers += 1;
        // Evaluate even unused arguments and temporaries. In particular
        // a source access still contributes its extent guard.
        let mut inputs = Vec::with_capacity(call.args.len() + prefix.len());
        for arg in &call.args {
            inputs.push(self.expr(b, arg, outer, fuel, depth + 1)?);
        }
        for stmt in prefix {
            let Stmt::Set(id, init) = stmt else {
                return None;
            };
            if *id as usize != inputs.len() {
                return None;
            }
            inputs.push(self.expr(b, init, Some(&inputs), fuel, depth + 1)?);
        }
        self.expr(b, ret, Some(&inputs), fuel, depth + 1)
    }

    fn expr(
        &mut self,
        b: &Body<'_, '_>,
        e: &Expr,
        params: Option<&[usize]>,
        fuel: &mut usize,
        depth: usize,
    ) -> Option<usize> {
        *fuel = fuel.checked_sub(1)?;
        if depth >= 12 || e.ty != self.ty {
            return None;
        }
        let node = match &e.kind {
            Logical::Call(c) => return self.helper(b, c, params, fuel, depth),
            Logical::U64(n) => Node::Constant(*n),
            Logical::Float(..) if let Some(n) = numbers::literal(e) => Node::Constant(n),
            Logical::SliceIndex(src, at, _) if params.is_none() && root(at)? == self.visible => {
                let id = b.numeric_stream(src, self.ty)?;
                self.source(id)?;
                Node::Stream(id)
            }
            Logical::Widen(x)
                if params.is_none()
                    && self.reduce.is_some()
                    && x.ty == Ty::Unsigned(Scalar::U32) =>
            {
                let Logical::SliceIndex(src, at, _) = &x.kind else {
                    return None;
                };
                if root(at)? != self.visible {
                    return None;
                }
                let id = b.numeric_stream(src, x.ty)?;
                self.source(id)?;
                Node::Widen32(id)
            }
            Logical::ReadPlace(_) => {
                let id = root(e)?;
                if let Some(values) = params {
                    return values.get(id as usize).copied();
                }
                if let Some(&(_, n)) = self.locals.iter().find(|(local, _)| *local == id) {
                    return Some(n);
                }
                if !matches!(b.locals[id as usize], Local::Scalar(..)) {
                    return None;
                }
                Node::Scalar(id)
            }
            _ => {
                let (op, [x, y]) = lanes::operation(e)? else {
                    return None;
                };
                let x = self.expr(b, x, params, fuel, depth + 1)?;
                let y = self.expr(b, y, params, fuel, depth + 1)?;
                Node::Combine(op, x, y)
            }
        };
        if let Some(n) = self.nodes.iter().position(|&prior| prior == node) {
            return Some(n);
        }
        if self.nodes.len() == LIMIT {
            return None;
        }
        self.nodes.push(node);
        Some(self.nodes.len() - 1)
    }
}
