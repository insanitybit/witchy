use super::diagnostics::distance;
use super::*;

impl Checker<'_> {
    /// `T.method(args)` where `T` is one of this function's type parameters: a method without a
    /// receiver of a trait `T` is bound by (`F.from(code)` with `F: From<U64>`). The call
    /// written as the trait's own function, whose `Self` is `T`. None: not such a call.
    pub(super) fn static_call(&mut self, expr: &a::Expr) -> Result<Option<a::Expr>> {
        let a::Expression::Call(callee, args) = &expr.kind else { return Ok(None) };
        let a::Expression::Field(receiver, method) = &callee.kind else { return Ok(None) };
        let a::Expression::Name(owner) = &receiver.kind else { return Ok(None) };
        // A local of the name, or a file imported under it, comes first.
        if self.scope.contains_key(owner) || self.imports.iter().any(|(from, name, _)| *from == self.module && name == owner) { return Ok(None); }
        let Some(index) = self.generics.iter().position(|g| g == owner) else {
            if let Some((prefix, item)) = method.rsplit_once("#const#")
                && let Some(head) = prefix.strip_prefix("#from#") {
                let (function, this) = self.constant_target(owner, head, item, &callee.span)?;
                return Ok(Some(self.static_target(expr, callee, args, function, head, this)));
            }
            return Ok(None);
        };
        let (qualified, method) = match method.strip_prefix("#from#").and_then(|s|s.rsplit_once("#const#")) {
            Some((trait_name, _)) => (Some(trait_name), &method[6+trait_name.len()..]),
            None => (None, method.as_str()),
        };
        let constant = method.strip_prefix("#const#");
        let mut found = Vec::new();
        for bound in &self.bounds[index] {
            let name = crate::compiler::methods::bound_name(bound);
            let function = crate::compiler::methods::name(name, method);
            if !self.signatures.contains_key(&function) { continue; }
            // A zero-operand constant cannot recover the trait inputs from
            // the call. Retain the chosen head, even for equal result types.
            let head = if constant.is_some() && bound.contains('<') {
                let (name, inputs, _) = crate::parser::parse_bound(bound)?;
                a::Type::Named(name, inputs).render()
            } else { name.to_string() };
            if let Some(wanted) = qualified && head != wanted
                && (name != crate::compiler::methods::bound_name(wanted)
                    || self.bound_arguments(&head, self.definition, self.generics, None)?
                        != self.bound_arguments(wanted, self.definition, self.generics, None)?) {
                continue;
            }
            let candidate = (function, head);
            if !found.contains(&candidate) { found.push(candidate); }
        }
        let (function, head) = match found.as_slice() {
            [] if let Some(item) = constant => {
                let source = qualified.map_or_else(|| owner.clone(), |h| format!("({owner} as {h})"));
                return Err(Diagnostic::new("W0401", callee.span.clone(),
                    format!("no bound supplies the associated constant `{source}.{item}`")));
            }
            [] => return Err(Diagnostic::new("W0401", callee.span.clone(), format!("no trait `{owner}` is bound by has a method `{method}`: `{owner}.{method}(...)` calls a method without a receiver of one of the type parameter's bounds"))),
            [only] => only.clone(),
            _ if constant.is_some() => {
                let item = constant.unwrap();
                let alternatives = found.iter().map(|(_,of)|format!("({owner} as {of}).{item}")).collect::<Vec<_>>().join(" or ");
                return Err(Diagnostic::new("W0401",callee.span.clone(),format!("ambiguous associated constant: write {alternatives}")));
            }
            _ => return Err(Diagnostic::new("W0401", callee.span.clone(), "two traits this type parameter is bound by have a method of this name")),
        };
        if self.signatures[&function].names.first().is_some_and(|first| first == "self") {
            return Err(Diagnostic::new("W0401", callee.span.clone(), format!("`{method}` takes a receiver: call it on a value of the type, `value.{method}(...)`; `{owner}.{method}(...)` calls a method that has none")));
        }
        let this = Ty::Param { owner: self.definition, index: index as u32 };
        Ok(Some(self.static_target(expr, callee, args, function, &head, this)))
    }

    pub(super) fn constant_target(&mut self, owner: &str, head: &str, item: &str,
        at: &std::ops::Range<usize>) -> Result<(String, Ty)> {
        let name = crate::compiler::methods::bound_name(head);
        let source = crate::parser::parse_type(owner)?;
        if let a::Type::Named(root, _) = &source {
            self.visible(root, at)?;
        }
        self.visible(name, at)?;
        let function = crate::compiler::methods::name(name, &format!("#const#{item}"));
        if !self.signatures.contains_key(&function) {
            return Err(Diagnostic::new("W0401", at.clone(),
                format!("no associated constant `{item}` declared by `{head}`")));
        }
        let this = self.layouts.ty_in(&source, self.definition, self.generics)?;
        Ok((function, this))
    }

    // Keep the full application through the ordinary call checker. It
    // checks the selected receiver and inputs against the trait premises.
    fn static_target(&mut self, expr: &a::Expr, callee: &a::Expr, args: &[a::Expr],
        function: String, head: &str, this: Ty) -> a::Expr {
        self.static_selves.insert((expr.span.start, expr.span.end), (function.clone(), this));
        let selected = match head.split_once('<') {
            Some((_, inputs)) => format!("{function}<{inputs}"),
            None => function,
        };
        let callee = a::Expr { kind: a::Expression::Name(selected), span: callee.span.clone() };
        a::Expr { kind: a::Expression::Call(Box::new(callee), args.to_vec()), span: expr.span.clone() }
    }

    /// A zero-operand read has the same caller-side output slot in
    /// a size comparison and in a contract. Require the callee and
    /// receiver to match the checked site before using its answer.
    pub(super) fn selected_scalar(&self, call: &InstanceCall) -> Option<Ty> {
        let (function, this) = self.static_selves.get(&(call.at.0 as usize, call.at.1 as usize))?;
        self.scalar_slot(function, *this, call)
    }

    pub(super) fn scalar_slot(&self, function: &str, this: Ty, call: &InstanceCall) -> Option<Ty> {
        let (head, item) = function.split_once(".#const#")?;
        let sig = self.signatures.get(function)?;
        if call.definition != sig.definition || call.substitutions.first() != Some(&this) || !call.args.is_empty() {
            return None;
        }
        let kind = if call.result == Ty::Bool { "Bool" } else if call.result == Ty::U64 { "U64" } else { return None };
        let root = Ty::Param { owner: sig.definition, index: 0 };
        // A trait signature starts with Self and its input parameters.
        // A premise about the same item at other inputs has another slot.
        let output = sig.projections.iter().find(|p| p.receiver == root && p.trait_name == head
            && p.arguments.iter().enumerate().all(|(i, t)|
                *t == Ty::Param { owner: sig.definition, index: i as u32 + 1 })
            && crate::compiler::methods::scalar(&p.name) == Some((item, kind)))?;
        match output.ty {
            Ty::Param { owner, index } if owner == sig.definition => call.substitutions.get(index as usize).copied(),
            ty if self.layouts.constant(ty).is_some_and(|v| v.closed()) => Some(ty),
            _ => None,
        }
    }

    /// Both lookahead and the ordered check read the same type and
    /// constant arguments, including an inferred array length.
    pub(super) fn applied_name<'a>(&mut self, written: &'a str) -> Result<Option<(&'a str, Vec<Ty>)>> {
        if !written.ends_with('>') { return Ok(None); }
        let Some((base, list)) = written.split_once('<') else { return Ok(None) };
        let types = self.bound_arguments(&format!("X<{list}"), self.definition, self.generics, None)?;
        Ok(Some((base, types)))
    }
    /// Return the call with the type arguments removed from the
    /// spelling of the callee, alongside its base name and arguments.
    pub(super) fn typed_call(&mut self, expr: &a::Expr) -> Result<Option<(a::Expr, String, Vec<Ty>)>> {
        let a::Expression::Call(callee, args) = &expr.kind else { return Ok(None) };
        let (a::Expression::Name(written) | a::Expression::Field(_, written)) = &callee.kind else { return Ok(None) };
        let Some((base, types)) = self.applied_name(written)? else { return Ok(None) };
        let kind = match &callee.kind { a::Expression::Field(receiver, _) => a::Expression::Field(receiver.clone(), base.to_string()), _ => a::Expression::Name(base.to_string()) };
        let call = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind, span: callee.span.clone() }), args.clone()), span: expr.span.clone() };
        Ok(Some((call, base.to_string(), types)))
    }
    /// An explicitly sized record constructor settles the same nominal
    /// application as a type annotation. Fields still go through the
    /// ordinary constructor, with all visibility and ownership checks.
    pub(super) fn sized_constructor(&mut self, call: &a::Expr, name: &str, args: &[Ty],
        expected: Option<Ty>, depth: usize, visits: &mut usize) -> Result<Option<Ty>> {
        if !matches!(&call.kind, a::Expression::Call(c, _) if matches!(c.kind, a::Expression::Name(_)))
            || self.scope.contains_key(name) { return Ok(None); }
        let Some(parameters) = self.layouts.record_parameters(name) else { return Ok(None); };
        let count = parameters.len();
        if self.layouts.data_scalar(name, count - 1).is_none() { return Ok(None); }
        if args.len() == count { return self.layouts.record_applied(name, args).map(Some); }
        let Some(first) = count.checked_sub(args.len()).filter(|&i| i > 0
            && self.layouts.data_scalar(name, i - 1).is_none()
            && self.layouts.data_scalar(name, i).is_some()) else {
            return Err(error("a sized constructor supplies its const arguments and optionally all its type arguments"));
        };
        if let Some(t) = expected.filter(|&t| self.layouts.record_name(t) == Some(name)) {
            let mut given = self.layouts.arguments(t);
            given.truncate(first);
            given.extend_from_slice(args);
            return self.layouts.record_applied(name, &given).map(Some);
        }
        let a::Expression::Call(_, items) = &call.kind else { unreachable!() };
        let mut fields = Vec::with_capacity(items.len());
        for item in items { fields.push(self.infer_hint(item, None, depth + 1, visits)?); }
        let mut given = vec![None; first];
        given.extend(args.iter().copied().map(Some));
        let constructed = self.layouts.constructed_from(name, &fields, &given)?;
        constructed.map(Some).ok_or_else(|| error("the constructor's fields do not determine its type arguments"))
    }

    /// The type arguments written at the call of `name` at `at`, which that function now takes.
    pub(super) fn written_types(&mut self, name: &str, at: &std::ops::Range<usize>) -> Option<Vec<Ty>> {
        let (called, types, taken) = self.type_arguments.get_mut(&(at.start, at.end))?;
        let last = name.rsplit('.').next().unwrap_or(name);
        // A generated wrapper calls the default by its entire name.
        // A conditional helper is selected by its public method name.
        if name != called && last.split(['#', '@']).next() != Some(called.as_str()) {
            let (owner, method) = name.rsplit_once('#')?;
            if method != called || !self.defaults.get(method)?.iter().any(|t| t == owner) { return None; }
        }
        *taken = true;
        Some(types.clone())
    }
    /// Checks or reads `call`, which `typed_call` gave, with its type arguments noted for it.
    pub(super) fn with_types<T>(&mut self, at: &std::ops::Range<usize>, name: String, types: Vec<Ty>, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<(T, bool)> {
        let key = (at.start, at.end);
        let before = self.type_arguments.insert(key, (name, types, false));
        let done = work(self);
        let taken = self.type_arguments.remove(&key).is_some_and(|(_, _, taken)| taken);
        if let Some(before) = before { self.type_arguments.insert(key, before); }
        Ok((done?, taken))
    }
    /// `Self` for a call of the trait method `name` written at `at`, when it was written on a
    /// type parameter (`static_call`).
    pub(super) fn static_self(&self, name: &str, at: &std::ops::Range<usize>) -> Option<Ty> {
        self.static_selves.get(&(at.start, at.end)).filter(|(function, _)| function == name).map(|(_, this)| *this)
    }
    /// This function's own type parameter for each of a closure record's, where it has one of that name.
    pub(super) fn closure_arguments(&self, parameters: &[String]) -> Vec<Option<Ty>> {
        parameters.iter().map(|p| self.generics.iter().position(|g| g == p).map(|index| Ty::Param { owner: self.definition, index: index as u32 })).collect()
    }
    /// `closure_arguments` of the closure record `name`; nothing of any other record.
    pub(super) fn closure_given(&self, name: &str) -> Vec<Option<Ty>> {
        if !name.starts_with("Closure#") { return Vec::new(); }
        self.layouts.record_parameters(name).map(|p| self.closure_arguments(p)).unwrap_or_default()
    }
    /// The type of a closure made here whose record has type parameters: a closure written in a
    /// generic function is generic over the type parameters of that function it names
    /// (parser/closure.rs), under their own names, and where it is made each is this function's
    /// parameter of that name. None: not such a record.
    pub(super) fn closure_type(&mut self, name: &str) -> Result<Option<Ty>> {
        if !name.starts_with("Closure#") { return Ok(None); }
        // A callback argument is inspected before the call is checked.
        // Collect its visible bindings here, before its provisional
        // signature can conflict with the required callback result.
        if super::generators::collecting() { self.captured_types(name); }
        let Some(parameters) = self.layouts.record_parameters(name).map(<[String]>::to_vec) else { return Ok(None) };
        // One that stands for a captured type no source can write (parser/closure.rs, `Told`) is
        // settled by the value captured, unless this is inside a closure given it.
        let Some(arguments) = self.closure_arguments(&parameters).into_iter().collect::<Option<Vec<_>>>() else {
            if parameters.iter().all(|p| p.starts_with("#Captured") || self.generics.contains(p)) { return Ok(None); }
            return Err(error("a closure names a type parameter of the function it is written in"));
        };
        self.layouts.record_applied(name, &arguments).map(Some)
    }
    /// A variant written where a value is built: `Io`, or `Right.Io` naming its type. The
    /// type, if named, and the variant.
    pub(super) fn constructor<'e>(&self, expr: &'e a::Expr) -> Option<(Option<&'e str>, &'e str)> {
        match &expr.kind {
            a::Expression::Name(name) if self.layouts.has_variant(name) && !self.scope.contains_key(name) => Some((None, name)),
            a::Expression::Field(receiver, name) => match &receiver.kind {
                a::Expression::Name(sum) if !self.scope.contains_key(sum) && self.layouts.variant_of(sum, name) => Some((Some(sum), name)),
                _ => None,
            },
            _ => None,
        }
    }
    /// The sum and tag a constructor builds.
    pub(super) fn built(&self, (sum, name): (Option<&str>, &str), expected: Option<Ty>) -> Result<(Ty, u8)> {
        let built = match sum { Some(sum) => self.layouts.variant_in(sum, name, expected), None => self.layouts.variant(name, expected) }?;
        // A sum declared without `pub` is built only in its own file, as a private record is
        // (review: `Hush` of another file's private `Quietude` could be built).
        if let Some(owner) = self.layouts.nominal(built.0) && self.private.get(owner).is_some_and(|file| !self.may_reach(*file, Some(owner))) {
            return Err(error("this type or trait is private to the module that declares it; that module marks what it offers with `pub`"));
        }
        // A variant written by its name names its type: the type must be in this file's reach.
        // (`.Name`, read from the type a value already has, names nothing.)
        if let Some(owner) = self.layouts.nominal(built.0) && !name.starts_with('.') && let Err(refusal) = self.named_in_reach(owner, &(0..0)) { return Err(error(refusal.message)); }
        Ok(built)
    }
    /// The function a call by this name means here: this file's own private one, or the one
    /// every file shares.
    pub(super) fn function_named(&self, name: &str) -> String { self.function_named_from(name, self.module) }
    /// The function `name` means when written in `module`'s file.
    pub(super) fn function_named_from(&self, name: &str, module: u32) -> String {
        if name.contains('@') {
            // `name@file` written by the compiler for a function `file` declares with `pub`
            // (an operator's `sort_after`): the one key it has is its bare name.
            if !self.signatures.contains_key(name) && let Some((bare, file)) = name.split_once('@') && let Ok(file) = file.parse::<u32>()
                && self.signatures.get(bare).is_some_and(|sig| sig.module == file && sig.public) { return bare.to_string(); }
            return name.to_string();
        }
        // All module-qualified keys are indexed at header collection.
        // Image recording also needs the exact negative lookup.
        if self.signatures.recording() || self.others.contains_key(name) {
            let own = format!("{name}@{module}");
            if self.signatures.contains_key(&own) { return own; }
        }
        // A method, or a function the compiler wrote: found by its type, asked at the call.
        if name.contains(['.', '#']) || self.reach.language.contains(name) { return name.to_string(); }
        // The only function of this name in the program: this file's own, or one a file this
        // one imports declares (private, it is refused at the call as private). One in a file
        // this one does not import is not what the name means here: no such function.
        if let Some(sig) = self.signatures.get(name) {
            return if self.sees_from(module, sig.home) { name.to_string() } else { format!("{name}@") };
        }
        // Declared in several other files: unqualified, it means the public one of a file this
        // one imports, if only one is. Two need the file's name (`unknown_function`).
        let mut public = self.others(name).filter(|key| self.signatures[*key].public && self.sees_from(module, self.signatures[*key].home));
        match (public.next(), public.next()) { (Some(only), None) => only.clone(), _ => name.to_string() }
    }
    /// Whether code written in `module` sees the file `home`: its own file, or one it imports
    /// itself. Code a derive recipe wrote is its recipe's file's and is put in the deriving
    /// file, so it sees what either does.
    pub(super) fn sees_from(&self, module: u32, home: u32) -> bool {
        self.reach.sees(module, home) || (module == self.module && self.derived.as_ref().is_some_and(|d| self.reach.sees(d.module, home)))
    }
    /// Whether this file may call the method or use the impl declared in `home` for a value of
    /// the type (or through the trait) `owner`: by seeing the file, or because that file is
    /// where the type or trait is declared and is of this package or the standard library.
    pub(super) fn finds(&self, home: u32, owner: &str) -> bool {
        self.reach.finds(self.module, self.derived.as_ref().map(|d| d.module), home, owner)
    }
    /// A call of `name`, resolved to `sig`, that this file cannot make because it does not
    /// import the declaring file.
    pub(super) fn out_of_reach(&self, name: &str, sig: &Signature, span: &std::ops::Range<usize>) -> Option<Diagnostic> {
        if self.dropping || self.reach.language.contains(name) { return None; }
        // `#Trait.method`: a blanket impl's method (`impl<T> Trait for T`), found through the
        // trait whatever the value's type: in reach where the impl's file is, or where it is
        // written in the trait's own file of this package or the standard library (review of
        // the reach rule: another package's inner blanket method was called by any value).
        if let Some(rest) = name.strip_prefix('#') {
            let (owner, method) = rest.split_once('.')?;
            if self.reach.language.contains(owner) || self.finds(sig.home, owner) { return None; }
            let owner = owner.split('@').next().unwrap_or(owner);
            return Some(Diagnostic::new("W0401", span.clone(), format!("`{owner}.{method}` is declared in a file this one does not import (⟪at {}⟫): a file calls the methods its own imports offer; import that file here", sig.at)));
        }
        let message = match name.rsplit_once('.') {
            None => return None,
            Some((owner, _)) if self.finds(sig.home, owner) => return None,
            Some((owner, method)) => {
                let (owner, method) = (owner.split('@').next().unwrap_or(owner).trim_start_matches('#'), method);
                format!("`{owner}.{method}` is declared in a file this one does not import (⟪at {}⟫): a file calls the methods its own imports offer; import that file here{}", sig.at, standard_import(self.reach, sig.home, crate::compiler::files::module_declaring_method(owner, method)))
            }
        };
        Some(Diagnostic::new("W0401", span.clone(), message))
    }
    /// The functions of this name in files that each have one: `name@file`.
    pub(super) fn others<'b>(&'b self, name: &'b str) -> impl Iterator<Item = &'b String> + 'b {
        self.signatures.observe(name);
        self.others.get(name).into_iter().flatten()
    }
    /// Up to three methods of `owner` that this module may call and that are near `written`: a
    /// small edit distance, or one family of common names (closing, size, adding, reading).
    pub(super) fn near_methods(&self, owner: &str, written: &str) -> Vec<String> {
        const FAMILIES: [&[&str]; 5] = [&["close", "release", "discard", "free", "drop", "try_release"], &["len", "count", "size", "length", "byte_len"],
            &["push", "append", "add", "insert", "put", "push_mut", "push_text", "push_string"], &["get", "at", "index", "find", "lookup"],
            // Writing a number: `write_int` for `write_u64` (from a program that guessed the name).
            &["write_int", "write_number", "write_num", "write_i64", "write_u64", "print_int", "print_number", "write_f64"]];
        // The family of the word written, or of a family word it is a misspelling of (`lenght`).
        let family = FAMILIES.iter().find(|f| f.iter().any(|w| *w == written || distance(w, written) <= 2));
        // An empty owner: the free functions, whose keys have no `.` (one from another file is
        // `name@file`).
        let prefix = if owner.is_empty() { String::new() } else { format!("{owner}.") };
        let mut found: Vec<(usize, String)> = self.signatures.iter().filter_map(|(key, sig)| {
            let name = key.strip_prefix(&prefix)?;
            let name = if owner.is_empty() { name.split('@').next().unwrap_or(name) } else { name };
            if (!owner.is_empty() && name.contains('@')) || name.contains('.') || name.contains('#') || name == written { return None; }
            if !(sig.public || sig.module == self.module) { return None; }
            let d = distance(name, written);
            // A family word, or a longer name that begins with what was written (`equals_text`).
            let related = family.is_some_and(|f| f.contains(&name)) || (written.len() >= 3 && name.starts_with(written))
                // `from_u64` for `from`: the written name extends one the type has.
                || (name.len() >= 3 && written.starts_with(name) && written[name.len()..].starts_with('_'));
            (related || d <= 2.max(written.len() / 4)).then(|| (if related { 0 } else { d }, name.to_string()))
        }).collect();
        found.sort();
        found.dedup_by(|a, b| a.1 == b.1);
        found.into_iter().take(3).map(|(_, n)| n).collect()
    }
    /// Why no function of this name can be called here.
    pub(super) fn unknown_function(&self, name: &str, span: &std::ops::Range<usize>) -> Diagnostic {
        // Declared, and offered, by a file this one does not import.
        let elsewhere = self.signatures.get(name).filter(|sig| !name.contains(['.', '#', '@']) && !self.sees_from(self.module, sig.home))
            .or_else(|| { let mut found = self.others(name).map(|key| &self.signatures[key]).filter(|sig| sig.public && !self.sees_from(self.module, sig.home)); let first = found.next(); if found.next().is_none() && !self.others(name).any(|key| self.signatures[key].public && self.sees_from(self.module, self.signatures[key].home)) { first } else { None } });
        if let Some(sig) = elsewhere {
            let bare = name.split('@').next().unwrap_or(name);
            if sig.public && self.reach.standard(sig.home) && let Some(module) = crate::compiler::files::module_declaring_function(bare) {
                return Diagnostic::new("W0401", span.clone(), format!("unsupported or unknown function: `{bare}` is in the standard library's `{module}`: add `import {module}`"));
            }
            let text = if sig.public { format!("`{name}` is declared in a file this one does not import (⟪at {}⟫): a file sees its own declarations and what the files it imports itself offer with `pub`; import that file here", sig.at) }
                else { format!("`{name}` is private to the module that declares it; that module marks what it offers with `pub`") };
            return Diagnostic::new("W0401", span.clone(), text);
        }
        if self.others(name).filter(|key| self.signatures[*key].public).count() > 1 {
            return Diagnostic::new("W0401", span.clone(), format!("`{name}` is offered by more than one imported module: name the one meant, as `module.{name}`"));
        }
        if self.others(name).next().is_some() {
            return Diagnostic::new("W0401", span.clone(), format!("`{name}` is private to the module that declares it; that module marks what it offers with `pub`"));
        }
        // A standard library function the program has not imported (`sort(&mut v)` without `import sort`).
        let bare = name.split('@').next().unwrap_or(name);
        if let Some(module) = crate::compiler::files::module_declaring_function(bare) {
            return Diagnostic::new("W0401", span.clone(), format!("unsupported or unknown function: `{bare}` is in the standard library's `{module}`: add `import {module}`"));
        }
        let near = self.near_methods("", name);
        if !near.is_empty() {
            let listed = near.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ");
            return Diagnostic::new("W0401", span.clone(), format!("unsupported or unknown function: the nearest functions in reach are {listed}"));
        }
        let shown = name.split('@').next().unwrap_or(name);
        // `old(*x)` names a value on entry, which only a contract can speak of.
        if shown == "old" {
            return Diagnostic::new("W0401", span.clone(), "`old(...)` is the value on entry, and is written only in an `ensures` or a loop invariant; in the body, copy the value into a `let` before it changes");
        }
        Diagnostic::new("W0401", span.clone(), format!("unsupported or unknown function: no function, type or variant named `{shown}` is declared or imported here"))
    }
    /// A type or trait spelled in this file and declared without `pub` in another is refused.
    /// Whether this function may reach what is private to, or sealed in, the file `home` (the
    /// type `name`, if one). A function reaches its own file's. A method a derive recipe wrote
    /// (definition-site resolution) is the recipe file's, so it reaches that file's, except the
    /// type the derive's `For` stands for (the deriving user chose it: through it a user minted
    /// the recipe module's sealed type); and of the deriving file only the type it is derived for
    /// and the `For` type, as the deriving file's own code could (review rounds 1 and 2 of
    /// definition-site resolution: authority by token position missed field writes, `${...}`
    /// and a stale position; it is decided by the type).
    pub(super) fn may_reach(&self, home: u32, name: Option<&str>) -> bool {
        // A recipe applied in its own file: all of it is that file's code.
        let Some(derived) = self.derived.as_ref().filter(|d| d.module != self.module) else { return home == self.module };
        if home == derived.module { return name == Some(derived.target.as_str()) || (name.is_some() && name == self.for_outer.as_deref()); }
        home == self.module && !name.is_some_and(|n| self.for_reach.contains(n))
    }
    pub(super) fn sealed_reach(&self, ty: Ty) -> bool {
        self.layouts.sealed_in(ty).is_none_or(|module| self.may_reach(module, self.layouts.nominal(ty)))
    }
    pub(super) fn visible(&self, name: &str, span: &std::ops::Range<usize>) -> Result<()> {
        match self.private.get(name) {
            Some(home) if !self.may_reach(*home, Some(name)) => Err(Diagnostic::new("W0401", span.clone(), "this type or trait is private to the module that declares it; that module marks what it offers with `pub`")),
            _ => self.named_in_reach(name, span),
        }
    }
    /// A type, trait or variant's type named bare: declared here, or offered by a file this one imports.
    fn named_in_reach(&self, name: &str, span: &std::ops::Range<usize>) -> Result<()> {
        match self.reach.homes.get(name) {
            Some(&(home, at)) if !self.sees_from(self.module, home) && !self.reach.language.contains(name) && !name.contains('#') => { let bare = name.split('@').next().unwrap_or(name); Err(Diagnostic::new("W0401", span.clone(), format!(
                "`{bare}` is declared in a file this one does not import (⟪at {at}⟫): a file names its own types and those the files it imports itself offer with `pub`; import that file here{}", standard_import(self.reach, home, crate::compiler::files::module_declaring_type(bare))))) }
            _ => Ok(()),
        }
    }
}

impl Reach {
    pub(in crate::compiler) fn finds(&self, module: u32, derived: Option<u32>, home: u32, owner: &str) -> bool {
        if self.sees(module, home) || derived.is_some_and(|file| self.sees(file, home)) { return true; }
        let owner = owner.strip_prefix('#').unwrap_or(owner);
        // A closure is a value: calling it is using what one was handed, not naming a declaration.
        if owner.starts_with("Closure#") { return true; }
        let nears = |file: u32| self.near(file, home);
        if !(nears(module) || derived.is_some_and(nears)) { return false; }
        match self.homes.get(owner) {
            // Declared in the type's (or the trait's) own file.
            Some((declared, _)) if *declared == home => true,
            // A type no file declares (`U64`, `Result`, `Console`, the language's `Text`): its
            // methods and impls are where the near files write them.
            None => true,
            _ if self.language.contains(owner) => true,
            // A method of an impl of a trait for the type, written in the trait's own file.
            Some(_) => self.impls.iter().any(|((trait_name, target), places)| target == owner && places.iter().any(|(at, _)| *at == home)
                && self.homes.get(trait_name).is_some_and(|(declared, _)| *declared == home)),
        }
    }
}
