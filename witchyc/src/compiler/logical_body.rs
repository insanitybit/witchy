//! Primary semantic typed body: logical bindings and nominal types, never physical slots.
use super::{scalar::Scalar, logical_place::Place};
use std::collections::BTreeSet;
pub(super) use super::operations::{Binary, Bits, Float, Signed, StorageOp};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[derive(witchy_library_image::Image)]
pub(super) enum PointerKind {
    Const,
    Mut,
}

/// A permission token's kind (OWNERSHIP-DESIGN §5, docs/pointer-memory.md, "Permission tokens"). A token is
/// linear and ghost: moved, never copied or dropped, and erased before code generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[derive(witchy_library_image::Image)]
pub(super) enum Ghost {
    /// `PointsTo<T>`: one cell of an allocation in token mode.
    PointsTo,
    /// `PointsToRange<T>`: a run of contiguous cells of one allocation.
    Range,
    /// `AllocationToken<T>`: the allocation as a whole, which only `from_parts` and
    /// `release` consume.
    Allocation,
    /// `GhostPool<T>`: cells' tokens kept for claiming through a shared reference.
    Pool,
    /// `GhostChunks<H>`: an arena's chunks (OWNERSHIP-DESIGN §7), newest first, each a header
    /// cell of type `H` and a pool of slots, kept for claiming through a shared reference.
    Chunks,
}
impl Ghost {
    pub fn name(self) -> &'static str {
        match self { Self::PointsTo => "PointsTo", Self::Range => "PointsToRange", Self::Allocation => "AllocationToken", Self::Pool => "GhostPool", Self::Chunks => "GhostChunks" }
    }
    pub fn named(name: &str) -> Option<Self> {
        Some(match name { "PointsTo" => Self::PointsTo, "PointsToRange" => Self::Range, "AllocationToken" => Self::Allocation, "GhostPool" => Self::Pool, "GhostChunks" => Self::Chunks, _ => return None })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[derive(witchy_library_image::Image)]
pub(super) enum Ty {
    Unit,
    /// A kinded scalar argument. Its table index is never a run-time value.
    Const(u32),
    Param { owner: FunctionId, index: u32 },
    Unsigned(Scalar),
    /// Two's-complement 64-bit integer.
    I64,
    /// IEEE 754 binary64 (docs/wasm-f64.md).
    F64,
    Bool,
    Console,
    Input,
    Allocator,
    /// `Dir<Read>`, `File<Write>` and the rest: a handle the host issued (host.rs).
    Host(super::host::Host),
    Allocation(u32),
    OwnedBox(u32),
    Pointer(PointerKind, u32),
    Aggregate(u32),
    Sum(u32),
    /// `[T]`: a run of initialized elements, only ever behind a reference (`&[T]`); the
    /// number indexes the slice types (semantic_types `slices`).
    Slice(u32),
    Borrow { mutable: bool, pointee: Pointee },
    /// A permission token for cells of element layout `u32` (`Ghost`). No bytes at run time.
    Token(Ghost, u32),
}
impl Ty {
    pub const U64: Self = Self::Unsigned(Scalar::U64);

    pub fn is_count(self) -> bool {
        matches!(self, Self::Unsigned(s) if s == Scalar::U64 || s.is_size())
    }
}

/// Which authority a synthetic entry binding requests. Target drivers encode it
/// when invoking their own launch runtimes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum EntryGrant {
    Default,
    TestDirectory(u64),
    FixedSlot { ordinal: u64, kind: super::host::SlotKind },
}

#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) struct Expr {
    pub ty: Ty,
    pub kind: Value,
}

/// Operations on workers available only to the checked library wrappers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum WorkerOp {
    Supported,
    Open,
    Close,
    Stat,
    Cancel,
    Cancelled,
    Ready,
    Token,
    /// One synchronous call outside the current logical task, on its physical stack.
    Inline,
    /// Private zero-cost witnesses checked after specialization.
    Movable,
    Transfer,
    /// Synchronize a bounded channel or observe its notification epoch.
    Gate,
    GateNew,
    /// Bind a new, privately owned task stack to a worker team.
    Attach,
    /// A single-worker platform's private wait-list implementation.
    WasmPark,
    /// Nonzero only in a package test launched with an order seed.
    TestOrder,
    /// Enter a structured child group on its owning scheduler.
    Coordinated,
    /// Bind or read the team of this task (never inherited by raw tasks).
    Team,
}

