use super::*;

impl Checker<'_> {
    /// Recover an ambiguous constructor's type from uses of its result.
    /// Ordinary expression checking still checks every use against the answer.
    pub(in crate::compiler::check) fn later_use(&mut self, name: &str, value: &a::Expr, rest: &[a::Statement]) -> Result<Option<Ty>> {
        // `Vec.with_capacity(...)?` is the value the later call is made on.
        let call = match &value.kind { a::Expression::Try(inner) => inner.as_ref(), _ => value };
        let a::Expression::Call(callee, _) = &call.kind else { return Ok(None) };
        let a::Expression::Field(owner, _) = &callee.kind else { return Ok(None) };
        let a::Expression::Name(type_name) = &owner.kind else { return Ok(None) };
        if self.scope.contains_key(type_name) { return Ok(None); }
        // `let mut numbers = hidden` (how `let mut x = call()?` is written out): follow the name.
        let (mut name, mut rest) = (name.to_string(), rest);
        let named = |e: &a::Expr, name: &str| match &e.kind {
            a::Expression::Name(n) => n == name,
            a::Expression::Unary("move", inner) => matches!(&inner.kind, a::Expression::Name(n) if n == name),
            _ => false,
        };
        while let Some((a::Statement::Bind { name: next, ty, value, .. }, after)) = rest.split_first() && named(value, &name) {
            // `let mut map: HashMap<U64, U64> = start`: the type is stated.
            if let Some(ty) = ty { return Ok(Some(self.layouts.ty_in(ty, self.definition, &self.generics)?)); }
            (name, rest) = (next.clone(), after);
        }
        let mut search = Constraints { name: &name, owner: type_name, locals: Vec::new(), fallback: None };
        Ok(search.block(self, rest)?.or(search.fallback))
    }
}

/// A local's annotation or initializer is visible only after the binding and
/// within its block. Keep this environment separate from checked locals. In
/// particular, looking ahead must never move a value or take a loan.
struct Constraints<'a> {
    name: &'a str,
    owner: &'a str,
    locals: Vec<(&'a str, Option<&'a a::Type>, Option<&'a a::Expr>)>,
    fallback: Option<Ty>,
}

impl<'a> Constraints<'a> {
    fn block(&mut self, checker: &mut Checker<'_>, body: &'a [a::Statement]) -> Result<Option<Ty>> {
        use a::Statement as S;
        let start = self.locals.len();
        for stmt in body {
            let value = match stmt {
                S::Expr(e) | S::Assert(e) | S::Return(Some(e), _) | S::Bind { value: e, .. }
                | S::Assign { value: e, .. } | S::Open { value: e, .. } | S::OpenFields { value: e, .. }
                | S::Guard { value: e, .. } | S::If { condition: e, .. } | S::While { condition: e, .. }
                | S::Match { value: e, .. } | S::Using { value: e, .. } | S::For { start: e, .. } => Some(e),
                _ => None,
            };
            if let Some(e) = value && let Some(ty) = self.expr(checker, e)? { return Ok(Some(ty)); }
            let nested = match stmt {
                S::Bind { name, ty, value, .. } => {
                    if name == self.name { break; }
                    self.locals.push((name, ty.as_ref(), Some(value)));
                    None
                }
                S::Open { names, .. } => {
                    if names.iter().any(|n| n == self.name) { break; }
                    for n in names { self.locals.push((n, None, None)); }
                    None
                }
                S::OpenFields { fields, .. } => {
                    if fields.iter().any(|(_, n)| n == self.name) { break; }
                    for (_, n) in fields { self.locals.push((n, None, None)); }
                    None
                }
                S::Guard { binding, failure, .. } => {
                    let ty = self.arm(checker, failure)?;
                    if let Some(ty) = ty { return Ok(Some(ty)); }
                    if binding == self.name { break; }
                    self.locals.push((binding, None, None));
                    None
                }
                S::If { yes, no, .. } => match self.block(checker, yes)? {
                    None => self.block(checker, no)?,
                    found => found,
                },
                S::While { body, .. } | S::Block(body) => self.block(checker, body)?,
                S::For { binding, index, end, body, .. } => {
                    if let Some(end) = end && let Some(ty) = self.expr(checker, end)? { return Ok(Some(ty)); }
                    if binding == self.name || index.as_deref() == Some(self.name) { continue; }
                    let level = self.locals.len();
                    self.locals.push((binding, None, None));
                    if let Some(n) = index { self.locals.push((n, None, None)); }
                    let found = self.block(checker, body)?;
                    self.locals.truncate(level);
                    found
                }
                S::Match { arms, .. } => {
                    for arm in arms {
                        if let Some(ty) = self.arm(checker, arm)? { return Ok(Some(ty)); }
                    }
                    None
                }
                S::Using { name, body, ty, value, .. } if name != self.name => {
                    self.locals.push((name, ty.as_ref(), Some(value)));
                    let found = self.block(checker, body)?;
                    self.locals.pop();
                    found
                }
                S::Choose { inner, .. } => self.block(checker, std::slice::from_ref(inner))?,
                _ => None,
            };
            if nested.is_some() { return Ok(nested); }
        }
        self.locals.truncate(start);
        Ok(None)
    }

