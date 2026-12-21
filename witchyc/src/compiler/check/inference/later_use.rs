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
            if let a::Statement::Bind { name, ty: None, .. } = statement
                && !uses.dependencies[index].is_empty() {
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
    pub(in crate::compiler::check) fn later_use(&mut self, name: &str, value: &a::Expr, arm: &a::MatchArm) -> Result<Option<Ty>> {
        self.later_binding(name, value, &arm.body, 0, &mut None, Some(&arm.variant))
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

    // Bare integers default to U64 only after their determining uses.
    // Do this before elaboration: replaying a successful call would take
    // its loans and consume its arguments twice. Explicit calls still
    // include their type arguments in the callee name here.
    pub(in crate::compiler::check) fn number_binding(&mut self, name: &str, value: &a::Expr,
        body: &[a::Statement], first: usize, index: &mut Option<Box<Uses>>) -> Result<Option<Ty>> {
        use a::Expression as E;
        fn number(e: &a::Expr) -> bool {
            match &e.kind {
                E::Integer(_) => true,
                E::Unary("&", x) => matches!(x.kind, E::Integer(_)),
                E::Call(_, args) => args.iter().any(number),
                _ => false,
            }
        }
        match &value.kind {
            E::Integer(_) => {}
            E::Array(items) if items.iter().any(number) => {}
            E::Repeat(item, _) if number(item) => {}
            E::Call(callee, args) if args.iter().any(number) => {
                let Some((sig, skip)) = self.producer(callee, args.len()) else { return Ok(None) };
                if !args.iter().zip(&sig.params[skip..]).any(|(x, p)| number(x) &&
                    matches!(if let Ty::Borrow { pointee, .. } = p { pointee.ty() } else { *p },
                        Ty::Param { owner, index } if owner == sig.definition && index as usize >= sig.inherited))
                    || !self.layouts.names_parameter(sig.result, sig.definition, sig.generics.len()) {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
        if self.opening.is_some() || self.fresh_for.is_some() { return Ok(None); }
        self.later_binding(name, value, body, first, index, None)
    }

    pub(in crate::compiler::check) fn later_binding(&mut self, name: &str, value: &a::Expr,
        body: &[a::Statement], first: usize, index: &mut Option<Box<Uses>>, variant: Option<&str>) -> Result<Option<Ty>> {
        let rest = &body[first..];
        // `Vec.with_capacity(...)?` is the value the later call is made on.
        let call = match &value.kind { a::Expression::Try(inner) => inner.as_ref(), _ => value };
        use a::Expression as E;
        let (callee, count) = match &call.kind {
            E::Call(callee, args) => (callee.as_ref(), args.len()),
            E::Integer(_) | E::Array(_) | E::Repeat(..) | E::Inject(..) => (call, 0),
            _ if self.constructor(call).is_some() => (call, 0),
            _ => return Ok(None),
        };
        let result_name;
        let target = if let Some((sum, variant)) = self.constructor(callee) {
            Target::Variant(sum, variant)
        } else if let E::Name(name) = &callee.kind && !self.scope.contains_key(name) && self.layouts.has_record(name) {
            Target::Named(name)
        } else if matches!(&callee.kind, E::Name(n) if matches!(n.as_str(), "Ok" | "Err")) {
            Target::Result
        } else if matches!(callee.kind, E::Integer(_)) {
            Target::Number
        } else if matches!(callee.kind, E::Inject(..)) {
            Target::Anonymous
        } else if matches!(callee.kind, E::Array(_) | E::Repeat(..)) {
            Target::Array
        } else if let Some((sig, _)) = self.producer(callee, count) {
            // A match binder denotes one payload. In particular `?` has
            // already become a match by the time this query is made.
            let result = if let Some(tag) = variant {
                let Some(sum) = self.layouts.sum(sig.result) else { return Ok(None) };
                let Some(i) = sum.names.iter().position(|n| n == tag) else { return Ok(None) };
                sum.arms[i]
            } else if matches!(value.kind, E::Try(_)) && let Some(sum) = self.layouts.result_sum(sig.result) {
                sum.arms[0]
            } else { sig.result };
            result_name = self.layouts.declared_name(result);
            match result_name.as_deref() {
                Some(owner) => Target::Named(owner),
                None if self.layouts.result_sum(result).is_some() => Target::Result,
                None => Target::Parameter,
            }
        } else if let E::Field(owner, _) = &callee.kind
            && let E::Name(type_name) = &owner.kind && !self.scope.contains_key(type_name) {
            Target::Named(type_name)
        } else { return Ok(None) };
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
        let mut search = Constraints {
            name: &name, target, locals: Vec::new(), fallback: None,
            producer: call, fields: Vec::new(),
            visible: 0, scheduled: Default::default(), pending: Vec::new(),
        };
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

#[derive(Clone, Copy)]
enum Target<'a> {
    Named(&'a str),
    Variant(Option<&'a str>, &'a str),
    Result,
    Parameter,
    Number,
    Anonymous,
    Array,
}

impl Target<'_> {
    fn accepts(self, checker: &Checker<'_>, ty: Ty) -> bool {
        match self {
            Self::Named(owner) => checker.layouts.declared_name(ty).as_deref() == Some(owner),
            Self::Variant(written, key) => checker.layouts.declared_name(ty)
                .is_some_and(|owner| written.is_none_or(|n| n == owner) && checker.layouts.variant_of(&owner, key)),
            Self::Result => checker.layouts.result_sum(ty).is_some(),
            Self::Parameter => true,
            Self::Number => matches!(ty, Ty::Unsigned(_) | Ty::I64),
            Self::Anonymous => checker.layouts.sum(ty).is_some_and(|s| s.anonymous),
            Self::Array => checker.layouts.get(ty).is_some_and(|r| matches!(r.kind, Kind::Array(..))),
        }
    }
}

/// A local's annotation or initializer is visible only after the binding and
/// within its block. Keep this environment separate from checked locals. In
/// particular, looking ahead must never move a value or take a loan.
struct Constraints<'a> {
    name: &'a str,
    target: Target<'a>,
    producer: &'a a::Expr,
    fields: Vec<Option<Ty>>,
    visible: usize,
    pending: Vec<(usize, Ty)>,
    scheduled: std::collections::HashSet<(usize, Ty)>,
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
                self.visible = self.locals.len();
                if let Some(ty) = self.expr(checker, e, expected)? { return Ok(Some(ty)); }
                // Only earlier initializers can contribute. Give each
                // one precisely the scope it had when it was written.
                while let Some((index, expected)) = self.pending.pop() {
                    self.visible = index;
                    let initial = self.locals[index].2.expect("scheduled initializer");
                    if let Some(ty) = self.expr(checker, initial, Some(expected))? { return Ok(Some(ty)); }
                }
                self.visible = self.locals.len();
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
        for &(local, _, init) in self.locals[..self.visible].iter().rev() {
            if local != name { continue; }
            let Some(prior) = init.and_then(alias) else { return false; };
            if prior == self.name { return true; }
            name = prior;
        }
        false
    }

    // A consumer may determine the result of a call even through
    // intervening local bindings. Schedule the producing expression
    // once per expected type. Source nodes stay put during this walk.
    fn result_use(&mut self, name: &str, expected: Ty) {
        let Some(i) = self.locals[..self.visible].iter().rposition(|(n, ..)| *n == name) else { return };
        if let (_, None, Some(value)) = self.locals[i]
            && self.scheduled.insert((std::ptr::from_ref(value).addr(), expected)) {
            self.pending.push((i, expected));
        }
    }

    // A field use constrains the declared field pattern. Accumulate
    // independent positions (e.g. Pair<A, B>), leaving construction,
    // visibility and loan checks to normal elaboration.
    fn field(&mut self, checker: &mut Checker<'_>, field: &str, ty: Ty) -> Result<Option<Ty>> {
        let Target::Named(owner) = self.target else { return Ok(None) };
        let Some(names) = checker.layouts.record_field_names(owner) else { return Ok(None) };
        let Some(slot) = names.iter().position(|name| name == field) else { return Ok(None) };
        if self.fields.is_empty() {
            self.fields.resize(names.len(), None);
            if let a::Expression::Call(callee, args) = &self.producer.kind
                && matches!(&callee.kind, a::Expression::Name(n) if n == owner) {
                for (pos, arg) in args.iter().enumerate() {
                    let (place, value) = match &arg.kind {
                        a::Expression::Labelled(name, arg) => (names.iter().position(|n| n == name), arg.as_ref()),
                        _ => (Some(pos), arg),
                    };
                    if let Some(i) = place && let Some(item) = self.fields.get_mut(i) {
                        *item = checker.hint(value);
                    }
                }
            }
        }
        self.fields[slot] = Some(ty);
        checker.layouts.constructed_from(owner, &self.fields, &[])
    }

    fn expr(&mut self, checker: &mut Checker<'_>, e: &'a a::Expr, expected: Option<Ty>) -> Result<Option<Ty>> {
        use a::Expression as E;
        match &e.kind {
            E::Name(n) if n == self.name => {
                return Ok(expected.filter(|t| self.target.accepts(checker, *t)));
            }
            E::Name(n) if let Some(ty) = expected => self.result_use(n, ty),
            E::Unary("&" | "&mut", inner) if let Some(Ty::Borrow { pointee, .. }) = expected =>
                return self.expr(checker, inner, Some(pointee.ty())),
            E::Unary("move", inner) => return self.expr(checker, inner, expected),
            E::Call(callee, args) => {
                if let E::Field(receiver, method) = &callee.kind && method == "to_u64"
                    && let E::Name(owner) = &receiver.kind && !checker.scope.contains_key(owner)
                    && let Some(width) = checker.layouts.unsigned(owner) && let [arg] = args.as_slice() {
                    return self.expr(checker, arg, Some(Ty::Unsigned(width)));
                }
                if let E::Field(receiver, method) = &callee.kind
                    && matches!(&receiver.kind, E::Name(n) if self.refers_to_binding(n))
                    && let Some(ty) = self.method(checker, method, args, expected)? { return Ok(Some(ty)); }
                // The open value can be a method argument. Use the
                // already checked receiver to instantiate the parameter
                // types without taking a second loan of the receiver.
                if let E::Field(receiver, method) = &callee.kind
                    && let E::Name(name) = &receiver.kind
                    && !self.locals[..self.visible].iter().any(|(n, ..)| *n == name)
                    && args.iter().any(|arg| alias(arg).is_some_and(|n| self.refers_to_binding(n)))
                    && let Some(known) = checker.hint(receiver)
                    && let Some(ty) = self.method_argument(checker, known, method, args)? {
                    return Ok(Some(ty));
                }
                if let Some(context) = expected {
                    if let E::Name(name) = &callee.kind && checker.layouts.record_name(context) == Some(name) {
                        for (index, arg) in args.iter().enumerate() {
                            let field = checker.layouts.get(context).and_then(|r| r.fields.get(index)).map(|f| f.ty);
                            if let Some(ty) = self.expr(checker, arg, field)? { return Ok(Some(ty)); }
                        }
                        return Ok(None);
                    }
                    if let [arg] = args.as_slice() {
                        let payload = if let Some(named) = checker.constructor(callee) {
                            checker.built(named, Some(context)).ok().and_then(|(ty, tag)|
                                checker.layouts.sum(ty)?.arms.get(tag as usize).copied())
                        } else if let E::Name(name) = &callee.kind && matches!(name.as_str(), "Ok" | "Err") {
                            checker.layouts.result_sum(context).map(|s| s.arms[usize::from(name == "Err")])
                        } else { None };
                        if let Some(ty) = payload { return self.expr(checker, arg, Some(ty)); }
                    }
                }
                if let E::Name(function) = &callee.kind
                    && !checker.scope.contains_key(function)
                    && !self.locals[..self.visible].iter().any(|(n, ..)| *n == function)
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
            E::Labelled(_, x) => return self.expr(checker, x, expected),
            E::Field(x, field) if let Some(ty) = expected
                && matches!(&x.kind, E::Name(n) if self.refers_to_binding(n)) =>
                return self.field(checker, field, ty),
            E::Field(x, _) | E::Unary(_, x) | E::Try(x) => return self.expr(checker, x, None),
            E::Binary(op, x, y) => {
                // Propagate only the built-in scalar case. A trait
                // operator can have unrelated input and output types.
                let numeric = |t: &Ty| matches!(t, Ty::Unsigned(_) | Ty::I64);
                let common = expected.filter(numeric).filter(|_| matches!(*op, "+" | "-" | "*" | "/" | "%"));
                let left = common.or_else(|| checker.hint(y).filter(numeric));
                if let Some(ty) = self.expr(checker, x, left)? { return Ok(Some(ty)); }
                let right = common.or_else(|| checker.hint(x).filter(numeric));
                return self.expr(checker, y, right);
            }
            E::Index(x, y) => {
                if let Some(element) = expected && matches!(self.target, Target::Array)
                    && matches!(&x.kind, E::Name(n) if self.refers_to_binding(n)) {
                    let array = match &self.producer.kind {
                        E::Array(items) => checker.layouts.array(element, items.len() as u64)?,
                        E::Repeat(_, count) => {
                            let n = checker.layouts.repetition(count, checker.definition, checker.generics)?;
                            checker.layouts.array_by(element, n)?
                        }
                        _ => return Ok(None),
                    };
                    return Ok(Some(array));
                }
                if let Some(ty) = self.expr(checker, x, None)? { return Ok(Some(ty)); }
                return self.expr(checker, y, Some(Ty::U64));
            }
            E::Conditional(c, yes, no) => {
                if let Some(ty) = self.expr(checker, c, Some(Ty::Bool))? { return Ok(Some(ty)); }
                for x in [yes, no] {
                    if let Some(ty) = self.expr(checker, x, expected)? { return Ok(Some(ty)); }
                }
            }
            E::Array(_) | E::Repeat(_, _) => {
                let element = expected.and_then(|ty| match checker.layouts.get(ty)?.kind {
                    Kind::Array(t, _) => Some(t), _ => None,
                });
                let items = match &e.kind {
                    E::Array(items) => items.as_slice(),
                    E::Repeat(x, _) => std::slice::from_ref(x.as_ref()),
                    _ => unreachable!(),
                };
                for item in items {
                    if let Some(ty) = self.expr(checker, item, element)? { return Ok(Some(ty)); }
                }
            }
            E::Record(fields) => for (name, x) in fields {
                let field = expected.and_then(|ty| checker.layouts.get(ty)?.fields.iter().find(|f| f.name == *name).map(|f| f.ty));
                if let Some(ty) = self.expr(checker, x, field)? { return Ok(Some(ty)); }
            },
            E::Inject(tag, Some(x)) => {
                let payload = expected.and_then(|ty| checker.layouts.sum(ty)).and_then(|s|
                    s.names.iter().position(|n| n == tag).map(|i| s.arms[i]));
                return self.expr(checker, x, payload);
            }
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
                && self.target.accepts(checker, referent(ty)) {
                return Ok(Some(referent(ty)));
            }
        }
        Ok(None)
    }

    fn method(&mut self, checker: &mut Checker<'_>, method: &str, args: &[a::Expr], expected: Option<Ty>) -> Result<Option<Ty>> {
        let owner = match self.target {
            Target::Named(name) | Target::Variant(Some(name), _) => name,
            _ => return Ok(None),
        };
        let key = crate::compiler::methods::name(owner, method);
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
        let initial = self.locals[..self.visible].iter().rev().find(|(n,..)| *n == name)?.2?;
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
                a::Expression::Name(n) => self.locals[..self.visible].iter().rev().find(|(name, ..)| *name == n),
                _ => None,
            };
            let mut visits = 0;
            if context.is_none() && matches!(arg.kind, a::Expression::Integer(_)) { defaulted = true; }
            let hint = match local {
                Some((_, Some(annotation), _)) => checker.layouts.ty_in(annotation, checker.definition, &checker.generics).ok(),
                Some((_, None, Some(initial))) => match initial.kind {
                    a::Expression::Integer(_) => {
                        if context.is_none() { defaulted = true; }
                        context.or(Some(Ty::U64))
                    }
                    a::Expression::Bool(_) => Some(Ty::Bool),
                    a::Expression::Float(_) => Some(Ty::F64),
                    _ => None,
                },
                Some(_) => None,
                None if checker.opening.is_none() && checker.fresh_for.is_none() && checker.held.is_none()
                    && !arg.any(&|e| matches!(&e.kind, a::Expression::Name(n) if n == crate::parser::OPENING)) =>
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
        if offset == 0 && !self.target.accepts(checker, ty) { return Ok(None); }
        if defaulted { self.fallback.get_or_insert(ty); return Ok(None); }
        Ok(Some(ty))
    }
}
