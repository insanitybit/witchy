use super::diagnostics::{moved_named, unknown_field};
use super::*;

impl Checker<'_> {
    pub(super) fn expr_inner(&mut self, expr: &a::Expr, expected: Option<Ty>) -> Result<Expr> {
        // A scoped local can hide the syntactic receiver before
        // constant lifting. Do not treat the qualifier as a field.
        if let a::Expression::Field(base, label) = &expr.kind
            && let Some((head, item)) = label.strip_prefix("#from#").and_then(|s| s.rsplit_once('#')) {
            let message = match &base.kind {
                a::Expression::Name(n) if self.scope.contains_key(n) =>
                    format!("a local hides `{n}` in the qualified associated constant `({n} as {head}).{item}`"),
                _ => format!("no associated constant `{item}` declared by `{head}`"),
            };
            return Err(Diagnostic::new("W0401", expr.span.clone(), message));
        }
        if let Some((call, brand)) = self.opening && std::ptr::eq(call, expr) { self.fresh_for = Some(brand); }
        // `brand value as name:` (parser): the value is a call of a function with a `Fresh` type
        // parameter, which gets a brand new at this opening (docs/design-brands.md).
        if let a::Expression::Call(callee, args) = &expr.kind && matches!(&callee.kind, a::Expression::Name(n) if n == crate::parser::OPENING) {
            let [inner] = args.as_slice() else { return Err(error("an opening opens one value")); };
            let brand = self.opening_brand(expr, inner);
            let (saved, before) = (self.opening.replace((inner as *const a::Expr, brand)), self.opened);
            self.opened = false;
            let value = self.expr_inner(inner, expected);
            let opened = self.opened;
            self.opening = saved; self.opened = before; self.fresh_for = None;
            let value = value?;
            if !opened { return Err(error("`brand` opens a call of a function whose type parameter is `Fresh` (as `brand roads.nodes() as nodes:`); this value makes no new numbering, so bind it with `let`")); }
            return Ok(value);
        }
        self.count()?;
        if let Some((call, name, types)) = self.typed_call(expr)? {
            if let Some(ty) = self.sized_constructor(&call, &name, &types, expected, 0, &mut 0)? {
                return self.expr_inner(&call, Some(ty));
            }
            const NOT_A_FUNCTION: &str = "type arguments are written at a call of a function or method that has type parameters (`zero<U64>()`, `value.map<Bool>(f)`): a record or a variant takes its type from where it is used (`let pair: Pair<U64> = Pair(1, 2)`)";
            if matches!(&call.kind, a::Expression::Call(callee, _) if matches!(&callee.kind, a::Expression::Name(n) if !self.scope.contains_key(n) && (self.layouts.has_record(n) || self.layouts.is_variant(n)))) { return Err(error(NOT_A_FUNCTION)); }
            let (value, taken) = self.with_types(&expr.span, name, types, |this| this.expr_inner(&call, expected))?;
            if !taken { return Err(error(NOT_A_FUNCTION)); }
            return Ok(value);
        }
        if expected.is_none_or(|ty| matches!(ty, Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) } if self.layouts.is_str(id)))
            && let a::Expression::Call(callee, args) = &expr.kind
            && matches!(&callee.kind, a::Expression::Name(name) if name == "Text")
            && let [a::Expr { kind: a::Expression::Integer(index), .. }] = args.as_slice()
            && let Some(bytes) = self.layouts.literal_bytes(*index, self.literal_prefix)
        {
            // Program data has no stack or heap loan to carry.
            let ty = self.layouts.str_borrow();
            return self.finish_expression(ty, Value::StaticStr(bytes));
        }

        if self.static_initializer && let a::Expression::Call(callee, args) = &expr.kind
            && let a::Expression::Field(receiver, method) = &callee.kind
            && method == "freeze" && args.is_empty()
        {
            let vector = self.expr(receiver)?;
            if !self.layouts.record_called(vector.ty, "Vec")
                || !self.layouts.sealed_in(vector.ty).is_some_and(|module| self.reach.standard(module)) {
                // Any other owned value is kept whole, behind a shared reference: nothing can
                // change it, or end what it owns.
                crate::compiler::static_eval::check_element(self.layouts, vector.ty)?;
                let pointee = Pointee::from_ty(vector.ty).ok_or_else(|| error("this value cannot be frozen"))?;
                return self.finish_expression(Ty::Borrow { mutable: false, pointee }, Value::Compile(
                    crate::compiler::logical_body::StaticOp::Freeze, Box::new(vector)));
            }
            // The primitive consumes exactly the sealed library representation.
            let fields = &self.layouts.get(vector.ty).expect("Vec is a record").fields;
            if !fields.iter().map(|f| f.name.as_str()).eq(["data", "length", "capacity"]) {
                return Err(error("unsupported Vec storage for freeze"));
            }
            let element = self.layouts.record_argument(vector.ty, "T")
                .ok_or_else(|| error("freeze needs a concrete vector element type"))?;
            crate::compiler::static_eval::check_element(self.layouts, element)?;
            let Ty::Slice(id) = self.layouts.slice_of(element)? else { unreachable!() };
            let result = Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) };
            return self.finish_expression(result, Value::Compile(
                crate::compiler::logical_body::StaticOp::Freeze, Box::new(vector)));
        }
        if let Some(call) = self.celled(expr)? {
            if super::core_emit::recording() && !Self::at_position(&call) { super::core_emit::record_call(&expr.span, true, &call); }
            return self.expr_inner(&call, expected);
        }
        if Self::past_index(expr) && let Some(through) = self.past_element(expr)? { return self.expr_inner(&through, expected); }
        if matches!(expr.kind, a::Expression::Unary("*", _) | a::Expression::Field(..)) && let Some((reference, fields)) = self.held_reference(expr) {
            let (t, kind) = self.read_through(reference, &fields)?;
            return self.finish_expression(t, kind);
        }
        if matches!(expr.kind, a::Expression::Field(..)) && let Some((element, fields)) = self.element_part(expr, false, false) {
            let (t, kind) = self.read_through(&element, &fields)?;
            return self.finish_expression(t, kind);
        }
        if let Some(guarded) = self.guarded_reads(expr) { return self.expr_inner(&guarded, expected); }
        // `"${name}"` with `name` a shared reference to a Copy value (a loop's `&Text`, `&U64`): the
        // format holds the value, as a type argument cannot be a reference.
        if let a::Expression::Call(callee, arguments) = &expr.kind && matches!(&callee.kind, a::Expression::Name(n) if n.starts_with("Format#"))
            && arguments.iter().any(|argument| self.copied_through(argument)) {
            let arguments = arguments.iter().map(|argument| if self.copied_through(argument) {
                a::Expr { kind: a::Expression::Unary("*", Box::new(argument.clone())), span: argument.span.clone() }
            } else { argument.clone() }).collect();
            let call = a::Expr { kind: a::Expression::Call(callee.clone(), arguments), span: expr.span.clone() };
            return self.expr_inner(&call, expected);
        }
        if let Some(call) = self.static_call(expr)? { return self.expr_inner(&call, expected); }
        if let Some(value) = self.deref_call(expr, expected)? { return Ok(value); }
        if let Some(call) = self.method_call(expr)? {
            if super::core_emit::recording() { super::core_emit::record_call(&expr.span, false, &call); }
            return self.expr_inner(&call, expected);
        }
        if let Some(explicit) = self.through(expr) { return self.expr_inner(&explicit, expected); }
        if let Some(inner) = self.collapsed(expr, expected) { return self.expr_inner(inner, expected); }
        if let Some(text) = expected.and_then(|t| self.text_as_str(expr, t)) { return self.expr_inner(&text, expected); }
        let (t, kind) = match &expr.kind {
            a::Expression::SourceSite(_) => return Err(error("source_site() requires a source-site parameter on a direct function call")),
            a::Expression::Unit => (Ty::Unit, Value::Unit),
            // `1.5`: the F64 with these bits.
            a::Expression::Float(bits) => self.float(crate::compiler::logical_body::Float::FromBits, vec![Expr { ty: Ty::U64, kind: Value::U64(*bits) }])?,
            // `-x` on an F64 negates it (exactly, never trapping).
            a::Expression::Unary("-", value) if expected == Some(Ty::F64) || self.floating(value) => {
                let value = self.expect(value, Ty::F64)?;
                self.float(crate::compiler::logical_body::Float::Neg, vec![value])?
            }
            a::Expression::Integer(n) if expected == Some(Ty::I64) => {
                if *n > i64::MAX as u64 { return Err(error("integer literal exceeds the range of I64")); }
                self.signed(Signed::FromBits, vec![Expr { ty: Ty::U64, kind: Value::U64(*n) }])?
            }
            // `-5` is an I64 wherever it is written; `-x` is `0 - x`, which traps for the least I64.
            a::Expression::Unary("-", value) => {
                if let a::Expression::Integer(n) = &value.kind {
                    if *n > 1 << 63 { return Err(error("integer literal exceeds the range of I64")); }
                    self.signed(Signed::FromBits, vec![Expr { ty: Ty::U64, kind: Value::U64(n.wrapping_neg()) }])?
                } else {
                    let zero = Expr { ty: Ty::I64, kind: Value::Signed(Signed::FromBits, vec![Expr { ty: Ty::U64, kind: Value::U64(0) }]) };
                    let value = self.expect(value, Ty::I64)?;
                    self.signed(Signed::Sub, vec![zero, value])?
                }
            }
            a::Expression::Integer(n) => {
                let scalar = match expected {
                    Some(Ty::Unsigned(scalar)) => scalar,
                    _ => Scalar::U64,
                };
                if *n > scalar.layout().maximum() {
                    return Err(Diagnostic::new("W0401", expr.span.clone(), format!("integer literal exceeds scalar range: the most a {} holds is {}", scalar.layout().name, scalar.layout().maximum())));
                }
                (Ty::Unsigned(scalar), Value::U64(*n))
            }
            a::Expression::Bool(b) => (Ty::Bool, Value::Bool(*b)),
            a::Expression::Inject(tag, payload) => {
                if self.modelled() { return Err(error("a function with a contract cannot build an anonymous sum yet")); }
                let Some(ty) = expected.filter(|t| self.layouts.sum(*t).is_some_and(|sum| sum.anonymous)) else {
                    return Err(error("a `.Tag` value takes its type from where it is used: annotate the binding, or use it where an anonymous sum is expected"));
                };
                let sum = self.layouts.sum(ty).expect("an anonymous sum");
                let Some(arm) = sum.names.iter().position(|name| name == tag) else { return Err(error("the anonymous sum expected here has no such tag")); };
                let holds = sum.arms[arm];
                let payload = match payload {
                    None if holds == Ty::Unit => Expr { ty: Ty::Unit, kind: Value::Unit },
                    None => return Err(error("this tag holds a value: write it in parentheses")),
                    Some(_) if holds == Ty::Unit => return Err(error("this tag holds nothing: write its name alone")),
                    Some(payload) => self.expect(payload, holds)?,
                };
                (ty, Value::Sum { arm: arm as u8, payload: Box::new(payload) })
            }
            a::Expression::Field(receiver, variant) if matches!(&receiver.kind, a::Expression::Name(sum) if !self.scope.contains_key(sum) && self.layouts.has_sum(sum)) && self.constructor(expr).is_none() => {
                let a::Expression::Name(sum) = &receiver.kind else { unreachable!() };
                return Err(Diagnostic::new("W0401", expr.span.clone(), format!("`{sum}` has no variant `{variant}`")));
            }
            a::Expression::Name(_) | a::Expression::Field(..) if let Some(named) = self.constructor(expr) => {
                let (ty, arm) = self.built(named, expected)?;
                if self.layouts.sum(ty).expect("a sum").arms[arm as usize] != Ty::Unit { return Err(error("this variant holds a value: write it in parentheses")); }
                (ty, Value::Sum { arm, payload: Box::new(Expr { ty: Ty::Unit, kind: Value::Unit }) })
            }
            a::Expression::Name(name) if self.scope.get(name).is_some_and(|local| local.ty == Ty::Unit) =>
                (Ty::Unit, Value::Unit), // active Unit arm binder has no carrier or place
            a::Expression::Name(name) if self.scope.get(name).is_some_and(|local| matches!(local.ty, Ty::Borrow { mutable: false, .. })) => {
                // A shared reference is a value: a parameter's is lent on, a local's carries its loans.
                let local = self.scope[name];
                let inner = if self.rereads(local.ty) { self.inner_of(local.id) } else { None };
                let read = if local.id < self.parameters {
                    self.loan(local.id, false)?;
                    self.carried.push(local.id);
                    // A slice is two words, address and count: read whole, not as a pointer.
                    if matches!(local.ty, Ty::Borrow { pointee: Pointee::Slice(_), .. }) {
                        (local.ty, Value::ReadPlace(Place { root: local.id, identity: local.id, root_ty: local.ty, ty: local.ty, pointer: false, mutable: false, projections: Vec::new() }))
                    } else { (local.ty, Value::Address(self.borrowed_place(expr)?)) }
                } else {
                    self.inherit(local.id);
                    (local.ty, Value::ReadPlace(Place { root: local.id, identity: local.id, root_ty: local.ty, ty: local.ty,
                        pointer: false, mutable: false, projections: Vec::new() }))
                };
                self.note_reread(&expr.span, local.ty, inner);
                read
            }
            a::Expression::Name(name) if self.scope.get(name).is_some_and(|local| matches!(local.ty, Ty::Borrow { mutable: true, .. })) => {
                // A unique reference passed on as a value is lent, not copied: the name cannot be
                // used again while the value made from it is.
                let local = self.scope[name];
                self.loan(local.id, true)?;
                self.carried.push(local.id | UNIQUE);
                if local.id < self.parameters && !matches!(local.ty, Ty::Borrow { pointee: Pointee::Slice(_), .. }) {
                    (local.ty, Value::Address(self.borrowed_place(expr)?))
                } else {
                    self.inherit(local.id);
                    (local.ty, Value::ReadPlace(Place { root: local.id, identity: local.id, root_ty: local.ty, ty: local.ty,
                        pointer: false, mutable: false, projections: Vec::new() }))
                }
            }
            _ if Self::place_syntax(expr) => {
                // expr_inner already counted the outer node. Recursive place
                // children retain the same visit accounting as value projections.
                // An owner used by value is moved, as `move name` says in full: the name is spent
                // and a later use is refused where it happens.
                if let a::Expression::Name(name) = &expr.kind
                    && let Some(local) = self.scope.get(name)
                    && !matches!(local.ty, Ty::Borrow { .. })
                    && !self.layouts.properties(local.ty).copy {
                    let moved = a::Expr { kind: a::Expression::Unary("move", Box::new(expr.clone())), span: expr.span.clone() };
                    return self.expr_inner(&moved, expected);
                }
                let place = self.nested(|this| this.place_inner(expr))?;
                self.available(&place)?;
                // A field is read beside loans of the value's other fields.
                let id = self.loan_id(&place);
                self.access(id, false)?;
                // The one owner a named record holds may be taken out of it by value. Asked here
                // without `unsealed`, which notes that the function owes a proof: this arm is
                // also tried where a refusal is put aside.
                let takes = matches!(&expr.kind, a::Expression::Field(base, field) if matches!(&base.kind, a::Expression::Name(name)
                    if self.scope.get(name).is_some_and(|local| self.layouts.sole_owner_field(local.ty).is_some_and(|owner| owner.name == *field)
                        && self.sealed_reach(local.ty) && (self.layouts.invariants(local.ty).is_none() || self.record_proof.is_some() || self.memory_proof))));
                if !self.layouts.properties(place.ty).copy { self.standing_write(&place, "moved out")?; }
                if !self.layouts.properties(place.ty).copy && !takes {
                    // Why not, where the record does hold this one owner.
                    let holder = match &expr.kind {
                        a::Expression::Field(base, field) => match &base.kind {
                            a::Expression::Name(name) => self.scope.get(name).map(|local| local.ty).filter(|ty| self.layouts.sole_owner_field(*ty).is_some_and(|owner| owner.name == *field)),
                            _ => None,
                        },
                        _ => None,
                    };
                    return Err(error(match holder {
                        Some(ty) if !self.sealed_reach(ty) => "sealed type: only its defining file may construct it, write its fields or take its owner",
                        Some(_) => "cannot move an owner out of a type with an invariant here: it is taken apart only in a function whose proof covers it (give the function a contract)",
                        None => "cannot move an owner out of a borrowed value or a field: it stays where it is. Lend it with `&`, or open the owned value that holds it",
                    }));
                }
                if !self.layouts.properties(place.ty).copy {
                    // A field of an owned value, or what a `*mut` place holds: moved out where
                    // that can be done, and the refusal says why where it cannot.
                    let moved = a::Expr { kind: a::Expression::Unary("move", Box::new(expr.clone())), span: expr.span.clone() };
                    return self.expr_inner(&moved, expected).map_err(|refused| if refused.message.starts_with("owner extraction") || refused.message.starts_with("move requires") || refused.message.starts_with("unknown owner extraction") {
                        error("cannot move an owner out of a borrowed value or a field: it stays where it is. Lend it with `&`, or open the owned value that holds it")
                    } else { refused });
                }
                // Through a reference to a view, a reference read out depends on what the
                // reference holds, which includes the view's own loans.
                if !place.pointer || self.layouts.lends(place.ty) { self.inherit_place(&place, &expr.span); }
                // A value of a type parameter read through a reference carries what the referent
                // holds: of a loan on a parameter, what that parameter's value borrows.
                else if self.layouts.carries(place.ty) && let Some(held) = self.holds.get(&place.root).map(|held| held.loans.clone()) {
                    let inner: Vec<u32> = held.into_iter().map(|root| {
                        let (id, _) = self.decode(root);
                        if id < self.parameters { self.path_loan(id, vec![THROUGH]) } else { root & !UNIQUE }
                    }).collect();
                    self.lend_again(&inner);
                    self.carried.extend(inner);
                }
                // Through a parameter, what is read points where the caller's value does: the value
                // depends on a loan of the parameter, so a `return` is judged by where it came from
                // (a review found `return Source((*view).text)` carried no loan at all, and a
                // caller trusting the signature freed what the view pointed into).
                // (Not out of a field that borrows only a sibling of its own record: what that
                // holds is what `&g.sibling` is, the loan `standing_read` gives.)
                if place.pointer && self.layouts.carries(place.ty) && place.root < self.parameters && !self.holds.contains_key(&place.root) && !self.standing_alone(&place) {
                    // A field of a record with several lifetimes, read through a reference
                    // parameter: what it carries at each lifetime position its type names.
                    let parts = self.through_parts(&place);
                    let whole = place.projections.is_empty() && parts.is_some();
                    let paths: Vec<Vec<u32>> = match parts {
                        Some(parts) => parts.into_iter().map(|k| vec![THROUGH, PART + k as u32]).collect(),
                        None => vec![vec![THROUGH]],
                    };
                    let mut roots = Vec::new();
                    for path in paths {
                        let root = self.path_loan(place.root, path);
                        self.lend_again(&[root]);
                        self.carried.push(root);
                        roots.push(root);
                    }
                    // The whole record (`*pair`): what it carries at each position is known.
                    if whole { self.parted = Some((expr.span.clone(), Held { loans: roots.clone(), variants: None, positions: Some(roots.iter().map(|root| vec![*root]).collect()), through: None, fields: None })); }
                }
                // Read out of a record's `'self` field, it points into the record's own heap
                // contents (standing.rs).
                self.standing_read(&place);
                let inner = if !self.rereads(place.ty) { None } else if place.projections.is_empty() && !place.pointer { self.inner_of(place.root) } else { self.inner_of_field(&place) };
                self.note_reread(&expr.span, place.ty, inner);
                if super::core_emit::recording() { super::core_emit::record_array_read(self.definition, expr, &place); }
                (place.ty, Value::ReadPlace(place))
            }
            a::Expression::Record(fields) => {
                let hints = expected.filter(|ty| self.layouts.is_anonymous(*ty)).map(|ty| self.layouts.get(ty).unwrap().fields.clone());
                let mut values: Vec<(String, Expr)> = Vec::new();
                let mut each: Vec<Vec<u32>> = Vec::new();
                let mut recorded = Vec::new();
                for (label, value) in fields {
                    let hint = hints.as_ref().and_then(|fields| fields.iter().find(|field| field.name == *label)).map(|field| field.ty);
                    let before = self.carried.len();
                    let at = value.span.clone();
                    (self.parted, self.recorded) = (None, None);
                    let temporaries = self.temporaries.len();
                    let value = self.expr_expected(value, hint)?;
                    self.read_out(before, value.ty, temporaries);
                    let given = self.given_since(before, &at);
                    each.push(given.loans.clone());
                    recorded.push((label.clone(), given));
                    values.push((label.clone(), value));
                }
                if let Some(built) = self.built.as_mut() { built.push((expr.span.clone(), each)); }
                self.recorded = Some((expr.span.clone(), recorded));
                // Fields are stored in label order. Writing them in another order is fine
                // while no operand has an effect whose position could be observed.
                let ordered = values.windows(2).all(|pair| pair[0].0 < pair[1].0);
                // `[0; 4]` is as quiet as its value (it counted as an effect).
                fn quiet(value: &Expr) -> bool {
                    match &value.kind {
                        Value::ReadPlace(place) | Value::Move { place, .. } => place.first_effectful_index().is_none(),
                        Value::U64(_) | Value::Bool(_) => true,
                        Value::Repeat(inner, _) => quiet(inner),
                        _ => false,
                    }
                }
                let quiet = values.iter().all(|(_, value)| quiet(value));
                if !ordered && !quiet {
                    // The order to write, which is alphabetical, not the type's declared order.
                    let mut labels: Vec<&str> = values.iter().map(|(label, _)| label.as_str()).collect();
                    labels.sort();
                    let order = labels.join(", ");
                    return Err(error(format!("anonymous record operands with effects are evaluated in alphabetical label order ({order}): write them in that order, or bind them to names first")));
                }
                values.sort_by(|a, b| a.0.cmp(&b.0));
                let ty = self.layouts.anonymous(values.iter().map(|(label, value)| (label.clone(), value.ty)).collect())?;
                (ty, Value::Aggregate(values.into_iter().map(|(_, value)| value).collect()))
            }
            a::Expression::Unary("move", value) => {
                if let a::Expression::Field(base, field) = &value.kind {
                    let a::Expression::Name(name) = &base.kind else {
                        return Err(error("owner extraction requires a direct field of a bound owned record"));
                    };
                    let local = *self.scope.get(name).ok_or_else(|| error("unknown owner extraction binding"))?;
                    if self.layouts.any_immovable() && !self.in_place && (self.layouts.immovable_type(local.ty) || self.layouts.sole_owner_field(local.ty).is_some_and(|owner| owner.name == *field && self.layouts.immovable_type(owner.ty))) {
                        return Err(self.immovable_moved(name, local.ty));
                    }
                    let owner = self.layouts.sole_owner_field(local.ty).ok_or_else(|| error("owner extraction requires a bound one-owner record; open a record with several owners using `let Name(a, b) = value`"))?;
                    if owner.name != *field { return Err(error("owner extraction requires the sole non-Copy field")); }
                    self.unsealed(local.ty)?;
                    let earlier = self.moved_at.get(&local.id).copied();
                    self.flow.require_owned(local.id).map_err(|d| moved_named(d, name, earlier))?;
                    self.access(local.id, true)?;
                    let place = self.place(value)?;
                    self.flow.consume(local.id).map_err(|d| moved_named(d, name, earlier))?; // consumes WHOLE wrapper, Copy remainder discarded
                    super::core_emit::record_loan(super::core_emit::Counted::Move);
                    self.moved_at.insert(local.id, if value.span.start > 0 { value.span.start } else { self.at.start });
                    // A `&mut` taken out of a record keeps what the record held (stage 5).
                    if self.layouts.carries(place.ty) { self.inherit_place(&place, &value.span); }
                    return Ok(Expr { ty: place.ty, kind: Value::Extract { wrapper: local.id, place } });
                }
                let a::Expression::Name(name) = &value.kind else { return Err(error("move requires a bound name")); };
                let local = *self.scope.get(name).ok_or_else(|| error(format!("unknown move binding: no variable or parameter named `{name}` is in scope here")))?;
                // A compiler-generated return temporary or if expression
                // reads a shared reference with its loans intact. The generated
                // move is for the case that the expression produced an owner.
                if (name.starts_with("?if") || name.starts_with("?using") || name.starts_with("?leave"))
                    && matches!(local.ty, Ty::Borrow { mutable: false, .. }) { return self.expr(value); }
                if matches!(local.ty, Ty::Borrow { .. }) { return Err(error("cannot move a borrowed reference or owner through it")); }
                if self.layouts.properties(local.ty).copy { return self.expr(value); }
                // A `!Move` value stays where it was made (OWNERSHIP-DESIGN §8, case 3). The one
                // move is the language's own: a `return` of a literal that had to be worked out
                // before the scope's disposals (`?using`, `?leave`, in its caller's place still),
                // and a disposal in place taking the fields out after `discard` ran.
                if self.layouts.any_immovable() && self.layouts.immovable_type(local.ty) && !self.in_place && !name.starts_with("?using") && !name.starts_with("?leave") {
                    return Err(self.immovable_moved(name, local.ty));
                }
                // A scope whose work borrows ends where it was opened: moved on, it could
                // outlive what it was lent.
                if !self.kept_sink && !name.starts_with("?temporary") && self.scope_kept.iter().any(|(holder, _)| *holder == local.id) {
                    return Err(error(format!("`{name}` runs work that borrows: it is ended where it was opened (its `using` block drains it), not moved")));
                }
                let earlier = self.moved_at.get(&local.id).copied();
                self.flow.require_owned(local.id).map_err(|d| moved_named(d, name, earlier))?;
                self.access(local.id, true)?;
                let place = self.place(value)?;
                self.flow.consume(local.id).map_err(|d| moved_named(d, name, earlier))?;
                super::core_emit::record_loan(super::core_emit::Counted::Move);
                self.moved_at.insert(local.id, if value.span.start > 0 { value.span.start } else { self.at.start });
                self.inherit_place(&place, &expr.span);
                (local.ty, Value::Move { slot: local.id, place })
            }
            a::Expression::Unary("!", value) => (
                Ty::Bool,
                Value::Not(Box::new(self.expect(value, Ty::Bool)?)),
            ),
            a::Expression::Unary("~", value) => {
                let ty = expected.filter(|t| matches!(t, Ty::Unsigned(_))).or(self.infer_hint(value, None, 0, &mut 0)?).unwrap_or(Ty::U64);
                let ty = self.layouts.refinement(ty).map_or(ty, |(_,base)| base);
                let operand = self.expect(value, ty)?;
                self.bits(crate::compiler::logical_body::Bits::Not, ty, vec![operand])?
            }
            a::Expression::Binary(op, left, right) => {
                let arithmetic = matches!(*op, "+" | "-" | "*" | "/" | "%");
                let left_hint=self.infer_hint(left,None,0,&mut 0)?;
                let right_hint=self.infer_hint(right,None,0,&mut 0)?;
                let scalar = if arithmetic {
                    expected.filter(|t| matches!(t, Ty::Unsigned(_) | Ty::I64 | Ty::F64))
                } else {
                    None
                }
                .or(left_hint)
                .or(right_hint)
                .unwrap_or(Ty::U64);
                let scalar = if matches!((left_hint, right_hint), (Some(Ty::Unsigned(s)), Some(Ty::U64)) | (Some(Ty::U64), Some(Ty::Unsigned(s))) if s.is_size()) {
                    Ty::U64
                } else { scalar };
                let scalar = self.layouts.refinement(scalar).map_or(scalar, |(_,base)| base);
                // I64 has its own operations: both sides are I64, and no proof reads the result.
                let signed = match *op { "+" => Some(Signed::Add), "-" => Some(Signed::Sub), "*" => Some(Signed::Mul), "/" => Some(Signed::Div), "%" => Some(Signed::Rem),
                    "==" => Some(Signed::Eq), "!=" => Some(Signed::Ne), "<" => Some(Signed::Lt), "<=" => Some(Signed::Le), ">" => Some(Signed::Gt), ">=" => Some(Signed::Ge), _ => None };
                // F64 likewise, without `%`.
                use crate::compiler::logical_body::Float as F;
                let floating = match *op { "+" => Some(F::Add), "-" => Some(F::Sub), "*" => Some(F::Mul), "/" => Some(F::Div),
                    "==" => Some(F::Eq), "!=" => Some(F::Ne), "<" => Some(F::Lt), "<=" => Some(F::Le), ">" => Some(F::Gt), ">=" => Some(F::Ge), _ => None };
                if matches!(*op, "&" | "|" | "^" | "<<" | ">>") {
                    use crate::compiler::logical_body::Bits as B;
                    let shift = matches!(*op, "<<" | ">>");
                    let unsigned = |t: &Ty| matches!(t, Ty::Unsigned(_));
                    let ty = expected.filter(unsigned).or(left_hint.filter(unsigned)).or(if shift { None } else { right_hint.filter(unsigned) }).unwrap_or(Ty::U64);
                    let left = self.expect(left, ty)?;
                    let right = self.expect(right, if shift { Ty::U64 } else { ty })?;
                    let op = match *op { "&" => B::And, "|" => B::Or, "^" => B::Xor, "<<" => B::Shl, _ => B::Shr };
                    let (ty, kind) = self.bits(op, ty, vec![left, right])?;
                    return Ok(Expr { ty, kind });
                }
                if scalar == Ty::F64 {
                    let Some(op) = floating else { return Err(error("F64 has + - * / and the six comparisons; `%` and bit operations are on integers")); };
                    let left = self.expect(left, Ty::F64)?;
                    let right = self.expect(right, Ty::F64)?;
                    let (ty, kind) = self.float(op, vec![left, right])?;
                    return Ok(Expr { ty, kind });
                }
                if let (Ty::I64, Some(op)) = (scalar, signed) {
                    let left = self.expect(left, Ty::I64)?;
                    let right = self.expect(right, Ty::I64)?;
                    let (ty, kind) = self.signed(op, vec![left, right])?;
                    return Ok(Expr { ty, kind });
                }
                let (op, input, result) = match *op {
                    "+" => (Binary::Add, scalar, scalar),
                    "-" => (Binary::Sub, scalar, scalar),
                    "*" => (Binary::Mul, scalar, scalar),
                    "/" => (Binary::Div, scalar, scalar),
                    "%" => (Binary::Rem, scalar, scalar),
                    "<" => (Binary::Lt, scalar, Ty::Bool),
                    "<=" => (Binary::Le, scalar, Ty::Bool),
                    ">" => (Binary::Gt, scalar, Ty::Bool),
                    ">=" => (Binary::Ge, scalar, Ty::Bool),
                    "&&" => (Binary::And, Ty::Bool, Ty::Bool),
                    "||" => (Binary::Or, Ty::Bool, Ty::Bool),
                    "==" | "!=" if matches!(scalar, Ty::Unsigned(_) | Ty::Bool) => (
                        if *op == "==" { Binary::Eq } else { Binary::Ne },
                        scalar,
                        Ty::Bool,
                    ),
                    _ => return Err(error("unsupported scalar operation")),
                };
                if !matches!(op, Binary::Eq | Binary::Ne | Binary::And | Binary::Or)
                    && !matches!(input, Ty::Unsigned(_))
                {
                    // Say what the operand is: most often a reference a `for` gave (`for c in deck`).
                    let side = if left_hint.is_some() { left } else { right };
                    let named = match &side.kind { a::Expression::Name(n) => format!("`{n}`"), _ => "this value".into() };
                    let message = match input {
                        Ty::Borrow { pointee, .. } if matches!(pointee.ty(), Ty::Unsigned(_) | Ty::I64 | Ty::F64) =>
                            format!("numeric operation requires unsigned scalar operands: {named} is a reference to a number; read the number with `*{}`", match &side.kind { a::Expression::Name(n) => n.as_str(), _ => "value" }),
                        other => match self.layouts.type_name(other) {
                            Ok(shown) => format!("numeric operation requires unsigned scalar operands: {named} is a `{shown}`"),
                            Err(_) => "numeric operation requires unsigned scalar operands".into(),
                        },
                    };
                    return Err(Diagnostic::new("W0401", side.span.clone(), message));
                }
                let left = self.expect(left, input)?;
                let skipped = self.flow.clone();
                let unnamed = self.temporaries.len();
                let right_span = right.span.clone();
                let right = self.expect(right, input)?;
                if matches!(op, Binary::And | Binary::Or) {
                    // The right operand runs on one path only, and an owner with no name made
                    // there is disposed of where the statement ends, on both: it is named
                    // first. (Until 2026-12-09 it was accepted and never disposed of.)
                    if self.temporaries.len() > unnamed {
                        return Err(Diagnostic::new("W0401", right_span, format!("the right side of `{}` runs only when the left side lets it, and this makes a value with no name that owns something: bind it with `let` first, so that it is disposed of whichever way the test goes", if op == Binary::And { "&&" } else { "||" })));
                    }
                    self.flow = Flow::join(&skipped, &[(&skipped, false), (&self.flow, false)]);
                }
                (result, Value::Binary(if matches!(op, Binary::Add | Binary::Sub | Binary::Mul | Binary::Div | Binary::Rem) { self.check_site() } else { u32::MAX }, op, Box::new(left), Box::new(right)))
            }
            a::Expression::Call(callee, args) => return self.call_expression(expr, callee, args, expected),
            a::Expression::Array(items) => {
                if items.is_empty() || items.len() > 256 {
                    return Err(error("fixed array length must be 1..256"));
                }
                let expected_element = expected
                    .and_then(|t| self.layouts.get(t))
                    .and_then(|layout| {
                        if let Kind::Array(element, len) = layout.kind {
                            if len == Extent::Fixed(items.len() as u32) {
                                Some(element)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    })
                    .or_else(|| items.iter().find_map(|item| self.hint(item).or_else(|| self.infer_hint(item, None, 0, &mut 0).ok().flatten())));
                let expected_element = if expected.is_none() { expected_element.map(|t| self.stored_text(t)) } else { expected_element };
                let first = self.expr_expected(&items[0], expected_element)?;
                let element = first.ty;
                let mut values = vec![first];
                for item in &items[1..] {
                    values.push(self.expect(item, element)?);
                }
                (
                    self.layouts.array(element, items.len() as u64)?,
                    Value::Aggregate(values),
                )
            }
            a::Expression::Repeat(value, count) => {
                let count = self.layouts.repetition(count, self.definition, self.generics)?;
                let expected_element =
                    expected
                        .and_then(|t| self.layouts.get(t))
                        .and_then(|layout| {
                            if let Kind::Array(element, len) = layout.kind {
                                if len == count {
                                    Some(element)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        });
                let value = self.expr_expected(value, expected_element)?;
                if self.layouts.lends_unique(value.ty) {
                    return Err(error("a repeated array element is copied, so it cannot hold a `&mut` reference: write every element separately"));
                }
                let ty = self.layouts.array_by(value.ty, count)?;
                (ty, Value::Repeat(Box::new(value), count))
            }
            a::Expression::Field(value, name) => {
                let mark = self.carried.len();
                // A value that is no reference ends no loan here: only a call gives one.
                let saved = matches!(value.kind, a::Expression::Call(..)).then(|| self.lent());
                let value = self.expr(value)?;
                // `lent(&w).size`: a field of what the reference a call gives points at.
                if let Ty::Borrow { pointee, .. } = value.ty && let Some(saved) = saved && self.layouts.get(pointee.ty()).is_some_and(|layout| matches!(layout.kind, Kind::Record(_))) {
                    let (t, kind) = self.read_given(value, &[name.as_str()], saved, mark)?;
                    return self.finish_expression(t, kind);
                }
                if !self.layouts.properties(value.ty).copy {
                    return Err(error("owned record projection requires an available bound place"));
                }
                let layout = self
                    .layouts
                    .get(value.ty)
                    .ok_or_else(|| error("field access requires a record"))?;
                if !matches!(layout.kind, Kind::Record(_)) {
                    return Err(error("field access requires a record"));
                }
                let field = layout
                    .fields
                    .iter()
                    .enumerate().find(|(_,f)| f.name == *name)
                    .ok_or_else(|| unknown_field(&layout.fields, name))?;
                (field.1.ty, Value::Project(Box::new(value), field.0 as u32))
            }
            a::Expression::Index(value, index) => {
                let value = self.expr(value)?;
                let Some(layout) = self.layouts.get(value.ty) else {
                    return Err(error("indexing requires a fixed array"));
                };
                let Kind::Array(element, len) = layout.kind else {
                    return Err(error("indexing requires a fixed array"));
                };
                let index = self.expect(index, Ty::U64)?;
                (element, Value::Index(Box::new(value), Box::new(index), len, self.check_site()))
            }
            // `&mut *cursor.buffer`, `&*self.buffer`: a reborrow of a `&mut` held in a record.
            a::Expression::Unary(op @ ("&" | "&mut"), _) if let Some(field) = self.held_unique(expr) => {
                let Some(Ty::Borrow { pointee, .. }) = self.hint(field) else { unreachable!() };
                let ty = Ty::Borrow { mutable: *op == "&mut", pointee };
                (ty, self.held_reborrow(field, ty, &[])?.kind)
            }
            // `&*view.item`, `&**r`: what is written after the `*` gives a `&` already.
            a::Expression::Unary("&", target) if !Self::place_syntax(target) && let a::Expression::Unary("*", reference) = &target.kind && matches!(self.hint(reference), Some(Ty::Borrow { mutable: false, .. })) => {
                let given = self.expr(reference)?;
                (given.ty, given.kind)
            }
            a::Expression::Unary("&", target) if Self::place_syntax(target) || matches!(target.kind, a::Expression::Field(..)) && (self.held_reference(target).is_some() || self.element_part(target, false, true).is_some()) => {
                // A shared reference to a place is a value: it lends the place's root, or, when
                // the place is reached through a reference, whatever that reference borrows.
                let pointee = self.part_hint(target).and_then(Pointee::from_ty).ok_or_else(|| error("a reference needs a place whose type is known"))?;
                let ty = Ty::Borrow { mutable: false, pointee };
                let (saved, mark) = (self.lent(), self.carried.len());
                let address = self.argument(expr, ty);
                if address.is_err() { self.loans = saved.loans.clone(); }
                let address = address?;
                self.keep(saved, mark, ty);
                (ty, address.kind)
            }
            a::Expression::Unary("&mut", target) if Self::place_syntax(target) || matches!(target.kind, a::Expression::Field(..)) && (self.held_reference(target).is_some() || self.element_part(target, true, true).is_some()) => {
                // A unique reference to a place, kept as a value.
                let pointee = self.part_hint(target).and_then(Pointee::from_ty).ok_or_else(|| error("a reference needs a place whose type is known"))?;
                let ty = Ty::Borrow { mutable: true, pointee };
                let (saved, mark) = (self.lent(), self.carried.len());
                let address = self.argument(expr, ty);
                if address.is_err() { self.loans = saved.loans.clone(); }
                let address = address?;
                if let Value::Address(place) = &address.kind { self.lasting(place, false)?; }
                self.keep(saved, mark, ty);
                (ty, address.kind)
            }
            _ => {
                return Err(Diagnostic::new(
                    "W0401",
                    expr.span.clone(),
                    if matches!(expr.kind, a::Expression::Try(_)) { "`?` ends a whole `let` value or a whole statement, not part of a larger expression" }
                    else if matches!(&expr.kind, a::Expression::Unary("&" | "&mut", inner) if !Self::place_syntax(inner)) { "unsupported expression: a reference lends a variable, a field or an element; bind the value with `let mut` first and lend that" }
                    else { "unsupported expression: general loans, moves, memory and unsafe primitives require a future checker" },
                ));
            }
        };
        self.finish_expression(t, kind)
    }

    pub(super) fn finish_expression(&self, t: Ty, kind: Value) -> Result<Expr> {
        if !self.contracted && matches!(&kind,Value::Storage{..}) {
            self.needs_contract.set(true);
        }
        // The memory and record proofs read a record of references only where nothing is written
        // through what it holds (docs/wasm-views.md).
        if self.modelled() && self.layouts.changing_views(t) {
            return Err(error("a proof about an `Allocation` or a record's buffers follows a record of `&` references, and this one holds a `&mut`, or a reference to what changes through `&`: pass that reference as its own parameter"));
        }
        // A scalar proof follows a `&mut` held in a local as it follows a `&mut` parameter, and
        // what it was lent from is unknown from the lending on (scalar_vc's `lent`).
        if self.modelled() && self.layouts.lends_unique(t) && !(self.memory_proof && self.returning) {
            return Err(error("a function with a contract cannot hold a `&mut` reference as a value yet"));
        }
        Ok(Expr { ty: t, kind })
    }
}
