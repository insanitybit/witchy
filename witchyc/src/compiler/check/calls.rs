mod memory;
mod named;
mod places;

use super::diagnostics::read_only;
use super::*;

impl Checker<'_> {
    pub(super) fn check_site(&mut self) -> u32 {
        let id = self.next_check_site;
        self.next_check_site += 1;
        id
    }

    /// Select only the direct argument of the resolved variant at the
    /// return root. A user function named like a variant, any nested
    /// constructor or a second expression with the same span is ineligible.
    fn result_payload(&mut self, expr: &a::Expr, ty: Ty, arm: u8, payload: &a::Expr) {
        if ty == self.result && self.returned_constructor == Some((expr as *const a::Expr as usize, ty))
            && let Some((selected, _, item)) = self.layouts.invariant_payload(ty)
            && selected == arm {
            self.returned_constructor = Some((payload as *const a::Expr as usize, item));
        }
    }

    pub(super) fn call_expression(&mut self, expr: &a::Expr, callee: &a::Expr, args: &[a::Expr], expected: Option<Ty>) -> Result<Expr> {
        // What an operation a slice and an array have is called on (asked once for both).
        let operand = match &callee.kind {
            a::Expression::Field(receiver, method) if matches!(method.as_str(), "len" | "at" | "part" | "part_proved" | "split_at" | "split_at_mut" | "index" | "cell" | "copy_from" | "as_bytes" | "read_le64" | "#walk" | "#walk_mut" | "#counted") => self.hint(receiver).or_else(|| self.call_hint(receiver)).or_else(|| self.reborrow_hint(receiver)),
            _ => None,
        };
        let (t, kind) = match &callee.kind {
            a::Expression::Name(name) if name == "#static_allocator" && self.static_initializer && args.is_empty() => {
                (Ty::Allocator, Value::EntryAllocator)
            }
            a::Expression::Name(name) if name == "#static_error" => {
                if !self.static_initializer { return Err(error("static error belongs in a constant initializer")); }
                let Some(first) = args.first() else { return Err(error("static error needs a message")); };
                let message_ty = self.layouts.str_borrow();
                let value = self.expr(first)?;
                let (message, detail) = if let Value::StaticStr(text) = value.kind {
                    let offset = match args.get(1) {
                        Some(index) => self.expect(index, Ty::U64)?,
                        None => Expr { ty: Ty::Unit, kind: Value::Unit },
                    };
                    (Some(text.to_string()), offset)
                } else if args.len() == 1 && self.layouts.sealed_in(value.ty).is_none()
                    && let Some(record) = self.layouts.get(value.ty)
                    && let [message, offset] = record.fields.as_slice()
                    && message.name == "message" && message.ty == message_ty
                    && offset.name == "offset" && offset.ty == Ty::U64
                    && self.layouts.properties(value.ty).copy
                {
                    (None, value)
                } else {
                    return Err(error("static error expects a literal with an optional byte offset, or a record with `message: &str` and `offset: U64`"));
                };
                let op = crate::compiler::logical_body::StaticOp::Error {
                    message, start: expr.span.start, end: expr.span.end,
                };
                (Ty::Unit, Value::Compile(op, Box::new(detail)))
            }
            a::Expression::Name(name) if name == "#static_utf8_literal" => {
                let [a::Expr { kind: a::Expression::Integer(index), .. }] = args else {
                    return Err(error("static UTF-8 backing requires a generated literal index"));
                };
                let ty = self.layouts.str_borrow();
                let bytes = self.layouts.literal_bytes(*index, self.literal_prefix).unwrap_or_else(|| "".into());
                (ty, Value::StaticStr(bytes))
            }
            a::Expression::Name(name) if name == "#validated_utf8_view" => {
                // This private token occurs only at the success exit of the compiler's
                // checked byte-to-text conversion template.
                let [source] = args else { return Err(error("validated UTF-8 view takes one slice")); };
                let Ty::Slice(bytes) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                let source = self.argument(source, Ty::Borrow { mutable: false, pointee: Pointee::Slice(bytes) })?;
                let ty = self.layouts.str_borrow();
                (ty, Value::Widen(Box::new(source)))
            }
            a::Expression::Name(name) if name == "discard" && !self.scope.contains_key(name) => {
                let [arg] = args else { return Err(error("discard takes one value")); };
                let value = self.expr(arg)?;
                let p = self.layouts.properties(value.ty);
                if !p.copy && !p.implicit_discard { return Err(error("`discard(value)` drops a value that holds no owner; one that holds an owner is closed through its type: `value.discard()` or `value.close()`")); }
                (Ty::Unit, Value::Discard(Box::new(value)))
            }
            // `memory.exchange(&mut a, &mut b)`: the one way to put a new owner where a `&mut` reference
            // points, since both places hold a value before and after. It needs no heap.
            a::Expression::Field(receiver, method)
                if method == "exchange" && matches!(&receiver.kind, a::Expression::Name(name) if name == "memory"
                    && !self.scope.contains_key("memory") && !self.signatures.contains_key("memory")
                    && !self.layouts.has_record("memory") || name == crate::parser::generator::MEMORY) => {
                let [left, right] = args else { return Err(error("memory.exchange takes two `&mut` references")); };
                if self.modelled() && self.record_proof.is_none() { return Err(error("this memory proof model does not support `memory.exchange`")); }
                if let Some(taken) = self.standing_exchange(left, right)? { return Ok(taken); }
                // Values that hold references: a call, whose signature says that each place may
                // hold after what either held before (`Checker::held_to_places`).
                if self.signatures.contains_key(crate::parser::EXCHANGED) && [left, right].into_iter().any(|arg|
                    matches!(self.infer_hint(arg, None, 0, &mut 0), Ok(Some(Ty::Borrow { pointee, .. })) if self.layouts.lends(pointee.ty()))) {
                    let callee = a::Expr { kind: a::Expression::Name(crate::parser::EXCHANGED.into()), span: callee.span.clone() };
                    let made = self.expr(&a::Expr { kind: a::Expression::Call(Box::new(callee), args.to_vec()), span: expr.span.clone() })?;
                    return Ok(made);
                }
                let mut places = Vec::new();
                for arg in [left, right] {
                    let place = match &arg.kind {
                        a::Expression::Unary("&mut", target) => self.place(target)?,
                        a::Expression::Name(_) => self.borrowed_place(arg)?,
                        _ => return Err(error("memory.exchange takes two `&mut` references")),
                    };
                    if !place.mutable { return Err(error("memory.exchange needs two values that can change: a `let mut`, or what a `&mut` reference points at")); }
                    if self.layouts.any_immovable() && self.layouts.immovable_type(place.ty) { return Err(self.immovable_assigned(place.ty)); }
                    // The same authority as an assignment to the place: a field of a sealed or
                    // invariant-bearing type is written only where its type allows, and nothing is lent.
                    self.unsealed_write(&place, false)?;
                    // A field is written beside loans of the value's other fields, as an
                    // assignment writes it (`&(*self).keep` beside `(*self).kept`, review of the
                    // generator lowering); the whole value, or a field it is part of, still conflicts.
                    let id = self.loan_id(&place);
                    self.access(id, true)?;
                    self.available(&place)?;
                    places.push(place);
                }
                // Two fields of one value are different places when their paths part at a field
                // before either passes through an element; otherwise the two must not share a value.
                let parted = places[0].projections.iter().zip(&places[1].projections)
                    .map(|pair| match pair { (Projection::Field { ordinal: one }, Projection::Field { ordinal: other }) => Some(one != other), _ => None })
                    .find(|step| *step != Some(false)) == Some(Some(true));
                if !(places[0].identity == places[1].identity && parted) {
                    let saved = (self.lent(), self.carried.len());
                    // Each is lent as `&mut place` lends it: the field path, so a loan of
                    // another field of the same value stays (`&(*self).keep` beside
                    // `&mut (*self).kept`, review of the generator lowering).
                    let (one, other) = (self.loan_id(&places[0]), self.loan_id(&places[1]));
                    let both = self.loan(one, true).and_then(|()| self.loan(other, true));
                    self.unlend(saved);
                    both?;
                }
                let (right, left) = (places.pop().expect("two places"), places.pop().expect("two places"));
                if left.ty != right.ty { return Err(error("memory.exchange takes two values of one type")); }
                if self.layouts.lends(left.ty) { return Err(error("memory.exchange takes storable values, not values that hold a reference: exchange them through a function (`replace.replace(&mut place, next)`, or one of your own over `T: Any`), whose signature says what each may hold after")); }
                // A token is never written in place, through a reference or not: it is moved to
                // the operation that consumes it (OWNERSHIP-DESIGN §5).
                if self.layouts.holds_token(left.ty) { return Err(error("a permission token is not exchanged in place: it is moved, and only a token operation consumes it")); }
                (Ty::Unit, Value::Exchange(left, Box::new(right)))
            }
            a::Expression::Name(name) if matches!(name.as_str(), "Ok" | "Err")
                && !self.scope.contains_key(name) => {
                let ty = expected.ok_or_else(|| error("Result constructors require a concrete expected Result type"))?;
                let arms = self.layouts.result_sum(ty).ok_or_else(|| error("Result constructor requires a Result context"))?.arms.clone();
                let [payload] = args else { return Err(error("Result constructor requires one payload")); };
                let arm = u8::from(name == "Err");
                let mark = self.carried.len();
                self.result_payload(expr, ty, arm, payload);
                let temporaries = self.temporaries.len();
                let payload = self.expect(payload, arms[arm as usize])?;
                self.read_out(mark, arms[arm as usize], temporaries);
                let variant = (arm as usize, arms.len());
                if let Some(built) = self.built.as_mut() { built.push((expr.span.clone(), vec![self.carried[mark..].to_vec()])); }
                self.variant_built(&expr.span, mark, variant);
                (ty, Value::Sum { arm, payload: Box::new(payload) })
            }
            a::Expression::Name(_) | a::Expression::Field(..) if let Some(named) = self.constructor(callee) => {
                let (ty, arm) = self.built(named, expected)?;
                let payload_ty = self.layouts.sum(ty).expect("a sum").arms[arm as usize];
                if payload_ty == Ty::Unit { return Err(error("this variant holds nothing: write its name alone")); }
                // `Variant(a, b)`: the values together, by position.
                let together;
                let payload = match args {
                    [] => return Err(error("this variant holds a value")),
                    [one] => one,
                    many => {
                        together = a::Expr { kind: a::Expression::Record(many.iter().enumerate().map(|(index, value)| (index.to_string(), value.clone())).collect()), span: many[0].span.clone() };
                        &together
                    }
                };
                let mark = self.carried.len();
                if args.len() == 1 { self.result_payload(expr, ty, arm, payload); }
                let written = payload.span.clone();
                (self.parted, self.recorded) = (None, None);
                let temporaries = self.temporaries.len();
                let payload = self.expect(payload, payload_ty)?;
                self.read_out(mark, payload_ty, temporaries);
                let mut given = Some(self.given_since(mark, &written));
                if args.len() == 1 && let Some(built) = self.built.as_mut() { built.push((expr.span.clone(), vec![self.carried[mark..].to_vec()])); }
                let payload = [payload];
                self.built_places(ty, Some(arm as usize), &expr.span, &payload, &[self.carried[mark..].to_vec()])?;
                let [payload] = payload;
                // A sum with several lifetime parameters: the payload's loans are at the
                // positions the variant's declared type names (§4.1).
                if let Some(table) = self.layouts.nominal(ty).and_then(|name| self.layouts.positional.get(name)).cloned() && let Some(part) = table.parts.get(arm as usize) {
                    let given = given.take().unwrap_or_default();
                    let mut positions = self.given_at(table.count, part, &payload, &given);
                    let loans = self.carried[mark..].to_vec();
                    for loan in &loans { if !positions.iter().any(|p| p.contains(loan)) { for p in &mut positions { p.push(*loan); } } }
                    self.parted = Some((expr.span.clone(), Held { loans, variants: None, positions: Some(positions), through: None, fields: None }));
                } else if let Some(sum) = self.layouts.sum(ty) {
                    let count = sum.arms.len();
                    self.variant_built(&expr.span, mark, (arm as usize, count));
                }
                (ty, Value::Sum { arm, payload: Box::new(payload) })
            }
            a::Expression::Name(name)
                if self.layouts.has_record(name)
                    && !self.scope.contains_key(name)
                    =>
            {
                self.visible(name, &callee.span)?;
                let ty = match self.closure_type(name)?.map_or_else(|| self.layouts.constructor(name, expected), Ok) {
                    Ok(ty) => ty,
                    // A generic record whose type is not given: what its field values are may settle it.
                    Err(refusal) => {
                        let mut visits = 0;
                        let mut fields = Vec::with_capacity(args.len());
                        for arg in args { fields.push(self.infer_hint(arg, None, 0, &mut visits)?); }
                        let given = self.closure_given(name);
                        self.layouts.constructed_from(name, &fields, &given)?.ok_or(refusal)?
                    }
                };
                // Built only as the value returned, of the result's type: the contract shows its invariant.
                let covered = self.returned_constructor == Some((expr as *const a::Expr as usize, ty));
                self.unsealed_covered(ty, covered)?;
                let fields = self.layouts.get(ty).unwrap().fields.clone();
                if fields.len() != args.len() {
                    return Err(error(format!("record constructor arity mismatch: `{}` has {} field{}, and {} {} given",
                        name.split('@').next().unwrap_or(name), fields.len(), if fields.len() == 1 { "" } else { "s" }, args.len(), if args.len() == 1 { "is" } else { "are" })));
                }
                let standing = !self.layouts.standing(ty).is_empty();
                if standing { self.standing_literal(ty, args)?; }
                let mark = self.carried.len();
                let mut each: Vec<super::loan_flow::Carries> = Vec::new();
                let values = args
                    .iter()
                    .zip(fields)
                    .map(|(arg, field)| {
                        let before = self.carried.len();
                        (self.parted, self.recorded) = (None, None);
                        let temporaries = self.temporaries.len();
                        let value = self.expect(arg, field.ty)?;
                        self.read_out(before, field.ty, temporaries);
                        let given = self.given_since(before, &arg.span);
                        each.push(given);
                        Ok(value)
                    })
                    .collect::<Result<Vec<_>>>()?;
                if standing { self.standing_given(ty, args, mark, &mut each); }
                let taken: Vec<Vec<u32>> = each.iter().map(|given| given.loans.clone()).collect();
                self.built_places(ty, None, &expr.span, &values, &taken)?;
                if standing { self.standing_values(ty, args, &each.iter().map(|given| given.loans.clone()).collect::<Vec<_>>())?; }
                if let Some(built) = self.built.as_mut() { built.push((expr.span.clone(), each.iter().map(|given| given.loans.clone()).collect())); }
                // A type with several lifetime parameters: each field's loans are at the
                // positions its declared type names (§4.1).
                if let Some(table) = self.layouts.nominal(ty).and_then(|name| self.layouts.positional.get(name)).cloned() && table.parts.len() == each.len() {
                    let mut positions: Vec<Vec<u32>> = vec![Vec::new(); table.count];
                    for ((given, part), value) in each.iter().zip(&table.parts).zip(&values) {
                        for (k, loans) in self.given_at(table.count, part, value, given).into_iter().enumerate() { positions[k].extend(loans); }
                    }
                    let loans = self.carried[mark..].to_vec();
                    for loan in &loans { if !positions.iter().any(|p| p.contains(loan)) { for p in &mut positions { p.push(*loan); } } }
                    self.parted = Some((expr.span.clone(), Held { loans, variants: None, positions: Some(positions), through: None, fields: None }));
                }
                (ty, Value::Aggregate(values))
            }
            a::Expression::Name(name)
                if name != "main"
                    && !self.scope.contains_key(name)
                    =>
            {
                self.named_call(name, &callee.span, &expr.span, args, expected)?
            }
            a::Expression::Field(receiver, method)
                if method == "vacant" && matches!(&receiver.kind, a::Expression::Name(name) if name == "memory")
                    && !self.scope.contains_key("memory") && !self.signatures.contains_key("memory")
                    && !self.layouts.has_record("memory") => {
                return Err(error("`memory.vacant(value)` is a statement of its own: it ends the value and gives nothing back"));
            }
            a::Expression::Field(receiver, method)
                if matches!(&receiver.kind, a::Expression::Name(name) if name == "memory")
                    && !self.scope.contains_key("memory") && !self.signatures.contains_key("memory")
                    && !self.layouts.has_record("memory") => {
                self.memory_call(method, args, expected)?
            }
            // Slices (docs/design-slices.md): `a.slice()` of a fixed array; `len`, `at` and
            // `part` of a `&[T]`. Each checks its bounds where it runs.
            // The same of an array that a reference no name holds points at (`view.cells.slice()`).
            a::Expression::Field(receiver, method) if (method == "slice" || method == "slice_mut") && args.is_empty() && let Some((reference, _)) = self.held_array(receiver) => {
                if self.modelled() { return Err(error("a function with a contract borrows named values only: bind the value with `let` first")); }
                let mutable = method == "slice_mut";
                let given = self.given(&reference, mutable, &[])?;
                let inner = self.reread_of(&reference.span, given.ty);
                let Ty::Borrow { mutable: unique, pointee } = given.ty else { unreachable!("a reference, as hinted") };
                if mutable && !unique { return Err(error("cannot borrow this array as mutable: it is reached through a shared reference (`&`), and nothing is written through one")); }
                let Some(Kind::Array(element, length)) = self.layouts.get(pointee.ty()).map(|a| a.kind.clone()) else { unreachable!("an array, as hinted") };
                let Ty::Slice(id) = self.layouts.slice_of(element)? else { unreachable!() };
                let ty = Ty::Borrow { mutable, pointee: Pointee::Slice(id) };
                self.note_reread(&expr.span, ty, inner);
                (ty, Value::SliceWhole(Box::new(given), length))
            }
            a::Expression::Field(receiver, method) if (method == "slice" || method == "slice_mut") && args.is_empty() && self.hint(receiver).is_some_and(|t| matches!(self.layouts.get(t).map(|a| &a.kind), Some(Kind::Array(..)))) => {
                // `slice_mut()` lends the array uniquely: its elements may be written through it.
                let mutable = method == "slice_mut";
                let borrowed = self.expr(&a::Expr { kind: a::Expression::Unary(if mutable { "&mut" } else { "&" }, receiver.clone()), span: receiver.span.clone() })?;
                let Value::Address(place) = borrowed.kind else { return Err(error("`slice()` is taken of a named array: bind it with `let` first")) };
                let Some(Kind::Array(element, length)) = self.layouts.get(place.ty).map(|a| a.kind.clone()) else { unreachable!("checked above") };
                let Ty::Slice(id) = self.layouts.slice_of(element)? else { unreachable!() };
                let inner = self.reread_of(&receiver.span, borrowed.ty);
                self.note_reread(&expr.span, Ty::Borrow { mutable, pointee: Pointee::Slice(id) }, inner);
                (Ty::Borrow { mutable, pointee: Pointee::Slice(id) }, Value::SliceOf(place, length))
            }
            // `a.len()` of a fixed array is its slice's.
            a::Expression::Field(receiver, method) if method == "len" && args.is_empty() && operand
                .is_some_and(|t| { let t = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t }; matches!(self.layouts.get(t).map(|a| &a.kind), Some(Kind::Array(..))) }) => {
                let at = |kind| a::Expr { kind, span: receiver.span.clone() };
                let named = matches!(receiver.kind, a::Expression::Name(_)) && matches!(self.hint(receiver), Some(Ty::Borrow { .. }));
                let array = if named { at(a::Expression::Unary("*", receiver.clone())) } else { (**receiver).clone() };
                let slice = at(a::Expression::Call(Box::new(at(a::Expression::Field(Box::new(array), "slice".into()))), Vec::new()));
                let length = at(a::Expression::Call(Box::new(at(a::Expression::Field(Box::new(slice), "len".into()))), Vec::new()));
                let length = self.expr(&length)?;
                (length.ty, length.kind)
            }
            a::Expression::Field(receiver, method) if matches!(method.as_str(), "len" | "at" | "part" | "part_proved" | "split_at" | "split_at_mut" | "index" | "cell" | "copy_from" | "as_bytes" | "read_le64" | "#walk" | "#walk_mut" | "#counted") && matches!(operand, Some(Ty::Borrow { pointee: Pointee::Slice(_), .. })) => {
                // As for a call: a result that holds no reference (`len`, `s[i]`) ends the loan
                // reading the slice took, so `s[0] + s[1]` reads a unique slice twice.
                // A `&mut` slice that a record holds is lent on, not moved out: shared where the
                // operation only reads it.
                let (saved, mark) = (self.lent(), self.carried.len());
                let reads = matches!(method.as_str(), "len" | "index" | "read_le64");
                let slice = self.given(receiver, !reads, &[])?;
                let inner = self.reread_of(&receiver.span, slice.ty);
                let Ty::Borrow { pointee: Pointee::Slice(id), mutable } = slice.ty else { unreachable!("checked above") };
                let utf8 = self.layouts.is_str(id);
                if utf8 && !matches!(method.as_str(), "len" | "as_bytes" | "part" | "part_proved") {
                    return Err(error("use as_bytes() to access the bytes of borrowed UTF-8 text"));
                }

                let (ty, value) = match (method.as_str(), args) {
                    ("len", []) => (Ty::U64, Value::SliceLen(Box::new(slice))),
                    ("as_bytes", []) if utf8 => {
                        let Ty::Slice(bytes) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                        (Ty::Borrow { mutable: false, pointee: Pointee::Slice(bytes) }, Value::Widen(Box::new(slice)))
                    }
                    ("read_le64", [index]) if self.layouts.slice_element(id) == Ty::Unsigned(Scalar::U8) => {
                        let index = self.expect(index, Ty::U64)?;
                        (Ty::U64, Value::SliceReadLe64(Box::new(slice), Box::new(index), self.check_site()))
                    }
                    ("read_le64", [_]) => return Err(error("read_le64() requires a byte slice")),
                    ("as_bytes", []) => return Err(error("as_bytes() requires borrowed UTF-8 text")),
                    // `s[i]` (written `s.index(i)` by the rewrite of `[]`): a copy; past the end traps.
                    ("index", [index]) => {
                        let element = self.layouts.slice_element(id);
                        if !self.layouts.properties(element).copy { return Err(error("`s[i]` copies an element: for one that is not Copy, use `s.at(i)`, which lends it")); }
                        let index = self.expect(index, Ty::U64)?;
                        let site = self.check_site();
                        (element, Value::SliceIndex(Box::new(slice), Box::new(index), Some(site)))
                    }
                    // `s[i]` in `for i in a..s.len()` (iteration.rs `COUNTED`): below the length
                    // read once, which a slice keeps, so no test.
                    (crate::compiler::iteration::COUNTED, [index]) if !mutable && self.layouts.properties(self.layouts.slice_element(id)).copy => {
                        let index = self.expect(index, Ty::U64)?;
                        (self.layouts.slice_element(id), Value::SliceIndex(Box::new(slice), Box::new(index), None))
                    }
                    // `Result<&T, U64>`, as a Vec's `at`: `for item in slice` walks it.
                    ("at", [index]) => {
                        let index = self.expect(index, Ty::U64)?;
                        let element = self.layouts.slice_element(id);
                        let pointee = Pointee::from_ty(element).ok_or_else(|| error(REFERENCE_ELEMENT))?;
                        let result = self.layouts.result([Ty::Borrow { mutable, pointee }, Ty::U64])?;
                        (result, Value::SliceAt(Box::new(slice), Box::new(index), crate::compiler::logical_body::Reach::Result))
                    }
                    // `s.cell(i)`: a reference to element `i`, shared or unique as the slice is;
                    // past the end traps. `s[i] = v` is written with it.
                    // The element of a `for` over a shared slice (iteration.rs `Way::Slice`), at a
                    // counter below the length read once: no test.
                    (crate::compiler::iteration::WALK_MUT, [index]) if mutable => {
                        let index = self.expect(index, Ty::U64)?;
                        let pointee = Pointee::from_ty(self.layouts.slice_element(id)).ok_or_else(|| error(REFERENCE_ELEMENT))?;
                        (Ty::Borrow { mutable: true, pointee }, Value::SliceAt(Box::new(slice), Box::new(index), crate::compiler::logical_body::Reach::Walk))
                    }
                    (crate::compiler::iteration::WALK, [index]) if !mutable => {
                        let index = self.expect(index, Ty::U64)?;
                        let pointee = Pointee::from_ty(self.layouts.slice_element(id)).ok_or_else(|| error(REFERENCE_ELEMENT))?;
                        (Ty::Borrow { mutable: false, pointee }, Value::SliceAt(Box::new(slice), Box::new(index), crate::compiler::logical_body::Reach::Walk))
                    }
                    ("cell", [index]) => {
                        let index = self.expect(index, Ty::U64)?;
                        let pointee = Pointee::from_ty(self.layouts.slice_element(id)).ok_or_else(|| error(REFERENCE_ELEMENT))?;
                        (Ty::Borrow { mutable, pointee }, Value::SliceAt(Box::new(slice), Box::new(index), crate::compiler::logical_body::Reach::Trap(self.check_site())))
                    }
                    ("part", [from, to]) => {
                        let from = self.expect(from, Ty::U64)?;
                        let to = self.expect(to, Ty::U64)?;
                        (slice.ty, Value::SlicePart(Box::new(slice), Box::new(from), Box::new(to), (!utf8).then(|| self.check_site())))
                    }
                    // `s.split_at(at)` and `s.split_at_mut(at)`: the elements before `at` and from
                    // it, as two slices that both hold the slice's loan; `at > len` traps. The
                    // parts never overlap, so two unique parts are in use together, as two ranges
                    // split from one are (docs/pointer-memory.md, "Permission tokens").
                    ("split_at" | "split_at_mut", [at]) => {
                        if method == "split_at_mut" && !mutable { return Err(error("`split_at_mut` splits a unique slice (`&mut [T]`); a shared one is split with `split_at`")); }
                        if method == "split_at" && mutable { return Err(error("a unique slice (`&mut [T]`) is split with `split_at_mut`")); }
                        let named = |e: &Expr| matches!(&e.kind, Value::ReadPlace(p) | Value::Move { place: p, .. }
                            if !p.pointer && p.projections.iter().all(|step| matches!(step, crate::compiler::logical_place::Projection::Field { .. })));
                        if !named(&slice) { return Err(error(format!("`{method}` splits a slice that has a name: bind it with `let` first"))); }
                        let at = self.expect(at, Ty::U64)?;
                        if !(matches!(at.kind, Value::U64(_)) || named(&at)) { return Err(error(format!("`{method}` takes a position that is a name or a number: bind it with `let` first"))); }
                        let length = Expr { ty: Ty::U64, kind: Value::SliceLen(Box::new(slice.clone())) };
                        let zero = Expr { ty: Ty::U64, kind: Value::U64(0) };
                        let before = Expr { ty: slice.ty, kind: Value::SlicePart(Box::new(slice.clone()), Box::new(zero), Box::new(at.clone()), (!utf8).then(|| self.check_site())) };
                        let after = Expr { ty: slice.ty, kind: Value::SlicePart(Box::new(slice.clone()), Box::new(at), Box::new(length), (!utf8).then(|| self.check_site())) };
                        let pair = self.layouts.anonymous(vec![("0".into(), slice.ty), ("1".into(), slice.ty)])?;
                        (pair, Value::Aggregate(vec![before, after]))
                    }
                    ("part_proved", [from, to]) => {
                        let from = self.expect(from, Ty::U64)?;
                        let to = self.expect(to, Ty::U64)?;
                        (slice.ty, Value::SliceWithin(Box::new(slice), Box::new(from), Box::new(to), self.check_site()))
                    }
                    // `target.copy_from(source)`: the source's elements over the target's, in one
                    // loop of whole words, after one test that the lengths are equal (else a
                    // trap): what `for i in 0..n: target[i] = source[i]` does with a test and a
                    // write an element. The target is unique and stays lent while the source
                    // is read, so the two are never the same elements. An element is one plain
                    // number, so any bytes copied are a value of it.
                    ("copy_from", [source]) => {
                        if !mutable { return Err(error("`copy_from` writes the slice: it takes a `&mut [T]`")); }
                        let element = self.layouts.slice_element(id);
                        if !matches!(element, Ty::Unsigned(_) | Ty::I64 | Ty::F64) { return Err(error("`copy_from` copies numbers (U8, U16, U32, U64, I64, F64): write other elements one at a time")); }
                        let source = self.expect(source, Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) })?;
                        (Ty::Unit, Value::SliceCopy(Box::new(slice), Box::new(source)))
                    }
                    _ => return Err(error("a slice has `len()`, `at(index)`, `cell(index)`, `s[index]`, `part(from, to)`, `split_at(at)` and, a unique one, `split_at_mut(at)` and `copy_from(source)`")),
                };
                self.keep(saved, mark, ty);
                // An element read out (`s[i]`) carries what the elements do, not the slice's own
                // loan; a reference to one gives that when it is read through.
                if let Value::SliceIndex(..) = value {
                    if let Some(inner) = &inner && self.layouts.lends(ty) { self.carry_inner(mark, inner); }
                    self.reread = None;
                } else { self.note_reread(&expr.span, ty, inner); }
                (ty, value)
            }
            a::Expression::Field(receiver, method)
                if matches!(&receiver.kind, a::Expression::Name(n) if n == "U64")
                && !self.scope.contains_key("U64") && Bits::word_method(method).is_some() => {
                let (op, arity) = Bits::word_method(method).unwrap();
                if args.len() != arity { return Err(error("wrong number of word operands")); }
                let (input, output) = self.word_method_types(op)?;
                let values = args.iter().map(|arg| self.expect(arg, input)).collect::<Result<Vec<_>>>()?;
                (output, Value::Bits(u32::MAX, op, values))
            }
            // `I64.from_bits(u)` is the I64 with the 64 bits of a U64, and `I64.bits(i)` those bits
            // again. Neither traps; the checked conversions are written with them in the library.
            a::Expression::Field(receiver, method) if matches!(&receiver.kind, a::Expression::Name(name) if name == "I64") && !self.scope.contains_key("I64")
                && matches!(method.as_str(), "from_bits" | "bits") => {
                let [arg] = args else { return Err(error("an I64 conversion takes one value")); };
                if method == "from_bits" { let value = self.expect(arg, Ty::U64)?; self.signed(Signed::FromBits, vec![value])? }
                else { let value = self.expect(arg, Ty::I64)?; self.signed(Signed::Bits, vec![value])? }
            }
            // `F64.from_u64(n)`, `F64.sqrt(x)` and the rest (docs/wasm-f64.md): conversions are
            // written out, as for I64; only `to_i64` traps (NaN, or outside I64).
            a::Expression::Field(receiver, method) if matches!(&receiver.kind, a::Expression::Name(name) if name == "F64") && !self.scope.contains_key("F64")
                && matches!(method.as_str(), "from_bits" | "bits" | "from_u64" | "from_i64" | "to_i64" | "sqrt" | "abs" | "floor") => {
                use crate::compiler::logical_body::Float as F;
                let [arg] = args else { return Err(error("an F64 conversion or function takes one value")); };
                let (op, input) = match method.as_str() {
                    "from_bits" => (F::FromBits, Ty::U64), "from_u64" => (F::FromU64, Ty::U64), "from_i64" => (F::FromI64, Ty::I64),
                    "bits" => (F::Bits, Ty::F64), "to_i64" => (F::ToI64, Ty::F64), "sqrt" => (F::Sqrt, Ty::F64), "abs" => (F::Abs, Ty::F64), _ => (F::Floor, Ty::F64),
                };
                let value = self.expect(arg, input)?;
                self.float(op, vec![value])?
            }
            a::Expression::Field(receiver, method)
                if matches!(&receiver.kind, a::Expression::Name(name) if name == "Usize")
                    && !self.scope.contains_key("Usize") && matches!(method.as_str(), "checked" | "max") =>
            {
                let scalar = self.layouts.unsigned("Usize").expect("target word");
                if method == "max" {
                    if !args.is_empty() { return Err(error("Usize.max takes no arguments")); }
                    (Ty::U64, Value::U64(scalar.layout().maximum()))
                } else {
                    let [arg] = args else { return Err(error("Usize.checked takes a U64")); };
                    let value = self.expect(arg, Ty::U64)?;
                    if scalar.layout().bits == 64 {
                        (Ty::Unsigned(scalar), Value::Widen(Box::new(value)))
                    } else {
                        // Use the checked unsigned arithmetic path, including its proof rule.
                        let zero = Expr { ty: Ty::U64, kind: Value::U64(0) };
                        (Ty::Unsigned(scalar), Value::Binary(self.check_site(), Binary::Add, Box::new(value), Box::new(zero)))
                    }
                }
            }
            // `U8.truncate(value)` keeps the low bits: value modulo 2^width. Total, no trap.
            a::Expression::Field(receiver, method) if method == "truncate" => {
                let a::Expression::Name(name) = &receiver.kind else {
                    return Err(error("expected scalar type in truncating conversion"));
                };
                if self.scope.contains_key(name) {
                    return Err(error("shadowed scalar conversion"));
                }
                let scalar = Scalar::named(name).filter(|s| s.narrow_index().is_some())
                    .ok_or_else(|| error("truncating conversion targets U8, U16 or U32"))?;
                let [arg] = args else {
                    return Err(error("truncating conversion takes one U64"));
                };
                let value = self.expect(arg, Ty::U64)?;
                let modulus = Expr { ty: Ty::U64, kind: Value::U64(scalar.layout().maximum() + 1) };
                let low = Expr { ty: Ty::U64, kind: Value::Binary(self.check_site(), Binary::Rem, Box::new(value), Box::new(modulus)) };
                (Ty::Unsigned(scalar), Value::Widen(Box::new(low)))
            }
            a::Expression::Field(receiver, method) if method == "to_u64" => {
                let a::Expression::Name(name) = &receiver.kind else {
                    return Err(error("expected scalar type in widening conversion"));
                };
                if self.scope.contains_key(name) {
                    return Err(error("shadowed scalar conversion"));
                }
                // `F64.to_u64(x)`: there is none; say the two steps there are.
                if name == "F64" {
                    return Err(error("`F64.to_u64` does not exist: `F64.to_i64(x)` truncates toward zero (and traps on NaN or outside I64), then `.to_u64()` gives a Result, Err when it is negative"));
                }
                let scalar = self.layouts.unsigned(name)
                    .ok_or_else(|| error(format!("`{name}.to_u64` widens an unsigned type (U8, U16, U32); `{name}` is not one")))?;
                let [arg] = args else {
                    return Err(error("widening conversion takes one scalar"));
                };
                (
                    Ty::U64,
                    Value::Widen(Box::new(self.expect(arg, Ty::Unsigned(scalar))?)),
                )
            }
            // `input.next_byte()`: the next byte of the run's input as a number, or 256 when it has ended.
            // `input.next_run()`: up to seven bytes, lowest first, their count in the top byte (0: ended);
            // a run stops after a newline or a byte of 128 or more.
            a::Expression::Field(receiver, method) if ((method == "next_byte" || method == "next_run") && args.is_empty() || method == "next_bytes")
                && matches!(&receiver.kind, a::Expression::Name(name) if self.scope.get(name).is_some_and(|local|
                    matches!(local.ty, Ty::Input | Ty::Console | Ty::Borrow { pointee: Pointee::Input | Pointee::Console, .. }))) => {
                if self.scope.get(match &receiver.kind { a::Expression::Name(name) => name, _ => unreachable!() }).is_some_and(|local| matches!(local.ty, Ty::Console | Ty::Borrow { pointee: Pointee::Console, .. })) {
                    return Err(error(format!("{method} requires available Console<Read> authority")));
                }
                let place = if self.scope.get(match &receiver.kind { a::Expression::Name(name) => name, _ => unreachable!() }).is_some_and(|local| matches!(local.ty, Ty::Borrow { .. })) {
                    self.borrowed_place(receiver)?
                } else { self.place(receiver)? };
                self.available(&place)?;
                let saved = (self.lent(), self.carried.len());
                self.loan(place.identity, false)?;
                let operation = if method == "next_bytes" {
                    let [arg] = args else { return Err(error("next_bytes takes one &mut [U8]")); };
                    let Ty::Slice(id) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                    let target = self.expect(arg, Ty::Borrow { mutable: true, pointee: Pointee::Slice(id) })?;
                    Value::Host(crate::compiler::host::HostOp::InputBulk, Some(place), vec![target])
                } else {
                    Value::Read(place, method == "next_run")
                };
                self.unlend(saved);
                (Ty::U64, operation)
            }
            a::Expression::Field(receiver, method) if method == "print_int" || method == "print_byte" || method == "print_word" || method == "print_bytes" => {
                // The byte slice stays lent for this synchronous call, as in File.raw_write.
                let wanted = if method == "print_bytes" {
                    let Ty::Slice(id) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                    Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) }
                } else if method == "print_byte" { Ty::Unsigned(Scalar::U8) } else { Ty::U64 };
                let place = if let a::Expression::Name(name) = &receiver.kind {
                    if self.scope.get(name).is_some_and(|local| matches!(local.ty, Ty::Borrow { .. })) {
                        self.borrowed_place(receiver)?
                    } else { self.place(receiver)? }
                } else { self.place(receiver)? };
                if !matches!(place.ty, Ty::Console | Ty::Host(crate::compiler::host::Host::Stderr)) {
                    return Err(error(format!("{method} requires available Console<Write> authority")));
                }
                self.available(&place)?;
                let [arg] = args else { return Err(error(match method.as_str() { "print_bytes" => "print_bytes takes one &[U8]", "print_byte" => "print_byte takes one U8", "print_word" => "print_word takes one U64: eight bytes, the lowest first", _ => "print_int takes one U64" })); };
                let saved = (self.lent(), self.carried.len());
                self.loan(place.identity, false)?;
                let value = self.expect(arg, wanted);
                self.unlend(saved);
                (Ty::Unit, Value::Print(place, Box::new(value?), method == "print_word"))
            }
            // `Task.spawn(&allocator, bytes, work, input)`: a task that will run the function
            // `work(input)` on a stack of `bytes` (library/wasm-tasks.wy). The input is moved
            // into the task, so it refers to nothing outside itself: the input holds no
            // references. `Err(input)` when there is no memory. A named function, not a
            // closure: a closure's input would be a type argument of its call trait, which a
            // capability (a socket a task serves) never is. The call is checked as written,
            // `work(input)`; it runs at the task's first step, so it is no pause of this function.
            a::Expression::Field(receiver, method) if method == "spawn" && matches!(&receiver.kind, a::Expression::Name(name) if name == "Task") && !self.scope.contains_key("Task") => {
                if self.contracted { return Err(error("a function with a contract cannot run, make or pause a task")); }
                // `Task.spawn(&allocator, bytes, closure)`: work that takes over what it needs
                // (`fn() -> (): serve(socket)`). Its function is the closure record's own
                // `call_once`, a named non-generic function whose input is the record.
                if let [allocator, bytes, work] = args {
                    let saved = (self.lent(), self.carried.len());
                    let allocator = self.argument(allocator, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                    self.unlend(saved);
                    let allocator = allocator?;
                    let bytes = self.expect(bytes, Ty::U64)?;
                    let mark = self.sites.len();
                    let call = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(work.clone()), "start_task".into()), span: work.span.clone() }), vec![]), span: expr.span.clone() };
                    let entry = self.expr(&call)?;
                    self.sites.truncate(mark);
                    let Value::Call(ref instance) = entry.kind else { return Err(error("Task.spawn with two arguments runs a closure that takes over what it needs: `fn() -> (): serve(socket)`")) };
                    let [given] = instance.args.as_slice() else { return Err(error("Task.spawn runs a closure with no arguments")) };
                    let (name, definition) = self.signatures.iter().find(|(_, sig)| sig.definition == instance.definition).ok_or_else(|| error("Task.spawn runs a closure that takes over what it needs"))?;
                    // A closure's own `call_once`, or, in generic code given a `W: once fn() -> ()`,
                    // the trait's, which each instance of that code resolves to the closure's own.
                    let trait_method = name.split('@').next() == Some("WitchyOnce0.start_task");
                    // A closure written in a generic function has that function's type parameters
                    // (parser/closure.rs): its instance is planned like any call's.
                    if !trait_method && definition.requires { return Err(error("Task.spawn runs a closure's own `call_once`")); }
                    // The work gives nothing back: a closure's own `call_once` returns `()`, or a
                    // type parameter's bound is `WitchyOnce0<()>`.
                    let gives_nothing = match self.layouts.nominal(given.ty) {
                        Some(record) if record.starts_with("Closure#") => self.method_named(record, "call_once").is_some_and(|(_, sig)| sig.result == Ty::Unit),
                        _ => match given.ty {
                            Ty::Param { index, .. } => self.signatures.values().find(|sig| sig.definition == self.definition)
                                .and_then(|sig| sig.bounds.get(index as usize)).is_some_and(|bounds| bounds.iter().any(|b| b == "WitchyOnce0<()>")),
                            _ => false,
                        },
                    };
                    if !gives_nothing { return Err(error("a task's work gives nothing back: what it makes, it hands on through what it took over")); }
                    let input_ty = given.ty;
                    if self.layouts.lends(input_ty) || matches!(input_ty, Ty::Borrow { .. }) {
                        return Err(error("a task's input moves into the task, so it holds no references"));
                    }
                    if let Some(shown) = self.unbounded_parameter(input_ty) {
                        return Err(error(format!("the parameter type `{shown}` may not live long enough: a task's input moves into the task, which may outlive this call, and a value of `{shown}` may be a reference; bound it `{shown}: 'static`")));
                    }
                    let ty = self.layouts.result([Ty::Host(crate::compiler::host::Host::Task), input_ty])?;
                    return Ok(Expr { ty, kind: Value::TaskSpawn { allocator: Box::new(allocator), bytes: Box::new(bytes), entry: Box::new(entry) } });
                }
                let [allocator, bytes, work, input] = args else { return Err(error("Task.spawn takes an allocator, a stack size in bytes, a function and its input")); };
                // The name means what a call by it means here: this file's own function first.
                // A generic function is run as the instance its input's type selects, as any
                // call by that name would be (the typed result of a group's child is written
                // by one: library/wasm-group.wy).
                if !matches!(&work.kind, a::Expression::Name(name) if !self.scope.contains_key(name) && self.signatures.contains_key(&self.function_named(name))) {
                    return Err(error("Task.spawn runs a function named here: `Task.spawn(&allocator, 4096, serve, socket)`"));
                }
                // Its input arrives at the task's first step, where no caller's facts can show
                // a `requires`; a body proved assuming one would run unchecked (review round 30).
                if matches!(&work.kind, a::Expression::Name(name) if self.signatures.get(&self.function_named(name)).is_some_and(|sig| sig.requires)) {
                    return Err(error("a task's function has no `requires`: nothing shows it when the task starts; check the input in the function instead"));
                }
                let saved = (self.lent(), self.carried.len());
                let allocator = self.argument(allocator, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                self.unlend(saved);
                let allocator = allocator?;
                let bytes = self.expect(bytes, Ty::U64)?;
                let mark = self.sites.len();
                let call = a::Expr { kind: a::Expression::Call(Box::new(work.clone()), vec![input.clone()]), span: expr.span.clone() };
                let entry = self.expr(&call)?;
                self.sites.truncate(mark);
                let Value::Call(ref instance) = entry.kind else { return Err(error("Task.spawn runs a function of one parameter")) };
                let [given] = instance.args.as_slice() else { return Err(error("Task.spawn runs a function of one parameter, its input")) };
                if entry.ty != Ty::Unit { return Err(error("a task's function returns nothing: what it makes, it hands on through its input")); }
                let input_ty = given.ty;
                if self.layouts.lends(input_ty) || matches!(input_ty, Ty::Borrow { .. }) {
                    return Err(error("a task's input moves into the task, so it holds no references"));
                }
                if let Some(shown) = self.unbounded_parameter(input_ty) {
                    return Err(error(format!("the parameter type `{shown}` may not live long enough: a task's input moves into the task, which may outlive this call, and a value of `{shown}` may be a reference; bound it `{shown}: 'static`")));
                }
                let ty = self.layouts.result([Ty::Host(crate::compiler::host::Host::Task), input_ty])?;
                (ty, Value::TaskSpawn { allocator: Box::new(allocator), bytes: Box::new(bytes), entry: Box::new(entry) })
            }
            // `provider.raw_sha256(data, digest)`: a public host operation,
            // computed by the host on the slices given. No receiver, so no authority: any
            // function may call one, a `pure fn` too. Each slice is lent for the call only.
            a::Expression::Field(receiver, method) if matches!(&receiver.kind, a::Expression::Name(name) if name == "provider")
                && !self.scope.contains_key("provider") && !self.signatures.contains_key("provider") && !self.layouts.has_record("provider") => {
                let Some((op, slices)) = crate::compiler::host::HostOp::public(method) else { return Err(error("unknown public crypto operation: use `import crypto`")) };
                if args.len() != slices.len() { return Err(error("a public crypto operation takes one slice per input and output")); }
                let saved = (self.lent(), self.carried.len());
                let mut given = Vec::new();
                for (arg, mutable) in args.iter().zip(slices.iter()) {
                    let Ty::Slice(id) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                    match self.expect(arg, Ty::Borrow { mutable: *mutable, pointee: Pointee::Slice(id) }) {
                        Ok(slice) => given.push(slice),
                        Err(why) => { self.unlend(saved); return Err(why); }
                    }
                }
                self.unlend(saved);
                (Ty::U64, Value::Host(op, None, given))
            }
            // `dir.raw_open_file()` and the rest: one host operation on a directory or file
            // (host.rs). The handle's right decides which exist.
            a::Expression::Field(receiver, method) if method.starts_with("raw_") || matches!(method.as_str(), "now_ms" | "next_u64") => {
                use crate::compiler::host::{HostOp, Out};
                let by_reference = matches!(&receiver.kind, a::Expression::Name(name) if self.scope.get(name).is_some_and(|local| matches!(local.ty, Ty::Borrow { .. })));
                let place = if by_reference { self.borrowed_place(receiver)? } else { self.place(receiver)? };
                let Ty::Host(host) = place.ty else { return Err(error("no method of this name on the value's type")) };
                let Some((op, operand, out)) = HostOp::method(method, host) else {
                    return Err(error("this directory or file has no such operation: its right does not allow it"));
                };
                if (op.test_directory() || op.test_stream()) && !self.reach.standard(self.module) {
                    return Err(error("virtual I/O controls are private to the testing library"));
                }
                let wanted = match operand { crate::compiler::host::Operand::Slices(slices) => slices.len(), _ => usize::from(matches!(operand, crate::compiler::host::Operand::Given(_) | crate::compiler::host::Operand::Bytes(_) | crate::compiler::host::Operand::Words | crate::compiler::host::Operand::Handle(_))) };
                if args.len() != wanted { return Err(error("a raw host operation takes one number, slice or handle, or nothing (a signer's `raw_sign`, two slices)")); }
                let result = match out { Out::Nothing => Ty::Unit, Out::Number => Ty::U64, Out::Handle(h) => Ty::Host(h) };
                let saved = (self.lent(), self.carried.len());
                let (receiver_place, receiver_value) = if op.consumes() {
                    if by_reference { return Err(error("this host operation consumes the handle itself")); }
                    let moved = a::Expr { kind: a::Expression::Unary("move", receiver.clone()), span: receiver.span.clone() };
                    (None, Some(self.expect(&moved, Ty::Host(host))?))
                } else {
                    self.available(&place)?;
                    self.loan(place.identity, false)?;
                    (Some(place), None)
                };
                // Two slices (`signer.raw_sign(message, signature)`), each lent for the call.
                let mut given = Vec::new();
                if let crate::compiler::host::Operand::Slices(slices) = operand {
                    for (arg, mutable) in args.iter().zip(slices.iter()) {
                        let Ty::Slice(id) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                        match self.expect(arg, Ty::Borrow { mutable: *mutable, pointee: Pointee::Slice(id) }) {
                            Ok(slice) => given.push(slice),
                            Err(why) => { self.unlend(saved); return Err(why); }
                        }
                    }
                }
                let number = match (operand, args.first()) {
                    (crate::compiler::host::Operand::Given(Scalar::U64), Some(arg)) => self.expect(arg, Ty::U64).map(Some),
                    (crate::compiler::host::Operand::Given(scalar), Some(arg)) => self.expect(arg, Ty::Unsigned(scalar)).map(|e| Expr { ty: Ty::U64, kind: Value::Widen(Box::new(e)) }).map(Some),
                    (crate::compiler::host::Operand::Implicit(argument), _) => Ok(Some(Expr { ty: Ty::U64, kind: Value::HostArgument(argument) })),
                    // The slice is lent for the call only: the result is a number.
                    (crate::compiler::host::Operand::Bytes(mutable), Some(arg)) => {
                        let Ty::Slice(id) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
                        self.expect(arg, Ty::Borrow { mutable, pointee: Pointee::Slice(id) }).map(Some)
                    }
                    (crate::compiler::host::Operand::Words, Some(arg)) => {
                        let Ty::Slice(id) = self.layouts.slice_of(Ty::U64)? else { unreachable!() };
                        self.expect(arg, Ty::Borrow { mutable: true, pointee: Pointee::Slice(id) }).map(Some)
                    }
                    // A handle given to the host: the value is moved, as any argument taken by value.
                    (crate::compiler::host::Operand::Handle(given), Some(arg)) => {
                        let moved = if matches!(&arg.kind, a::Expression::Unary("move", _)) { arg.clone() } else { a::Expr { kind: a::Expression::Unary("move", Box::new(arg.clone())), span: arg.span.clone() } };
                        self.expect(&moved, Ty::Host(given)).map(Some)
                    }
                    (crate::compiler::host::Operand::None | crate::compiler::host::Operand::Slices(_), _) => Ok(None),
                    _ => unreachable!("checked host argument count"),
                };
                self.unlend(saved);
                let mut operands = given;
                if let Some(arg) = number? { operands.push(arg); }
                if let Some(handle) = receiver_value { operands.insert(0, handle); }
                (result, Value::Host(op, receiver_place, operands))
            }
            // Every method and function that exists was resolved above. An operator on a
            // program's type calls its trait's method by name (`Add.add`), so say which.
            a::Expression::Field(receiver, _) if matches!(&receiver.kind, a::Expression::Name(t) if matches!(t.as_str(), "Add" | "Sub" | "Mul") && !self.scope.contains_key(t)) =>
                return Err(error("`+`, `-` and `*` on a value that is not a number call `Add.add`, `Sub.sub` and `Mul.mul`: implement the trait for the type and the right operand's (`impl Add<Other> for Type`, `import ops`)")),
            a::Expression::Field(receiver, _) if matches!(&receiver.kind, a::Expression::Name(t) if t == "Duration" && !self.scope.contains_key(t)) =>
                return Err(error("a duration (`30s`, `250ms`) is a `Duration`, from `import time`")),
            a::Expression::Field(receiver, _) if matches!(&receiver.kind, a::Expression::Name(t) if t == "Before" && !self.scope.contains_key(t)) =>
                return Err(error("`<`, `<=`, `>` and `>=` on a value that is not a number call `Before.before`: implement `Before` for the type (`derive(Before)`, `import sort`)")),
            a::Expression::Field(_, method) => {
                // The types that do have a method of this name, that this file may call.
                let suffix = format!(".{method}");
                let mut owners: Vec<&str> = self.signatures.iter()
                    .filter(|(key, sig)| key.ends_with(&suffix) && !key.contains('@') && !key.contains('#') && (sig.public || sig.module == self.module))
                    .filter_map(|(key, _)| key.strip_suffix(&suffix)).filter(|owner| !owner.contains('.')).collect();
                owners.sort(); owners.dedup(); owners.truncate(3);
                // `line.as_slice().part(0, n)` on a fixed array: the call that has no type is the
                // one on the array, wherever in the chain it is, so say so there and say what an
                // array has (it blamed `part`, and named the types that have one).
                {
                    let mut call = expr;
                    for _ in 0..16 {
                        let a::Expression::Call(inner_callee, _) = &call.kind else { break };
                        let a::Expression::Field(inner_receiver, inner_method) = &inner_callee.kind else { break };
                        let array = self.hint(inner_receiver).map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other })
                            .filter(|ty| matches!(self.layouts.get(*ty).map(|a| &a.kind), Some(Kind::Array(..))));
                        if let Some(array) = array {
                            let shown = self.layouts.type_name(array).unwrap_or_else(|_| "an array".into());
                            let instead = match inner_method.as_str() {
                                "as_slice" => ": an array's slice is `.slice()`; `.as_slice()` is a Vec's",
                                "as_slice_mut" | "as_mut_slice" => ": an array's slice to write through is `.slice_mut()`",
                                _ => "",
                            };
                            return Err(Diagnostic::new("W0401", inner_callee.span.clone(), format!("a fixed array (`{shown}`) has no method `{inner_method}`{instead}. An array has `.slice()`, `.slice_mut()`, `.len()` and indexing")));
                        }
                        call = inner_receiver.as_ref();
                    }
                }
                // `v[i].eq(&k)` on a Vec<String>: `v[i]` copies, and that element is not copied, so
                // it has no type here (it said `eq` is a method of `Bool`, `Eq`, `I64`).
                if let a::Expression::Call(callee, _) = &expr.kind && let a::Expression::Field(receiver, _) = &callee.kind
                    && let a::Expression::Index(container, _) = &receiver.kind && self.hint(receiver).is_none() && self.hint(container).is_some() {
                    let read = a::Expr { kind: a::Expression::Unary("*", receiver.clone()), span: receiver.span.clone() };
                    if self.through_element(&read, "&")?.is_some() {
                        return Err(error(format!("this element is a `&mut`, which is not copied out to call a method: lend it on first, `let item = &mut *x[i]`, then `item.{method}(...)`")));
                    }
                    return Err(error(format!("`x[i]` copies the element, and this one is not copied (it holds an owner): call the method through a reference, `x.cell(i).{method}(...)`")));
                }
                if owners.is_empty() {
                    // `Type.name(...)`, or `value.name(...)`: what that type does have, near the name written.
                    if let a::Expression::Call(callee, _) = &expr.kind && let a::Expression::Field(receiver, _) = &callee.kind {
                        let owner = match &receiver.kind {
                            a::Expression::Name(owner) if !self.scope.contains_key(owner) => Some(owner.clone()),
                            _ => self.hint(receiver).map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other })
                                .and_then(|ty| self.layouts.nominal(ty).map(str::to_owned)),
                        };
                        if let Some(owner) = owner {
                            if let Some(item) = method.strip_prefix("#const#") {
                                return Err(error(format!("`{owner}` has no associated constant `{item}`")));
                            }
                            // A function of that name, not a method: `write_span(&console, s)`.
                            let shown = owner.split('@').next().unwrap_or(&owner).to_string();
                            if let Some(message) = read_only(&shown, method) { return Err(error(message)); }
                            if self.signatures.get(method.as_str()).is_some_and(|sig| sig.public || sig.module == self.module) {
                                return Err(error(format!("`{shown}` has no method `{method}`; `{method}` is a function, not a method: call it as `{method}(...)`, the value among its arguments")));
                            }
                            let near = self.near_methods(&owner, method);
                            if !near.is_empty() {
                                let listed = near.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ");
                                let shown = owner.split('@').next().unwrap_or(&owner);
                                return Err(error(format!("`{shown}` has no method `{method}`; it has {listed}")));
                            }
                            // Nothing near the name: still which type, and that it has no such method.
                            return Err(error(format!("`{shown}` has no method `{method}`, and none near that name; a function that is not a method is called as `name(value)`")));
                        }
                    }
                    return Err(error("no method of this name on the value's type; a function that is not a method is called as `name(value)`"));
                }
                // `text.span().len()` without `import span`: the receiver is itself a method call
                // that has no type, because its method is in a standard module not imported.
                // Say that, at that call, instead of naming the types that have a `len`.
                if let a::Expression::Call(callee, _) = &expr.kind && let a::Expression::Field(receiver, _) = &callee.kind && self.hint(receiver).is_none() {
                    let mut inner = receiver.as_ref();
                    for _ in 0..16 {
                        let a::Expression::Call(inner_callee, _) = &inner.kind else { break };
                        let a::Expression::Field(inner_receiver, inner_method) = &inner_callee.kind else { break };
                        let owner = match &inner_receiver.kind {
                            a::Expression::Name(owner) if !self.scope.contains_key(owner) => Some(owner.clone()),
                            _ => self.hint(inner_receiver).map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other })
                                .and_then(|ty| self.layouts.type_name(ty).ok()),
                        };
                        if let Some(owner) = owner {
                            let base = owner.split(['<', '@']).next().unwrap_or(&owner).to_string();
                            if let Some(module) = crate::compiler::files::module_declaring_method(&base, inner_method) {
                                return Err(Diagnostic::new("W0401", inner_callee.span.clone(), format!("the receiver's type has no method of this name: `{base}.{inner_method}` is in the standard library's `{module}`: add `import {module}`")));
                            }
                            break;
                        }
                        inner = inner_receiver.as_ref();
                    }
                }
                let listed = owners.iter().map(|o| format!("`{o}`")).collect::<Vec<_>>().join(", ");
                if let a::Expression::Call(callee, _) = &expr.kind && let a::Expression::Field(receiver, _) = &callee.kind
                    && let Some(shown) = self.hint(receiver).map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other }).and_then(|ty| self.layouts.type_name(ty).ok())
                    && let Some(message) = read_only(shown.split('@').next().unwrap_or(&shown), method) { return Err(error(message)); }
                // `Nothing.discard()`: `Name.method()` calls a type's method, and a variant is no type.
                if let a::Expression::Call(callee, _) = &expr.kind && let a::Expression::Field(receiver, _) = &callee.kind
                    && let a::Expression::Name(owner) = &receiver.kind && !self.scope.contains_key(owner) && self.layouts.variant(owner, None).is_ok() {
                    return Err(error(format!("`{owner}.{method}()` names a type's method, and `{owner}` is a variant: bind it first, `let value = {owner}`, then `value.{method}()`")));
                }
                return Err(error(format!("no method of this name on the value's type; `{method}` is a method of {listed}: call it on such a value, as `value.{method}()`")));
            }
            a::Expression::Name(_) => return Err(error("no function of this name can be called here; `main` is not callable")),
            _ => return Err(error("a call names a function or a method")),
        };
        self.finish_expression(t, kind)
    }
}

const REFERENCE_ELEMENT: &str = crate::compiler::semantic_types::REFERENCE_TO_REFERENCE;
