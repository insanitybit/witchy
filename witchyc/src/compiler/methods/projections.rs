//! One declaration's equations. Missing equations leave rigid parameters
//! intact. Only a written equality can replace a projection by another type.
use super::{a, refuse, refused, BTreeMap, BTreeSet, Diagnostic};
use std::ops::Range;

#[derive(Clone)]
struct Choice {
    head: a::Type,
    value: a::Type,
    bound: bool,
}

#[derive(Default, Clone)]
pub(super) struct Written {
    pub(super) defaults: BTreeMap<String, (Vec<String>, Vec<a::Type>)>,
    choices: BTreeMap<String, Vec<Choice>>,
    // Self.Item inside an implementation is determined by that implementation.
    local: BTreeMap<String, a::Type>,
}

#[derive(Default)]
struct Expansion<'a> {
    active: Vec<&'a a::Type>,
    visits: usize,
}

impl Written {
    pub(super) fn add(&mut self, path: String, head: a::Type, value: a::Type, bound: bool) {
        self.choices.entry(path).or_default().push(Choice { head, value, bound });
    }

    pub(super) fn bind(&mut self, path: String, value: a::Type) {
        self.local.insert(path, value);
    }

    fn is_empty(&self) -> bool { self.local.is_empty() && self.choices.is_empty() && self.defaults.is_empty() }

    pub(super) fn read(&self, ty: &mut a::Type, at: &Range<usize>) -> Result<(), Diagnostic> {
        self.normalize(ty, at, &mut Expansion::default())
    }

