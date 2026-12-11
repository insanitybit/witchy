//! Permission tokens in the scalar proof (OWNERSHIP-DESIGN §5, docs/pointer-memory.md).
//!
//! A token is followed as numbers under its place: the allocation it is of (`TOKEN_ID`), its
//! first cell (`TOKEN_START`), how many cells it covers (`TOKEN_LEN`; a `PointsTo` covers one),
//! how many of them hold values (`TOKEN_FULL`), the allocation's capacity (`TOKEN_CAP`, an
//! `AllocationToken`'s), and the value a `PointsTo` cell holds (`TOKEN_VALUE`). A raw pointer
//! names its allocation (`BOX_ID`) and cell (`RAW_INDEX`). Each operation's `requires` is a goal
//! where it is written; what it makes is put under the destination's place. Counting the full
//! cells is exact for every operation: a split divides the count, a join adds it, `init` and
//! `take` change one cell, and `release` needs none.
use super::*;
use crate::compiler::operations::BoxOp;

/// The place a token operand names (check/calls/memory.rs `token_operand`): a local or a field
/// of one, or what a reference local points at.
fn token_key(e: &Expr) -> Option<Key> {
    let (Value::Move { place, .. } | Value::ReadPlace(place) | Value::Address(place)) = &e.kind else { return None };
    Some((place.root, fields(place)?))
}

