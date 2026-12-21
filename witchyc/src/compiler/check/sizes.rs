//! Size assumptions in one checked body. All incoming scalar arguments
//! have been bound to their definition and slot by this point. A relation
//! is a premise of the selected signature, including at a method call.
use super::*;
mod inference;
use crate::compiler::semantic_types::Constant;
use crate::parser::const_generics::{scalar_bound, sizes::{Domain, Form}};
pub(super) use crate::parser::const_generics::sizes::Domains;

fn operation(name: &str) -> Option<&'static str> {
    Some(match name.strip_prefix("Witchy#Compare#")? {
        "le" => "<=", "lt" => "<", "ge" => ">=", "gt" => ">", "eq" => "==", "ne" => "!=",
        _ => return None,
    })
}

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
        }
    }
    (!out.is_empty()).then(|| std::sync::Arc::new(out))
}

impl Checker<'_> {
    fn size_form(&self, ty: Ty) -> Option<Form> {
        self.scoped_size(ty, self.definition, self.bounds)
    }

    fn scoped_size(&self, ty: Ty, definition: FunctionId, bounds: &[Vec<String>]) -> Option<Form> {
        let slot = |owner, index: u32| {
            let i = index as usize;
            (owner == definition && scalar_bound(bounds.get(i)?) == Some("U64")).then_some(i)
        };
        if let Ty::Param { owner, index } = ty {
            return Some(Form { base: 0, factors: BTreeMap::from([(slot(owner, index)?, 1)]) });
        }
        match self.layouts.constant(ty)? {
            Constant::Number(n) => Some(Form::literal(*n)),
            Constant::Flag(_) => None,
            Constant::Linear { base, weights, .. } => {
                let mut factors = BTreeMap::new();
                for (&(owner, index), &k) in weights {
                    factors.insert(slot(owner, index)?, k);
                }
                Some(Form { base: *base, factors })
            }
        }
    }

    pub(super) fn declared_sizes(&self) -> Result<Option<Box<Domains>>> {
        if !self.bounds.iter().any(|b| scalar_bound(b) == Some("U64")) { return Ok(None); }
        let mut env = Domains::new(vec![Domain { lo: 0, hi: u64::MAX }; self.bounds.len()]);
        for p in self.predicates {
            if p.name == "Witchy#ConstU64" && let Some(d) = &p.interval
                && let Ty::Param { owner, index } = p.receiver && owner == self.definition {
                let range = &mut env.ranges[index as usize];
                range.lo = range.lo.max(d.lo);
                range.hi = range.hi.min(d.hi);
                if range.lo > range.hi { return Err(error("contradictory size bounds")); }
            }
        }
        for p in self.predicates {
            let Some(op) = operation(&p.name) else { continue };
            let Some(x) = self.size_form(p.receiver) else { return Err(error("unbound left size operand")); };
            let Some(y) = self.size_form(p.arguments[0]) else { return Err(error("unbound right size operand")); };
            match env.assume(&x, op, &y, true) {
                Some(true) => {}
                Some(false) => return Err(error("contradictory size bounds")),
                None => return Err(error("size bound exceeds the arithmetic budget")),
            }
        }
        Ok(Some(Box::new(env)))
    }

    pub(super) fn check_relation(&self, name: &str, x: Ty, arguments: &[Ty]) -> Result<()> {
        let (Some(op), [y]) = (operation(name), arguments) else { return Err(error("invalid size premise")); };
        let (Some(x), Some(y)) = (self.size_form(x), self.size_form(*y)) else {
            return Err(error("a size relation needs two U64 arguments in scope"));
        };
        let empty = Domains::default();
        match self.sizes.as_deref().unwrap_or(&empty).entails(&x, op, &y) {
            Some(true) => Ok(()),
            Some(false) => Err(error(format!("cannot establish the size relation `{op}` for every allowed argument"))),
            None => Err(error("size argument substitution exceeds the arithmetic budget")),
        }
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
            Value::Call(c) if c.args.is_empty() && c.substitutions.len() == 1
                && self.signatures.get("Witchy#ConstU64.#const#VALUE")?.definition == c.definition =>
                self.size_form(c.substitutions[0]),
            Value::Binary(_, op, a, b) => {
                let op = match op { Binary::Add => "+", Binary::Sub => "-", Binary::Mul => "*", _ => return None };
                self.size_operand(a, env)?.operator(op, self.size_operand(b, env)?, env).ok()
            }
            _ => None,
        }
    }

    // Read only immutable scalar operations the instance planner can
    // close. Runtime comparisons of locals do not introduce type facts.
    pub(super) fn branch_sizes(&self, e: &Expr, yes: bool) -> Option<Box<Domains>> {
        let env = self.sizes.as_deref()?;
        let Value::Binary(_, op, a, b) = &e.kind else { return None };
        let op = match op {
            Binary::Eq => "==", Binary::Ne => "!=", Binary::Lt => "<", Binary::Le => "<=",
            Binary::Gt => ">", Binary::Ge => ">=", _ => return None,
        };
        let x = self.size_operand(a, env)?;
        let y = self.size_operand(b, env)?;
        let mut under = env.clone();
        under.assume(&x, op, &y, yes)?.then(|| Box::new(under))
    }
}