    fn expand<'a>(&'a self, value: &'a a::Type, at: &Range<usize>, state: &mut Expansion<'a>) -> Result<a::Type, Diagnostic> {
        if state.active.iter().any(|v| std::ptr::eq(*v, value)) {
            return Err(refused(at, format!("cyclic associated type binding through `{}`", value.render())));
        }
        if state.active.len() >= 64 { return Err(refuse(at, "associated type binding depth exceeds 64")); }
        state.active.push(value);
        let mut result = value.clone();
        self.normalize(&mut result, at, state)?;
        state.active.pop();
        Ok(result)
    }

    fn normalize<'a>(&'a self, ty: &mut a::Type, at: &Range<usize>, state: &mut Expansion<'a>) -> Result<(), Diagnostic> {
        state.visits += 1;
        if state.visits > 4096 { return Err(refuse(at, "associated type expansion exceeds 4096 type terms")); }
        match ty {
            a::Type::Named(name, args) if name.starts_with("#as:") && args.len() > 2 => {
                // An applied family chooses its head after normalizing
                // all the type arguments in the surrounding scope.
                for arg in args { self.normalize(arg, at, state)?; }
            }
            a::Type::Named(name, args) if name.starts_with("#as:") => {
                let [a::Type::Named(receiver, inputs), head] = args.as_mut_slice() else {
                    return Err(refuse(at, "a qualified associated type needs a type parameter"));
                };
                if !inputs.is_empty() { return Err(refuse(at, "a qualified associated type needs a type parameter")); }
                let path = format!("{receiver}.{}", &name[4..]);
                self.normalize(head, at, state)?;
                let mut found = None;
                for choice in self.choices.get(&path).into_iter().flatten() {
                    let candidate = self.expand(&choice.head, at, state)?;
                    if candidate == *head && found.replace(choice).is_some() {
                        return Err(refused(at, format!("several bounds give `{}`", ty.render())));
                    }
                }
                let Some(choice) = found else { return Err(refused(at, format!("no bound gives `{}` here", ty.render()))); };
                *ty = if choice.bound { self.expand(&choice.value, at, state)? } else { choice.value.clone() };
            }
            a::Type::Named(name, args) if !args.is_empty() && name.contains('.') && self.local.contains_key(name) => {
                if let a::Type::Named(alias, slots) = &self.local[name] && alias.starts_with("#Opaque") {
                    let n = slots.iter().take_while(|a| matches!(a, a::Type::Lifetime(_))).count();
                    if args.len() != n || !args.iter().all(|a| matches!(a, a::Type::Lifetime(_))) {
                        return Err(refuse(at, "wrong lifetime arguments for opaque associated type"));
                    }
                    args.extend_from_slice(&slots[n..]);
                    name.clone_from(alias);
                } else {
                    for arg in args.iter_mut() { self.normalize(arg, at, state)?; }
                    let equation = &self.local[name];
                    if matches!(equation, a::Type::Named(marker, _) if marker == "#Family") {
                        let a::Type::Named(_, parts) = self.expand(equation, at, state)? else { unreachable!() };
                        *ty = super::families::instantiate(&parts, args)
                            .ok_or_else(|| refuse(at, "wrong arguments for the selected associated family"))?;
                    }
                }
            }
            a::Type::Named(name, args) if args.is_empty() && name.contains('.') => {
                let mut path = String::new();
                let mut parts = name.split('.').peekable();
                while let Some(part) = parts.next() {
                    if !path.is_empty() { path.push('.'); }
                    path.push_str(part);
                    let value = if let Some(local) = self.local.get(&path) {
                        local
                    } else if let Some(choices) = self.choices.get(&path) {
                        let [choice] = choices.as_slice() else {
                            let receiver = path.rsplit_once('.').expect("projection").0;
                            if let Some(item) = part.strip_prefix("#extent#") {
                                let options = choices.iter().map(|c| format!("({receiver} as {}).{item}", c.head.render())).collect::<Vec<_>>();
                                return Err(refused(at, format!("ambiguous associated length: write {}", options.join(" or "))));
                            }
                            let alternatives = choices.iter().map(|c| format!("`({receiver} as {}).{part}`", c.head.render())).collect::<Vec<_>>();
                            return Err(refused(at, format!("`{path}` is the associated type of two of `{receiver}`'s bounds: bind it in the bound meant or write {}", alternatives.join(" or "))));
                        };
                        if !choice.bound { continue; }
                        &choice.value
                    } else { continue };
                    let result = self.expand(value, at, state)?;
                    if parts.peek().is_none() { *ty = result; return Ok(()); }
                    match result {
                        a::Type::Named(next, arguments) if arguments.is_empty() => path = next,
                        _ => return Err(refused(at, format!("no associated bound for `{path}` here"))),
                    }
                }
                *name = path;
            }
            a::Type::Named(name, args) => {
                for arg in args.iter_mut() { self.normalize(arg, at, state)?; }
                if let Some((names, defaults)) = self.defaults.get(name) {
                    let written = args.len();
                    super::defaults::complete(names, defaults, args, None, at)?;
                    let first = defaults.len() - (args.len() - written);
                    for (source, value) in defaults[first..].iter().zip(&mut args[written..]) {
                        if state.active.iter().any(|prior| std::ptr::eq(*prior, source)) {
                            return Err(refused(at, format!("cyclic type argument default for `{name}`")));
                        }
                        if state.active.len() >= 32 { return Err(refuse(at, "type argument default depth exceeds 32")); }
                        state.active.push(source);
                        self.normalize(value, at, state)?;
                        state.active.pop();
                    }
                }
            }
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) => self.normalize(inner, at, state)?,
            a::Type::Array { element, .. } => self.normalize(element, at, state)?,
            a::Type::Record(fields) => for (_, field) in fields { self.normalize(field, at, state)?; },
            a::Type::Union(variants) => for (_, held) in variants { if let Some(held) = held { self.normalize(held, at, state)?; } },
            a::Type::Unit | a::Type::Lifetime(_) => {}
        }
        Ok(())
    }

    /// Every type a function writes: its parameters, its result, and its body's annotations.
    pub(super) fn function(&self, f: &mut a::Function) -> Result<(), Diagnostic> {
        if self.is_empty() { return Ok(()); }
        let at = f.span.clone();
        for (ty, _) in &mut f.predicates { self.read(ty, &at)?; }
        for (_, ty) in &mut f.parameters { self.read(ty, &at)?; }
        self.read(&mut f.result, &at)?;
        if self.choices.keys().any(|key| key.contains(".#extent#")) {
            repetitions(&mut f.body, &mut |ty| self.read(ty, &at))?;
        }
        annotations(&mut f.body, &mut |ty| self.read(ty, &at))
    }
}