impl Context<'_> {
    /// A part of the token at `key`, or an unknown number when the operand is not followed.
    fn token_part(&mut self, key: &Option<Key>, step: u32) -> Math {
        match key {
            Some((root, path)) => self.leaf((*root, join(path, &[step])), Ty::U64),
            None => self.fresh(Ty::U64),
        }
    }
    /// The parts that say which cells a token covers, and how many hold values.
    fn range_parts(&mut self, key: &Option<Key>) -> (Math, Math, Math, Math) {
        (self.token_part(key, TOKEN_ID), self.token_part(key, TOKEN_START), self.token_part(key, TOKEN_LEN), self.token_part(key, TOKEN_FULL))
    }
    /// The allocation and cell a raw pointer designates.
    fn pointer_cell(&mut self, pointer: &Expr) -> Result<(Math, Math)> {
        let (_, identity) = self.pointer_parts(pointer)?;
        let index = match self.raw_index(pointer) { Some(index) => index, None => self.fresh(Ty::U64) };
        Ok((identity, index))
    }
    /// Facts that hold of new numbers: a count of full cells is at most the cells counted.
    fn at_most(&mut self, part: &Math, whole: Math) { self.hypotheses.push(Prop::Compare("≤", part.clone(), whole)); }
    fn sum(a: Math, b: Math) -> Math { Math::Add(Box::new(a), Box::new(b)) }
    fn difference(a: Math, b: Math) -> Math { Math::Sub(Box::new(a), Box::new(b)) }
    /// A cell operation's goals: the pointer designates the token's cell, and the cell is full or
    /// empty as `full` says.
    fn cell_goals(&mut self, pointer: &Expr, cell: &Option<Key>, full: bool) -> Result<()> {
        let (identity, index) = self.pointer_cell(pointer)?;
        let (token, start, filled) = (self.token_part(cell, TOKEN_ID), self.token_part(cell, TOKEN_START), self.token_part(cell, TOKEN_FULL));
        self.body("the raw pointer must designate the token's allocation", equal(identity, token))?;
        self.body("the raw pointer must designate the token's cell", equal(index, start))?;
        if full { self.body("the cell must hold a value", equal(filled, Math::Literal(1))) }
        else { self.body("the cell must be empty", equal(filled, Math::Literal(0))) }
    }
    /// What the allocation of a range is, and that it is given back whole: the goals of
    /// `from_parts` and `release`.
    fn whole_goals(&mut self, raw: &Expr, whole: &Option<Key>, range: &Option<Key>) -> Result<(Math, Math, Math, Math)> {
        let (address, pointer) = self.pointer_parts(raw)?;
        let index = match self.raw_index(raw) { Some(index) => index, None => self.fresh(Ty::U64) };
        let (identity, capacity) = (self.token_part(whole, TOKEN_ID), self.token_part(whole, TOKEN_CAP));
        let (of, start, length, full) = self.range_parts(range);
        self.body("the raw pointer must be the allocation's", equal(pointer, identity.clone()))?;
        self.body("the raw pointer must be the allocation's first cell", equal(index, Math::Literal(0)))?;
        self.body("the range must be the allocation's", equal(of, identity.clone()))?;
        self.body("the range must cover every cell of the allocation", all(vec![equal(start, Math::Literal(0)), equal(length, capacity.clone())]))?;
        Ok((address, identity, capacity, full))
    }
    /// A token operation: its goals here, what it changes in a token lent to it, and, when
    /// `into` is a place, what it gives put there (`gather`). The value `take` gives, when it is
    /// a number.
    pub(super) fn token_op(&mut self, e: &Expr, into: Option<(u32, &[u32])>, writes: &mut Vec<(Key, Math)>) -> Result<Option<Math>> {
        let Value::BoxOp(op, _, args) = &e.kind else { unreachable!("a token operation") };
        if !self.proving { return Err(error("a permission token operation requires its own scalar proof")); }
        self.covered.insert(e as *const Expr as usize | BOX_NODE);
        let put = |writes: &mut Vec<(Key, Math)>, at: &[u32], value: Math| if let Some((root, path)) = into { writes.push(((root, join(path, at)), value)); };
        let keys: Vec<Option<Key>> = args.iter().map(token_key).collect();
        match op {
            BoxOp::IntoParts => {
                let owner = &args[0];
                let (address, identity) = self.pointer_parts(owner)?;
                let place = box_place(owner).and_then(|p| Some((p.root, fields(p)?)));
                let capacity = self.token_part(&place, TOKEN_CAP);
                let full = self.token_part(&place, TOKEN_FULL);
                self.at_most(&full, capacity.clone());
                self.hypotheses.push(Prop::Compare(">", address.clone(), Math::Literal(0)));
                put(writes, &[0, BOX_ADDRESS], address);
                put(writes, &[0, BOX_ID], identity.clone());
                put(writes, &[0, RAW_INDEX], Math::Literal(0));
                put(writes, &[1, TOKEN_ID], identity.clone());
                put(writes, &[1, TOKEN_CAP], capacity.clone());
                put(writes, &[2, TOKEN_ID], identity);
                put(writes, &[2, TOKEN_START], Math::Literal(0));
                put(writes, &[2, TOKEN_LEN], capacity);
                put(writes, &[2, TOKEN_FULL], full);
            }
            BoxOp::FromParts => {
                let (address, identity, capacity, full) = self.whole_goals(&args[0], &keys[1], &keys[2])?;
                put(writes, &[BOX_ADDRESS], address);
                put(writes, &[BOX_ID], identity);
                put(writes, &[TOKEN_CAP], capacity);
                put(writes, &[TOKEN_FULL], full);
            }
            BoxOp::Release => {
                let (_, _, capacity, full) = self.whole_goals(&args[0], &keys[1], &keys[2])?;
                let given = self.number(&args[3])?;
                self.body("every cell must be empty when the allocation is released", equal(full, Math::Literal(0)))?;
                self.body("the capacity given must be the allocation's", equal(given, capacity))?;
            }
            BoxOp::Split | BoxOp::Cell => {
                let (identity, start, length, full) = self.range_parts(&keys[0]);
                let at = self.number(&args[1])?;
                let at = self.bind(at);
                let one = *op == BoxOp::Cell;
                let inside = Prop::Compare(if one { "<" } else { "≤" }, at.clone(), length.clone());
                self.body(if one { "the cell split out must be inside the range" } else { "a range must be split inside it" }, inside.clone())?;
                self.hypotheses.push(inside);
                let middle = Self::sum(start.clone(), at.clone());
                let after = if one { Self::sum(middle.clone(), Math::Literal(1)) } else { middle.clone() };
                let rest = self.bind(Self::difference(Self::difference(length.clone(), at.clone()), Math::Literal(u64::from(one))));
                let (before_full, after_full) = (self.fresh(Ty::U64), self.fresh(Ty::U64));
                self.at_most(&before_full, at.clone());
                self.at_most(&after_full, rest.clone());
                let last = if one { 2 } else { 1 };
                let mut counted = Self::sum(before_full.clone(), after_full.clone());
                if one {
                    let cell_full = self.fresh(Ty::U64);
                    self.at_most(&cell_full, Math::Literal(1));
                    counted = Self::sum(counted, cell_full.clone());
                    put(writes, &[1, TOKEN_ID], identity.clone());
                    put(writes, &[1, TOKEN_START], middle.clone());
                    put(writes, &[1, TOKEN_LEN], Math::Literal(1));
                    put(writes, &[1, TOKEN_FULL], cell_full);
                }
                self.hypotheses.push(equal(counted, full));
                put(writes, &[0, TOKEN_ID], identity.clone());
                put(writes, &[0, TOKEN_START], start);
                put(writes, &[0, TOKEN_LEN], at);
                put(writes, &[0, TOKEN_FULL], before_full);
                put(writes, &[last, TOKEN_ID], identity);
                put(writes, &[last, TOKEN_START], after);
                put(writes, &[last, TOKEN_LEN], rest);
                put(writes, &[last, TOKEN_FULL], after_full);
            }
            BoxOp::Join | BoxOp::Unsplit => {
                let (identity, start, length, full) = self.range_parts(&keys[0]);
                let (mut end, mut total, mut counted) = (Self::sum(start.clone(), length.clone()), length, full);
                for (at, key) in keys.iter().enumerate().skip(1) {
                    let cell = *op == BoxOp::Unsplit && at == 1;
                    let (of, from, size, filled) = self.range_parts(key);
                    let size = if cell { Math::Literal(1) } else { size };
                    self.body("the ranges joined must be of one allocation", equal(of, identity.clone()))?;
                    self.body("the ranges joined must be adjacent, in order", equal(from, end.clone()))?;
                    end = Self::sum(end, size.clone());
                    total = Self::sum(total, size);
                    counted = Self::sum(counted, filled);
                }
                put(writes, &[TOKEN_ID], identity);
                put(writes, &[TOKEN_START], start);
                let (total, counted) = (self.bind(total), self.bind(counted));
                put(writes, &[TOKEN_LEN], total);
                put(writes, &[TOKEN_FULL], counted);
            }
            BoxOp::TokenInit => {
                self.cell_goals(&args[0], &keys[1], false)?;
                // A record given to a cell, where the function holds an arena's chunks: what is
                // known of its parts goes into the cell, as a `let` takes it (a chunk's header).
                let mut parts = Vec::new();
                let value = if tracked(args[2].ty) { Some(self.number(&args[2])?) }
                    else if self.chunks && let Some((root, path)) = &keys[1] {
                        let mut waiting = None;
                        self.gather(*root, &join(path, &[TOKEN_VALUE]), &args[2], &mut parts, &mut waiting)?;
                        None
                    } else { self.effects(&args[2])?; None };
                if let Some((root, path)) = &keys[1] {
                    self.forget(*root, &join(path, &[TOKEN_VALUE]));
                    self.remember((*root, join(path, &[TOKEN_FULL])), Math::Literal(1));
                    if let Some(value) = value { self.remember((*root, join(path, &[TOKEN_VALUE])), value); }
                    for (key, value) in parts { self.remember(key, value); }
                }
            }
            BoxOp::TokenTake | BoxOp::TokenBorrow | BoxOp::TokenBorrowMut => {
                self.cell_goals(&args[0], &keys[1], true)?;
                let element = match e.ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty };
                let value = match &keys[1] {
                    Some((root, path)) if tracked(element) => Some(self.leaf((*root, join(path, &[TOKEN_VALUE])), element)),
                    _ => None,
                };
                if let Some(value) = &value { put(writes, &[], value.clone()); }
                // A record's known parts, where the function holds an arena's chunks.
                if self.chunks && !tracked(element) && let Some((root, path)) = &keys[1] {
                    let held = join(path, &[TOKEN_VALUE]);
                    let known: Vec<(Vec<u32>, Math)> = self.state.iter().filter(|((local, fields), _)| local == root && fields.starts_with(&held))
                        .map(|((_, fields), value)| (fields[held.len()..].to_vec(), value.clone())).collect();
                    for (rest, value) in known { put(writes, &rest, value); }
                }
                if let Some((root, path)) = &keys[1] && *op != BoxOp::TokenBorrow {
                    // Taken out, or lent to be written: what the cell holds is not known again
                    // until it is given a value.
                    self.forget(*root, &join(path, &[TOKEN_VALUE]));
                    if *op == BoxOp::TokenTake { self.remember((*root, join(path, &[TOKEN_FULL])), Math::Literal(0)); }
                }
                return Ok(value);
            }
            BoxOp::TokenSlice | BoxOp::TokenSliceMut => {
                // Every cell of the range, lent as a slice: the pointer is its first cell, every
                // cell holds a value, and the length given is the range's. Writing through the
                // slice keeps every cell full.
                let (identity, index) = self.pointer_cell(&args[0])?;
                let (of, start, length, full) = self.range_parts(&keys[1]);
                let given = self.number(&args[2])?;
                self.body("the raw pointer must designate the range's allocation", equal(identity, of))?;
                self.body("the raw pointer must designate the range's first cell", equal(index, start))?;
                self.body("every cell of a range lent as a slice must hold a value", equal(full, length.clone()))?;
                self.body("the slice's length must be the range's", equal(given.clone(), length))?;
                put(writes, &[SLICE_LENGTH], given);
            }
            // A pool is followed as a range whose full cells are its first ones: `TOKEN_FULL`
            // counts the claimed cells, each parked and full; the rest are empty.
            BoxOp::PoolNew => {
                let (identity, start, length, full) = self.range_parts(&keys[0]);
                self.body("a pool is made from empty cells", equal(full, Math::Literal(0)))?;
                put(writes, &[TOKEN_ID], identity);
                put(writes, &[TOKEN_START], start);
                put(writes, &[TOKEN_LEN], length);
                put(writes, &[TOKEN_FULL], Math::Literal(0));
            }
            BoxOp::PoolAdd => {
                let (identity, start, length, claimed) = self.range_parts(&keys[0]);
                let (of, from, size, full) = self.range_parts(&keys[1]);
                self.body("the range added must be of the pool's allocation", equal(of, identity))?;
                self.body("the range added must start where the pool's cells end", equal(from, Self::sum(start, length.clone())))?;
                self.body("the range added must be empty", equal(full, Math::Literal(0)))?;
                if let Some((root, path)) = &keys[0] {
                    let grown = self.bind(Self::sum(length, size));
                    self.remember((*root, join(path, &[TOKEN_LEN])), grown);
                    self.remember((*root, join(path, &[TOKEN_FULL])), claimed);
                }
            }
            BoxOp::PoolClaim => {
                // The pointer and the value are evaluated first, in order: the value may be made by
                // a call given the pool, which changes it (review of P1b, `p15`), so the pool is
                // read after.
                let (pointer, index) = self.pointer_cell(&args[1])?;
                self.effects(&args[2])?;
                let (identity, start, length, claimed) = self.range_parts(&keys[0]);
                self.body("the raw pointer must designate the pool's allocation", equal(pointer, identity))?;
                self.body("the raw pointer must designate the pool's next unclaimed cell", equal(index, Self::sum(start, claimed.clone())))?;
                self.body("the pool must have an unclaimed cell", Prop::Compare("<", claimed.clone(), length.clone()))?;
                if let Some((root, path)) = &keys[0] {
                    let next = self.bind(Self::sum(claimed, Math::Literal(1)));
                    self.remember((*root, join(path, &[TOKEN_LEN])), length);
                    self.remember((*root, join(path, &[TOKEN_FULL])), next);
                }
            }
            BoxOp::PoolParts => {
                let (identity, start, length, claimed) = self.range_parts(&keys[0]);
                self.at_most(&claimed, length.clone());
                put(writes, &[0, TOKEN_ID], identity.clone());
                put(writes, &[0, TOKEN_START], start.clone());
                put(writes, &[0, TOKEN_LEN], claimed.clone());
                put(writes, &[0, TOKEN_FULL], claimed.clone());
                put(writes, &[1, TOKEN_ID], identity);
                let rest_start = self.bind(Self::sum(start, claimed.clone()));
                put(writes, &[1, TOKEN_START], rest_start);
                let rest = self.bind(Self::difference(length, claimed));
                put(writes, &[1, TOKEN_LEN], rest);
                put(writes, &[1, TOKEN_FULL], Math::Literal(0));
            }
            BoxOp::ChunksNew => {
                for step in [CHUNK_COUNT, CHUNK_ADDRESS, CHUNK_ID, CHUNK_SLOTS, CHUNK_CAP, CHUNK_CLAIMED, CHUNK_USED, CHUNK_BOUND] { put(writes, &[step], Math::Literal(0)); }
                for step in [CHUNK_ADDRESS, CHUNK_ID, CHUNK_SLOTS, CHUNK_CAP, CHUNK_USED] { put(writes, &[step + BELOW], Math::Literal(0)); }
            }
            BoxOp::ChunksEnd => {
                let count = self.token_part(&keys[0], CHUNK_COUNT);
                self.body("the chunks must all have been taken off when they end: every allocation the arena made is released once", equal(count, Math::Literal(0)))?;
            }
            BoxOp::ChunkPush => self.chunk_push(args, &keys)?,
            BoxOp::ChunkClaim => {
                // As a pool's claim (above), of the newest chunk's slots.
                let (pointer, index) = self.pointer_cell(&args[1])?;
                self.effects(&args[2])?;
                let chunks = &keys[0];
                let (count, slots, cap, claimed) = (self.token_part(chunks, CHUNK_COUNT), self.token_part(chunks, CHUNK_SLOTS), self.token_part(chunks, CHUNK_CAP), self.token_part(chunks, CHUNK_CLAIMED));
                self.body("the arena must have a chunk", Prop::Compare(">", count, Math::Literal(0)))?;
                self.body("the raw pointer must designate the newest chunk's slots", equal(pointer, slots))?;
                self.body("the raw pointer must designate the newest chunk's next unclaimed slot", equal(index, claimed.clone()))?;
                self.body("the newest chunk must have an unclaimed slot", Prop::Compare("<", claimed.clone(), cap))?;
                if let Some((root, path)) = chunks {
                    let next = self.bind(Self::sum(claimed, Math::Literal(1)));
                    self.remember((*root, join(path, &[CHUNK_CLAIMED])), next);
                }
            }
            BoxOp::ChunkHeader => {
                let (_, identity) = self.pointer_parts(&args[1])?;
                let index = match self.raw_index(&args[1]) { Some(index) => index, None => self.fresh(Ty::U64) };
                let chunks = &keys[0];
                let (count, id) = (self.token_part(chunks, CHUNK_COUNT), self.token_part(chunks, CHUNK_ID));
                self.body("the arena must have a chunk", Prop::Compare(">", count.clone(), Math::Literal(0)))?;
                self.body("the raw pointer must designate the newest chunk's header", all(vec![equal(identity, id), equal(index, Math::Literal(0))]))?;
                for (path, value) in self.header_parts(chunks, &count) { put(writes, &path, value); }
            }
            BoxOp::ChunkPop => self.chunk_pop(&keys[0], &mut |at: &[u32], value: Math| put(writes, at, value))?,
            _ => unreachable!("a token operation"),
        }
        Ok(None)
    }
    /// A part of the chunks at `key`: `step` of the newest chunk, or of the one below it.
    fn chunk(&mut self, key: &Option<Key>, step: u32) -> Math { self.token_part(key, step) }
    /// What the newest chunk's header holds, by its path in the header: the previous header
    /// (null for the oldest chunk, else the chunk below's, at a nonzero address), the slots,
    /// their count and how many it says are in use. Kept so by `chunk_push` (its goals) and by
    /// nothing changing a header while it is in the chunks.
    fn header_parts(&mut self, chunks: &Option<Key>, count: &Math) -> Vec<(Vec<u32>, Math)> {
        let (below_address, below_id) = (self.chunk(chunks, CHUNK_ADDRESS + BELOW), self.chunk(chunks, CHUNK_ID + BELOW));
        let (slots, cap, used) = (self.chunk(chunks, CHUNK_SLOTS), self.chunk(chunks, CHUNK_CAP), self.chunk(chunks, CHUNK_USED));
        let (address, id) = (self.fresh(Ty::U64), self.fresh(Ty::U64));
        let older = Prop::Compare(">", count.clone(), Math::Literal(1));
        self.hypotheses.push(implies(&older, all(vec![equal(address.clone(), below_address), Prop::Compare(">", address.clone(), Math::Literal(0)), equal(id.clone(), below_id)])));
        self.hypotheses.push(implies(&not(&older), equal(address.clone(), Math::Literal(0))));
        vec![(vec![0, BOX_ADDRESS], address), (vec![0, BOX_ID], id), (vec![0, RAW_INDEX], Math::Literal(0)),
            (vec![1, BOX_ID], slots), (vec![1, RAW_INDEX], Math::Literal(0)), (vec![2], cap), (vec![3], used)]
    }
    /// `chunk_push(&chunks, raw, whole, before, cell, after, slots, pool)`: the header is cell 0
    /// of a one-cell allocation and full; its value names the chunk that was newest (or is null
    /// when there was none), the slots' allocation and their count; the slots are a pool over
    /// the whole of their allocation, at least one; and the chunk that was newest has as many
    /// slots claimed as its header says are in use. The new chunk becomes the newest, and the
    /// old newest the one below it.
    fn chunk_push(&mut self, args: &[Expr], keys: &[Option<Key>]) -> Result<()> {
        let (address, pointer) = self.pointer_parts(&args[1])?;
        let index = match self.raw_index(&args[1]) { Some(index) => index, None => self.fresh(Ty::U64) };
        let [chunks, _, whole, before, cell, after, slots, pool] = keys else { unreachable!("eight operands") };
        let header = self.token_part(whole, TOKEN_ID);
        // One goal for the whole of it: each part alone would repeat what the function knows.
        let mut goals = Vec::new();
        goals.push(all(vec![equal(pointer, header.clone()), equal(index, Math::Literal(0)), Prop::Compare(">", address.clone(), Math::Literal(0))]));
        let capacity = self.token_part(whole, TOKEN_CAP);
        goals.push(equal(capacity, Math::Literal(1)));
        for (range, start) in [(before, 0), (after, 1)] {
            let (of, from, length, _) = self.range_parts(range);
            goals.push(all(vec![equal(of, header.clone()), equal(from, Math::Literal(start)), equal(length, Math::Literal(0))]));
        }
        let (of, from, full) = (self.token_part(cell, TOKEN_ID), self.token_part(cell, TOKEN_START), self.token_part(cell, TOKEN_FULL));
        goals.push(all(vec![equal(of, header.clone()), equal(from, Math::Literal(0)), equal(full, Math::Literal(1))]));
        let (cells, slot_cap) = (self.token_part(slots, TOKEN_ID), self.token_part(slots, TOKEN_CAP));
        let (of, from, length, claimed) = self.range_parts(pool);
        goals.push(all(vec![equal(of.clone(), cells), equal(from, Math::Literal(0)), equal(length.clone(), slot_cap), Prop::Compare(">", length.clone(), Math::Literal(0))]));
        self.at_most(&claimed, length.clone());
        let value = |this: &mut Self, at: &[u32]| match cell { Some((root, path)) => this.leaf((*root, join(&join(path, &[TOKEN_VALUE]), at)), Ty::U64), None => this.fresh(Ty::U64) };
        let (named_slots, named_index, named_count, named_used) = (value(self, &[1, BOX_ID]), value(self, &[1, RAW_INDEX]), value(self, &[2]), value(self, &[3]));
        goals.push(all(vec![equal(named_slots, of.clone()), equal(named_index, Math::Literal(0)), equal(named_count, length.clone())]));
        let (count, newest_address, newest_id, newest_cap, newest_claimed) = (self.chunk(chunks, CHUNK_COUNT), self.chunk(chunks, CHUNK_ADDRESS), self.chunk(chunks, CHUNK_ID), self.chunk(chunks, CHUNK_CAP), self.chunk(chunks, CHUNK_CLAIMED));
        let (newest_slots, newest_used) = (self.chunk(chunks, CHUNK_SLOTS), self.chunk(chunks, CHUNK_USED));
        let (back_address, back_id, back_index) = (value(self, &[0, BOX_ADDRESS]), value(self, &[0, BOX_ID]), value(self, &[0, RAW_INDEX]));
        let empty = equal(count.clone(), Math::Literal(0));
        goals.push(all(vec![implies(&empty, equal(back_address.clone(), Math::Literal(0))),
                implies(&not(&empty), all(vec![equal(back_address, newest_address.clone()), equal(back_id, newest_id.clone()), equal(back_index, Math::Literal(0))]))]));
        goals.push(implies(&not(&empty), equal(newest_claimed, newest_used.clone())));
        self.body("the chunk added must be a one-cell header at its allocation's first cell, full, naming the newest chunk's header (or null when there is none), the slots and their count; the slots a pool over their whole allocation; and the newest chunk must have as many slots claimed as its header says are in use", all(goals))?;
        // The chunk that was newest is now below: the bound is the larger of its count in use
        // and the bound below it (0 when there was no chunk).
        let (bound, raised) = (self.chunk(chunks, CHUNK_BOUND), self.fresh(Ty::U64));
        self.hypotheses.push(implies(&empty, equal(raised.clone(), Math::Literal(0))));
        self.hypotheses.push(implies(&not(&empty), all(vec![Prop::Compare("≥", raised.clone(), bound.clone()), Prop::Compare("≥", raised.clone(), newest_used.clone()),
            Prop::Binary("∨", Box::new(equal(raised.clone(), bound)), Box::new(equal(raised.clone(), newest_used.clone())))])));
        if let Some((root, path)) = chunks {
            self.remember((*root, join(path, &[CHUNK_BOUND])), raised);
            let grown = self.bind(Self::sum(count, Math::Literal(1)));
            let at = |step: u32| (*root, join(path, &[step]));
            for (step, value) in [(CHUNK_ADDRESS, newest_address), (CHUNK_ID, newest_id), (CHUNK_SLOTS, newest_slots), (CHUNK_CAP, newest_cap), (CHUNK_USED, newest_used)] { self.remember(at(step + BELOW), value); }
            self.remember(at(CHUNK_COUNT), grown);
            for (step, value) in [(CHUNK_ADDRESS, address), (CHUNK_ID, header), (CHUNK_SLOTS, of), (CHUNK_CAP, length), (CHUNK_CLAIMED, claimed), (CHUNK_USED, named_used)] { self.remember(at(step), value); }
        }
        Ok(())
    }
    /// `chunk_pop(chunks)`: the newest chunk taken off, its tokens given with what its header
    /// holds, and the chunk below it the newest. Nothing is known of the chunk below that but
    /// what every chunk is: a header at a nonzero address and at least one slot.
    fn chunk_pop(&mut self, chunks: &Option<Key>, put: &mut dyn FnMut(&[u32], Math)) -> Result<()> {
        let count = self.chunk(chunks, CHUNK_COUNT);
        self.body("the arena must have a chunk to take off", Prop::Compare(">", count.clone(), Math::Literal(0)))?;
        let [id, slots, cap, claimed] = [CHUNK_ID, CHUNK_SLOTS, CHUNK_CAP, CHUNK_CLAIMED].map(|step| self.chunk(chunks, step));
        self.at_most(&claimed, cap.clone());
        let header = self.header_parts(chunks, &count);
        let rest = self.bind(Self::difference(count, Math::Literal(1)));
        let left = Prop::Compare(">", rest.clone(), Math::Literal(0));
        put(&[0, CHUNK_COUNT], rest.clone());
        // Still a bound for every chunk below the newest; the newest's count in use is within it.
        // What holds when a chunk is left, and when none is, is said once each: `omega` splits
        // on every implication.
        let bound = self.chunk(chunks, CHUNK_BOUND);
        put(&[0, CHUNK_BOUND], bound.clone());
        let (mut some, mut none) = (Vec::new(), Vec::new());
        some.push(Prop::Compare("≤", self.chunk(chunks, CHUNK_USED + BELOW), bound.clone()));
        for step in [CHUNK_ADDRESS, CHUNK_ID, CHUNK_SLOTS, CHUNK_CAP, CHUNK_CLAIMED, CHUNK_USED] {
            // The chunk below has as many slots claimed as its header says are in use.
            let below = self.chunk(chunks, if step == CHUNK_CLAIMED { CHUNK_USED + BELOW } else { step + BELOW });
            let value = self.fresh(Ty::U64);
            some.push(equal(value.clone(), below));
            none.push(equal(value.clone(), Math::Literal(0)));
            if matches!(step, CHUNK_ADDRESS | CHUNK_CAP) { some.push(Prop::Compare(">", value.clone(), Math::Literal(0))); }
            put(&[0, step], value);
        }
        self.hypotheses.push(implies(&left, all(some)));
        self.hypotheses.push(implies(&not(&left), all(none)));
        let deeper = Prop::Compare(">", rest, Math::Literal(1));
        let mut deepest = Vec::new();
        for step in [CHUNK_ADDRESS, CHUNK_ID, CHUNK_SLOTS, CHUNK_CAP, CHUNK_USED] {
            let value = self.fresh(Ty::U64);
            deepest.push(value.clone());
            put(&[0, step + BELOW], value);
        }
        // Its claimed slots, as many as its header says are in use, are among its slots.
        self.at_most(&deepest[4], deepest[3].clone());
        self.hypotheses.push(implies(&deeper, all(vec![Prop::Compare(">", deepest[0].clone(), Math::Literal(0)), Prop::Compare(">", deepest[3].clone(), Math::Literal(0)),
            Prop::Compare("≤", deepest[4].clone(), bound)])));
        put(&[1, TOKEN_ID], id.clone());
        put(&[1, TOKEN_CAP], Math::Literal(1));
        for (at, start, length, full) in [(2, 0, 0, 0), (3, 0, 1, 1), (4, 1, 0, 0)] {
            put(&[at, TOKEN_ID], id.clone());
            put(&[at, TOKEN_START], Math::Literal(start));
            put(&[at, TOKEN_LEN], Math::Literal(length));
            put(&[at, TOKEN_FULL], Math::Literal(full));
        }
        for (path, value) in header { put(&join(&[3, TOKEN_VALUE], &path), value); }
        put(&[5, TOKEN_ID], slots.clone());
        put(&[5, TOKEN_CAP], cap.clone());
        put(&[6, TOKEN_ID], slots);
        put(&[6, TOKEN_START], Math::Literal(0));
        put(&[6, TOKEN_LEN], cap);
        put(&[6, TOKEN_FULL], claimed);
        Ok(())
    }
    /// What an allocation made in a function that holds a token is: its capacity, and no cell
    /// holds a value. `memory.try_allocate` says it of its `Ok` arm.
    pub(super) fn new_allocation(&mut self, e: &Expr) -> Result<Outcome> {
        let Value::TryAlloc { allocator, capacity, .. } = &e.kind else { unreachable!("an allocation") };
        self.lend(allocator)?;
        let capacity = self.number(capacity)?;
        let mut out = Outcome::default();
        out.values.insert((Some(0), vec![TOKEN_CAP]), capacity);
        out.values.insert((Some(0), vec![TOKEN_FULL]), Math::Literal(0));
        Ok(out)
    }
}