/// A standalone thread borrows the allocator. A pooled job names a
/// library-owned team and its extra externally retained storage in bytes.
#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum WorkerTarget {
    Dedicated(Box<Expr>),
    Pool(Box<[Expr; 2]>),
}

impl WorkerTarget {
    pub fn operands(&self) -> &[Expr] {
        match self {
            Self::Dedicated(grant) => std::slice::from_ref(grant),
            Self::Pool(args) => args.as_slice(),
        }
    }
}

/// Operations valid only in a constant initializer, removed before lowering.
#[derive(Clone, Debug, witchy_library_image::Image)]
pub(super) enum StaticOp {
    Freeze,
    Error {
        message: Option<String>,
        #[image_location] start: usize,
        #[image_location] end: usize,
    },
}

/// A relocation of a frozen address. Only an owner points at the backing
/// allocation of a collection. A shared reference or slice can point elsewhere.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, witchy_library_image::Image)]
pub(super) struct FrozenLink {
    pub offset: u64,
    pub width: u64,
    pub target: std::sync::Arc<Frozen>,
    pub owner: bool,
}

/// Target-encoded elements. Length counts elements. Addresses are zero
/// until the backend fills in the links.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, witchy_library_image::Image)]
pub(super) struct Frozen {
    pub bytes: Vec<u8>,
    pub length: u64,
    /// The original extent. An empty range may start in the unused tail
    /// of an allocation, even though that tail has no published bytes.
    pub capacity: u64,
    pub name: String,
    pub links: Vec<FrozenLink>,
    /// Empty for dense data. Otherwise one bit for each uninitialized
    /// element, low bit first. Zero bytes alone cannot distinguish a hole.
    pub vacant: Vec<u8>,
    /// Bytes and links met by following every link, an object reached twice counted twice. The
    /// evaluator bounds it, so whatever walks or compares objects is bounded too.
    pub reach: u64,
}

/// The index of a normalized linear constant or a concrete array
/// length. Only the latter can occur in an emitted body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, witchy_library_image::Image)]
pub(super) enum Extent { Fixed(u32), Open(u32) }

impl Extent {
    pub(super) fn contains(self, index: u64) -> bool {
        matches!(self, Self::Fixed(n) if index < u64::from(n))
    }

    pub(super) fn fixed(self) -> u32 {
        match self { Self::Fixed(n) => n, Self::Open(_) => unreachable!("array length before specialization") }
    }
}