pub(super) fn repetitions(
    body: &mut [a::Statement],
    read: &mut dyn FnMut(&mut a::Type) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    for statement in body {
        let mut status = Ok(());
        statement.visit_exprs_mut(&mut |expr| {
            if status.is_ok()
                && let a::Expression::Repeat(_, a::Count::Open(ty)) = &mut expr.kind
            {
                status = read(ty);
            }
            status.is_err()
        });
        status?;
    }
    Ok(())
}

pub(super) fn annotations(
    body: &mut [a::Statement],
    read: &mut dyn FnMut(&mut a::Type) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    for statement in body {
        match statement {
            a::Statement::Bind { ty, .. } | a::Statement::OpenFields { ty, .. } => if let Some(ty) = ty { read(ty)?; },
            a::Statement::Guard { ty, failure, .. } => { if let Some(ty) = ty { read(ty)?; } annotations(&mut failure.body, read)?; }
            a::Statement::Using { ty, body, .. } => { if let Some(ty) = ty { read(ty)?; } annotations(body, read)?; }
            a::Statement::Choose { ty, inner, .. } => { if let Some(ty) = ty { read(ty)?; } annotations(std::slice::from_mut(&mut **inner), read)?; }
            a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Block(body) => annotations(body, read)?,
            a::Statement::If { yes, no, .. } => { annotations(yes, read)?; annotations(no, read)?; }
            a::Statement::Match { arms, .. } => for arm in arms { annotations(&mut arm.body, read)?; },
            _ => {}
        }
    }
    Ok(())
}

fn prefixes(paths: &mut BTreeSet<String>, mut path: &str) {
    while let Some((parent, _)) = path.rsplit_once('.') {
        if !paths.insert(path.to_owned()) { break; }
        path = parent;
    }
}

// A bounded application inherits the paths used by its representation.
// Compute these once, before replacing bounds with private slots. Source
// order cannot determine whether an enclosing type sees a nested path.
pub(super) fn data_paths(data: &[a::DataBounds], declarations: &[a::Declaration])
    -> Vec<Option<BTreeSet<String>>> {
    struct Fields<'a> {
        data: &'a [a::DataBounds],
        declarations: &'a [a::Declaration],
        state: Vec<bool>,
        paths: Vec<Option<BTreeSet<String>>>,
    }

    impl Fields<'_> {
        fn read(&mut self, i: usize, depth: usize) -> Option<()> {
            if self.state[i] { return self.paths[i].as_ref().map(|_| ()); }
            self.state[i] = true;
            let d = &self.data[i];
            if depth > 64 || !d.type_defaults.is_empty() || !d.predicates.is_empty() { return None; }
            let mut paths = BTreeSet::new();
            let declarations = self.declarations;
            let data = self.data;
            let mut read = |ty: &a::Type| demand_with(&mut paths, ty, data,
                &mut |j, args, paths| {
                    self.read(j, depth + 1)?;
                    for used in self.paths[j].as_ref()? { transfer(paths, &data[j], args, used)?; }
                    Some(())
                });
            for item in declarations {
                match item {
                    a::Declaration::Record { name, fields, conditions, invariants, .. } if *name == d.name => {
                        if !conditions.is_empty() || !invariants.is_empty() { return None; }
                        for (_, ty) in fields { read(ty)?; }
                    }
                    a::Declaration::Sum { name, variants, .. } if *name == d.name =>
                        for (_, ty) in variants { if let Some(ty) = ty { read(ty)?; } },
                    a::Declaration::Alias { name, ty, .. } if *name == d.name => read(ty)?,
                    _ => continue,
                }
                header(&mut paths, &d.parameters, &d.bounds, data)?;
                self.paths[i] = Some(paths);
                return Some(());
            }
            None
        }
    }

    let mut fields = Fields { data, declarations, state: vec![false; data.len()], paths: vec![None; data.len()] };
    for i in 0..data.len() { fields.read(i, 0); }
    fields.paths
}

