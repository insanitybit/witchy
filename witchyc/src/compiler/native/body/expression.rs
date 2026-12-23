use crate::compiler::scalar_vc::CheckSite;
use super::{Block, Body, I64, InstBuilder, Result, TRAP, Value, error};
use crate::compiler::logical_body::{Binary, Bits, Expr, Ty, Value as Logical};
use cranelift_module::Module;

impl Body<'_, '_> {
    pub(super) fn shift_proved(&mut self, site: u32, left: bool, width: u8) -> bool {
        let key = CheckSite::Shift(site, left, width);
        let proved = self.abi.shifts && self.abi.proved_sites.contains(&key);
        if self.loops.measure && self.abi.shifts {
            use std::fmt::Write;
            self.loops.shift_visits += 1;
            self.loops.shifts_removed += usize::from(proved);
            let sites = &mut self.loops.shift_sites;
            if sites.len() < 4096 {
                if !sites.is_empty() {
                    sites.push('|');
                }
                let direction = if left { "shl" } else { "shr" };
                let outcome = if proved { "proved" } else { "missing-proof" };
                write!(sites, "{site}={direction}{},{outcome}", width).unwrap();
            } else if !sites.ends_with("|truncated") {
                sites.push_str("|truncated");
            }
        }
        proved
    }

    pub(super) fn literal_address(&mut self, text: &std::sync::Arc<str>) -> Result<Value> {
        use cranelift_module::DataDescription;

        let data = if let Some(&data) = self.literals.get(text) {
            data
        } else {
            let data = self.module.declare_anonymous_data(false, false).map_err(error)?;
            let mut description = DataDescription::new();
            // An empty slice still has a valid address.
            description.define(if text.is_empty() {
                Box::new([0])
            } else {
                text.as_bytes().into()
            });
            self.module.define_data(data, &description).map_err(error)?;
            self.tables.record(data, text.as_bytes(), text.len() as u64);
            self.literals.insert(text.clone(), data);
            data
        };
        let global = self.module.declare_data_in_func(data, self.fb.func);
        Ok(self.fb.ins().symbol_value(I64, global))
    }

    pub(super) fn frozen_global(
        &mut self,
        object: &std::sync::Arc<crate::compiler::logical_body::Frozen>,
    ) -> Result<cranelift_codegen::ir::GlobalValue> {
        let id = if let Some(&id) = self.frozen.objects.get(object) {
            id
        } else {
            self.frozen_data(object)?
        };
        Ok(self.module.declare_data_in_func(id, self.fb.func))
    }

    /// Links lead to objects made earlier in the evaluation, so they cannot form a cycle, and
    /// the evaluator bounds how deep they go.
    fn frozen_data(&mut self, object: &std::sync::Arc<crate::compiler::logical_body::Frozen>) -> Result<cranelift_module::DataId> {
        if let Some(&id) = self.frozen.objects.get(object) { return Ok(id); }
        let id = self.module.declare_anonymous_data(false, false).map_err(error)?;
        let mut data = cranelift_module::DataDescription::new();
        data.set_align(8);
        data.define(if object.bytes.is_empty() { Box::new([0]) } else { object.bytes.as_slice().into() });
        for link in &object.links {
            if link.width != 8 { return Err(error("a frozen address has the wrong width")); }
            let target = self.frozen_data(&link.target)?;
            let target = self.module.declare_data_in_data(target, &mut data);
            data.write_data_addr(u32::try_from(link.offset).map_err(|_| error("a frozen object is too large"))?, target, 0);
        }
        self.module.define_data(id, &data).map_err(error)?;
        if object.links.is_empty() { self.tables.record(id, &object.bytes, object.length); }
        self.frozen.objects.insert(object.clone(), id);
        Ok(id)
    }

    // Bounds, proof sites and the loan of a typed element guarantee
    // access at this point. Keep the checks and all producer effects.
    // Permit unused cells to die when a caller projects an inlined
    // result. Do not mark the loads movable across their guards.
    fn load_element(&mut self, addr: Value, ty: Ty, lanes: u32) -> Result<Vec<Value>> {
        if self.choices.field_loads && lanes > 1 {
            if self.loops.measure {
                self.accessible_cells += lanes as usize;
            }
            return self.load_cells(addr, ty, super::MemFlagsData::new().with_notrap());
        }
        self.load_expression(addr, ty)
    }

    // A bound on a table's contents applies only to the result of this
    // successful read. It cannot discharge the check on the read itself.
    fn note_element(&mut self, site: CheckSite, ty: Ty, values: &[Value]) {
        if let [value] = values && matches!(ty, Ty::Unsigned(_))
            && self.relations.elements.len() < 64
            && let Some(high) = self.contents.element(site)
        {
            self.relations.elements.push((*value, high));
        }
    }