#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum Value {
    /// An implicit operand of a host call. Source expressions cannot construct one.
    HostArgument(super::host::ImplicitArgument),
    /// Immutable UTF-8 bytes stored for the lifetime of the executable.
    StaticStr(std::sync::Arc<str>),
    Frozen(std::sync::Arc<Frozen>),
    Compile(StaticOp, Box<Expr>),
    Unit,
    U64(u64),
    Bool(bool),
    ReadPlace(Place),
    EntryConsole,
    EntryInput,
    EntryAllocator,
    /// One of `main`'s host capabilities: a directory with one right, the clock, randomness;
    /// with the number its family's authorizer is given (`Host::code`, or `host::secret_slot`).
    EntryHost(super::host::Host, EntryGrant),
    TryAlloc { allocator: Box<Expr>, capacity: Box<Expr>, type_id: u32 },
    /// A zero-capacity `Allocation<T>`: an aligned sentinel with a fresh proof identity.
    /// It takes no allocator, touches no heap and cannot fail.
    EmptyAlloc { type_id: u32 },
    /// Read the incarnation-bearing token as inert data, under a shared loan.
    Storage { op: StorageOp, receiver: Box<Expr>, index: Box<Expr>, value: Option<Box<Expr>>, buffer: u32 },
    Move { slot: u32, place: Place },
    /// Return sole owner field while consuming entire wrapper's logical availability.
    Extract { wrapper: u32, place: Place },
    Discard(Box<Expr>),
    Address(Place),
    /// A temporary that is borrowed: the value is stored in its own local and the result is that local's address.
    Stored(Place, Box<Expr>),
    Aggregate(Vec<Expr>),
    Sum { arm: u8, payload: Box<Expr> },
    Repeat(Box<Expr>, Extent),
    /// A value of one anonymous sum as a value of a wider one: for each tag of the source, its tag in the result.
    Retag(Box<Expr>, Vec<u8>),
    Project(Box<Expr>, u32),
    Index(Box<Expr>, Box<Expr>, Extent, u32),
    /// `a.slice()`: the whole fixed array at the place, of this many elements, as `&[T]`.
    SliceOf(Place, Extent),
    /// `*e` of a reference that is no plain local (`*view.item`, `*v.cell(0)`), or a field
    /// reached through one (`view.item.size`): a copy of it, read where the expression is
    /// written. The fields lead from what `e` points at to what is read.
    Deref(Box<Expr>, Vec<u32>),
    /// A `&` to a part of what a shared reference points at, by the fields that lead to it: the
    /// address `Deref` reads from. Nothing is read.
    Part(Box<Expr>, Vec<u32>),
    /// The slice of a whole fixed array that a reference points at, of this many elements
    /// (`view.cells.slice()` of a `cells: &[T; N]`): `SliceOf` where no name holds the reference.
    SliceWhole(Box<Expr>, Extent),
    /// `s.len()`: how many elements a slice has.
    SliceLen(Box<Expr>),
    /// A reference to element `i`, reached as `Reach` says.
    SliceAt(Box<Expr>, Box<Expr>, Reach),
    /// `s[i]`: a copy of element `i`; past the end traps, unless `None`: the index is a counter
    /// of `for i in a..s.len()`, below the length read once (iteration.rs `COUNTED`).
    /// Checked sites have ordinals local to this checked definition, preserved by specialization.
    SliceIndex(Box<Expr>, Box<Expr>, Option<u32>),
    /// `s.part(from, to)`: elements `from..to`; `from > to` or `to > len` traps.
    /// Read eight bytes from an initialized byte slice, in little-endian order.
    SliceReadLe64(Box<Expr>, Box<Expr>, u32),
    /// Text also requires UTF-8 boundary checks, so it has no optional range site.
    SlicePart(Box<Expr>, Box<Expr>, Box<Expr>, Option<u32>),
    /// `s.part_proved(from, to)`: as `SlicePart`, but where the function's proof over numbers
    /// shows `from <= to <= s.len()`
    /// no range test is emitted and nothing traps. On text an end inside a scalar gives the
    /// empty text at `from`, never a trap. Without the proof it keeps `SlicePart`'s range test.
    SliceWithin(Box<Expr>, Box<Expr>, Box<Expr>, u32),
    /// `target.copy_from(source)`: every element of the shared slice written over the unique
    /// slice's, in order; lengths that differ trap. Elements are one plain scalar each.
    SliceCopy(Box<Expr>, Box<Expr>),
    Widen(Box<Expr>),
    ProofUtf8(Box<Expr>),
    /// An operation on I64 values: one operand for the two conversions, two for the rest.
    Signed(Signed, Vec<Expr>),
    /// An operation on F64 values: one operand for the conversions and functions, two for the rest.
    Float(Float, Vec<Expr>),
    Bits(u32, Bits, Vec<Expr>),
    BoxOp(super::operations::BoxOp, u32, Vec<Expr>),
    Not(Box<Expr>),
    Binary(u32, Binary, Box<Expr>, Box<Expr>),
    Call(InstanceCall),
    Print(Place, Box<Expr>, bool),
    /// The next byte of input, or 256 when it has ended. The place is the `Console<Read>`.
    Read(Place, bool),
    /// A host operation: the handle read from the place or given as the first operand, then
    /// one number. The handle's type says which operations are possible (host.rs).
    Host(super::host::HostOp, Option<Place>, Vec<Expr>),
    /// `memory.exchange(&mut a, &mut b)`: the two places exchange their values; both stay initialized.
    // Keep infrequent two-place operations from sizing every logical value.
    Exchange(Place, Box<Place>),
    /// Tasks (library/wasm-tasks.wy, docs/design-async.md). `TaskSpawn` makes a block of memory
    /// holding a closure, its argument, a save area and a stack, from the call that will start it:
    /// `entry` is that call, `work.call(input)`, whose arguments are evaluated and kept, not run.
    /// The result is `Result<Task, A>`, the argument handed back when there is no memory.
    TaskSpawn { allocator: Box<Expr>, bytes: Box<Expr>, entry: Box<Expr> },
    /// Run a task (`&mut Task`) until it finishes, `Ok(())`, or pauses, `Err(token)`.
    TaskStep(Box<Expr>, Box<Expr>),
    TaskStatus(Box<Expr>),
    TaskWord,
    /// Whether code is running inside a task (`memory.in_task()`).
    InTask,
    /// Give back a finished task's memory; one that has not finished traps.
    TaskFinish(Box<Expr>),
    /// End this step of the running task, waiting for `token`.
    Pause(Box<Expr>),
    /// Threads (library/wasm-thread.wy). `ThreadSpawn` starts an OS thread that runs `entry`,
    /// a call `work.call_once(input)` whose argument is evaluated here and moved to the thread.
    /// `Result<RawThread, A>`: the argument handed back when no thread starts (always, on Wasm).
    ThreadSpawn { target: WorkerTarget, entry: Box<Expr> },
    /// Wait for a thread (`RawThread`, moved) and take what its work gave back, of this
    /// expression's type. Unchecked: nothing ties the type to the thread's work but the code
    /// that passes the handle (library/wasm-thread.wy keeps them together in `Thread<R>`).
    ThreadJoin(Box<Expr>),
    Worker(WorkerOp, Vec<Expr>),
    /// A call of a C function a package declares `trusted extern fn` (docs/c-bindings.md): its
    /// symbol, then its arguments. A slice passes as its address and length, a `Dir` as its
    /// handle, a scalar as itself; the result is a scalar or nothing. Native only.
    Foreign(std::sync::Arc<str>, Vec<Expr>),
}