fn transfer(paths: &mut BTreeSet<String>, decl: &a::DataBounds, args: &[a::Type], used: &str) -> Option<()> {
    if used.contains('#') { return None; }
    let (root, rest) = used.split_once('.')?;
    let index = decl.parameters[..decl.arity].iter().position(|n| n == root)?;
    let a::Type::Named(arg, children) = args.get(index)? else { return None };
    if !children.is_empty() { return None; }
    prefixes(paths, &format!("{arg}.{rest}"));
    Some(())
}

fn demand_with(paths: &mut BTreeSet<String>, t: &a::Type, data: &[a::DataBounds],
    nested: &mut dyn FnMut(usize, &[a::Type], &mut BTreeSet<String>) -> Option<()>) -> Option<()> {
    match t {
        a::Type::Unit | a::Type::Lifetime(_) => {}
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner)
            | a::Type::Array { element: inner, .. } => demand_with(paths, inner, data, nested)?,
        a::Type::Named(name, args) if name.starts_with("#as:") => {
            let [receiver, head] = args.as_slice() else { return None };
            prefixes(paths, &format!("{}.{}", named(receiver)?, &name[4..]));
            demand_with(paths, head, data, nested)?;
        }
        a::Type::Named(name, args) if !name.contains('#') => {
            prefixes(paths, name);
            if args.is_empty() { return Some(()); }
            if name.contains('.') { return None; }
            if let Some(i) = data.iter().position(|d| d.name == *name) {
                if args.len() != data[i].arity { return None; }
                nested(i, args, paths)?;
            }
            for arg in args { demand_with(paths, arg, data, nested)?; }
        }
        a::Type::Record(fields) => for (_, t) in fields { demand_with(paths, t, data, nested)?; },
        a::Type::Union(tags) => for (_, t) in tags {
            if let Some(t) = t { demand_with(paths, t, data, nested)?; }
        }
        _ => return None,
    }
    Some(())
}

fn demand(paths: &mut BTreeSet<String>, t: &a::Type, data: &[a::DataBounds]) -> Option<()> {
    demand_with(paths, t, data, &mut |i, args, paths| {
        let decl = &data[i];
        // An equation is a premise with no new parameter. Count
        // projections directly instead of assuming one slot per item.
        for projection in &decl.projections {
            let root = decl.parameters.get(projection.parameter as usize)?;
            let path = format!("{root}.{}", projection.name);
            transfer(paths, decl, args, &path)?;
        }
        Some(())
    })
}

// Where-clause receivers and either side of an equation are direct
// demands, including when they appear nowhere in the value signature.
fn header(paths: &mut Paths, names: &[String], bounds: &[Vec<String>], data: &[a::DataBounds]) -> Option<()> {
    let mut aliases = Vec::new();
    for (root, list) in names.iter().zip(bounds) {
        for bound in list {
            if let Some(rest) = bound.strip_prefix('.') {
                if let Some((item, traits)) = rest.split_once(": ") {
                    if item.contains('<') || traits.contains('<') { return None; }
                    prefixes(paths, &format!("{root}.{item}"));
                } else {
                    let (item, rhs) = rest.split_once(" = ")?;
                    let path = format!("{root}.{item}");
                    prefixes(paths, &path);
                    let ty = crate::parser::parse_type(rhs).ok()?;
                    demand(paths, &ty, data)?;
                    if let Some(name) = named(&ty) { aliases.push((path, name.to_owned())); }
                }
            } else if bound.contains('<') {
                let (_, args, equations) = crate::parser::parse_bound(bound).ok()?;
                for t in args { demand(paths, &t, data)?; }
                for (item, ty) in equations {
                    let path = format!("{root}.{item}");
                    prefixes(paths, &path);
                    demand(paths, &ty, data)?;
                    if let Some(name) = named(&ty) { aliases.push((path, name.to_owned())); }
                }
            }
        }
    }
    if aliases.is_empty() { return Some(()); }
    // Under A.Item = B.Item a demand for A.Item.Key needs the slot
    // on B.Item. Revisit only newly reached names. Cycles
    // and conflicts are diagnosed by the ordinary equation checker.
    let mut pending: Vec<_> = paths.iter().cloned().collect();
    while let Some(path) = pending.pop() {
        for (from, to) in &aliases {
            if let Some(tail) = path.strip_prefix(from).filter(|s| s.starts_with('.')) {
                if to.strip_prefix(from).is_some_and(|s| s.starts_with('.')) || paths.len() >= 4096 { return None; }
                let mapped = format!("{to}{tail}");
                if paths.insert(mapped.clone()) { pending.push(mapped); }
            }
        }
    }
    Some(())
}