    pub(super) fn expr(&mut self, expr: &Expr) -> Result<Vec<Value>> {
        if (self.reuse.offset.is_some() || self.reuse.invariant.is_some())
            && let Some(op) = super::unroll::Operation::of(expr)
            && let Some((_, v)) = self.reuse.offset.filter(|(key, _)| *key == op)
                .or_else(|| self.reuse.invariant.filter(|(key, _)| *key == op))
        {
            return Ok(vec![v]);
        }
        let lanes = self.layout.lanes(expr.ty)?;
        use crate::compiler::host::HostOp;
        // A permission token, a reference to one, or a tuple of tokens, read or lent from a
        // place: erased, so nothing is read (docs/pointer-memory.md, "Permission tokens").
        if lanes == 0 && self.layout.types.holds_token(expr.ty)
            && matches!(&expr.kind, Logical::ReadPlace(p) | Logical::Move { place: p, .. } | Logical::Address(p)
                if p.projections.iter().all(|step| matches!(step, crate::compiler::logical_place::Projection::Field { .. }))) {
            return Ok(vec![]);
        }
        let value = match &expr.kind {
            Logical::Unit => return Ok(vec![]),
            Logical::HostArgument(_) => return Err(error("implicit host argument outside its native call")),
            Logical::U64(n) => self.fb.ins().iconst(I64, *n as i64),
            Logical::Bool(b) => self.fb.ins().iconst(I64, i64::from(*b)),
            // `Console.share` outside `main` (the checker required a borrow of the grant).
            Logical::EntryConsole if self.entry_grants.is_none() => self.constant(1),
            Logical::EntryConsole => self.entry_grant(1)?,
            // The checked memory.share form uses these singleton operations
            // after requiring a borrow of the corresponding grant.
            Logical::EntryAllocator if self.entry_grants.is_none() => self.constant(2),
            Logical::EntryAllocator => self.entry_grant(2)?,
            Logical::TryAlloc {
                allocator,
                capacity,
                type_id,
            } => {
                return self.allocation(expr.ty, allocator, capacity, *type_id);
            }
            Logical::EmptyAlloc { type_id } => {
                // What the runtime returns for zero bytes: the alignment, an aligned non-null
                // sentinel that owns nothing. Releasing it with capacity zero frees nothing.
                if !self.is_direct(*type_id - 1)? {
                    return Err(error("an empty allocation is an Allocation<T>"));
                }
                let element = self.buffer_element(*type_id - 1)?;
                let align = self.layout.storage(element)?.align;
                self.constant(u64::from(align).max(1))
            }
            Logical::Storage {
                op,
                receiver,
                index,
                value,
                buffer,
            } => {
                return self.storage(*op, receiver, index, value.as_deref(), *buffer);
            }
            Logical::Exchange(left, right) => {
                let lhs = self.locate(left)?;
                let rhs = self.locate(right)?;
                let a = self.read_location(lhs)?;
                let b = self.read_location(rhs)?;
                self.reads.clear();
                self.write_location(lhs, &b)?;
                self.write_location(rhs, &a)?;
                return Ok(vec![]);
            }
            Logical::ReadPlace(place)
            | Logical::Move { place, .. }
            | Logical::Extract { place, .. } => {
                if lanes == 0 {
                    // Even an erased result must run its indices and checks.
                    if place.projections.iter().any(|p| matches!(p, super::Projection::Index { .. })) {
                        self.place(place)?;
                    }
                    return Ok(vec![]);
                }
                if let Some(value) = self.read_shared(place)? {
                    return Ok(vec![value]);
                }
                let values = self.read_place(place, Self::read_location)?;
                if !self.relations.fields.is_empty()
                    && let Some(super::Projection::Index { site, .. }) = place.projections.last()
                {
                    self.note_element(CheckSite::Array(*site), expr.ty, &values);
                }
                return Ok(values);
            }
            Logical::Address(place) if lanes == 1 => self.place(place)?,
            Logical::Stored(place, inner) if lanes == 1 => {
                let values = self.expr(inner)?;
                let addr = self.place(place)?;
                self.reads.clear();
                self.store_typed(addr, inner.ty, &values)?;
                addr
            }
            Logical::Discard(inner) => {
                self.expr(inner)?;
                return Ok(vec![]);
            }
            Logical::Compile(..) => return Err(error("unevaluated static operation")),
            Logical::Frozen(object) => {
                let global = self.frozen_global(object)?;
                let address = self.fb.ins().symbol_value(I64, global);
                // `&'static T` is an address alone.
                if lanes == 1 { return Ok(vec![address]); }
                return Ok(vec![address, self.constant(object.length)]);
            }
            Logical::StaticStr(text) => {
                let address = self.literal_address(text)?;
                return Ok(vec![address, self.constant(text.len() as u64)]);
            }
            Logical::Widen(inner) | Logical::ProofUtf8(inner) => return self.expr(inner),
            Logical::Float(op, operands) => self.float(*op, operands)?,
            Logical::Signed(op, operands) => self.signed(*op, operands)?,
            Logical::Sum { arm, payload } => {
                let payload = self.abi_lanes(payload)?;
                return self.sum_value(expr.ty, *arm, payload);
            }
            Logical::Retag(inner, map) => return self.retag(expr.ty, inner, map),
            Logical::Aggregate(fields) if fields.len() > 256 => {
                let words = crate::compiler::semantic_types::byte_literals(fields)?;
                return Ok(words.into_iter().map(|word| self.constant(u64::from_le(word))).collect());
            }
            Logical::Aggregate(fields) => {
                let mut values = Vec::with_capacity(lanes as usize);
                for field in fields {
                    values.extend(self.abi_lanes(field)?);
                }
                return Ok(values);
            }
            Logical::Repeat(inner, count) => {
                let count = count.fixed();
                let values = self.abi_lanes(inner)?;
                if let Some(words) = crate::compiler::semantic_types::byte_words(inner.ty, count.into()) {
                    let word = self.fb.ins().imul_imm_u(values[0], 0x0101010101010101);
                    return Ok(vec![word; words as usize]);
                }
                return Ok(values.repeat(count as usize));
            }
            Logical::Project(inner, ordinal) => {
                let offset = self.layout.field(inner.ty, *ordinal)?.lane_offset;
                let values = self.expr(inner)?;
                return Ok(values[offset as usize..(offset + lanes) as usize].to_vec());
            }
            Logical::Index(inner, index, length, site) => {
                let length = length.fixed();
                self.layout.array(inner.ty, length)?;
                let values = self.expr(inner)?;
                let checked = !self.abi.proved_array_bounds
                    && !self.abi.proved_sites.contains(&CheckSite::Array(*site))
                    && !self.contents.covers(*site, length);
                // Indexing a temporary never lends its address. Both producers
                // still run in order, including every unused element. There
                // is no allocator capability or fallible heap request here.
                if self.abi.temporaries
                    && matches!(expr.ty, Ty::U64 | Ty::F64 | Ty::I64)
                    && !values.is_empty()
                    && values.len() == length as usize
                    && (length <= 4 || matches!(index.kind, Logical::U64(_)))
                {
                    self.charge_frame(length)?;
                    let i = self.one(index)?;
                    if checked {
                        let past = self.fb.ins().icmp_imm_u(
                            super::IntCC::UnsignedGreaterThanOrEqual,
                            i,
                            i64::from(length),
                        );
                        self.fb.ins().trapnz(past, TRAP);
                    }
                    if self.loops.measure {
                        self.pairs.record(format_args!("temporary-index({length})"));
                    }
                    if let Logical::U64(n) = index.kind {
                        // An out-of-range literal has already trapped.
                        return Ok(vec![values.get(n as usize).copied().unwrap_or(values[0])]);
                    }
                    let mut v = values[0];
                    for (n, &lane) in values.iter().enumerate().skip(1) {
                        let selected = self.fb.ins().icmp_imm_u(super::IntCC::Equal, i, n as i64);
                        v = self.fb.ins().select(selected, lane, v);
                    }
                    return Ok(vec![v]);
                }
                let addr = self.scratch(inner.ty)?;
                self.store_typed(addr, inner.ty, &values)?;
                let index = self.one(index)?;
                let len = checked.then(|| self.fb.ins().iconst(I64, i64::from(length)));
                let addr = self.index_address(addr, index, len, expr.ty, None)?;
                let values = self.load_element(addr, expr.ty, lanes)?;
                if !self.relations.fields.is_empty() {
                    self.note_element(CheckSite::Array(*site), expr.ty, &values);
                }
                return Ok(values);
            }
            Logical::SliceOf(place, length) => {
                let length = length.fixed();
                self.layout.array(place.ty, length)?;
                let addr = self.place(place)?;
                let len = self.fb.ins().iconst(I64, i64::from(length));
                return Ok(vec![addr, len]);
            }
            Logical::SliceWhole(reference, length) => {
                let length = length.fixed();
                let Ty::Borrow { pointee, .. } = reference.ty else { return Err(error("a slice of a value that is no reference")) };
                self.layout.array(pointee.ty(), length)?;
                let addr = self.one(reference)?;
                let len = self.fb.ins().iconst(I64, i64::from(length));
                return Ok(vec![addr, len]);
            }
            Logical::Deref(reference, path) | Logical::Part(reference, path) => {
                let Ty::Borrow { pointee, .. } = reference.ty else { return Err(error("a read through a value that is no reference")) };
                let mut addr = self.one(reference)?;
                let mut ty = pointee.ty();
                for ordinal in path {
                    let field = self.layout.field(ty, *ordinal)?;
                    addr = self.fb.ins().iadd_imm_s(addr, i64::from(field.byte_offset));
                    ty = field.ty;
                }
                if matches!(expr.kind, Logical::Part(..)) { return Ok(vec![addr]); }
                return self.load_element(addr, expr.ty, lanes);
            }
            Logical::SliceLen(slice) => self.slice_word(slice, 1)?,
            Logical::SliceIndex(slice, index, tested) => {
                // An untested read is one a proved length lets through (`counted_container`):
                // checked mode tests it like any other.
                let (addr, length) = if tested.map_or_else(super::super::checked, |id| !self.slice_proved(id)) {
                    let (addr, length) = self.slice(slice)?;
                    (addr, Some(length))
                } else {
                    (self.slice_word(slice, 0)?, None)
                };
                let index = self.one(index)?;
                let high = tested.and_then(|site| self.contents.limit(CheckSite::Slice(site)));
                let addr = self.index_address(addr, index, length, expr.ty, high)?;
                let values = self.load_element(addr, expr.ty, lanes)?;
                if !self.relations.fields.is_empty() && let Some(site) = tested {
                    self.note_element(CheckSite::Slice(*site), expr.ty, &values);
                }
                return Ok(values);
            }
            // The vector prefix already relies on the exact byte projection.
            // Keep evaluation of the scalar argument, including its bounds
            // check, and avoid making this leaf a wrapper just for the tail.
            Logical::Call(call) if let Some(tail) = self.loops.fold_tail
                && expr.ty == Ty::U64
                && let Some(id) = call.instance
                && let Some(byte) = super::scan::fold::widened(expr, self.functions)
                && byte.ty == Ty::Unsigned(crate::compiler::scalar::Scalar::U8) =>
            {
                if self.loops.measure {
                    use std::fmt::Write;
                    let sites = match tail {
                        super::unroll::Tail::Fold => &mut self.loops.fold_sites,
                        super::unroll::Tail::Stream => &mut self.loops.scan_sites,
                    };
                    if sites.len() < 4096 {
                        write!(sites, ",tail-widen={id}").unwrap();
                    }
                }
                return self.expr(byte);
            }
            Logical::Call(call) => return self.emit_call(call, None),
            Logical::Print(receiver, value, word) => {
                let addr = self.place(receiver)?;
                let token = self.load_word(addr);
                let bulk = matches!(value.ty, Ty::Borrow { .. });
                let (number, count) = if bulk {
                    self.slice(value)?
                } else {
                    (self.one(value)?, self.constant(0))
                };
                let mode = if bulk {
                    3
                } else if *word {
                    1
                } else if value.ty == Ty::Unsigned(crate::compiler::scalar::Scalar::U8) {
                    0
                } else {
                    2
                };
                let mode = self.fb.ins().iconst(I64, mode);
                let print = self.module.declare_func_in_func(self.print, self.fb.func);
                self.reads.clear();
                // Shared output is serialized by the runtime, independently of the table lock.
                self.fb.ins().call(print, &[token, number, mode, count]);
                return Ok(vec![]);
            }
            Logical::Not(inner) => {
                let inner = self.one(inner)?;
                self.fb.ins().bxor_imm_s(inner, 1)
            }
            Logical::Binary(_, op @ (Binary::And | Binary::Or), left, right) => {
                self.short_circuit(*op, left, right)?
            }
            Logical::Binary(_, op @ (Binary::Div | Binary::Rem), left, right)
                if let Logical::U64(divisor) = right.kind && divisor != 0 =>
            {
                let dividend = self.one(left)?;
                self.unsigned_constant_division(*op, dividend, divisor)
            }
            Logical::Binary(site, op, left, right) => {
                let left = self.one(left)?;
                let right = self.one(right)?;
                self.binary_typed(*op, left, right, expr.ty, *site, false)
            }
            Logical::Bits(_, Bits::Packed(packed), operands) => return self.packed(*packed, operands),
            Logical::Bits(site, op, operands) => {
                if *op == Bits::Or
                    && expr.ty == Ty::U64
                    && let Some(value) = self.packed_mask(operands)
                {
                    return Ok(vec![value]);
                }
                let left = self.one(&operands[0])?;
                let Ty::Unsigned(scalar) = expr.ty else {
                    return Err(error("expected unsigned bit operation"));
                };
                let width = scalar.layout();
                let result = if *op == Bits::Not {
                    self.fb.ins().bnot(left)
                } else if *op == Bits::TrailingZeros {
                    self.fb.ins().ctz(left)
                } else if *op == Bits::CountOnes {
                    self.fb.ins().popcnt(left)
                } else {
                    let right = self.one(&operands[1])?;
                    match op {
                        Bits::And => self.fb.ins().band(left, right),
                        Bits::Or => self.fb.ins().bor(left, right),
                        Bits::Xor => self.fb.ins().bxor(left, right),
                        Bits::Shl | Bits::Shr => {
                            let proved = self.shift_proved(*site, *op == Bits::Shl, width.bits);
                            if !proved {
                                let past = self.fb.ins().icmp_imm_s(
                                    super::IntCC::UnsignedGreaterThanOrEqual,
                                    right,
                                    i64::from(width.bits),
                                );
                                self.fb.ins().trapnz(past, TRAP);
                            }
                            if *op == Bits::Shl {
                                self.fb.ins().ishl(left, right)
                            } else {
                                self.fb.ins().ushr(left, right)
                            }
                        }
                        Bits::WrapAdd => self.fb.ins().iadd(left, right),
                        Bits::WrapSub => self.fb.ins().isub(left, right),
                        Bits::WrapMul => self.fb.ins().imul(left, right),
                        Bits::MulHigh => self.fb.ins().umulhi(left, right),
                        Bits::Not | Bits::TrailingZeros | Bits::CountOnes | Bits::Packed(_) => unreachable!(),
                    }
                };
                if width.bits == 64 {
                    result
                } else {
                    self.fb.ins().band_imm_s(result, width.maximum() as i64)
                }
            }
            Logical::SliceAt(slice, index, reach) => {
                return self.slice_at(expr.ty, slice, index, *reach);
            }
            Logical::SliceReadLe64(slice, index, site) => return Ok(vec![self.slice_read_le64(slice, index, *site)?]),
            Logical::SlicePart(slice, lo, hi, site) => return self.slice_part(slice, lo, hi, *site, false),
            Logical::SliceWithin(slice, lo, hi, site) => return self.slice_part(slice, lo, hi, Some(*site), true),
            Logical::SliceCopy(target, source) => {
                self.slice_copy(target, source)?;
                return Ok(vec![]);
            }
            Logical::Host(crate::compiler::host::HostOp::InputBulk, Some(receiver), operands)
                if super::super::BROKERED && receiver.ty == Ty::Input => {
                debug_assert!(!matches!(self.abi.input, super::super::input::Input::Buffered(..)));
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                let (address, count) = self.slice(&operands[0])?;
                self.runtime_value(super::storage::Runtime::ReadInputBulk, &[grant, address, count])?
            }
            Logical::EntryInput if super::super::BROKERED => self.entry_grant(8)?,
            Logical::Read(receiver, run) if super::super::BROKERED => {
                use super::super::input::Input;
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                if let Input::Buffered(reader, _) = self.abi.input {
                    debug_assert!(!run);
                    let reference = self.module.declare_func_in_func(reader, self.fb.func);
                    self.reads.clear();
                    let call = self.fb.ins().call(reference, &[grant]);
                    return Ok(vec![self.fb.inst_results(call)[0]]);
                }
                let run = self.constant(u64::from(*run));
                let read = if matches!(self.abi.input, Input::Local) {
                    super::storage::Runtime::ReadInputLocal
                } else {
                    super::storage::Runtime::ReadInput
                };
                self.runtime_value(read, &[grant, run])?
            }
            Logical::EntryInput | Logical::Read(..) => {
                return Err(error("Console<Read> requires the Wasm target"));
            }
            Logical::Host(crate::compiler::host::HostOp::TestDirectory, None, operands) if super::super::BROKERED => {
                let grant = self.allocator_grant(&operands[0])?;
                let create = self.constant(22);
                let root = self.constant(0);
                self.runtime_value(super::storage::Runtime::Directory, &[create, root, grant])?
            }
            Logical::Host(op, Some(receiver), operands)
                if super::super::BROKERED && matches!(receiver.ty, Ty::Host(crate::compiler::host::Host::Dir(_))) =>
            {
                use crate::compiler::host::{Host, HostOp, Right};
                if *op == HostOp::ReadSmall {
                    let location = self.locate(receiver)?;
                    let handle = self.read_location(location)?[0];
                    let (address, count) = self.slice(&operands[0])?;
                    return Ok(vec![self.runtime_value(super::storage::Runtime::ReadSmall, &[handle, address, count])?]);
                }
                if matches!(op, HostOp::PathBytes | HostOp::TestSeed) {
                    let location = self.locate(receiver)?;
                    let handle = self.read_location(location)?[0];
                    let (address, count) = self.slice(&operands[0])?;
                    use super::storage::Runtime;
                    let call = if *op == HostOp::TestSeed { Runtime::TestSeed } else { Runtime::DirectoryPath };
                    self.runtime(call, &[handle, address, count])?;
                    return Ok(vec![]);
                }
                let mode = match op {
                    HostOp::PathByte => 0,
                    HostOp::OpenFile if expr.ty == Ty::Host(Host::File(Right::Write)) => 8,
                    HostOp::OpenFile => 1,
                    HostOp::OpenSnapshot => 16,
                    HostOp::Status => 2,
                    HostOp::Probe => 4,
                    HostOp::OpenDir if expr.ty == Ty::Host(Host::Dir(Right::All)) => 14,
                    HostOp::OpenDir if expr.ty == Ty::Host(Host::Dir(Right::Write)) => 15,
                    HostOp::OpenDir => 5,
                    HostOp::OpenList => 6,
                    HostOp::OpenPlainList => 19,
                    HostOp::OpenEntries => 21,
                    HostOp::MakeDir => 7,
                    HostOp::OpenNew => 9,
                    HostOp::Remove => 10,
                    HostOp::OpenAppend => 11,
                    HostOp::RenameFrom => 12,
                    HostOp::Rename => 13,
                    HostOp::RemoveEmptyDir => 17,
                    HostOp::RenameNew => 18,
                    HostOp::Confine => 27,
                    HostOp::TestFailRename => 23,
                    HostOp::TestRenameCount => 24,
                    HostOp::TestRenameResult => 25,
                    HostOp::TestRenameMatches => 26,
                    _ => return Err(error("unsupported native directory operation")),
                };
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let mode = self.constant(mode);
                let value = if matches!(op, HostOp::PathByte | HostOp::TestFailRename) { self.one(&operands[0])? } else { self.constant(0) };
                let result = self.runtime_value(super::storage::Runtime::Directory, &[mode, handle, value])?;
                if expr.ty == Ty::Unit {
                    return Ok(vec![]);
                }
                result
            }
            Logical::Host(op, Some(receiver), operands)
                if super::super::BROKERED && matches!(receiver.ty, Ty::Host(crate::compiler::host::Host::Exec | crate::compiler::host::Host::Run)) =>
            {
                use crate::compiler::host::HostOp;
                let mode = match op {
                    HostOp::ExecNameByte => 0,
                    HostOp::ExecCommand => 1,
                    HostOp::ExecArgByte => 2,
                    HostOp::ExecArgEnd => 3,
                    HostOp::ExecRun => 4,
                    HostOp::ExecStatus => 5,
                    HostOp::ExecOutByte => 6,
                    HostOp::ExecCode => 7,
                    HostOp::ExecInputByte => 8,
                    HostOp::ExecDeadline => 9,
                    HostOp::ExecOutputLimit => 10,
                    HostOp::ExecErrByte => 11,
                    HostOp::ExecCwd => 12,
                    HostOp::ExecEnvNameByte => 13,
                    HostOp::ExecEnvValueByte => 14,
                    HostOp::ExecEnvEnd => 15,
                    HostOp::ExecShare => 16,
                    HostOp::ExecCwdByte => 17,
                    HostOp::ExecPass => 18,
                    HostOp::ExecDirectoryByte => 19,
                    _ => return Err(error("unsupported native exec operation")),
                };
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let mode = self.constant(mode);
                let value = if matches!(op, HostOp::ExecNameByte | HostOp::ExecArgByte | HostOp::ExecInputByte | HostOp::ExecDeadline | HostOp::ExecOutputLimit | HostOp::ExecCwd | HostOp::ExecShare | HostOp::ExecCwdByte | HostOp::ExecPass | HostOp::ExecDirectoryByte | HostOp::ExecEnvNameByte | HostOp::ExecEnvValueByte) { self.one(&operands[0])? } else { self.constant(0) };
                let result = self.runtime_value(super::storage::Runtime::Exec, &[mode, handle, value])?;
                if expr.ty == Ty::Unit {
                    return Ok(vec![]);
                }
                result
            }
            Logical::Host(op, receiver, operands)
                if super::super::BROKERED
                    && receiver.as_ref().map(|place| place.ty)
                        .or_else(|| operands.first().map(|value| value.ty))
                        == Some(Ty::Host(crate::compiler::host::Host::File(crate::compiler::host::Right::Write))) =>
            {
                use crate::compiler::host::HostOp;
                let mode = self.constant(match op {
                    HostOp::Status => 0,
                    HostOp::WriteByte => 1,
                    HostOp::WriteBulk => 2,
                    HostOp::Close => 3,
                    HostOp::Abandon => 4,
                    _ => return Err(error("unsupported native write-file operation")),
                });
                let handle = if let Some(place) = receiver {
                    let location = self.locate(place)?;
                    self.read_location(location)?[0]
                } else {
                    self.one(&operands[0])?
                };
                let zero = self.constant(0);
                let (value, count) = match op {
                    HostOp::WriteByte => (self.one(&operands[0])?, zero),
                    HostOp::WriteBulk => self.slice(&operands[0])?,
                    _ => (zero, zero),
                };
                let result = self.runtime_value(super::storage::Runtime::WriteFile, &[mode, handle, value, count])?;
                if expr.ty == Ty::Unit {
                    return Ok(vec![]);
                }
                result
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(op @ (crate::compiler::host::HostOp::SecretNameByte | crate::compiler::host::HostOp::SecretGet |
                crate::compiler::host::HostOp::SecretStatus), Some(receiver), operands)
                if receiver.ty == Ty::Host(crate::compiler::host::Host::SecretStore) => {
                use crate::compiler::host::HostOp;
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let (input, mode) = match op {
                    HostOp::SecretNameByte => (self.one(&operands[0])?, 0),
                    HostOp::SecretGet => {
                        use crate::compiler::host::ImplicitArgument;
                        let Logical::HostArgument(ImplicitArgument::StoreLookup { sealed }) = operands[0].kind else {
                            return Err(error("invalid native secret lookup access"));
                        };
                        (self.constant(0), if sealed { 2 } else { 1 })
                    }
                    HostOp::SecretStatus => (self.constant(0), 3),
                    _ => unreachable!(),
                };
                let mode = self.constant(mode);
                let result = self.runtime_value(super::storage::Runtime::SecretStore, &[handle, input, mode])?;
                if expr.ty == Ty::Unit { return Ok(vec![]); }
                result
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(op @ (crate::compiler::host::HostOp::SecretStatus | crate::compiler::host::HostOp::SecretMessageByte |
                crate::compiler::host::HostOp::SecretHmac | crate::compiler::host::HostOp::SecretDigestByte), Some(receiver), operands)
                if matches!(receiver.ty, Ty::Host(crate::compiler::host::Host::Secret(crate::compiler::host::Right::Write | crate::compiler::host::Right::All))) => {
                use crate::compiler::host::HostOp;
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let mode = match op {
                    HostOp::SecretStatus => 0,
                    HostOp::SecretMessageByte => 1,
                    HostOp::SecretHmac => 2,
                    HostOp::SecretDigestByte => 3,
                    _ => unreachable!(),
                };
                let value = if operands.is_empty() { self.constant(0) } else { self.one(&operands[0])? };
                let mode = self.constant(mode);
                let result = self.runtime_value(super::storage::Runtime::SecretSeal, &[handle, value, mode])?;
                if expr.ty == Ty::Unit { return Ok(vec![]); }
                result
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(op @ (crate::compiler::host::HostOp::SecretByte | crate::compiler::host::HostOp::SecretStatus), Some(receiver), operands)
                if matches!(receiver.ty, Ty::Host(crate::compiler::host::Host::Secret(crate::compiler::host::Right::Read | crate::compiler::host::Right::All))) => {
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let reading = *op == crate::compiler::host::HostOp::SecretByte;
                let index = if reading { self.one(&operands[0])? } else { self.constant(0) };
                let mode = self.constant(u64::from(reading));
                self.runtime_value(super::storage::Runtime::SecretRead, &[handle, index, mode])?
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(HostOp::SecretHmacSha384, Some(receiver), operands) => {
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let (message, length) = self.slice(&operands[0])?;
                let (tag, capacity) = self.slice(&operands[1])?;
                self.runtime_value(super::storage::Runtime::SecretHmacSha384, &[handle, message, length, tag, capacity])?
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(HostOp::TlsSignerSign, Some(receiver), operands) => {
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let (digest, len) = self.slice(&operands[0])?;
                let (signature, capacity) = self.slice(&operands[1])?;
                self.runtime_value(super::storage::Runtime::TlsSignerSign,
                    &[handle, digest, len, signature, capacity])?
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(op @ (HostOp::SignerPublicKey | HostOp::SignerSign | HostOp::Mldsa87SignerPublicKey | HostOp::Mldsa87SignerSign), Some(receiver), operands) => {
                use super::storage::Runtime;
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let (output, length) = self.slice(operands.last().ok_or_else(|| error("signer output slice missing"))?)?;
                match op {
                    HostOp::SignerSign | HostOp::Mldsa87SignerSign => {
                        let (message, size) = self.slice(&operands[0])?;
                        let runtime = if *op == HostOp::SignerSign { Runtime::SignerSign } else { Runtime::Mldsa87SignerSign };
                        self.runtime_value(runtime, &[handle, message, size, output, length])?
                    }
                    HostOp::SignerPublicKey => self.runtime_value(Runtime::SignerPublic, &[handle, output, length])?,
                    _ => self.runtime_value(Runtime::Mldsa87SignerPublic, &[handle, output, length])?,
                }
            }
            #[cfg(not(witchy_native_aws_lc))]
            Logical::Host(op @ (HostOp::MlDsa65Verify | HostOp::MlDsa87Verify), None, _) => {
                let suite = if *op == HostOp::MlDsa65Verify { 65 } else { 87 };
                return Err(error(format!("native ML-DSA-{suite} verification requires a compiler built with WITCHY_NATIVE_AWS_LC_ROOT")));
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::Host(op @ (crate::compiler::host::HostOp::MlDsa65Verify | crate::compiler::host::HostOp::MlDsa87Verify), None, operands) => {
                let suite = self.constant(if *op == crate::compiler::host::HostOp::MlDsa65Verify { 65 } else { 87 });
                let (key, key_len) = self.slice(&operands[0])?;
                let (message, message_len) = self.slice(&operands[1])?;
                let (signature, signature_len) = self.slice(&operands[2])?;
                self.runtime_value(super::storage::Runtime::PublicVerify,
                    &[suite, key, key_len, message, message_len, signature, signature_len])?
            }
            Logical::Host(HostOp::X509P384Verify, None, operands) => {
                #[cfg(witchy_native_aws_lc)]
                {
                    let mut arguments = Vec::with_capacity(10);
                    for operand in operands {
                        let (address, length) = self.slice(operand)?;
                        arguments.extend([address, length]);
                    }
                    self.runtime_value(super::storage::Runtime::PkixVerify, &arguments)?
                }
                #[cfg(not(witchy_native_aws_lc))]
                {
                    let _ = operands;
                    return Err(error("native certificate verification requires a compiler built with WITCHY_NATIVE_AWS_LC_ROOT"));
                }
            }
            Logical::Host(op @ (HostOp::RsaPkcs1Sha256Verify | HostOp::P256Verify), None, operands) => {
                #[cfg(not(witchy_native_aws_lc))]
                {
                    let _ = (op, operands);
                    return Err(error("native RSA and P-256 verification require a compiler built with WITCHY_NATIVE_AWS_LC_ROOT"));
                }
                #[cfg(witchy_native_aws_lc)]
                {
                    use super::storage::Runtime;
                    let mut arguments = Vec::with_capacity(operands.len() * 2);
                    for operand in operands {
                        let (address, length) = self.slice(operand)?;
                        arguments.extend([address, length]);
                    }
                    let operation = if *op == HostOp::RsaPkcs1Sha256Verify {
                        Runtime::PublicRsaVerify
                    } else {
                        Runtime::PublicP256Verify
                    };
                    self.runtime_value(operation, &arguments)?
                }
            }
            Logical::Host(op @ (HostOp::Aes128GcmSeal | HostOp::Aes128GcmOpen |
                HostOp::Aes256GcmSeal | HostOp::Aes256GcmOpen | HostOp::VerifyTag48), None, operands) => {
                #[cfg(not(witchy_native_aws_lc))]
                {
                    let _ = (op, operands);
                    return Err(error("native TLS record cryptography requires a compiler built with WITCHY_NATIVE_AWS_LC_ROOT"));
                }
                #[cfg(witchy_native_aws_lc)]
                {
                    use super::storage::Runtime;
                    if *op == HostOp::VerifyTag48 {
                        let (left, left_len) = self.slice(&operands[0])?;
                        let (right, right_len) = self.slice(&operands[1])?;
                        self.runtime_value(Runtime::VerifyTag48, &[left, left_len, right, right_len])?
                    } else {
                        let mode = self.constant(match op {
                            HostOp::Aes128GcmSeal => 0,
                            HostOp::Aes128GcmOpen => 1,
                            HostOp::Aes256GcmSeal => 2,
                            _ => 3,
                        });
                        let mut arguments = vec![mode];
                        for operand in operands {
                            let (address, length) = self.slice(operand)?;
                            arguments.extend([address, length]);
                        }
                        self.runtime_value(Runtime::TlsAead, &arguments)?
                    }
                }
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::Sha256 | crate::compiler::host::HostOp::Sha384 | crate::compiler::host::HostOp::Sha512), None, operands)
                if super::super::BROKERED => {
                use crate::compiler::host::HostOp;
                let mode = self.constant(match op {
                    HostOp::Sha256 => 256,
                    HostOp::Sha384 => 384,
                    _ => 512,
                });
                let (data, length) = self.slice(&operands[0])?;
                let (digest, capacity) = self.slice(&operands[1])?;
                self.runtime_value(super::storage::Runtime::PublicDigest, &[mode, data, length, digest, capacity])?
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::SeekFile | crate::compiler::host::HostOp::ReadByte | crate::compiler::host::HostOp::ReadBulk | crate::compiler::host::HostOp::SnapshotRemaining | crate::compiler::host::HostOp::Status), Some(receiver), operands)
                if super::super::BROKERED && receiver.ty == Ty::Host(crate::compiler::host::Host::File(crate::compiler::host::Right::Read)) => {
                use crate::compiler::host::HostOp;
                use super::storage::Runtime;
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                match op {
                    HostOp::Status => self.runtime_value(Runtime::FileStatus, &[handle])?,
                    HostOp::SeekFile => {
                        let offset = self.one(&operands[0])?;
                        self.runtime_value(Runtime::SeekFile, &[handle, offset])?
                    }
                    HostOp::ReadByte => self.runtime_value(Runtime::FileByte, &[handle])?,
                    HostOp::SnapshotRemaining => self.runtime_value(Runtime::FileSnapshotRemaining, &[handle])?,
                    _ => {
                        let (address, count) = self.slice(&operands[0])?;
                        self.runtime_value(Runtime::FileRead, &[handle, address, count])?
                    }
                }
            }
            Logical::Host(crate::compiler::host::HostOp::Close | crate::compiler::host::HostOp::Abandon, None, operands)
                if super::super::BROKERED && operands.first().is_some_and(|operand| matches!(operand.ty, Ty::Host(crate::compiler::host::Host::Dir(_)))) =>
            {
                let handle = self.one(&operands[0])?;
                let op = self.constant(3);
                let unused = self.constant(0);
                let result = self.runtime_value(super::storage::Runtime::Directory, &[op, handle, unused])?;
                if expr.ty == Ty::Unit {
                    return Ok(vec![]);
                }
                result
            }
            Logical::Host(crate::compiler::host::HostOp::Close | crate::compiler::host::HostOp::Abandon, None, operands)
                if super::super::BROKERED && operands.first().is_some_and(|operand| operand.ty == Ty::Host(crate::compiler::host::Host::File(crate::compiler::host::Right::Read))) => {
                let handle = self.one(&operands[0])?;
                let status = self.runtime_value(super::storage::Runtime::FileClose, &[handle])?;
                if expr.ty == Ty::Unit {
                    return Ok(vec![]);
                }
                status
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::GrantNameByte | crate::compiler::host::HostOp::GrantLookup), Some(receiver), operands)
                if super::super::BROKERED =>
            {
                use super::storage::Runtime;
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                if *op == crate::compiler::host::HostOp::GrantNameByte {
                    let byte = self.one(&operands[0])?;
                    self.runtime(Runtime::GrantName, &[grant, byte])?;
                    return Ok(vec![]);
                }
                self.runtime_value(Runtime::GrantLookup, &[grant])?
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::EnvNameByte | crate::compiler::host::HostOp::EnvLookup | crate::compiler::host::HostOp::EnvValueByte | crate::compiler::host::HostOp::EnvNameAt), Some(receiver), operands) if super::super::BROKERED => {
                use crate::compiler::host::HostOp;
                use super::storage::Runtime;
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                if *op == HostOp::EnvLookup {
                    self.runtime_value(Runtime::EnvLookup, &[grant])?
                } else {
                    let operand = self.one(&operands[0])?;
                    if *op == HostOp::EnvNameByte {
                        self.runtime(Runtime::EnvNameByte, &[grant, operand])?;
                        return Ok(vec![]);
                    }
                    self.runtime_value(if *op == HostOp::EnvNameAt { Runtime::EnvNameAt } else { Runtime::EnvValueByte }, &[grant, operand])?
                }
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::ArgsCount | crate::compiler::host::HostOp::ArgsSelect | crate::compiler::host::HostOp::ArgsByte), Some(receiver), operands) if super::super::BROKERED => {
                use crate::compiler::host::HostOp;
                use super::storage::Runtime;
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                match op {
                    HostOp::ArgsCount => self.runtime_value(Runtime::ArgsCount, &[grant])?,
                    _ => {
                        let index = self.one(&operands[0])?;
                        let function = if *op == HostOp::ArgsSelect { Runtime::ArgsSelect } else { Runtime::ArgsByte };
                        self.runtime_value(function, &[grant, index])?
                    }
                }
            }
            Logical::Host(op @ (HostOp::RandP384Start | HostOp::RandP384Public |
                HostOp::RandP384Finish | HostOp::RandP384Close | HostOp::RandP384Agree), receiver, operands) => {
                #[cfg(witchy_native_aws_lc)]
                {
                    let value = self.p384_operation(*op, receiver.as_ref(), operands)?;
                    if *op == HostOp::RandP384Close {
                        return Ok(vec![]);
                    }
                    value
                }
                #[cfg(not(witchy_native_aws_lc))]
                {
                    let _ = (op, receiver, operands);
                    return Err(error("native P-384 agreement requires a compiler built with WITCHY_NATIVE_AWS_LC_ROOT"));
                }
            }
            Logical::Host(crate::compiler::host::HostOp::RandNext, Some(receiver), _) if super::super::BROKERED => {
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                self.runtime_value(super::storage::Runtime::RandNext, &[grant])?
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::ClockNow | crate::compiler::host::HostOp::ClockMonotonic), Some(receiver), _) if super::super::BROKERED => {
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                let read = if *op == crate::compiler::host::HostOp::ClockNow { super::storage::Runtime::ClockNow } else { super::storage::Runtime::ClockMonotonic };
                self.runtime_value(read, &[grant])?
            }
            Logical::Host(op @ (crate::compiler::host::HostOp::ClockTimer | crate::compiler::host::HostOp::ClockTimerEnd | crate::compiler::host::HostOp::ClockSet), Some(receiver), operands)
                if super::super::BROKERED =>
            {
                use crate::compiler::host::HostOp;
                use super::storage::Runtime;
                let location = self.locate(receiver)?;
                let grant = self.read_location(location)?[0];
                let operand = self.one(&operands[0])?;
                if *op == HostOp::ClockTimer {
                    self.runtime_value(Runtime::ClockTimer, &[grant, operand])?
                } else {
                    let end = if *op == HostOp::ClockSet { Runtime::ClockSet } else { Runtime::ClockTimerEnd };
                    self.runtime(end, &[grant, operand])?;
                    return Ok(vec![]);
                }
            }
            Logical::Host(crate::compiler::host::HostOp::NetHandle, Some(receiver), _)
                if super::super::BROKERED =>
            {
                let location = self.locate(receiver)?;
                return self.read_location(location);
            }
            Logical::Host(HostOp::LocalExchange, Some(receiver), operands) if super::super::BROKERED => {
                let location = self.locate(receiver)?;
                let handle = self.read_location(location)?[0];
                let (request, length) = self.slice(&operands[0])?;
                let (reply, capacity) = self.slice(&operands[1])?;
                self.runtime_value(super::storage::Runtime::LocalExchange, &[handle, request, length, reply, capacity])?
            }
            Logical::Host(op, receiver, operands) if super::super::BROKERED => {
                use crate::compiler::host::HostOp;
                use super::storage::Runtime;
                let opcode = match op {
                    HostOp::NetAddrByte => 0,
                    HostOp::NetOnly => 1,
                    HostOp::NetConnect => 2,
                    HostOp::NetStatus => 3,
                    HostOp::NetSendByte => 4,
                    HostOp::NetRecvByte => 5,
                    HostOp::NetClose => 6,
                    HostOp::NetSend => 7,
                    HostOp::NetRecv => 8,
                    HostOp::NetAccept => 9,
                    HostOp::NetAcceptedOn => 10,
                    HostOp::NetTryAccept => 11,
                    HostOp::NetTrySend => 12,
                    HostOp::NetTryRecv => 13,
                    HostOp::NetStartConnect => 14,
                    HostOp::NetGroup => 15,
                    HostOp::GroupAdd => 16,
                    HostOp::GroupTake => 17,
                    HostOp::NetWait => 18,
                    HostOp::Poll => 19,
                    HostOp::NetOnlyBytes => 20,
                    HostOp::NetConnectBytes => 21,
                    HostOp::NetDatagram => 22,
                    HostOp::NetDatagramSend => 23,
                    HostOp::NetDatagramRecv => 24,
                    HostOp::TestStream => 25,
                    HostOp::TestDeliverAt => 26,
                    HostOp::TestDeliver => 27,
                    HostOp::TestEofAt => 28,
                    HostOp::TestResetAt => 29,
                    HostOp::TestWriteLimit => 30,
                    HostOp::TestSent => 31,
                    _ => return Err(error(format_args!("host operation {op:?} has no native lowering"))),
                };
                let mut args = vec![self.constant(opcode)];
                if let Some(receiver) = receiver {
                    let location = self.locate(receiver)?;
                    args.extend(self.read_location(location)?);
                } else if *op == HostOp::Poll {
                    // No handle: the entries are the third argument, as a receiver's operand is.
                    args.push(self.constant(0));
                }
                for operand in operands {
                    args.extend(self.expr(operand)?);
                }
                if !(2..=4).contains(&args.len()) {
                    return Err(error("invalid native Net operation operands"));
                }
                args.resize(4, self.constant(0));
                let value = self.runtime(Runtime::Net, &args)?
                    .ok_or_else(|| error("missing native Net operation result"))?;
                if expr.ty == Ty::Unit {
                    return Ok(vec![]);
                }
                value
            }
            #[cfg(witchy_native_aws_lc)]
            Logical::EntryHost(_, crate::compiler::logical_body::EntryGrant::FixedSlot { ordinal, kind }) => {
                // The native runtime resolves the ordinal and validates the kind on use.
                self.constant(16 * (*ordinal + 1) + u64::from(super::super::secret_slot_tag(*kind)))
            }
            Logical::EntryHost(host, _) => {
                let bit = super::super::host_grant(*host)
                    .ok_or_else(|| error(format_args!("{} has no native launch grant", host.name())))?;
                if self.entry_grants.is_none()
                    && matches!(host, crate::compiler::host::Host::Clock | crate::compiler::host::Host::Rand)
                {
                    self.constant(bit)
                } else {
                    self.entry_grant(bit as i64)?
                }
            }
            Logical::Host(op, ..) => {
                return Err(error(format_args!("host operation {op:?} has no native lowering")));
            }
            Logical::BoxOp(op, id, args) => return self.box_operation(expr.ty, *op, *id, args),
            Logical::TaskSpawn { allocator, bytes, entry } =>
                return self.spawn_task(expr.ty, allocator, bytes, entry),
            Logical::TaskStep(task, word) =>
                return self.step_task(expr.ty, task, word),
            Logical::ThreadSpawn { target, entry } =>
                return self.spawn_thread(expr.ty, target, entry),
            Logical::Worker(op, args) => {
                use crate::compiler::logical_body::WorkerOp;
                use super::storage::Runtime;
                match op {
                    WorkerOp::Movable | WorkerOp::Transfer => return Ok(vec![]),
                    WorkerOp::TestOrder => {
                        let bound = self.one(&args[0])?;
                        self.runtime_value(Runtime::TestOrder, &[bound])?
                    }
                    WorkerOp::WasmPark => return Err(error("a local Wasm wait cannot run on native workers")),
                    WorkerOp::Team => {
                        let team = self.one(&args[0])?;
                        self.runtime_value(Runtime::TaskTeam, &[team])?
                    }
                    WorkerOp::Coordinated => {
                        self.runtime(Runtime::TaskPin, &[])?;
                        let result = self.expr(&args[0])?;
                        self.runtime(Runtime::TaskUnpin, &[])?;
                        return Ok(result);
                    }
                    WorkerOp::Attach => {
                        let task = self.handle(&args[0])?;
                        let team = self.one(&args[1])?;
                        self.runtime(Runtime::TaskAttach, &[task, team])?;
                        return Ok(vec![]);
                    }
                    WorkerOp::GateNew => {
                        let allocator = self.allocator_grant(&args[0])?;
                        let create = self.constant(0);
                        let capacity = self.one(&args[1])?;
                        self.runtime_value(Runtime::ChannelGate, &[allocator, create, capacity])?
                    }
                    WorkerOp::Gate => {
                        let gate = self.one(&args[0])?;
                        let operation = self.one(&args[1])?;
                        let argument = self.one(&args[2])?;
                        self.runtime_value(Runtime::ChannelGate, &[gate, operation, argument])?
                    }
                    WorkerOp::Supported => self.constant(1),
                    WorkerOp::Open => {
                        let allocator = self.allocator_grant(&args[0])?;
                        let width = self.one(&args[1])?;
                        let jobs = self.one(&args[2])?;
                        let bytes = self.one(&args[3])?;
                        self.runtime_value(Runtime::WorkerPool, &[allocator, width, jobs, bytes])?
                    }
                    WorkerOp::Stat => {
                        let pool = self.one(&args[0])?;
                        let field = self.one(&args[1])?;
                        self.runtime_value(Runtime::WorkerStat, &[pool, field])?
                    }
                    WorkerOp::Close => {
                        let pool = self.one(&args[0])?;
                        self.runtime(Runtime::WorkerClose, &[pool])?;
                        return Ok(vec![]);
                    }
                    WorkerOp::Cancelled => self.runtime_value(Runtime::WorkerCancelled, &[])?,
                    WorkerOp::Cancel => {
                        let ticket = self.handle(&args[0])?;
                        self.runtime(Runtime::WorkerCancel, &[ticket])?;
                        return Ok(vec![]);
                    }
                    WorkerOp::Token | WorkerOp::Ready => {
                        let ticket = self.handle(&args[0])?;
                        let kind = if *op == WorkerOp::Token { Runtime::WorkerToken } else { Runtime::WorkerReady };
                        self.runtime_value(kind, &[ticket])?
                    }
                    WorkerOp::Inline => {
                        let parent = self.runtime_value(Runtime::WorkerEnter, &[])?;
                        let result = self.expr(&args[0])?;
                        self.runtime(Runtime::WorkerLeave, &[parent])?;
                        return Ok(result);
                    }
                }
            }
            Logical::ThreadJoin(thread) =>
                return self.join_thread(expr.ty, thread),
            Logical::Foreign(symbol, args) =>
                return self.foreign(expr.ty, symbol, args),
            Logical::TaskStatus(task) => {
                let handle = self.handle(task)?;
                self.runtime_value(super::storage::Runtime::TaskStatus, &[handle])?
            }
            Logical::TaskFinish(task) => {
                let handle = self.one(task)?;
                self.runtime(super::storage::Runtime::TaskFinish, &[handle])?;
                return Ok(vec![]);
            }
            Logical::Pause(word) => {
                let word = self.one(word)?;
                self.runtime_value(super::storage::Runtime::TaskPause, &[word])?
            }
            Logical::TaskWord =>
                self.runtime_value(super::storage::Runtime::TaskWord, &[])?,
            Logical::InTask =>
                self.runtime_value(super::storage::Runtime::TaskActive, &[])?,
            Logical::Address(..) | Logical::Stored(..) => {
                return Err(error(
                    "address of a multi-lane reference requires the Wasm target",
                ));
            }
        };
        Ok(vec![value])
    }

    /// Branching consumers can route short-circuit operands directly to their
    /// continuation blocks. Value consumers still materialize a Bool.
    pub(super) fn branch(&mut self, expr: &Expr, yes: Block, no: Block) -> Result<()> {
        match &expr.kind {
            Logical::Binary(_, op @ (Binary::And | Binary::Or), left, right) => {
                let next = self.fb.create_block();
                if matches!(op, Binary::And) {
                    self.branch(left, next, no)?;
                } else {
                    self.branch(left, yes, next)?;
                }
                self.switch_to(next);
                self.branch(right, yes, no)?;
            }
            Logical::Not(inner) => self.branch(inner, no, yes)?,
            _ => {
                let condition = self.one(expr)?;
                self.fb.ins().brif(condition, yes, &[], no, &[]);
            }
        }
        Ok(())
    }

    fn short_circuit(&mut self, op: Binary, left: &Expr, right: &Expr) -> Result<Value> {
        let condition = self.one(left)?;
        let right_block = self.fb.create_block();
        let join = self.fb.create_block();
        let result = self.fb.append_block_param(join, I64);
        if matches!(op, Binary::And) {
            self.fb
                .ins()
                .brif(condition, right_block, &[], join, &[condition.into()]);
        } else {
            self.fb
                .ins()
                .brif(condition, join, &[condition.into()], right_block, &[]);
        }
        self.switch_to(right_block);
        let value = self.one(right)?;
        self.fb.ins().jump(join, &[value.into()]);
        self.switch_to(join);
        Ok(result)
    }
}
