use super::diagnostics::read_only;
use super::*;

impl Checker<'_> {
    /// Whether an operand is plainly a number or a Bool: a literal, or a name, field or call
    /// whose type is known with no inference (`hint`). Such an operand has no operator trait.
    fn plain_operand(&self, operand: &a::Expr) -> bool {
        matches!(operand.kind, a::Expression::Integer(_) | a::Expression::Float(_))
            || self.hint(operand).is_some_and(|ty| matches!(ty, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool))
    }
    /// The function of a trait's own method `method` (`Trait#method`, parser.rs
    /// `default_function`) for a value of type `owner`: of the one trait with such a method
    /// that the type implements. A trait with type parameters has none found this way: its
    /// arguments are not written at a method call.
    fn provided(&mut self, owner: Ty, method: &str, at: &std::ops::Range<usize>) -> Result<Option<String>> {
        let Some(writing) = self.defaults.get(method) else { return Ok(None) };
        // A blanket implementation can supply an extension to a
        // generic receiver. Check its premises before admitting it.
        let traits: Vec<String> = writing.iter().filter(|of|
            !self.signatures.contains_key(&crate::compiler::methods::name(of, method))
            || (matches!(owner, Ty::Param { .. }) && !self.impls.blankets(of).is_empty())
        ).cloned().collect();
        let mut found = Vec::new();
        for of in traits {
            if self.impls.inputs(&of).unwrap_or(0) == 0 && self.satisfies(owner, &of, &[]).is_ok() { found.push(of); }
        }
        match found.as_slice() {
            [] => Ok(None),
            [only] => {
                let key = crate::compiler::methods::name(only, method);
                Ok(Some(if self.signatures.contains_key(&key) { key }
                    else { crate::parser::default_function(only, method) }))
            }
            [first, second, ..] => {
                let shown = |name: &str| name.split('@').next().unwrap_or(name).to_string();
                Err(Diagnostic::new("W0401", at.clone(), format!("two traits give this type a method `{method}`, `{}` and `{}`: call the one meant as `Trait.{method}(value, ...)`", shown(first), shown(second))))
            }
        }
    }
    /// Whether `ty` is a reference whose own type has an operator (`impl Add<&Big> for &Big`).
    fn reference_operator(&self, operator_trait: &str, ty: Option<Ty>) -> bool {
        ty.filter(|ty| matches!(ty, Ty::Borrow { .. })).is_some_and(|ty| self.layouts.impl_owner(ty)
            .is_some_and(|owner| self.impls.own(operator_trait, &owner).iter().any(|i| i.given(self.layouts, ty).is_some())))
    }
    /// The method `method` that `impl<T> Trait for &T` (or for `&mut T`) gives this reference.
    fn reference_method(&mut self, ty: Ty, method: &str, given: usize, at: &std::ops::Range<usize>) -> Result<Option<String>> {
        let Some(owner) = self.layouts.impl_owner(ty).map(std::borrow::Cow::into_owned) else { return Ok(None) };
        let own = crate::compiler::methods::name(&owner, method);
        if self.signatures.contains_key(&own) { return Ok(Some(own)); }
        self.trait_method_of(&owner, method, false, Some((ty, given)), at)
    }
    /// What `expr` is written out as, when it is a method call or an operator that is one. An
    /// inference of its own when nothing else is open (`infer_hint`): what it reads of one
    /// operand it need not read again for the call it writes.
    pub(super) fn method_call(&mut self, expr: &a::Expr) -> Result<Option<a::Expr>> {
        if self.hinting == 0 { self.hint_memo.clear(); }
        let nearer = self.nearest_receiver(expr);
        let expr = nearer.as_ref().unwrap_or(expr);
        self.hinting += 1;
        let written = self.method_call_once(expr);
        self.hinting -= 1;
        Ok(written?.or(nearer))
    }
    /// `q.name()` or `q[i]` of a `q: &&Point`: called on `*q`, the reference nearest the value.
    /// A shared one is copied; a `&mut` stays in its slot and is lent on from there (`held_unique`).
    fn nearest_receiver(&self, expr: &a::Expr) -> Option<a::Expr> {
        let receiver = match &expr.kind {
            a::Expression::Call(callee, _) => match &callee.kind { a::Expression::Field(receiver, _) => receiver, _ => return None },
            a::Expression::Index(receiver, _) => receiver,
            _ => return None,
        };
        let a::Expression::Name(name) = &receiver.kind else { return None };
        let Ty::Borrow { mut pointee, .. } = self.scope.get(name)?.ty else { return None };
        let mut nearest = receiver.clone();
        while let Ty::Borrow { pointee: inner, .. } = pointee.ty() {
            nearest = Box::new(a::Expr { kind: a::Expression::Unary("*", nearest), span: receiver.span.clone() });
            pointee = inner;
        }
        // An array's element is a place, reached as a field is (`through`).
        let array = matches!(expr.kind, a::Expression::Index(..)) && self.layouts.get(pointee.ty()).is_some_and(|a| matches!(a.kind, Kind::Array(..)));
        if array || matches!(nearest.kind, a::Expression::Name(_)) { return None; }
        let kind = match &expr.kind {
            a::Expression::Call(callee, arguments) => {
                let a::Expression::Field(_, method) = &callee.kind else { unreachable!("matched above") };
                a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(nearest, method.clone()), span: callee.span.clone() }), arguments.clone())
            }
            a::Expression::Index(_, at) => a::Expression::Index(nearest, at.clone()),
            _ => unreachable!("matched above"),
        };
        Some(a::Expr { kind, span: expr.span.clone() })
    }
    /// `v[i]` in `for i in a..v.len():` (iteration.rs `COUNTED`) on a container `v` that is not a
    /// slice: the method `m` such that `v[i]` may be read as `v.m()[i]` with no test, or None,
    /// and `v[i]` is the container's `index` as before. All of these must hold, each read from
    /// what is written (`Shape`), never from a name of a type:
    ///
    /// - `v` is a name bound once (a parameter or a `let`), of the container's type or a `&` to
    ///   it: in the loop it is the value whose `len()` ended the range, unchanged, since a
    ///   shared reference or an immutable binding lets nothing write it;
    /// - its `index(c, i)` is `return c.m()[i]` and nothing else: `v[i]` *is* the element `i`
    ///   of the slice `v.m()` returns, read with a test against that slice's length;
    /// - its `len(c)` is `return c.p` for a path `p` of fields and methods called with no
    ///   argument (`(*c).length`, `c.items.len()`), the value that ended the range;
    /// - `m` takes `&` to the container, requires nothing, returns a `&[T]` (read as copies),
    ///   may be called from here, and has an `ensures result.len() == c.p` (or `== c.len()`),
    ///   proved with `m` like any other `ensures`: a clause reads a method only as the field
    ///   its one-line body returns, so `c.p` there is the number `len` returned.
    ///
    /// So at the read, `i` is below the end the range read, which is `v`'s `f` then and now,
    /// which is the length of the slice `v.m()` gives: the slice read's test cannot fail, and
    /// the read is the one `index` makes, written in place. A user type named like the
    /// library's `Vec` with another `index` keeps its own (`slices/counted-renamed.wy`).
    ///
    /// `hoisted`: `v` is a `&` (so making the slice lends nothing new) and `m`'s body is one
    /// `return` of fields, literals and `memory.` operations only, under a proof, or forwards to
    /// such a method of a field (`straight`): it runs no loop and no other call, so it ends;
    /// under its proof it cannot trap; given only `&` it changes nothing; and `v` is the same
    /// value at every read. So `v.m()` made once, after the
    /// range's start and end, is the slice each read would make (`COUNTED_IN`).
    fn counted_container(&self, receiver: &a::Expr) -> Option<(String, bool)> {
        let a::Expression::Name(name) = &receiver.kind else { return None };
        let local = self.scope.get(name)?;
        if local.mutable { return None; }
        let owner_ty = match local.ty { Ty::Borrow { pointee, mutable: false } => pointee.ty(), Ty::Borrow { .. } => return None, other => other };
        let owner = self.layouts.nominal(owner_ty)?;
        let method = |name: &str| self.signatures.get(&crate::compiler::methods::name(owner, name));
        let shared = |sig: &Signature| matches!(sig.params.first(), Some(Ty::Borrow { mutable: false, pointee }) if self.layouts.nominal(pointee.ty()) == Some(owner));
        let (index, len) = (method("index")?, method("len")?);
        let slice = index.shape.slice_index.clone()?;
        let field = len.shape.projection.clone()?;
        let made = method(&slice)?;
        if !shared(index) || !shared(len) || !shared(made) || made.params.len() != 1 || made.requires { return None; }
        if !made.public && !self.may_reach(made.module, Some(owner)) { return None; }
        let Ty::Borrow { mutable: false, pointee } = made.result else { return None };
        // Its elements are read as copies, as `index` returns them: the slice's own counted read
        // asks that of the element type at this call.
        let Ty::Slice(_) = pointee.ty() else { return None };
        let measured = made.shape.result_length.as_ref()?;
        let hoisted = matches!(local.ty, Ty::Borrow { mutable: false, .. }) && self.straight(owner_ty, &slice, 0);
        (*measured == field || measured.as_slice() == ["len()"]).then_some((slice, hoisted))
    }
    /// Whether the method of this name on `owner` (taking `&` to it and nothing else) runs to its
    /// end without a trap, a write or a loop, on any value: its body is `Shape::straight` under
    /// its own proof, or forwards (`Shape::forwards`) to such a method of one of its fields.
    fn straight(&self, owner: Ty, method: &str, depth: u32) -> bool {
        if depth > 4 { return false; }
        let Some(name) = self.layouts.nominal(owner) else { return false };
        let Some(sig) = self.signatures.get(&crate::compiler::methods::name(name, method)) else { return false };
        if sig.requires || !matches!(sig.params.as_slice(), [Ty::Borrow { mutable: false, .. }]) { return false; }
        if sig.shape.straight { return sig.contracted; }
        let Some((fields, next)) = &sig.shape.forwards else { return false };
        let mut ty = owner;
        for field in fields {
            let Some(record) = self.layouts.get(ty) else { return false };
            if !matches!(record.kind, Kind::Record(_)) { return false; }
            let Some(found) = record.fields.iter().find(|f| f.name == *field) else { return false };
            ty = found.ty;
        }
        self.straight(ty, next, depth + 1)
    }
    fn method_call_once(&mut self, expr: &a::Expr) -> Result<Option<a::Expr>> {
        if let a::Expression::Call(callee, arguments) = &expr.kind
            && let a::Expression::Field(receiver, method) = &callee.kind
            && matches!(&receiver.kind, a::Expression::Name(name) if name == "str")
            && method == "from_utf8_bytes"
            && !self.scope.contains_key("str")
        {
            let function = a::Expr {
                kind: a::Expression::Name("#str_from_bytes".into()),
                span: callee.span.clone(),
            };
            return Ok(Some(a::Expr {
                kind: a::Expression::Call(Box::new(function), arguments.clone()),
                span: expr.span.clone(),
            }));
        }
        if let a::Expression::Call(callee, arguments) = &expr.kind
            && matches!(&callee.kind, a::Expression::Name(name) if name == "str_from_bytes")
            && !self.scope.contains_key("str_from_bytes")
            && !self.signatures.contains_key("str_from_bytes")
        {
            let function = a::Expr {
                kind: a::Expression::Name("#str_from_bytes".into()),
                span: callee.span.clone(),
            };
            return Ok(Some(a::Expr {
                kind: a::Expression::Call(Box::new(function), arguments.clone()),
                span: expr.span.clone(),
            }));
        }
        // `c.#walked_at(i)` (iteration.rs `WALKED_AT`): `c.at(i)` of a slice, or of a type that
        // implements `Walk`; of an array, its slice's. `#walked_at_mut` gives `&mut` elements: a
        // unique slice's `at` does, and `at_mut` of a type that implements `WalkMut`.
        if let a::Expression::Call(callee, arguments) = &expr.kind
            && let a::Expression::Field(receiver, method) = &callee.kind && matches!(method.as_str(), crate::compiler::iteration::WALKED_AT | crate::compiler::iteration::WALKED_AT_MUT) {
            let changing = method == crate::compiler::iteration::WALKED_AT_MUT;
            let held = self.hint(receiver).or_else(|| self.call_hint(receiver));
            let slice = matches!(held, Some(Ty::Borrow { pointee: Pointee::Slice(_), mutable }) if mutable || !changing);
            let ty = held.map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other });
            let array = ty.is_some_and(|ty| self.layouts.get(ty).is_some_and(|a| matches!(a.kind, Kind::Array(..))));
            if !slice && !array && !ty.is_some_and(|ty| self.satisfies(ty, if changing { "WalkMut" } else { "Walk" }, &[]).is_ok()) {
                let written = if changing { a::Expr { kind: a::Expression::Unary("&mut", receiver.clone()), span: receiver.span.clone() } } else { (**receiver).clone() };
                return Err(self.not_walked(&written, ty, false));
            }
            let of = |receiver: &a::Expr, method: &str| a::Expr { kind: a::Expression::Field(Box::new(receiver.clone()), method.into()), span: callee.span.clone() };
            let receiver = &if array { Box::new(a::Expr { kind: a::Expression::Call(Box::new(of(receiver, if changing { "slice_mut" } else { "slice" })), Vec::new()), span: receiver.span.clone() }) } else { receiver.clone() };
            let method = if changing && !slice && !array { "at_mut" } else { "at" };
            let at = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(receiver.clone(), method.into()), span: callee.span.clone() }), arguments.clone()), span: expr.span.clone() };
            return Ok(Some(self.method_call(&at)?.unwrap_or(at)));
        }
        // `v.#counted_view()` (iteration.rs `COUNTED_IN`): the slice `v.m()` when the counted read
        // may use one made before the loop (`hoisted`), else `0`, which runs nothing.
        if let a::Expression::Call(callee, arguments) = &expr.kind && arguments.is_empty()
            && let a::Expression::Field(receiver, method) = &callee.kind && method == crate::compiler::iteration::COUNTED_VIEW {
            let view = self.counted_container(receiver).filter(|(_, hoisted)| *hoisted).map(|(slice, _)|
                a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(receiver.clone(), slice), span: callee.span.clone() }), Vec::new()), span: expr.span.clone() });
            // No unit local: a number nothing reads.
            let view = view.unwrap_or(a::Expr { kind: a::Expression::Integer(0), span: expr.span.clone() });
            return Ok(Some(self.method_call(&view)?.unwrap_or(view)));
        }
        // `v.#counted_in(i, view)`: `view[i]`, read with no test, when the loop made `view` a slice
        // of `v`'s elements; else `v.#counted(i)`.
        if let a::Expression::Call(callee, arguments) = &expr.kind && let [at, view] = arguments.as_slice()
            && let a::Expression::Field(receiver, method) = &callee.kind && method == crate::compiler::iteration::COUNTED_IN {
            let sliced = match self.hint(view) { Some(Ty::Borrow { pointee: Pointee::Slice(id), mutable: false }) => self.layouts.properties(self.layouts.slice_element(id)).copy, _ => false };
            let target = if sliced { view.clone() } else { (**receiver).clone() };
            let read = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(target), crate::compiler::iteration::COUNTED.into()), span: callee.span.clone() }), vec![at.clone()]), span: expr.span.clone() };
            return Ok(Some(self.method_call(&read)?.unwrap_or(read)));
        }
        // `s.#counted(i)` (iteration.rs `COUNTED`) is read untested on a shared slice of Copy
        // elements; on anything else it is `s[i]` (a Vec could shrink; a `&mut` slice is written
        // through in the same statements).
        if let a::Expression::Call(callee, arguments) = &expr.kind && let [at] = arguments.as_slice()
            && let a::Expression::Field(receiver, method) = &callee.kind && method == crate::compiler::iteration::COUNTED {
            let shared = match self.hint(receiver).or_else(|| self.call_hint(receiver)) { Some(Ty::Borrow { pointee: Pointee::Slice(id), mutable: false }) => Some(id), _ => None };
            if shared.is_some_and(|id| self.layouts.properties(self.layouts.slice_element(id)).copy) { return Ok(None); }
            // A container whose `v[i]` is, as written, an element of a slice one of its methods
            // returns, a slice that method's proved `ensures` says is as long as `v.len()`:
            // `v[i]` is that slice's element, read untested (`counted_container`).
            if let Some((slice, _)) = self.counted_container(receiver) {
                let call = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(receiver.clone(), slice), span: receiver.span.clone() }), Vec::new()), span: receiver.span.clone() };
                let read = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(call), crate::compiler::iteration::COUNTED.into()), span: callee.span.clone() }), vec![at.clone()]), span: expr.span.clone() };
                return Ok(Some(self.method_call(&read)?.unwrap_or(read)));
            }
            let index = a::Expr { kind: a::Expression::Index(receiver.clone(), Box::new(at.clone())), span: expr.span.clone() };
            return Ok(Some(self.method_call(&index)?.unwrap_or(index)));
        }
        // `map.get(&keys[at])`: an argument `&v[i]` of a container (not an array or a slice) is
        // `v.cell(i)` before the call's type parameters are inferred, as it is anywhere else; read
        // as an element first, it asked for a copy of a `String` (found writing a lookup benchmark).
        if let a::Expression::Call(callee, arguments) = &expr.kind && matches!(callee.kind, a::Expression::Field(..)) {
            let container = |this: &mut Self, arg: &a::Expr| matches!(&arg.kind, a::Expression::Unary("&" | "&mut", inner)
                if matches!(&inner.kind, a::Expression::Index(v, _) if !matches!(this.hint(v), Some(Ty::Borrow { pointee: Pointee::Slice(_), .. }))));
            if arguments.iter().any(|arg| container(self, arg)) {
                let mut changed = false;
                let mut rewritten = Vec::with_capacity(arguments.len());
                for arg in arguments {
                    let celled = if container(self, arg) { self.celled(arg)? } else { None };
                    match celled {
                        Some(call) => { changed = true; rewritten.push(call); }
                        None => rewritten.push(arg.clone()),
                    }
                }
                if changed {
                    let call = a::Expr { kind: a::Expression::Call(callee.clone(), rewritten), span: expr.span.clone() };
                    return Ok(Some(self.method_call(&call)?.unwrap_or(call)));
                }
            }
        }
        // `value[at]` on anything but a fixed array is `value.index(at)`: the type's own method
        // says what reading at a position means, and what happens when there is nothing there.
        if let a::Expression::Index(receiver, at) = &expr.kind {
            // An array behind a reference no name holds is read as its slice (`held_array`).
            let held = self.held_slice(receiver, false).map(Box::new);
            if held.is_none() && self.array_receiver(receiver)? { return Ok(None); }
            let receiver = held.as_ref().unwrap_or(receiver);
            let callee = a::Expr { kind: a::Expression::Field(receiver.clone(), "index".into()), span: expr.span.clone() };
            let call = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![(**at).clone()]), span: expr.span.clone() };
            return Ok(Some(self.method_call(&call)?.unwrap_or(call)));
        }
        // `points[i].x`, `v[i].a.b`: the fields of what `index` gives, when the indexed value is
        // not a fixed array (whose element is a place, read in place).
        if let a::Expression::Field(base, name) = &expr.kind && matches!(base.kind, a::Expression::Field(..) | a::Expression::Index(..)) {
            let mut root = &**base;
            while let a::Expression::Field(inner, _) = &root.kind { root = inner; }
            if let a::Expression::Index(receiver, _) = &root.kind && !self.array_receiver(receiver)? {
                let inner = self.method_call(base)?.unwrap_or_else(|| (**base).clone());
                return Ok(Some(a::Expr { kind: a::Expression::Field(Box::new(inner), name.clone()), span: expr.span.clone() }));
            }
        }
        // `a == b` on anything but numbers and Bools is `a.eq(&b)`, from the type's `Eq`; `a != b`
        // is `!a.eq(&b)`. An operand that is a reference is passed as it is.
        if let a::Expression::Binary(op @ ("==" | "!="), left, right) = &expr.kind {
            let mut visits = 0;
            let left_ty = self.infer_hint(left, None, 0, &mut visits)?;
            let right_ty = self.infer_hint(right, None, 0, &mut visits)?;
            let plain = |ty: Option<Ty>| match ty { Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()), other => other }
                .is_none_or(|ty| matches!(ty, Ty::Unsigned(_) | Ty::Bool | Ty::I64 | Ty::F64 | Ty::Unit) || self.layouts.refinement(ty).is_some());
            if plain(left_ty) && plain(right_ty) { return Ok(None); }
            // A String beside a Text literal, either way round: `text.equivalent(&string)`, the
            // library's `Equivalent<String> for Text` (a String has no `eq` taking a Text).
            let named_as = |ty: Option<Ty>, name: &str| match ty { Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()), other => other }
                .is_some_and(|ty| self.layouts.record_name(ty) == Some(name) || (name == "str" && self.layouts.nominal(ty) == Some("str")));
            // A Text beside borrowed UTF-8: compared as two `&str`.
            let as_str = |e: &a::Expr| a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(e.clone()), "as_str".into()), span: e.span.clone() }), vec![]), span: e.span.clone() };
            let deref = |e: &a::Expr, ty: Option<Ty>| if matches!(ty, Some(Ty::Borrow { .. })) { a::Expr { kind: a::Expression::Unary("*", Box::new(e.clone())), span: e.span.clone() } } else { e.clone() };
            let mixed = if named_as(left_ty, "Text") && named_as(right_ty, "str") { Some((as_str(&deref(left, left_ty)), (**right).clone())) }
                else if named_as(left_ty, "str") && named_as(right_ty, "Text") { Some(((**left).clone(), as_str(&deref(right, right_ty)))) } else { None };
            if let Some((l, r)) = mixed {
                let compared = a::Expr { kind: a::Expression::Binary(op, Box::new(l), Box::new(r)), span: expr.span.clone() };
                return Ok(Some(self.method_call(&compared)?.unwrap_or(compared)));
            }
            let textual = |ty: Option<Ty>| named_as(ty, "Text") || named_as(ty, "str");
            let text_and_string = if textual(left_ty) && named_as(right_ty, "String") { Some((left, right, right_ty)) }
                else if named_as(left_ty, "String") && textual(right_ty) { Some((right, left, left_ty)) } else { None };
            if let Some((text, string, string_ty)) = text_and_string {
                let argument = if matches!(string_ty, Some(Ty::Borrow { .. })) { (**string).clone() }
                    else { a::Expr { kind: a::Expression::Unary("&", string.clone()), span: string.span.clone() } };
                let callee = a::Expr { kind: a::Expression::Field(text.clone(), "equivalent".into()), span: expr.span.clone() };
                let call = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![argument]), span: expr.span.clone() };
                let call = self.method_call(&call)?.unwrap_or(call);
                return Ok(Some(if *op == "==" { call } else { a::Expr { kind: a::Expression::Unary("!", Box::new(call)), span: expr.span.clone() } }));
            }
            // `Dot == a`: a variant written bare on the left would read as `Dot.eq`, a type's method
            // (review); compared the other way round, both being names that do nothing when read.
            let bare_variant = |e: &a::Expr| matches!(&e.kind, a::Expression::Name(n) if !self.scope.contains_key(n) && self.layouts.is_variant(n));
            // Both bare (`Dot == Dot`): nothing says the type but the variant, so the call names it.
            if bare_variant(left) && bare_variant(right) && let a::Expression::Name(n) = &left.kind && let Some(sum) = self.layouts.plain_sum_of_variant(n) {
                let reference = |e: &a::Expr| a::Expr { kind: a::Expression::Unary("&", Box::new(e.clone())), span: e.span.clone() };
                let callee = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name(sum), span: left.span.clone() }), "eq".into()), span: expr.span.clone() };
                let call = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![reference(left), reference(right)]), span: expr.span.clone() };
                let call = self.method_call(&call)?.unwrap_or(call);
                return Ok(Some(if *op == "==" { call } else { a::Expr { kind: a::Expression::Unary("!", Box::new(call)), span: expr.span.clone() } }));
            }
            // Reading a bare variant does nothing, so which side runs first does not matter; nor does
            // reading a local, which says the type a left side with none of its own lacks
            // (`Just(3) == m`, a generic sum's value built with nothing to say its `T`).
            let swap = (bare_variant(left) && !bare_variant(right))
                || (left_ty.is_none() && right_ty.is_some() && matches!(&right.kind, a::Expression::Name(n) if self.scope.contains_key(n)));
            // The right side says the type: `Shape.eq(&left, &right)`, the operands in the order
            // written (a hand-written `Eq` need not be symmetric). Compared the other way round only
            // when the type's name does not find it.
            let typed = match right_ty { Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()), other => other };
            if swap && let Some(name) = typed.and_then(|t| self.layouts.declared_name(t)) {
                let reference = |e: &a::Expr, ty: Option<Ty>| if matches!(ty, Some(Ty::Borrow { .. })) { e.clone() } else { a::Expr { kind: a::Expression::Unary("&", Box::new(e.clone())), span: e.span.clone() } };
                let callee = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name(name), span: left.span.clone() }), "eq".into()), span: expr.span.clone() };
                let call = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![reference(left, None), reference(right, right_ty)]), span: expr.span.clone() };
                let call = self.method_call(&call)?.unwrap_or(call);
                return Ok(Some(if *op == "==" { call } else { a::Expr { kind: a::Expression::Unary("!", Box::new(call)), span: expr.span.clone() } }));
            }
            let (left, right, left_ty, right_ty) = if swap { (right, left, right_ty, left_ty) } else { (left, right, left_ty, right_ty) };
            // Two references are compared by what they point at, whose `eq` takes the right one as it
            // is; where only the reference's own type has one (`impl Eq for &Only`), it is lent.
            let of_reference = match left_ty {
                Some(reference @ Ty::Borrow { pointee, .. }) if self.layouts.nominal(pointee.ty()).is_some_and(|owner| self.method_named(owner, "eq").is_none()) =>
                    self.reference_method(reference, "eq", 1, &expr.span)?.is_some(),
                _ => false,
            };
            let argument = if matches!(right_ty, Some(Ty::Borrow { .. })) && !of_reference { (**right).clone() }
                else { a::Expr { kind: a::Expression::Unary("&", right.clone()), span: right.span.clone() } };
            let callee = a::Expr { kind: a::Expression::Field(left.clone(), "eq".into()), span: expr.span.clone() };
            let call = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![argument]), span: expr.span.clone() };
            let call = self.method_call(&call)?.unwrap_or(call);
            return Ok(Some(if *op == "==" { call } else { a::Expr { kind: a::Expression::Unary("!", Box::new(call)), span: expr.span.clone() } }));
        }
        // `a + b`, `a - b`, `a * b` on values that are not both numbers: `Add.add(a, b)` and so on,
        // from `Add<Rhs>`, `Sub<Rhs>`, `Mul<Rhs>` (library/wasm-ops.wy): the impl is the one for
        // the left operand's type with the right operand's as `Rhs`, and the result is its
        // `Output`. `a < b` is `a.before(&b)`, `a > b` is `b.before(&a)`, `a <= b` is
        // `!b.before(&a)` and `a >= b` is `!a.before(&b)`, from `Before`. Two numbers keep their
        // own operators.
        // `-value`, `~value` and `!value` on a value that is no number or Bool: `Neg.neg(value)`
        // and `Not.not(value)` (library/wasm-ops.wy), through the trait by name as below.
        if let a::Expression::Unary(op @ ("-" | "~" | "!"), inner) = &expr.kind {
            let definition = self.definition;
            // Nearly every operand is a number or a Bool, which what is in scope says at once.
            if self.plain_operand(inner) { return Ok(None); }
            let held = self.infer_hint(inner, None, 0, &mut 0)?;
            if held.is_some_and(|ty| self.layouts.refinement(ty).is_some()) { return Ok(None); }
            let (operator_trait, method) = if *op == "-" { ("Neg", "neg") } else { ("Not", "not") };
            if !held.is_some_and(|ty| matches!(ty, Ty::Aggregate(_) | Ty::Sum(_)) || matches!(ty, Ty::Param { owner, .. } if owner == definition)) && !self.reference_operator(operator_trait, held) { return Ok(None); }
            let span = expr.span.clone();
            let callee = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name(operator_trait.into()), span: span.clone() }), method.into()), span: span.clone() };
            let call = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![(**inner).clone()]), span };
            self.operator = true;
            let written = self.method_call(&call);
            self.operator = false;
            return Ok(Some(written?.unwrap_or(call)));
        }
        if let a::Expression::Binary(op @ ("+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | "<" | "<=" | ">" | ">="), left, right) = &expr.kind {
            // Two numbers keep their own operator. For the operators a number has always had
            // alone, what is in scope says so at once, with no inference (`+`, `-`, `*` and the
            // comparisons go on, as what is read here is kept for the call's own reading).
            if matches!(*op, "/" | "%" | "&" | "|" | "^" | "<<" | ">>") && self.plain_operand(left) && self.plain_operand(right) { return Ok(None); }
            let mut visits = 0;
            let left_ty = self.infer_hint(left, None, 0, &mut visits)?;
            let right_ty = self.infer_hint(right, None, 0, &mut visits)?;
            let scalar = |ty| self.layouts.refinement(ty).map_or(ty, |(_,base)| base);
            let left_ty = left_ty.map(scalar);
            let right_ty = right_ty.map(scalar);
            let arithmetic = !matches!(*op, "<" | "<=" | ">" | ">=");
            // A comparison of a type with a three-way order (`Ord`, library/wasm-order.wy) is
            // that order's: a type parameter bound by it, or a type that implements it.
            let definition = self.definition;
            let ordered = !arithmetic && self.signatures.contains_key("Ord.lt") && match left_ty.map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty }) {
                Some(Ty::Param { owner, index }) if owner == definition => self.bounds[index as usize].iter().any(|bound| crate::compiler::methods::bound_name(bound) == "Ord"),
                Some(ty @ (Ty::Aggregate(_) | Ty::Sum(_))) => self.select("Ord", ty, &[])?.is_some(),
                _ => false,
            };
            let (operator_trait, operator_method) = match *op {
                "+" => ("Add", "add"), "-" => ("Sub", "sub"), "*" => ("Mul", "mul"), "/" => ("Div", "div"), "%" => ("Rem", "rem"),
                "&" => ("BitAnd", "bitand"), "|" => ("BitOr", "bitor"), "^" => ("BitXor", "bitxor"), "<<" => ("Shl", "shl"), ">>" => ("Shr", "shr"),
                _ => ("Before", "before"),
            };
            let references = self.reference_operator(operator_trait, left_ty);
            // A value of a program's type; for an operator that computes, one of a type parameter
            // of this function too, whose bound says what it adds (`T: Add<T, Output = T>`).
            let own = |ty: Option<Ty>| ty.is_some_and(|ty| matches!(ty, Ty::Aggregate(_) | Ty::Sum(_)) || ((arithmetic || ordered) && matches!(ty, Ty::Param { owner, .. } if owner == definition)));
            if !own(left_ty) && !own(right_ty) && !ordered && !references {
                if matches!(*op, "+" | "-" | "*") { self.operands = Some((expr as *const a::Expr, left_ty, right_ty)); }
                return Ok(None);
            }
            let literal = |e: &a::Expr| matches!(e.kind, a::Expression::Integer(_) | a::Expression::Float(_));
            let number = |ty: Option<Ty>, e: &a::Expr| literal(e) || ty.is_some_and(|ty| matches!(ty, Ty::Unsigned(_) | Ty::I64 | Ty::F64));
            // A number beside a `Result` (`total - I64.from(n)`): the number is inside it.
            for (ty, side, other, operand) in [(left_ty, "left", right_ty, left), (right_ty, "right", left_ty, right)] {
                if let Some(ty) = ty && number(other, if side == "left" { right } else { left }) && self.layouts.result_sum(ty).is_some() {
                    let shown = self.layouts.type_name(ty).unwrap_or_else(|_| "Result".into());
                    return Err(Diagnostic::new("W0401", operand.span.clone(), format!("the {side} operand of `{op}` is a `{shown}`, not a number: take the value out first, with `?` where the function returns a `Result` with the same error type (`let n = ...?`), or with `match`")));
                }
            }
            if !arithmetic && (number(left_ty, left) || number(right_ty, right)) {
                return Err(Diagnostic::new("W0401", expr.span.clone(), "a comparison of a program's type takes two values of that type, not a number: write the number as one (`5ms`, `Money(cents: 5)`)"));
            }
            // A bare number on the right takes the `Rhs` of the left type's only impl
            // (check/inference.rs, `infer_call`). Where that is no number, say so here.
            if arithmetic && literal(right) && let Some(held) = left_ty.filter(|ty| !matches!(ty, Ty::Param { .. }))
                && let Some([rhs]) = self.only_trait_arguments(operator_trait, held)?.as_deref()
                && !matches!(rhs, Ty::Unsigned(_) | Ty::I64 | Ty::F64) {
                let shown = |this: &Self, ty: Ty| this.layouts.type_name(ty).unwrap_or_else(|_| "this type".into());
                let (held, rhs) = (shown(self, held), shown(self, *rhs));
                return Err(Diagnostic::new("W0401", right.span.clone(), format!("the right operand of `{op}` is a number, and `{held}` implements `{operator_trait}<{rhs}>` alone: write the number as a `{rhs}`, or implement `{operator_trait}<U64>` for `{held}`")));
            }
            // A number on the left: the impl is the left operand's type's, and a number has one
            // only where a program gives it. Looked up by the two types, as any impl is.
            if arithmetic && number(left_ty, left) && let Some(other) = right_ty
                && self.select(operator_trait, left_ty.unwrap_or(Ty::U64), &[other])?.is_none() {
                let shown = self.layouts.type_name(other).unwrap_or_else(|_| "this type".into());
                return Err(Diagnostic::new("W0401", expr.span.clone(), format!("the left operand of `{op}` is a number, and a number implements no `{operator_trait}<{shown}>`: an operator's impl is its left operand's, so write the `{shown}` first where it takes a number on the right (`value {op} 4`)")));
            }
            let span = expr.span.clone();
            // Through the trait by name (`Add.add(a, b)`), so only the trait's method, with the
            // trait's signature, is called (red-team review: any method named `add`, even one
            // taking `&mut self`, was), and with the operands in the order written.
            let named = |n: &str| a::Expr { kind: a::Expression::Name(n.into()), span: span.clone() };
            let call = |callee: a::Expr, arguments: Vec<a::Expr>| a::Expr { kind: a::Expression::Call(Box::new(callee), arguments), span: span.clone() };
            let through = |t: &str, m: &str| a::Expr { kind: a::Expression::Field(Box::new(named(t)), m.into()), span: span.clone() };
            let lend = |e: &a::Expr| a::Expr { kind: a::Expression::Unary("&", Box::new(e.clone())), span: e.span.clone() };
            let not = |e: a::Expr| a::Expr { kind: a::Expression::Unary("!", Box::new(e)), span: span.clone() };
            // `>` and `<=` go through the standard library's `sort_after`, named as its file's
            // (`name@file`, which no source spells): the operator's, not a name this file wrote.
            // Whichever files declare `sort_after`, the operator's is the standard library's
            // (review: a package's own `sort_after` changed what `>` meant).
            let after = std::iter::once("sort_after").chain(self.others("sort_after").map(String::as_str))
                .find_map(|key| self.signatures.get(key).filter(|sig| sig.public && (self.reach.packages.is_empty() || self.reach.standard(sig.module))).map(|sig| format!("sort_after@{}", sig.module)))
                .unwrap_or_else(|| "sort_after@".to_string());
            // An operand that is a reference already is lent as it is.
            let lent = |e: &a::Expr, ty: Option<Ty>| if matches!(ty, Some(Ty::Borrow { .. })) { e.clone() } else { lend(e) };
            let call = match *op {
                _ if ordered => call(through("Ord", match *op { "<" => "lt", "<=" => "le", ">" => "gt", _ => "ge" }), vec![lent(left, left_ty), lent(right, right_ty)]),
                "<" | ">=" => call(through("Before", "before"), vec![lend(left), lend(right)]),
                ">" | "<=" => call(named(&after), vec![lend(left), lend(right)]),
                _ => call(through(operator_trait, operator_method), vec![(**left).clone(), (**right).clone()]),
            };
            // The trait's call is written out here, at once, so its name is read as the operator's.
            self.operator = ordered || !matches!(*op, ">" | "<=");
            let written = self.method_call(&call);
            self.operator = false;
            let call = written?.unwrap_or(call);
            return Ok(Some(if !ordered && matches!(*op, ">=" | "<=") { not(call) } else { call }));
        }
        let a::Expression::Call(callee, args) = &expr.kind else { return Ok(None) };
        // `add10(5)` where `add10` is a local: a value is called through its `call` method, which
        // a closure has (docs/wasm-closures.md), including one a function returned.
        if let a::Expression::Name(local) = &callee.kind && self.scope.contains_key(local) {
            // A closure that took over an owner has `call_once` alone: called once, consumed.
            let record = self.layouts.record_name(self.scope[local].ty).map(str::to_string);
            let once = record.as_ref().is_some_and(|r| self.method_named(r, "call_once").is_some() && self.signatures.implementations(r, "call").next().is_none())
                // Work given as a type parameter (`work: once fn() -> R`): its bound says it is run once.
                || matches!(self.scope[local].ty, Ty::Param { owner, index } if owner == self.definition && self.bounds.get(index as usize).is_some_and(|bounds| bounds.iter().any(|b| crate::compiler::methods::once_bound(b))));
            let callee = a::Expr { kind: a::Expression::Field(callee.clone(), if once { "call_once" } else { "call" }.into()), span: callee.span.clone() };
            let call = a::Expr { kind: a::Expression::Call(Box::new(callee), args.clone()), span: expr.span.clone() };
            return Ok(Some(self.method_call(&call)?.unwrap_or(call)));
        }
        let a::Expression::Field(receiver, method) = &callee.kind else { return Ok(None) };
        // `Right.Io(7)` builds a variant; it is no call.
        if self.constructor(callee).is_some() { return Ok(None); }
        let call = |function: String, first: Option<a::Expr>| {
            let callee = a::Expr { kind: a::Expression::Name(function), span: callee.span.clone() };
            a::Expr { kind: a::Expression::Call(Box::new(callee), first.into_iter().chain(args.iter().cloned()).collect()), span: expr.span.clone() }
        };
        if let a::Expression::Name(owner) = &receiver.kind {
            // `shapes.area(x)`: the function `area` of the file this one imports as `shapes`.
            // A local of that name comes first.
            if !self.scope.contains_key(owner) && let Some(file) = self.imports.iter().find(|(from, name, _)| *from == self.module && name == owner).map(|(_, _, file)| *file) {
                let own = format!("{method}@{file}");
                let function = if self.signatures.contains_key(&own) { own }
                    else if self.signatures.get(method.as_str()).is_some_and(|sig| sig.module == file) { method.clone() }
                    else if matches!(owner.as_str(), "console" | "allocator" | "clock" | "net" | "dir" | "env" | "random") {
                        return Err(Diagnostic::new("W0401", callee.span.clone(), format!("the module `{owner}` has no function `{method}`: no `{owner}` value is in scope, so the name is the imported module; a function uses a capability only when it is given one as a parameter (`{owner}: &...`), which `main` passes on")));
                    }
                    else { return Err(Diagnostic::new("W0401", callee.span.clone(), format!("the module `{owner}` has no function `{method}`"))) };
                return Ok(Some(call(function, None)));
            }
            self.signatures.qualifier(owner);
            if !self.scope.contains_key(owner) && self.imports.iter().any(|(_, name, _)| name == owner) {
                return Err(Diagnostic::new("W0401", receiver.span.clone(), format!("`{owner}` is a module this file does not import; another file importing it does not make it visible here")));
            }
            if !self.scope.contains_key(owner) {
                if !std::mem::take(&mut self.operator) { self.visible(owner, &receiver.span)?; }
                let function = crate::compiler::methods::name(owner, method);
                // `AppError.from(code)`: a method of a trait with type parameters. With several
                // impls it is the trait's own, `From.from(code)` with `Self` given as the type,
                // and the value's type says which impl.
                if !self.signatures.contains_key(&function) && let Some(found) = self.trait_method(owner, method, false, &callee.span)? {
                    if self.signatures.get(&found).is_some_and(|sig| sig.generics.first().is_some_and(|g| g == "Self"))
                        && let Ok(this) = self.layouts.ty(&a::Type::Named(owner.clone(), Vec::new())) {
                        self.static_selves.insert((expr.span.start, expr.span.end), (found.clone(), this));
                    }
                    return Ok(Some(call(found, None)));
                }
                // `Trait.method(value, ...)` of a method the trait itself gives (one with type
                // parameters of its own): its one function.
                let own = crate::parser::default_function(owner, method);
                if !self.signatures.contains_key(&function) && self.signatures.contains_key(&own) { return Ok(Some(call(own, None))); }
                return Ok(self.signatures.contains_key(&function).then(|| call(function, None)));
            }
        }
        // A bare number is a U64, as it is everywhere a type is not asked for.
        let literal = matches!(receiver.kind, a::Expression::Integer(_)).then_some(Ty::Unsigned(Scalar::U64));
        // An operator's result is read through its trait where the operands are a program's
        // type, as its `Output` need not be theirs (`(later - earlier).ms()`).
        let computed = if matches!(receiver.kind, a::Expression::Binary(..)) { self.infer_hint(receiver, None, 0, &mut 0).ok().flatten() } else { None };
        let Some(ty) = computed.or_else(|| self.hint(receiver)).or_else(|| self.infer_hint(receiver, None, 0, &mut 0).ok().flatten()).or(literal) else { return Ok(None) };
        if let Ty::Borrow { pointee: outer, .. } = ty
            && matches!(outer.ty(), Ty::Borrow { mutable: false, .. })
            && matches!(receiver.kind, a::Expression::Name(_))
        {
            let read = a::Expr { kind: a::Expression::Unary("*", receiver.clone()), span: receiver.span.clone() };
            let head = a::Expr { kind: a::Expression::Field(Box::new(read), method.clone()), span: callee.span.clone() };
            let call = a::Expr { kind: a::Expression::Call(Box::new(head), args.clone()), span: expr.span.clone() };
            return Ok(Some(self.method_call(&call)?.unwrap_or(call)));
        }
        let (owner, lent) = match ty { Ty::Borrow { pointee, .. } => (pointee.ty(), true), owner => (owner, false) };
        if let Some((declaration, _, _)) = self.layouts.opaque_return_parts(owner) {
            let defining = self.signatures.values().find(|signature| signature.definition == declaration)
                .expect("opaque type has a defining signature");
            let functions = defining.opaque_bounds.iter().filter_map(|bound| {
                let a::Type::Named(head, _) = bound else { return None };
                Some(crate::compiler::methods::name(head, method))
            }).filter(|name| self.signatures.contains_key(name)).collect::<BTreeSet<_>>();
            let mut functions = functions.into_iter();
            let first = functions.next();
            // Or a method a trait itself gives every type that implements it.
            let provided = if first.is_none() { self.provided(owner, method, &callee.span)? } else { None };
            let Some(function) = first.or(provided) else {
                return Err(Diagnostic::new("W0401", callee.span.clone(),
                    format!("no declared bound of this opaque return has a method `{method}`")));
            };
            if functions.next().is_some() {
                return Err(Diagnostic::new("W0401", callee.span.clone(),
                    format!("multiple declared bounds of this opaque return have a method `{method}`")));
            }
            let signature = &self.signatures[&function];
            let span = receiver.span.clone();
            let argument = match signature.params.first() {
                Some(Ty::Borrow { mutable, .. }) if !lent => a::Expr {
                    kind: a::Expression::Unary(if *mutable { "&mut" } else { "&" }, receiver.clone()),
                    span,
                },
                Some(_) => (**receiver).clone(),
                None => return Err(error("this opaque trait method needs a receiver")),
            };
            return Ok(Some(call(function, Some(argument))));
        }
        // A premise on a constructed receiver supplies the trait signature.
        // Resolve its implementation only after substituting the caller's types.
        if !self.predicates.is_empty() && (!matches!(owner, Ty::Param { .. }) || lent) {
            let mut methods = self.predicates.iter().filter(|p| !matches!(p.receiver, Ty::Param { .. }) && (p.receiver == owner || p.receiver == ty))
                .map(|p| (crate::compiler::methods::name(&p.name, method), p.receiver))
                .filter(|(f, _)| self.signatures.contains_key(f));
            if let Some((function, subject)) = methods.next() {
                if methods.any(|(other, receiver)| other != function || receiver != subject) {
                    return Err(error("multiple where bounds supply this method"));
                }
                let arg = match self.signatures[&function].params.first() {
                    Some(Ty::Borrow { mutable, .. }) if !lent || subject == ty => a::Expr {
                        kind: a::Expression::Unary(if *mutable { "&mut" } else { "&" }, receiver.clone()),
                        span: receiver.span.clone(),
                    },
                    Some(_) => (**receiver).clone(),
                    None => return Err(error("this trait method needs a receiver")),
                };
                return Ok(Some(call(function, Some(arg))));
            }
        }
        let function = match owner {
            // A value of a type parameter has the methods of the traits the parameter is bound by.
            Ty::Param { owner: declared, index } if declared == self.definition => {
                // Of the call traits (`F: fn(U64) -> U64 + fn(U64, U64) -> U64`), the one that takes
                // as many arguments as are given.
                let other_arity = |bound: &str| matches!(method.as_str(), "call" | "call_once") && ["WitchyFn", "WitchyOnce"].iter().any(|family| crate::compiler::methods::bound_name(bound).strip_prefix(family).and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n != args.len()));
                // The declared bounds and the consequences of an equation
                // (for example T.Item = X) both apply to this scoped slot.
                // An explicit repeat supplies the same application once.
                let mut found = self.predicates.iter()
                    .filter(|p| p.receiver == owner && !other_arity(&p.name))
                    .map(|p| (crate::compiler::methods::name(&p.name, method), &p.arguments))
                    .filter(|(f, _)| self.signatures.contains_key(f));
                let first = found.next();
                let second = first.as_ref().is_some_and(|first| found.any(|other| *first != other));
                let first = first.map(|(name, _)| name);
                let provided = if first.is_none() { self.provided(owner, method, &callee.span)? } else { None };
                let Some(first) = first.or(provided) else {
                    // `I.Item`: an associated type is opaque here.
                    if let Some(written) = self.generics.get(index as usize).filter(|g| g.contains('.')) {
                        let written = written.split('#').next().unwrap_or(written);
                        let output = written.split_once('.').map_or("", |(_, output)| output);
                        return Err(Diagnostic::new("W0401", callee.span.clone(), format!("this is a `{written}`, an associated type, which has no methods here: bind it in the bound to a type that has, `Trait<{output} = T>` with `T` bound by the method's trait")));
                    }
                    return Err(Diagnostic::new("W0401", callee.span.clone(), "no trait this type parameter is bound by has a method of this name"));
                };
                if second {
                    return Err(Diagnostic::new("W0401", callee.span.clone(), "two traits this type parameter is bound by have a method of this name: call the one meant as `Trait.method(value)`"));
                }
                first
            }
            _ => {
                // An anonymous record has the methods of the impls for its shape (`pair.discard()`).
                let shaped = self.layouts.is_anonymous(owner).then(|| self.layouts.impl_owner(owner)).flatten()
                    .filter(|shape| self.signatures.contains_key(&crate::compiler::methods::name(shape, method)));
                let Some(nominal) = self.layouts.nominal(owner).map(std::borrow::Cow::Borrowed).or(shaped) else { return Ok(None) };
                let nominal = nominal.as_ref();
                let mut own = crate::compiler::methods::name(nominal, method);
                // A full `Dir` has its views' methods too: first `Dir<Read>`'s, then `Dir<Write>`'s.
                // The receiver narrows to the view's type where it is passed.
                if let Ty::Host(host) = owner && !self.signatures.contains_key(&own) {
                    if let Some(view) = host.views().iter().map(|view| crate::compiler::methods::name(view, method)).find(|f| self.signatures.contains_key(f)) { own = view; }
                }
                // A method of a trait with type parameters, or of a trait the type has from an
                // impl for every type. `f(x)` of a closure that took over an owner: it has
                // `call_once` alone, and is consumed.
                let found = if self.signatures.contains_key(&own) { None } else {
                    match self.trait_method_of(nominal, method, true, Some((owner, args.len())), &callee.span)? {
                        None if method == "call" => self.trait_method_of(nominal, "call_once", true, Some((owner, args.len())), &callee.span)?,
                        found => found,
                    }
                };
                found.unwrap_or(own)
            }
        };
        // `r.discard()` of a reference: a method that takes over what it is called on is the
        // reference's own (`impl<T> Trait for &mut T`), as what it points at is not given away. One
        // that only borrows is found on what it points at first.
        if lent && !self.signatures.get(&function).is_some_and(|sig| !sig.view.is_empty() || matches!(sig.params.first(), Some(Ty::Borrow { .. })))
            && let Some(own) = self.reference_method(ty, method, args.len(), &callee.span)? {
            let first = match self.signatures[&own].params.first() {
                // (`&Self` of the trait's own method, where several impls could be meant.)
                Some(Ty::Borrow { mutable, pointee }) if matches!(pointee.ty(), Ty::Borrow { .. }) || self.signatures[&own].required && matches!(pointee.ty(), Ty::Param { index: 0, .. }) => a::Expr { kind: a::Expression::Unary(if *mutable { "&mut" } else { "&" }, receiver.clone()), span: receiver.span.clone() },
                _ => (**receiver).clone(),
            };
            return Ok(Some(call(own, Some(first))));
        }
        // A Text has borrowed UTF-8's methods: `label.byte_at(0)` is `label.as_str().byte_at(0)`.
        if self.layouts.nominal(owner) == Some("Text") && !self.signatures.contains_key(&function)
            && (self.signatures.contains_key(&crate::compiler::methods::name("str", method)) || self.signatures.contains_key(&crate::compiler::methods::name("&str", method)))
            && let a::Expression::Call(_, args) = &expr.kind {
            let held = if lent { a::Expr { kind: a::Expression::Unary("*", receiver.clone()), span: receiver.span.clone() } } else { (**receiver).clone() };
            let text = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(held), "as_str".into()), span: receiver.span.clone() }), vec![]), span: receiver.span.clone() };
            let call = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(text), method.clone()), span: callee.span.clone() }), args.clone()), span: expr.span.clone() };
            return Ok(Some(self.method_call(&call)?.unwrap_or(call)));
        }
        // Borrowed UTF-8 has the methods of `impl str` and of traits for `&str` (`show_on`).
        let function = if matches!(owner, Ty::Slice(_)) && !self.signatures.contains_key(&function) && self.signatures.contains_key(&crate::compiler::methods::name("&str", method)) && self.layouts.nominal(owner) == Some("str") { crate::compiler::methods::name("&str", method) } else { function };
        // A method the trait itself gives every type that implements it (one with type
        // parameters of its own, docs/wasm-traits.md), where the type has none of the name.
        let function = if self.signatures.contains_key(&function) || matches!(owner, Ty::Param { .. }) { function } else { self.provided(owner, method, &callee.span)?.unwrap_or(function) };
        let Some(signature) = self.signatures.get(&function) else {
            // A console's built-in operations are read below.
            // So are a slice's and borrowed UTF-8's (`len`, `part`, `as_bytes`: check/calls.rs).
            if matches!(owner, Ty::Console | Ty::Input | Ty::Host(_) | Ty::Slice(_)) { return Ok(None); }
            // `using` asks for this one by itself, so say where it comes from.
            // An operator on a Result: the value is inside it (`text.byte_at(i) == 32`).
            if matches!(method.as_str(), "eq" | "add" | "sub" | "mul" | "div" | "rem" | "before") && self.layouts.result_sum(owner).is_some() {
                let shown = self.layouts.type_name(owner).unwrap_or_else(|_| "Result".into());
                return Err(Diagnostic::new("W0401", callee.span.clone(), format!("this value is a `{shown}`, not a number: take the value out first (`let Ok(b): ... = ... else Err(e):`, or `match`)")));
            }
            if method == "eq" {
                return Err(Diagnostic::new("W0401", callee.span.clone(), "the receiver's type has no method of this name: `==` on a value that is not a number or a Bool calls `eq`, from implementing `Eq`"));
            }
            if method == "discard" {
                return Err(Diagnostic::new("W0401", callee.span.clone(), "the receiver's type has no method of this name: `discard` comes from implementing `Discard`, which `using` needs"));
            }
            if let Some(message) = match method.as_str() {
                "add" | "sub" | "mul" => Some("the receiver's type has no method of this name: `+`, `-` and `*` on a value that is not a number call `add`, `sub` and `mul`, from implementing `Add`, `Sub` and `Mul` (`import ops`)"),
                "div" | "rem" => Some("the receiver's type has no method of this name: `/` and `%` on a value that is not a number call `div` and `rem`, from implementing `Div` and `Rem` (`import ops`)"),
                "bitand" | "bitor" | "bitxor" | "shl" | "shr" => Some("the receiver's type has no method of this name: `&`, `|`, `^`, `<<` and `>>` on a value that is not a number call `bitand`, `bitor`, `bitxor`, `shl` and `shr`, from implementing `BitAnd`, `BitOr`, `BitXor`, `Shl` and `Shr` (`import ops`)"),
                "neg" | "not" => Some("the receiver's type has no method of this name: `-value`, and `~value` or `!value`, on a value that is not a number or a Bool call `neg` and `not`, from implementing `Neg` and `Not` (`import ops`)"),
                "before" => Some("the receiver's type has no method of this name: `<`, `<=`, `>` and `>=` on a value that is not a number call `before`, from implementing `Before` (`derive(Before)`, `import sort`)"),
                _ => None,
            } { return Err(Diagnostic::new("W0401", callee.span.clone(), message)); }
            // A method a standard module adds to the type, that module not imported
            // (`text.find_text(...)` without `import text`).
            if let Ok(shown) = self.layouts.type_name(owner) {
                if let Some(message) = read_only(shown.split('@').next().unwrap_or(&shown), method) { return Err(Diagnostic::new("W0401", callee.span.clone(), message)); }
                let base = shown.split('<').next().unwrap_or(&shown).to_string();
                if let Some(module) = crate::compiler::files::module_declaring_method(&base, method) {
                    return Err(Diagnostic::new("W0401", callee.span.clone(), format!("the receiver's type has no method of this name: `{base}.{method}` is in the standard library's `{module}`: add `import {module}`")));
                }
            }
            // `scale(1, 2, 3)` of a type with call impls, none for three arguments: say which it has.
            if matches!(method.as_str(), "call" | "call_once") && let Some(nominal) = self.layouts.nominal(owner) {
                let has: Vec<String> = self.impls.found_by_trait(nominal).iter().filter(|t| crate::compiler::methods::call_bound(t) || crate::compiler::methods::once_bound(t))
                    .flat_map(|t| self.impls.own(t, nominal)).filter_map(|i| i.header.strip_prefix("impl ").and_then(|h| h.split_once(" for ")).map(|(implemented, _)| format!("`{implemented}`"))).collect();
                if !has.is_empty() {
                    let shown = nominal.split('@').next().unwrap_or(nominal);
                    return Err(Diagnostic::new("W0401", callee.span.clone(), format!("`{shown}` is not called with {} argument{}: it implements {}", args.len(), if args.len() == 1 { "" } else { "s" }, has.join(", "))));
                }
            }
            // The methods it does have that are nearest what was written: a few letters apart,
            // or a word of the same family (`close` and `release`).
            // `.slice()` is how an array is sliced; a type with its own slice says `.as_slice()`.
            if let Some((owner_name, _)) = function.split_once('.') && matches!(method.as_str(), "slice" | "slice_mut")
                && let Some(has) = (if method == "slice" { vec!["as_slice"] } else { vec!["as_mut_slice", "as_slice_mut"] }).into_iter().find(|has| self.signatures.contains_key(&crate::compiler::methods::name(owner_name, has))) {
                return Err(Diagnostic::new("W0401", callee.span.clone(), format!("the receiver's type has no method of this name: `{owner_name}` has `{has}` (`.{method}()` is a fixed array's)")));
            }
            if let Some((owner_name, _)) = function.split_once('.') {
                let near = self.near_methods(owner_name, method);
                if !near.is_empty() {
                    let listed = near.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ");
                    let shown = if owner_name.starts_with("Closure#") { "this closure".to_string() } else { format!("`{owner_name}`") };
                    return Err(Diagnostic::new("W0401", callee.span.clone(), format!("the receiver's type has no method of this name: {shown} has {listed}")));
                }
            }
            // Say which type and which method, and the field when the receiver is one (a derived
            // impl's tokens all carry the type's span: `derive(Hash)` over an F64 field said only
            // the first sentence).
            if let Ok(shown) = self.layouts.display_type(owner, self.definition, self.generics) {
                let field = match &receiver.kind { a::Expression::Field(_, f) => format!(" (field `{f}`)"), _ => String::new() };
                let trait_note = match method.as_str() {
                    "hash" => format!(": `{shown}` does not implement `Hash`{}", if shown == "F64" { " (a NaN is not equal to itself, so equal keys could hash apart)" } else { "" }),
                    "show_on" | "push_on" => format!(": `{shown}` does not implement `Show`"),
                    _ => String::new(),
                };
                return Err(Diagnostic::new("W0401", callee.span.clone(), format!("the receiver's type has no method of this name: `{shown}`{field} has no `{method}`{trait_note}")));
            }
            return Err(Diagnostic::new("W0401", callee.span.clone(), "the receiver's type has no method of this name"));
        };
        // A view receiver: `c.bump()` lends only the fields `bump` lists, each as it says.
        if !signature.view.is_empty() {
            if !lent && !Self::place_syntax(receiver) {
                return Err(Diagnostic::new("W0401", receiver.span.clone(), "this method borrows fields of its receiver, which must be a named value: bind it with `let` or `let mut` first"));
            }
            let view = signature.view.clone();
            // A field that is itself a reference is passed as it is (the method takes its type).
            let reference_fields: Vec<String> = self.layouts.get(owner).map(|layout| layout.fields.iter().filter(|f| matches!(f.ty, Ty::Borrow { .. })).map(|f| f.name.clone()).collect()).unwrap_or_default();
            let lends = view.iter().map(|(field, mutable)| {
                let place = a::Expr { kind: a::Expression::Field(receiver.clone(), field.clone()), span: receiver.span.clone() };
                if reference_fields.contains(field) { return place; }
                a::Expr { kind: a::Expression::Unary(if *mutable { "&mut" } else { "&" }, Box::new(place)), span: receiver.span.clone() }
            });
            let callee = a::Expr { kind: a::Expression::Name(function), span: callee.span.clone() };
            return Ok(Some(a::Expr { kind: a::Expression::Call(Box::new(callee), lends.chain(args.iter().cloned()).collect()), span: expr.span.clone() }));
        }
        let Some(wanted) = signature.params.first().copied() else {
            return Err(Diagnostic::new("W0401", callee.span.clone(), "this function takes no receiver: call it on the type, `Type.name(...)`"));
        };
        let wrap = |operator: &'static str| a::Expr { kind: a::Expression::Unary(operator, receiver.clone()), span: receiver.span.clone() };
        let first = match wanted {
            Ty::Borrow { mutable, .. } if !lent => wrap(if mutable { "&mut" } else { "&" }),
            Ty::Borrow { .. } => (**receiver).clone(),
            _ if !lent && Self::place_syntax(receiver) && !self.layouts.properties(owner).copy => wrap("move"),
            _ => (**receiver).clone(),
        };
        Ok(Some(call(function, Some(first))))
    }
}