// Summaries use paths relative to each function's own parameters. A
// caller transfers them along the argument it actually gives. Missing
// information (including recursive calls) keeps the full signature.
type Paths = BTreeSet<String>;

#[derive(Default, Clone)]
pub(super) struct Demand {
    pub paths: Option<Paths>,
    // A callee can use an application in its body even if the result
    // has an unrelated type. Transfer the application, never its slot.
    pub applications: Vec<a::Type>,
}

struct Clients<'a> {
    data: &'a [a::DataBounds],
    traits: &'a BTreeMap<String, super::Trait>,
    decls: &'a [a::Declaration],
    known: Vec<bool>,
    paths: Vec<Demand>,
}

impl<'a> Clients<'a> {
    fn visit(&mut self, index: usize, depth: usize) -> Option<()> {
        if self.known[index] { return self.paths[index].paths.as_ref().map(|_| ()); }
        self.known[index] = true;
        let a::Declaration::Function(f) = &self.decls[index] else { return None };
        if depth >= 48 { return None; }
        self.paths[index] = self.function(f, depth);
        self.paths[index].paths.as_ref().map(|_| ())
    }

    fn function(&mut self, f: &'a a::Function, depth: usize) -> Demand {
        let families = super::families::requested_by(&f.bounds, self.traits);
        let simple = !f.required && f.inherited == 0 && !f.name.contains(['.', '$']) && f.predicates.is_empty();
        if !simple && !families { return Demand::default(); }
        let mut uses = Uses { f, paths: Paths::new(), locals: Vec::new(), depth, clients: self,
            families, complete: simple, applications: Vec::new() };
        let complete = uses.collect().is_some() && uses.complete;
        Demand { paths: complete.then_some(uses.paths), applications: uses.applications }
    }
}

pub(super) fn functions(decls: &[a::Declaration], data: &[a::DataBounds], traits: &BTreeMap<String, super::Trait>) -> Vec<Demand> {
    let mut clients = Clients { data, traits, decls, known: vec![false; decls.len()], paths: vec![Demand::default(); decls.len()] };
    for (i, d) in decls.iter().enumerate() {
        if let a::Declaration::Function(f) = d && super::projects(&f.bounds, traits) {
            clients.visit(i, 0);
        }
    }
    clients.paths
}

pub(super) fn leaf_paths(f: &a::Function, data: &[a::DataBounds], traits: &BTreeMap<String, super::Trait>) -> Demand {
    Clients { data, traits, decls: &[], known: Vec::new(), paths: Vec::new() }.function(f, 0)
}

// Each local names its receiver path, if any. In particular, a value
// returned by d.table() carries D.Table through further calls.
struct Uses<'a, 'b> {
    f: &'a a::Function,
    locals: Vec<(&'a str, Option<String>, Option<a::Type>)>,
    paths: Paths,
    applications: Vec<a::Type>,
    families: bool,
    complete: bool,
    depth: usize,
    clients: &'b mut Clients<'a>,
}

fn named(mut t: &a::Type) -> Option<&str> {
    while let a::Type::Borrow { inner, .. } = t { t = inner; }
    match t { a::Type::Named(n, args) if args.is_empty() => Some(n), _ => None }
}

impl<'a> Uses<'a, '_> {
    fn collect(&mut self) -> Option<()> {
        let f = self.f;
        for ty in f.parameters.iter().map(|(_, t)| t).chain([&f.result]) {
            self.annotation(ty)?;
        }
        for e in &f.requires { self.value(e)?; }
        for post in &f.ensures {
            let a::PostconditionKind::Predicate(e) = &post.kind else { return None };
            self.value(e)?;
        }
        self.block(&f.body)?;
        header(&mut self.paths, &f.generics, &f.bounds, self.clients.data)
    }

