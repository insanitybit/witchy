//! Size assumptions in one checked body. All incoming scalar arguments
//! have been bound to their definition and slot by this point. A relation
//! is a premise of the selected signature, including at a method call.
use super::*;
mod inference;
#[cfg(test)]
mod matrix_evidence;
use crate::compiler::semantic_types::Constant;
use crate::parser::const_generics::sizes::Form;
pub(super) use crate::parser::const_generics::sizes::Domains;

use crate::compiler::semantic_types::sizes::operation;

// The proof walk can use precisely the scalar premises that callers
// establish by require_premise. It does not expose body facts to typing.
pub(super) fn premises(sig: &Signature) -> Option<std::sync::Arc<Vec<ScalarPremise>>> {
    let mut out = Vec::new();
    for p in &sig.predicates {
        if let Some(op) = operation(&p.name) {
            let relation = match op {
                "==" => "=", "!=" => "≠", "<=" => "≤", ">=" => "≥", op => op,
            };
            out.push(ScalarPremise::Compare(relation, p.receiver, p.arguments[0]));
        } else if matches!(p.name.as_str(), "Witchy#ConstU64" | "Witchy#ConstBool")
            && let Some(d) = &p.interval && d.item == "VALUE" {
            out.push(ScalarPremise::Between(p.receiver, d.lo, d.hi));
        } else if let Some(d) = &p.interval {
            for ty in p.selected_scalars(&sig.projections, d) {
                out.push(ScalarPremise::Between(ty, d.lo, d.hi));
            }
        }
    }
    (!out.is_empty()).then(|| std::sync::Arc::new(out))
}

