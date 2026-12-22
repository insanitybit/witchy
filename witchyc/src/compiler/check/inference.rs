mod constraints;
mod later_use;

// An inference failure may include the open slots and a suggested
// annotation. An optional hint can leave these positions open.
pub(super) fn needs_context(e: &Diagnostic) -> bool {
    e.message.starts_with("generic call has ambiguous type arguments")
        || e.message.starts_with("generic record constructor requires a matching concrete expected type")
        || e.message.starts_with("a variant of a generic type needs its type from the context")
        || e.message.starts_with("a `.Tag` value takes its type")
        || e.message.contains("is a variant of more than one type")
        || e.message.starts_with("Result constructors require a concrete expected Result type")
        || e.message.contains("is already a reference: pass")
}

use super::*;

impl Checker<'_> {
    // An open scalar argument has its kind from the binder, even
    // when inferred from the output of a selected implementation.
    fn argument_kind(&self, ty: Ty) -> Option<&'static str> {
        match ty {
            Ty::Param { owner, index } if owner == self.definition =>
                self.bounds.get(index as usize).and_then(|bs| crate::parser::const_generics::scalar_bound(bs)),
            _ => self.layouts.constant(ty).map(|v| v.kind()),
        }
    }

    pub(super) fn word_method_types(&mut self, op: Bits) -> Result<(Ty, Ty)> {
        if let Bits::Packed(packed) = op && packed.both {
            let word = if packed.floating() { Ty::F64 } else { Ty::U64 };
            let output = self.layouts.anonymous(vec![("first".into(), word), ("second".into(), word)])?;
            Ok((word, output))
        } else {
            Ok((Ty::U64, Ty::U64))
        }
    }

    pub(super) fn count(&mut self) -> Result<()> {
        self.nodes += 1;
        if self.nodes > 4096 {
            let name = self.signatures.iter().find(|(_, signature)| signature.definition == self.definition).map(|(name, _)| name.as_str()).unwrap_or("this one");
            Err(error(format!("a function is at most 4096 operations, and `{name}` goes past that here: move part of it into a function of its own")))
        } else {
            Ok(())
        }
    }
    pub(super) fn expect(&mut self, expr: &a::Expr, expected: Ty) -> Result<Expr> {
        let context = if matches!(expected, Ty::Aggregate(_)) && matches!(expr.kind, a::Expression::Integer(_) | a::Expression::Binary(..)) {
            self.layouts.refinement(expected).map_or(expected, |(_,base)|base)
        } else { expected };
        let mut value = self.expr_expected(expr, Some(context))?;
        let original = value.ty;
        if value.ty != expected && matches!(value.ty, Ty::Aggregate(_)) && let Some((_,base)) = self.layouts.refinement(value.ty) {
            let kind = match value.kind {
                Value::ReadPlace(mut p) => {
                    p.projections.push(Projection::Field { ordinal: 0 });
                    p.ty = base;
                    Value::ReadPlace(p)
                }
                _ => Value::Project(Box::new(value), 0),
            };
            value = Expr { ty: base, kind };
        }
        if matches!(expected, Ty::Aggregate(_)) && let Some((name,base)) = self.layouts.refinement(expected) && value.ty == base {
            let key = crate::compiler::refinement::constructor(name);
            let sig = self.signatures.get(&key).ok_or_else(||error("missing refinement conversion"))?;
            if !sig.contracted || sig.result != expected || sig.params != [base] {
                return Err(error("a refinement conversion requires a checked scalar contract"));
            }
            if super::core_emit::recording() {
                super::core_emit::record_conversion(self.definition, expr, self.layouts, original, base, Some(key));
            }
            let definition = sig.definition;
            let edge = CallEdge { definition, substitutions: vec![] };
            self.sites.push((edge.clone(), (expr.span.start, expr.span.end)));
            if !self.calls.contains(&edge) { self.calls.push(edge); }
            let contract_site = Some(self.contract_sites);
            self.contract_sites += 1;
            self.call_spans.push((expr.span.start, expr.span.end));
            return Ok(Expr { ty: expected, kind: Value::Call(InstanceCall {
                definition, instance: None, contract_site, substitutions: vec![], args: vec![value],
                result: expected, at: (expr.span.start as u32, expr.span.end as u32)
            }) });
        }
        if value.ty != original && super::core_emit::recording() {
            super::core_emit::record_conversion(self.definition, expr, self.layouts, original, value.ty, None);
        }
        if expected == Ty::U64 && matches!(value.ty, Ty::Unsigned(s) if s.is_size()) {
            return Ok(Expr { ty: expected, kind: Value::Widen(Box::new(value)) });
        }
        // More authority stands in for less: a full `Dir` is a `Dir<Read>` or a `Dir<Write>`, by
        // value or by shared reference. The handle is the same; the type allows fewer operations.
        if crate::compiler::host::narrows(value.ty, expected) { return Ok(Expr { ty: expected, kind: value.kind }); }
        if let Some(map) = self.layouts.widening(value.ty, expected) {
            // A smaller anonymous sum is a value of a wider one once its tag is renumbered.
            if self.modelled() { return Err(Diagnostic::new("W0402", expr.span.clone(), "a function with a contract cannot widen an anonymous sum yet")); }
            return Ok(Expr { ty: expected, kind: Value::Retag(Box::new(value), map) });
        }
        if value.ty != expected && self.layouts.sum(value.ty).is_some_and(|sum| sum.anonymous) && self.layouts.sum(expected).is_some_and(|sum| sum.anonymous) {
            return Err(Diagnostic::new("W0402", expr.span.clone(),
                "an anonymous sum becomes a wider one only: every tag it has must be in the expected type, holding the same type. Match it and build the other value by hand"));
        }
        if value.ty != expected && self.same_array(value.ty, expected) { value.ty = expected; }
        if value.ty != expected {
            if std::env::var("WITCHY_DEBUG_MISMATCH").is_ok() { crate::compiler::compiler_diagnostic!("mismatch: {:?} vs {:?} sum {:?} / {:?}", value.ty, expected, self.layouts.sum(value.ty).map(|s| s.arms.clone()), self.layouts.sum(expected).map(|s| s.arms.clone())); }
            // Say what kind of mismatch it is, and what would mend it. Every message keeps the
            // words the controls look for.
            // A literal with `${...}` is a format, not a Text (parser/interpolation.rs).
            let named = |t: Ty| self.layouts.record_name(t).map(str::to_string);
            if named(value.ty).is_some_and(|n| n.starts_with("Format#")) && (named(expected).is_some_and(|n| n == "Text") || Some(expected) == self.layouts.known_str_borrow()) {
                return Err(Diagnostic::new("W0402", expr.span.clone(), "scalar expression type mismatch: a text with `${...}` is a format, not a `&str`; print it with `console.print(...)`, write it without an end of line with `console.write_format(...)`, or add it to a String with `push_format`"));
            }
            // Two Results that differ only in their error: name both (`?` passes an error on as
            // it is, which is where this is met most).
            if let (Some(given), Some(wanted)) = (self.layouts.result_sum(value.ty), self.layouts.result_sum(expected))
                && given.arms[0] == wanted.arms[0] && given.arms[1] != wanted.arms[1] {
                let name = |t: Ty| self.layouts.type_name(t).unwrap_or_else(|_| "?".into());
                let message = format!("scalar expression type mismatch: this fails with a `{}` where a `{}` is expected; `?` passes an error on as it is, so handle this one where it happens (`match`, or `let Ok(x) = ... else Err(e):`)",
                    name(given.arms[1]), name(wanted.arms[1]));
                return Err(Diagnostic::new("W0402", expr.span.clone(), message));
            }
            // The payload of a refutable `let` whose written type is a reference
            // (`early_exit`: `let node: &Node = node#guard`): the call gives a value, and no `&`
            // can be written there.
            if matches!(&expr.kind, a::Expression::Name(name) if name.ends_with("#guard")) && matches!(expected, Ty::Borrow { .. }) {
                let given = self.layouts.type_name(value.ty).unwrap_or_else(|_| "?".into());
                let message = format!("scalar expression type mismatch: the written type is a reference, and what this gives is a `{given}` value; write `{given}` as the type, or call the method that gives a reference (for a Vec, `at` or `at_mut` instead of `get`)");
                return Err(Diagnostic::new("W0402", expr.span.clone(), message));
            }
            let message: std::borrow::Cow<'static, str> = match (value.ty, expected) {
                (Ty::I64, Ty::Unsigned(_)) | (Ty::Unsigned(_), Ty::I64) => "scalar expression type mismatch: an I64 and an unsigned number do not mix; convert with `I64.from(value)` or `value.to_u64()`, which check, or keep to one kind".into(),
                (Ty::Unsigned(_), Ty::Unsigned(_)) => "scalar expression type mismatch: unsigned numbers of different widths; widen with `U8.to_u64(value)` or narrow with `U8.truncate(value)`".into(),
                (Ty::Borrow { pointee, .. }, wanted) if pointee.ty() == wanted => "scalar expression type mismatch: a value is expected and this is a reference to one; read it with `*`".into(),
                (given, Ty::Borrow { pointee, .. }) if pointee.ty() == given => "scalar expression type mismatch: a reference is expected and this is the value; lend it with `&` or `&mut`".into(),
                (Ty::Unsigned(_) | Ty::I64 | Ty::F64, Ty::Bool) => "scalar expression type mismatch: a Bool is expected here and this is a number; compare it (`n != 0`)".into(),
                // Older controls match this text as the start of the message.
                (given, wanted) if self.sizes.is_some() || self.layouts.has_constants()
                    || matches!((given, wanted), (Ty::Param { .. }, Ty::Param { .. })) => format!(
                    "scalar expression type mismatch: this is a `{}` where a `{}` is expected",
                    self.show_type(given), self.show_type(wanted)).into(),
                (given, wanted) => match (self.layouts.type_name(given), self.layouts.type_name(wanted)) {
                    (Ok(given), Ok(wanted)) => format!("scalar expression type mismatch: this is a `{given}` where a `{wanted}` is expected").into(),
                    _ => "scalar expression type mismatch".into(),
                },
            };
            return Err(Diagnostic::new("W0402", expr.span.clone(), message));
        }
        Ok(value)
    }
    pub(super) fn expr(&mut self, expr: &a::Expr) -> Result<Expr> {
        self.expr_expected(expr, None)
    }
    pub(super) fn expr_expected(&mut self, expr: &a::Expr, expected: Option<Ty>) -> Result<Expr> {
        self.at = expr.span.clone();
        let checked = self.nested(|this| this.expr_inner(expr, expected)).map_err(|mut e| {
            if e.span == (0..0) { e.span = expr.span.clone(); }
            e
        });
        if matches!(expr.kind, a::Expression::Call(..) | a::Expression::Name(_)) && super::core_emit::recording() && let Ok(checked) = &checked {
            super::core_emit::record_type(self.layouts, self.definition, &expr.span, checked.ty);
        }
        checked
    }
    // An unsuffixed literal has no fixed width until its contextual scalar type
    // is known. Already-bound values never implicitly change widths.
    /// The type of a method call's result (`buffer.as_slice()`), as inference sees it, where
    /// `hint` knows only names and plain functions: a slice method may follow a call.
    pub(super) fn call_hint(&mut self, expr: &a::Expr) -> Option<Ty> {
        if !matches!(&expr.kind, a::Expression::Call(callee, _) if matches!(callee.kind, a::Expression::Field(..))) { return None; }
        let mut visits = 0;
        self.infer_hint(expr, None, 0, &mut visits).ok().flatten()
    }
    // The error of the innermost argument, among calls' arguments, that has no type and is refused.
    // A call is looked into even when it has a type: a format's record has one while its own
    // type parameter is what is open.
    fn untyped_error(&mut self, arg: &a::Expr) -> Option<Diagnostic> {
        if let a::Expression::Call(_, inner) = &arg.kind
            && let Some(own) = inner.iter().find_map(|value| self.untyped_error(value)) {
            return Some(own);
        }
        // Nothing inside is to blame: the call itself, when it has no type (`v[0].eq(&k)`).
        if self.hint(arg).is_some() { return None; }
        self.expr(arg).err()
    }

    pub(super) fn hint(&self, expr: &a::Expr) -> Option<Ty> {
        if let Some(explicit) = self.through(expr) { return self.hint(&explicit); }
        if let Some(inner) = self.collapsed(expr, None) { return self.hint(inner); }
        if let Some(text) = self.lent_literal(expr) { return Some(text); }
        match &expr.kind {
            a::Expression::Name(n) => self.scope.get(n).map(|local| local.ty),
            a::Expression::Unary("move", value) => self.hint(value),
            a::Expression::Unary("*", value) if !matches!(value.kind, a::Expression::Name(_)) => self.hint(value).and_then(|t| if let Ty::Borrow { pointee, .. } = t { Some(pointee.ty()) } else { None }),
            a::Expression::Unary("*", value) => self.borrowed(value).ok().and_then(|local| {
                if let Ty::Borrow { pointee, .. } = local.ty { Some(pointee.ty()) } else { None }
            }),
            a::Expression::Bool(_) | a::Expression::Unary("!", _) => Some(Ty::Bool),
            a::Expression::Unary("-", _) => Some(Ty::I64),
            a::Expression::Unit => Some(Ty::Unit),
            a::Expression::Field(value, field) => self
                .hint(value)
                .map(|t| match t { Ty::Borrow { pointee, .. } if matches!(value.kind, a::Expression::Field(..) | a::Expression::Call(..)) => pointee.ty(), t => t })
                .and_then(|t| self.layouts.get(t))
                .and_then(|l| l.fields.iter().find(|f| f.name == *field))
                .map(|f| f.ty),
            a::Expression::Index(value, _) => self
                .hint(value)
                .map(|t| match t { Ty::Borrow { pointee, .. } if matches!(value.kind, a::Expression::Field(..) | a::Expression::Call(..)) => pointee.ty(), t => t })
                .and_then(|t| self.layouts.get(t))
                .and_then(|l| {
                    if let Kind::Array(t, _) = l.kind {
                        Some(t)
                    } else {
                        None
                    }
                }),
            a::Expression::Binary(op, left, right) => {
                if matches!(*op, "+" | "-" | "*" | "/" | "%") {
                    self.hint(left).or_else(|| self.hint(right))
                } else {
                    Some(Ty::Bool)
                }
            }
            a::Expression::Call(..) if self.literal(expr) => self.layouts.known_str_borrow(),
            a::Expression::Call(..) if let Some(lent) = self.element_lent(expr) => Some(lent),
            a::Expression::Call(callee, _) => match &callee.kind {
                a::Expression::Name(n) => self
                    .signatures
                    .get(n)
                    .filter(|sig|sig.generics.is_empty()).map(|sig| sig.result)
                    .or_else(|| self.layouts.named_record(n)),
                a::Expression::Field(receiver, method) if matches!(&receiver.kind, a::Expression::Name(name) if name == "I64") && !self.scope.contains_key("I64") =>
                    match method.as_str() { "from_bits" => Some(Ty::I64), "bits" => Some(Ty::U64), _ => None },
                a::Expression::Field(_, method) if method == "to_u64" => Some(Ty::U64),
                a::Expression::Field(receiver, method) if method == "truncate" => match &receiver.kind {
                    a::Expression::Name(name) => self.layouts.unsigned(name).map(Ty::Unsigned),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }
    /// The associated types of the type parameters a call has settled so far: each is the type
    /// the impl for that parameter's type gives, and is what its place in the signature is
    /// (a parameter of its own, `I.Item`, or what a bound binds it to, which must agree).
    fn project_into(&mut self,sig:&Signature,solved:&mut Vec<Option<Ty>>)->Result<()> {
        for projection in &sig.projections {
            let Some(of) = self.layouts.partial(projection.receiver, sig.definition, solved)? else { continue };
            let mut arguments=Vec::with_capacity(projection.arguments.len());
            for argument in &projection.arguments { if let Some(t)=self.layouts.partial(*argument,sig.definition,solved)? { arguments.push(t); } }
            if arguments.len()!=projection.arguments.len() { continue; }
            let actual=match self.project(of,&projection.trait_name,&arguments,&projection.name) {
                Ok(actual)=>actual,
                // No impl for these arguments: said as a bound not met is, with the impls the type has.
                Err(refusal)=>{
                    let n = self.impls.inputs(&projection.trait_name).unwrap_or(arguments.len()).min(arguments.len());
                    self.satisfies(of,&projection.trait_name,&arguments[..n])?;
                    if let Some(item) = projection.name.strip_prefix("#extent#")
                        && self.predicates.iter().any(|p| p.receiver == of && p.name == projection.trait_name
                            && p.arguments == arguments[..n]) {
                        let who = self.show_type(of);
                        let head = &projection.trait_name;
                        return Err(Diagnostic::new("W0402", 0..0, format!(
                            "the bound on `{who}` provides no evidence for the required `{head}.{item}` relation")));
                    }
                    return Err(refusal);
                }
            };
            if self.layouts.unify(projection.ty,actual,sig.definition,solved).is_err() {
                let asked=self.layouts.partial(projection.ty,sig.definition,solved)?.unwrap_or(projection.ty);
                if let (Ty::Param { owner: a, index: i }, Ty::Param { owner: b, index: j }) = (actual, asked)
                    && a == self.definition && b == self.definition
                    && let (Some(found), Some(wanted)) = (self.generics.get(i as usize), self.generics.get(j as usize))
                {
                    if found.contains("#family") || wanted.contains("#family") {
                        return Err(error(format!("associated family mismatch: the call requires `{}` but was given `{}`",
                            self.show_type(actual), self.show_type(asked))));
                    }
                    let (found, wanted) = (self.show_type(actual), self.show_type(asked));
                    if !found.contains('#') && !wanted.contains('#') {
                        let receiver = self.show_type(of);
                        return Err(error(format!("associated type mismatch in what `{receiver}` supplies as its `{}`: expected `{wanted}`, found `{found}`", projection.name)));
                    }
                }
                return Err(error(crate::compiler::impls::bound_mismatch(self.layouts,of,&projection.name,actual,asked)));
            }
        }
        Ok(())
    }
    /// A type parameter fixed only by another's bound (`U` in `F: WitchyFn1<T, U>`): the
    /// one impl of that trait the type given for `F` has says what its arguments are. A
    /// type with several is never asked which would fit: the arguments come from the call.
    fn fixed_by_bounds(&mut self,sig:&Signature,mut solved:Vec<Option<Ty>>)->Result<Vec<Option<Ty>>> {
        for premise in &sig.predicates {
            if premise.arguments.is_empty() || premise.name.starts_with("Witchy#Compare#") { continue; }
            let Ty::Param { owner, index } = premise.receiver else { continue };
            if owner != sig.definition { continue; }
            let Some(Some(given)) = solved.get(index as usize).copied() else { continue };
            let concrete;
            let arguments = if let Ty::Param { owner, index } = given && owner == self.definition {
                let Some(args) = self.unique_inputs(index, &premise.name) else { continue };
                args
            } else {
                if self.layouts.nominal(given).is_none() { continue; }
                let Some(args) = self.only_trait_arguments(&premise.name, given)? else { continue };
                concrete = args;
                &concrete
            };
            if premise.arguments.len() != arguments.len() { continue; }
            let mut tried = solved.clone();
            if premise.arguments.iter().zip(arguments).all(|(pattern, t)|
                self.layouts.unify(*pattern, *t, sig.definition, &mut tried).is_ok()) {
                solved = tried;
            }
        }
        Ok(solved)
    }

    // The declaration checker has already resolved these terms in the
    // caller's scope. Two applications leave the choice to the arguments.
    fn unique_inputs(&self, index: u32, name: &str) -> Option<&[Ty]> {
        let receiver = Ty::Param { owner: self.definition, index };
        let mut matches = self.predicates.iter().filter(|p| p.receiver == receiver && p.name == name);
        let first = matches.next()?;
        matches.next().is_none().then_some(&first.arguments)
    }

    fn written_slots(&self, sig: &Signature, given: Option<&[Ty]>) -> Result<Vec<usize>> {
        // Type arguments written at the call (`zero<U64>()`): all of the function's written
        // type parameters, or all of a method's own (its impl's are the receiver's). Each is then
        // what an argument or the result's use would have had to give, and is held to the same
        // rules below.
        let mut written=Vec::new();
        if let Some(given)=given {
            let all:Vec<usize>=(0..sig.generics.len()).filter(|at|{let g=&sig.generics[*at];g!="Self"&&!g.contains('#')&&!g.contains('.')}).collect();
            let own:Vec<usize>=all.iter().copied().filter(|at|*at>=sig.inherited).collect();
            let listed=|slots:&[usize]|slots.iter().map(|at|format!("`{}`",sig.generics[*at])).collect::<Vec<_>>().join(", ");
            use crate::parser::const_generics::scalar_bound;
            let scalar = |slot: usize| sig.bounds.get(slot).and_then(|bs| scalar_bound(bs));
            written=if !own.is_empty()&&given.len()==own.len(){own}else if !all.is_empty()&&given.len()==all.len(){all}
                else if !given.is_empty() && given.iter().all(|t| self.argument_kind(*t).is_some())
                    && own.iter().filter(|i| scalar(**i).is_some()).count() == given.len() {
                    // The receiver and value operands may still determine
                    // the preceding ordinary type arguments.
                    own.into_iter().filter(|i| scalar(*i).is_some()).collect()
                }
                else if all.is_empty(){return Err(error("this call gives type arguments to a function that has no type parameters: write the call without `<...>`"));}
                else{return Err(error(format!("a call gives all of a function's type parameters or none: this one has {}{}, and {} {} given",listed(&all),
                    if !own.is_empty()&&own.len()<all.len(){format!(" (its own: {}; the others are its type's)",listed(&own))}else{String::new()},given.len(),if given.len()==1{"is"}else{"are"})));};
            for (&slot, &actual) in written.iter().zip(given) {
                let expected = scalar(slot);
                let found = self.argument_kind(actual);
                if expected != found {
                    let describe = |k: Option<&str>| match k {
                        Some(k) => format!("a const `{k}` argument"),
                        None => "a type argument".into(),
                    };
                    return Err(error(format!("parameter `{}` expects {}, got {}", sig.generics[slot], describe(expected), describe(found))));
                }
            }
        }
        Ok(written)
    }

    /// `this`: `Self` of a trait method called on a type parameter (`T.method(args)`), given.
    pub(super) fn infer_call(&mut self,sig:&Signature,args:&[a::Expr],expected:Option<Ty>,this:Option<Ty>,given:Option<Vec<Ty>>,depth:usize,visits:&mut usize)->Result<Vec<Ty>> {
        // An opening's brand is offered to its own call only: taken before the arguments are
        // read, so a call among them is not offered it.
        let fresh=self.fresh_for.take();
        if args.len()!=sig.params.len(){return Err(error("call argument count mismatch"));}
        let written = self.written_slots(sig, given.as_deref())?;
        if sig.generics.is_empty(){return Ok(vec![]);}
        let mut solved=vec![None;sig.generics.len()];
        solved[0]=this;
        if let Some(given)=given{for (slot,ty) in written.into_iter().zip(given){solved[slot]=Some(ty);}}
        // A fixed domain in the signature can determine the first
        // scalar in the program, before the layout table interns any.
        let size_conflict = if solved.iter().zip(&sig.bounds).any(|(ty, bounds)|
            ty.is_none() && crate::parser::const_generics::scalar_bound(bounds) == Some("U64")) {
            self.infer_sizes(sig, args, expected, &mut solved, depth, visits)?
        } else { None };
        // A scalar context may read the base of a refined associated
        // output. Select that output first, then convert the value in expect.
        let projected_scalar = !sig.projections.is_empty() && matches!(sig.result, Ty::Param{..})
            && expected.is_some_and(|t| matches!(t, Ty::Unsigned(_)) || self.layouts.refinement(t).is_some())
            && sig.projections.iter().any(|p|p.ty==sig.result);
        if let Some(t)=expected && !projected_scalar {self.unify_call_input(sig,true,sig.result,t,&mut solved).map_err(|e| {
            // `if !v.push_mut(...)`: the call gives a sum (a `Result`), and a plain value is wanted.
            let gives=self.layouts.nominal(sig.result).map(|n| n.split('@').next().unwrap_or(n).to_string());
            match (gives, matches!(t, Ty::Bool|Ty::Unsigned(_)|Ty::I64|Ty::F64)) {
                (Some(sum), true) if matches!(sig.result, Ty::Sum(_)) => {
                    let wanted = self.layouts.type_name(t).unwrap_or_else(|_| "value".to_string());
                    let arms = if sum == "Result" { " (`Ok:` and `Err(back):`)" } else { "" };
                    error(format!("this call gives a `{sum}`, where a `{wanted}` is wanted: `match` on it, with an arm for each variant{arms}"))
                }
                _ => e,
            }
        })?;}
        // Twice: first with a call among the arguments leaving a bare number open, so every
        // argument has its say; then, for what is still open, with the U64 default.
        // An argument that gave its type, with which its parameter's type is whole, has no more
        // to say: it is not read again on a later pass. (Read again with that type expected, the
        // left operand of each operator in a chain was typed twice at every level once the
        // result's type was a type parameter of its own, `Add<Rhs>`'s `Output`.)
        let mut settled=vec![false;args.len()];
        for open in [true, false] {
            let saved=self.open_numbers;
            self.open_numbers=open;
            let read=(||->Result<()>{loop {let before=solved.clone();
                for (at,(arg,pattern)) in args.iter().zip(&sig.params).enumerate(){
                    // A parameter whose type names no type parameter settles none: its argument
                    // is read against that type when the call is checked, as a plain call's is
                    // (so a literal given for a `&str` is one, in a generic method too).
                    if settled[at] || !self.layouts.names_parameter(*pattern,sig.definition,sig.generics.len()) { continue; }
                    let context=self.layouts.partial(*pattern,sig.definition,&solved)?;
                    if let Some(t)=self.infer_hint(arg,context,depth+1,visits)? {
                        // A brand conflict is placed at the argument, named by its type.
                        self.unify_call_input(sig,false,*pattern,t,&mut solved).map_err(|e| match e.message.strip_prefix("brand conflict: this comes from") {
                            Some(rest) => { let what=self.layouts.nominal(match t { Ty::Borrow{pointee,..}=>pointee.ty(), other=>other }).unwrap_or("value").to_string();
                                Diagnostic::new("W0402",arg.span.clone(),format!("this `{what}` comes from{rest}")) }
                            // Two of this function's own brands (`G`, `H`): name the argument's.
                            None if e.message.starts_with("generic type argument conflict") && self.brand_parameter_in(t).is_some() => {
                                let (what, name) = (self.layouts.nominal(match t { Ty::Borrow{pointee,..}=>pointee.ty(), other=>other }).unwrap_or("value").to_string(), self.brand_parameter_in(t).unwrap_or_default());
                                Diagnostic::new("W0402",arg.span.clone(),format!("this `{what}` is numbered by `{name}`, and what it is used with here by another brand: rows of different brands do not mix, even when the counts agree")) }
                            None => e })?;
                        settled[at]=self.layouts.partial(*pattern,sig.definition,&solved)?.is_some();
                    }
                }
                // What is settled gives its associated types (`I` gives `I.Item`), never the
                // other way round.
                if sig.generics.first().is_some_and(|name| name == "Self")
                    && let Some(Some(receiver)) = solved.first().copied()
                    && self.layouts.opaque_return_parts(receiver).is_some()
                    && let Some([bound]) = sig.bounds.first().map(Vec::as_slice)
                {
                    let name = crate::compiler::methods::bound_name(bound);
                    let candidates = self.layouts.opaque_trait_bounds(receiver, name)?;
                    let mut matching = candidates.iter().filter(|bound| {
                        bound.inputs.len() < solved.len() && bound.inputs.iter()
                            .zip(&solved[1..]).all(|(ty, known)| known.is_none_or(|known| known == *ty))
                    });
                    if let (Some(bound), None) = (matching.next(), matching.next()) {
                        for (slot, ty) in solved[1..].iter_mut().zip(&bound.inputs) {
                            *slot = Some(*ty);
                        }
                    }
                }
                self.project_into(sig,&mut solved)?;
                if solved==before{return Ok(());}
            }})();
            self.open_numbers=saved;
            read?;
            if solved.iter().all(Option::is_some){break;}
        }
        // A `Fresh` parameter: the brand new at this opening, and nothing else. One the arguments
        // or the expected type gave would be a second issue of a brand already in use.
        for (at, bounds) in sig.bounds.iter().enumerate() {
            if !bounds.iter().any(|b| b == "Fresh") { continue; }
            match (solved[at], fresh) {
                (None, Some(brand)) => { solved[at] = Some(brand); self.opened = true; }
                (Some(given), Some(brand)) if given == brand => self.opened = true,
                (Some(_), _) => return Err(error("a `Fresh` type parameter is given by an opening alone, never by an argument or by what the result is used as")),
                (None, None) => return Err(error("this call makes a new numbering each time it runs: open it as `brand value.method() as name:` and use what it gives inside that block")),
            }
        }
        // What the arguments leave open (before a bare number's U64, the last resort below), the use of the result may settle: a `match` whose arm
        // hands its variant's value to a `let` of a known type says what that variant holds.
        // The matched call itself: depth 0, or 1 for `Type.method(...)`, which is rewritten into a
        // call first. The outermost call reaches here before any call among its arguments.
        if let Some((variant,held))=if depth<=1{self.held.take()}else{None}{
            if solved.iter().any(Option::is_none){
                let arm=self.layouts.sum(sig.result).and_then(|sum|sum.names.iter().position(|name|*name==variant).map(|at|sum.arms[at]));
                let mut tried=solved.clone();
                if arm.is_some_and(|arm|self.layouts.unify(arm,held,sig.definition,&mut tried).is_ok()){solved=tried;}
            }
        }
        // Inside another call's reading of its arguments, a bare number stays open (above).
        if self.open_numbers && depth > 0 && solved.iter().any(Option::is_none) {
            // No number among the arguments is open: what is left may be fixed by a bound
            // alone (`R` in `F: WitchyFn1<I.Item, R>`, of `map(source, f)` given to another call).
            let whole = if args.iter().any(|arg| matches!(arg.kind, a::Expression::Integer(_))) { None } else {
                let mut tried = self.fixed_by_bounds(sig, solved.clone())?;
                self.project_into(sig, &mut tried)?;
                tried.iter().all(Option::is_some).then_some(tried)
            };
            match whole { Some(whole) => solved = whole, None => return Err(error("generic call has ambiguous type arguments")) }
        }
        // A trait's method called on a type with one impl of the trait: a bare number given for
        // one of the trait's own parameters takes that impl's argument (`d * 4` where `Duration`
        // has `Mul<U64>` alone, `T: Mul<U8>` for a type parameter). The impl is the type's only
        // one, found by the type. With several nothing is tried: the number is a U64, below,
        // and the impl for that is the one asked for.
        if solved.iter().any(Option::is_none) && sig.generics.first().is_some_and(|g| g == "Self") && let Some(Some(this)) = solved.first().copied()
            && let Some([bound]) = sig.bounds.first().map(Vec::as_slice) && let Some((trait_name, _)) = bound.split_once('<')
            && args.iter().any(|arg| matches!(arg.kind, a::Expression::Integer(_))) {
            let only = match this {
                Ty::Param { owner, index } if owner == self.definition => {
                    self.unique_inputs(index, trait_name).map(<[Ty]>::to_vec)
                }
                Ty::Param { .. } => None,
                _ => self.only_trait_arguments(trait_name, this)?,
            };
            if let Some(arguments) = only {
                for (arg, pattern) in args.iter().zip(&sig.params) {
                    if !matches!(arg.kind, a::Expression::Integer(_)) { continue; }
                    let Ty::Param { owner, index } = *pattern else { continue };
                    let at = index as usize;
                    if owner == sig.definition && at >= 1 && at <= arguments.len() && solved[at].is_none() { solved[at] = Some(arguments[at - 1]); }
                }
                self.project_into(sig, &mut solved)?;
            }
        }
        // A bare number settles nothing above; where a parameter is still open it is a U64, as a
        // number is everywhere no other type is asked for (`map.get(&7)`).
        if solved.iter().any(Option::is_none) {
            for (arg, pattern) in args.iter().zip(&sig.params) {
                let literal = match &arg.kind {
                    a::Expression::Integer(_) => Some(Ty::U64),
                    a::Expression::Unary("&", inner) if matches!(inner.kind, a::Expression::Integer(_)) =>
                        Pointee::from_ty(Ty::U64).map(|pointee| Ty::Borrow { mutable: false, pointee }),
                    _ => None,
                };
                let Some(literal) = literal else { continue };
                let mut tried = solved.clone();
                if self.layouts.unify(*pattern, literal, sig.definition, &mut tried).is_ok() { solved = tried; }
            }
            self.project_into(sig, &mut solved)?;
        }
        // A call trait's `call` on a type with several impls of it (`fn(U64) -> U64` beside
        // `fn(Bool) -> Bool`): the argument types are all known, and the one impl that takes
        // them says what it gives. Two that differ only in what they give leave it open.
        if solved.last().is_some_and(Option::is_none) && sig.generics.len()>=2 && sig.generics[0]=="Self" && let Some(Some(this))=solved.first().copied()
            && !matches!(this,Ty::Param{..}) && let Some([bound])=sig.bounds.first().map(Vec::as_slice)
            && (crate::compiler::methods::call_bound(bound)||crate::compiler::methods::once_bound(bound))
            && solved[..solved.len()-1].iter().all(Option::is_some) {
            let trait_name=crate::compiler::methods::bound_name(bound);
            if self.impls.blankets(trait_name).is_empty() {
                let last=solved.len()-1;
                let taken:Vec<Ty>=solved[1..last].iter().map(|t|t.expect("checked")).collect();
                let all=self.impl_trait_arguments(trait_name,this)?;
                let mut fits=all.iter().filter(|given|given.len()==last&&given[..last-1]==taken[..]);
                if let (Some(only),None)=(fits.next(),fits.next()) { solved[last]=Some(only[last-1]); }
            }
        }
        if solved.iter().any(Option::is_none) { solved=self.fixed_by_bounds(sig,solved)?; }
        // A trait method's own type parameters are the trait's arguments. Where `Self` is one of
        // this function's type parameters, its bound gives them (`F: WitchyFn1<U64, U64>` says
        // what `f.call(x)` returns), whatever the call's result is used for.
        if solved.iter().any(Option::is_none) && let Some(Some(Ty::Param { owner, index })) = solved.first().copied()
            && owner == self.definition && let Some([bound]) = sig.bounds.first().map(Vec::as_slice) && let Some((trait_name, _)) = bound.split_once('<') {
            if let Some(given) = self.unique_inputs(index, trait_name) {
                if given.len() + 1 == sig.generics.len() {
                    let mut tried = solved.clone();
                    let ok = given.iter().enumerate().all(|(at, t)| match tried[at + 1] { Some(found) => found == *t, None => { tried[at + 1] = Some(*t); true } });
                    if ok { solved = tried; }
                }
            }
        }
        self.project_into(sig, &mut solved)?;
        if solved.iter().any(Option::is_none) && let Some(name) = args.iter().find_map(|arg| match &arg.kind { a::Expression::Name(name) if !self.scope.contains_key(name) && self.signatures.contains_key(name) => Some(name), _ => None }) {
            let shown = name.split('@').next().unwrap_or(name);
            return Err(error(format!("`{shown}` is a function, not a value: pass a closure that calls it, as in `fn(n: U64) -> U64: {shown}(n)`")));
        }
        // `map.get(&name)` with `name` already a shared reference: `&&T`, which nothing implements.
        if solved.iter().any(Option::is_none) && let Some(name) = args.iter().find_map(|arg| match &arg.kind {
            a::Expression::Unary("&", inner) => match &inner.kind { a::Expression::Name(n) if self.scope.get(n).is_some_and(|l| matches!(l.ty, Ty::Borrow { .. })) => Some(n.clone()), _ => None },
            _ => None }) {
            return Err(error(format!("`{name}` is already a reference: pass `{name}`, not `&{name}`")));
        }
        // An argument with no type is usually why: its own error says more than the ambiguity
        // (`print("${v[0].eq(&k)}")` said nothing fixed `F`).
        // A call among them is looked into, not checked whole: without what it is used as, a
        // format's own call reads wrongly ("a format, not a Text").
        if solved.iter().any(Option::is_none) {
            for arg in args {
                if let Some(own) = self.untyped_error(arg) {
                    return Err(own);
                }
            }
        }
        // Name the type parameters nothing fixed, and how to fix them.
        if solved.iter().any(Option::is_none) {
            let open = solved.iter().zip(&sig.generics).filter(|(t, _)| t.is_none()).map(|(_, g)| format!("`{g}`")).collect::<Vec<_>>();
            if sig.required && solved.iter().zip(&sig.bounds).any(|(v, b)|
                    v.is_none() && crate::parser::const_generics::scalar_bound(b).is_some())
                && let Some(Some(ty)) = solved.first().copied()
                && let Some((name, _)) = self.signatures.iter().find(|(_,candidate)|candidate.definition == sig.definition)
                && let Some((head, method)) = name.split_once('.') {
                let mut heads = self.impl_trait_arguments(head, ty)?;
                for implementation in self.impls.blankets(head) {
                    let actual = implementation.arguments.iter()
                        .map(|&arg| self.layouts.partial(arg, IMPL, &[Some(ty)]))
                        .collect::<Result<Option<Vec<_>>>>()?;
                    if let Some(inputs) = actual { heads.push(inputs); }
                }
                let mut alternatives = Vec::new();
                for inputs in heads {
                    let args = inputs.iter().map(|&t| self.show_type(t)).collect::<Vec<_>>();
                    let option = format!("`{head}<{}>`", args.join(", "));
                    if !alternatives.contains(&option) { alternatives.push(option); }
                }
                if alternatives.len() > 1 {
                    return Err(error(format!("ambiguous method `{method}`: the receiver has {}. Supply a trait bound with its const arguments",
                        alternatives.join(" and "))));
                }
            }
            // What a call trait's `call` gives, of a type whose impls leave it open.
            if open.len()==1 && open[0]=="`WitchyResult`" {
                return Err(error("this call's result has no one type: two of the type's call impls take these arguments and give different types; name the type where the result is bound (`let x: U64 = ...`)"));
            }
            // A function given that does not take what the bound calls it with (`map` over
            // `Node<G>` items given `fn(n: U64) -> U64`): its bound fixed nothing, which is why.
            for (at, bounds) in sig.bounds.iter().enumerate() {
                let Some(Some(function)) = solved.get(at).copied() else { continue };
                let Some(nominal) = self.layouts.nominal(function).map(str::to_string) else { continue };
                for bound in bounds {
                    let Some((trait_name, _)) = bound.split_once('<') else { continue };
                    if !crate::compiler::methods::call_bound(trait_name) && !crate::compiler::methods::once_bound(trait_name) { continue; }
                    let Some(arguments) = self.only_trait_arguments(trait_name, function)? else { continue };
                    let written = self.bound_arguments(bound, sig.definition, &sig.generics, None)?;
                    if written.len() != arguments.len() { continue; }
                    let mut tried = solved.clone();
                    if written.iter().zip(&arguments).all(|(pattern, t)| self.layouts.unify(*pattern, *t, sig.definition, &mut tried).is_ok()) { continue; }
                    let has: Vec<String> = self.impls.own(trait_name, &nominal).iter().filter_map(|i| i.header.strip_prefix("impl ").and_then(|h| h.split_once(" for ")).map(|(implemented, _)| format!("`{implemented}`"))).collect();
                    if has.is_empty() { continue; }
                    return Err(error(format!("the function given here is {}, which is not what `{}` calls it with: its parameters take what the call gives them (for `map` and `filter`, the source's items)", has.join(", "), sig.generics[at])));
                }
            }
            if !open.is_empty() {
                return Err(error(format!("generic call has ambiguous type arguments: nothing given here fixes {}; name the type where the result is bound (`let x: Vec<U64> = ...`)", open.join(", "))));
            }
        }
        let solved=solved.into_iter().collect::<Option<Vec<_>>>().ok_or_else(||error("generic call has ambiguous type arguments"))?;
        if let Some(conflict) = size_conflict {
            for p in &sig.predicates {
                if p.name == "Witchy#Compare#eq" {
                    let (ty, args) = p.apply(self.layouts, sig.definition, &solved)?;
                    self.require_premise(p, ty, &args)?;
                }
            }
            return Err(conflict);
        }
        // A call trait's own `call`: `Self` bounded by exactly `WitchyFn<n><A0, .., R>` over the
        // method's other type parameters (closure.rs writes these traits).
        let call_trait=sig.generics.len()>=2&&sig.generics.first().is_some_and(|g|g=="Self")&&sig.bounds.first().is_some_and(|b|matches!(b.as_slice(),[only] if *only==format!("WitchyFn{}<{}>",sig.generics.len()-2,sig.generics[1..].join(", "))||(sig.generics.len()>2&&*only==format!("WitchyOnce{}<{}>",sig.generics.len()-2,sig.generics[1..].join(", ")))));
        for (i,(t,any)) in solved.iter().zip(&sig.any).enumerate(){
            if let Some(kind) = self.argument_kind(*t) {
                if crate::parser::const_generics::scalar_bound(&sig.bounds[i]) != Some(kind) {
                    return Err(error("a scalar argument is not a type argument"));
                }
                continue;
            }
            // A function type's parameter, or any type argument of a call trait's `call` (`Self`
            // may hold authority; an argument may be a reference), may be given authority.
            // Its result `R` (the last) is no reference: through the trait an argument and the
            // result are different parameters, so a reference result could outlive its loan.
            let callable=sig.generics[i].starts_with("#F")||(call_trait&&i+1<sig.generics.len());
            // An associated type (`I.Item`), whatever the impl gave it for this type.
            // Any type parameter may be given a value that holds a reference (a `'static` one
            // only values that borrow nothing, which the call's loans show). A function type's
            // own parameter (`f: fn(U64) -> U64`) takes one where it is held as a view. `Self` of
            // a trait's method is whatever implements the trait, a view too: the impl's own
            // method, which each instance calls, was checked as the type it is.
            let borrowed=true;
            let lasting=!self.layouts.may_borrow(Ty::Param{owner:sig.definition,index:i as u32});
            if !callable&&sig.generics[i].contains('.'){self.layouts.associated_argument(*t,*any,borrowed)?;continue;}
            // A function type whose result names no lifetime of the call (`F: fn(&mut T) -> R`)
            // is given no callable whose result borrows a reference argument: a call through
            // the bound has that argument free again (calls/named.rs, `per_call_references`).
            if !(sig.required && i == 0) {
                for bound in &sig.bounds[i] {
                    let family = crate::compiler::methods::bound_name(bound);
                    if !(crate::compiler::methods::call_bound(bound) || crate::compiler::methods::once_bound(bound)) { continue; }
                    let _ = family;
                    self.function_type_given(*t, bound, &sig.generics)?;
                }
            }
            // Work to run once (`W: WitchyOnce0<()>`, a task's): it takes over what it holds,
            // authority included, and the bound says so; `wasm-caps` follows it.
            // A `!Move` type, where the parameter says `?Move` (calls/named.rs refuses it elsewhere):
            // the generic code holds its values only behind references.
            if self.layouts.immovable_type(*t) {
                if sig.bounds[i].iter().any(|b| b == "?Move") { continue; }
                let shown = self.moveless(*t);
                return Err(error(format!("`{shown}` is `!Move`, given for the type parameter `{}`, which does not say `?Move`: generic code may move a value of its type parameter unless it says so (`{}: ?Move`)", sig.generics[i], sig.generics[i])));
            }
            if sig.bounds[i].iter().any(|b|crate::compiler::methods::once_bound(b)){self.layouts.work_argument(*t,*any,!lasting)?;continue;}
            // `str` itself, held only as `&Q`: `map.get(text)` (Rust's `?Sized` key).
            if !callable && *any && self.layouts.unsized_str(*t) && self.layouts.only_lent(&sig.params,sig.result,sig.definition,i as u32) { continue; }
            if !callable&&*any&&sig.bounds[i].iter().any(|b|crate::compiler::methods::call_bound(b))&&self.layouts.authority_in(*t,0){self.layouts.held_call_argument(*t,borrowed)?;continue;}
            if call_trait&&i>0&&i+1<sig.generics.len()&&sig.bounds[0].iter().any(|b|crate::compiler::methods::call_bound(b)){self.layouts.call_argument(*t,*any)?}
            else if callable{self.layouts.callable_argument(*t,*any,!lasting)?}else{
                self.layouts.function_argument(*t,*any,borrowed).map_err(|refusal|if refusal.message==crate::compiler::semantic_types::NOT_BORROWED{
                    let name=&sig.generics[i];
                    if name.starts_with('#'){refusal}else{error(format!("{} (here `{name}`)",crate::compiler::semantic_types::NOT_BORROWED))}
                }else{refusal})?
            }
        }
        Ok(solved)
    }
    /// The type of `e`, when it can be read without checking it. Within one inference (the
    /// outermost `infer_hint` or `method_call` call and everything under it) nothing it reads
    /// changes: no name comes into scope, nothing is moved or lent. So the answer for the same
    /// expression with the same expected type is the answer it gave before, and is given
    /// again without the work: `method_call` writes an operator on a program's type as a call
    /// and that call's arguments are read again at every level, which made a chain of n
    /// operators take about 3^n steps. The two counters that bound one inference are advanced
    /// by what the work would have advanced them, so every limit is met exactly where it was;
    /// only `hint_work`, the steps actually taken, is smaller.
    pub(super) fn infer_hint(&mut self,e:&a::Expr,expected:Option<Ty>,depth:usize,visits:&mut usize)->Result<Option<Ty>> {
        let chain=visits as *const usize;
        // An opening is found by the address of its expression: read as written, never recalled.
        // A name or a literal is read in one step: nothing to save, and no copy of it is kept.
        if self.opening.is_some() || self.fresh_for.is_some()
            || matches!(e.kind,a::Expression::Name(_)|a::Expression::Integer(_)|a::Expression::Float(_)|a::Expression::Bool(_)|a::Expression::Unit) {
            if self.hinting>0&&self.hint_chain==chain { self.hint_reach=self.hint_reach.max(depth); }
            return self.infer_hint_once(e,expected,depth,visits);
        }
        if self.hinting==0 { self.hint_memo.clear(); }
        let key=(e.span.start,e.span.end);
        if let Some(found)=self.hint_memo.get(&key).and_then(|answers|answers.iter().find(|answer|answer.expected==expected&&answer.expr==*e)) {
            let (result,steps,reach)=(found.result,found.steps,found.reach);
            #[cfg(debug_assertions)]
            if std::env::var_os("WITCHY_DEBUG_HINT_SHADOW").is_some() {
                // A development build can read every recalled answer again and compare.
                let saved=(std::mem::take(&mut self.hint_memo),self.hint_work,self.hinting,self.hint_chain,self.hint_reach,self.operands);
                let mut again=0;
                // It may take a sixty-fourth of a function's work, so a long chain is given up soon.
                (self.hinting,self.hint_work)=(u32::MAX/2,HINT_WORK-HINT_WORK/64);
                let fresh=self.infer_hint_plain(e,expected,0,&mut again);
                // Read again with nothing recalled, a long chain takes the steps it used to, and
                // meets the bound on a function's work: that is no answer to compare.
                let unread=matches!(&fresh,Err(e) if e.message.starts_with("type inference work limit"));
                assert!(unread||matches!(&fresh,Ok(ty) if *ty==result)&&again==steps,"recalled {result:?} in {steps} steps, read again {fresh:?} in {again}: {:?}",e.span);
                (self.hint_memo,self.hint_work,self.hinting,self.hint_chain,self.hint_reach,self.operands)=saved;
            }
            // The limits of one inference, exactly as the work would have met them.
            *visits+=steps;
            if depth+reach>120||*visits>4096{return Err(error("generic inference complexity limit"));}
            self.hint_work=self.hint_work.saturating_add(1);
            if self.hint_work>HINT_WORK{return Err(Diagnostic::new("W0401",e.span.clone(),HINT_WORK_MESSAGE));}
            if self.hinting>0&&self.hint_chain==chain { self.hint_reach=self.hint_reach.max(depth+reach); }
            self.operands=None;
            return Ok(result);
        }
        let outer=(self.hint_chain,self.hint_reach);
        let same=self.hinting>0&&outer.0==chain;
        self.hinting+=1;
        (self.hint_chain,self.hint_reach)=(chain,depth);
        let before=*visits;
        let result=self.infer_hint_once(e,expected,depth,visits);
        let (steps,reach)=(*visits-before,self.hint_reach.saturating_sub(depth));
        (self.hint_chain,self.hint_reach)=(outer.0,if same{outer.1.max(self.hint_reach)}else{outer.1});
        self.hinting-=1;
        // Only an answer: a refusal may be a limit, which depends on where it was asked.
        if let Ok(ty)=&result { self.hint_memo.entry(key).or_default().push(Hinted{expr:e.clone(),expected,result:*ty,steps,reach}); }
        result
    }
    /// `infer_hint` with nothing recalled, for the comparison a development build can make.
    #[cfg(debug_assertions)]
    fn infer_hint_plain(&mut self,e:&a::Expr,expected:Option<Ty>,depth:usize,visits:&mut usize)->Result<Option<Ty>> {
        let saved=self.opening;
        // With an opening set nothing is recalled or kept; this address is no expression's.
        self.opening=Some((std::ptr::NonNull::<a::Expr>::dangling().as_ptr() as *const a::Expr,Ty::Unit));
        let result=self.infer_hint_once(e,expected,depth,visits);
        self.opening=saved;
        result
    }
    /// Constraint gathering only: no Flow, loans, counters, source evaluation or argument recheck.
    fn infer_hint_once(&mut self,e:&a::Expr,expected:Option<Ty>,depth:usize,visits:&mut usize)->Result<Option<Ty>> {
        if let Some((call, brand)) = self.opening && std::ptr::eq(call, e) { self.fresh_for = Some(brand); }
        if let a::Expression::Call(callee, args) = &e.kind && matches!(&callee.kind, a::Expression::Name(n) if n == crate::parser::OPENING) {
            let [inner] = args.as_slice() else { return Err(error("an opening opens one value")); };
            let brand = self.opening_brand(e, inner);
            let saved = self.opening.replace((inner as *const a::Expr, brand));
            let hint = self.infer_hint(inner, expected, depth, visits);
            self.opening = saved; self.fresh_for = None;
            return hint;
        }
        *visits+=1;if depth>120||*visits>4096{return Err(error("generic inference complexity limit"));}
        // Every step on this function counts, whichever call started it: the counters above
        // start again inside `method_call`, so they do not bound the work as a whole.
        self.hint_work=self.hint_work.saturating_add(1);
        if self.hint_work>HINT_WORK{return Err(Diagnostic::new("W0401",e.span.clone(),HINT_WORK_MESSAGE));}
        self.operands=None;
        if Self::past_index(e)&&let Some(through)=self.past_element(e)?{return self.infer_hint(&through,expected,depth+1,visits);}
        if let Some((call,name,types))=self.typed_call(e)?{
            if let Some(ty) = self.sized_constructor(&call, &name, &types, expected, depth, visits)? { return Ok(Some(ty)); }
            return Ok(self.with_types(&e.span,name,types,|this|this.infer_hint(&call,expected,depth+1,visits))?.0);
        }
        if let Some(call)=self.static_call(e)?{return self.infer_hint(&call,expected,depth+1,visits);}
        if let Some(call)=self.method_call(e)?{return self.infer_hint(&call,expected,depth+1,visits);}
        // Set by that call, for this expression, or not at all.
        let operands=self.operands.take().filter(|(of,_,_)|std::ptr::eq(*of,e));
        if let Some(explicit)=self.through(e){return self.infer_hint(&explicit,expected,depth+1,visits);}
        if let Some(inner)=self.collapsed(e,expected){return self.infer_hint(inner,expected,depth+1,visits);}
        if let Some(text)=self.lent_literal(e){return Ok(Some(text));}
        // Slice operations (docs/design-slices.md): `a.slice()`, `s.part(..)`, `s.at(..)`, `s.len()`.
        if let a::Expression::Call(callee,args)=&e.kind && let a::Expression::Field(receiver,method)=&callee.kind && matches!(method.as_str(),"slice"|"slice_mut"|"part"|"part_proved"|"split_at"|"split_at_mut"|"at"|"cell"|"len"|"as_bytes"|"read_le64"|"index"|"#walk"|"#walk_mut"|"#counted") {
            let receiver_ty=self.infer_hint(receiver,None,depth+1,visits)?;
            let array=receiver_ty.map(|t| match t { Ty::Borrow{pointee,..} if matches!(method.as_str(),"slice"|"slice_mut"|"len") => pointee.ty(), t => t }).and_then(|t| match self.layouts.get(t).map(|a| a.kind.clone()) { Some(Kind::Array(element,_))=>Some(element), _=>None });
            match (method.as_str(),receiver_ty,array) {
                ("slice"|"slice_mut",_,Some(element)) if args.is_empty() => { let Ty::Slice(id)=self.layouts.slice_of(element)? else { unreachable!() }; return Ok(Some(Ty::Borrow{mutable:method=="slice_mut",pointee:Pointee::Slice(id)})); }
                ("part"|"part_proved",Some(t @ Ty::Borrow{pointee:Pointee::Slice(_),..}),_) => return Ok(Some(t)),
                ("split_at"|"split_at_mut",Some(t @ Ty::Borrow{pointee:Pointee::Slice(_),..}),_) => return Ok(Some(self.layouts.anonymous(vec![("0".into(),t),("1".into(),t)])?)),
                ("read_le64",Some(Ty::Borrow{pointee:Pointee::Slice(id),..}),_) if !self.layouts.is_str(id) && self.layouts.slice_element(id) == Ty::Unsigned(Scalar::U8) => return Ok(Some(Ty::U64)),
                ("len",Some(Ty::Borrow{pointee:Pointee::Slice(_),..}),_) | ("len",_,Some(_)) => return Ok(Some(Ty::U64)),
                ("as_bytes", Some(Ty::Borrow { pointee: Pointee::Slice(id), .. }), _) if self.layouts.is_str(id) => {
                    let Ty::Slice(bytes) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                    return Ok(Some(Ty::Borrow { mutable: false, pointee: Pointee::Slice(bytes) }));
                }
                ("index"|"#counted",Some(Ty::Borrow{pointee:Pointee::Slice(id),..}),_) => return Ok(Some(self.layouts.slice_element(id))),
                ("#walk_mut",Some(Ty::Borrow{pointee:Pointee::Slice(id),mutable:true}),_) => { let Some(pointee)=Pointee::from_ty(self.layouts.slice_element(id)) else { return Ok(None) }; return Ok(Some(Ty::Borrow{mutable:true,pointee})); }
                ("#walk",Some(Ty::Borrow{pointee:Pointee::Slice(id),mutable:false}),_) => { let Some(pointee)=Pointee::from_ty(self.layouts.slice_element(id)) else { return Ok(None) }; return Ok(Some(Ty::Borrow{mutable:false,pointee})); }
                ("cell",Some(Ty::Borrow{pointee:Pointee::Slice(id),mutable}),_) => { let Some(pointee)=Pointee::from_ty(self.layouts.slice_element(id)) else { return Ok(None) }; return Ok(Some(Ty::Borrow{mutable,pointee})); }
                ("at",Some(Ty::Borrow{pointee:Pointee::Slice(id),mutable}),_) => { let Some(pointee)=Pointee::from_ty(self.layouts.slice_element(id)) else { return Ok(None) }; return Ok(Some(self.layouts.result([Ty::Borrow{mutable,pointee},Ty::U64])?)); }
                _ => {}
            }
        }
        Ok(match &e.kind {
            a::Expression::Integer(_)=>expected.filter(|t|matches!(t,Ty::Unsigned(_)|Ty::I64)),
            a::Expression::Float(_)=>Some(Ty::F64),
            // `F64.sqrt(x)` and the other F64 calls give an F64; `bits` a U64 and `to_i64` an I64.
            a::Expression::Call(callee,_) if matches!(&callee.kind, a::Expression::Field(r,m) if matches!(&r.kind, a::Expression::Name(n) if n=="F64") && matches!(m.as_str(),"from_bits"|"from_u64"|"from_i64"|"sqrt"|"abs"|"floor")) && !self.scope.contains_key("F64") => Some(Ty::F64),
            // (The comment named these two, but they had no line: `F64.to_i64(x).magnitude()` was
            // refused as a method on an unknown type.)
            a::Expression::Call(callee,_) if matches!(&callee.kind, a::Expression::Field(r,m) if matches!(&r.kind, a::Expression::Name(n) if n=="F64") && m=="to_i64") && !self.scope.contains_key("F64") => Some(Ty::I64),
            a::Expression::Call(callee,_) if matches!(&callee.kind, a::Expression::Field(r,m) if matches!(&r.kind, a::Expression::Name(n) if n=="F64") && m=="bits") && !self.scope.contains_key("F64") => Some(Ty::U64),
            a::Expression::Unary("-",v)=>if matches!(self.infer_hint(v,None,depth+1,visits)?,Some(Ty::F64)){Some(Ty::F64)}else{Some(Ty::I64)},
            a::Expression::Bool(_)=>Some(Ty::Bool),a::Expression::Unit=>Some(Ty::Unit),
            // A local, or a variant holding nothing (`Dot`) of one type.
            a::Expression::Name(n)=>self.scope.get(n).map(|l|l.ty).or_else(|| self.layouts.variant(n,expected).ok().map(|(t,_)|t)),
            a::Expression::Unary("move",v)=>self.infer_hint(v,expected,depth+1,visits)?,
            a::Expression::Unary("*",v) if !matches!(v.kind,a::Expression::Name(_))=>self.infer_hint(v,None,depth+1,visits)?.and_then(|t|if let Ty::Borrow{pointee,..}=t{Some(pointee.ty())}else{None}),
            a::Expression::Unary("*",v)=>self.borrowed(v).ok().and_then(|l|if let Ty::Borrow{pointee,..}=l.ty{Some(pointee.ty())}else{None}),
            a::Expression::Unary(op @ ("&"|"&mut"),v)=>self.infer_hint(v,None,depth+1,visits)?.and_then(Pointee::from_ty).map(|pointee|Ty::Borrow{mutable:*op=="&mut",pointee}),
            a::Expression::Unary("!",_)=>Some(Ty::Bool),
            a::Expression::Field(v,n)=>{let t=self.infer_hint(v,None,depth+1,visits)?.map(|t|match t{Ty::Borrow{pointee,..} if matches!(v.kind,a::Expression::Field(..)|a::Expression::Call(..))=>pointee.ty(),t=>t});t.and_then(|t|self.layouts.get(t)).and_then(|r|r.fields.iter().find(|f|f.name==*n)).map(|f|f.ty)},
            a::Expression::Index(v,_)=>{let t=self.infer_hint(v,None,depth+1,visits)?.map(|t|match t{Ty::Borrow{pointee,..} if matches!(v.kind,a::Expression::Field(..)|a::Expression::Call(..))=>pointee.ty(),t=>t});t.and_then(|t|self.layouts.get(t)).and_then(|a|if let Kind::Array(t,_)=a.kind{Some(t)}else{None})},
            a::Expression::Binary(op,a,b)=>if matches!(*op,"+"|"-"|"*"|"/"|"%"|"&"|"|"|"^"){
                // With nothing expected these are the two types `method_call` read just now.
                if let (None,Some((_,left,right)))=(expected,operands) { left.or(right) }
                else {
                    let left=self.infer_hint(a,expected,depth+1,visits)?;
                    // A program's type computes through its operator trait, and the result is
                    // that impl's `Output`, which need not be the operand's type (`later -
                    // earlier` of two instants is a duration): read from the call it stands for.
                    let through=match *op { "+"=>Some(("Add","add")), "-"=>Some(("Sub","sub")), "*"=>Some(("Mul","mul")), "/"=>Some(("Div","div")), "%"=>Some(("Rem","rem")), "&"=>Some(("BitAnd","bitand")), "|"=>Some(("BitOr","bitor")), "^"=>Some(("BitXor","bitxor")), _=>None };
                    let output=match (left,through) {
                        (Some(Ty::Aggregate(_)|Ty::Sum(_)),Some((operator_trait,method))) if self.signatures.contains_key(&format!("{operator_trait}.{method}")) => {
                            let at=|kind| a::Expr{kind,span:e.span.clone()};
                            let callee=at(a::Expression::Field(Box::new(at(a::Expression::Name(operator_trait.into()))),method.into()));
                            self.infer_hint(&at(a::Expression::Call(Box::new(callee),vec![(**a).clone(),(**b).clone()])),None,depth+1,visits).ok().flatten()
                        }
                        _ => None,
                    };
                    match output { Some(output)=>Some(output), None=>{ let right=self.infer_hint(b,expected,depth+1,visits)?; left.or(right) } }
                }
            }else if matches!(*op,"<<"|">>"){
                // The amount is a U64; the result has the shifted value's type.
                self.infer_hint(a,expected,depth+1,visits)?
            }else{Some(Ty::Bool)},
            a::Expression::Unary("~",v)=>self.infer_hint(v,expected,depth+1,visits)?,
            // A literal is a `&str` unless a `Text` is asked for (text_literal.rs).
            a::Expression::Call(..) if self.literal(e) && !expected.is_some_and(|t| self.layouts.nominal(t)==Some("Text")) => self.layouts.known_str_borrow(),
            a::Expression::Call(callee,args)=>match &callee.kind {
                a::Expression::Name(n) if !self.scope.contains_key(n)=>{
                    if let Some(sig)=self.signatures.get(&self.function_named(n)){
                        let this=self.static_self(n,&e.span);
                        let given=self.written_types(n,&e.span);
                        match self.infer_call(sig,args,expected,this,given,depth+1,visits){
                            Ok(subs)=>Some(self.layouts.substitute(sig.result,sig.definition,&subs)?),
                            Err(e) if expected.is_none() && needs_context(&e)=>None,
                            Err(e)=>return Err(e),
                        }
                    }else if let Ok((t,_))=self.layouts.variant(n,expected){
                        // `Square(2)`: the sum a variant of one type builds (`Square(2).before(&a)`).
                        Some(t)
                    }else if let Some(t)=self.closure_type(n)?{
                        Some(t)
                    }else{match self.layouts.constructor(n,expected){
                        Ok(t)=>Some(t),
                        Err(_)=>{let mut fields=Vec::with_capacity(args.len());for arg in args{
                            let hint=self.infer_hint(arg,None,depth+1,visits)?;
                            if n.starts_with("Format#") && let a::Expression::Name(name)=&arg.kind && matches!(hint,Some(Ty::Borrow{pointee,..}) if !self.layouts.properties(pointee.ty()).copy) {
                                return Err(error(format!("`${{{name}}}`: a format holds a copy of each value, and `{name}` refers to one that is not copied (a String, a Vec): write it with `console.write_string({name})`, or show it on its own")));
                            }
                            // A format holds what a shared reference to a Copy value points at (`expr_inner`).
                            fields.push(if n.starts_with("Format#")&&self.copied_through(arg){hint.map(|t|match t{Ty::Borrow{pointee,..}=>pointee.ty(),other=>other})}else{hint});
                        }let given=self.closure_given(n);self.layouts.constructed_from(n,&fields,&given)?}
                    }}
                },
                a::Expression::Field(receiver,method) if matches!(&receiver.kind,a::Expression::Name(n) if n=="memory"&&!self.scope.contains_key("memory")||n==crate::parser::generator::MEMORY)=>{
                    match method.as_str(){
                        "wrapping_add" => if let Some(pointer) = args.first() { self.infer_hint(pointer, expected, depth+1, visits)? } else { None },
                        "try_box" if expected.is_none() => match args.as_slice() {
                            [_, item] => self.infer_hint(item, None, depth+1, visits)?
                                .map(|ty| self.layouts.box_result(ty)).transpose()?,
                            _ => None,
                        },
                        "try_allocate"|"try_grow"|"empty_allocation"|"null_ptr"|"chunks"|"try_box"|"try_box_with"|"box_from_word"=>expected,"ptr_address"|"address"|"fresh_position"|"box_into_word"|"ask"|"pause_forwarded"=>Some(Ty::U64),
                        "get_unchecked"|"take_unchecked"=>if let Some(arg)=args.first(){self.buffer_argument(arg).ok().map(|id|self.layouts.element_layouts()[id as usize].element)}else{None},
                        "init_unchecked"|"exchange"|"init"|"release"|"move_prefix_unchecked"|"copy_into_unchecked"|"take_prefix_unchecked"|"discard_range_unchecked"|"fill_unchecked"|"init_word_unchecked"|"init_slice_unchecked"=>Some(Ty::Unit),
                        "read_word_unchecked"=>Some(Ty::U64),
                        _=>None,
                    }
                },
                a::Expression::Field(receiver,method) if matches!(&receiver.kind,a::Expression::Name(n) if n=="U64") && !self.scope.contains_key("U64") && Bits::word_method(method).is_some()=>Some(self.word_method_types(Bits::word_method(method).unwrap().0)?.1),
                a::Expression::Field(receiver,method) if matches!(&receiver.kind,a::Expression::Name(n) if n=="I64")&&!self.scope.contains_key("I64")=>match method.as_str(){"from_bits"=>Some(Ty::I64),"bits"=>Some(Ty::U64),_=>None},
                a::Expression::Field(receiver, method)
                    if matches!(&receiver.kind, a::Expression::Name(name) if name == "Usize") && !self.scope.contains_key("Usize") =>
                    match method.as_str() {
                        "checked" => self.layouts.unsigned("Usize").map(Ty::Unsigned),
                        "max" | "to_u64" => Some(Ty::U64),
                        _ => None,
                    },
                a::Expression::Field(_,method) if method=="to_u64"=>Some(Ty::U64),
                a::Expression::Field(receiver,method) if method=="truncate"=>match &receiver.kind{a::Expression::Name(name)=>self.layouts.unsigned(name).map(Ty::Unsigned),_=>None},
                a::Expression::Field(_,method) if method=="print_int"||method=="print_byte"||method=="print_word"||method=="print_bytes"=>Some(Ty::Unit),
                a::Expression::Field(receiver,method) if matches!(&receiver.kind,a::Expression::Name(n) if n=="provider")&&!self.scope.contains_key("provider")&&crate::compiler::host::HostOp::public(method).is_some()=>Some(Ty::U64),
                a::Expression::Field(receiver,method) if method.starts_with("raw_")||matches!(method.as_str(),"now_ms"|"next_u64")=>{
                    let on=match self.infer_hint(receiver,None,depth+1,visits)? { Some(Ty::Host(h)|Ty::Borrow{pointee:Pointee::Host(h),..})=>Some(h), _=>None };
                    on.and_then(|h|crate::compiler::host::HostOp::method(method,h)).map(|(_,_,out)|match out {
                        crate::compiler::host::Out::Nothing=>Ty::Unit, crate::compiler::host::Out::Number=>Ty::U64, crate::compiler::host::Out::Handle(h)=>Ty::Host(h) })
                },
                a::Expression::Field(_,method) if (method=="next_byte"||method=="next_run")&&args.is_empty() || method=="next_bytes"&&args.len()==1=>Some(Ty::U64),_=>None,
            },
            a::Expression::Record(fields)=>{let mut found=vec![];
                for(label,value)in fields{
                    // A bare literal takes the type it would have as a binding.
                    let literal=match &value.kind{a::Expression::Integer(_)=>Some(Ty::U64),a::Expression::Bool(_)=>Some(Ty::Bool),_=>None};
                    match self.infer_hint(value,None,depth+1,visits)?.or(literal){Some(t)=>found.push((label.clone(),t)),None=>return Ok(None)}}
                self.layouts.anonymous(found).ok()},
            a::Expression::Array(values)=>{let context=expected.and_then(|t|self.layouts.get(t)).and_then(|a|if let Kind::Array(t,_) =a.kind{Some(t)}else{None});
                let mut element=context;for v in values{element=element.or(self.infer_hint(v,context,depth+1,visits)?.map(|t|self.stored_text(t)));}
                if element.is_none() && !self.open_numbers && !values.is_empty()
                    && values.iter().all(|v| matches!(v.kind, a::Expression::Integer(_))) {
                    element = Some(Ty::U64);
                }
                if let Some(t)=element{Some(self.layouts.array(t,values.len() as u64)?)}else{None}},
            a::Expression::Repeat(v,n)=>{let context=expected.and_then(|t|self.layouts.get(t)).and_then(|a|if let Kind::Array(t,_) =a.kind{Some(t)}else{None});
                let literal = (!self.open_numbers && matches!(v.kind, a::Expression::Integer(_))).then_some(Ty::U64);
                if let Some(t)=self.infer_hint(v,context,depth+1,visits)?.or(literal){let count=self.layouts.repetition(n,self.definition,self.generics)?;Some(self.layouts.array_by(t,count)?)}else{None}},_=>None,
        })
    }
}
impl Checker<'_> {
    /// `t`, given for a type parameter bounded by a function type whose result names no lifetime
    /// of the call: its `call` gives no reference argument back (Rust: "implementation is not
    /// general enough"), and the caller's own type parameter is bounded the same way.
    /// `t`, given where a function type is a bound (a function's own type parameter, or an
    /// impl's): held to that function type's lifetimes.
    pub(super) fn function_type_given(&self, t: Ty, bound: &str, generics: &[String]) -> Result<()> {
        let family = crate::compiler::methods::bound_name(bound);
        self.ties_given(t, family, bound, generics)?;
        if super::lifetimes::result_names_call_lifetime(bound) { self.call_lifetime_given(t, family) } else { self.per_call_given(t, family, bound) }
    }
    /// `t`, given for a function-type bound that takes a `&mut` (`F: fn(&mut Slot<&U64>, &U64)
    /// -> U64`): its `call` writes into what that argument points at nothing the bound does not
    /// tie to it. Each lifetime the bound leaves elided is its own at every call, so a `call`
    /// that writes another argument there, or what the function value holds, is less general
    /// than the bound, and a caller through the bound has the argument free when the call
    /// returns while the place still holds it (Rust: "implementation is not general enough";
    /// review of stage 5, `c16`). What the bound ties (a lifetime or type parameter named in
    /// both, `fn(&mut Slot<&'a U64>, &'a U64)`) the caller holds to the place.
    fn ties_given(&self, t: Ty, family: &str, bound: &str, generics: &[String]) -> Result<()> {
        let Ok(a::Type::Named(_, arguments)) = crate::parser::parse_type(bound) else { return Ok(()) };
        let count = arguments.len().saturating_sub(1);
        // What a written type names that a call cannot choose: lifetimes and type parameters.
        let names_in = |t: &a::Type, generics: &[String]| -> BTreeSet<String> {
            t.render().split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\'' || c == '.')).filter(|w| !w.is_empty())
                .filter(|w| (w.starts_with('\'') && *w != "'_") || generics.iter().any(|g| g == w || w.split('.').next() == Some(g.as_str())))
                .map(str::to_string).collect()
        };
        let named = |t: &a::Type| names_in(t, generics);
        let inside = |t: &a::Type| match t { a::Type::Borrow { inner, .. } => named(inner), other => named(other) };
        let tied = |i: usize, j: usize| { let (a, b) = (inside(&arguments[i]), named(&arguments[j])); a.iter().any(|n| b.contains(n)) };
        let refuse = |written: usize, from: Option<usize>| {
            let what = match from { Some(j) => format!("its argument {}", j + 1), None => "what the function value itself holds".to_string() };
            let fix = if from.is_some() { "name one lifetime in both places of the function type (`fn(&mut Slot<&'a T>, &'a T)`)" } else { "name the value's lifetime where the function type's argument holds it (`F: fn(&mut Slot<&'a T>)`)" };
            error(format!("implementation is not general enough: this function value's `call` may write {what} into what its argument {} points at, and the function type it is given for (`{}`) leaves their lifetimes apart, so a caller through it has that free again when the call returns while the place still holds it: {fix}, or give a function value that does not write it there", written + 1, shown_function_type(&arguments)))
        };
        let t = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
        if let Ty::Param { owner, index } = t && owner == self.definition {
            if !arguments[..count].iter().any(|a| matches!(a, a::Type::Borrow { mutable: true, .. })) { return Ok(()); }
            // The caller's own type parameter: the function type it is bounded by ties no more.
            for own in self.bounds.get(index as usize).into_iter().flatten().filter(|b| crate::compiler::methods::bound_name(b) == family) {
                let Ok(a::Type::Named(_, theirs)) = crate::parser::parse_type(own) else { continue };
                if theirs.len() != arguments.len() { continue; }
                let mine = |t: &a::Type| names_in(t, &self.generics);
                let their_named = |t: &a::Type| match t { a::Type::Borrow { inner, .. } => mine(inner), other => mine(other) };
                for i in (0..count).filter(|i| matches!(theirs[*i], a::Type::Borrow { mutable: true, .. })) {
                    let place = their_named(&theirs[i]);
                    for j in (0..count).filter(|j| *j != i) {
                        if place.iter().any(|n| mine(&theirs[j]).contains(n)) && !tied(i, j) { return Err(refuse(i, Some(j))); }
                    }
                }
            }
            return Ok(());
        }
        let Some(owner) = self.layouts.nominal(t) else { return Ok(()) };
        // A closure's `call` is the compiler's, checked as it is written (its body is held to
        // its own elided lifetimes).
        if owner.contains('#') { return Ok(()); }
        let method = if family.starts_with("WitchyOnce") { "call_once" } else { "call" };
        for (_, s) in self.signatures.implementations(owner, method) {
            // Each place of the `call` (`Reading::invariant`, read by variance): an argument
            // written `&mut`, and the function value itself where what it reaches changes
            // through `&` (a `GhostCell`, a `Shared`) or it holds a `&mut` (review of the variance
            // stage: `impl<'a> fn(&'a U64) for Job<'a, G>` storing its argument in its cell, given
            // for `fn(&U64)`, whose argument is each call's).
            for (p, _) in &s.reading.invariant {
                // Invariant only through a type parameter (`&self` of `Same<T>`, `T: Eq`): what
                // the body could write there is a value of that parameter its caller gave.
                if s.reading.generic_only.contains(p) && !(*p >= 1 && matches!(arguments.get(*p - 1), Some(a::Type::Borrow { mutable: true, .. }))) { continue; }
                let Some(place) = s.reading.places.get(*p) else { continue };
                for l in place {
                    let q = l.parameter();
                    if q == *p || s.reading.statics.contains(l) { continue; }
                    if *p == 0 {
                        // The value itself keeps the argument: the bound must name its lifetime
                        // (one the value's type can name too), not leave it each call's.
                        if q >= 1 && q - 1 < count && named(&arguments[q - 1]).is_empty() {
                            return Err(error(format!("implementation is not general enough: this function value's `call` may keep its argument {q} in what the value itself reaches, and the function type it is given for (`{}`) leaves that argument's lifetime each call's own, so a caller through it has the argument free again when the call returns while the value still holds it: name the lifetime in the function type (`fn(&'a T)`), or give a function value that does not keep it", shown_function_type(&arguments))));
                        }
                        continue;
                    }
                    let i = *p - 1;
                    if i >= count { continue; }
                    if q == 0 { if inside(&arguments[i]).is_empty() { return Err(refuse(i, None)); } continue; }
                    if q - 1 < count && !tied(i, q - 1) { return Err(refuse(i, Some(q - 1))); }
                }
            }
        }
        Ok(())
    }
    fn per_call_given(&self, t: Ty, family: &str, bound: &str) -> Result<()> {
        // The arguments the bound writes as references: those a call through it has free again.
        // One whose written lifetime the result names too (`fn(&'a U64) -> &'a U64`) stays lent.
        let referenced: Vec<usize> = match crate::parser::parse_type(bound) { Ok(a::Type::Named(_, arguments)) => {
            let result = arguments.last().cloned().unwrap_or(a::Type::Unit);
            arguments.iter().enumerate().take(arguments.len().saturating_sub(1)).filter(|(_, t)| matches!(t, a::Type::Borrow { .. }) && !super::lifetimes::result_names_argument_lifetime(t, &result)).map(|(k, _)| k + 1).collect()
        } _ => Vec::new() };
        if referenced.is_empty() { return Ok(()); }
        // Whether what argument `i`'s reference points at may hold a reference whose lifetime the
        // bound leaves elided (each call's own).
        let written = crate::parser::parse_type(bound).ok();
        let inner_elided = |i: usize| match &written { Some(a::Type::Named(_, arguments)) => match arguments.get(i - 1) {
            Some(a::Type::Borrow { inner, .. }) => { let shown = inner.render(); shown.contains('&') && !shown.contains('\'') || shown.contains('<') && !shown.contains('\'') || shown.contains("'_") }
            _ => true,
        }, _ => true };
        let refuse = || error("lifetime may not live long enough: this function value gives back a reference it is given (its result borrows an argument), and the function type it is given for gives a result whose type is fixed outside the call (`F: fn(&T) -> R`), which cannot borrow what one call is lent: return what the argument points at, or give the function type a result that names the argument's lifetime (`fn(&T) -> &U`)");
        let t = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
        if let Ty::Param { owner, index } = t && owner == self.definition {
            if self.bounds.get(index as usize).into_iter().flatten().any(|b| crate::compiler::methods::bound_name(b) == family && super::lifetimes::result_names_call_lifetime(b)) { return Err(refuse()); }
            return Ok(());
        }
        let Some(owner) = self.layouts.nominal(t) else { return Ok(()) };
        let method = if family.starts_with("WitchyOnce") { "call_once" } else { "call" };
        for (_, s) in self.signatures.implementations(owner, method) {
            // What the argument points at holds is lent for the call too, unless the bound names
            // its lifetime in the result: given back, it is refused as the reference itself is.
            if referenced.iter().any(|i| matches!(s.params.get(*i), Some(Ty::Borrow { .. })) && s.reading.positions.iter().flatten().any(|l| *l == Lifetime::Own(*i) || (matches!(l, Lifetime::Inner(p) | Lifetime::Part(p, _) if p == i) && inner_elided(*i)))) { return Err(refuse()); }
        }
        Ok(())
    }
    /// `t`, given for a type parameter bounded by a function type whose result names the call's
    /// lifetime (`F: fn(&T) -> &U`): its `call` gives nothing the value itself holds (Rust:
    /// "implementation is not general enough"; a closure's elided result is its argument's, and
    /// one that gives a capture there is refused where it is written).
    fn call_lifetime_given(&self, t: Ty, family: &str) -> Result<()> {
        let refuse = || error("lifetime may not live long enough: this function value gives a result that may borrow what it holds, and the function type it is given for gives a result borrowed from one call's arguments only (`F: fn(&T) -> &U`): give a function value whose result borrows its argument, or name the value's lifetime in the function type's result");
        let t = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
        if let Ty::Param { owner, index } = t && owner == self.definition {
            if self.bounds.get(index as usize).into_iter().flatten().any(|b| crate::compiler::methods::bound_name(b) == family && !super::lifetimes::result_names_call_lifetime(b)) { return Err(refuse()); }
            return Ok(());
        }
        let Some(owner) = self.layouts.nominal(t) else { return Ok(()) };
        let method = if family.starts_with("WitchyOnce") { "call_once" } else { "call" };
        for (_, s) in self.signatures.implementations(owner, method) {
            if s.reading.positions.iter().flatten().any(|l| l.parameter() == 0) { return Err(refuse()); }
        }
        Ok(())
    }
}
/// `fn(A, B) -> R` of a function-type bound's arguments, result last.
fn shown_function_type(arguments: &[a::Type]) -> String {
    let (result, taken) = arguments.split_last().map_or((String::from("()"), &arguments[..0]), |(r, t)| (r.render(), t));
    format!("fn({}) -> {result}", taken.iter().map(|t| t.render()).collect::<Vec<_>>().join(", "))
}
