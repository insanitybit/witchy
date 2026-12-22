use super::*;

impl Checker<'_> {
    // Only open initializers request a plan. The first one indexes the
    // rest of the block, including consumers nested inside a branch.
    pub(in crate::compiler::check) fn planned(&mut self, body: &[a::Statement], at: usize,
        answers: &mut Option<Vec<Option<Ty>>>) -> Option<Ty> {
        if self.opening.is_some() || self.fresh_for.is_some() || self.held.is_some() { return None; }
        answers.get_or_insert_with(|| super::constraints::collect(self, body, at))[at]
    }

    fn producer(&self, callee: &a::Expr, count: usize) -> Option<(&Signature, usize)> {
        use a::Expression as E;
        let (sig, skip) = match &callee.kind {
            E::Name(f) if !self.scope.contains_key(f) =>
                (self.signatures.get(&self.function_named(f))?, 0),
            E::Field(receiver, method) => {
                let (owner, skip) = if let E::Name(n) = &receiver.kind && !self.scope.contains_key(n) {
                    (n.as_str(), 0)
                } else {
                    let actual = match self.hint(receiver)? {
                        Ty::Borrow { pointee, .. } => pointee.ty(),
                        ty => ty,
                    };
                    (self.layouts.nominal(actual)?, 1)
                };
                let mut candidates = self.signatures.implementations(owner, method);
                let (_, sig) = candidates.next()?;
                if candidates.next().is_some() { return None; }
                (sig, skip)
            }
            _ => return None,
        };
        (!sig.generics.is_empty() && sig.params.len() == count + skip).then_some((sig, skip))
    }

    fn open_box(&self, call: &a::Expr) -> bool {
        use a::Expression as E;
        let E::Call(callee, args) = &call.kind else { return false };
        let E::Field(base, method) = &callee.kind else { return false };
        // A local already has its type, including any constraints
        // propagated into its initializer. No further scan is needed.
        method == "try_box" && args.len() == 2
            && matches!(&base.kind, E::Name(n) if n == "memory" && !self.scope.contains_key(n))
            && !matches!(&args[1].kind, E::Name(n) if self.scope.contains_key(n))
    }

    pub(in crate::compiler::check) fn matched_box(&mut self, value: &a::Expr, arms: &[a::MatchArm]) -> Option<Ty> {
        if !self.open_box(value) { return None; }
        super::constraints::matched(self, value, arms)
    }

    pub(in crate::compiler::check) fn initializer(&mut self, value: &a::Expr, body: &[a::Statement],
        at: usize, answers: &mut Option<Vec<Option<Ty>>>) -> Option<Ty> {
        use a::Expression as E;
        fn numeric(c: &Checker<'_>, e: &a::Expr) -> bool {
            match &e.kind {
                E::Integer(_) => true,
                E::Unary("&" | "~", x) | E::Repeat(x, _) | E::Labelled(_, x) => numeric(c, x),
                E::Call(_, args) if !c.literal(e) => args.iter().any(|a| numeric(c, a)),
                E::Conditional(_, a, b) | E::Binary(_, a, b) => numeric(c, a) || numeric(c, b),
                E::Array(items) => items.iter().any(|a| numeric(c, a)),
                _ => false,
            }
        }
        match &value.kind {
            E::Integer(_) | E::Binary("+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>", ..) => {
                if !numeric(self, value) { return None; }
                self.planned(body, at, answers).filter(|ty| matches!(ty, Ty::Unsigned(_) | Ty::I64))
            }
            E::Array(..) | E::Repeat(..) if numeric(self, value) => self.planned(body, at, answers)
                .filter(|t| self.layouts.get(*t).is_some_and(|a| matches!(a.kind, Kind::Array(..)))),
            E::Conditional(..) => self.planned(body, at, answers),
            E::Inject(..) => self.planned(body, at, answers)
                .filter(|ty| self.layouts.sum(*ty).is_some_and(|s| s.anonymous)),
            _ => {
                let call = match &value.kind { E::Try(x) => x.as_ref(), _ => value };
                let (callee, count) = match &call.kind {
                    E::Call(callee, args) if !self.literal(call) => (callee.as_ref(), args.len()),
                    E::Name(..) | E::Field(..) => (call, 0),
                    _ => return None,
                };
                if let Some(key) = self.constructor(callee) {
                    if self.built(key, None).is_ok() { return None; }
                    return self.planned(body, at, answers).filter(|t| self.built(key, Some(*t)).is_ok());
                }
                if !matches!(call.kind, E::Call(..)) { return None; }
                if self.open_box(call) {
                    return self.planned(body, at, answers).filter(|t| self.layouts.result_sum(*t).is_some());
                }
                if let E::Name(n) = &callee.kind && !self.scope.contains_key(n) {
                    if self.layouts.has_record(n) {
                        if self.layouts.named_record(n).is_some() || n.starts_with("Closure#") { return None; }
                        return self.planned(body, at, answers).filter(|t| self.layouts.record_name(*t) == Some(n));
                    }
                    if matches!(n.as_str(), "Ok" | "Err") {
                        return self.planned(body, at, answers).filter(|ty| self.layouts.result_sum(*ty).is_some());
                    }
                }
                let (sig, receiver) = self.producer(callee, count)?;
                if receiver != 0 && sig.generics.len() == sig.inherited { return None; }
                if !self.layouts.names_parameter(sig.result, sig.definition, sig.generics.len()) { return None; }
                let ty = self.planned(body, at, answers)?;
                (ty != Ty::Unit).then_some(ty)
            }
        }
    }

    // The continuation of `?` lives inside the successful match arm.
    // Connect its binder to the corresponding signature pattern.
    pub(in crate::compiler::check) fn later_use(&mut self, name: &str, value: &a::Expr, arm: &a::MatchArm) -> Option<Ty> {
        let a::Expression::Call(callee, args) = &value.kind else { return None };
        let (sig, _) = self.producer(callee, args.len())?;
        let sum = self.layouts.sum(sig.result)?;
        let i = sum.names.iter().position(|n| n == &arm.variant)?;
        if !self.layouts.names_parameter(sum.arms[i], sig.definition, sig.generics.len()) { return None; }
        super::constraints::arm(self, name, value, arm)
    }
}
