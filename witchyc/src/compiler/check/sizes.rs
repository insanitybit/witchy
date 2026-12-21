//! Size assumptions in one checked body. All incoming scalar arguments
//! have been bound to their definition and slot by this point. A relation
//! is a premise of the selected signature, including at a method call.
use super::*;
use crate::compiler::semantic_types::Constant;
use crate::parser::const_generics::{scalar_bound, sizes::{Domain, Form}};
pub(super) use crate::parser::const_generics::sizes::Domains;

fn operation(name: &str) -> Option<&'static str> {
    Some(match name.strip_prefix("Witchy#Compare#")? {
        "le" => "<=", "lt" => "<", "ge" => ">=", "gt" => ">", "eq" => "==", "ne" => "!=",
        _ => return None,
    })
}

impl Checker<'_> {
    fn size_form(&self, ty: Ty) -> Option<Form> {
        let slot = |owner, index: u32| {
            let i = index as usize;
            (owner == self.definition && scalar_bound(self.bounds.get(i)?) == Some("U64")).then_some(i)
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
