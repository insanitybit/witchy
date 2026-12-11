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
                let value = if tracked(args[2].ty) { Some(self.number(&args[2])?) } else { self.effects(&args[2])?; None };
                if let Some((root, path)) = &keys[1] {
                    self.forget(*root, &join(path, &[TOKEN_VALUE]));
                    self.remember((*root, join(path, &[TOKEN_FULL])), Math::Literal(1));
                    if let Some(value) = value { self.remember((*root, join(path, &[TOKEN_VALUE])), value); }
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
            _ => unreachable!("a token operation"),
        }
        Ok(None)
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