impl Checker<'_> {
    fn size_form(&self, ty: Ty) -> Option<Form> {
        self.layouts.scoped_size(ty, self.definition, self.bounds)
    }

    pub(super) fn declared_sizes(&self) -> Result<Option<Box<Domains>>> {
        self.layouts.size_context(self.definition, self.bounds, self.predicates, self.projections)
    }

    pub(super) fn check_relation(&self, name: &str, x: Ty, arguments: &[Ty]) -> Result<()> {
        let (Some(op), [y]) = (operation(name), arguments) else { return Err(error("invalid size premise")); };
        let mut local = Domains::default();
        let (left, right, env) = if let (Some(a), Some(b)) = (self.size_form(x), self.size_form(*y)) {
            (a, b, self.sizes.as_deref().unwrap_or(&local))
        } else {
            let mut sealed = Vec::new();
            if let Some(current) = self.sizes.as_deref() { local.clone_from(current); }
            let mut read = |t| self.layouts.public_size(t, self.definition, self.bounds, &mut local, &mut sealed)
                .ok_or_else(|| error("a size relation needs two U64 arguments in scope"));
            (read(x)?, read(*y)?, &local)
        };
        match env.entails(&left, op, &right) {
            Some(true) => Ok(()),
            Some(false) => {
                let found = match env.counterexample(&left, op, &right) {
                    Some((a, b)) => format!("allowed operands `{a}` and `{b}`"),
                    None => "no sufficient bound in this scope".to_owned(),
                };
                Err(Diagnostic::new("W0402", 0..0, format!(
                    "cannot establish the size relation for every allowed argument (expected `{} {op} {}`, found {found})",
                    self.show_type(x), self.show_type(*y))))
            }
            None => Err(error("size argument substitution exceeds the arithmetic budget")),
        }
    }

    pub(super) fn scalar_range(&self, ty: Ty) -> Option<(u64, u64)> {
        if let Some(form) = self.size_form(ty) && let Some(under) = self.sizes.as_deref() {
            return form.range(under);
        }
        if let Ty::Param { owner, index } = ty && owner == self.definition &&
            crate::parser::const_generics::scalar_bound(&self.bounds[index as usize]) == Some("Bool") {
            return Some((0, 1));
        }
        self.layouts.constant(ty).map(Constant::range)
    }

    pub(super) fn implies_range(&self, ty: Ty, lo: u64, hi: u64) -> bool {
        let Some(env) = self.sizes.as_deref() else { return false };
        let Some(term) = self.size_form(ty) else { return false };
        (lo == 0 || env.entails(&term, ">=", &Form::literal(lo)) == Some(true))
            && (hi == u64::MAX || env.entails(&term, "<=", &Form::literal(hi)) == Some(true))
    }

    fn size_operand(&self, expr: &Expr, env: &Domains) -> Option<Form> {
        match &expr.kind {
            Value::U64(n) => Some(Form::literal(*n)),
            Value::Call(c) if c.args.is_empty() => {
                let (receiver, inputs) = c.substitutions.split_first()?;
                if inputs.is_empty() && self.signatures.get("Witchy#ConstU64.#const#VALUE")
                    .is_some_and(|sig| sig.definition == c.definition)
                {
                    return self.size_form(*receiver);
                }
                if c.result == Ty::U64 && let Some(value) = self.selected_scalar(c) {
                    return self.size_form(value);
                }
                // A comparison with T.WIDTH narrows exactly the layout
                // slot for the read chosen by static method resolution.
                // Matching source spelling alone loses the trait inputs.
                for p in self.projections {
                    let Some(item) = p.name.strip_prefix("#extent#") else { continue };
                    if *receiver != p.receiver
                        || !inputs.starts_with(&p.arguments) { continue; }
                    let key = format!("{}.#const#{item}", p.trait_name);
                    if self.signatures.get(&key).is_some_and(|sig| sig.definition == c.definition) {
                        return self.size_form(p.ty);
                    }
                }
                None
            }
            Value::Binary(_, op, a, b) => {
                let op = match op { Binary::Add => "+", Binary::Sub => "-", Binary::Mul => "*", _ => return None };
                self.size_operand(a, env)?.operator(op, self.size_operand(b, env)?, env).ok()
            }
            _ => None,
        }
    }

    // Read only immutable scalar operations the instance planner can
    // close. Runtime comparisons of locals do not introduce type facts.
    fn size_test(&self, e: &Expr, yes: bool) -> Option<(Form, &'static str, &'static str, Form)> {
        if self.sizes.is_none() && self.projections.is_empty() { return None; }
        let empty = Domains::default();
        let env = self.sizes.as_deref().unwrap_or(&empty);
        let Value::Binary(_, op, a, b) = &e.kind else { return None };
        let (op, code) = match (op, yes) {
            (Binary::Eq, true) | (Binary::Ne, false) => ("==", "eq"),
            (Binary::Ne, true) | (Binary::Eq, false) => ("!=", "ne"),
            (Binary::Lt, true) | (Binary::Ge, false) => ("<", "lt"),
            (Binary::Le, true) | (Binary::Gt, false) => ("<=", "le"),
            (Binary::Gt, true) | (Binary::Le, false) => (">", "gt"),
            (Binary::Ge, true) | (Binary::Lt, false) => (">=", "ge"),
            _ => return None,
        };
        let x = self.size_operand(a, env)?;
        let y = self.size_operand(b, env)?;
        // Only a scalar parameter or a read of a selected associated
        // constant can turn a branch into an instance-time decision.
        if x.factors.is_empty() && y.factors.is_empty()
            && !matches!(a.kind, Value::Call(_)) && !matches!(b.kind, Value::Call(_))
        { return None; }
        Some((x, op, code, y))
    }

    // A failed arithmetic check in a static condition must not
    // silently turn it into an ordinary runtime branch.
    pub(super) fn check_guard(&self, test: &Expr, span: &std::ops::Range<usize>) -> Result<()> {
        let empty = Domains::default();
        let env = self.sizes.as_deref().unwrap_or(&empty);
        if let Value::Binary(_, _, x, y) = &test.kind
            && self.size_operand(x, env).is_some() && self.size_operand(y, env).is_some() {
            return Ok(());
        }
        Err(Diagnostic::new("W0402", span.clone(),
            "cannot establish every U64 operation in this static size comparison"))
    }

    fn scalar_term(&mut self, form: Form) -> Result<Ty> {
        let value = if form.factors.is_empty() {
            Constant::Number(u64::try_from(form.base).map_err(|_| error("scalar argument out of range"))?)
        } else {
            let weights = form.factors.into_iter().map(|(i,k)| ((self.definition, i as u32), k)).collect();
            Constant::Linear { base: form.base, weights, lo: 0, hi: u64::MAX }
        };
        self.layouts.intern_constant(value)
    }

    pub(super) fn size_arm(&mut self, e: &Expr, taken: bool, body: &[a::Statement]) -> Result<(Vec<Stmt>, bool)> {
        let test = self.size_test(e, taken);
        if test.is_none() && !matches!(&e.kind, Value::Call(c) if c.args.is_empty() &&
            self.signatures.get("Witchy#ConstBool.#const#VALUE").is_some_and(|s| s.definition == c.definition)) {
            return self.block(body);
        }
        let mut impossible = false;
        let mut entered = false;
        let mut outer = None;
        if let Some((x, op, code, y)) = test {
            let mut env = self.sizes.clone().unwrap_or_default();
            let possible = env.assume(&x, op, &y, true)
                .ok_or_else(|| error("size guard exceeds the arithmetic budget"))?;
            impossible = !possible;
            if possible && !(x.factors.is_empty() && y.factors.is_empty()) {
                let fact = Predicate {
                    name: format!("Witchy#Compare#{code}"),
                    receiver: self.scalar_term(x)?, arguments: vec![self.scalar_term(y)?],
                    interval: None, universal: false,
                };
                entered = self.layouts.enter_size_arm(self.definition, fact);
                outer = self.sizes.replace(env);
            }
        }
        let nested_from = self.layout_arms.as_ref().map_or(0, |a| a.len());
        let start = (self.locals.len(), self.element_limits.len());
        // No admissible substitution reaches this branch. Keep a
        // terminating statement for flow and proof, and require the
        // instance planner to confirm removal before lowering.
        let result = if impossible {
            Ok((vec![Stmt::Trap(a::Site { span: 0..0, why: a::Why::Lowered })], true))
        } else {
            self.block(body)
        };
        if entered { self.layouts.leave_size_arm(self.definition); }
        if outer.is_some() { self.sizes = outer; }
        if impossible || start != (self.locals.len(), self.element_limits.len()) {
            let arms = self.layout_arms.get_or_insert_with(Default::default);
            std::sync::Arc::make_mut(arms).push(LayoutArm {
                test: e.clone(), taken, nested_from, impossible,
                locals: start.0..self.locals.len(), limits: start.1..self.element_limits.len(),
            });
        }
        result
    }
}

