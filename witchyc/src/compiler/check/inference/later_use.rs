use super::*;

/// Built on the first open binding in a block. The index owns no typed
/// values, so a speculative constraint cannot change the flow state.
#[derive(Default)]
pub(in crate::compiler::check) struct Uses {
    reads: BTreeMap<String, Vec<usize>>,
    dependencies: Vec<Vec<usize>>,
}

impl Uses {
    fn index(body: &[a::Statement]) -> Self {
        let mut uses = Self::default();
        let mut declarations = BTreeMap::new();
        let mut forwarded = Vec::new();
        for (index, statement) in body.iter().enumerate() {
            let mut deps = Vec::new();
            let record = std::cell::RefCell::new((&mut uses.reads, &mut deps));
            statement.any_expr(&|expr| {
                if let a::Expression::Name(name) = &expr.kind {
                    let mut state = record.borrow_mut();
                    let indices = state.0.entry(name.clone()).or_default();
                    if indices.last() != Some(&index) {
                        indices.push(index);
                        if let Some(&prior) = declarations.get(name.as_str()) { state.1.push(prior); }
                    }
                }
                false
            });
            uses.dependencies.push(deps);
            if let a::Statement::Bind { name, ty: None, value, .. } = statement
                && (alias(value).is_some() || matches!(value.kind, a::Expression::Call(..))) {
                forwarded.push((name, index));
            }
            match statement {
                a::Statement::Bind { name, .. } | a::Statement::Guard { binding: name, .. } => {
                    declarations.insert(name.as_str(), index);
                }
                a::Statement::Open { names, .. } => {
                    for n in names { declarations.insert(n.as_str(), index); }
                }
                a::Statement::OpenFields { fields, .. } => {
                    for (_, n) in fields { declarations.insert(n.as_str(), index); }
                }
                _ => {}
            }
        }
        // A consumer of an alias or call result can determine its input.
        // Preserve the definition edge so the reverse walk is scoped.
        for (name, index) in forwarded {
            if let Some(reads) = uses.reads.get(name) {
                uses.dependencies[index].extend(reads.iter().copied().filter(|&i| i > index));
            }
        }
        uses
    }

    fn related(&self, name: &str, first: usize) -> BTreeSet<usize> {
        let mut needed = BTreeSet::new();
        let mut todo = Vec::new();
        if let Some(indices) = self.reads.get(name) {
            todo.extend_from_slice(&indices[indices.partition_point(|&i| i < first)..]);
        }
        while let Some(i) = todo.pop() {
            if i >= first && needed.insert(i) {
                todo.extend_from_slice(&self.dependencies[i]);
            }
        }
        needed
    }
}

