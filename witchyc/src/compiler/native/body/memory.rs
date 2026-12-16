use super::{Body, I64, InstBuilder, MemFlagsData, Result, Ty, Value};

impl Body<'_, '_> {
    // A whole, initialized local aggregate has no index evaluation or loan
    // traversal. Copy only complete numeric cells, never aggregate padding.
    pub(super) fn numeric_snapshot(&mut self, dest: u32, value: &super::Expr) -> Result<bool> {
        use super::{Local, Logical};
        use cranelift_codegen::ir::types::{I8, I8X16, I16, I32};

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
        let start = self.loops.measure.then(std::time::Instant::now);
        self.forget_local(dest);
        let from = self.local_address(place.root)?;
        let to = self.local_address(dest)?;
        // Read the full source before publishing any destination word.
        // Up to eight full vectors or seven vectors and four suffixes.
        let mut chunks = [None; 11];
        let mut offset = 0;
        let mut count = 0;
        for ty in [I8X16, I64, I32, I16, I8] {
            while end - offset >= ty.bytes() {
                let part = self.fb.ins().load(ty, MemFlagsData::new(), from, offset as i32);
                chunks[count] = Some((part, offset));
                count += 1;
                offset += ty.bytes();
            }
        }
        debug_assert_eq!(offset, end);
        for (part, at) in chunks.into_iter().take(count).flatten() {
            self.fb.ins().store(MemFlagsData::new(), part, to, at as i32);
        }
        self.pairs.packed += 1;
        self.pairs.copied += end as usize;
        if let Some(t) = start {
            self.pairs.elapsed += t.elapsed().as_nanos();
            self.pairs.record(format_args!("local{}->local{dest}:copy({end})", place.root));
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

    // The storage token gives exclusive access to a complete uninitialized
    // cell. After evaluating both fields and checking the token, a pair of
    // words can be written together without changing any padding. No extra
    // alignment is assumed. ARM64 lowers this to a register-pair store.
    pub(super) fn initialize_cell(&mut self, addr: Value, ty: Ty, lanes: &[Value]) -> Result<()> {
        if cfg!(all(target_arch = "aarch64", target_endian = "little"))
            && self.pairs.compact && !self.check_allocations
            && self.pairs.visits < self.pairs.limit && let [lo, hi] = *lanes
        {
            self.pairs.visits += 1;
            let storage = self.layout.storage(ty)?;
            if storage.size == 16 && let [a, b] = &*storage.cells
                && (a.offset, a.bytes, b.offset, b.bytes) == (0, 8, 8, 8)
            {
                let both = self.fb.ins().iconcat(lo, hi);
                self.fb.ins().store(MemFlagsData::new(), both, addr, 0);
                self.pairs.packed += 1;
                self.pairs.initialized += 1;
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