impl Checker<'_> {
    pub(super) fn length_name(&self, index: u32) -> Option<String> {
        let (root, name) = self.generics.get(index as usize)?.rsplit_once(".#extent#")?;
        let Some((item, _)) = name.split_once('#') else {
            return Some(format!("{root}.{name}"));
        };
        let ty = Ty::Param { owner: self.definition, index };
        let p = self.projections.iter().find(|p| p.ty == ty)?;
        let mut head = p.trait_name.split('@').next()?.to_owned();
        if !p.arguments.is_empty() {
            let inputs = p.arguments.iter().map(|&arg| {
                self.layouts.display_type(arg, self.definition, self.generics).unwrap_or_else(|_| "?".into())
            }).collect::<Vec<_>>();
            head.push_str(&format!("<{}>", inputs.join(", ")));
        }
        Some(format!("({root} as {head}).{item}"))
    }

    pub(super) fn show_type(&self, ty: Ty) -> String {
        if !matches!(ty, Ty::Param { .. }) && self.projections.iter().any(|p| p.name.starts_with("#extent#")) {
            let mut names = self.generics.to_vec();
            for (i, name) in names.iter_mut().enumerate() {
                if let Some(label) = self.length_name(i as u32) { *name = label; }
            }
            if let Ok(label) = self.layouts.display_type(ty, self.definition, &names) {
                return label;
            }
        }
        let display = |t| self.layouts.display_type(t, self.definition, self.generics).unwrap_or_else(|_| "?".into());
        // A private slot distinguishes two applications with the same
        // item name. Show the selected trait and inputs at the use site.
        if let Ty::Param { owner, index } = ty && owner == self.definition
            && self.generics.get(index as usize).is_some_and(|n| n.contains('#') && !n.contains("#family"))
            && let Some(p) = self.projections.iter().find(|p| p.ty == ty && !p.name.contains('#')) {
            let mut head = p.trait_name.split('@').next().unwrap_or_default().to_string();
            if !p.arguments.is_empty() {
                let args = p.arguments.iter().copied().map(display).collect::<Vec<_>>().join(", ");
                head.push_str(&format!("<{args}>"));
            }
            return format!("({} as {head}).{}", display(p.receiver), p.name);
        }
        if let Ty::Param { owner, index } = ty && owner == self.definition
            && let Some(slot) = self.generics.get(index as usize).filter(|s| s.contains("#family"))
            && let Some(p) = self.projections.iter().find(|p| p.ty == ty)
            && let Ty::Param { index, .. } = p.receiver {
            let root = index as usize;
            let arity = self.impls.inputs(&p.trait_name).or_else(|| self.bounds[root].iter()
                .find(|b| crate::compiler::methods::bound_name(b) == p.trait_name)
                .and_then(|b| crate::parser::parse_bound(b).ok()).map(|(_, args, _)| args.len())).unwrap_or(0);
            let (inputs, family) = p.arguments.split_at(arity.min(p.arguments.len()));
            let list = |ts: &[Ty]| ts.iter().copied().map(display).collect::<Vec<_>>().join(", ");
            let mut head = p.trait_name.clone();
            if !inputs.is_empty() { head.push_str(&format!("<{}>", list(inputs))); }
            let region = if slot.contains("#familyL") { "'_, " } else { "" };
            return format!("({} as {head}).{}<{region}{}>", self.generics[root], p.name, list(family));
        }
        display(ty)
    }

    fn extent_form(&self, length: Extent) -> Option<Form> {
        match length {
            Extent::Fixed(n) => Some(Form::literal(n.into())),
            Extent::Open(i) => self.size_form(Ty::Const(i)),
        }
    }

    fn equal_lengths(&self, a: Extent, b: Extent) -> bool {
        if a == b { return true; }
        let Some(env) = self.sizes.as_deref() else { return false };
        let (Some(x), Some(y)) = (self.extent_form(a), self.extent_form(b)) else { return false; };
        env.entails(&x, "==", &y) == Some(true)
    }

    // Only length equality is contextual. Neither the element type nor
    // the permission of a reference can change by proving a size fact.
    pub(super) fn same_array(&self, a: Ty, b: Ty) -> bool {
        if self.sizes.is_none() { return false; }
        let (mut a, mut b) = match (a, b) {
            (Ty::Borrow { mutable: m, pointee: a }, Ty::Borrow { mutable: n, pointee: b })
                if m == n => (a.ty(), b.ty()),
            pair => pair,
        };
        // A matrix may differ in any number of dimensions. Peel only
        // arrays, so the leaf types still have to be identical.
        while let (Some(left), Some(right)) = (self.layouts.get(a), self.layouts.get(b))
            && let (Kind::Array(x, m), Kind::Array(y, n)) = (&left.kind, &right.kind) {
            if !self.equal_lengths(*m, *n) { return false; }
            if x == y { return true; }
            (a, b) = (*x, *y);
        }
        false
    }

    // A signature's length uses its own slots. Substitute them before
    // comparing it with the operand, then infer ordinary element types.
    pub(super) fn unify_call_input(&mut self, sig: &Signature, result: bool, pattern: Ty, actual: Ty, solved: &mut [Option<Ty>]) -> Result<()> {
        if !self.layouts.has_constants() {
            return self.layouts.unify_input(pattern, actual, sig.definition, &sig.generics, solved);
        }
        let (p, a) = match (pattern, actual) {
            (Ty::Borrow { mutable: m, pointee: p }, Ty::Borrow { mutable: n, pointee: a })
                if !m || n => (p.ty(), a.ty()),
            pair => pair,
        };
        if let Some(x) = self.layouts.get(p) && let Kind::Array(element, len) = x.kind
            && let Some(y) = self.layouts.get(a) && let Kind::Array(given, count) = y.kind {
            let wanted = if let Extent::Open(_) = len {
                let args: Vec<_> = solved.iter().enumerate().map(|(i,t)| t.unwrap_or(Ty::Param {
                    owner: sig.definition, index: i as u32,
                })).collect();
                self.layouts.sub_extent(len, sig.definition, &args)?
            } else { len };
            if !self.equal_lengths(wanted, count) {
                if let Some(target) = self.layouts.partial(pattern, sig.definition, solved)? {
                    if !result && let Ty::Borrow { mutable, pointee } = target {
                        return Err(self.borrow_mismatch(a, pointee.ty(), mutable, false));
                    }
                    let (given, wanted) = if result { (target, actual) } else { (actual, target) };
                    return Err(Diagnostic::new("W0402", 0..0, format!(
                        "array length mismatch: this is a `{}` where a `{}` is expected",
                        self.show_type(given), self.show_type(wanted))));
                }
                return Err(Diagnostic::new("W0402", 0..0, "generic array shape conflict"));
            }
            return self.unify_call_input(sig, result, element, given, solved);
        }
        // Unify nominal arguments in place. Rebuilding a partially
        // applied layout would request its field projections with the
        // caller's lengths but the callee's still rigid receiver.
        self.layouts.unify_input(pattern, actual, sig.definition, &sig.generics, solved)
    }
}