    fn annotation(&mut self, ty: &a::Type) -> Option<()> {
        if demand(&mut self.paths, ty, self.clients.data).is_none() {
            if !self.families { return None; }
            self.complete = false;
        }
        if self.families { super::families::collect(&mut self.applications, ty); }
        Some(())
    }

    fn block(&mut self, body: &'a [a::Statement]) -> Option<()> {
        use a::Statement as S;
        let start = self.locals.len();
        for stmt in body {
            match stmt {
                S::Proof(steps) if steps.iter().all(|s| matches!(s, a::ProofStep::Auto)) => {}
                S::Return(None, _) | S::Break(_) | S::Continue(_) | S::Unreachable(_) => {}
                S::Return(Some(value), _) | S::Expr(value) | S::Assert(value) => { self.value(value)?; }
                S::Bind { name, ty, value, .. } => {
                    let mut path = self.value(value)?;
                    if let Some(ty) = ty {
                        self.annotation(ty)?;
                        path = named(ty).map(str::to_owned);
                    }
                    let actual = if self.families {
                        ty.clone().or_else(|| self.operand(value, &path))
                    } else { None };
                    self.locals.push((name, path, actual));
                }
                S::If { condition, yes, no, .. } => {
                    self.value(condition)?;
                    self.block(yes)?;
                    self.block(no)?;
                }
                S::Block(body) => self.block(body)?,
                S::While { condition, body, invariants, .. } if invariants.is_empty() => {
                    self.value(condition)?;
                    self.block(body)?;
                }
                S::Assign { target, value, .. } => { self.value(target)?; self.value(value)?; }
                S::Match { value, arms, .. } if self.families => {
                    self.complete = false;
                    self.value(value)?;
                    for arm in arms {
                        let start = self.locals.len();
                        self.locals.extend(arm.binding.iter().chain(&arm.open).map(|n| (n.as_str(), None, None)));
                        self.block(&arm.body)?;
                        self.locals.truncate(start);
                    }
                }
                _ if self.families => self.complete = false,
                _ => return None,
            }
        }
        self.locals.truncate(start);
        Some(())
    }

    // Outer None means resolution needs more information. Inner None
    // means the expression makes no further receiver path available.
    fn value(&mut self, e: &'a a::Expr) -> Option<Option<String>> {
        let resolved = self.expression(e);
        if self.families && resolved.is_none() {
            self.complete = false;
            return Some(None);
        }
        resolved
    }

    fn expression(&mut self, e: &'a a::Expr) -> Option<Option<String>> {
        use a::Expression as E;
        match &e.kind {
            E::Name(n) => {
                if let Some((_, path, _)) = self.locals.iter().rev().find(|(l, ..)| *l == n) {
                    return Some(path.clone());
                }
                Some(self.f.parameters.iter().find(|(p, _)| p == n).and_then(|(_, t)| named(t)).map(str::to_owned))
            }
            E::Field(x, item) => {
                if let E::Name(root) = &x.kind
                    && self.f.generics.contains(root)
                    && !self.f.parameters.iter().any(|(n, _)| n == root)
                {
                    // A contract can be the only use of a scalar.
                    // Select its kind and bound when resolving the clause.
                    let key = item.rsplit('#').next()?;
                    self.paths.insert(format!("{root}.#extent#{key}"));
                    self.paths.insert(format!("{root}.#flag#{key}"));
                }
                self.value(x)?;
                Some(self.field_path(e))
            }
            E::Binary(_, x, y) => {
                for operand in [x.as_ref(), y.as_ref()] {
                    if let Some(path) = self.value(operand)? {
                        let root = path.split('.').next()?;
                        if self.f.generics.iter().any(|n| n == root) { return None; }
                    }
                }
                Some(None)
            }
            E::Labelled(_, x) | E::Unary("move" | "&" | "&mut" | "*", x) => self.value(x),
            E::Bool(_) | E::Integer(_) | E::Unit | E::Float(_) => Some(None),
            E::Call(callee, args) => match &callee.kind {
                E::Field(x, method) => {
                    let path = self.value(x)?;
                    let mut given = Vec::new();
                    for arg in args {
                        let found = self.value(arg)?;
                        if self.families { given.push(self.operand(arg, &found)); }
                    }
                    self.method(path?, method, args.len(), &given)
                }
                E::Name(function) => self.call(function, args),
                _ => None,
            },
            E::Conditional(c, a, b) => {
                self.value(c)?;
                let path = self.value(a)?;
                (path == self.value(b)?).then_some(path)
            }
            _ => None,
        }
    }

