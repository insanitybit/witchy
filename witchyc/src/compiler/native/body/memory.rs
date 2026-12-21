use super::{Body, I64, InstBuilder, MemFlagsData, Result, Ty, Value};

impl Body<'_, '_> {
    // A complete array initializer may split words into little-endian
    // unsigned lanes. Inspect their emitted values after all expressions
    // ran, so a call, a shift check or a changed source is never skipped.
    pub(super) fn store_words(&mut self, dest: u32, lanes: &[Value]) -> Result<bool> {
        use crate::compiler::semantic_types::Kind;
        use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};

        if !cfg!(target_endian = "little") || !self.choices.bulk(dest) || !(2..=64).contains(&lanes.len()) {
            return Ok(false);
        }
        let super::Local::Stack(_, ty @ Ty::Aggregate(_)) = self.locals[dest as usize] else {
            return Ok(false);
        };
        let Kind::Array(Ty::Unsigned(scalar), n) = self.layout.aggregate(ty)?.kind else {
            return Ok(false);
        };
        let width = usize::from(scalar.layout().size);
        if !matches!(width, 1 | 2 | 4) || n.fixed() as usize != lanes.len() || !(lanes.len() * width).is_multiple_of(8)
            || self.layout.storage(ty)?.size as usize != lanes.len() * width
            || self.pairs.visits + lanes.len() * 2 > self.pairs.limit
        {
            return Ok(false);
        }
        self.pairs.visits += lanes.len() * 2;
        let dfg = &self.fb.func.dfg;
        let binary = |v: Value, op, constant| {
            let ValueDef::Result(inst, 0) = dfg.value_def(dfg.resolve_aliases(v)) else { return None };
            let InstructionData::Binary { opcode, args: [a, b] } = dfg.insts[inst] else { return None };
            (opcode == op && self.literal_word(b) == Some(constant)).then(|| dfg.resolve_aliases(a))
        };
        // At most 64 lanes, with at least two lanes per word.
        let mut buffer = [lanes[0]; 32];
        let words = &mut buffer[..lanes.len() * width / 8];
        for (output, group) in words.iter_mut().zip(lanes.chunks_exact(8 / width)) {
            let low = |v| binary(v, Opcode::Band, scalar.layout().maximum()).unwrap_or_else(|| dfg.resolve_aliases(v));
            let word = low(group[0]);
            if dfg.value_type(word) != I64 { return Ok(false); }
            for (i, &v) in group.iter().enumerate().skip(1) {
                if binary(low(v), Opcode::Ushr, (i * width * 8) as u64) != Some(word) {
                    return Ok(false);
                }
            }
            *output = word;
        }

