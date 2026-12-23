//! Semantic operators shared by logical and concrete bodies.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) enum Binary {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// Operations on I64, the two's-complement 64-bit integer. They are kept apart from `Binary`,
/// whose operands the proofs read as natural numbers: no proof reads an I64.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum Signed {
    Add, Sub, Mul, Div, Rem, Eq, Ne, Lt, Le, Gt, Ge,
    /// The I64 that has these 64 bits. Its operand is a U64.
    FromBits,
    /// The 64 bits of an I64, as a U64.
    Bits,
}

/// A bit operation on unsigned integers of one type (`& | ^ ~ << >>`). A shift by the type's
/// width or more traps; bits shifted out are lost, and a narrow type's `<<` and `~` keep only its
/// own bits. Proofs read the result as an unknown value of the type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum Bits {
    And,
    Or,
    Xor,
    Not,
    Shl,
    Shr,
    WrapAdd,
    WrapSub,
    WrapMul,
    MulHigh,
    /// How many zero bits lie below the lowest set bit of a U64 (64 for zero); cannot trap.
    TrailingZeros,
    /// How many bits of a U64 are set; cannot trap.
    CountOnes,
    Packed(Packed),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum LaneOp {
    Add,
    Sub,
    Mul,
    Eq,
    Gt,
    Swizzle,
    And,
    Or,
    Xor,
    Mask,
    EqMask,
    FloatAdd,
    FloatMul,
    FloatDiv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Packed {
    pub bits: u8,
    pub op: LaneOp,
    pub high: bool,
    pub both: bool,
}

impl Packed {
    pub fn floating(self) -> bool {
        matches!(self.op, LaneOp::FloatAdd | LaneOp::FloatMul | LaneOp::FloatDiv)
    }
}

impl Bits {
    pub(super) fn word_method(name: &str) -> Option<(Self, usize)> {
        let op = match name {
            "wrapping_add" => Self::WrapAdd,
            "wrapping_sub" => Self::WrapSub,
            "wrapping_mul" => Self::WrapMul,
            "mul_high" => Self::MulHigh,
            "trailing_zeros" => return Some((Self::TrailingZeros, 1)),
            "count_ones" => return Some((Self::CountOnes, 1)),
            "byte_bitmask" | "byte_eq_mask" => {
                let (op, arity) = if name == "byte_bitmask" { (LaneOp::Mask, 2) } else { (LaneOp::EqMask, 4) };
                return Some((
                    Self::Packed(Packed {
                        bits: 8,
                        op,
                        high: false,
                        both: false,
                    }),
                    arity,
                ));
            }
            _ => {
                let mut parts = name.strip_prefix("packed_")?.split('_');
                let op = match parts.next()? {
                    "fadd" => LaneOp::FloatAdd,
                    "fmul" => LaneOp::FloatMul,
                    "fdiv" => LaneOp::FloatDiv,
                    "add" => LaneOp::Add,
                    "sub" => LaneOp::Sub,
                    "mul" => LaneOp::Mul,
                    "eq" => LaneOp::Eq,
                    "gt" => LaneOp::Gt,
                    "swizzle" if name == "packed_swizzle_8_pair" => LaneOp::Swizzle,
                    "and" => LaneOp::And,
                    "or" => LaneOp::Or,
                    "xor" => LaneOp::Xor,
                    _ => return None,
                };
                let bits = match parts.next()? {
                    "8" => 8,
                    "16" => 16,
                    "32" => 32,
                    "64" => 64,
                    _ => return None,
                };
                let floating = matches!(op, LaneOp::FloatAdd | LaneOp::FloatMul | LaneOp::FloatDiv);
                let part = parts.next()?;
                let both = part == "pair";
                let high = match (part, floating) {
                    ("pair", false) if bits == 8 => false,
                    ("pair", true) if bits == 64 => false,
                    ("lo", false) => false,
                    ("hi", false) => true,
                    _ => return None,
                };
                if parts.next().is_some() {
                    return None;
                }
                return Some((Self::Packed(Packed { bits, op, high, both }), 4));
            }
        };
        Some((op, 2))
    }
}

/// An operation on F64 values (docs/wasm-f64.md): IEEE 754 binary64, rounded to nearest. None
/// traps but `ToI64`, which traps on NaN and on a value outside I64 (it truncates toward zero).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum Float {
    Add, Sub, Mul, Div, Neg, Eq, Ne, Lt, Le, Gt, Ge,
    /// The F64 with these 64 bits (a U64); a literal is one of these.
    FromBits,
    /// The 64 bits of an F64, as a U64.
    Bits,
    FromU64, FromI64, ToI64, Sqrt, Abs, Floor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum StorageOp { GetUnchecked, RefUnchecked,
    /// Proved in bounds and occupied: a `&mut` reference to the cell. The proof goes on as if
    /// the cell held any value at all, since the holder of the reference may store one.
    MutUnchecked,
    InitUnchecked, TakeUnchecked,
    /// Consume a direct owner after proving the original capacity and absence of live elements.
    ReleaseAllocation,
    /// Replace one proved full cell, returning its previous owner without changing occupancy.
    ReplaceUnchecked,
    /// Proved: cells `from..to` (index, then value) all hold values and `to <= capacity`; the
    /// run of them as `&[T]` (docs/design-slices.md).
    SliceUnchecked,
    /// Proved: cells `0..count` of the source (receiver) all hold values, those of the target
    /// (`value`) are all empty, and `count` fits both. The values move in order; the source's
    /// cells are left empty. `index` is the count (docs/allocation-ranges.md).
    MovePrefixUnchecked,
    /// Proved: the source's (receiver's) cells `0..count` hold values and the target's cells
    /// `at..at + count` are empty and within it. The values are copied, which only a Copy element
    /// allows; the source is unchanged. `index` is the count; `value` is `(target, at)` as an
    /// aggregate of the two, which no code evaluates as one.
    CopyIntoUnchecked,
    /// Proved: the receiver's cells `0..count` all hold values and `count` fits it; they are left
    /// empty, the rest unchanged. Only a Copy element allows it (nothing is lost). `index` is the
    /// count (docs/allocation-ranges.md).
    TakePrefixUnchecked,
    /// Proved: a direct array's initialized Copy cells in `from..to` become vacant.
    DiscardRangeUnchecked,
    /// Proved: the receiver's cells `0..count` are all empty and `count` fits it; afterwards each
    /// holds `value`, the rest unchanged. Only a Copy element allows it (one value, many cells).
    /// `index` is the count (docs/allocation-ranges.md).
    FillUnchecked,
    /// Proved: `count <= 8`, the receiver's cells `at..at + count` are empty and within it. They
    /// are written from the low `count` bytes of `word`, lowest first; the rest is unchanged. A
    /// `Allocation<U8>` only. `index` is `at`; `value` is `(word, count)` as an aggregate of the two,
    /// which no code evaluates as one (docs/allocation-ranges.md).
    InitWordUnchecked,
    /// Initialize a vacant range from a shared slice of the same numeric element type.
    InitSliceUnchecked,
    /// Proved: `count <= 8` and the receiver's cells `at..at + count` all hold values, within it.
    /// Their bytes as one U64, lowest first, the rest 0. A `Allocation<U8>` only; nothing changes.
    /// `index` is `at`; `value` is the count.
    ReadWordUnchecked }


/// Owning and raw pointer operations, and checked position identity.
/// Where the tokens that name a request to the scheduler begin (library/wasm-tasks.wy,
/// `SCHEDULER`): `memory.ask` adds it, and every other pause is kept out of the class.
pub(super) const SCHEDULER_TOKENS: u64 = 3458764513820540928;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum BoxOp { FreshPosition, AllocateOwned, BorrowOwned, BorrowOwnedMut, IntoInner, FromBox, FromAllocation, FromLoan, WrappingAdd, PointerAddress, Follow, FollowMut, FollowLoan, FollowLoanMut, Enclosing,
    /// Fallible growth of an owned allocation. Operands are the allocator loan, owner,
    /// old capacity, initialized length and new capacity. The record proof checks the
    /// whole prefix and the original extent before either outcome is available.
    TryGrow,
    /// A box given up as its address, and a box taken back from one: the trusted library's way
    /// to hand an owner through a word (a task's pause token). Unchecked: nothing ties the word
    /// to a live box but the code that passes it.
    IntoWord, FromWord,
    /// `memory.try_box_with(&allocator, work)`: allocates, and only then runs `work` (the second
    /// operand, a call) and stores what it makes in the new box, so a `!Move` value is made
    /// in its box (OWNERSHIP-DESIGN §8, case 3). `Result<Box<T>, ()>`.
    AllocateWith,
    /// `memory.address(&value)`: the address of what a reference points at, as a word, for a
    /// `!Move` value linked by address (library/wasm-scheduler.wy). Unchecked, as `IntoWord`
    /// is: nothing ties the word to the value but the code that keeps it.
    AddressOf,
    /// A box given up as a pause token naming a request to the scheduler (`memory.ask`):
    /// its address plus `SCHEDULER_TOKENS`.
    AskToken,
    /// Any other pause's token (a U64, no box): kept out of the scheduler's class by
    /// losing bit 60 when bits 60 and 61 are set and 62 and 63 clear; then kept out of the
    /// waiters' entries (slots 2^50 to 2^51, alone or after ALSO) by losing bit 58 when it is
    /// set and bits 63, 62, 60 and 59 are clear. Only `memory.pause_forwarded` pauses with a
    /// waiter's entry (library/wasm-scheduler.wy), which names an address.
    PauseToken,
    /// Permission tokens (OWNERSHIP-DESIGN §5, docs/pointer-memory.md). Each is allowed only in
    /// a function with a scalar contract, whose proof shows its `requires`; tokens are erased, so
    /// code evaluates only the run-time operands. The `id` is the tokens' element layout.
    /// `into_parts(owner)`: `(*mut T, AllocationToken<T>, PointsToRange<T>)`, owner mode left.
    IntoParts,
    /// `from_parts(raw, whole, range)`: the `Allocation<T>` again; `range` covers every cell.
    FromParts,
    /// `release(raw, whole, range, capacity)`: the storage freed; every cell is empty.
    Release,
    /// `split(range, at)`: the cells before `at` and from it, as two ranges.
    Split,
    /// `join(left, right)`: two adjacent ranges of one allocation, as one.
    Join,
    /// `cell(range, at)`: the range before cell `at`, that cell's `PointsTo<T>`, the range after.
    Cell,
    /// `unsplit(before, cell, after)`: what `cell` split, as one range.
    Unsplit,
    /// `init(pointer, &mut cell, value)`: an empty cell is given its value.
    TokenInit,
    /// `take(pointer, &mut cell)`: a full cell's value, moved out; the cell is empty.
    TokenTake,
    /// `borrow(pointer, &cell)` and `borrow_mut(pointer, &mut cell)`: the full cell, lent for
    /// as long as the token is.
    TokenBorrow, TokenBorrowMut,
    /// `borrow_slice(pointer, &range, length)` and `borrow_slice_mut(pointer, &mut range,
    /// length)`: every cell of a full range, lent as a slice for as long as the range is.
    TokenSlice, TokenSliceMut,
    /// `pool(range)`: a `GhostPool<T>` of the range's cells, every one empty and unclaimed.
    PoolNew,
    /// `pool_add(&pool, range)`: an empty range just after the pool's cells joins them.
    PoolAdd,
    /// `claim(&pool, pointer, value)`: the next unclaimed cell is given `value` and lent `&mut`
    /// for as long as the pool is; its token stays in the pool, parked and full.
    PoolClaim,
    /// `pool_parts(pool)`: the claimed cells, every one full, and the unclaimed ones, empty.
    PoolParts,
    /// An arena's chunks (OWNERSHIP-DESIGN §7; check/calls/memory.rs `chunk_call`): `chunks()`
    /// makes none, `chunk_push(&chunks, ..)` adds a newest chunk through a shared reference,
    /// `chunk_header(&chunks, raw)` lends the newest header, `chunk_claim(&chunks, pointer,
    /// value)` claims the newest chunk's next slot as `claim` does, `chunk_pop(chunks)` takes the
    /// newest chunk off, and `chunks_end(chunks)` ends them when there are none. The `id` is the
    /// header's element layout, and the slots' for `chunk_claim`.
    ChunksNew, ChunkPush, ChunkHeader, ChunkClaim, ChunkPop, ChunksEnd,
    /// `memory.cell_get(cell)` and `memory.cell_set(cell, value)`: the one value of a `Cell<T>`
    /// (`import interior`), copied out of or into it through a shared reference. Only that
    /// type's own file names them (check/calls/memory.rs); the `id` is its element layout.
    CellGet, CellSet,
    /// `memory.cell_replace(cell, value)`: `value` is put in the cell and the one it held moved
    /// out, so an owner in a cell is neither copied nor lost. Otherwise as `cell_get`.
    CellReplace,
    /// `memory.counted_share(&held)` and `memory.counted_end(held)`: the handles of an `Rc<T>`
    /// (library/wasm-counted.wy), each a `Box<Counted<T>>` of one allocation. The first adds one
    /// to the count and gives another handle. The second takes one off and gives the box to the
    /// last handle, `Err(())` to any other. Nothing else changes the count or makes a second
    /// handle, so the count is the number of handles. Only that type's own file names them
    /// (check/calls/memory.rs); the `id` is the record's element layout.
    CountedShare, CountedEnd,
    /// `memory.ghost_mut(cell)`: a `GhostCell<G, T>`'s value (`import ghost`) lent `&mut` through
    /// a shared reference to the cell, whose one field is at offset 0: the same address. Only
    /// that type's own file names it (check/calls/memory.rs); the `id` is its element layout.
    GhostMut }
impl BoxOp {
    pub fn proved(self) -> bool { matches!(self, Self::Follow | Self::FollowMut | Self::FollowLoan | Self::FollowLoanMut | Self::Enclosing) || self.token() }
    /// An operation on permission tokens.
    pub fn token(self) -> bool { matches!(self, Self::IntoParts | Self::FromParts | Self::Release | Self::Split | Self::Join | Self::Cell | Self::Unsplit
        | Self::TokenInit | Self::TokenTake | Self::TokenBorrow | Self::TokenBorrowMut | Self::TokenSlice | Self::TokenSliceMut
        | Self::PoolNew | Self::PoolAdd | Self::PoolClaim | Self::PoolParts
        | Self::ChunksNew | Self::ChunkPush | Self::ChunkHeader | Self::ChunkClaim | Self::ChunkPop | Self::ChunksEnd) }
}