/// Authored loop invariants, resolved for whichever proof model checks the function.
#[derive(Clone, Debug, Default)]
#[derive(witchy_library_image::Image)]
pub(super) struct Invariants {
    pub memory: Vec<super::memory_contract::Predicate>,
    pub record: Vec<super::record_contract::Predicate>,
    /// Clauses over the scalar locals in scope, by local id.
    pub scalar: Vec<super::contract::Prop>,
    /// Where the loop is written (its condition, or a `for`'s range): for a refusal's place only.
    #[image_location]
    pub at: Option<(usize, usize)>,
}
#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum Stmt {
    Set(u32, Expr),
    StorePlace(u32, Place, Option<Binary>, Expr),
    Eval(Expr),
    /// The value, the locals that end here, and where the `return` is written (its value's
    /// place; `None` for one the checker wrote or a bare `return`): for a refusal's place only.
    Return(Expr, Vec<u32>, #[image_location] Option<(usize, usize)>),
    Expire(Vec<u32>),
    Replace(u32, Place, Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>, Invariants),
    Match { value: Expr, arms: Vec<Arm> },
    /// Leave, or restart, the innermost loop. Never inside a function with a contract.
    Break,
    Continue,
    /// Stop the run with a trap. A supported proof model must exclude this path.
    /// Where it was written and what wrote it, for a refusal of that proof (`ast::Site`).
    Trap(crate::ast::Site),
}