    // A receiver path follows through references. A type argument
    // preserves the actual type, including the reference itself.
    fn operand(&self, e: &a::Expr, path: &Option<String>) -> Option<a::Type> {
        use a::{Expression as E, Type as T};
        match &e.kind {
            E::Name(n) => {
                if let Some((_, _, ty)) = self.locals.iter().rev().find(|(k, ..)| *k == n) {
                    return ty.clone();
                }
                if let Some((_, ty)) = self.f.parameters.iter().find(|(k, _)| k == n) {
                    return Some(ty.clone());
                }
            }
            E::Labelled(_, inner) | E::Unary("move", inner) => return self.operand(inner, path),
            E::Unary("&" | "&mut", inner) => {
                let mutable = matches!(&e.kind, E::Unary("&mut", _));
                return Some(T::borrow(mutable, self.operand(inner, path)?));
            }
            E::Bool(_) => return Some(T::Named("Bool".into(), vec![])),
            E::Integer(_) => return Some(T::Named("U64".into(), vec![])),
            _ => {}
        }
        Some(T::Named(path.clone()?, Vec::new()))
    }

    // Follow stored fields through named applications in the caller's
    // scope. Use each record's own formals when descending a layer.
    fn field_path(&self, mut e: &a::Expr) -> Option<String> {
        let mut fields = Vec::new();
        while let a::Expression::Field(base, field) = &e.kind {
            fields.push(field);
            e = base;
        }
        let a::Expression::Name(name) = &e.kind else { return None };
        if self.locals.iter().any(|(n, ..)| *n == name) { return None; }
        let mut ty = self.f.parameters.iter().find(|(n, _)| n == name)?.1.clone();
        for field in fields.into_iter().rev() {
            while let a::Type::Borrow { inner, .. } = ty { ty = *inner; }
            let a::Type::Named(owner, args) = ty else { return None };
            let (formal, value) = self.clients.decls.iter().find_map(|d| {
                let a::Declaration::Record { name, fields, generics, .. } = d else { return None };
                if name != &owner { return None; }
                Some((generics, &fields.iter().find(|(n, _)| n == field)?.1))
            })?;
            let given = args.into_iter().filter(|t| !matches!(t, a::Type::Lifetime(_)));
            let names = formal.iter().cloned().zip(given).collect();
            ty = super::for_type(value, &names);
        }
        named(&ty).map(str::to_owned)
    }

