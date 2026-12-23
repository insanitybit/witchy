use super::*;

// Only active obligations participate in a cycle. Sibling requirements
// may share a witness and independent calls may substitute different types.
struct Obligation<'a> {
    universal: bool,
    receiver: Ty,
    name: &'a str,
    arguments: &'a [Ty],
    parent: Option<&'a Obligation<'a>>,
}

impl Checker<'_> {
    /// The name of this function's own type parameter bounded `Brand` or `Fresh` among a type's
    /// arguments (`H` in `Node<H>`), when there is one.
    pub(super) fn brand_parameter_in(&self, t: Ty) -> Option<String> {
        let mut pending = vec![t]; let mut seen = 0;
        while let Some(t) = pending.pop() {
            seen += 1; if seen > 64 { return None; }
            match t {
                Ty::Param { owner, index } if owner == self.definition && self.bounds.get(index as usize).is_some_and(|b| b.iter().any(|b| b == "Brand" || b == "Fresh")) => return self.generics.get(index as usize).cloned(),
                Ty::Borrow { pointee, .. } => pending.push(pointee.ty()),
                Ty::Aggregate(_) | Ty::Sum(_) => pending.extend(self.layouts.parameters_of(t)),
                _ => {}
            }
        }
        None
    }
    /// The brand of the opening at `at`: made once per opening, the same on every reading of it.
    /// Its origin, for messages, is the first name in the opened value (`roads` in
    /// `roads.nodes()`).
    pub(super) fn opening_brand(&mut self, at: &a::Expr, inner: &a::Expr) -> Ty {
        fn first_name(e: &a::Expr) -> Option<String> {
            match &e.kind {
                a::Expression::Name(n) => Some(n.clone()),
                a::Expression::Field(base, _) | a::Expression::Unary(_, base) => first_name(base),
                a::Expression::Call(callee, args) => first_name(callee).filter(|n| !n.contains('.') || args.is_empty()).or_else(|| args.iter().find_map(first_name)),
                _ => None,
            }
        }
        let origin = first_name(inner).unwrap_or_else(|| "this opening".to_string());
        self.layouts.brand_at((self.definition.0, at.span.start), origin)
    }
    /// Whether a reference that is still in use borrows this root.
    pub(super) fn kept(&self, root: u32) -> bool {
        self.holds.values().any(|held| held.loans.iter().any(|loan| self.overlaps(*loan, root))) || self.carried.iter().any(|loan| self.overlaps(*loan, root))
            || self.scope_kept.iter().any(|(holder, loan)| !self.flow.gone(*holder) && self.overlaps(*loan, root))
    }
    /// Whether a type implements a trait: by a bound on one of this function's own type
    /// parameters, or by an `impl Trait for Type` whose own bounds its type arguments meet.
    /// The type arguments a bound's text gives its trait (`K` in `Equivalent<K>`), read among the
    /// type parameters `names` of `owner`, then with `substitutions` put for them (none: as read).
    pub(super) fn bound_arguments(&mut self, bound: &str, owner: FunctionId, names: &[String], substitutions: Option<&[Ty]>) -> Result<Vec<Ty>> {
        if !bound.contains('<') { return Ok(Vec::new()); }
        let crate::ast::Type::Named(_, arguments) = crate::parser::parse_type(bound)? else { return Err(error("a bound names a trait")); };
        let mut out = Vec::with_capacity(arguments.len());
        for argument in &arguments {
            let ty = self.layouts.ty_in(argument, owner, names)?;
            out.push(match substitutions { Some(given) => self.layouts.substitute(ty, owner, given)?, None => ty });
        }
        Ok(out)
    }
    /// Whether `ty` implements the trait `name` with these type arguments: as this function's own
    /// parameter, by a bound that gives exactly these arguments; otherwise by an impl that does.
    pub(super) fn satisfies(&mut self, ty: Ty, name: &str, arguments: &[Ty]) -> Result<()> {
        self.establish(ty, name, arguments, None, false)
    }
    pub(super) fn require_premise(&mut self, premise: &super::Predicate, ty: Ty, arguments: &[Ty]) -> Result<()> {
        self.require_under(premise, ty, arguments, None)
    }

    fn require_under(&mut self, premise: &super::Predicate, ty: Ty, arguments: &[Ty], parent: Option<&Obligation<'_>>) -> Result<()> {
        if premise.name.starts_with("Witchy#Compare#") {
            return self.check_relation(&premise.name, ty, arguments);
        }
        if let Some(c) = self.layouts.constant(ty) {
            if !arguments.is_empty() || premise.name.strip_prefix("Witchy#Const") != Some(c.kind()) {
                return Err(error("a scalar argument cannot satisfy a value trait"));
            }
            if let Some(required) = &premise.interval {
                let (lo, hi) = c.range();
                if required.item != "VALUE" || lo < required.lo || hi > required.hi {
                    if required.item == "VALUE" && self.implies_range(ty, required.lo, required.hi) {
                        return Ok(());
                    }
                    let found = if lo == hi { lo.to_string() } else { format!("{lo}..={hi}") };
                    return Err(Diagnostic::new("W0402", 0..0, format!(
                        "const argument of kind `{}` expected {}..={}, found {found}", c.kind(), required.lo, required.hi)));
                }
            }
            return Ok(());
        }
        let universal = premise.universal || parent.is_some_and(|goal| goal.universal);
        self.establish(ty, &premise.name, arguments, parent, universal)?;
        let Some(required) = &premise.interval else { return Ok(()) };
        if self.predicates.iter().any(|p|p.receiver==ty && p.name==premise.name && p.arguments==arguments
            && (!universal || p.universal || !matches!(ty, Ty::Borrow { .. }))
            && p.interval.as_ref().is_some_and(|given| given.entails(required))) {
            return Ok(());
        }
        // Selecting the implementation is valid for dispatch. Its private
        // constants cannot discharge a public premise of the caller.
        if let Some(bound) = self.layouts.opaque_bound(ty, &premise.name, arguments)? {
            if bound.ranges.iter().any(|r| r.entails(required)) { return Ok(()); }
            return Err(error(format!("the opaque result does not guarantee the required bound on `{}.{}`", premise.name, required.item)));
        }
        if let Some((found,given)) = self.select(&premise.name,ty,arguments)? {
            let key = found.method(&format!("#const#{}",required.item));
            if let Some(sig) = self.signatures.get(&key)
                && let Some(&value) = self.impls.constants.get(&key) {
                let available = match value {
                    AssociatedValue::Literal(n) => Some((n,n)),
                    AssociatedValue::Parameter(index) => {
                        let Some(&argument) = given.get(index) else { return Err(error("missing scalar input of the selected impl")); };
                        if self.implies_range(argument, required.lo, required.hi) { return Ok(()); }
                        self.scalar_range(argument)
                    }
                };
                if let Some((lo, hi)) = available {
                    if lo >= required.lo && hi <= required.hi { return Ok(()); }
                    let show = |v: u64| if sig.result == Ty::Bool { (v != 0).to_string() } else { v.to_string() };
                    let range = |lo, hi| if lo == hi { show(lo) } else { format!("{}..={}", show(lo), show(hi)) };
                    let receiver = self.show_type(ty);
                    return Err(Diagnostic::new("W0402", 0..0, format!(
                        "associated constant `{}.{}` for `{receiver}` expected {}, found {}",
                        premise.name, required.item, range(required.lo, required.hi), range(lo, hi))));
                }
            }
        }
        if let Ty::Param { owner, index } = ty && owner == self.definition
            && let Some(kind) = crate::parser::const_generics::scalar_bound(&self.bounds[index as usize]) {
            if required.item == "VALUE" && self.implies_range(ty, required.lo, required.hi) { return Ok(()); }
            let (mut lo, mut hi) = (0, if kind == "Bool" { 1 } else { u64::MAX });
            for p in self.predicates {
                if p.receiver == ty && p.name == premise.name && p.arguments == arguments
                    && let Some(range) = &p.interval && range.item == required.item {
                    lo = lo.max(range.lo);
                    hi = hi.min(range.hi);
                }
            }
            let name = &self.generics[index as usize];
            if let Some(path) = self.length_name(index)
                && let Some((lo, hi)) = self.scalar_range(ty) {
                return Err(Diagnostic::new("W0402", 0..0, format!(
                    "associated length `{path}` expected {}..={}, found {lo}..={hi} under its declared bounds",
                    required.lo, required.hi)));
            }
            return Err(Diagnostic::new("W0402", 0..0, format!(
                "const parameter `{name}` expected {}..={}, found {lo}..={hi} under its declared bounds",
                required.lo, required.hi)));
        }
        let inputs = arguments.iter().map(|ty| match *ty {
            Ty::Param { owner, index } if owner == self.definition => self.generics[index as usize].clone(),
            _ => self.layouts.type_name(*ty).unwrap_or_else(|_| "_".into()),
        }).collect::<Vec<_>>();
        let head = if inputs.is_empty() { premise.name.clone() } else { format!("{}<{}>", premise.name, inputs.join(", ")) };
        let mut evidence = self.predicates.iter().filter(|p|
            p.receiver == ty && p.name == premise.name && p.arguments == arguments).peekable();
        if self.layouts.nominal(ty).is_some() && evidence.peek().is_some()
            && !evidence.any(|p| p.interval.as_ref().is_some_and(|i| i.item == required.item)) {
            let who = self.show_type(ty);
            return Err(Diagnostic::new("W0402", 0..0, format!(
                "the bound on `{who}` provides no evidence for the required `{}.{}` relation (expected `{head}.{}` in {}..={})",
                premise.name, required.item, required.item, required.lo, required.hi)));
        }
        Err(Diagnostic::new("W0402", 0..0, format!(
            "associated constant `{head}.{}` expected evidence for {}..={}, found no sufficient bound",
            required.item, required.lo, required.hi)))
    }
    fn establish(&mut self, ty: Ty, name: &str, arguments: &[Ty], parent: Option<&Obligation<'_>>, universal: bool) -> Result<()> {
        let mut ancestor = parent;
        let mut depth = 0;
        while let Some(goal) = ancestor {
            if goal.receiver == ty && goal.name == name && goal.arguments == arguments {
                return Err(error(format!("circular requirement for `{name}`")));
            }
            depth += 1;
            if depth > 128 { return Err(error("trait requirements nested too deeply")); }
            ancestor = goal.parent;
        }
        let goal = Obligation { universal, receiver: ty, name, arguments, parent };
        let refused = self.satisfies_once(&goal);
        // A lending sequence where an `Iterator` is asked for: said so, with the fix.
        if let Err(refusal) = &refused && name == "Iterator" && self.satisfies_once(&Obligation { universal, receiver: ty, name: "LendingIterator", arguments: &[], parent: Some(&goal) }).is_ok() {
            let shown = self.layouts.type_name(ty).unwrap_or_default();
            return Err(Diagnostic::new(refusal.code, refusal.span.clone(), format!("`{shown}` is not an `Iterator`: it is a `LendingIterator`, which lends each item from its own state, so an item lives only until the next step and cannot be handed on as an `Iterator`'s can (a generator that holds an owner and yields references into it is one); walk it with `for` and work on each item in the loop's body")));
        }
        refused
    }
    fn satisfies_once(&mut self, goal: &Obligation<'_>) -> Result<()> {
        let (ty, name, arguments) = (goal.receiver, goal.name, goal.arguments);
        let refuse = |this: &mut Self| {
            // Resolve alternative applications only to explain a failed obligation.
            let own = if arguments.is_empty() || matches!(ty, Ty::Param { .. }) { Vec::new() } else { this.impl_trait_arguments(name, ty).unwrap_or_default() };
            // A type parameter has no concrete name: its own name, as written.
            let written = match ty {
                Ty::Param { owner, index } if owner == this.definition &&
                    this.generics.get(index as usize).is_some_and(|name| name.contains("#family")) => this.show_type(ty),
                Ty::Param { owner, index } if owner == this.definition => this.generics.get(index as usize).cloned().unwrap_or_default(),
                // A type with a type parameter inside has no concrete name either: its own name.
                _ => this.layouts.display_type(ty, this.definition, this.generics).ok().or_else(|| this.layouts.nominal(ty).map(|n| format!("{n}<...>"))).unwrap_or_else(|| "this type".to_string()) };
            // A trait two files declare is `Name@file` inside: shown as written, with whose it is.
            let (name, whose) = match name.split_once('@') {
                Some((bare, file)) if file.parse::<u32>().is_ok_and(|file| file == this.module) => (bare, " (the one this file declares)"),
                Some((bare, _)) => (bare, " (another file's, not the one this file declares of the same name)"),
                None => (name, ""),
            };
            // A type parameter of this function by its written name (`Equivalent<T>`, not `Equivalent<>`).
            let shown = |t: Ty| match t { Ty::Param { owner, index } if owner == this.definition => this.generics.get(index as usize).cloned().unwrap_or_default(),
                _ => this.layouts.display_type(t, this.definition, this.generics).unwrap_or_default() };
            let wanted = if arguments.is_empty() { name.to_string() }
                else { format!("{name}<{}>", arguments.iter().map(|t| shown(*t)).collect::<Vec<_>>().join(", ")) };
            // The message lives as long as the compiler run that reports it.
            // A record of the program's own takes the traits `derive` writes by asking for them.
            let derivable = arguments.is_empty() && matches!(name, "Eq" | "Hash" | "Before" | "Discard")
                && this.layouts.nominal(ty).is_some_and(|n| this.layouts.has_record(n));
            // An anonymous record (`type Edge = .{to: U64, weight: U64}` included) has `Discard`
            // when each field does, and no other impl: declared as a record of its own it can
            // derive the trait.
            let anonymous = arguments.is_empty() && matches!(name, "Eq" | "Hash" | "Before") && this.layouts.is_anonymous(ty);
            let hint = if derivable { format!("; a record takes it by deriving it: `type {} derive({name}):`", this.layouts.nominal(ty).unwrap_or_default()) }
                else if anonymous { format!("; an anonymous record implements `Discard` alone: declare it as a record, `type Name derive({name}):` with its fields one to a line") }
                else { String::new() };
            // The library module that gives a built-in type this trait, when the program has not imported it.
            let module = match (name, written.as_str()) {
                ("Show", "I64") | ("Hash" | "Eq" | "Discard", "I64") => Some("int"),
                ("Show", "U8" | "U16" | "U32" | "U64" | "Bool" | "Text") => Some("console"),
                ("Hash" | "Eq", "U8" | "U16" | "U32" | "U64" | "Bool") => Some("hash"),
                ("Hash" | "Eq" | "Discard", "String") | ("Hash" | "Eq", "Text") => Some("string"),
                ("Before", "U8" | "U16" | "U32" | "U64" | "I64" | "F64" | "Bool" | "String") => Some("sort"),
                ("Discard", "U8" | "U16" | "U32" | "U64" | "Bool" | "F64" | "Text") => Some("discard"),
                _ => None,
            };
            // A built-in type is not derived for: the library's module, when one gives the trait.
            let hint = match module { Some(module) => format!("; the library gives it in `import {module}`"), None => hint };
            // Its own impls of this trait have other arguments: each is named.
            let own = (!arguments.is_empty() && !own.is_empty()).then(|| own.iter().map(|own|
                format!("`{name}<{}>`", own.iter().map(|t| shown(*t)).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join(" and "));
            if name.starts_with("WitchyFn") && this.layouts.nominal(ty).is_some_and(|n| n.starts_with("Closure#"))
                && let Some(actual) = &own {
                return error(format!("the function given here is {actual}, which does not implement `{wanted}`{whose}"));
            }
            let hint = own.map_or(hint, |actual| format!("; it implements {actual}"));
            // A closure that moves a value it captured (an owner, a view, a value of a type
            // parameter) is work to run once.
            let once = name.starts_with("WitchyFn") && this.layouts.nominal(ty).is_some_and(|n| n.starts_with("Closure#") && this.method_named(n, "call_once").is_some());
            let hint = if once { ": it takes over a value it names, so it is run once; pass it where `once fn` is asked for (`F: Any + once fn(...) -> R`)".to_string() } else { hint };
            error(format!("`{written}` does not implement `{wanted}`{whose}{hint}"))
        };
        // A lending output carries its source loan even when opaque.
        // This internal kind never grants a callable trait method.
        if name == super::LENT { return Ok(()); }
        if self.layouts.opaque_return_parts(ty).is_some() {
            return if self.layouts.opaque_bound(ty, name, arguments)?.is_some() {
                Ok(())
            } else {
                Err(refuse(self))
            };
        }
        // A brand is one an opening made, or this function's own parameter bounded `Brand` or
        // `Fresh`. Nothing else is one, and no `impl` makes it one. A `Fresh` parameter is given
        // only by an opening (infer_call), never by satisfying a bound.
        if name == "Brand" || name == "Fresh" {
            // (A brand meets `Fresh` too: infer_call alone decides which one a `Fresh` parameter gets.)
            if self.layouts.brand_origin(ty).is_some() { return Ok(()); }
            if let Ty::Param { owner, index } = ty && owner == self.definition
                && self.bounds[index as usize].iter().any(|b| b == "Brand" || (name == "Brand" && b == "Fresh")) { return Ok(()); }
            let shown = match ty { Ty::Param { owner, index } if owner == self.definition => self.generics.get(index as usize).cloned().unwrap_or_default(), _ => self.layouts.type_name(ty).unwrap_or_default() };
            let text = if matches!(ty, Ty::Param { .. }) { format!("`{shown}` is not a brand: a type parameter is one when it is declared `{shown}: Brand`") } else { format!("`{shown}` is not a brand: a brand is made by an opening, `brand value as name:`") };
            return Err(error(text));
        }
        // A kind, not a trait: a type argument is held to it where the call is checked.
        // `T: 'static`: a value of the caller's own type parameter may be a reference, unless
        // that parameter is bounded `'static` too (Rust's "the parameter type `T` may not live
        // long enough"). A concrete type's values are held to it by their loans, where the call
        // is checked (lifetimes.rs `statics`).
        if name == "'static" {
            if goal.universal && (matches!(ty, Ty::Borrow { .. }) || self.layouts.lends(ty)) {
                return Err(error("a higher-ranked bound cannot require a fresh borrow to be 'static"));
            }
            if let Some(shown) = self.unbounded_parameter(ty) {
                return Err(error(format!("the parameter type `{shown}` may not live long enough: it is given here where `'static` is asked, so what is given may be kept for as long as the program runs, and a value of `{shown}` may be a reference; bound it `{shown}: 'static`")));
            }
            return Ok(());
        }
        if self.predicates.iter().any(|p| p.receiver == ty && p.name == name && p.arguments == arguments
            && (!goal.universal || p.universal || !matches!(ty, Ty::Borrow { .. }))) {
            return Ok(());
        }
        if let Ty::Param { owner, .. } = ty {
            if owner != self.definition { return Err(refuse(self)); }
            // Or by an impl for every type, whose own bounds this parameter's then meet (below):
            // `T: Coded` has `Doubled` from `impl<T: Coded> Doubled for T`.
            if self.impls.blankets(name).is_empty() { return Err(refuse(self)); }
        }
        // The impl for this type and these arguments: found by them, never chosen among others.
        let Some((found, given)) = self.select(name, ty, arguments)? else { return Err(refuse(self)); };
        self.impl_in_reach(found)?;
        // The impl's own bounds, each asked of the type's argument for that parameter; a bound's
        // arguments may name the impl's parameters (`X: Extract<C>`), which are those arguments.
        // An impl for every type asks its bounds of the type itself.
        for (index, (argument, bounds)) in given.iter().copied().zip(&found.bounds).enumerate() {
            // A reference, or a value that holds one, is given to the impl's type parameter as
            // to a function's: its methods were checked for the kinds it declares.
            if matches!(argument, Ty::Borrow { .. }) || self.layouts.lends(argument) {
                let (any, borrowed) = (found.any.get(index).copied().unwrap_or(false), !static_bound(bounds));
                let admitted = if found.parameters.get(index).is_some_and(|name| name.contains('.')) { self.layouts.associated_argument(argument, any, borrowed) } else { self.layouts.function_argument(argument, any, borrowed) };
                admitted.map_err(|refusal| error(format!("{} (a type parameter of `{}`)", refusal.message, found.header)))?;
            }
            for bound in bounds {
                // A function type the impl bounds its parameter by is held to its lifetimes as a
                // function's own bound is (review of stage 4, `t1`, `t3`: `impl<F: fn(&Vec<U64>)
                // -> R, R> Runs<R> for Runner<F, R>` given a closure that gives back its argument).
                if crate::compiler::methods::call_bound(bound) || crate::compiler::methods::once_bound(bound) {
                    self.function_type_given(argument, bound, &found.parameters)?;
                }
            }
        }
        for premise in &found.predicates {
            let (receiver, inputs) = premise.apply(self.layouts, IMPL, &given)?;
            self.require_under(premise, receiver, &inputs, Some(goal))?;
        }
        Ok(())
    }
    /// The function `?` calls to make a `to` of a `from`: the `from` of `impl From<from> for to`.
    /// None: no impl says how.
    pub(super) fn conversion(&mut self, from: Ty, to: Ty) -> Result<Option<String>> {
        Ok(self.select(crate::compiler::methods::FROM, to, &[from])?.map(|(found, _)| found.method("from")))
    }
    /// The method `method` that the type filed under `owner` has from a trait with type
    /// parameters, or (`every`) from an impl for every type. Such a method is one function for
    /// each impl: with one impl in all it is that function, and with several of one trait it is
    /// the trait's own method, whose type arguments the call's arguments give, so the impl is
    /// found by them. None: the type has no such method.
    pub(super) fn trait_method(&self, owner: &str, method: &str, every: bool, at: &std::ops::Range<usize>) -> Result<Option<String>> { self.trait_method_of(owner, method, every, None, at) }
    /// The same, for a call with `given` arguments: of the call traits (`fn(A) -> R`, one for
    /// each number of arguments, each with a `call`) only the one that takes that many.
    pub(super) fn trait_method_of(&self, owner: &str, method: &str, every: bool, call: Option<(Ty, usize)>, at: &std::ops::Range<usize>) -> Result<Option<String>> {
        let given = call.map(|(_, n)| n);
        let sized = call.map(|(ty, _)| ty).filter(|&t| self.layouts.has_constants()
            && self.layouts.arguments(t).iter().any(|a| matches!(a, Ty::Const(_))));
        let other_arity = |trait_name: &str| matches!(method, "call" | "call_once") && given.is_some_and(|given| ["WitchyFn", "WitchyOnce"].iter().any(|family| trait_name.strip_prefix(family).and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n != given)));
        let mut found: Vec<(&str, String)> = Vec::new();
        for trait_name in self.impls.found_by_trait(owner) {
            if other_arity(trait_name) { continue; }
            if !self.signatures.contains_key(&crate::compiler::methods::name(trait_name, method)) { continue; }
            // A method written for one size is unavailable on a
            // different size of the same nominal type.
            found.extend(self.impls.own(trait_name, owner).iter()
                .filter(|i| i.mapped != 0 || sized.is_none_or(|ty| i.given(self.layouts, ty).is_some()))
                .map(|i| (trait_name.as_str(), i.method(method))));
        }
        for trait_name in self.impls.found_by_trait("#").iter().filter(|_| every) {
            if !self.signatures.contains_key(&crate::compiler::methods::name(trait_name, method)) { continue; }
            found.extend(self.impls.blankets(trait_name).iter().map(|i| (trait_name.as_str(), i.method(method))));
        }
        match found.as_slice() {
            [] => Ok(None),
            // An impl for one instance is found by the type the call is on, as one of several is.
            [(first, only)] => {
                let one = self.impls.own(first, owner).iter().any(|i| i.method(method) == *only && (i.mapped != 0 || i.instance(self.layouts)));
                Ok(Some(if one { crate::compiler::methods::name(first, method) } else { only.clone() }))
            }
            [(first, lifted), rest @ ..] if rest.iter().all(|(other, _)| other == first) => {
                // The trait's own method stands for them here, and each is as private as the
                // trait is: a file that does not reach one of them does not call it this way.
                if let Some(sig) = self.signatures.get(lifted.as_str()) && !sig.public && !self.may_reach(sig.module, Some(owner)) {
                    return Err(Diagnostic::new("W0401", at.clone(), format!("`{lifted}` is private to the module that declares it; that module marks what it offers with `pub`")));
                }
                Ok(Some(crate::compiler::methods::name(first, method)))
            }
            [(first, _), rest @ ..] => {
                let other = rest.iter().map(|(other, _)| *other).find(|other| other != first).unwrap_or(first);
                let shown = |name: &str| name.split('@').next().unwrap_or(name).to_string();
                Err(Diagnostic::new("W0401", at.clone(), format!("two traits give this type a method `{method}`, `{}` and `{}`: call the one meant as `Trait.{method}(value, ...)`", shown(first), shown(other))))
            }
        }
    }
    /// The one function that is `owner`'s method `method`, whichever block gives it: `Type.method`,
    /// or the method of the type's only impl of a trait with type parameters.
    pub(super) fn method_named(&self, owner: &str, method: &str) -> Option<(&'_ String, &'_ Signature)> {
        let mut found = self.signatures.implementations(owner, method);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
    /// The type arguments each of `ty`'s own impls of the trait `name` gives it: as the impl
    /// writes them, with `ty`'s arguments put for the impl's own type parameters (`impl<T>
    /// Walk<T> for Vec<T>` gives `Vec<U64>` the argument `U64`). None for an impl whose
    /// arguments are not read from the type alone.
    pub(super) fn impl_trait_arguments(&mut self, name: &str, ty: Ty) -> Result<Vec<Vec<Ty>>> {
        let Some(nominal) = self.layouts.impl_owner(ty).map(std::borrow::Cow::into_owned) else { return Ok(Vec::new()) };
        let impls = self.impls;
        let mut out = Vec::new();
        for found in impls.own(name, &nominal) {
            let Some(given) = found.given(self.layouts, ty) else { continue };
            let known: Vec<Option<Ty>> = given.iter().copied().map(Some).chain(std::iter::repeat(None)).take(found.parameters.len().max(given.len())).collect();
            let mut read = Vec::with_capacity(found.arguments.len());
            for written in &found.arguments { if let Some(t) = self.layouts.partial(*written, IMPL, &known)? { read.push(t); } }
            if read.len() == found.arguments.len() { out.push(read); }
        }
        Ok(out)
    }
    /// The trait arguments of `ty`'s only impl of the trait `name`, when it has exactly one and
    /// no impl for every type could be another: then the type alone says what they are (a
    /// closure's `WitchyFn1<U64, U64>`). With several, the arguments come from the call.
    pub(super) fn only_trait_arguments(&mut self, name: &str, ty: Ty) -> Result<Option<Vec<Ty>>> {
        if !self.impls.blankets(name).is_empty() { return Ok(None); }
        let mut all = self.impl_trait_arguments(name, ty)?;
        let nominal = self.layouts.impl_owner(ty).map(std::borrow::Cow::into_owned).unwrap_or_default();
        Ok(if all.len() == 1 && self.impls.own(name, &nominal).len() == 1 { all.pop() } else { None })
    }
    /// An impl is used where its file is seen, or where it sits with the type or the trait it
    /// is for (`finds`): another file's impl for a type and a trait that are both someone
    /// else's is that file's own business until it is imported.
    fn impl_in_reach(&self, found: &Impl) -> Result<()> {
        let (trait_name, ty) = (found.trait_name.as_str(), (!found.blanket).then_some(found.owner.as_str()));
        if self.reach.language.contains(trait_name) && ty.is_some_and(|ty| ty.starts_with("Closure#")) { return Ok(()); }
        let (home, at) = (found.home, found.at);
        if self.finds(home, trait_name) || ty.is_some_and(|ty| self.finds(home, ty)) { return Ok(()); }
        let shown = |name: &str| name.split('@').next().unwrap_or(name).to_string();
        // The trait with its arguments, as the impl's header writes it: `Holds<U64>`.
        let (implemented, by) = found.header.strip_prefix("impl ").and_then(|header| header.split_once(" for ")).map_or_else(|| (shown(trait_name), None), |(implemented, by)| (implemented.to_string(), Some(by.to_string())));
        let what = match ty { Some(ty) => format!("`{}` implements `{implemented}`", by.unwrap_or_else(|| shown(ty))), None => format!("the impl of `{implemented}` for every type") };
        Err(error(format!("{what} in a file this one does not import (⟪at {at}⟫): an impl is used where its file is imported, or where it is written beside the type or the trait; import that file here")))
    }
}
impl<'a> Checker<'a> {
    /// The impl of the trait `name` with these arguments for `ty`, and what its parameters are
    /// for that type (`Impls::select`).
    pub(super) fn select(&mut self, name: &str, ty: Ty, arguments: &[Ty]) -> Result<Option<(&'a Impl, Vec<Ty>)>> {
        let impls = self.impls;
        let own = Own { definition: self.definition, projections: &self.projections };
        impls.select(self.layouts, name, ty, arguments, Some(&own), 0)
    }
    /// `ty`'s associated type `output` of the trait `name` with these arguments.
    pub(super) fn project(&mut self, ty: Ty, head: &str, arguments: &[Ty], output: &str) -> Result<Ty> {
        let own = Own { definition: self.definition, projections: self.projections };
        // A rigid parameter is already a lookup in the declaration's
        // scoped output slots. Tiny scopes need no second index.
        let memoize = !matches!(ty, Ty::Param { .. }) || self.projections.len() > 4;
        if memoize && let Some(hit) = self.answers.iter().rev().find(|q|
            q.receiver == ty && &*q.output == output && &*q.head == head
            && &*q.arguments == arguments) {
            return Ok(hit.value);
        }
        let value = self.impls.project(self.layouts, ty, head, arguments, output, Some(&own), 0)?;
        // Bound storage and lookup per function. Do not cache failures
        // or recursive calls whose available depth differs.
        if memoize {
            if self.answers.len() == 32 { self.answers.clear(); }
            self.answers.push(Projected {
                receiver: ty, head: head.into(), arguments: arguments.into(),
                output: output.into(), value,
            });
        }
        Ok(value)
    }
}

pub(super) struct Projected {
    receiver: Ty,
    head: Box<str>,
    arguments: Box<[Ty]>,
    output: Box<str>,
    value: Ty,
}