/// A proof covers this effect only when every explicit trap in the typed body
/// contributed its own path-to-False obligation. An unvisited site fails closed.
pub(super) fn traps_covered(body: &[Stmt], sites: &BTreeSet<usize>) -> bool {
    body.iter().all(|stmt| match stmt {
        Stmt::Trap(_) => sites.contains(&(stmt as *const Stmt as usize)),
        Stmt::If(_, yes, no) => traps_covered(yes, sites) && traps_covered(no, sites),
        Stmt::While(_, body, _) => traps_covered(body, sites),
        Stmt::Match { arms, .. } => arms.iter().all(|arm| traps_covered(&arm.body, sites)),
        Stmt::Set(..) | Stmt::StorePlace(..) | Stmt::Eval(_) | Stmt::Return(..)
        | Stmt::Expire(_) | Stmt::Replace(..) | Stmt::Break | Stmt::Continue => true,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct FunctionId(pub u32);

impl crate::image::Image for FunctionId {
    fn encode(&self, out: &mut crate::image::Writer) {
        let shift = out.shift;
        if shift.first != 0 && (shift.first-1..shift.first+shift.extra).contains(&self.0) { out.invalid = true; }
        let n = if (shift.first + shift.extra..shift.limit + shift.extra).contains(&self.0) {
            self.0 - shift.extra
        } else { self.0 };
        n.encode(out);
    }
    fn decode(input: &mut crate::image::Reader<'_>) -> Option<Self> {
        let id = u32::decode(input)?;
        let shift = input.shift;
        // The placeholder main is never a library dependency.
        if id.checked_add(1) == Some(shift.first) { return None; }
        let id = if (shift.first..shift.limit).contains(&id) { id.checked_add(shift.extra)? } else { id };
        Some(Self(id))
    }
}
#[derive(Clone)]
#[derive(witchy_library_image::Image)]
pub(super) struct InstanceCall {
    pub definition: FunctionId,
    pub instance: Option<u32>,
    pub contract_site: Option<u32>,
    pub substitutions: Vec<Ty>,
    pub args: Vec<Expr>,
    pub result: Ty,
    /// True if any argument borrows storage owned by the caller's own stack frame
    /// (rather than an external borrow/view parameter). Used by `tailrec` checking.
    pub borrows_frame: bool,
    /// Where the call is written: for a refusal's line only (instances.rs).
    #[image_location]
    pub at: (u32, u32),
}
/// Without `at`: two calls that are one call written twice show alike.
impl std::fmt::Debug for InstanceCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceCall").field("definition", &self.definition).field("instance", &self.instance).field("contract_site", &self.contract_site)
            .field("substitutions", &self.substitutions).field("args", &self.args).field("result", &self.result).finish()
    }
}
#[derive(Clone, Copy, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) struct LogicalLocal {
    pub id: u32,
    pub ty: Ty,
    pub mutable: bool,
    #[image_location]
    pub span: Option<(usize, usize)>,
}
#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) struct Arm { pub payload: Ty, pub binding: Option<u32>, pub body: Vec<Stmt> }
#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum ScalarPremise {
    Between(Ty, u64, u64),
    Compare(&'static str, Ty, Ty),
}
/// Lexical storage allocated in one arm of a pure scalar test.
/// Recorded in postorder so a discarded arm skips its nested tests.
#[derive(Clone, Debug, witchy_library_image::Image)]
pub(super) struct LayoutArm {
    pub test: Expr,
    pub taken: bool,
    pub impossible: bool,
    pub locals: std::ops::Range<usize>,
    pub limits: std::ops::Range<usize>,
    pub nested_from: usize,
}
#[derive(Clone, Debug, witchy_library_image::Image)]
pub(super) struct Function {
    pub const_fn: bool,
    pub derived: bool,
    pub definition: FunctionId,
    pub type_parameters: Vec<TypeParameter>,
    /// Equations in this definition's scope, including projections used
    /// only by a method body. None on ordinary monomorphic functions.
    pub outputs: Option<std::sync::Arc<Vec<super::impls::Associated>>>,
    /// Signature requirements established by type checking each application.
    pub scalar_premises: Option<std::sync::Arc<Vec<ScalarPremise>>>,
    pub calls: Vec<CallEdge>,
    pub contract: Option<super::contract::Contract>,
    pub name: String,
    pub checked_nodes: usize,
    pub checks: u32,
    pub params: Vec<Ty>,
    pub result: Ty,
    pub locals: Vec<LogicalLocal>,
    /// The source name of each named local, by id (a refused proof names what it assigns).
    pub local_names: std::collections::BTreeMap<u32, String>,
    /// A session can keep the checked form while specialization owns and
    /// edits its own copy. Generic and unused bodies stay shared until then.
    pub body: std::sync::Arc<Vec<Stmt>>,
    pub addressed: BTreeSet<u32>,
    pub element_limits: Vec<Ty>,
    pub layout_arms: Option<std::sync::Arc<Vec<LayoutArm>>>,
    /// A trait method: no body. Calls are replaced by the implementing type's method.
    pub required: bool,
    /// A standard-library function nothing in this program names, so its body was not checked
    /// here (check/bodies/reached.rs): only its signature is. Nothing may run or read it.
    pub unchecked: bool,
    /// `nopanic fn`: refused unless what is emitted for it cannot trap (traps.rs); the keyword's place.
    pub nopanic: Option<std::ops::Range<usize>>,
    /// `tailrec fn`: checked and lowered to guarantee constant-stack recursion (tailrec.rs); the keyword's place.
    pub tailrec: Option<std::ops::Range<usize>>,
    /// The file it was written in (an index into the bundle's files).
    pub module: u32,
    /// `pure fn`: for a trait's method, one a contract may read as a value of its receiver.
    pub pure: bool,
    /// `suspends`: it may pause, so it runs only on a task's stack, never `main`'s.
    pub suspends: bool,
    /// The counters of counting `for` loops: each written only by `+= 1` right after
    /// `counter < end` held, so that step is emitted without an overflow check.
    pub steps: BTreeSet<u32>,
    /// The hidden locals of owner assignments over a field (check.rs `vacant_assign`): each
    /// names the three statements the checker wrote for one assignment. No source can make one.
    pub overwrites: BTreeSet<u32>,
    /// Where each call with a contract is written, by its `contract_site`: for a refusal's line only.
    #[image_location]
    pub call_spans: Vec<(usize, usize)>,
    /// Where its name is written: for the place of a refusal of its contract that has none.
    #[image_location]
    pub span: (usize, usize),
}
#[derive(Clone, Copy, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum ParameterFamily {
    /// Copyable, droppable storage values.
    CopyStorage,
    /// Any storable value, owners included; the body moves each one exactly once.
    AnyStorage,
    ConstU64,
    ConstBool,
}
#[derive(Clone, Debug)]
/// `work`: bounded by `WitchyOnce0` (work to run once, `race`'s `A`): given authority by value.
///
/// `bounded`: it has a trait bound (or is a trait method's `Self`): code generic in it can still
/// reach, through an impl for one type, what is of that type (an impl for `U64` may answer a
/// `&mut U64` into any record it is given), so it is not opaque to which fields a result reaches.
#[derive(witchy_library_image::Image)]
pub(super) struct TypeParameter {
    /// Introduced by projection, after the method's declared parameters.
    pub projected: bool,
    pub ty: Ty, pub name: String, pub family: ParameterFamily, pub work: bool, pub bounded: bool,
    /// Bounded by a function type (`F: fn(U64) -> U64`).
    pub calls: bool }
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) struct CallEdge { pub definition: FunctionId, pub substitutions: Vec<Ty> }
#[derive(Clone, Debug)]
pub(super) struct Program {
    /// Evaluated roots by definition. Keep their checked bodies for the
    /// ordinary proof pipeline, including preconditions at static calls.
    pub constants: std::collections::BTreeMap<u32, Expr>,
    pub assertion_sites: std::collections::BTreeMap<(usize,usize),(u32,String,String)>,
    pub functions: Vec<Function>,
    pub main: FunctionId,
    pub types: super::semantic_types::Types,
    /// Per function, what the suspension check reads (effects.rs).
    pub effects: Vec<super::effects::Facts>,
    /// Every `impl Trait for Type`, by its trait and type (impls.rs).
    pub impls: super::impls::Impls,
    /// `main`'s `Secret<Seal>` and `Secret<Reveal>` parameters in order: each one's name and
    /// right, the module's `witchy.secret-slots` section (`host::secret_slot`).
    pub secret_slots: Vec<(String, crate::compiler::host::SlotKind)>,
    /// How many of `main`'s first locals are its parameters, the grants of a run included
    /// (`caps::main_grant`): what a run of the program can be granted.
    pub main_parameters: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[derive(witchy_library_image::Image)]
pub(super) enum SlotBase {
    Param(FunctionId, u32),
    Unsigned(Scalar),
    I64,
    F64,
    Bool,
    Allocation(u32),
    OwnedBox(u32),
    Pointer(PointerKind, u32),
    Aggregate(u32),
    Sum(u32),
    Slice(u32),
}

/// The high bit of the path is a sentinel. Low bits describe successively
/// deeper reference slots, starting at the outermost stored reference.
/// The surrounding Borrow still carries its own mutability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[derive(witchy_library_image::Image)]
pub(super) enum Pointee {
    Unit,
    Param(FunctionId, u32),
    Unsigned(Scalar),
    I64,
    F64,
    Bool,
    Console,
    Input,
    Allocator,
    /// `Dir<Read>`, `File<Write>` and the rest: a handle the host issued (host.rs).
    Host(super::host::Host),
    Allocation(u32),
    OwnedBox(u32),
    Pointer(PointerKind, u32),
    Aggregate(u32),
    Sum(u32),
    Slice(u32),
    Token(Ghost, u32),
    Slot(SlotBase, u32),
}
impl Pointee {
    fn slot(self, mutable: bool) -> Option<Self> {
        let (base, path) = match self {
            Self::Slot(base, path) => (base, path),
            Self::Param(a, b) => (SlotBase::Param(a, b), 1),
            Self::Unsigned(a) => (SlotBase::Unsigned(a), 1),
            Self::I64 => (SlotBase::I64, 1),
            Self::F64 => (SlotBase::F64, 1),
            Self::Bool => (SlotBase::Bool, 1),
            Self::Allocation(a) => (SlotBase::Allocation(a), 1),
            Self::OwnedBox(a) => (SlotBase::OwnedBox(a), 1),
            Self::Pointer(a, b) => (SlotBase::Pointer(a, b), 1),
            Self::Aggregate(a) => (SlotBase::Aggregate(a), 1),
            Self::Sum(a) => (SlotBase::Sum(a), 1),
            Self::Slice(a) => (SlotBase::Slice(a), 1),
            // Unit, erased permissions and host handles have no ordinary slot ABI.
            _ => return None,
        };
        Some(Self::Slot(base, path.checked_mul(2)? | u32::from(mutable)))
    }