        let start = self.loops.measure.then(std::time::Instant::now);
        self.forget_local(dest);
        let to = self.local_address(dest)?;
        for (i, word) in words.iter().enumerate() {
            self.fb.ins().store(MemFlagsData::new(), *word, to, (8 * i) as i32);
        }
        self.pairs.packed += 1;
        if let Some(t) = start {
            self.pairs.elapsed += t.elapsed().as_nanos();
            self.pairs.record(format_args!("local{dest}:words({},{width})", words.len()));
        }
        Ok(true)
    }

    // Whole local arrays only. These places require no evaluation, loan
    // traversal, or bounds check. The layout of a numeric scalar is dense
    // and its alignment divides its size. Check the array extent as well.
    pub(super) fn array_move(&mut self, dest: u32, value: &super::Expr) -> Result<bool> {
        use super::{Local, Logical};
        use crate::compiler::semantic_types::Kind;
        use cranelift_codegen::ir::types::{F64X2, I8X16, I16X8, I32X4, I64X2};

        if self.pairs.visits >= self.pairs.limit
            || !matches!(value.kind, Logical::Repeat(..) | Logical::ReadPlace(_))
            || !matches!(value.ty, Ty::Aggregate(_))
            || !self.choices.bulk(dest)
            || !matches!(self.locals[dest as usize], Local::Stack(_, ty) if ty == value.ty)
        {
            return Ok(false);
        }
        let Kind::Array(element, count) = self.layout.aggregate(value.ty)?.kind else {
            return Ok(false);
        };
        let ty = match element {
            Ty::Unsigned(scalar) => match scalar.layout().size {
                1 => I8X16,
                2 => I16X8,
                4 => I32X4,
                8 => I64X2,
                _ => return Ok(false),
            },
            Ty::Bool => I8X16,
            Ty::I64 => I64X2,
            Ty::F64 => F64X2,
            _ => return Ok(false),
        };
        let width = ty.lane_type().bytes();
        let size = self.layout.storage(value.ty)?.size;
        if !(16..=512).contains(&size) || count.fixed().checked_mul(width) != Some(size) {
            return Ok(false);
        }
        let suffix = size % 16;
        let tail = if matches!(value.kind, Logical::ReadPlace(_)) {
            suffix.count_ones()
        } else {
            suffix / width
        };
        let charge = 1 + (size / 16 + tail) as usize;
        if charge > self.pairs.limit - self.pairs.visits {
            return Ok(false);
        }
        let inner = match &value.kind {
            Logical::Repeat(inner, n) if inner.ty == element && *n == count => inner,
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty()
                && self.choices.bulk(p.root)
                && matches!(self.locals[p.root as usize], Local::Stack(_, ty) if ty == value.ty) =>
            {
                self.pairs.visits += charge;
                return self.copy_cells(p.root, dest, size);
            }
            _ => return Ok(false),
        };

        // Evaluate exactly once before any write. Keep a short final
        // suffix at its original width and never touch an extra byte.
        self.pairs.visits += charge;
        let word = self.one(inner)?;
        let start = self.loops.measure.then(std::time::Instant::now);
        self.forget_local(dest);
        let to = self.local_address(dest)?;
        let lane = if width == 8 { word } else { self.fb.ins().ireduce(ty.lane_type(), word) };
        let chunk = self.fb.ins().splat(ty, lane);
        let mut at = 0;
        while size - at >= 16 {
            self.fb.ins().store(MemFlagsData::new(), chunk, to, at as i32);
            at += 16;
        }
        while at < size {
            self.fb.ins().store(MemFlagsData::new(), lane, to, at as i32);
            at += width;
        }
        self.pairs.packed += 1;
        if let Some(t) = start {
            self.pairs.elapsed += t.elapsed().as_nanos();
            self.pairs.record(format_args!("local{dest}:fill({size},{width})"));
        }
        Ok(true)
    }

    // A whole, initialized local aggregate has no index evaluation or loan
    // traversal. Copy only complete numeric cells, never aggregate padding.
    pub(super) fn numeric_snapshot(&mut self, dest: u32, value: &super::Expr) -> Result<bool> {
        use super::{Local, Logical};

        let Logical::ReadPlace(place) = &value.kind else { return Ok(false) };
        if place.pointer || !place.projections.is_empty() || !matches!(value.ty, Ty::Aggregate(_))
            || !matches!(self.locals[dest as usize], Local::Stack(_, ty) if ty == value.ty)
            || !matches!(self.locals[place.root as usize], Local::Stack(_, ty) if ty == value.ty)
            || self.pairs.visits >= self.pairs.limit
        {
            return Ok(false);
        }
        self.pairs.visits += 1;
        let storage = self.layout.storage(value.ty)?;
        let bytes = storage.size;
        // Cover the suffix exactly with scalar transfers. Avoid packing
        // when the original fields would use no more instructions.
        let transfers = bytes / 16 + (bytes % 16).count_ones();
        if !(16..=128).contains(&bytes) || storage.cells.len() <= transfers as usize {
            return Ok(false);
        }
        let limit = (self.pairs.limit - self.pairs.visits).min(160);
        let mut left = limit;
        let numeric = super::aggregates::numeric_tree(self.layout, value.ty, 4, &mut left, &mut |_| false)?;
        self.pairs.visits += limit - left;
        if !numeric {
            return Ok(false);
        }
        let mut end = 0;
        for cell in &storage.cells {
            if cell.offset != end {
                return Ok(false);
            }
            end += u32::from(cell.bytes);
        }
        if end != storage.size {
            return Ok(false);
        }
        self.copy_cells(place.root, dest, end)
    }

    // Both addresses are whole stack slots of the same type. They are
    // either identical or disjoint, never partially overlapping. Copy
    // up to eight vectors at a time. An odd tail uses exact widths.
    fn copy_cells(&mut self, source: u32, dest: u32, end: u32) -> Result<bool> {
        use cranelift_codegen::ir::types::{I8, I8X16, I16, I32};

        let start = self.loops.measure.then(std::time::Instant::now);
        self.forget_local(dest);
        let from = self.local_address(source)?;
        let to = self.local_address(dest)?;
        let mut offset = 0;
        while offset < end {
            let limit = (offset + 128).min(end);
            // Seven vectors and up to four scalar suffixes.
            let mut chunks = [None; 11];
            let mut count = 0;
            for ty in [I8X16, I64, I32, I16, I8] {
                while limit - offset >= ty.bytes() {
                    let part = self.fb.ins().load(ty, MemFlagsData::new(), from, offset as i32);
                    chunks[count] = Some((part, offset));
                    count += 1;
                    offset += ty.bytes();
                }
            }
            debug_assert_eq!(offset, limit);
            for (part, at) in chunks.into_iter().take(count).flatten() {
                self.fb.ins().store(MemFlagsData::new(), part, to, at as i32);
            }
        }
        self.pairs.packed += 1;
        self.pairs.copied += end as usize;
        if let Some(t) = start {
            self.pairs.elapsed += t.elapsed().as_nanos();
            self.pairs.record(format_args!("local{source}->local{dest}:copy({end})"));
        }
        Ok(true)
    }

    /// Scalar expressions can consume a float directly. Flattened aggregates
    /// and the internal word ABI still use the existing integer carriers.
    pub(super) fn load_expression(&mut self, addr: Value, ty: Ty) -> Result<Vec<Value>> {
        if ty == Ty::F64 {
            let float = self.fb.ins().load(super::F64, MemFlagsData::new(), addr, 0);
            return Ok(vec![float]);
        }
        self.load_typed(addr, ty)
    }

    /// Loads into the integer lanes used by the internal ABI. A narrow unsigned
    /// value occupies only its declared bytes even when reached through a loan.
    pub(super) fn load_typed(&mut self, addr: Value, ty: Ty) -> Result<Vec<Value>> {
        self.load_cells(addr, ty, MemFlagsData::new())
    }

    pub(super) fn load_cells(&mut self, addr: Value, ty: Ty, flags: MemFlagsData) -> Result<Vec<Value>> {
        let storage = self.layout.storage(ty)?;
        Ok(storage
            .cells
            .iter()
            .map(|cell| {
                let width = cell.integer_type();
                let value =
                    self.fb
                        .ins()
                        .load(width, flags, addr, cell.offset as i32);
                if width == I64 {
                    value
                } else {
                    self.fb.ins().uextend(I64, value)
                }
            })
            .collect())
    }

    // A token or a verified allocation initialization gives exclusive
    // access to an entire uninitialized cell. All fields have already
    // been evaluated. Write consecutive full words together without
    // touching padding or assuming extra alignment.
    pub(super) fn initialize_cell(&mut self, addr: Value, ty: Ty, lanes: &[Value]) -> Result<()> {
        let limit = if self.pairs.wide_pairs { 16 } else { 4 };
        if cfg!(all(target_arch = "aarch64", target_endian = "little"))
            && self.pairs.compact && !self.check_allocations
            && (lanes.len() == 2 || self.pairs.store_pairs && (3..=limit).contains(&lanes.len()))
            && self.pairs.visits + lanes.len() / 2 <= self.pairs.limit
        {
            self.pairs.visits += lanes.len() / 2;
            let storage = self.layout.storage(ty)?;
            let cells = &storage.cells;
            let adjacent = |i: usize| cells[i].bytes == 8 && cells[i].offset.is_multiple_of(8)
                && cells.get(i + 1).is_some_and(|c| c.bytes == 8 && c.offset == cells[i].offset + 8);
            if cells.len() == lanes.len()
                && (self.pairs.wide_pairs || storage.size as usize == 8 * lanes.len()
                    && cells.iter().enumerate().all(|(i, c)| c.bytes == 8 && c.offset as usize == 8 * i))
                && (0..cells.len()).any(adjacent)
            {
                // A narrow field or gap ends one run. The next pair can
                // still be initialized together at its own layout offset.
                let mut i = 0;
                while i < cells.len() {
                    let cell = &cells[i];
                    let (value, n) = if adjacent(i) {
                        self.pairs.packed += 1;
                        self.pairs.initialized += 1;
                        (self.fb.ins().iconcat(lanes[i], lanes[i + 1]), 2)
                    } else if cell.integer_type() == I64 {
                        (lanes[i], 1)
                    } else {
                        (self.fb.ins().ireduce(cell.integer_type(), lanes[i]), 1)
                    };
                    self.fb.ins().store(MemFlagsData::new(), value, addr, cell.offset as i32);
                    i += n;
                }
                return Ok(());
            }
        }
        self.store_typed(addr, ty, lanes)
    }

    pub(super) fn store_typed(&mut self, addr: Value, ty: Ty, lanes: &[Value]) -> Result<()> {
        let storage = self.layout.storage(ty)?;
        debug_assert_eq!(storage.cells.len(), lanes.len());
        // Preserve field-sized accesses through candidate capture,
        // inlining, stack promotion and overwrite elimination. Even a
        // borrowed destination can turn into caller-private storage.
        let word = if self.pairs.compact && lanes.len() > 1 {
            self.constant_word(&storage, lanes)
        } else { None };
        for (cell, &value) in storage.cells.iter().zip(lanes) {
            let width = cell.integer_type();
            let value = if width == I64 {
                value
            } else {
                self.fb.ins().ireduce(width, value)
            };
            let inst = self.fb.ins().store(MemFlagsData::new(), value, addr, cell.offset as i32);
            if cell.offset == 0 && let Some((bytes, bits)) = word {
                self.pairs.words.push(super::pairs::Word {
                    first: inst, visit: self.pairs.visits, cells: lanes.len() as u8, bytes, bits,
                });
            }
        }
        Ok(())
    }

    // Pack a complete, constant element only. No byte of padding can
    // be touched, and the original lane expressions have already run.
    pub(super) fn constant_word(
        &mut self,
        storage: &super::super::layout::Storage,
        lanes: &[Value],
    ) -> Option<(u32, u64)> {
        let size = storage.size;
        if !cfg!(target_endian = "little") || !matches!(size, 2 | 4 | 8)
            || lanes.len() != storage.cells.len()
            || self.pairs.visits + lanes.len() > self.pairs.limit
        {
            return None;
        }
        self.pairs.visits += lanes.len();
        let mut bits = 0;
        let mut offset = 0;
        for (cell, &value) in storage.cells.iter().zip(lanes) {
            let bytes = u32::from(cell.bytes);
            if cell.offset != offset || bytes == 0 || offset + bytes > size {
                return None;
            }
            let mask = u64::MAX >> (64 - bytes * 8);
            bits |= (self.literal_word(value)? & mask) << (offset * 8);
            offset += bytes;
        }
        (offset == size).then_some((size, bits))
    }

    /// A sum's ABI payload is a union of words. The selected arm has exactly
    /// the same byte layout here as it does when borrowed from the stored sum.
    pub(super) fn pack_arm(&mut self, ty: Ty, lanes: Vec<Value>) -> Result<Vec<Value>> {
        let storage = self.layout.storage(ty)?;
        debug_assert_eq!(storage.cells.len(), lanes.len());
        if storage
            .cells
            .iter()
            .enumerate()
            .all(|(i, c)| c.offset == i as u32 * 8)
        {
            return Ok(lanes);
        }
        let mut words: Vec<Option<Value>> = vec![None; storage.size.div_ceil(8) as usize];
        for (cell, lane) in storage.cells.iter().zip(lanes) {
            let shift = (cell.offset % 8) * 8;
            let bits = if shift == 0 {
                lane
            } else {
                self.fb.ins().ishl_imm_s(lane, i64::from(shift))
            };
            let word = &mut words[(cell.offset / 8) as usize];
            *word = Some(match *word {
                None => bits,
                Some(prefix) => self.fb.ins().bor(prefix, bits),
            });
        }
        Ok(words
            .into_iter()
            .map(|v| v.unwrap_or_else(|| self.constant(0)))
            .collect())
    }

    pub(super) fn unpack_arm(&mut self, ty: Ty, words: &[Value]) -> Result<Vec<Value>> {
        let storage = self.layout.storage(ty)?;
        let mut lanes = Vec::with_capacity(storage.cells.len());
        for cell in &storage.cells {
            let bits = words[(cell.offset / 8) as usize];
            let shift = (cell.offset % 8) * 8;
            let bits = if shift == 0 {
                bits
            } else {
                self.fb.ins().ushr_imm_s(bits, i64::from(shift))
            };
            let width = cell.integer_type();
            lanes.push(if width == I64 {
                bits
            } else {
                let low = self.fb.ins().ireduce(width, bits);
                self.fb.ins().uextend(I64, low)
            });
        }
        Ok(lanes)
    }
}