impl Checker<'_> {
    pub(super) fn show_array(&self, ty: Ty) -> String {
        let mut name = self.layouts.type_name(ty).unwrap_or_else(|_| "?".into());
        if !name.contains("Witchy#Linear#") { return name; }
        let ty = if let Ty::Borrow { pointee, .. } = ty { pointee.ty() } else { ty };
        if let Some(a) = self.layouts.get(ty) && let Kind::Array(_, Extent::Open(i)) = a.kind
            && let Some(c @ Constant::Linear { base, weights, .. }) = self.layouts.constant(Ty::Const(i)) {
            let mut out = String::new();
            for (&(owner, slot), &k) in weights {
                let param = if owner == self.definition { self.generics.get(slot as usize) } else { None };
                if k < 0 { out.push_str(if out.is_empty() { "-" } else { " - " }); }
                else if !out.is_empty() { out.push_str(" + "); }
                if k.unsigned_abs() != 1 { out.push_str(&format!("{} * ", k.unsigned_abs())); }
                out.push_str(param.map_or("?", String::as_str));
            }
            if *base != 0 {
                out.push_str(if *base > 0 { " + " } else { " - " });
                out.push_str(&base.unsigned_abs().to_string());
            }
            name = name.replace(&c.name(), &out);
        }
        name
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
        let (a,b) = match (a,b) {
            (Ty::Borrow { mutable: m, pointee: a }, Ty::Borrow { mutable: n, pointee: b })
                if m == n => (a.ty(), b.ty()),
            pair => pair,
        };
        let (Some(a), Some(b)) = (self.layouts.get(a), self.layouts.get(b)) else { return false };
        matches!((&a.kind, &b.kind), (Kind::Array(x,m),Kind::Array(y,n)) if x == y && self.equal_lengths(*m,*n))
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
        if let Some(x) = self.layouts.get(p) && let Kind::Array(element, len @ Extent::Open(_)) = x.kind
            && let Some(y) = self.layouts.get(a) && let Kind::Array(given, count) = y.kind {
            let args: Vec<_> = solved.iter().enumerate().map(|(i,t)| t.unwrap_or(Ty::Param {
                owner: sig.definition, index: i as u32,
            })).collect();
            let wanted = self.layouts.sub_extent(len, sig.definition, &args)?;
            if !self.equal_lengths(wanted, count) {
                if let Some(target) = self.layouts.partial(pattern, sig.definition, solved)? {
                    if !result && let Ty::Borrow { mutable, pointee } = target {
                        return Err(self.borrow_mismatch(a, pointee.ty(), mutable, false));
                    }
                    let (given, wanted) = if result { (target, actual) } else { (actual, target) };
                    return Err(Diagnostic::new("W0402", 0..0, format!(
                        "array length mismatch: this is a `{}` where a `{}` is expected",
                        self.show_array(given), self.show_array(wanted))));
                }
                return Err(Diagnostic::new("W0402", 0..0, "generic array shape conflict"));
            }
            return self.layouts.unify_input(element, given, sig.definition, &sig.generics, solved);
        }
        self.layouts.unify_input(pattern, actual, sig.definition, &sig.generics, solved)
    }
}
