use super::super::logical_body::Reach as SliceReach;
use super::*;

enum Flow {
    Next,
    Return(Data),
    Break,
    Continue,
}

fn locate(mut error: Diagnostic, at: Option<(usize, usize)>) -> Diagnostic {
    if error.span == (0..0)
        && let Some((start, end)) = at
    {
        error.span = start..end;
    }
    error
}

impl Machine<'_> {
    pub(super) fn call(&mut self, id: usize, args: Vec<Data>) -> Result<Data> {
        self.cost.push(self.depth + 1)?;
        let f = self.functions[id];
        if let Some(value) = self.constants.get(&f.definition.0) {
            #[cfg(test)]
            READS.set(READS.get() + 1);
            return self.expr(value);
        }
        if args.len() != f.params.len() || f.params.len() > f.locals.len() || f.required {
            return Err(error("invalid call in constant evaluation"));
        }
        self.charge(1 + f.locals.len())?;
        let previous = std::mem::replace(&mut self.base, self.locals.len());
        self.generation += 1;
        self.locals
            .resize(self.base + f.locals.len(), (self.generation, Data::Vacant));
        for (i, arg) in args.into_iter().enumerate() {
            self.locals[self.base + i].1 = arg;
        }
        self.depth += 1;
        let exit = self.block(&f.body);
        self.depth -= 1;
        self.locals.truncate(self.base);
        self.base = previous;
        match exit {
            Ok(Flow::Return(value)) => Ok(value),
            Ok(Flow::Next) if f.result == Ty::Unit => Ok(Data::Unit),
            Ok(_) => Err(error("missing return in static code")),
            Err(mut e) => {
                if e.span == (0..0) {
                    e.span = f.span.0..f.span.1;
                }
                if self.depth > 0 && e.message.len() < 1024 {
                    e.message = format!("{} (in {})", e.message, f.name).into();
                }
                Err(e)
            }
        }
    }

    fn block(&mut self, body: &[Stmt]) -> Result<Flow> {
        for stmt in body {
            self.charge(1)?;
            match stmt {
                Stmt::Set(id, expr) => {
                    let value = self.expr(expr)?;
                    self.locals[self.base + *id as usize].1 = value;
                }
                Stmt::StorePlace(_, place, Some(op), expr)
                    if let Some((slot, old)) = self.local_number(place) =>
                {
                    // Capture the old value before the right operand.
                    // A nested call adds its frame after this frame.
                    let value = numbers::binary(*op, old, self.scalar(expr)?, place.ty)?;
                    self.locals[slot].1 = Data::Number(value);
                }
                Stmt::StorePlace(_, place, op, expr) => {
                    let target = self.place(place)?;
                    let value = if let Some(op) = op {
                        let old = self.read(&target)?.number()?;
                        Data::Number(numbers::binary(*op, old, self.scalar(expr)?, place.ty)?)
                    } else {
                        self.expr(expr)?
                    };
                    *self.write(&target)? = value;
                }
                Stmt::Replace(_, place, expr) => {
                    let target = self.place(place)?;
                    let value = self.expr(expr)?;
                    *self.write(&target)? = value;
                }
                Stmt::Eval(e) => {
                    self.expr(e)?;
                }
                Stmt::Expire(ids) => {
                    for id in ids {
                        self.locals[self.base + *id as usize].1 = Data::Vacant;
                    }
                }
                Stmt::Return(e, _, at) => {
                    return self.expr(e).map(Flow::Return).map_err(|e| locate(e, *at));
                }
                Stmt::If(c, yes, no) => {
                    let branch = if self.scalar(c)? != 0 {
                        yes
                    } else {
                        no
                    };
                    let flow = self.block(branch)?;
                    if !matches!(flow, Flow::Next) {
                        return Ok(flow);
                    }
                }
                Stmt::While(c, body, inv) => {
                    while self.scalar(c).map_err(|e| locate(e, inv.at))? != 0 {
                        match self.block(body).map_err(|e| locate(e, inv.at))? {
                            Flow::Break => break,
                            Flow::Next | Flow::Continue => (),
                            exit => return Ok(exit),
                        }
                    }
                }
                Stmt::Break => return Ok(Flow::Break),
                Stmt::Continue => return Ok(Flow::Continue),
                Stmt::Trap(site) => {
                    return Err(Diagnostic::new(
                        "W0401",
                        site.span.clone(),
                        "reached an unreachable path in constant evaluation",
                    ));
                }
                Stmt::Match { value, arms } => {
                    let (tag, payload) = match self.expr(value)? {
                        Data::Arm(tag, payload) => (tag, (*payload).clone()),
                        Data::Ref(mut addr) => {
                            let Data::Arm(tag, _) = self.read(&addr)? else {
                                return Err(error("expected a sum reference"));
                            };
                            let tag = *tag;
                            addr.fields.push(tag as usize);
                            (tag, Data::Ref(addr))
                        }
                        _ => return Err(error("expected a sum in a constant match")),
                    };
                    let arm = arms
                        .get(tag as usize)
                        .ok_or_else(|| error("invalid constant match tag"))?;
                    if let Some(id) = arm.binding {
                        self.locals[self.base + id as usize].1 = payload;
                    }
                    let flow = self.block(&arm.body)?;
                    if !matches!(flow, Flow::Next) {
                        return Ok(flow);
                    }
                }
            }
        }
        Ok(Flow::Next)
    }

    fn operands(&mut self, args: &[Expr]) -> Result<Vec<Data>> {
        args.iter().map(|arg| self.expr(arg)).collect()
    }

    fn place(&mut self, p: &Place) -> Result<Address> {
        let slot = self.base + p.root as usize;
        let (generation, value) = self
            .locals
            .get(slot)
            .ok_or_else(|| error("invalid constant place"))?;
        let mut result = if p.pointer {
            let Data::Ref(addr) = value else {
                return Err(error("expected a live reference in static code"));
            };
            addr.clone()
        } else {
            Address {
                root: Root::Local(slot, *generation),
                fields: vec![],
            }
        };
        for projection in &p.projections {
            let field = match projection {
                Projection::Field { ordinal } => *ordinal as usize,
                Projection::Index { value, length, .. } => {
                    let i = self.expr(value)?.index()?;
                    if i >= length.fixed() as usize {
                        return Err(error("constant array index out of bounds"));
                    }
                    i
                }
            };
            result.fields.push(field);
        }
        Ok(result)
    }

    fn boundary(&self, source: &View, base: usize, len: usize, index: usize) -> Result<bool> {
        if index == len {
            return Ok(true);
        }
        let byte = self.read(&source.cell(base + index)?)?.number()?;
        Ok(byte & 0xc0 != 0x80)
    }

    fn local_number(&self, p: &Place) -> Option<(usize, u64)> {
        if p.pointer || !p.projections.is_empty() {
            return None;
        }
        let slot = self.base + p.root as usize;
        let (_, Data::Number(n)) = self.locals.get(slot)? else { return None };
        Some((slot, *n))
    }

    // Conditions and arithmetic consume numbers immediately. Read a
    // populated scalar slot in the current frame without making an
    // address or cloning a Data. Keep the ordinary place checks for
    // references, projections and vacant slots. Charge each node once.
    fn scalar(&mut self, e: &Expr) -> Result<u64> {
        let value = match &e.kind {
            Value::U64(n) => *n,
            Value::Bool(b) => u64::from(*b),
            Value::ReadPlace(p) if let Some((_, n)) = self.local_number(p) => n,
            Value::Binary(_, op, x, y) => {
                self.charge(1)?;
                return self.binary(*op, x, y, e.ty);
            }
            _ => return self.expr(e)?.number(),
        };
        self.charge(1)?;
        Ok(value)
    }

    fn binary(&mut self, op: Binary, x: &Expr, y: &Expr, ty: Ty) -> Result<u64> {
        let lhs = self.scalar(x)?;
        if (op == Binary::And && lhs == 0) || (op == Binary::Or && lhs != 0) {
            return Ok(lhs);
        }
        numbers::binary(op, lhs, self.scalar(y)?, ty)
    }

    fn expr(&mut self, e: &Expr) -> Result<Data> {
        self.charge(1)?;
        use Value::*;
        let value = match &e.kind {
            Unit => Data::Unit,
            U64(n) => Data::Number(*n),
            Bool(b) => Data::Number(*b as u64),
            StaticStr(s) => Data::Slice(View::Text(s.clone()), 0, s.len()),
            Frozen(object) => {
                let Ty::Borrow { pointee, .. } = e.ty else {
                    return Err(error("expected a static reference"));
                };
                let Pointee::Slice(id) = pointee else {
                    let held = self.import(object, pointee.ty(), 0)?;
                    return Ok(Data::Ref(super::Address { root: Root::Cell(held, 0), fields: vec![] }));
                };
                let element = self.types.slice_element(id);
                let format = self.format(element)?;
                if format.linked {
                    let held = self.import(object, element, 0)?;
                    return Ok(Data::Slice(View::Buffer(held), 0, object.length as usize));
                }
                Data::Slice(
                    View::Frozen(object.clone(), format),
                    0,
                    object.length as usize,
                )
            }
            EntryAllocator => Data::Grant,
            ReadPlace(p) => {
                let addr = self.place(p)?;
                self.read(&addr)?.clone()
            }
            Move { place, .. } | Extract { place, .. } => {
                let addr = self.place(place)?;
                self.vacate(&addr)?
            }
            Address(p) => Data::Ref(self.place(p)?),
            Stored(p, inner) => {
                let value = self.expr(inner)?;
                let addr = self.place(p)?;
                *self.write(&addr)? = value;
                Data::Ref(addr)
            }
            Exchange(a, b) => {
                let a = self.place(a)?;
                let b = self.place(b)?;
                let x = self.read(&a)?.clone();
                let y = self.read(&b)?.clone();
                *self.write(&a)? = y;
                *self.write(&b)? = x;
                Data::Unit
            }
            Discard(inner) => {
                self.expr(inner)?;
                Data::Unit
            }
            Aggregate(fields) => Data::Fields(Rc::new(self.operands(fields)?)),
            Sum { arm, payload } => Data::arm(*arm, self.expr(payload)?),
            Retag(inner, map) => {
                let Data::Arm(arm, payload) = self.expr(inner)? else {
                    return Err(error("expected a constant sum"));
                };
                Data::Arm(map[arm as usize], payload)
            }
            Repeat(x, n) => {
                self.charge(n.fixed() as usize)?;
                Data::Fields(Rc::new(vec![self.expr(x)?; n.fixed() as usize]))
            }
            Project(x, i) => self.expr(x)?.field(*i as usize)?.clone(),
            Index(x, i, ..) => self.expr(x)?.field(self.expr(i)?.index()?)?.clone(),
            SliceOf(p, n) => Data::Slice(View::Array(self.place(p)?), 0, n.fixed() as usize),
            Deref(x, path) => {
                let Data::Ref(addr) = self.expr(x)? else { return Err(error("expected a constant reference")) };
                self.charge(1 + path.len())?;
                let mut held = self.read(&addr)?;
                for field in path { held = held.field(*field as usize)?; }
                held.clone()
            }
            Part(x, path) => {
                let Data::Ref(mut addr) = self.expr(x)? else { return Err(error("expected a constant reference")) };
                self.charge(1 + path.len())?;
                addr.fields.extend(path.iter().map(|field| *field as usize));
                Data::Ref(addr)
            }
            SliceWhole(x, n) => {
                let Data::Ref(addr) = self.expr(x)? else { return Err(error("expected a constant reference")) };
                Data::Slice(View::Array(addr), 0, n.fixed() as usize)
            }
            SliceLen(x) => Data::Number(self.expr(x)?.view()?.2 as u64),
            SliceIndex(x, i, _) | SliceAt(x, i, _) => {
                let (source, base, len) = self.expr(x)?.view()?;
                let i = self.expr(i)?.index()?;
                let fallible = matches!(e.kind, SliceAt(_, _, SliceReach::Result));
                if i >= len {
                    if fallible {
                        return Ok(Data::arm(1, Data::Number(i as u64)));
                    }
                    return Err(error("constant slice index out of bounds"));
                }
                self.charge(source.read_cost())?;
                let addr = source.cell(base + i)?;
                if fallible {
                    Data::arm(0, Data::Ref(addr))
                } else if matches!(e.kind, SliceAt(..)) {
                    Data::Ref(addr)
                } else {
                    self.read(&addr)?.clone()
                }
            }
            SlicePart(x, lo, hi, _) | SliceWithin(x, lo, hi, _) => {
                let (source, base, len) = self.expr(x)?.view()?;
                let start = self.expr(lo)?.index()?;
                let end = self.expr(hi)?.index()?;
                if start > end || end > len {
                    return Err(error("constant slice range out of bounds"));
                }
                if let Ty::Borrow {
                    pointee: Pointee::Slice(id),
                    ..
                } = x.ty
                    && self.types.is_str(id)
                    && (!self.boundary(&source, base, len, start)?
                        || !self.boundary(&source, base, len, end)?)
                {
                    if matches!(e.kind, SliceWithin(..)) {
                        return Ok(Data::Slice(source, base, 0));
                    }
                    return Err(error("constant text range splits a UTF-8 character"));
                }
                Data::Slice(source, base + start, end - start)
            }
            SliceReadLe64(x, i, _) => {
                let (source, base, len) = self.expr(x)?.view()?;
                let i = self.expr(i)?.index()?;
                if i > len || len - i < 8 {
                    return Err(error("static byte read out of bounds"));
                }
                let mut word = [0; 8];
                for (k, byte) in word.iter_mut().enumerate() {
                    *byte = self.read(&source.cell(base + i + k)?)?.number()? as u8;
                }
                Data::Number(u64::from_le_bytes(word))
            }
            SliceCopy(target, source) => {
                let (to, offset, n) = self.expr(target)?.view()?;
                let (from, start, len) = self.expr(source)?.view()?;
                if n != len {
                    return Err(error("slice lengths differ in constant copy"));
                }
                self.charge(len.saturating_mul(from.read_cost()))?;
                for i in 0..len {
                    let item = self.read(&from.cell(start + i)?)?.clone();
                    *self.write(&to.cell(offset + i)?)? = item;
                }
                Data::Unit
            }
            Widen(v) | ProofUtf8(v) => self.expr(v)?,
            Not(v) => Data::Number((self.scalar(v)? == 0) as u64),
            Binary(_, op, x, y) => Data::Number(self.binary(*op, x, y, e.ty)?),
            Signed(op, args) => {
                let a = self.expr(&args[0])?.number()?;
                let b = if args.len() > 1 {
                    self.expr(&args[1])?.number()?
                } else {
                    0
                };
                numbers::signed(*op, a, b)?
            }
            Float(op, args) => {
                let a = self.expr(&args[0])?.number()?;
                let b = if args.len() > 1 {
                    self.expr(&args[1])?.number()?
                } else {
                    0
                };
                numbers::float(*op, a, b)?
            }
            Bits(_, op, args) => {
                let a = self.expr(&args[0])?.number()?;
                let b = if args.len() > 1 {
                    self.expr(&args[1])?.number()?
                } else {
                    0
                };
                numbers::bits(*op, a, b, e.ty)?
            }
            Call(call) => {
                let args = self.operands(&call.args)?;
                let id = call
                    .instance
                    .ok_or_else(|| error("unspecialized constant call"))?;
                self.call(id as usize, args)?
            }
            TryAlloc {
                allocator,
                capacity,
                type_id,
            } => {
                let grant = self.expr(allocator)?;
                self.grant(&grant)?;
                let count = self.expr(capacity)?.number()?;
                match self.allocate(type_id - 1, count)? {
                    Some(id) => Data::arm(0, Data::Owner(id)),
                    None => Data::arm(1, Data::Number(1)),
                }
            }
            EmptyAlloc { type_id } => Data::Owner(
                self.allocate(type_id - 1, 0)?
                    .ok_or_else(|| error("empty allocation failed"))?,
            ),
            BoxOp(super::BoxOp::TryGrow, element, args) => {
                let values = self.operands(args)?;
                self.grow(*element, values)?
            }
            Storage {
                op,
                receiver,
                index,
                value,
                ..
            } => {
                let owner = self.expr(receiver)?;
                let index = self.expr(index)?.index()?;
                let value = value.as_ref().map(|v| self.expr(v)).transpose()?;
                self.storage(*op, owner, index, value)?
            }
            Compile(StaticOp::Freeze, inner) => {
                let vector = self.expr(inner)?;
                self.freeze(vector, e.ty)?
            }
            Compile(
                StaticOp::Error {
                    message,
                    start,
                    end,
                },
                offset,
            ) => {
                let detail = self.expr(offset)?;
                let (message, offset) = match message {
                    Some(text) => (text.as_str(), &detail),
                    None => {
                        let Data::Slice(View::Text(s), first, len) = detail.field(0)? else {
                            return Err(error("a static error message must be literal text"));
                        };
                        let text = s
                            .get(*first..first + len)
                            .ok_or_else(|| error("invalid diagnostic message"))?;
                        (text, detail.field(1)?)
                    }
                };
                let text = if let Data::Number(n) = offset {
                    self.diagnostic_offset = Some(*n);
                    format!("{message} at byte {n}")
                } else {
                    message.to_owned()
                };
                return Err(Diagnostic::new("W0401", *start..*end, text));
            }
            _ => return Err(error("unavailable operation during constant evaluation")),
        };
        Ok(value)
    }
}