    fn method(&mut self, mut path: String, written: &str, args: usize, given: &[Option<a::Type>]) -> Option<Option<String>> {
        let method = super::bound_name(written);
        let mut parts = path.split('.');
        let root = parts.next()?;
        let initial = &self.f.bounds[self.f.generics.iter().position(|n| n == root)?];
        let mut bounds = initial;
        let traits = self.clients.traits;
        for part in parts {
            let mut items = bounds.iter().filter_map(|b| traits.get(b)?.outputs.iter().find(|o| o.name == part));
            bounds = &items.next()?.bounds;
            if items.next().is_some() { return None; }
        }
        let extra = initial.iter().filter_map(|clause| clause.split_once(": "))
            .filter(|(key, _)| path.strip_prefix(root) == Some(*key))
            .flat_map(|(_, value)| value.split(crate::parser::WHERE_BETWEEN));
        let mut matches = bounds.iter().map(String::as_str).chain(extra).filter_map(|b| {
            let decl = traits.get(super::bound_name(b))?;
            Some((b, decl, decl.methods.iter().find(|m| m.name == method)?))
        });
        let (bound, decl, sig) = matches.next()?;
        if matches.next().is_some() || sig.parameters.len() != args + 1 { return None; }
        // A default can be overridden. Its application still needs the
        // family named by the trait signature, even when the remaining
        // caller analysis must fall back to complete projections.
        if self.families && decl.outputs.iter().any(|o| !o.parameters.is_empty()) {
            let mut map = super::families::arguments(sig, written, 1, given)?;
            map.insert("Self".into(), a::Type::Named(path.clone(), vec![]));
            if !decl.generics.is_empty() {
                let (_, inputs, _) = crate::parser::parse_bound(bound).ok()?;
                if inputs.len() != decl.generics.len() { return None; }
                map.extend(decl.generics.iter().cloned().zip(inputs));
            }
            for ty in sig.parameters.iter().map(|(_, t)| t).chain([&sig.result]) {
                super::families::collect(&mut self.applications, &super::for_type(ty, &map));
            }
        }
        if !decl.generics.is_empty() || !sig.generics.is_empty() || decl.defaults.iter().any(|n| n == method) { return None; }
        // The lifted method takes its trait's immediate output slots.
        // Only an actual use of an output demands the next level.
        for item in &decl.outputs {
            if !item.parameters.is_empty() || !item.lifetimes.is_empty() { return None; }
            self.paths.insert(format!("{path}.{}", item.name));
        }
        let result = named(&sig.result);
        if result == Some("Self") { return Some(Some(path)); }
        let Some(next) = result.and_then(|r| r.strip_prefix("Self.")) else { return Some(None) };
        path.push('.');
        path.push_str(next);
        prefixes(&mut self.paths, &path);
        Some(Some(path))
    }

    fn call(&mut self, written: &str, args: &'a [a::Expr]) -> Option<Option<String>> {
        let name = super::bound_name(written);
        let mut actual = Vec::new();
        if self.families {
            for arg in args { actual.push(self.value(arg)?); }
        }
        let mut choices = self.clients.decls.iter().enumerate().filter_map(|(i, d)| match d {
            a::Declaration::Function(f) if f.name == name => Some((i, f)),
            _ => None,
        });
        let (i, f) = choices.next()?;
        if choices.next().is_some() || args.len() != f.parameters.len() { return None; }
        let mut given = Vec::new();
        for (index, (arg, (_, ty))) in args.iter().zip(&f.parameters).enumerate() {
            let path = if self.families { actual[index].clone() } else { self.value(arg)? };
            if let Some(formal) = named(ty) && f.generics.iter().any(|n| n == formal)
                && let Some(path) = path { given.push((formal, path)); }
        }
        let apply = |path: &str| -> Option<String> {
            let (root, tail) = path.split_once('.').unwrap_or((path, ""));
            let (_, base) = given.iter().find(|(n, _)| *n == root)?;
            Some(if tail.is_empty() { base.clone() } else { format!("{base}.{tail}") })
        };
        if super::projects(&f.bounds, self.clients.traits) {
            let operands = args.iter().zip(&actual).map(|(arg, path)| self.operand(arg, path)).collect::<Vec<_>>();
            let visited = self.clients.visit(i, self.depth + 1);
            let needs = &self.clients.paths[i];
            if self.families && !needs.applications.is_empty()
                && let Some(map) = super::families::arguments(f, written, 0, &operands) {
                for ty in &needs.applications {
                    super::families::collect(&mut self.applications, &super::for_type(ty, &map));
                }
            }
            visited?;
            for p in needs.paths.as_ref()? { prefixes(&mut self.paths, &apply(p)?); }
        }
        Some(named(&f.result).and_then(apply))
    }
}