    fn arm(&mut self, checker: &mut Checker<'_>, arm: &'a a::MatchArm) -> Result<Option<Ty>> {
        let level = self.locals.len();
        let mut names = (&arm.binding, &arm.open, arm.nested.as_deref());
        loop {
            for n in names.0.iter().chain(names.1) { self.locals.push((n, None, None)); }
            let Some(next) = names.2 else { break };
            names = (&next.binding, &next.open, next.nested.as_deref());
        }
        let found = if self.locals[level..].iter().any(|(n, ..)| *n == self.name) { None }
            else { self.block(checker, &arm.body)? };
        self.locals.truncate(level);
        Ok(found)
    }

    fn expr(&mut self, checker: &mut Checker<'_>, e: &'a a::Expr) -> Result<Option<Ty>> {
        use a::Expression as E;
        match &e.kind {
            E::Call(callee, args) => {
                if let E::Field(receiver, method) = &callee.kind
                    && matches!(&receiver.kind, E::Name(n) if n == self.name)
                    && let Some(ty) = self.method(checker, method, args)? { return Ok(Some(ty)); }
                if let E::Name(function) = &callee.kind
                    && !checker.scope.contains_key(function)
                    && !self.locals.iter().any(|(n, ..)| *n == function)
                    && let Some(sig) = checker.signatures.get(function)
                    && sig.generics.is_empty() {
                    for (arg, param) in args.iter().zip(&sig.params) {
                        let arg = match &arg.kind { E::Unary("&" | "&mut" | "move", x) => x, _ => arg };
                        if !matches!(&arg.kind, E::Name(n) if n == self.name) { continue; }
                        let ty = match param { Ty::Borrow { pointee, .. } => pointee.ty(), _ => *param };
                        if checker.layouts.declared_name(ty).as_deref() == Some(self.owner) { return Ok(Some(ty)); }
                    }
                }
                if let Some(ty) = self.expr(checker, callee)? { return Ok(Some(ty)); }
                for arg in args {
                    if let Some(ty) = self.expr(checker, arg)? { return Ok(Some(ty)); }
                }
            }
            E::Field(x, _) | E::Unary(_, x) | E::Labelled(_, x) | E::Try(x) => return self.expr(checker, x),
            E::Binary(_, x, y) | E::Index(x, y) => {
                if let Some(ty) = self.expr(checker, x)? { return Ok(Some(ty)); }
                return self.expr(checker, y);
            }
            E::Conditional(c, yes, no) => {
                for x in [c, yes, no] {
                    if let Some(ty) = self.expr(checker, x)? { return Ok(Some(ty)); }
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn method(&mut self, checker: &mut Checker<'_>, method: &str, args: &[a::Expr]) -> Result<Option<Ty>> {
        let key = crate::compiler::methods::name(self.owner, method);
        let Some(sig) = checker.signatures.get(&key) else { return Ok(None) };
        if args.is_empty() || args.len() + 1 != sig.params.len() { return Ok(None); }
        let mut solved = vec![None; sig.generics.len()];
        let mut defaulted = false;
        for (arg, pattern) in args.iter().zip(&sig.params[1..]) {
            let context = checker.layouts.partial(*pattern, sig.definition, &solved)?;
            let local = match &arg.kind {
                a::Expression::Name(n) => self.locals.iter().rev().find(|(name, ..)| *name == n),
                _ => None,
            };
            let mut visits = 0;
            let hint = match local {
                Some((_, Some(annotation), _)) => checker.layouts.ty_in(annotation, checker.definition, &checker.generics).ok(),
                Some((_, None, Some(initial))) => match initial.kind {
                    a::Expression::Integer(_) => Some(Ty::U64),
                    a::Expression::Bool(_) => Some(Ty::Bool),
                    a::Expression::Float(_) => Some(Ty::F64),
                    _ => None,
                },
                Some(_) => None,
                None => checker.infer_hint(arg, context, 0, &mut visits).ok().flatten(),
            };
            let hint = hint.or_else(|| {
                if !matches!(arg.kind, a::Expression::Integer(_)) { return None; }
                defaulted = true;
                Some(Ty::U64)
            });
            if let Some(ty) = hint && checker.layouts.unify(*pattern, ty, sig.definition, &mut solved).is_err() {
                return Ok(None);
            }
        }
        let Some(receiver) = checker.layouts.partial(sig.params[0], sig.definition, &solved)? else { return Ok(None) };
        let ty = match receiver { Ty::Borrow { pointee, .. } => pointee.ty(), other => other };
        if defaulted { self.fallback.get_or_insert(ty); return Ok(None); }
        Ok(Some(ty))
    }
}