impl Checker<'_> {
    /// Recover an ambiguous constructor's type from uses of its result.
    /// Ordinary expression checking still checks every use against the answer.
    pub(in crate::compiler::check) fn later_use(&mut self, name: &str, value: &a::Expr, rest: &[a::Statement]) -> Result<Option<Ty>> {
        self.later_binding(name, value, rest, 0, &mut None)
    }

    pub(in crate::compiler::check) fn later_binding(&mut self, name: &str, value: &a::Expr,
        body: &[a::Statement], first: usize, index: &mut Option<Box<Uses>>) -> Result<Option<Ty>> {
        let rest = &body[first..];
        // `Vec.with_capacity(...)?` is the value the later call is made on.
        let call = match &value.kind { a::Expression::Try(inner) => inner.as_ref(), _ => value };
        let a::Expression::Call(callee, _) = &call.kind else { return Ok(None) };
        let result_name;
        let type_name = match &callee.kind {
            a::Expression::Field(owner, _) => {
                let a::Expression::Name(type_name) = &owner.kind else { return Ok(None) };
                if self.scope.contains_key(type_name) { return Ok(None); }
                type_name
            }
            a::Expression::Name(function) if !self.scope.contains_key(function) => {
                let Some(sig) = self.signatures.get(&self.function_named(function)) else { return Ok(None) };
                if sig.generics.is_empty() { return Ok(None); }
                let result = if matches!(value.kind, a::Expression::Try(_)) && let Some(sum) = self.layouts.result_sum(sig.result) {
                    sum.arms[0]
                } else { sig.result };
                let Some(owner) = self.layouts.declared_name(result) else { return Ok(None) };
                result_name = owner;
                &result_name
            }
            _ => return Ok(None),
        };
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
        let answer = if first == 0 || body.len() <= 8 {
            // A match binder owns its continuation. It is queried only once.
            search.block(self, rest)?
        } else {
            let uses = index.get_or_insert_with(|| Box::new(Uses::index(body)));
            let indices = uses.related(&name, body.len() - rest.len());
            search.statements(self, indices.into_iter().map(|i| &body[i]))?
        };
        Ok(answer.or(search.fallback))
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

fn alias(e: &a::Expr) -> Option<&str> {
    use a::Expression as E;
    let inner = match &e.kind { E::Unary("&" | "&mut" | "move", x) => x.as_ref(), _ => e };
    if let E::Name(n) = &inner.kind { Some(n) } else { None }
}

impl<'a> Constraints<'a> {
    fn block(&mut self, checker: &mut Checker<'_>, body: &'a [a::Statement]) -> Result<Option<Ty>> {
        self.statements(checker, body.iter())
    }

    fn statements(&mut self, checker: &mut Checker<'_>, body: impl Iterator<Item = &'a a::Statement>) -> Result<Option<Ty>> {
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
            if let Some(e) = value {
                let expected = match stmt {
                    S::Bind { ty: Some(ty), .. } =>
                        checker.layouts.ty_in(ty, checker.definition, &checker.generics).ok(),
                    S::Return(..) => Some(checker.result),
                    S::Assign { target, .. } => checker.hint(target),
                    _ => None,
                };
                if let Some(ty) = self.expr(checker, e, expected)? { return Ok(Some(ty)); }
            }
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
                    if let Some(end) = end && let Some(ty) = self.expr(checker, end, None)? { return Ok(Some(ty)); }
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

    fn refers_to_binding(&self, mut name: &'a str) -> bool {
        if name == self.name { return true; }
        for &(local, _, init) in self.locals.iter().rev() {
            if local != name { continue; }
            let Some(prior) = init.and_then(alias) else { return false; };
            if prior == self.name { return true; }
            name = prior;
        }
        false
    }

    // A consumer can determine the result of a method through a local,
    // e.g. let v = xs.index(i) followed by show_u8(v). Follow aliases
    // only toward earlier bindings. An annotation already supplied its
    // own constraint when the declaration was visited.
    fn result_use(&mut self, checker: &mut Checker<'_>, mut name: &'a str, expected: Ty) -> Result<Option<Ty>> {
        use a::Expression as E;
        for i in (0..self.locals.len()).rev() {
            let (local, ty, init) = self.locals[i];
            if name != local { continue; }
            let (None, Some(value)) = (ty, init) else { break };
            match &value.kind {
                E::Name(n) => name = n,
                E::Unary("move", x) if matches!(x.kind, E::Name(_)) => name = alias(value).unwrap(),
                E::Call(callee, args) => {
                    let E::Field(receiver, method) = &callee.kind else { break };
                    let E::Name(receiver) = &receiver.kind else { break };
                    let later = self.locals.split_off(i);
                    let answer = if self.refers_to_binding(receiver) {
                        self.method(checker, method, args, Some(expected))
                    } else { Ok(None) };
                    self.locals.extend(later);
                    return answer;
                }
                _ => break,
            }
        }
        Ok(None)
    }

    fn expr(&mut self, checker: &mut Checker<'_>, e: &'a a::Expr, expected: Option<Ty>) -> Result<Option<Ty>> {
        use a::Expression as E;
        match &e.kind {
            E::Name(n) if self.refers_to_binding(n) => {
                return Ok(expected.filter(|t| checker.layouts.declared_name(*t).as_deref() == Some(self.owner)));
            }
            E::Name(n) if let Some(ty) = expected => return self.result_use(checker, n, ty),
            E::Unary("move", inner) => return self.expr(checker, inner, expected),
            E::Call(callee, args) => {
                if let E::Field(receiver, method) = &callee.kind
                    && matches!(&receiver.kind, E::Name(n) if self.refers_to_binding(n))
                    && let Some(ty) = self.method(checker, method, args, expected)? { return Ok(Some(ty)); }
                // The open value can be a method argument. Use the
                // already checked receiver to instantiate the parameter
                // types without taking a second loan of the receiver.
                if let E::Field(receiver, method) = &callee.kind
                    && let E::Name(name) = &receiver.kind
                    && !self.locals.iter().any(|(n, ..)| *n == name)
                    && args.iter().any(|arg| alias(arg).is_some_and(|n| self.refers_to_binding(n)))
                    && let Some(known) = checker.hint(receiver)
                    && let Some(ty) = self.method_argument(checker, known, method, args)? {
                    return Ok(Some(ty));
                }
                if let E::Name(function) = &callee.kind
                    && !checker.scope.contains_key(function)
                    && !self.locals.iter().any(|(n, ..)| *n == function)
                    && let Some(sig) = checker.signatures.get(&checker.function_named(function))
                    && args.len() == sig.params.len() {
                    for (index, arg) in args.iter().enumerate() {
                        let arg = match &arg.kind { E::Unary("&" | "&mut" | "move", x) => x, _ => arg };
                        if !matches!(&arg.kind, E::Name(n) if self.refers_to_binding(n)) { continue; }
                        let Some(ty) = self.solve(checker, sig, args, 0, index, expected)? else { continue };
                        return Ok(Some(ty));
                    }
                    // Pass known positions inward once. A result constraint
                    // can determine the input of an intervening generic call.
                    let mut solved = vec![None; sig.generics.len()];
                    if let Some(t) = expected
                        && checker.layouts.unify(sig.result, t, sig.definition, &mut solved).is_err() {
                        solved.fill(None);
                    }
                    for (arg, param) in args.iter().zip(&sig.params) {
                        if matches!(&arg.kind, E::Name(n) if self.refers_to_binding(n)) { continue; }
                        let inner = checker.layouts.partial(*param, sig.definition, &solved)?;
                        if let Some(ty) = self.expr(checker, arg, inner)? { return Ok(Some(ty)); }
                    }
                    return Ok(None);
                }
                if let Some(ty) = self.expr(checker, callee, None)? { return Ok(Some(ty)); }
                for arg in args {
                    if let Some(ty) = self.expr(checker, arg, None)? { return Ok(Some(ty)); }
                }
            }
            E::Field(x, _) | E::Unary(_, x) | E::Labelled(_, x) | E::Try(x) => return self.expr(checker, x, None),
            E::Binary(_, x, y) | E::Index(x, y) => {
                if let Some(ty) = self.expr(checker, x, None)? { return Ok(Some(ty)); }
                return self.expr(checker, y, None);
            }
            E::Conditional(c, yes, no) => {
                if let Some(ty) = self.expr(checker, c, Some(Ty::Bool))? { return Ok(Some(ty)); }
                for x in [yes, no] {
                    if let Some(ty) = self.expr(checker, x, expected)? { return Ok(Some(ty)); }
                }
            }
            E::Array(items) => for x in items {
                if let Some(ty) = self.expr(checker, x, None)? { return Ok(Some(ty)); }
            },
            E::Record(fields) => for (_, x) in fields {
                if let Some(ty) = self.expr(checker, x, None)? { return Ok(Some(ty)); }
            },
            E::Repeat(x, _) | E::Inject(_, Some(x)) => return self.expr(checker, x, None),
            _ => {}
        }
        Ok(None)
    }

    fn method_argument(&self, checker: &mut Checker<'_>, known: Ty, method: &str, args: &'a [a::Expr]) -> Result<Option<Ty>> {
        let referent = |ty: Ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other };
        let actual = referent(known);
        let Some(owner) = checker.layouts.nominal(actual) else { return Ok(None) };
        let mut candidates = checker.signatures.implementations(owner, method);
        let Some((_, sig)) = candidates.next() else { return Ok(None) };
        if candidates.next().is_some() || sig.params.len() != args.len() + 1 { return Ok(None); }
        drop(candidates);
        let mut solved = vec![None; sig.generics.len()];
        if checker.layouts.unify(referent(sig.params[0]), actual, sig.definition, &mut solved).is_err() {
            return Ok(None);
        }
        for (arg, &param) in args.iter().zip(&sig.params[1..]) {
            if alias(arg).is_some_and(|n| self.refers_to_binding(n))
                && let Some(ty) = checker.layouts.partial(param, sig.definition, &solved)?
                && checker.layouts.declared_name(referent(ty)).as_deref() == Some(self.owner) {
                return Ok(Some(referent(ty)));
            }
        }
        Ok(None)
    }

    fn method(&mut self, checker: &mut Checker<'_>, method: &str, args: &[a::Expr], expected: Option<Ty>) -> Result<Option<Ty>> {
        let key = crate::compiler::methods::name(self.owner, method);
        let Some(sig) = checker.signatures.get(&key) else { return Ok(None) };
        if (args.is_empty() && expected.is_none()) || args.len() + 1 != sig.params.len() { return Ok(None); }
        self.solve(checker, sig, args, 1, 0, expected)
    }

    // Closure declarations are lifted before type checking. Read the
    // declared result without running the body or evaluating captures.
    fn closure_result(&self, checker: &mut Checker<'_>, arg: &a::Expr) -> Option<Ty> {
        use a::Expression as E;
        let E::Call(callee, args) = &arg.kind else { return None };
        let receiver = match &callee.kind {
            E::Field(receiver, method) if matches!(method.as_str(), "call" | "call_once") => receiver,
            E::Name(_) => callee,
            _ => return None,
        };
        let E::Name(name) = &receiver.kind else { return None };
        let initial = self.locals.iter().rev().find(|(n,..)| *n == name)?.2?;
        let E::Call(record, _) = &initial.kind else { return None };
        let E::Name(record) = &record.kind else { return None };
        if !record.starts_with("Closure#") { return None; }
        for kind in ["WitchyFn", "WitchyOnce"] {
            let head = format!("{kind}{}", args.len());
            if let [implementation] = checker.impls.own(&head, record) {
                let unknown = vec![None; implementation.parameters.len()];
                return checker.layouts.partial(*implementation.arguments.last()?,
                    crate::compiler::impls::IMPL, &unknown).ok().flatten();
            }
        }
        None
    }

    // Infer just the slot used by this binding. Other arguments of the
    // helper can remain unresolved until the ordered check of the call.
    fn solve(&mut self, checker: &mut Checker<'_>, sig: &Signature, args: &[a::Expr],
             offset: usize, slot: usize, expected: Option<Ty>) -> Result<Option<Ty>> {
        let mut solved = vec![None; sig.generics.len()];
        if let Some(ty) = expected && checker.layouts.unify(sig.result, ty, sig.definition, &mut solved).is_err() {
            return Ok(None);
        }
        let mut defaulted = false;
        for (index, arg) in args.iter().enumerate() {
            if index + offset == slot { continue; }
            let pattern = &sig.params[index + offset];
            let context = checker.layouts.partial(*pattern, sig.definition, &solved)?;
            let local = match &arg.kind {
                a::Expression::Name(n) => self.locals.iter().rev().find(|(name, ..)| *name == n),
                _ => None,
            };
            let mut visits = 0;
            if context.is_none() && matches!(arg.kind, a::Expression::Integer(_)) { defaulted = true; }
            let hint = match local {
                Some((_, Some(annotation), _)) => checker.layouts.ty_in(annotation, checker.definition, &checker.generics).ok(),
                Some((_, None, Some(initial))) => match initial.kind {
                    a::Expression::Integer(_) => Some(Ty::U64),
                    a::Expression::Bool(_) => Some(Ty::Bool),
                    a::Expression::Float(_) => Some(Ty::F64),
                    _ => None,
                },
                Some(_) => None,
                None if checker.opening.is_none() && checker.fresh_for.is_none() =>
                    self.closure_result(checker, arg).or_else(|| checker.infer_hint(arg, context, 0, &mut visits).ok().flatten()),
                None => None,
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
        let Some(receiver) = checker.layouts.partial(sig.params[slot], sig.definition, &solved)? else { return Ok(None) };
        let ty = match receiver { Ty::Borrow { pointee, .. } => pointee.ty(), other => other };
        if offset == 0 && checker.layouts.declared_name(ty).as_deref() != Some(self.owner) { return Ok(None); }
        if defaulted { self.fallback.get_or_insert(ty); return Ok(None); }
        Ok(Some(ty))
    }
}