    fn unnest(base: SlotBase, path: u32) -> Self {
        if path > 1 { return Self::Slot(base, path); }
        match base {
            SlotBase::Param(a, b) => Self::Param(a, b),
            SlotBase::Unsigned(a) => Self::Unsigned(a),
            SlotBase::I64 => Self::I64,
            SlotBase::F64 => Self::F64,
            SlotBase::Bool => Self::Bool,
            SlotBase::Allocation(a) => Self::Allocation(a),
            SlotBase::OwnedBox(a) => Self::OwnedBox(a),
            SlotBase::Pointer(a, b) => Self::Pointer(a, b),
            SlotBase::Aggregate(a) => Self::Aggregate(a),
            SlotBase::Sum(a) => Self::Sum(a),
            SlotBase::Slice(a) => Self::Slice(a),
        }
    }

    pub fn from_ty(ty: Ty) -> Option<Self> {
        match ty {
            Ty::Borrow { mutable, pointee } => pointee.slot(mutable),
            Ty::Unit => Some(Self::Unit),
            Ty::Const(_) => None,
            Ty::Param { owner, index } => Some(Self::Param(owner,index)),
            Ty::Unsigned(s) => Some(Self::Unsigned(s)),
            Ty::I64 => Some(Self::I64),
            Ty::F64 => Some(Self::F64),
            Ty::Bool => Some(Self::Bool),
            Ty::Console => Some(Self::Console),
            Ty::Input => Some(Self::Input),
            Ty::Allocator => Some(Self::Allocator),
            Ty::Host(h) => Some(Self::Host(h)),
            Ty::Pointer(kind, id) => Some(Self::Pointer(kind, id)),
            Ty::OwnedBox(id) => Some(Self::OwnedBox(id)),
            Ty::Allocation(id) => Some(Self::Allocation(id)),
            Ty::Aggregate(index) => Some(Self::Aggregate(index)),
            Ty::Sum(index) => Some(Self::Sum(index)),
            Ty::Slice(index) => Some(Self::Slice(index)),
            Ty::Token(kind, id) => Some(Self::Token(kind, id)),
        }
    }
    pub fn ty(self) -> Ty {
        match self { Self::Slot(base, path) => Ty::Borrow { mutable: path & 1 != 0, pointee: Self::unnest(base, path >> 1) }, Self::Unit=>Ty::Unit, Self::Param(owner,index)=>Ty::Param{owner,index}, Self::Unsigned(s) => Ty::Unsigned(s), Self::I64 => Ty::I64, Self::F64 => Ty::F64, Self::Bool => Ty::Bool, Self::Console => Ty::Console, Self::Input => Ty::Input, Self::Allocator => Ty::Allocator, Self::Host(h) => Ty::Host(h), Self::Allocation(id) => Ty::Allocation(id), Self::OwnedBox(id) => Ty::OwnedBox(id), Self::Pointer(kind, id) => Ty::Pointer(kind, id), Self::Aggregate(index) => Ty::Aggregate(index), Self::Sum(index) => Ty::Sum(index), Self::Slice(index) => Ty::Slice(index), Self::Token(kind, id) => Ty::Token(kind, id) }
    }
}

/// How a slice's element `i` is reached (`Value::SliceAt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Reach {
    /// `s.at(i)`: a `Result<&T, U64>`, `Err(i)` past the end.
    Result,
    /// `s.cell(i)`: the reference itself. A proof of this access
    /// discharges its trap without affecting any other access.
    Trap(u32),
    /// The element of a `for` over a shared slice (iteration.rs, `Way::Slice`): the slice was
    /// bound once to a local nothing can change, its length read once, and `i` counts below it,
    /// so `i` is in range by construction and there is nothing to test. Made only there.
    Walk,
}
