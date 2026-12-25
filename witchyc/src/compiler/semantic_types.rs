//! Semantic template/type interning. No layout, byte offsets or carrier ranges.
mod coherence;
mod formation;
mod constants;
mod arrays;
pub(super) mod sizes;
pub(super) use constants::Constant;
mod rows;
use super::{logical_body::{Ty, Extent, FunctionId, Ghost, PointerKind}, properties::Properties, scalar::Scalar};
use crate::{ast as a, diagnostic::Diagnostic};
use std::collections::{BTreeMap, BTreeSet, HashMap};
type Result<T> = std::result::Result<T, Diagnostic>;
/// The most numbers (slots) a record, a sum or an array holds in all, and the most a function's
/// parameters or its result hold.
pub(super) const MOST_SLOTS: usize = 256;
/// Above the scalar array limit, admit complete words of bytes. Both
/// targets pass these as words but address elements at byte offsets.
pub(super) fn byte_words(element: Ty, count: u64) -> Option<u32> {
    (element == Ty::Unsigned(Scalar::U8) && count > MOST_SLOTS as u64
        && count <= 1024 && count.is_multiple_of(8)).then_some((count / 8) as u32)
}
/// Static evaluation publishes a logical list of byte literals. Preserve
/// that list for proofs and assemble the ABI lanes at the target boundary.
pub(super) fn byte_literals(fields: &[super::logical_body::Expr]) -> Result<Vec<u64>> {
    let invalid = || error("expected complete words of evaluated byte literals");
    let words = byte_words(Ty::Unsigned(Scalar::U8), fields.len() as u64).ok_or_else(invalid)?;
    let mut output = Vec::with_capacity(words as usize);
    for chunk in fields.chunks_exact(8) {
        let mut bytes = [0; 8];
        for (byte, field) in bytes.iter_mut().zip(chunk) {
            let super::logical_body::Value::U64(n) = field.kind else { return Err(invalid()) };
            if field.ty != Ty::Unsigned(Scalar::U8) { return Err(invalid()); }
            *byte = u8::try_from(n).map_err(|_| invalid())?;
        }
        output.push(u64::from_le_bytes(bytes));
    }
    Ok(output)
}
const ARRAY_LENGTH: &str = "fixed array length must be 1..256 or, for U8, a multiple of eight through 1024";
/// What a record over the size limit is told: what a slot is and what to do instead.
pub(super) const SLOTS: &str = "this type would hold more than 256 numbers, the most a type may hold (aggregate exceeds 256 scalar slots: a slot is one number or eight bytes of a packed byte array); keep a long array, or a part with many fields, in a `Vec` or a `Box`, which takes a few slots however much it holds";
fn error(message: impl Into<std::borrow::Cow<'static, str>>) -> Diagnostic { Diagnostic::new("W0403", 0..0, message) }
pub(super) const REFERENCE_TO_REFERENCE: &str = "this reference path exceeds 32 layers or would address an erased permission or host handle";
pub(super) const NOT_BORROWED: &str = "this type argument does not live long enough: it is a reference, or a value that holds one (a view such as `Span`, a generator over a borrowed container, a closure that captured a reference), and the type parameter is bounded `'static`, so the generic code may keep its value for as long as the program runs: give a value that borrows nothing";
/// `message`, saying which type: these refusals have no place in the source of their own.
/// Edits from one name to another.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut previous = row[0]; row[0] = i;
        for j in 1..=b.len() { let here = row[j]; row[j] = (row[j] + 1).min(row[j - 1] + 1).min(previous + usize::from(a[i - 1] != b[j - 1])); previous = here; }
    }
    row[b.len()]
}
fn named(message: &str, name: &str) -> Diagnostic {
    let shown = name.split('@').next().unwrap_or(name);
    Diagnostic::new("W0403", 0..0, format!("{message} (`{shown}`)"))
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum Kind { Record(String), Array(Ty, Extent) }

/// A partially applied term is either determined or waiting for one
/// of its actual arguments. The index belongs to the requested owner.
pub(super) enum PartialTerm { Ready(Ty), Waiting(usize) }
#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Field { pub name: String, pub ty: Ty }
#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Aggregate { pub kind: Kind, pub fields: Vec<Field>, pub origin: Option<(usize,Vec<Ty>)>, concrete: bool, properties: Properties,
    /// The fields are still being resolved; and whether the record was named meanwhile.
    building: bool, recursive: bool }

impl Aggregate {
    /// For type reachability only. An array always reaches its element,
    /// including when the length is open and there are no numbered fields.
    pub(super) fn components(&self) -> impl Iterator<Item = Ty> + '_ {
        let (element, fields) = match self.kind {
            Kind::Array(t, _) => (Some(t), &[][..]),
            Kind::Record(_) => (None, self.fields.as_slice()),
        };
        element.into_iter().chain(fields.iter().map(|f| f.ty))
    }
}

#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Sum { pub arms: Vec<Ty>,
    /// Variant names, in tag order.
    pub names: Vec<String>,
    /// The declaration and its type arguments; `Result` has none and is known by its arms.
    pub origin: Option<(usize,Vec<Ty>)>, concrete: bool, properties: Properties,
    /// `.[Tag | Tag(T)]`: known by its tags and what they hold, with the tags in name order.
    pub anonymous: bool,
    /// The variants are still being resolved.
    building: bool,
    /// The sum was named while its own variants were being resolved.
    recursive: bool }
/// The `Ok` and `Err` payload types of a `Result`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ResultSum { pub arms: [Ty; 2] }
#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
struct SumDefinition { name: String, parameters: Vec<String>, variants: Vec<(String, TemplateType)> }
#[derive(Clone, Debug, PartialEq)]
/// Layout of the element reached by an Allocation, Box, or typed pointer.
#[derive(witchy_library_image::Image)]
pub(super) struct ElementLayout { pub element: Ty, pub direct: bool }

#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) enum LayoutEntry {
    Value(Ty),
    Element(u32),
}
/// Resolved template syntax is semantic, not a second AST type-definition map.
#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
enum TemplateType { Base(Ty), Param(usize), Record(usize, Vec<Self>), Allocation(Box<Self>), OwnedBox(Box<Self>), Pointer(PointerKind, Box<Self>),
    /// A permission token for cells of the element type (OWNERSHIP-DESIGN §5).
    Token(super::logical_body::Ghost, Box<Self>),
    Array(Box<Self>, u64), Result(Box<Self>, Box<Self>),
    ArrayBy(Box<Self>, Box<Self>),
    Scalar(Box<(Constant, Vec<Self>)>),
    /// `&mut T` as a value: a unique reference to a storable value.
    Unique(Box<Self>),
    /// `&T`: a shared reference to a storable value.
    Shared(Box<Self>),
    /// Preserve an alias obligation until the arguments are known. The body
    /// uses the alias's own slots, including any associated outputs.
    Alias(Box<(String, Vec<Self>, Self)>),
    /// A declared sum and its type arguments.
    Sum(usize, Vec<Self>),
    /// Labelled fields in label order.
    Anonymous(Vec<(String, Self)>),
    /// Tagged variants in tag order.
    Union(Vec<(String, Self)>),
    /// `[T]`: valid only directly behind `&` (docs/design-slices.md).
    Slice(Box<Self>),
    Str,
    /// One operation whose safety depends on a selected associated value.
    SizeOp(Box<(sizes::Arithmetic, Self, Self)>),
    /// No generic premise selected this qualified length. Retain the
    /// receiver and every trait input until the impl headers are known.
    AssociatedSize(Box<(Self, String, Vec<Self>, String)>),
}
#[derive(Clone, Debug, PartialEq)]
/// `impl !Copy` makes every instance move by value even when all fields
/// copy. Ending a value still follows the rules for its fields.
#[derive(witchy_library_image::Image)]
struct Definition { name: String, parameters: Vec<String>, fields: Vec<(String, TemplateType)>, owner: bool, sealed: Option<u32>, invariants: Vec<a::Expr>, unique: bool, interior: bool,
    /// Fields whose type names `'self.field` (OWNERSHIP-DESIGN §8): (the field, the sibling whose
    /// heap contents it borrows), by position. Those loans are the record's own, none of a
    /// holder's, so the walks below (`lends` and the rest) pass such a field by, but for what
    /// `outer` says it names besides.
    standing: Vec<(u32, u32)>,
    /// Of those fields, each that also names a lifetime or a type parameter of the record: what
    /// it borrows there its holder carries, as for any field. By position; with the type
    /// parameters it names, or `None` where it names a lifetime, and the field is read whole.
    outer: Vec<(u32, Option<Vec<u32>>)>,
    /// The aggregate for a record without type arguments, including during construction.
    plain: Option<u32> }
#[derive(Clone, Copy)]
struct Role { leaves: usize, owners: usize }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
enum SliceType {
    Elements(Ty),
    Utf8,
}
/// A declared record or sum with several lifetime parameters: a holder of one carries a set of
/// loans per lifetime parameter (LIFETIMES-DESIGN.md §4.1), and each field or variant reads the
/// positions its declared type names (`check/lifetimes.rs`, `Shapes::positional`).
#[derive(Clone, Default, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub struct Positional {
    /// How many lifetime parameters, and so positions, the type has.
    pub count: usize,
    /// Each field, in declared order, or each variant's payload, by tag.
    pub parts: Vec<PositionPart>,
}
/// What one field or variant payload of a positional type carries: the positions its declared
/// type names (every one where it names a type parameter, whose loans are not told apart), and
/// where it is itself of a positional type, which of the outer positions each of its own is.
#[derive(Clone, Default, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub struct PositionPart {
    pub named: Vec<usize>,
    pub inner: Option<Vec<Vec<usize>>>,
    /// Where it is a reference with its own lifetime written: the position of that, and those
    /// the type it points at names.
    pub lent: Option<(usize, Vec<usize>)>,
    /// Where it is a record with no name (the values of `Both(&'a U64, &'b U64)`): each field's,
    /// of the same outer positions.
    pub fields: Vec<(String, PositionPart)>,
}
#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct OpaqueBound {
    pub index: usize,
    pub name: String,
    pub inputs: Vec<Ty>,
    pub outputs: Vec<(String, Ty)>,
    pub ranges: Vec<super::impls::ConstInterval>,
}

impl OpaqueBound {
    pub fn add_range(&mut self, promise: super::impls::ConstInterval) -> Result<()> {
        if let Some(d) = self.ranges.iter_mut().find(|d| d.item == promise.item) {
            d.lo = d.lo.max(promise.lo);
            d.hi = d.hi.min(promise.hi);
            if d.lo > d.hi { return Err(error("contradictory opaque result bounds")); }
        } else {
            self.ranges.push(promise);
        }
        Ok(())
    }

    pub fn range(&self, item: &str) -> (u64, u64) {
        self.ranges.iter().find(|d| d.item == item).map_or((0, u64::MAX), |d| (d.lo, d.hi))
    }
}

/// A type no source can write, as the type parameter a closure that captures it is given.
#[derive(Clone, Debug)]
pub(super) struct Hidden { ty: Ty, pub any: bool, pub name: String, pub bounds: Vec<String> }

#[derive(Clone, Default, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Types {
    constants: Option<Box<constants::Constants>>,
    formation: Option<Box<formation::Formation>>,
    /// The program's positional types, by declared name.
    pub positional: std::sync::Arc<BTreeMap<String, Positional>>,
    pointer_width: a::PointerWidth,
    definitions: Vec<Definition>, names: BTreeMap<String, usize>,
    pub aggregates: Vec<Aggregate>, sums: Vec<Sum>, element_layouts: Vec<ElementLayout>,
    /// The element type of each slice type `[T]`, by its number.
    slices: Vec<SliceType>,
    text_literals: Vec<std::sync::Arc<str>>,
    /// `grantable capability` names: reported by `wasm-caps` as user capabilities.
    pub grantable: BTreeSet<String>,
    /// The types with an `impl Discard` written by hand in the program's own files: a value
    /// of one is not ended by doing nothing, whatever it holds (see `properties`).
    pub own_discard: BTreeSet<String>,
    /// Of those, the ones in the standard library's files: each disposes of what it holds value
    /// by value and follows no reference (`disposal_follows`).
    library_discard: BTreeSet<String>,
    /// The records `gen fn`s became (parser/generator.rs).
    pub generators: BTreeSet<String>,
    /// Where each of those `gen fn`s is written.
    generator_spans: BTreeMap<String, std::ops::Range<usize>>,
    /// `impl !Move for Name`: records made in their final place and never moved
    /// (OWNERSHIP-DESIGN §8, case 3).
    pub immovable: BTreeSet<String>,
    // Bundles contain at most 64 files. A standard library file can
    // participate in the audited private box/word protocol.
    pub(super) standard_files: u64,
    worker_local: BTreeSet<String>,
    worker_exclusive: BTreeSet<String>,
    /// `type Links<T: ?Move>`: the type parameters of records that may be given a `!Move` type.
    pub unmoved: BTreeSet<(String, usize)>,
    /// Function type parameters declared `T: ?Move`.
    unmoved_params: BTreeSet<(FunctionId,u32)>,
    /// Whether any record has a field naming `'self.field` (OWNERSHIP-DESIGN §8).
    pub any_standing: bool,
    /// The records the library changes through `&` (`changed_through_shared`), read once here
    /// for the lifetimes' variance too (check/lifetimes.rs `Shapes::of`).
    pub interior_names: BTreeSet<String>,
    pub order: Vec<LayoutEntry>,
    /// Generic records already carry their definition and arguments in `origin`.
    generic_records: Vec<u32>,
    building_records: usize,
    arrays: HashMap<(Ty, Extent), u32>,
    sum_definitions: Vec<SumDefinition>, sum_names: BTreeMap<String, usize>,
    /// Each variant name, with every sum that has a variant of that name and its tag there.
    variants: BTreeMap<String,Vec<(usize,usize)>>,
    /// `type Name<T> = Type` declarations, expanded wherever the name is written.
    aliases: BTreeMap<String,(Vec<String>,a::Type)>,
    /// Function type parameters declared `T: Any`: not assumed Copy or droppable.
    any: BTreeSet<(FunctionId,u32)>,
    /// Function type parameters whose values the function holds as views, a record that holds a
    /// reference is: a function value taken by value (a closure may have captured one), and a
    /// generic associated type (`I.Item` of `LendingIterator`), whose value may borrow what
    /// gave it. Any other type parameter's value borrows only what the caller's does, which the
    /// caller follows (LIFETIMES-DESIGN.md §4.6).
    borrowed: BTreeSet<(FunctionId,u32)>,
    /// Function type parameters bounded `'static`: given no reference and no value that holds one.
    statics: BTreeSet<(FunctionId,u32)>,
    /// Each brand an opening made (`brand roads.nodes() as nodes:`), with the name of what was
    /// opened, for messages (docs/design-brands.md).
    brands: Vec<(Ty, String)>,
    opaque_aliases: BTreeMap<String, FunctionId>,
    opaque_producers: BTreeMap<u32, String>,
    opaque_returns: BTreeMap<u32, (FunctionId, Vec<Ty>)>,
    opaque_traits: BTreeMap<u32, sizes::OpaqueContract>,
    /// The name of each function whose result is opaque, for reports (`type_name`).
    opaque_names: BTreeMap<u32, String>,
    brand_sites: BTreeMap<(u32, usize), Ty>,
    /// How many element layouts, records and sums `made_at` has read.
    validated: [usize; 3],
    /// The counts before and after each `made_at` that was given a place, with the place, in order.
    sites: Vec<([usize; 3], [usize; 3], (usize, usize))>,
    /// What `lends`, `carries`, `lends_unique` and `lends_shared` answered of each record and sum.
    walked: Walked,
}
/// What the loan-shape walks (`Types::lends_by`, `lends_unique`, `lends_shared`) answered of each
/// record and sum, by number: two bits per question, whether it is known and the answer. A
/// record's fields and a sum's variants do not change once built, so an answer stays true. One
/// that read a record or sum still being built is not kept unless it is yes (fields are only
/// added), and every answer is forgotten when the kinds of type parameters change
/// (`declare_borrowed`, `declare_static`), which a type parameter's answer reads.
#[derive(Default)]
struct Walked { aggregates: Vec<std::sync::atomic::AtomicU8>, sums: Vec<std::sync::atomic::AtomicU8> }
impl Clone for Walked {
    fn clone(&self) -> Self {
        let copy = |all: &Vec<std::sync::atomic::AtomicU8>| all.iter().map(|a| std::sync::atomic::AtomicU8::new(a.load(std::sync::atomic::Ordering::Relaxed))).collect();
        Walked { aggregates: copy(&self.aggregates), sums: copy(&self.sums) }
    }
}
/// Remembered answers say nothing of the types themselves.
impl PartialEq for Walked { fn eq(&self, _: &Self) -> bool { true } }
impl std::fmt::Debug for Walked { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Walked") } }
/// The questions `Walked` keeps answers to.
#[derive(Clone, Copy)]
enum Walk { Lends = 0, Carries = 1, Unique = 2, Transfer = 3 }
fn reserved(name: &str) -> bool { Scalar::named(name).is_some() || matches!(name, "Usize" | "str" | "Bool" | "Console" | "Dir" | "File" | "Clock" | "Rand" | "Env" | "Args" | "Net" | "Socket" | "Listener" | "LocalService" | "Stderr" | "TlsSigner" | "Mldsa87Signer" | "P384Key" | "Group" | "Task" | "Exec" | "Run" | "Secret" | "SecretStore" | "main") || reserved_intrinsic_name(name) }
pub(super) fn reserved_intrinsic_name(name: &str) -> bool {
    matches!(name, "Result" | "Ok" | "Err" | "discard" | "Allocation" | "Allocator")
}
/// Whether a `discard` body only takes values apart and calls `discard()` on names: what a
/// derived one does. Whose `discard` each call is, is judged by type where this is asked
/// (`Types::built`), never by the name alone.
fn only_takes_apart(body: &[a::Statement]) -> bool {
    fn name(e: &a::Expr) -> bool { match &e.kind { a::Expression::Name(_) => true, a::Expression::Unary("move" | "*", inner) | a::Expression::Field(inner, _) => name(inner), _ => false } }
    body.iter().all(|statement| match statement {
        a::Statement::Return(None, _) => true,
        a::Statement::Open { value, .. } | a::Statement::OpenFields { value, .. } => name(value),
        a::Statement::Match { value, arms } => name(value) && arms.iter().all(|arm| only_takes_apart(&arm.body)),
        a::Statement::Expr(e) | a::Statement::Bind { name: _, value: e, .. } => matches!(&e.kind, a::Expression::Call(callee, arguments) if arguments.is_empty()
            && matches!(&callee.kind, a::Expression::Field(receiver, method) if name(receiver) && method == "discard")),
        _ => false,
    })
}
/// The memory primitives that change a value through a shared reference to it: `Cell<T>`'s
/// `cell_set` and `cell_replace`, `Rc<T>`'s `counted_share`, `GhostCell<G, T>`'s `ghost_mut`, a pool's `claim` and `pool_add`, an arena's
/// `chunk_push` and `chunk_claim`, and `box_from_word`, which makes an owner of what an
/// address names (`Shared<T>`'s `update`). A pool and an arena's chunks are such values
/// themselves (`GhostPool<T>`, `GhostChunks<H>`).
pub(super) const CHANGES_THROUGH_SHARED: [&str; 9] = ["cell_set", "cell_replace", "counted_share", "ghost_mut", "claim", "pool_add", "chunk_push", "chunk_claim", "box_from_word"];
/// The sealed records whose own file changes a value of them through a shared reference: a
/// function given one `&` (`self: &Cell<T>`) whose body calls one of `CHANGES_THROUGH_SHARED`.
/// Such a type is invariant in every parameter it has (Rust's `UnsafeCell<T>`), and so is any
/// type that holds one (check/lifetimes.rs, `Shapes::variance`). Read from the program, not
/// from a list of names.
pub(super) fn changed_through_shared(program: &a::Program) -> BTreeSet<String> {
    let sealed: BTreeSet<&str> = program.declarations.iter().filter_map(|d| match d { a::Declaration::Record { name, sealed: true, .. } => Some(name.as_str()), _ => None }).collect();
    let primitive = |e: &a::Expr| matches!(&e.kind, a::Expression::Call(callee, _) if matches!(&callee.kind, a::Expression::Field(receiver, method)
        if CHANGES_THROUGH_SHARED.contains(&method.as_str()) && matches!(&receiver.kind, a::Expression::Name(name) if name == "memory")));
    let mut out = BTreeSet::new();
    for d in &program.declarations {
        let a::Declaration::Function(f) = d else { continue };
        let given: Vec<&str> = f.parameters.iter().filter_map(|(_, t)| match t { a::Type::Borrow { mutable: false, inner, .. } => match inner.as_ref() { a::Type::Named(name, _) if sealed.contains(name.as_str()) && !out.contains(name) => Some(name.as_str()), _ => None }, _ => None }).collect();
        if given.is_empty() || !f.body.iter().any(|s| s.any_expr(&primitive)) { continue; }
        out.extend(given.into_iter().map(str::to_string));
    }
    out
}
// A signature already owns its ordered binder names. Most scopes have
// at most a few slots. Read them directly instead of cloning every name
// and building a tree for each parameter, result and projection.
#[derive(Clone, Copy)]
enum Parameters<'a> {
    Names(&'a [String]),
    Indexed(&'a BTreeMap<String, usize>),
}

impl Parameters<'_> {
    fn get(self, name: &str) -> Option<usize> {
        match self {
            Self::Names(names) => names.iter().rposition(|n| n == name),
            Self::Indexed(map) => map.get(name).copied(),
        }
    }
}

impl Types {
    pub fn unsigned(&self, name: &str) -> Option<Scalar> {
        if name == "Usize" {
            Some(match self.pointer_width {
                a::PointerWidth::Bits32 => Scalar::Size32,
                a::PointerWidth::Bits64 => Scalar::Size64,
            })
        } else {
            Scalar::named(name)
        }
    }
    pub fn new(program: &a::Program) -> Result<Self> {
        // A refusal with no place of its own, made while checking one type, is placed at its name.
        let mut at = None;
        Self::built(program, &mut at).map_err(|mut e| {
            if e.span == (0..0) && let Some(span) = at { e.span = span; }
            e
        })
    }
    fn templates(program: &a::Program, at: &mut Option<std::ops::Range<usize>>)
        -> Result<(Self, Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>)> {
        let place = |span: &std::ops::Range<usize>| (*span != (0..0)).then(|| span.clone());
        // A type parameter may share its name with a type private to another file, which cannot
        // be named where the parameter is (a program's `type T` beside the library's `Vec<T>`).
        let elsewhere = |name: &str, module: u32| program.private.get(name).is_some_and(|file| *file != module);
        let record_spans = program.declarations.iter().filter_map(|d| match d { a::Declaration::Record { span, .. } => Some(span.clone()), _ => None }).collect::<Vec<_>>();
        let sum_spans = program.declarations.iter().filter_map(|d| match d { a::Declaration::Sum { span, .. } => Some(span.clone()), _ => None }).collect::<Vec<_>>();
        let mut types = Self {
            pointer_width: program.pointer_width,
            standard_files: program.packages.iter().enumerate().take(64)
                .fold(0, |bits, (i, (_, standard))| bits | (u64::from(*standard) << i)),
            text_literals: program.text_literals.iter().map(|text| text.as_str().into()).collect(),
            generators: program.generators.iter().map(|(name, _)| name.clone()).collect(),
            generator_spans: program.generators.iter().cloned().collect(),
            unmoved: program.unmoved.iter().cloned().collect(),
            ..Self::default()
        };
        types.declare_data(program);
        let mut noncopy = BTreeSet::new();
        for (name, limit, span) in &program.type_limits {
            *at = place(span);
            let file = program.starts.partition_point(|first| *first <= span.start).saturating_sub(1) as u32;
            let (marker, names) = match limit {
                a::TypeLimit::Local => ("!Send", &mut types.worker_local),
                a::TypeLimit::Exclusive => ("!Sync", &mut types.worker_exclusive),
                a::TypeLimit::NoCopy => ("!Copy", &mut noncopy),
            };
            let declared_here = program.declarations.iter().any(|declaration| match declaration {
                a::Declaration::Record { name: found, module, .. } =>
                    found == name && *module == file && !program.language.contains(name),
                a::Declaration::Sum { name: found, module, .. } => *limit != a::TypeLimit::NoCopy
                    && found == name && *module == file && !program.language.contains(name),
                _ => false,
            });
            let shown = name.split('@').next().unwrap_or(name);
            if !declared_here {
                let kind = if *limit == a::TypeLimit::NoCopy { "record" } else { "record or sum" };
                return Err(error(format!("`impl {marker} for {shown}` belongs in the file declaring that {kind}")));
            }
            if !names.insert(name.clone()) {
                return Err(error(format!("`impl {marker} for {shown}` is said twice")));
            }
        }
        // `impl !Move for Name` names a record declared in the same file, and every instance of
        // it, once (OWNERSHIP-DESIGN §8, case 3).
        for (name, span, given) in &program.immovable {
            *at = place(span);
            let file = program.starts.partition_point(|first| *first <= span.start).saturating_sub(1) as u32;
            let declared = program.declarations.iter().find_map(|d| match d {
                a::Declaration::Record { name: n, module, generics, lifetimes, .. } if n == name => Some((*module, generics.len() + lifetimes.len())),
                _ => None,
            });
            let shown = name.split('@').next().unwrap_or(name);
            match declared {
                None => return Err(error(format!("`impl !Move for {shown}` names no record: a record (a type with fields) is made in its place and never moved"))),
                Some((_, own)) if own != *given => return Err(error(format!("`impl !Move for {shown}` is said of every instance of `{shown}`, which has {own} type or lifetime parameter{}: give it the impl's own parameters, each once (`impl<T: Any> !Move for {shown}<T>`)", if own == 1 { "" } else { "s" }))),
                Some((module, _)) if !program.starts.is_empty() && module != file => return Err(error(format!("`impl !Move for {shown}` is written in the file that declares `{shown}`"))),
                _ => {}
            }
            if !types.immovable.insert(name.clone()) { return Err(error(format!("`impl !Move for {shown}` is said twice"))); }
        }
        *at = None;
        // The types whose own `discard` does more than take the value apart and discard its
        // parts: that one runs where a value of the type ends. (One that only does that, as
        // `derive` writes and the library's are, does for a value that holds no owner what
        // doing nothing does.)
        // A `discard()` such a body calls is `Discard`'s, which a scope's end would call too,
        // unless the part's type has a `discard` that is not that trait's: a method of its own,
        // or a call-once impl's (review round 5: a part's own `close` passed by its name).
        let discards = |name: &str| program.implements.iter().any(|i| i.trait_name == "Discard" && i.target == name);
        let mut other: BTreeSet<&str> = program.implements.iter().filter(|i| super::methods::once_bound(&i.trait_name) && !i.target.starts_with("Closure#")).map(|i| i.target.as_str()).collect();
        for d in &program.declarations {
            if let a::Declaration::Function(f) = d && let Some((owner, "discard")) = f.name.rsplit_once('.') && !discards(owner) { other.insert(owner); }
        }
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '#' | '@');
        let reaches_other = |target: &str| {
            if other.is_empty() { return false; }
            let (mut seen, mut pending) = (BTreeSet::new(), vec![target.to_string()]);
            while let Some(name) = pending.pop() {
                if !seen.insert(name.clone()) { continue; }
                let held: Vec<String> = program.declarations.iter().flat_map(|d| match d {
                    a::Declaration::Record { name: declared, fields, .. } if *declared == name => fields.iter().map(|(_, t)| t.render()).collect::<Vec<_>>(),
                    a::Declaration::Sum { name: declared, variants, .. } if *declared == name => variants.iter().filter_map(|(_, t)| t.as_ref().map(a::Type::render)).collect(),
                    _ => Vec::new(),
                }).collect();
                for text in held {
                    for part in text.split(|c: char| !word(c)).filter(|part| !part.is_empty()) {
                        if other.contains(part) { return true; }
                        pending.push(part.to_string());
                    }
                }
            }
            false
        };
        for i in &program.implements {
            if i.trait_name != "Discard" || i.derived || i.target.starts_with('#') || i.target.starts_with("Closure#") || !matches!(i.self_type, a::Type::Named(..)) { continue; }
            let method = super::methods::name(&i.target, "discard");
            let plain = program.declarations.iter().any(|d| matches!(d, a::Declaration::Function(f) if f.name == method && f.module == i.module && only_takes_apart(&f.body)))
                // A part of a type parameter bounded by a call-once trait has that trait's `discard`.
                && !i.bounds.iter().flatten().any(|bound| super::methods::once_bound(bound)) && !reaches_other(&i.target);
            if !plain { types.own_discard.insert(i.target.clone()); }
            if !plain && program.packages.get(i.module as usize).is_some_and(|(_, library)| *library) { types.library_discard.insert(i.target.clone()); }
        }
        // Borrowed UTF-8 exists in every program: a literal is one.
        types.str_borrow();
        types.interior_names = changed_through_shared(program);
        let interior = types.interior_names.clone();
        for d in &program.declarations {
            if let a::Declaration::Record { name, generics, conditions, sealed, module, span, .. } = d {
                *at = place(span);
                super::extent::declaration(conditions, generics)?;
                if !conditions.is_empty() && !sealed { return Err(named("only a sealed type can state an invariant: anyone could break it otherwise", name)); }
                if reserved(name) || types.names.insert(name.clone(), types.definitions.len()).is_some() {
                    return Err(error("duplicate or reserved record name"));
                }
                let unique = noncopy.contains(name);
                types.definitions.push(Definition { name: name.clone(), parameters: generics.clone(), fields: vec![], owner: false, sealed: sealed.then_some(*module), invariants: conditions.clone(), unique, interior: interior.contains(name), standing: Vec::new(), outer: Vec::new(), plain: None });
            }
        }
        for d in &program.declarations {
            if let a::Declaration::Sum { name, generics, variants, span, .. } = d {
                *at = place(span);
                let id = types.sum_definitions.len();
                if reserved(name) || types.names.contains_key(name) || types.sum_names.insert(name.clone(), id).is_some() {
                    return Err(error("duplicate or reserved type name"));
                }
                if generics.len() > 8 || variants.len() > 32 {
                    if name.starts_with("Dyn#") {
                        return Err(error("a borrowed interface can have at most 32 eligible implementations for the same inputs and outputs"));
                    }
                    return Err(error("a sum type has at most 8 type parameters and 32 variants"));
                }
                // Two types may each have a variant of one name (`FsError.Io`, `NetError.Io`): the
                // type expected where one is built says which (`variant`).
                for (tag, (variant, _)) in variants.iter().enumerate() {
                    let sums = types.variants.entry(variant.clone()).or_default();
                    if reserved(variant) || types.names.contains_key(variant) || sums.iter().any(|(sum, _)| *sum == id) {
                        return Err(error("a variant name is used once in its type: it cannot repeat or match a type or reserved name"));
                    }
                    sums.push((id, tag));
                }
                types.sum_definitions.push(SumDefinition { name: name.clone(), parameters: generics.clone(), variants: vec![] });
            }
        }
        *at = None;
        for d in &program.declarations {
            if let a::Declaration::Alias { name, generics, ty, .. } = d {
                let ty = if let a::Type::Named(marker, parts) = ty && marker == "#OpaqueAlias" {
                    let [hidden, _, producers @ ..] = parts.as_slice() else { return Err(error("missing opaque alias representation")); };
                    for producer in producers {
                        let a::Type::Named(key, _) = producer else { return Err(error("invalid opaque producer")); };
                        let index = program.declarations.iter().filter_map(|d| match d {
                            a::Declaration::Function(f) => Some(&f.name),
                            _ => None,
                        }).position(|n| n == key).ok_or_else(|| error("missing opaque alias producer"))?;
                        types.opaque_aliases.entry(name.clone()).or_insert(FunctionId(index as u32));
                        types.opaque_producers.insert(index as u32, name.clone());
                    }
                    hidden
                } else { ty };
                if reserved(name) || types.names.contains_key(name) || types.sum_names.contains_key(name) || types.variants.contains_key(name) || generics.len()>8 || types.aliases.insert(name.clone(),(generics.clone(),ty.clone())).is_some() {
                    return Err(error("duplicate or reserved type alias name"));
                }
            }
        }
        for d in &program.declarations {
            if let a::Declaration::Record { name, generics, fields, span, module, .. } = d {
                *at = place(span);
                let mut params = BTreeMap::new();
                if generics.len() > 8 { return Err(error("at most 8 record type parameters")); }
                for (i, p) in generics.iter().enumerate() {
                    if reserved(p) || (types.names.contains_key(p) && !elsewhere(p, *module)) || params.insert(p.clone(), i).is_some() {
                        return Err(error("duplicate or conflicting record type parameter"));
                    }
                }
                types.output_slots(name, &mut params);
                let resolved = fields.iter().map(|(n, t)| Ok((n.clone(), types.resolve(t, &params)?))).collect::<Result<Vec<_>>>()?;
                let (standing, outer) = standing_fields(name, generics, fields)?;
                types.definitions[types.names[name]].fields = resolved;
                types.any_standing |= !standing.is_empty();
                types.definitions[types.names[name]].standing = standing;
                types.definitions[types.names[name]].outer = outer;
            }
        }
        for d in &program.declarations {
            if let a::Declaration::Sum { name, generics, variants, span, module, .. } = d {
                *at = place(span);
                let mut params = BTreeMap::new();
                for (i, p) in generics.iter().enumerate() {
                    if reserved(p) || (!types.parameter_name_available(p) && !elsewhere(p, *module)) || params.insert(p.clone(), i).is_some() {
                        return Err(error("duplicate or conflicting sum type parameter"));
                    }
                }
                types.output_slots(name, &mut params);
                let resolved = variants.iter().map(|(n, t)| Ok((n.clone(), match t { Some(t) => types.resolve(t, &params)?, None => TemplateType::Base(Ty::Unit) }))).collect::<Result<Vec<_>>>()?;
                types.sum_definitions[types.sum_names[name]].variants = resolved;
            }
        }
        // An alias can be unused, or only appear as an overridden
        // default. Resolve its body in its own scope after collecting
        // all heads. No concrete layout is needed for this check.
        for (name, (names, body)) in &types.aliases {
            if types.opaque_aliases.contains_key(name) { continue; }
            *at = program.type_homes.get(name).map(|&(_, pos)| pos..pos + 1);
            let mut params = names.iter().cloned().enumerate().map(|(i, n)| (n, i)).collect();
            types.output_slots(name, &mut params);
            types.resolve(body, &params)?;
        }
        for id in 0..types.definitions.len() {
            *at = record_spans.get(id).and_then(place);
            let params = vec![Role { leaves: 1, owners: 0 }; types.definitions[id].parameters.len()];
            let role = types.roles(id, &params, &mut BTreeSet::new(), 0, &mut 0)?;
            types.definitions[id].owner = role.owners != 0;
        }
        // A generic record nothing uses is never instantiated, so what instantiating would refuse
        // whatever its arguments is checked on the template itself: a `()` field, and holding
        // itself other than behind an allocation or a reference (integration review: both were
        // accepted until the record was used).
        for id in 0..types.definitions.len() {
            if types.definitions[id].parameters.is_empty() { continue; }
            *at = record_spans.get(id).and_then(place);
            if types.definitions[id].fields.iter().any(|(_, t)| matches!(t, TemplateType::Base(Ty::Unit))) { return Err(error("unit or duplicate aggregate field")); }
            if types.holds_itself(id) { return Err(error("a record type can contain itself only through indirection: its values have a fixed size")); }
        }
        Ok((types, record_spans, sum_spans))
    }
    fn built(program: &a::Program, at: &mut Option<std::ops::Range<usize>>) -> Result<Self> {
        let place = |span: &std::ops::Range<usize>| (*span != (0..0)).then(|| span.clone());
        let (mut types, record_spans, sum_spans) = Self::templates(program, at)?;
        types.prepare_data(program, at)?;
        for id in 0..types.definitions.len() {
            *at = record_spans.get(id).and_then(place);
            if types.definitions[id].parameters.is_empty() { types.record(id, &[])?; types.made_at(&at.clone().unwrap_or(0..0))?; }
        }
        for id in 0..types.sum_definitions.len() {
            *at = sum_spans.get(id).and_then(place);
            if types.sum_definitions[id].parameters.is_empty() { types.declared_sum(id, &[])?; types.made_at(&at.clone().unwrap_or(0..0))?; }
        }
        *at = None;
        types.validate_reference_storage()?;
        Ok(types)
    }
    /// Recognize only built-in leaf types when preparing a dynamic
    /// interface. Records, sums and aliases still have source binders.
    pub(super) fn intrinsic_authority(&self, source: &a::Type) -> bool {
        matches!(self.resolve(source, &BTreeMap::new()), Ok(TemplateType::Base(t)) if self.authority_in(t, 0))
    }
    fn resolve(&self, source: &a::Type, params: &BTreeMap<String, usize>) -> Result<TemplateType> {
        self.resolve_inner(source,Parameters::Indexed(params),0,&mut 0)
    }
    /// A type name nothing declares: the nearest declared record or sum names.
    fn unknown_type(&self, name: &str, source: &a::Type) -> Diagnostic {
        // When none of the demanded subjects has an equation, there
        // was no projection table to consult during method lifting.
        if name.starts_with("#as:") {
            return super::methods::missing_projection(source, &(0..0));
        }
        if let Some(trait_name) = name.strip_prefix("Dyn#false#").or_else(|| name.strip_prefix("Dyn#true#")) {
            let trait_name = trait_name.split('#').next().unwrap_or(trait_name);
            return Diagnostic::new("W0403", 0..0, format!("a borrowed interface needs a `dyn trait {trait_name}` with a matching implementation and receiver. A view cannot hide authority, a scoped brand or a self loan"));
        }
        if let Some((receiver, item)) = name.split_once(".#extent#") {
            return Diagnostic::new("W0403", 0..0, format!(
                "an array length needs `{receiver}.{item}` from a bound declaring `const {item}: U64`"));
        }
        let shown = name.split('@').next().unwrap_or(name);
        // `I.Other`: an associated type no bound of `I` declares.
        if let Some((of, output)) = shown.split_once('.') {
            return Diagnostic::new("W0403", 0..0, format!("`{of}.{output}` names no associated type: write `T.{output}` of a type parameter `T` bound by a trait that declares `type {output}`, or `Self.{output}` in that trait and its impls"));
        }
        let mut near: Vec<(usize, String)> = self.names.keys().chain(self.sum_names.keys())
            .map(|n| n.split('@').next().unwrap_or(n).to_string())
            .filter(|n| !n.contains('#') && !n.is_empty() && n != shown)
            .map(|n| (edits(&n, shown), n)).filter(|(d, _)| *d <= 2.max(shown.len() / 4)).collect();
        near.sort(); near.dedup();
        match near.first() {
            Some((_, n)) => Diagnostic::new("W0403", 0..0, format!("unknown type `{shown}`: no type of this name is declared or imported here; the nearest declared type is `{n}`")),
            // A standard library type the program has not imported.
            None => match super::files::module_declaring_type(shown) {
                Some(module) => Diagnostic::new("W0403", 0..0, format!("unknown type `{shown}`: no type of this name is declared or imported here; the standard library declares it in `{module}`: add `import {module}`")),
                None => Diagnostic::new("W0403", 0..0, format!("unknown type `{shown}`: no type of this name is declared or imported here")),
            },
        }
    }
    fn resolve_inner(&self, source: &a::Type, params: Parameters<'_>, depth: usize, visits: &mut usize) -> Result<TemplateType> {
        *visits += 1;
        if depth>16 || *visits>4096 { return Err(error("record template complexity limit")); }
        use TemplateType as T;
        Ok(match source {
            a::Type::Unit => T::Base(Ty::Unit),
            a::Type::Named(name, args) if name == "Witchy#Array" => {
                let [element, length] = args.as_slice() else { return Err(error("invalid dependent array")); };
                let element = self.resolve_inner(element, params, depth+1, visits)?;
                let length = self.resolve_inner(length, params, depth+1, visits)?;
                T::ArrayBy(Box::new(element), Box::new(length))
            }
            a::Type::Named(name, args) if name.starts_with("Witchy#Size") => {
                let [left, right] = args.as_slice() else { return Err(error("invalid length expression")); };
                let op = sizes::Arithmetic::read(name)?;
                let left = self.resolve_inner(left, params, depth + 1, visits)?;
                let right = self.resolve_inner(right, params, depth + 1, visits)?;
                T::SizeOp(Box::new((op, left, right)))
            }
            a::Type::Named(name, args) if name.starts_with("#as:#extent#") => {
                let [receiver, a::Type::Named(head, inputs)] = args.as_slice() else {
                    return Err(super::methods::missing_projection(source, &(0..0)));
                };
                if matches!(receiver, a::Type::Named(n, _) if n == "Self" || params.get(n).is_some()) {
                    return Err(super::methods::missing_projection(source, &(0..0)));
                }
                let receiver = self.resolve_inner(receiver, params, depth + 1, visits)?;
                let inputs = inputs.iter().map(|t| self.resolve_inner(t, params, depth + 1, visits))
                    .collect::<Result<Vec<_>>>()?;
                T::AssociatedSize(Box::new((receiver, head.clone(), inputs, name[4..].to_string())))
            }
            a::Type::Named(name, args) if name.starts_with("Witchy#Linear#")
                || name.starts_with("Witchy#U64#") || name.starts_with("Witchy#Bool#") => {
                // Transfer to an application can replace a slot with a
                // constant, another affine term, or a repeated input.
                // Decode the positional coefficients first, then apply
                // all operands simultaneously when materializing.
                let form = Constant::read(&name["Witchy#".len()..], args.len(), super::impls::IMPL)?;
                let inputs = args.iter().map(|a| self.resolve_inner(a, params, depth+1, visits))
                    .collect::<Result<Vec<_>>>()?;
                T::Scalar(Box::new((form, inputs)))
            }
            a::Type::Named(name, args) if args.iter().any(|a| matches!(a, a::Type::Lifetime(_))) => {
                // Lifetimes are the lifetime check's (check/lifetimes.rs): the type is the same.
                let args: Vec<a::Type> = args.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).cloned().collect();
                return self.resolve_inner(&a::Type::Named(name.clone(), args), params, depth, visits);
            }
            a::Type::Lifetime(name) => return Err(error(format!("`{name}` is a lifetime, not a type"))),
            a::Type::Named(name, args) => {
                if let Some(id) = params.get(name) {
                    if !args.is_empty() { return Err(error("type parameter cannot take arguments")); }
                    T::Param(id)
                } else if let Some(s) = self.unsigned(name) {
                    if !args.is_empty() { return Err(error("scalar type cannot take arguments")); } T::Base(Ty::Unsigned(s))
                } else if name == "F64" {
                    if !args.is_empty() { return Err(error("scalar type cannot take arguments")); } T::Base(Ty::F64)
                } else if name == "I64" {
                    if !args.is_empty() { return Err(error("scalar type cannot take arguments")); } T::Base(Ty::I64)
                } else { match name.as_str() {
                    "Clock" | "Rand" | "Env" | "Args" | "Net" | "Socket" | "Listener" | "Group" | "Task" | "RawThread" | "Exec" | "Run" => { if !args.is_empty() { return Err(error("scalar/capability type cannot take arguments")); }
                        T::Base(Ty::Host(match name.as_str() { "Clock" => super::host::Host::Clock, "Rand" => super::host::Host::Rand, "Env" => super::host::Host::Env, "Args" => super::host::Host::Args,
                            "Net" => super::host::Host::Net, "Listener" => super::host::Host::Listener, "Group" => super::host::Host::Group, "Task" => super::host::Host::Task, "RawThread" => super::host::Host::Thread, "Exec" => super::host::Host::Exec, "Run" => super::host::Host::Run, _ => super::host::Host::Socket })) },
                    "P384Key" if args.is_empty() => T::Base(Ty::Host(super::host::Host::P384Key)),
                    "LocalService" if args.is_empty() => T::Base(Ty::Host(super::host::Host::LocalService)),
                    "Stderr" if args.is_empty() => T::Base(Ty::Host(super::host::Host::Stderr)),
                    "#Grants" if args.is_empty() => T::Base(Ty::Host(super::host::Host::Grants)),
                    "Bool" | "Allocator" => { if !args.is_empty() { return Err(error("scalar/capability type cannot take arguments")); }
                        T::Base(if name == "Bool" { Ty::Bool } else { Ty::Allocator }) },
                    "Console" => match args.as_slice() {
                        [a::Type::Named(n,a)] if n=="Write" && a.is_empty() => T::Base(Ty::Console),
                        [a::Type::Named(n,a)] if n=="Read" && a.is_empty() => T::Base(Ty::Input),
                        _ => return Err(error("a Console is `Console<Write>` or `Console<Read>`")),
                    },
                    "Mldsa87Signer" if args.is_empty() => T::Base(Ty::Host(super::host::Host::Mldsa87Signer)),
                    "TlsSigner" if args.is_empty() => T::Base(Ty::Host(super::host::Host::TlsSigner)),
                    "Signer" => { if !args.is_empty() { return Err(error("a Signer takes no arguments: its role is the grant's (`use = \"sign/witchy-2/ROLE\"`)")); } T::Base(Ty::Host(super::host::Host::Signer)) },
                    "SecretStore" => { if !args.is_empty() { return Err(error("scalar/capability type cannot take arguments")); } T::Base(Ty::Host(super::host::Host::SecretStore)) },
                    // A bare `Secret` can be both revealed and used to sign.
                    "Secret" if args.is_empty() => T::Base(Ty::Host(super::host::Host::Secret(super::host::Right::All))),
                    "Secret" => match args.as_slice() {
                        [a::Type::Named(right,inner)] if inner.is_empty() => T::Base(Ty::Host(super::host::Host::secret(right)
                            .ok_or_else(|| error("a Secret has one right: `Secret<Reveal>` or `Secret<Seal>`"))?)),
                        _ => return Err(error("a Secret has one right: `Secret<Reveal>` or `Secret<Seal>`")),
                    },
                    // The book's bare `Dir`: both rights, standing in for either.
                    "Dir" if args.is_empty() => T::Base(Ty::Host(super::host::Host::Dir(super::host::Right::All))),
                    "Dir" | "File" => match args.as_slice() {
                        [a::Type::Named(right,inner)] if inner.is_empty() => T::Base(Ty::Host(super::host::Host::named(name,right)
                            .ok_or_else(|| error("a Dir or File has one right: `Dir<Read>`, `Dir<Write>`, `File<Read>` or `File<Write>`"))?)),
                        _ => return Err(error("a Dir or File has one right: `Dir<Read>`, `Dir<Write>`, `File<Read>` or `File<Write>`")),
                    },
                    "str" if args.is_empty() => T::Str,
                    "str" => return Err(error("str takes no type arguments")),
                    "*const" | "*mut" => {
                        let [element] = args.as_slice() else { return Err(error("a pointer takes one stored type")); };
                        let kind = if name == "*const" { PointerKind::Const } else { PointerKind::Mut };
                        T::Pointer(kind, Box::new(self.resolve_inner(element, params, depth + 1, visits)?))
                    },
                    "Box" if !self.names.contains_key(name) && !self.sum_names.contains_key(name) && !self.aliases.contains_key(name) => {
                        let [element] = args.as_slice() else { return Err(error("Box takes one stored type")); };
                        T::OwnedBox(Box::new(self.resolve_inner(element, params, depth + 1, visits)?))
                    },
                    _ if super::logical_body::Ghost::named(name).is_some() && !self.names.contains_key(name) && !self.sum_names.contains_key(name) && !self.aliases.contains_key(name) => {
                        let [element] = args.as_slice() else { return Err(error(format!("{name} takes one element type: `{name}<T>`"))); };
                        T::Token(super::logical_body::Ghost::named(name).expect("guarded"), Box::new(self.resolve_inner(element, params, depth + 1, visits)?))
                    },
                    "Allocation" => { let [t] = args.as_slice() else { return Err(error("Allocation requires one concrete element type")); };
                        T::Allocation(Box::new(self.resolve_inner(t, params, depth+1, visits)?)) },
                    "Result" => { let [ok,err] = args.as_slice() else { return Err(error("Result requires two concrete arm types")); };
                        T::Result(Box::new(self.resolve_inner(ok,params,depth+1,visits)?), Box::new(self.resolve_inner(err,params,depth+1,visits)?)) },
                    _ if self.aliases.contains_key(name) => { let (generics,body)=&self.aliases[name];
                        if args.len()!=generics.len() { return Err(error("type alias argument count mismatch")); }
                        let args=args.iter().map(|a| self.resolve_inner(a,params,depth+1,visits)).collect::<Result<Vec<_>>>()?;
                        // The body is read against the alias's own parameters, then they are replaced by the arguments.
                        // A cycle of aliases runs into the depth limit.
                        let mut own=generics.iter().cloned().enumerate().map(|(i,n)|(n,i)).collect();
                        self.output_slots(name, &mut own);
                        let body=self.resolve_inner(body,Parameters::Indexed(&own),depth+1,visits)?;
                        if self.formation.is_some() || self.opaque_aliases.contains_key(name) { T::Alias(Box::new((name.clone(), args, body))) }
                        else { Self::instantiate(body,&args) } },
                    _ if self.sum_names.contains_key(name) => { let id = self.sum_names[name];
                        if args.len() != self.sum_definitions[id].parameters.len() { return Err(error("sum type argument count mismatch")); }
                        T::Sum(id, args.iter().map(|a| self.resolve_inner(a,params,depth+1,visits)).collect::<Result<_>>()?) },
                    _ => { let id = *self.names.get(name).ok_or_else(|| self.unknown_type(name, source))?;
                        if args.len() != self.definitions[id].parameters.len() { return Err(error("record type argument count mismatch")); }
                        T::Record(id, args.iter().map(|a| self.resolve_inner(a,params,depth+1,visits)).collect::<Result<_>>()?) },
                }}
            },
            a::Type::Array { element, length } => T::Array(Box::new(self.resolve_inner(element,params,depth+1,visits)?), *length),
            a::Type::Record(fields) => { let mut fields=fields.iter().map(|(n,t)| Ok((n.clone(),self.resolve_inner(t,params,depth+1,visits)?))).collect::<Result<Vec<_>>>()?;
                fields.sort_by(|a,b| a.0.cmp(&b.0)); T::Anonymous(fields) },
            a::Type::Union(variants) => { let mut variants=variants.iter().map(|(n,t)| Ok((n.clone(),match t { Some(t)=>self.resolve_inner(t,params,depth+1,visits)?, None=>T::Base(Ty::Unit) }))).collect::<Result<Vec<_>>>()?;
                variants.sort_by(|a,b| a.0.cmp(&b.0)); T::Union(variants) },
            a::Type::Borrow { mutable: false, inner, .. } => T::Shared(Box::new(self.resolve_inner(inner,params,depth+1,visits)?)),
            a::Type::Borrow { inner, .. } => T::Unique(Box::new(self.resolve_inner(inner,params,depth+1,visits)?)),
            a::Type::Slice(element) => T::Slice(Box::new(self.resolve_inner(element,params,depth+1,visits)?)),
        })
    }
    /// Whether record `start`'s fields reach `start` again through what is held inline: records,
    /// sums, arrays, Results, anonymous records and unions, with type arguments put in place.
    /// An Allocation or reference has a fixed-size pointer, so the search stops there.
    fn holds_itself(&self, start: usize) -> bool {
        use TemplateType as T;
        let mut pending: Vec<TemplateType> = self.definitions[start].fields.iter().map(|(_, t)| t.clone()).collect();
        let (mut records, mut sums) = (BTreeSet::new(), BTreeSet::new());
        let mut visits = 0;
        while let Some(t) = pending.pop() {
            visits += 1;
            if visits > 4096 { return false; }
            match t {
                T::Alias(alias) => pending.push(Self::instantiate(alias.2, &alias.1)),
                T::Record(id, args) => {
                    if id == start { return true; }
                    if records.insert(id) { pending.extend(self.definitions[id].fields.iter().map(|(_, f)| Self::instantiate(f.clone(), &args))); }
                }
                T::Sum(id, args) => if sums.insert(id) { pending.extend(self.sum_definitions[id].variants.iter().map(|(_, v)| Self::instantiate(v.clone(), &args))); },
                T::Array(e, _) => pending.push(*e),
                T::Result(a, b) | T::ArrayBy(a, b) => { pending.push(*a); pending.push(*b); }
                T::Scalar(_) | T::SizeOp(_) | T::AssociatedSize(_) => {}
                T::Anonymous(fields) | T::Union(fields) => pending.extend(fields.into_iter().map(|(_, f)| f)),
                T::Base(_) | T::Param(_) | T::Allocation(_) | T::Pointer(_, _) | T::Token(_, _) | T::OwnedBox(_) | T::Shared(_) | T::Unique(_) | T::Slice(_) | T::Str => {}
            }
        }
        false
    }
    /// Whether a declared record holds a reference of its own, in its fields or in a record or
    /// sum it holds, and not only through its type parameters.
    fn template_holds_reference(&self, start: usize) -> bool {
        use TemplateType as T;
        let mut pending: Vec<TemplateType> = self.definitions[start].fields.iter().map(|(_, t)| t.clone()).collect();
        let (mut records, mut sums) = (BTreeSet::new(), BTreeSet::new());
        let mut visits = 0;
        while let Some(t) = pending.pop() {
            visits += 1;
            if visits > 4096 { return true; }
            match t {
                T::Alias(alias) => pending.push(Self::instantiate(alias.2, &alias.1)),
                T::Shared(_) | T::Unique(_) => return true,
                T::Record(id, args) => { pending.extend(args); if records.insert(id) { pending.extend(self.definitions[id].fields.iter().map(|(_, f)| f.clone())); } }
                T::Sum(id, args) => { pending.extend(args); if sums.insert(id) { pending.extend(self.sum_definitions[id].variants.iter().map(|(_, v)| v.clone())); } }
                T::Array(e, _) | T::Allocation(e) | T::OwnedBox(e) | T::Pointer(_, e) | T::Token(_, e) | T::Slice(e) => pending.push(*e),
                T::Result(a, b) | T::ArrayBy(a, b) => { pending.push(*a); pending.push(*b); }
                T::Scalar(_) | T::SizeOp(_) | T::AssociatedSize(_) => {}
                T::Anonymous(fields) | T::Union(fields) => pending.extend(fields.into_iter().map(|(_, f)| f)),
                T::Base(_) | T::Param(_) | T::Str => {}
            }
        }
        false
    }
    fn instantiate(t: TemplateType, args: &[TemplateType]) -> TemplateType {
        use TemplateType as T;
        match t {
            // During the finite-layout walk an output slot stays symbolic.
            T::Param(i) => args.get(i).cloned().unwrap_or(T::Param(i)),
            T::Alias(alias) => {
                let (name, inner, body) = *alias;
                T::Alias(Box::new((name, inner.into_iter().map(|t| Self::instantiate(t,args)).collect(), body)))
            }
            T::Record(id,inner) => T::Record(id,inner.into_iter().map(|t| Self::instantiate(t,args)).collect()),
            T::Sum(id,inner) => T::Sum(id,inner.into_iter().map(|t| Self::instantiate(t,args)).collect()),
            T::Pointer(kind, e) => T::Pointer(kind, Box::new(Self::instantiate(*e,args))),
            T::OwnedBox(e) => T::OwnedBox(Box::new(Self::instantiate(*e,args))),
            T::Allocation(e) => T::Allocation(Box::new(Self::instantiate(*e,args))),
            T::Token(kind, e) => T::Token(kind, Box::new(Self::instantiate(*e,args))),
            T::Shared(e) => T::Shared(Box::new(Self::instantiate(*e,args))),
            T::Unique(e) => T::Unique(Box::new(Self::instantiate(*e,args))),
            T::Slice(e) => T::Slice(Box::new(Self::instantiate(*e,args))),
            T::Array(e,n) => T::Array(Box::new(Self::instantiate(*e,args)),n),
            T::ArrayBy(e,n) => T::ArrayBy(Box::new(Self::instantiate(*e,args)),Box::new(Self::instantiate(*n,args))),
            T::SizeOp(term) => {
                let (op, left, right) = *term;
                T::SizeOp(Box::new((op, Self::instantiate(left, args), Self::instantiate(right, args))))
            }
            T::AssociatedSize(term) => {
                let (of, name, inputs, item) = *term;
                let inputs = inputs.into_iter().map(|t| Self::instantiate(t, args)).collect();
                T::AssociatedSize(Box::new((Self::instantiate(of, args), name, inputs, item)))
            }
            T::Scalar(term) => {
                let (form, inputs) = *term;
                let inputs = inputs.into_iter().map(|t| Self::instantiate(t,args)).collect();
                T::Scalar(Box::new((form, inputs)))
            }
            T::Result(a,b) => T::Result(Box::new(Self::instantiate(*a,args)),Box::new(Self::instantiate(*b,args))),
            T::Anonymous(fields) => T::Anonymous(fields.into_iter().map(|(n,t)|(n,Self::instantiate(t,args))).collect()),
            T::Union(variants) => T::Union(variants.into_iter().map(|(n,t)|(n,Self::instantiate(t,args))).collect()),
            t => t,
        }
    }
    fn roles(&self, id: usize, params: &[Role], stack: &mut BTreeSet<usize>, depth: usize, visits: &mut usize) -> Result<Role> {
        // A record met inside itself is valid only behind an allocation, where its shape does not matter.
        if !stack.insert(id) { return Ok(Role { leaves: 1, owners: 1 }); }
        let fields = &self.definitions[id].fields;
        if fields.is_empty() || fields.len()>32 { return Err(error(format!("aggregate shape limit: a record has 1 to 32 fields, and this one has {}", fields.len()))); }
        let mut names = BTreeSet::new(); let mut role = Role { leaves: 0, owners: 0 };
        for (name, ty) in fields {
            if !names.insert(name) { return Err(error(format!("duplicate aggregate field: `{name}` is declared twice"))); }
            let field = self.role(ty,params,stack,depth,visits)?;
            role.leaves += field.leaves; role.owners += field.owners;
            if role.leaves>MOST_SLOTS { return Err(error(SLOTS)); }
        }
        // A record marked `!Copy` counts as an owner even with plain fields.
        if self.definitions[id].unique { role.owners = role.owners.max(1); }
        stack.remove(&id); Ok(role)
    }
    fn role(&self, ty: &TemplateType, params: &[Role], stack: &mut BTreeSet<usize>, depth: usize, visits: &mut usize) -> Result<Role> {
        *visits+=1; if depth>16 || *visits>4096 { return Err(error("record template complexity limit")); }
        use TemplateType as T;
        match ty {
            T::Base(Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) => Ok(Role { leaves: 1, owners: 0 }),
            // A capability may sit in a record, which then holds that authority: the record is not
            // Copy, so the authority is moved, never duplicated, and no source can make a capability.
            T::Base(Ty::Console | Ty::Input | Ty::Allocator | Ty::Host(_)) => Ok(Role { leaves: 1, owners: 0 }),
            T::Alias(alias) => {
                let roles = alias.1.iter().map(|arg| self.role(arg, params, stack, depth+1, visits)).collect::<Result<Vec<_>>>()?;
                self.role(&alias.2, &roles, stack, depth+1, visits)
            }
            T::Param(id) => Ok(params.get(*id).copied().unwrap_or(Role { leaves: 1, owners: 1 })),
            T::Pointer(_, _) => Ok(Role { leaves: 1, owners: 0 }),
            T::Allocation(element) | T::OwnedBox(element) => { self.role(element,params,stack,depth+1,visits)?; Ok(Role { leaves: 1, owners: 1 }) },
            // A field that holds a token is a ghost field (OWNERSHIP-DESIGN §5): erased, no
            // slot, and linear like an owner, so the record is moved and taken apart, never
            // copied or dropped, and an array does not hold one.
            T::Token(_, element) => { self.role(element,params,stack,depth+1,visits)?; Ok(Role { leaves: 0, owners: 1 }) },
            T::Record(id,args) => { let args = args.iter().map(|t| self.role(t,params,stack,depth+1,visits)).collect::<Result<Vec<_>>>()?;
                self.roles(*id,&args,stack,depth+1,visits) },
            T::Scalar(_) | T::SizeOp(_) | T::AssociatedSize(_) => Ok(Role { leaves: 0, owners: 0 }),
            T::ArrayBy(element, _) => {
                // Each legal layout has at least one element. Its
                // concrete count is checked when substituting the slots.
                let item = self.role(element, params, stack, depth+1, visits)?;
                if item.owners != 0 { return Err(error("arrays require Copy elements without ownership")); }
                Ok(item)
            }
            T::Array(element,n) if *n > 256 && matches!(**element, T::Base(Ty::Unsigned(Scalar::U8))) => {
                let words = byte_words(Ty::Unsigned(Scalar::U8), *n).ok_or_else(|| error(ARRAY_LENGTH))?;
                Ok(Role { leaves: words as usize, owners: 0 })
            },
            T::Array(element,n) if (1..=256).contains(n) => { let element=self.role(element,params,stack,depth+1,visits)?;
                if element.owners!=0 { return Err(error("arrays require Copy elements without ownership")); }
                let leaves=element.leaves * *n as usize;
                // Indexed in place, an array lives in the frame (concrete.rs).
                if leaves>MOST_SLOTS { return Err(error("an array holds at most 256 numbers")); } Ok(Role { leaves, owners: 0 }) },
            T::Anonymous(fields) => { let mut role=Role { leaves: 0, owners: 0 };
                for (_,t) in fields { let field=self.role(t,params,stack,depth+1,visits)?; role.leaves+=field.leaves; role.owners+=field.owners; }
                if role.leaves>MOST_SLOTS { return Err(error(SLOTS)); } Ok(role) },
            T::Base(Ty::Unit) => Ok(Role { leaves: 0, owners: 0 }),
            T::Result(ok,err) => { let mut role=Role { leaves: 1, owners: 0 };
                for arm in [ok,err] { let arm=self.role(arm,params,stack,depth+1,visits)?; role.leaves+=arm.leaves; role.owners+=arm.owners; }
                if role.leaves>MOST_SLOTS { return Err(error(SLOTS)); } Ok(role) },
            T::Union(variants) => { let mut role=Role { leaves: 1, owners: 0 };
                for (_,arm) in variants { let arm=self.role(arm,params,stack,depth+1,visits)?; role.leaves+=arm.leaves; role.owners+=arm.owners; }
                if role.leaves>MOST_SLOTS { return Err(error(SLOTS)); } Ok(role) },
            T::Sum(id,args) => {
                // A sum met inside itself is valid only behind an allocation, where its shape does not matter.
                let key=*id+(1<<40);
                if stack.contains(&key) { return Ok(Role { leaves: 1, owners: 1 }); }
                let args = args.iter().map(|t| self.role(t,params,stack,depth+1,visits)).collect::<Result<Vec<_>>>()?;
                stack.insert(key);
                let mut role=Role { leaves: 1, owners: 0 };
                for (_,arm) in &self.sum_definitions[*id].variants { let arm=self.role(arm,&args,stack,depth+1,visits)?; role.leaves+=arm.leaves; role.owners+=arm.owners; }
                stack.remove(&key);
                if role.leaves>MOST_SLOTS { return Err(error(SLOTS)); } Ok(role) },
            // A `&` field makes the record a view: a value that lives in locals and keeps what
            // it was made from lent. What it points at is judged where the type is made.
            // A `&[T]` field: address and count, and the record is a view (docs/design-slices.md).
            T::Shared(inner) | T::Unique(inner) if matches!(**inner, T::Slice(_) | T::Str) => Ok(Role { leaves: 2, owners: 0 }),
            // A `&mut` field makes the record a unique loan holder: it is moved, never copied,
            // and what it points at is reached through it by reborrowing (LIFETIMES-DESIGN §8,
            // stage 5).
            T::Shared(_) | T::Unique(_) => Ok(Role { leaves: 1, owners: 0 }),
            _ => Err(error("record fields require stored values: loans and capabilities are unsupported")),
        }
    }
    pub(super) fn boxed_value(&mut self, element: Ty) -> Result<Ty> {
        Ok(Ty::OwnedBox(self.element_layout_id(element, element == Ty::Unit)?))
    }
    pub(super) fn box_result(&mut self, element: Ty) -> Result<Ty> {
        let owner = self.boxed_value(element)?;
        self.result([owner, element])
    }
    fn element_layout_id(&mut self, element: Ty, direct: bool) -> Result<u32> {
        // A `Box<Waiter>` is a place a `!Move` value is made in (`memory.try_box_with`); storage
        // reached otherwise (an allocation's cells, a raw pointer, a token) moves values in and out.
        if direct && self.immovable_type(element) {
            return Err(error(format!("`{}` is `!Move`: an allocation's cells, a cell or a token move values in and out; a `!Move` value is made in a `let`, a field of another `!Move` record or a `Box` (`memory.try_box_with`)", self.type_name(element).unwrap_or_default())));
        }
        if (!direct || element != Ty::Unit) && !self.immovable_type(element) { self.storable(element)?; }
        // Check even an existing descriptor. Its element may have been a
        // recursive record whose fields were still being resolved when it was first seen.
        if self.authority_in(element, 0) {
            return Err(error("an allocation does not hold a capability, or a value that holds one"));
        }
        if let Some(id) = self.element_layouts.iter().position(|b| b.element == element && b.direct == direct) {
            return Ok(id as u32);
        }
        let id = self.element_layouts.len() as u32;
        self.element_layouts.push(ElementLayout { element, direct });
        self.order.push(LayoutEntry::Element(id));
        Ok(id)
    }

    fn materialize(&mut self, ty: &TemplateType, params: &[Ty]) -> Result<Ty> {
        use TemplateType as T;
        match ty {
            T::Alias(alias) => {
                let args = alias.1.iter().map(|arg| self.materialize(arg, params)).collect::<Result<Vec<_>>>()?;
                let expanded = self.data_arguments(&alias.0, &args)?.unwrap_or(args);
                let hidden = self.materialize(&alias.2, &expanded)?;
                if let Some(&owner) = self.opaque_aliases.get(&alias.0) {
                    return Ok(self.opaque_return(owner, expanded, hidden));
                }
                Ok(hidden)
            }
            T::Base(t) => Ok(*t),
            T::Param(id) => params.get(*id).copied().ok_or_else(|| error("unbound semantic type parameter has no concrete type")),
            T::Record(id,args) => { let args=args.iter().map(|t| self.materialize(t,params)).collect::<Result<Vec<_>>>()?; self.record(*id,&args) },
            T::Pointer(kind, element) => {
                let element = self.materialize(element, params)?;
                self.pointer_to(*kind, element)
            }
            T::OwnedBox(element) => {
                let element = self.materialize(element, params)?;
                self.boxed_value(element)
            }
            T::Allocation(element) => {
                let element = self.materialize(element, params)?;
                Ok(Ty::Allocation(self.element_layout_id(element, true)?))
            }
            T::Token(kind, element) => {
                let element = self.materialize(element, params)?;
                self.token(*kind, element)
            }
            T::Array(element,n) => { let element=self.materialize(element,params)?; self.array(element,*n) },
            T::ArrayBy(element, length) => {
                let element = self.materialize(element, params)?;
                let term = self.materialize(length, params)?;
                let length = self.extent(term)?;
                self.array_by(element, length)
            }
            T::SizeOp(term) => {
                let left = self.materialize(&term.1, params)?;
                let right = self.materialize(&term.2, params)?;
                self.apply_size(term.0, left, right)
            }
            T::AssociatedSize(term) => {
                let of = self.materialize(&term.0, params)?;
                let inputs = term.2.iter().map(|t| self.materialize(t, params)).collect::<Result<Vec<_>>>()?;
                self.associated_size(of, &term.1, &inputs, &term.3)
            }
            T::Scalar(term) => {
                let mut given = Vec::with_capacity(term.1.len());
                for input in &term.1 { given.push(self.materialize(input, params)?); }
                let form = self.intern_constant(term.0.clone())?;
                self.sub_constant(form, super::impls::IMPL, &given)
            }
            T::Result(ok,err) => { let ok=self.materialize(ok,params)?; let err=self.materialize(err,params)?; self.result([ok,err]) },
            T::Sum(id,args) => { let args=args.iter().map(|t| self.materialize(t,params)).collect::<Result<Vec<_>>>()?; self.declared_sum(*id,&args) },
            // `[T]` behind a reference: a run of initialized elements, which hold no reference.
            T::Shared(inner) | T::Unique(inner) if matches!(**inner, T::Slice(_)) => {
                let T::Slice(element)=&**inner else { unreachable!() };
                let element=self.materialize(element,params)?;
                let Ty::Slice(id)=self.slice_of(element)? else { unreachable!() };
                Ok(Ty::Borrow{mutable:matches!(ty,T::Unique(_)),pointee:super::logical_body::Pointee::Slice(id)}) },
            T::Shared(inner) if matches!(**inner, T::Str) => Ok(self.str_borrow()),
            T::Unique(inner) if matches!(**inner, T::Str) => Err(error("str may only be borrowed as &str")),
            T::Str => Err(error("str is dynamically sized and is used behind a shared reference: &str")),
            T::Slice(_) => Err(error("a slice `[T]` is used behind a reference: `&[T]`")),
            // A reference to a value that holds references (a view, a sum, a record of them) keeps
            // that value's loans while in use; its own lifetime and what the value borrows are
            // told apart by the checker (docs/wasm-references.md, "References to values that
            // hold references").
            T::Shared(inner) => { let inner=self.materialize(inner,params)?;
                Ok(Ty::Borrow{mutable:false,pointee:super::logical_body::Pointee::from_ty(inner).ok_or_else(||error("a reference path has at most 32 layers and cannot address an erased permission or host handle"))?}) },
            T::Unique(inner) => { let inner=self.materialize(inner,params)?;
                if matches!(inner,Ty::Console|Ty::Input|Ty::Allocator|Ty::Host(_)) && inner!=Ty::Host(super::host::Host::Task) { return Err(error("mutable Console/Allocator/Dir/File references are unsupported")); }
                Ok(Ty::Borrow{mutable:true,pointee:super::logical_body::Pointee::from_ty(inner).ok_or_else(||error("a reference path has at most 32 layers and cannot address an erased permission or host handle"))?}) }
            T::Union(variants) => { let variants=variants.iter().map(|(n,t)| Ok((n.clone(),self.materialize(t,params)?))).collect::<Result<Vec<_>>>()?; self.union(variants) },
            T::Anonymous(fields) => { let fields=fields.iter().map(|(n,t)| Ok((n.clone(),self.materialize(t,params)?))).collect::<Result<Vec<_>>>()?; self.anonymous(fields) },
        }
    }
    /// Synthetic anonymous record for packing a mutual-`tailrec` SCC arm's non-unit parameters
    /// in the dispatch loop's local state. Allows any movable parameter type (including capabilities).
    pub fn tail_state_record(&mut self, field_tys: Vec<Ty>) -> Result<Ty> {
        if let Some(&t) = field_tys.iter().find(|&&t| self.immovable_type(t)) {
            return Err(error(format!("`{}` is `!Move` and cannot be passed across a mutually recursive `tailrec` dispatch loop", self.type_name(t).unwrap_or_default())));
        }
        let fields: Vec<(String, Ty)> = field_tys.into_iter().enumerate().map(|(i, ty)| (format!("p{i:04}"), ty)).collect();
        let same = |a: &Aggregate| a.origin.is_none()
            && matches!(&a.kind, Kind::Record(name) if name.is_empty())
            && a.fields.len() == fields.len()
            && a.fields.iter().zip(&fields).all(|(f, (n, t))| f.name == *n && f.ty == *t);
        if let Some(id) = self.aggregates.iter().position(same) { return Ok(Ty::Aggregate(id as u32)); }
        let properties = self.combine(fields.iter().map(|(_, t)| *t));
        let concrete = fields.iter().all(|(_, t)| self.concrete(*t));
        let fields = fields.into_iter().map(|(name, ty)| Field { name, ty }).collect();
        let ty = Ty::Aggregate(self.aggregates.len() as u32);
        self.aggregates.push(Aggregate { kind: Kind::Record(String::new()), fields, origin: None, concrete, properties, building: false, recursive: false });
        self.walked_grow();
        self.order.push(LayoutEntry::Value(ty));
        Ok(ty)
    }
    /// Synthetic anonymous sum for a mutual-`tailrec` SCC dispatch loop (up to 255 states).
    pub fn tail_state_sum(&mut self, arms: Vec<Ty>) -> Result<Ty> {
        if arms.is_empty() || arms.len() > 255 {
            return Err(error("a mutually recursive `tailrec` group has at most 255 functions"));
        }
        let names = (0..arms.len()).map(|k| format!("#TailArm{k}")).collect();
        let ty = self.intern_sum(arms, names, None)?;
        let Ty::Sum(id) = ty else { unreachable!() };
        self.sums[id as usize].anonymous = true;
        Ok(ty)
    }
    /// The record with exactly these labelled fields. Label order does not matter and there is one per shape.
    pub fn anonymous(&mut self, mut fields: Vec<(String,Ty)>) -> Result<Ty> {
        if fields.first().is_some_and(|(n,_)| n=="#row") { self.splice_row(&mut fields,false)?; }
        if let Some((_,t))=fields.iter().find(|(_,t)| self.immovable_type(*t)) {
            return Err(error(format!("`{}` is `!Move`: a tuple or an anonymous record holding one would move it; hold it in a record that says `impl !Move`", self.type_name(*t).unwrap_or_default())));
        }
        fields.sort_by(|a,b| a.0.cmp(&b.0));
        if fields.is_empty() || fields.len()>32 { return Err(error(format!("aggregate shape limit: a record has 1 to 32 fields, and this one has {}", fields.len()))); }
        if let Some(w) = fields.windows(2).find(|w| w[0].0==w[1].0) { return Err(error(format!("duplicate aggregate field: `{}` is given twice", w[0].0))); }
        // A tuple may hold a token itself (what `memory.into_parts` gives): it lives in locals.
        // A tuple may hold a `&mut` as a record field does, as the one holder of its loan: the
        // two parts `split_at_mut` gives are in one.
        for (_,t) in &fields { if !(matches!(t,Ty::Borrow{..}) || self.view(*t) || matches!(t,Ty::Token(..))) { self.storable(*t)?; } }
        let same=|a:&Aggregate| a.origin.is_none() && matches!(&a.kind,Kind::Record(name) if name.is_empty()) && a.fields.len()==fields.len() && a.fields.iter().zip(&fields).all(|(f,(n,t))| f.name==*n && f.ty==*t);
        if let Some(id)=self.aggregates.iter().position(same) { return Ok(Ty::Aggregate(id as u32)); }
        let properties=self.combine(fields.iter().map(|(_,t)|*t)); let concrete=fields.iter().all(|(_,t)|self.concrete(*t));
        let fields=fields.into_iter().map(|(name,ty)| Field { name, ty }).collect();
        let ty=Ty::Aggregate(self.aggregates.len() as u32); self.aggregates.push(Aggregate { kind:Kind::Record(String::new()), fields, origin:None, concrete, properties, building:false, recursive:false }); self.walked_grow();
        self.order.push(LayoutEntry::Value(ty)); Ok(ty)
    }
    /// A nominal wrapper around a hidden representation, specific to a function and
    /// its complete type arguments, including arguments unused by the representation.
    pub fn opaque_return(&mut self, owner: FunctionId, arguments: Vec<Ty>, hidden: Ty) -> Ty {
        if let Some((&id, _)) = self.opaque_returns.iter().find(|(_, key)| key.0 == owner && key.1 == arguments) {
            debug_assert_eq!(self.aggregates[id as usize].fields[0].ty, hidden);
            return Ty::Aggregate(id);
        }
        let id = self.aggregates.len() as u32;
        let concrete = self.concrete(hidden) && arguments.iter().all(|ty| self.concrete(*ty));
        let properties = self.properties(hidden);
        self.aggregates.push(Aggregate {
            kind: Kind::Record(format!("OpaqueReturn#{}", owner.0)),
            fields: vec![Field { name: "#value".into(), ty: hidden }],
            origin: None,
            concrete,
            properties,
            building: false,
            recursive: false,
        });
        self.opaque_returns.insert(id, (owner, arguments));
        let ty = Ty::Aggregate(id);
        self.order.push(LayoutEntry::Value(ty));
        ty
    }

    pub fn named_opaque(&mut self, definition: FunctionId, names: &[String]) -> Result<Option<(String, FunctionId, Ty, Ty)>> {
        let Some(name) = self.opaque_producers.get(&definition.0).cloned() else { return Ok(None); };
        let owner = self.opaque_aliases[&name];
        let arity = self.aliases[&name].0.len();
        if names.len() < arity {
            return Err(error("opaque producer has unresolved associated parameters"));
        }
        let inputs = names[..arity].iter().map(|n| a::Type::Named(n.clone(), Vec::new())).collect();
        let published = self.ty_in(&a::Type::Named(name.clone(), inputs), definition, names)?;
        let (_, _, hidden) = self.opaque_return_parts(published).ok_or_else(|| error("missing opaque alias layout"))?;
        Ok(Some((name, owner, published, hidden)))
    }

    pub fn declare_opaque_traits(&mut self, declaration: FunctionId, function: &str, bounds: sizes::OpaqueContract) {
        self.opaque_names.insert(declaration.0, function.split('@').next().unwrap_or(function).to_string());
        self.opaque_traits.insert(declaration.0, bounds);
    }

    pub fn opaque_trait_bounds(&mut self, ty: Ty, name: &str) -> Result<Vec<OpaqueBound>> {
        let Some((declaration, substitutions, _)) = self.opaque_return_parts(ty) else {
            return Ok(Vec::new());
        };
        let substitutions = substitutions.to_vec();
        let Some(contract) = self.opaque_traits.get(&declaration.0) else { return Ok(Vec::new()) };
        let bounds = contract.specialize(self, &substitutions)?;
        bounds.into_iter().filter(|bound| bound.name == name).map(|mut bound| {
            for input in &mut bound.inputs {
                *input = self.substitute(*input, declaration, &substitutions)?;
            }
            for (_, output) in &mut bound.outputs {
                *output = self.substitute(*output, declaration, &substitutions)?;
            }
            Ok(bound)
        }).collect()
    }

    pub fn opaque_bound(&mut self, ty: Ty, name: &str, inputs: &[Ty]) -> Result<Option<OpaqueBound>> {
        Ok(self.opaque_trait_bounds(ty, name)?.into_iter().find(|bound| bound.inputs == inputs))
    }

    pub fn opaque_trait_representation(&self, mut ty: Ty, name: &str) -> Option<Ty> {
        while let Some((declaration, _, hidden)) = self.opaque_return_parts(ty) {
            if !self.opaque_traits.get(&declaration.0).is_some_and(|c| c.heads.iter().any(|bound| bound.name == name)) {
                return None;
            }
            ty = hidden;
        }
        Some(ty)
    }

    pub fn opaque_return_parts(&self, ty: Ty) -> Option<(FunctionId, &[Ty], Ty)> {
        let Ty::Aggregate(id) = ty else { return None };
        let (declaration, arguments) = self.opaque_returns.get(&id)?;
        Some((*declaration, arguments, self.aggregates[id as usize].fields[0].ty))
    }

    /// A trait method's public signature substitutes the opaque Self, while the
    /// selected implementation substitutes its representation. Verify that the
    /// difference consists only of transparent single-field wrappers around Self.
    pub fn same_opaque_representation(&self, public: Ty, concrete: Ty, receiver: Ty) -> bool {
        let mut wrappers = Vec::new();
        let mut current = receiver;
        while let Some((_, _, hidden)) = self.opaque_return_parts(current) {
            wrappers.push((current, hidden));
            current = hidden;
        }
        let mut pending = vec![(public, concrete)];
        let mut seen = std::collections::HashSet::new();
        while let Some((public, concrete)) = pending.pop() {
            if public == concrete || !seen.insert((public, concrete)) {
                continue;
            }
            if let Some((_, inner)) = wrappers.iter().find(|(outer, _)| *outer == public) {
                pending.push((*inner, concrete));
                continue;
            }
            match (public, concrete) {
                (Ty::Borrow { mutable: left, pointee: a }, Ty::Borrow { mutable: right, pointee: b })
                    if left == right => pending.push((a.ty(), b.ty())),
                (Ty::Pointer(left, a), Ty::Pointer(right, b)) if left == right =>
                    pending.push((self.element_layouts[a as usize].element, self.element_layouts[b as usize].element)),
                (Ty::OwnedBox(a), Ty::OwnedBox(b)) | (Ty::Allocation(a), Ty::Allocation(b)) => {
                    let (a, b) = (&self.element_layouts[a as usize], &self.element_layouts[b as usize]);
                    if a.direct != b.direct { return false; }
                    pending.push((a.element, b.element));
                }
                (Ty::Slice(a), Ty::Slice(b)) if !self.is_str(a) && !self.is_str(b) =>
                    pending.push((self.slice_element(a), self.slice_element(b))),
                (Ty::Aggregate(a), Ty::Aggregate(b)) => {
                    let (a, b) = (&self.aggregates[a as usize], &self.aggregates[b as usize]);
                    match (&a.kind, &b.kind) {
                        (Kind::Record(a), Kind::Record(b)) if a == b => {}
                        (Kind::Array(_, a), Kind::Array(_, b)) if a == b => {}
                        _ => return false,
                    }
                    if a.fields.len() != b.fields.len() { return false; }
                    for (a, b) in a.fields.iter().zip(&b.fields) {
                        if a.name != b.name { return false; }
                        pending.push((a.ty, b.ty));
                    }
                }
                (Ty::Sum(a), Ty::Sum(b)) => {
                    let (a, b) = (&self.sums[a as usize], &self.sums[b as usize]);
                    if a.anonymous != b.anonymous || a.names != b.names
                        || a.origin.as_ref().map(|(id, _)| id) != b.origin.as_ref().map(|(id, _)| id) {
                        return false;
                    }
                    pending.extend(a.arms.iter().copied().zip(b.arms.iter().copied()));
                }
                _ => return false,
            }
        }
        true
    }

    /// A brand new at one opening: a record of no fields that no source can name, Copy and of no
    /// size. Equal only to itself.
    pub fn brand(&mut self, origin: String) -> Ty {
        let ty=Ty::Aggregate(self.aggregates.len() as u32);
        let name=format!("Brand#{}",self.brands.len());
        self.aggregates.push(Aggregate { kind:Kind::Record(name), fields:Vec::new(), origin:None, concrete:true, properties:self.combine(std::iter::empty()), building:false, recursive:false }); self.walked_grow();
        // Not in `order`: a brand is a type argument only, never a value laid out in memory.
        self.brands.push((ty, origin)); ty
    }
    /// The brand of the opening at this place (function, source offset): the same however often
    /// it is read.
    pub fn brand_at(&mut self, site: (u32, usize), origin: String) -> Ty {
        if let Some(t) = self.brand_sites.get(&site) { return *t; }
        let t = self.brand(origin); self.brand_sites.insert(site, t); t
    }
    /// What an opening's brand came from (`roads`), when `t` is a brand.
    pub fn brand_origin(&self, t: Ty) -> Option<&str> { self.brands.iter().find(|(b,_)| *b==t).map(|(_,o)| o.as_str()) }
    /// `t` with every brand in it, at any depth, the one brand all are lowered as once checking
    /// is done (`Option<Node<Brand#3>>` becomes `Option<Node<Brand#0>>`).
    pub fn erased_brand(&mut self, t: Ty) -> Result<Ty> {
        if self.brands.is_empty() { return Ok(t); }
        self.erase_inner(t, 0)
    }
    pub(super) fn mentions_brand(&self, t: Ty, depth: usize) -> bool {
        // Past the limit, say it may: `erase_inner` then refuses rather than keeping a brand.
        if depth > 16 { return true; }
        if self.brand_origin(t).is_some() { return true; }
        match t {
            Ty::Borrow{pointee,..}=>self.mentions_brand(pointee.ty(),depth+1),
            Ty::Pointer(_, i) | Ty::OwnedBox(i) | Ty::Allocation(i) | Ty::Token(_, i)=>self.mentions_brand(self.element_layouts[i as usize].element,depth+1),
            Ty::Slice(i)=>self.mentions_brand(self.slice_element(i),depth+1),
            Ty::Aggregate(i) if self.opaque_returns.contains_key(&i) => {
                let (_, arguments, hidden) = self.opaque_return_parts(t).expect("opaque aggregate");
                arguments.iter().copied().chain(std::iter::once(hidden))
                    .any(|ty| self.mentions_brand(ty, depth + 1))
            }
            Ty::Aggregate(i)=>{let a=&self.aggregates[i as usize]; match (&a.origin,&a.kind) {
                (Some((_,args)),_)=>args.iter().any(|t|self.mentions_brand(*t,depth+1)),
                (None,Kind::Array(e,_))=>self.mentions_brand(*e,depth+1),
                (None,_)=>a.fields.iter().any(|f|self.mentions_brand(f.ty,depth+1)) }},
            Ty::Sum(i)=>{let s=&self.sums[i as usize]; s.origin.as_ref().is_some_and(|(_,args)|args.iter().any(|t|self.mentions_brand(*t,depth+1))) || (s.origin.is_none() && s.arms.iter().any(|t|self.mentions_brand(*t,depth+1)))},
            _=>false,
        }
    }
    fn erase_inner(&mut self, t: Ty, depth: usize) -> Result<Ty> {
        if self.brand_origin(t).is_some() { return Ok(self.brands[0].0); }
        if !self.mentions_brand(t, 0) { return Ok(t); }
        // A type nested deeper than this is refused, not left with its brands (review).
        if depth > 16 { return Err(error("a type nests brands too deeply to erase")); }
        Ok(match t {
            Ty::Borrow{mutable,pointee}=>{let inner=self.erase_inner(pointee.ty(),depth+1)?; match super::logical_body::Pointee::from_ty(inner) { Some(pointee)=>Ty::Borrow{mutable,pointee}, None=>t }},
            Ty::Pointer(kind, i) => {
                let element = self.erase_inner(self.element_layouts[i as usize].element,depth+1)?;
                self.pointer_to(kind, element)?
            }
            Ty::OwnedBox(i) => {
                let element = self.erase_inner(self.element_layouts[i as usize].element,depth+1)?;
                Ty::OwnedBox(self.element_layout_id(element, element == Ty::Unit)?)
            }
            Ty::Allocation(i) => {
                let element = self.erase_inner(self.element_layouts[i as usize].element,depth+1)?;
                Ty::Allocation(self.element_layout_id(element, self.element_layouts[i as usize].direct)?)
            }
            Ty::Token(kind, i) => {
                let element = self.erase_inner(self.element_layouts[i as usize].element,depth+1)?;
                self.token(kind, element)?
            }
            Ty::Slice(i) if self.is_str(i) => t,
            Ty::Slice(i)=>{let e=self.erase_inner(self.slice_element(i),depth+1)?; self.slice_of(e)?},
            Ty::Aggregate(i) if self.opaque_returns.contains_key(&i) => {
                let (_, arguments) = &self.opaque_returns[&i];
                let arguments = arguments.clone();
                let arguments = arguments.into_iter().map(|ty| self.erase_inner(ty, depth + 1))
                    .collect::<Result<Vec<_>>>()?;
                let hidden = self.erase_inner(self.aggregates[i as usize].fields[0].ty, depth + 1)?;
                let declaration = self.opaque_returns[&i].0;
                self.opaque_return(declaration, arguments, hidden)
            }
            Ty::Aggregate(i)=>{let a=&self.aggregates[i as usize];let (origin,kind)=(a.origin.clone(),a.kind.clone());
                if let Some((id,args))=origin {let args=args.into_iter().map(|t|self.erase_inner(t,depth+1)).collect::<Result<Vec<_>>>()?;self.record(id,&args)?}
                else if let Kind::Array(e,n)=kind {let e=self.erase_inner(e,depth+1)?;self.array_by(e,n)?}
                // An anonymous record (a tuple is one): rebuilt by its labels (review: a brand inside
                // `(Row<G>, Bool)` made an instance per opening).
                else {let fields=self.aggregates[i as usize].fields.clone();let fields=fields.into_iter().map(|f|Ok((f.name,self.erase_inner(f.ty,depth+1)?))).collect::<Result<Vec<_>>>()?;self.anonymous(fields)?}},
            Ty::Sum(i)=>{let sum=&self.sums[i as usize];let (origin,arms)=(sum.origin.clone(),sum.arms.clone());
                if let Some((id,args))=origin {let args=args.into_iter().map(|t|self.erase_inner(t,depth+1)).collect::<Result<Vec<_>>>()?;self.declared_sum(id,&args)?}
                else if sum.anonymous {let names=sum.names.clone();let variants=names.into_iter().zip(arms).map(|(n,t)|Ok((n,self.erase_inner(t,depth+1)?))).collect::<Result<Vec<_>>>()?;self.union(variants)?}
                else if arms.len()==2 {let a=self.erase_inner(arms[0],depth+1)?;let b=self.erase_inner(arms[1],depth+1)?;self.result([a,b])?}
                else {return Err(error("a sum holding a brand has no way to be rebuilt without it"))}},
            _=>t,
        })
    }
    pub fn is_anonymous(&self,t:Ty)->bool { self.opaque_return_parts(t).is_none() && self.get(t).is_some_and(|a| a.origin.is_none() && matches!(a.kind,Kind::Record(_))) }
    pub fn ty(&mut self, source:&a::Type)->Result<Ty> { self.ty_in(source,FunctionId(u32::MAX),&[]) }
    pub fn ty_in(&mut self, source:&a::Type, owner:FunctionId, names:&[String])->Result<Ty> {
        if let a::Type::Named(name, args) = source
            && let Some(head) = name.strip_prefix("Witchy#")
            && args.is_empty() && (head.starts_with("U64#") || head.starts_with("Bool#")) {
            let c = Constant::read(head, 0, owner)?;
            return self.intern_constant(c);
        }
        let resolved = self.resolve_inner(source, Parameters::Names(names), 0, &mut 0)?;
        self.in_scope(resolved, owner, names)
    }

    /// `impl Hash for str` names a dynamically sized receiver. Choose
    /// the reference form before materialization. A failed layout may
    /// already have interned the record or sum for recursive uses. Only
    /// a fresh header trial can read that declaration again.
    pub fn impl_receiver(&mut self, source: &a::Type, names: &[String]) -> Result<Ty> {
        let resolved = self.resolve_inner(source, Parameters::Names(names), 0, &mut 0)?;
        let owner = super::impls::IMPL;
        if matches!(resolved, TemplateType::Str | TemplateType::Slice(_)) {
            let reference = TemplateType::Shared(Box::new(resolved));
            let Ty::Borrow { pointee, .. } = self.in_scope(reference, owner, names)? else { unreachable!() };
            return Ok(pointee.ty());
        }
        self.in_scope(resolved, owner, names)
    }

    fn in_scope(&mut self, resolved: TemplateType, owner: FunctionId, names: &[String]) -> Result<Ty> {
        let parameter = |i: usize| self.parameter_type(owner, i, names);
        match resolved {
            TemplateType::Base(ty) => Ok(ty),
            TemplateType::Param(index) => Ok(parameter(index)),
            _ if names.is_empty() => self.materialize(&resolved, &[]),
            _ => {
                let args = (0..names.len()).map(parameter).collect::<Vec<_>>();
                self.materialize(&resolved, &args)
            }
        }
    }
    pub fn parameter_name_available(&self,name:&str)->bool { !reserved(name)&&!self.names.contains_key(name)&&!self.aliases.contains_key(name)&&!self.sum_names.contains_key(name)&&!self.variants.contains_key(name) }
    /// The same, apart from variant names: a type parameter is written where types are, a
    /// variant where values are (check.rs asks for the variants of the parameter's own file).
    pub fn parameter_name_free_of_types(&self,name:&str)->bool { !reserved(name)&&!self.names.contains_key(name)&&!self.aliases.contains_key(name)&&!self.sum_names.contains_key(name) }
    /// Whether a value of this type holds a `&mut` reference.
    /// Whether two types written in one function's signature are the same type inside that
    /// function. Its type parameters are opaque there: one is equal only to itself.
    fn same_inside(&self, a: Ty, b: Ty, depth: u32) -> bool {
        if a == b { return true; }
        // Past a fixed depth the answer is the careful one.
        if depth > 16 { return true; }
        let all = |this: &Self, xs: Vec<Ty>, ys: Vec<Ty>| xs.len() == ys.len() && xs.into_iter().zip(ys).all(|(x, y)| this.same_inside(x, y, depth + 1));
        match (a, b) {
            (Ty::Pointer(left, i), Ty::Pointer(right, j)) => left == right && self.same_inside(self.element_layouts[i as usize].element, self.element_layouts[j as usize].element, depth + 1),
            (Ty::Token(left, i), Ty::Token(right, j)) => left == right && self.same_inside(self.element_layouts[i as usize].element, self.element_layouts[j as usize].element, depth + 1),
             (Ty::OwnedBox(i), Ty::OwnedBox(j)) | (Ty::Allocation(i), Ty::Allocation(j)) => self.element_layouts[i as usize].direct == self.element_layouts[j as usize].direct && self.same_inside(self.element_layouts[i as usize].element, self.element_layouts[j as usize].element, depth + 1),
            (Ty::Aggregate(i), Ty::Aggregate(j)) => {
                match (self.opaque_returns.get(&i), self.opaque_returns.get(&j)) {
                    (Some((left, left_args)), Some((right, right_args))) =>
                        return left == right && all(self, left_args.clone(), right_args.clone()),
                    (Some(_), None) | (None, Some(_)) => return false,
                    (None, None) => {}
                }
                let (x, y) = (&self.aggregates[i as usize], &self.aggregates[j as usize]);
                if let (Kind::Array(a, n), Kind::Array(b, m)) = (&x.kind, &y.kind) {
                    // A surrounding predicate can equate open lengths.
                    return (!matches!((n,m), (Extent::Fixed(l),Extent::Fixed(r)) if l != r))
                        && self.same_inside(*a, *b, depth + 1);
                }
                match (&x.origin, &y.origin) {
                    (Some((left, xs)), Some((right, ys))) => left == right && all(self, xs.clone(), ys.clone()),
                    (None, None) => all(self, x.fields.iter().map(|f| f.ty).collect(), y.fields.iter().map(|f| f.ty).collect()),
                    _ => false,
                }
            }
            (Ty::Sum(i), Ty::Sum(j)) => {
                let (x, y) = (&self.sums[i as usize], &self.sums[j as usize]);
                match (&x.origin, &y.origin) {
                    (Some((left, xs)), Some((right, ys))) => left == right && all(self, xs.clone(), ys.clone()),
                    (None, None) => all(self, x.arms.clone(), y.arms.clone()),
                    _ => false,
                }
            }
            _ => false,
        }
    }
    /// The type parameters a type mentions: in its type arguments and in its parts.
    pub(super) fn parameters_of(&self, t: Ty) -> Vec<Ty> {
        let mut pending = vec![t];
        let mut seen = Vec::new();
        let mut out = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::Param { .. } => out.push(t),
                Ty::Sum(i) => { let sum = &self.sums[i as usize]; pending.extend(sum.arms.iter().copied()); if let Some((_, args)) = &sum.origin { pending.extend(args.iter().copied()); } }
                Ty::Aggregate(i) => {
                    let record = &self.aggregates[i as usize];
                    pending.extend(record.components());
                    if let Some((_, args)) = &record.origin { pending.extend(args.iter().copied()); }
                    if let Some((_, args)) = self.opaque_returns.get(&i) { pending.extend(args.iter().copied()); }
                }
                Ty::OwnedBox(i) | Ty::Allocation(i) | Ty::Token(_, i) => pending.push(self.element_layouts[i as usize].element),
                Ty::Borrow { pointee, .. } => pending.push(pointee.ty()),
                _ => {}
            }
        }
        out
    }
    /// Whether `parameters_of` would find a type parameter that may be given a reference (not
    /// bounded `'static`, `may_borrow`): the same walk, stopping at the first found. Asked of
    /// every signature's result (`check/lifetimes.rs`).
    pub(super) fn mentions_lending_parameter(&self, t: Ty) -> bool {
        match t { Ty::Param { .. } => return self.may_borrow(t), Ty::Sum(_) | Ty::Aggregate(_) | Ty::OwnedBox(_) | Ty::Allocation(_) | Ty::Token(..) | Ty::Borrow { .. } => {}, _ => return false }
        let mut pending = vec![t];
        let mut seen = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::Param { .. } => if self.may_borrow(t) { return true; },
                Ty::Sum(i) => { let sum = &self.sums[i as usize]; pending.extend(sum.arms.iter().copied()); if let Some((_, args)) = &sum.origin { pending.extend(args.iter().copied()); } }
                Ty::Aggregate(i) => { let record = &self.aggregates[i as usize]; pending.extend(record.components()); if let Some((_, args)) = &record.origin { pending.extend(args.iter().copied()); } }
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                Ty::Token(_, i) => pending.extend(self.token_holds(i)),
                Ty::Borrow { pointee, .. } => pending.push(pointee.ty()),
                _ => {}
            }
        }
        false
    }
    /// Every reference type a value of this type is or holds: whether it is `&mut`, and what it points at.
    pub fn references(&self, t: Ty) -> Vec<(bool, Ty)> {
        let mut pending = vec![t];
        let mut seen = Vec::new();
        let mut out = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                // A reference to a view also holds the view's own references; a slice reaches its
                // elements (adversarial review round 18: a concrete `-> &[U64]` wrapper of
                // `Vec.as_slice` dropped the Vec's loan, since a Vec holds no `[U64]` itself).
                Ty::Borrow { mutable, pointee } => {
                    out.push((mutable, pointee.ty()));
                    if let Ty::Slice(i) = pointee.ty() { out.push((mutable, self.slice_element(i))); }
                    pending.push(pointee.ty());
                }
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => pending.extend(self.aggregates[i as usize].components()),
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                Ty::Token(_, i) => pending.extend(self.token_holds(i)),
                _ => {}
            }
        }
        out
    }
    /// The fields of a record `pointee` (both types as a signature writes them, its type
    /// parameters opaque) that no reference in `result` can point at or into: a field that
    /// is a number or a Bool, of a type no reference in the result points at, when no reference
    /// in the result points at the record itself. A reference reaches the storage of a value of
    /// its own type, never a sibling field's: so a write through what `result` holds, however
    /// late, leaves these fields as they were. Empty when `pointee` is not a record.
    pub fn unreachable_scalar_fields(&self, pointee: Ty, result: Ty) -> Vec<usize> {
        let Some(record) = self.get(pointee) else { return Vec::new() };
        if !matches!(record.kind, Kind::Record(_)) { return Vec::new(); }
        // A value held as a view in the result may point anywhere. A value of another type
        // parameter that is given a reference was made before the call, while the pointee was
        // lent `&mut` to it, so it points at none of the pointee's fields.
        if self.holds_borrowed_parameter(result) { return Vec::new(); }
        let parts = self.references(result);
        if parts.iter().any(|(_, part)| self.same_inside(pointee, *part, 0)) { return Vec::new(); }
        record.fields.iter().enumerate()
            .filter(|(_, field)| matches!(field.ty, Ty::Unsigned(_) | Ty::I64 | Ty::Bool) && !parts.iter().any(|(_, part)| self.same_inside(field.ty, *part, 0)))
            .map(|(ordinal, _)| ordinal).collect()
    }
    /// Whether `t` is the record a `gen fn` became: its arguments, its counters and where it
    /// stopped, with no invariant of its own.
    pub fn generator(&self, t: Ty) -> bool { self.nominal(t).is_some_and(|n| self.generators.contains(n)) }
    /// Whether `t` is a type parameter whose values are held as views (`borrowed`).
    /// Whether a value of type parameter `t` may hold a reference, so that what it was made
    /// from stays lent while it is in use: any not bounded `'static` (LIFETIMES-DESIGN.md §3.2).
    pub fn lending_parameter(&self, t: Ty) -> bool { matches!(t, Ty::Param { .. }) && (self.borrowed_parameter(t) || self.may_borrow(t)) }
    pub fn borrowed_parameter(&self, t: Ty) -> bool { matches!(t, Ty::Param { owner, index } if self.borrowed.contains(&(owner, index))) }
    /// Whether a value of this type is, or holds, a value of a type parameter held as a view: what
    /// it borrows is not known from the type, so it may point anywhere.
    pub fn holds_borrowed_parameter(&self, t: Ty) -> bool {
        if self.borrowed.is_empty() { return false; }
        match t { Ty::Param { .. } => return self.borrowed_parameter(t), Ty::Sum(_) | Ty::Aggregate(_) | Ty::Borrow { .. } | Ty::OwnedBox(_) | Ty::Allocation(_) => {}, _ => return false }
        let _loan_time = super::loan_time::span();
        let mut pending = vec![t];
        let mut seen = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::Param { .. } => if self.borrowed_parameter(t) { return true; },
                Ty::Borrow { pointee, .. } => pending.push(pointee.ty()),
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => pending.extend(self.aggregates[i as usize].components()),
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                _ => {}
            }
        }
        false
    }
    /// Whether every loan a value of this type carries is of a reference it holds itself,
    /// none behind a reference to a value that holds one (`Vec<&T>` and `Slot<Span>` do;
    /// `&mut Slot<&T>` and a record holding one do not, nor a `&mut` at all). A value written
    /// into such a value through `&mut` is in it, and nowhere else (stage 5's join).
    /// Whether disposing of a value of this type may follow a reference it holds: the path from
    /// the type to the first disposal written by hand (in the program's own files, `own_discard`)
    /// of a type that holds a reference, or to a type parameter's (generic code cannot see it),
    /// a closure's or a `gen fn`'s (which read what their captures borrow). None where every
    /// disposal on the way is derived or the library's, which dispose field by field and value
    /// by value and never follow a reference (OWNERSHIP-DESIGN §7).
    pub fn disposal_follows(&self, t: Ty) -> Option<Vec<String>> {
        let mut seen = Vec::new();
        self.disposal_path(t, &mut seen, 0)
    }
    fn disposal_path(&self, t: Ty, seen: &mut Vec<Ty>, depth: usize) -> Option<Vec<String>> {
        if depth > 32 { return Some(vec!["a type nested too deep to follow".into()]); }
        if seen.contains(&t) || !self.lends(t) { return None; }
        seen.push(t);
        let name = || self.type_name(t).unwrap_or_else(|_| self.nominal(t).map(str::to_string).unwrap_or_else(|| "a value".into()));
        let deeper = |parts: Vec<(Option<String>, Ty)>, seen: &mut Vec<Ty>| parts.into_iter().find_map(|(label, part)| self.disposal_path(part, seen, depth + 1).map(|mut rest| {
            if let (Some(label), Some(first)) = (label, rest.first_mut()) { *first = format!("{label}: {first}"); }
            rest
        }));
        match t {
            // A reference is not disposed of through: what it points at is someone else's.
            Ty::Borrow { .. } => None,
            Ty::Param { .. } => Some(vec![self.type_name(t).unwrap_or_else(|_| "a type parameter".into())]),
            Ty::Aggregate(i) => {
                let record = &self.aggregates[i as usize];
                let own = (self.discards_itself(t) && !self.nominal(t).is_some_and(|n| self.library_discard.contains(n))) || self.nominal(t).is_some_and(|n| n.starts_with("Closure#") || self.generators.contains(n));
                // A library type's fields are its own business: named by type alone.
                let library = self.nominal(t).is_some_and(|n| self.library_discard.contains(n));
                let mut parts: Vec<(Option<String>, Ty)> = record.fields.iter().map(|f| ((!library).then(|| f.name.clone()), f.ty)).collect();
                if let Some((_, args)) = &record.origin { parts.extend(args.iter().map(|a| (None, *a))); }
                let below = deeper(parts, seen);
                match (own, below) {
                    (true, Some(rest)) => Some(std::iter::once(name()).chain(rest).collect()),
                    (true, None) => Some(vec![name()]),
                    (false, Some(rest)) => Some(std::iter::once(name()).chain(rest).collect()),
                    (false, None) => None,
                }
            }
            Ty::Sum(i) => {
                let sum = &self.sums[i as usize];
                let own = self.discards_itself(t) && !self.nominal(t).is_some_and(|n| self.library_discard.contains(n));
                let mut parts: Vec<(Option<String>, Ty)> = sum.names.iter().cloned().map(Some).zip(sum.arms.iter().copied()).collect();
                if let Some((_, args)) = &sum.origin { parts.extend(args.iter().map(|a| (None, *a))); }
                match (own, deeper(parts, seen)) {
                    (_, Some(rest)) => Some(std::iter::once(name()).chain(rest).collect()),
                    (true, None) => Some(vec![name()]),
                    (false, None) => None,
                }
            }
            Ty::OwnedBox(i) | Ty::Allocation(i) => self.disposal_path(self.element_layouts[i as usize].element, seen, depth + 1),
            Ty::Token(_, i) => self.token_holds(i).into_iter().find_map(|e| self.disposal_path(e, seen, depth + 1)),
            _ => None,
        }
    }
    /// What the memory a permission token stands for holds: its element, and where that is a
    /// record (an arena chunk's header), what each raw pointer field of it points at (the
    /// chunk's slots). A token is the one owner of that memory, so its values are held as an
    /// allocation's are.
    fn token_holds(&self, i: u32) -> Vec<Ty> {
        let element = self.element_layouts[i as usize].element;
        let mut out = vec![element];
        if let Ty::Aggregate(a) = element {
            for field in &self.aggregates[a as usize].fields { if let Ty::Pointer(_, p) = field.ty { out.push(self.element_layouts[p as usize].element); } }
        }
        out
    }
    pub fn holds_loans_itself(&self, t: Ty) -> bool {
        let _loan_time = super::loan_time::span();
        let mut pending = vec![t];
        let mut seen = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::Borrow { mutable: true, .. } => return false,
                Ty::Borrow { pointee, .. } => if self.lends(pointee.ty()) { return false; },
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => pending.extend(self.loan_fields(i)),
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                Ty::Token(_, i) => pending.extend(self.token_holds(i)),
                _ => {}
            }
        }
        true
    }
    /// Whether every reference in a value of this type, `&` or `&mut`, points at a value that
    /// holds none: a part of this type is lent on its path, and what it carries is what the whole
    /// holds. A `&mut` in it is reached through that loan alone, and never assigned in place.
    pub fn holds_one_layer(&self, t: Ty) -> bool {
        let _loan_time = super::loan_time::span();
        let mut pending = vec![t];
        let mut seen = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::Borrow { pointee, .. } => if self.lends(pointee.ty()) { return false; },
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => pending.extend(self.loan_fields(i)),
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                Ty::Slice(id) => pending.push(self.slice_element(id)),
                Ty::Token(_, i) => pending.extend(self.token_holds(i)),
                _ => {}
            }
        }
        true
    }
    pub fn lends_unique(&self, t: Ty) -> bool {
        match t { Ty::Borrow { mutable, .. } => return mutable, Ty::Sum(_) | Ty::Aggregate(_) | Ty::OwnedBox(_) | Ty::Allocation(_) | Ty::Token(..) => {}, Ty::Slice(id) => return self.lends_unique(self.slice_element(id)), _ => return false }
        if let Some(answer) = self.recalled(t, Walk::Unique) { return answer; }
        let _loan_time = super::loan_time::span();
        let mut pending = vec![t];
        let mut seen = Vec::new();
        let mut settled = true;
        let answer = 'walk: {
            while let Some(t) = pending.pop() {
                if seen.contains(&t) { continue; }
                seen.push(t);
                if self.building(t) { settled = false; }
                match t {
                    Ty::Borrow { mutable: true, .. } => break 'walk true,
                    Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                    Ty::Aggregate(i) => pending.extend(self.loan_fields(i)),
                    Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                    Ty::Token(_, i) => pending.extend(self.token_holds(i)),
                    _ => {}
                }
            }
            false
        };
        self.remember(t, Walk::Unique, answer, settled);
        answer
    }
    /// Whether a value of this type is changed through a `&` to it, itself: one of a type whose
    /// own file does so (`changed_through_shared`), or a pool or an arena's chunks.
    pub fn interior(&self, t: Ty) -> bool {
        match t {
            Ty::Token(super::logical_body::Ghost::Pool | super::logical_body::Ghost::Chunks, _) => true,
            Ty::Aggregate(_) => self.get(t).and_then(|a| a.origin.as_ref()).is_some_and(|(id, _)| self.definitions[*id].interior),
            _ => false,
        }
    }
    /// Whether a value reached through a reference of this type (`behind`) or held by value
    /// reaches a place a callee may write through it: an invariant position (Rust's variance,
    /// check/lifetimes.rs `Var`). That is a `&mut` or a `*mut` at any depth, a value changed
    /// through `&` (`interior`) behind a reference, or, where `generic`, a type parameter's
    /// value, which may be either.
    pub fn reaches_invariant(&self, t: Ty, behind: bool, generic: bool) -> bool {
        if self.lends_unique(t) { return true; }
        let _loan_time = super::loan_time::span();
        let mut pending = vec![(t, behind)];
        let mut seen = Vec::new();
        while let Some((t, behind)) = pending.pop() {
            if seen.contains(&(t, behind)) { continue; }
            seen.push((t, behind));
            if behind && self.interior(t) { return true; }
            match t {
                Ty::Param { .. } => if generic { return true; },
                Ty::Borrow { mutable: true, .. } | Ty::Pointer(PointerKind::Mut, _) => return true,
                Ty::Borrow { pointee, .. } => pending.push((pointee.ty(), true)),
                Ty::Aggregate(i) => pending.extend(self.aggregates[i as usize].components().map(|ty| (ty, behind))),
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().map(|a| (*a, behind))),
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push((self.element_layouts[i as usize].element, behind)),
                Ty::Slice(i) => if let SliceType::Elements(element) = self.slices[i as usize] { pending.push((element, behind)); },
                Ty::Token(_, i) => pending.extend(self.token_holds(i).into_iter().map(|t| (t, behind))),
                _ => {}
            }
        }
        false
    }
    /// Whether a buffer inside this type holds elements that own something (a `Vec<String>`):
    /// such a value cannot be closed as it is, only discarded element by element.
    pub fn holds_owning_buffer(&self, t: Ty) -> bool {
        let mut pending = vec![t];
        let mut seen = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::OwnedBox(i) | Ty::Allocation(i) => if !self.properties(self.element_layouts[i as usize].element).copy { return true; },
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => pending.extend(self.aggregates[i as usize].components()),
                _ => {}
            }
        }
        false
    }
    /// Whether a value of this type is, or holds, a record with a reference field.
    /// A type parameter held as a view may be such a record.
    pub fn views(&self, t: Ty) -> bool {
        if !matches!(t, Ty::Sum(_) | Ty::Aggregate(_)) { return self.borrowed_parameter(t); }
        let mut pending = vec![t];
        let mut seen = Vec::new();
        while let Some(t) = pending.pop() {
            if seen.contains(&t) { continue; }
            seen.push(t);
            match t {
                Ty::Param { .. } => if self.borrowed_parameter(t) { return true; },
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => {
                    if self.loan_fields(i).any(|t| matches!(t, Ty::Borrow { .. })) { return true; }
                    pending.extend(self.loan_fields(i)) },
                _ => {}
            }
        }
        false
    }
    /// The types in a record that carry its holder's loans: its fields', but of a field that
    /// borrows a sibling's heap contents (`'self.text`), which holds the record's own loans,
    /// only what it names of the record's parameters (`Definition::outer`).
    fn loan_fields(&self, i: u32) -> impl Iterator<Item = Ty> + '_ {
        let record = &self.aggregates[i as usize];
        let origin = record.origin.as_ref().map(|(id, arguments)| (&self.definitions[*id], arguments));
        let standing = origin.map_or(&[][..], |(definition, _)| definition.standing.as_slice());
        let outer = origin.map_or(&[][..], |(definition, _)| definition.outer.as_slice());
        let read = move |k: usize| !standing.iter().any(|(field, _)| *field as usize == k) || outer.iter().any(|(field, named)| *field as usize == k && named.is_none());
        record.components().enumerate().filter(move |(k, _)| read(*k)).map(|(_, ty)| ty)
            .chain(outer.iter().filter_map(|(_, named)| named.as_ref()).flatten().filter_map(move |at| origin.and_then(|(_, arguments)| arguments.get(*at as usize)).copied()))
    }
    /// Whether the field `k` of a record, one that borrows a sibling, carries loans of its
    /// holder's too: it names a lifetime of the record, or a type parameter given a type that
    /// holds a reference.
    pub fn standing_outer(&self, t: Ty, k: u32) -> bool {
        let Ty::Aggregate(i) = t else { return false };
        let Some((id, arguments)) = self.aggregates[i as usize].origin.as_ref() else { return false };
        self.definitions[*id].outer.iter().any(|(field, named)| *field == k && named.as_ref().is_none_or(|named| named.iter().any(|at| arguments.get(*at as usize).is_some_and(|t| self.lends(*t)))))
    }
    /// The order a record's fields are disposed of in: the last declared first, but each that
    /// borrows a sibling before that sibling (`standing_fields` refuses a circle).
    pub fn disposal_order(&self, t: Ty) -> Vec<usize> { a::disposal_order(self.get(t).map_or(0, |r| r.fields.len()), self.standing(t)) }
    /// Of a record that names `'self.field` in a field's type: (the field, the sibling whose heap
    /// contents it borrows), by position. Empty for any other type.
    /// A declared record's `'self` fields, by its name: (the field, the sibling it borrows).
    pub fn standing_named(&self, name: &str) -> &[(u32, u32)] { self.names.get(name).map_or(&[][..], |id| self.definitions[*id].standing.as_slice()) }
    pub fn standing(&self, t: Ty) -> &[(u32, u32)] {
        match t { Ty::Aggregate(i) => self.aggregates[i as usize].origin.as_ref().map_or(&[][..], |(id, _)| self.definitions[*id].standing.as_slice()), _ => &[] }
    }
    /// Whether a value of this type holds a reference, and so keeps its source lent. A value
    /// of a type parameter counts only where it is held as a view (`borrowed`): what an
    /// instance gives any other is admitted where the instance is made.
    pub fn lends(&self, t: Ty) -> bool { self.lends_by(t, false) }
    /// Inspect the closed, specialized graph. A cycle is safe only if every
    /// reachable edge was inspected. Never cache a provisional answer inside
    /// a cycle. The positive transfer cache is shared by subsequent jobs.
    pub fn worker_refusal(&self, root: Ty, shared: bool) -> Option<(Ty, &'static str)> {
        self.transfer_refusal(root, shared, false)
    }

    // A movable call stack owns the referents of its interior loans. The
    // entry and result still use the ordinary reference-free transfer rule.
    pub fn transfer_refusal(&self, root: Ty, shared: bool, frame: bool) -> Option<(Ty, &'static str)> {
        use super::host::Host;
        if !shared && self.recalled(root, Walk::Transfer) == Some(true) { return None; }
        let mut pending = vec![root];
        let mut seen = std::collections::HashSet::new();
        while let Some(t) = pending.pop() {
            if !seen.insert(t) { continue; }
            if self.building(t) { return Some((t, "its storage is not fully known")); }
            if let Some(name) = self.nominal(t) {
                if self.worker_local.contains(name) { return Some((t, "it is !Send and belongs to one thread")); }
                if shared && self.worker_exclusive.contains(name) { return Some((t, "it is !Sync and requires exclusive access")); }
            }
            match t {
                Ty::Borrow { pointee, .. } if frame => pending.push(pointee.ty()),
                Ty::Slice(i) if frame => {
                    if let SliceType::Elements(element) = self.slices[i as usize] {
                        pending.push(element);
                    }
                }
                Ty::Borrow { .. } | Ty::Slice(_) => return Some((t, "ordinary worker captures and results hold no references")),
                Ty::Pointer(..) => return Some((t, "worker values hold no raw pointers")),
                Ty::Token(..) => return Some((t, "a permission token stays with its memory protocol")),
                Ty::Const(_) | Ty::Param { .. } => return Some((t, "the type has no concrete representation")),
                Ty::Host(Host::Task | Host::Thread) =>
                    return Some((t, "a task stack or raw join handle belongs to its executor")),
                // These handles address process resources, synchronized
                // by the runtime. Require a decision for each new handle.
                Ty::Console | Ty::Input | Ty::Allocator | Ty::Host(
                    Host::Dir(_) | Host::File(_) | Host::Clock | Host::Rand | Host::Env
                    | Host::Args | Host::Net | Host::Socket | Host::Listener | Host::Group
                    | Host::Exec | Host::Run | Host::Secret(_) | Host::SecretStore | Host::Grants
                    | Host::Signer | Host::TlsSigner | Host::Mldsa87Signer | Host::LocalService
                    | Host::Stderr | Host::P384Key
                ) => {
                    if shared { return Some((t, "a worker cannot borrow a capability")); }
                }
                Ty::OwnedBox(_) | Ty::Allocation(_) if shared =>
                    return Some((t, "shared elements must have plain inline storage")),
                Ty::OwnedBox(i) | Ty::Allocation(i) => pending.push(self.element_layouts[i as usize].element),
                Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                Ty::Aggregate(i) => {
                    let aggregate = &self.aggregates[i as usize];
                    match aggregate.kind {
                        Kind::Array(element, _) => pending.push(element),
                        Kind::Record(_) => pending.extend(aggregate.fields.iter().map(|f| f.ty)),
                    }
                }
                Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool => {}
            }
            if shared && !self.properties(t).copy {
                return Some((t, "shared elements must be plain copied data"));
            }
        }
        if !shared && !frame { self.remember(root, Walk::Transfer, true, true); }
        None
    }
    /// Whether a value of this type may carry loans in generic code: `lends`, or it is or holds
    /// a value of a type parameter not bounded `'static`, which may be given a reference
    /// (LIFETIMES-DESIGN.md §3.2). The loan flow follows such a value as it follows a view's.
    pub fn carries(&self, t: Ty) -> bool { self.lends_by(t, true) }
    fn lends_by(&self, t: Ty, generic: bool) -> bool {
        let parameter = |t: Ty| if generic { self.lending_parameter(t) } else { self.borrowed_parameter(t) };
        // Most types asked about are numbers: answered without the walk's two allocations.
        match t { Ty::Borrow { .. } => return true, Ty::Param { .. } => return parameter(t), Ty::Sum(_) | Ty::Aggregate(_) | Ty::OwnedBox(_) | Ty::Allocation(_) | Ty::Token(..) | Ty::Slice(_) => {}, _ => return false }
        let question = if generic { Walk::Carries } else { Walk::Lends };
        if let Some(answer) = self.recalled(t, question) { return answer; }
        let _loan_time = super::loan_time::span();
        // Walk identities, not expanded type names. Recursive owners and shared
        // subgraphs must terminate, and a reference at any depth must be seen.
        let mut pending = vec![t];
        let mut seen = Vec::new();
        let mut settled = true;
        let answer = 'walk: {
            while let Some(t) = pending.pop() {
                if seen.contains(&t) { continue; }
                seen.push(t);
                if self.building(t) { settled = false; }
                match t {
                    Ty::Borrow { .. } => break 'walk true,
                    Ty::Param { .. } => if parameter(t) { break 'walk true; },
                    Ty::Sum(i) => pending.extend(self.sums[i as usize].arms.iter().copied()),
                    Ty::Aggregate(i) => pending.extend(self.loan_fields(i)),
                    // A slice's elements (`&[Job<'a, G>]`): what each holds, it holds.
                    Ty::Slice(i) => if let SliceType::Elements(element) = self.slices[i as usize] { pending.push(element); },
                    // What an allocation holds is a stored value. Of a type parameter, it is a value
                    // the generic body was given (it makes a `T` of nothing else, §4.6), whose loans the
                    // caller holds to the signature: the body need not follow them into its own
                    // containers. A concrete element that holds a reference is followed.
                    // The memory a permission token stands for holds its values (an arena's
                    // `GhostChunks` holds every element): followed as an allocation's are.
                    Ty::Token(_, i) => for element in self.token_holds(i) {
                        if !generic || self.lends(element) { pending.push(element); }
                        else if !match element { Ty::Aggregate(_) | Ty::Sum(_) => self.recalled(element, Walk::Lends) == Some(false), _ => true } { settled = false; }
                    },
                    Ty::OwnedBox(i) | Ty::Allocation(i) => {
                        let element = self.element_layouts[i as usize].element;
                        if !generic || self.lends(element) { pending.push(element); }
                        // A no is kept only where the element's own no was (`Walked`).
                        else if !match element { Ty::Aggregate(_) | Ty::Sum(_) => self.recalled(element, Walk::Lends) == Some(false), Ty::OwnedBox(_) | Ty::Allocation(_) => false, _ => true } { settled = false; }
                    }
                    _ => {}
                }
            }
            false
        };
        self.remember(t, question, answer, settled);
        answer
    }
    /// Storage does not carry loan origins. In particular, recursive placeholders
    /// can have been accepted before their fields/variants were materialized;
    /// recheck the completed graph before admitting a checked program.
    pub fn validate_reference_storage(&self) -> Result<()> { self.reference_storage([0; 3]) }
    /// The types made since this was last asked were written at `at` (a statement, a signature,
    /// the call that made an instance; `0..0` for none). They are held to
    /// `validate_reference_storage` there, and a later refusal of one of them is placed there
    /// (`site`). The whole graph is still read once at the end.
    pub fn made_at(&mut self, at: &std::ops::Range<usize>) -> Result<()> {
        let made = [self.element_layouts.len(), self.aggregates.len(), self.sums.len()];
        if made == self.validated { return Ok(()); }
        let from = std::mem::replace(&mut self.validated, made);
        if *at != (0..0) { self.sites.push((from, made, (at.start, at.end))); }
        self.reference_storage(from).map_err(|mut refusal| { refusal.span = at.clone(); refusal })
    }
    /// Where a record, array or sum type was first written, when a place was given for it.
    pub fn site(&self, ty: Ty) -> Option<std::ops::Range<usize>> {
        match ty { Ty::Aggregate(i) => self.site_of(1, i as usize), Ty::Sum(i) => self.site_of(2, i as usize), _ => None }
    }
    /// Where the element layout `id` was first asked for.
    pub fn element_site(&self, id: u32) -> Option<std::ops::Range<usize>> { self.site_of(0, id as usize) }
    fn site_of(&self, kind: usize, index: usize) -> Option<std::ops::Range<usize>> {
        let found = self.sites.partition_point(|(_, made, _)| made[kind] <= index);
        self.sites.get(found).filter(|(from, ..)| from[kind] <= index).map(|(.., (start, end))| *start..*end)
    }
    fn reference_storage(&self, [_, aggregates, _]: [usize; 3]) -> Result<()> {
        // A named view may hold shared references or nested views. Sums carrying
        // references live in locals, where matching them preserves loan origins.
        // Stored data, never authority: what an allocation refuses (`element_layout_id`), through a
        // reference too.
        if self.aggregates.iter().skip(aggregates).any(|a| !matches!(a.kind, Kind::Record(_)) && a.components().any(|ty| self.lends(ty) && self.authority_in(ty, 0))) {
            return Err(error("an array does not hold a capability, or a value that reaches one"));
        }
        for (index, a) in self.aggregates.iter().enumerate().skip(aggregates) {
            // A reference given as a type argument (`Vec<&T>`) is not read by the invariants,
            // which were proved for every type argument: only a reference the type itself holds is.
            if a.origin.as_ref().is_some_and(|(id, _)| !self.definitions[*id].invariants.is_empty()
                && self.template_holds_reference(*id)
                && !(super::extent::scalar_only(&self.definitions[*id].invariants)
                    && !self.lends_unique(Ty::Aggregate(index as u32))))
                && self.lends(Ty::Aggregate(index as u32)) {
                return Err(error("a type that holds a reference states no invariant: no proof reads it yet"));
            }
        }
        Ok(())
    }
    /// Brand identities can occur in type arguments, but have no runtime value.
    pub fn validate_brand_values(&self, locals: impl Iterator<Item = Ty>) -> Result<()> {
        if self.brands.is_empty() {
            return Ok(());
        }
        let mentions_value = |ty| {
            let ty = match ty {
                Ty::Borrow { pointee, .. } => pointee.ty(),
                ty => ty,
            };
            self.brand_origin(ty).is_some()
        };
        let aggregate_fields = self.aggregates.iter().flat_map(Aggregate::components);
        let sum_payloads = self.sums.iter().flat_map(|sum| sum.arms.iter().copied());
        let pointees = self.element_layouts.iter().map(|layout| layout.element);
        let slice_elements = self.slices.iter().filter_map(|slice| match slice {
            SliceType::Elements(ty) => Some(*ty),
            SliceType::Utf8 => None,
        });
        if locals.chain(aggregate_fields).chain(sum_payloads).chain(pointees).chain(slice_elements).any(mentions_value) {
            return Err(error("a brand is a type argument only, never a value: a type that holds a value of its type parameter (`Option<D>`, `Vec<D>`) cannot take a brand"));
        }
        Ok(())
    }
    /// The type a proof reads in place of this one: a shared reference stands for the value
    /// it points at, which cannot change while the reference is in use.
    pub fn plain(&mut self,t:Ty)->Result<Ty> { match t {
        Ty::Borrow{pointee,..}=>Ok(pointee.ty()),
        Ty::Sum(_) if self.lends(t)=>{ let Some(sum)=self.result_sum(t) else { return Ok(t); };
            let mut arms=sum.arms; for arm in &mut arms { if let Ty::Borrow{pointee,..}=*arm { *arm=pointee.ty(); } }
            self.result(arms) },
        _=>Ok(t) } }
    pub fn copy_storage(&self, ty: Ty) -> Result<()> {
        if !self.properties(ty).copy || matches!(ty,Ty::Unit|Ty::Borrow{..}) || self.lends(ty) {
            // A closure that took over an owner is called once and consumed; a `fn(...)` parameter
            // may be called any number of times.
            if self.record_name(ty).is_some_and(|n| n.starts_with("Closure#")) && !self.properties(ty).copy {
                return Err(error("record/allocation type arguments require non-unit Copy storage without ownership: this closure took over what it captured, so it is called once, by itself (`f(x)`); it cannot be given where a `fn(...)` is expected, which may be called again"));
            }
            if self.holds_borrowed_parameter(ty) {
                return Err(error("a value of a generic associated type (`I.Item` of a `LendingIterator`), or a function value, or one that holds it, is kept in a local or a record field, not stored: it may borrow what gave it"));
            }
            // Name the type, and say what to do instead (most often an element of a Vec of owners:
            // `keys.get(i)` copies one out).
            if !self.properties(ty).copy && !matches!(ty, Ty::Unit | Ty::Borrow { .. }) && let Ok(shown) = self.type_name(ty) {
                return Err(error(format!("this copies a `{shown}`, which is not copied (it owns something): lend an element instead (`v.cell(i)`, `&v[i]`), or move it out (`take_last_mut`, `replace_mut`); to give back a whole container of owners, call `discard()` (it closes each element), not `close()`. (In the checker's terms: record/allocation type arguments require non-unit Copy storage without ownership)")));
            }
            if self.lends_unique(ty) {
                return Err(error("a `&mut` reference, or a value that holds one, is not stored in a container: a type parameter takes `&` references and values that hold them"));
            }
            if matches!(ty, Ty::Unit) || !(matches!(ty, Ty::Borrow { mutable: false, .. }) || (self.lends(ty) && self.properties(ty).copy)) {
                return Err(error("record/allocation type arguments require non-unit Copy storage without ownership"));
            } }
        // A sum that holds a reference has no stored form.
        if matches!(ty, Ty::Sum(_)) && self.lends(ty) { return self.storable(ty); }
        Ok(())
    }
    /// The file that owns a sealed record type.
    pub fn record_argument(&self, ty: Ty, parameter: &str) -> Option<Ty> {
        let (id, arguments) = self.get(ty)?.origin.as_ref()?;
        let index = self.definitions[*id].parameters.iter().position(|n| n == parameter)?;
        arguments.get(index).copied()
    }
    pub fn sealed_in(&self,t:Ty)->Option<u32> { self.get(t)?.origin.as_ref().and_then(|(id,_)|self.definitions[*id].sealed) }
    /// The declaring file and stated invariants of a sealed record type that has any.
    pub fn invariants(&self,t:Ty)->Option<(u32,&[a::Expr])> { let (id,_)=self.get(t)?.origin.as_ref()?;let d=&self.definitions[*id];
        if d.invariants.is_empty(){None}else{Some((d.sealed?,&d.invariants))} }
    pub fn declare_any(&mut self,owner:FunctionId,index:u32) { self.any.insert((owner,index)); }
    /// `T: ?Move`: a function's type parameter that may be a `!Move` type, so a value of it is
    /// treated as one (OWNERSHIP-DESIGN §8, case 3).
    pub fn declare_unmoved(&mut self,owner:FunctionId,index:u32) { self.unmoved_params.insert((owner,index)); }
    pub fn unmoved_param(&self,owner:FunctionId,index:u32)->bool { self.unmoved_params.contains(&(owner,index)) }
    pub fn declare_borrowed(&mut self,owner:FunctionId,index:u32) { if self.borrowed.insert((owner,index)) { self.walked_forget(); } }
    pub fn declare_static(&mut self,owner:FunctionId,index:u32) { if self.statics.insert((owner,index)) { self.walked_forget(); } }
    fn walked_grow(&mut self) {
        self.walked.aggregates.resize_with(self.aggregates.len(), Default::default);
        self.walked.sums.resize_with(self.sums.len(), Default::default);
    }
    fn walked_forget(&mut self) {
        for answer in self.walked.aggregates.iter_mut().chain(self.walked.sums.iter_mut()) { *answer.get_mut() = 0; }
    }
    fn walked_slot(&self, t: Ty) -> Option<&std::sync::atomic::AtomicU8> {
        match t { Ty::Aggregate(i) => self.walked.aggregates.get(i as usize), Ty::Sum(i) => self.walked.sums.get(i as usize), _ => None }
    }
    /// A remembered answer to `question` of a record or sum (`Walked`).
    #[inline]
    fn recalled(&self, t: Ty, question: Walk) -> Option<bool> {
        let bits = self.walked_slot(t)?.load(std::sync::atomic::Ordering::Relaxed) >> (2 * question as u8);
        (bits & 1 != 0).then_some(bits & 2 != 0)
    }
    /// Keeps an answer: a yes always, a no only if no record or sum read was still being built.
    fn remember(&self, t: Ty, question: Walk, answer: bool, settled: bool) {
        if !answer && !settled { return; }
        if let Some(slot) = self.walked_slot(t) { slot.fetch_or((1 | if answer { 2 } else { 0 }) << (2 * question as u8), std::sync::atomic::Ordering::Relaxed); }
    }
    /// Whether a record or sum a walk reaches is still being built.
    fn building(&self, t: Ty) -> bool {
        match t { Ty::Aggregate(i) => self.aggregates[i as usize].building, Ty::Sum(i) => self.sums[i as usize].building, _ => false }
    }
    /// Whether a type parameter may be given a reference or a value that holds one: any not
    /// bounded `'static` (LIFETIMES-DESIGN.md §3.2). A function type's result (`R` of `F: fn(T)
    /// -> R`) may: it carries what the function value and its arguments do (the call trait's
    /// ties, check/lifetimes.rs).
    pub fn may_borrow(&self, t: Ty) -> bool { !matches!(t, Ty::Param { owner, index } if self.statics.contains(&(owner, index))) }
    /// A type argument of a generic function, for a type parameter of these kinds. `()` is one
    /// too: a function stores nothing by itself, and a record or allocation it builds from the
    /// argument is checked where it is made.
    pub fn function_argument(&self, ty: Ty, any: bool, borrowed: bool) -> Result<()> { self.argument(ty, any, borrowed, false) }
    /// What an associated type is given (`type Item = T`, and `I.Item` in each instance): a type
    /// argument of the kinds the trait declares it with.
    pub fn associated_argument(&self, ty: Ty, any: bool, borrowed: bool) -> Result<()> {
        if !borrowed && (matches!(ty, Ty::Borrow { .. } | Ty::Slice(_)) || self.lends(ty)) {
            return Err(error("this associated type is given a reference or a value that holds one (a view such as `Span`), and is bounded `'static`: give an owner or a copied value"));
        }
        if self.authority_in(ty, 0) { return Err(error("a capability, or a value that holds one, is not an associated type: generic code would hold authority its signature does not show")); }
        self.argument(ty, any, borrowed, false)
    }
    /// Whether a function's type parameter `index` appears only as the whole type of parameters
    /// `&T`, and nowhere in its result. Generic code that holds a `T` only behind a shared
    /// reference cannot copy, store or return one, so `str` itself may be that `T`.
    pub fn only_lent(&self, params: &[Ty], result: Ty, owner: FunctionId, index: u32) -> bool {
        let this = Ty::Param { owner, index };
        // `parameters_in` marks every parameter of `owner` it meets: room for all of them.
        let mentions = |t: Ty| { let mut used = vec![false; 4096]; self.parameters_in(t, owner, &mut used); used.get(index as usize).copied().unwrap_or(true) };
        if mentions(result) { return false; }
        params.iter().all(|p| match p {
            Ty::Borrow { mutable: false, pointee } if pointee.ty() == this => true,
            other => !mentions(*other),
        })
    }
    /// A type argument for a parameter of a function type (`f: fn(U64) -> U64`, or `Self` of
    /// a call trait's `call`): it may hold authority, which `wasm-caps` follows through the
    /// call's type arguments (docs/design-closure-authority.md).
    pub fn callable_argument(&self, ty: Ty, any: bool, borrowed: bool) -> Result<()> { self.argument(ty, any, borrowed, true) }
    /// A type argument for a type parameter declared `Any` and bounded by a function type
    /// (`F: Any + fn(U64) -> ()`): a function value handed over, moved and never copied, so
    /// it may be a closure that took over a capability, as work to run once may
    /// (`work_argument`). `wasm-caps` follows the type argument to what holds it.
    pub fn held_call_argument(&self, ty: Ty, borrowed: bool) -> Result<()> {
        if !matches!(ty, Ty::Borrow { .. }) && self.authority_in(ty, 0) { return self.callable_argument(ty, true, borrowed); }
        self.function_argument(ty, true, borrowed)
    }
    /// A type argument for one of a call trait's arguments (`A` of `fn(A) -> R`, not of
    /// `once fn`, whose work a task may keep with what it is given): what the
    /// call is given. A value that holds a reference (a view, or the caller's own
    /// type parameter, as `I.Item` is in `f(item)`) is passed by value as a bare reference is:
    /// the result `R` is another type parameter, checked to hold no reference, so nothing the
    /// argument points at leaves through it; and the impl that runs was checked as the types
    /// it is given, each of its own type parameters asked for its kind. Never a `&mut` held
    /// inside a value, which a copy would double.
    pub fn call_argument(&self, ty: Ty, any: bool) -> Result<()> {
        if !matches!(ty, Ty::Borrow { .. }) && self.lends(ty) && !self.authority_in(ty, 0) { return self.borrowed_argument(ty, any); }
        self.argument(ty, any, false, true)
    }
    /// A type argument for work to run once (`W: once fn() -> ()`): moved in and consumed, so it
    /// may hold authority and owners; never a reference, which a task could outlive, unless
    /// the parameter is not bounded `'static`: then the work is held as a view is, in a local
    /// until it is run, and is given to no parameter without that kind (a task's).
    /// Without `Any` the parameter is copied like any other, so its argument must be Copy: a
    /// closure that took over an owner or a capability is not (review: `W: once fn() -> ()` ran
    /// one twice).
    pub fn work_argument(&self, ty: Ty, any: bool, borrowed: bool) -> Result<()> {
        if self.lends(ty) || matches!(ty, Ty::Borrow { .. }) {
            if borrowed { return self.callable_argument(ty, any, true); }
            return Err(error("work to run once is bounded `'static` here (`W: 'static + Any + once fn() -> R`): it takes over what it needs and may outlive this call, so it holds no reference"));
        }
        if !any { return self.copy_storage(ty).map_err(|_| error("work that takes over an owner or a capability is given to `W: Any + once fn() -> R`: without `Any` it could be copied and run twice")); }
        self.storable(ty)
    }
    fn argument(&self, ty: Ty, any: bool, borrowed: bool, callable: bool) -> Result<()> {
        if ty==Ty::Unit { return Ok(()); }
        if matches!(ty, Ty::Const(_)) { return Err(error("a scalar argument is not a type argument")); }
        // Generic code is given no authority its signature does not show: what `wasm-caps` and
        // `pure fn` read from signatures depends on it.
        // A closure holding a reference to a capability (adversarial review round 20: the old
        // message pointed nowhere).
        if callable && self.view(ty) && self.authority_in(ty,0) { return Err(error("a closure that holds a reference to a capability is called where it is made, not passed on yet: capture the capability itself (it is moved in) and lend the closure as `&fn(...)`")); }
        if callable && !any && self.authority_in(ty,0) { return Err(error("a closure that holds a capability is lent, not handed over: take it as `&fn(...)` and pass `&closure`")); }
        // A closure's argument may be a shared reference (`fn(&String) -> Bool`): what the call
        // gives borrows it only at the lifetime the function type's result names (elided per
        // call, lifetimes.rs `call_elided`), so nothing it points at escapes that.
        if callable && matches!(ty, Ty::Borrow { .. }) { return Ok(()); }
        if !callable && self.authority_in(ty,0) { return Err(error("a capability, or a value that holds one, is not a type argument: generic code would hold authority its signature does not show")); }
        // A reference, or a value that holds one, is a type argument only where the type
        // parameter says so: the generic code was checked knowing it (docs/wasm-views.md).
        if matches!(ty, Ty::Borrow { .. }) || self.lends(ty) {
            // A bare reference where an owner may be: most often a method of `Result<&T, E>`.
            if !borrowed && any && matches!(ty, Ty::Borrow { .. }) { return Err(error("a type argument here is a stored value, and this one is a reference (as in `Result<&T, E>`): `match` on it instead of calling a generic method")); }
            if !borrowed { return Err(error(NOT_BORROWED)); }
            return self.borrowed_argument(ty, any);
        }
        if any { self.storable(ty) } else { self.copy_storage(ty) }
    }
    /// A type argument that is a reference or holds one, for a type parameter not bounded `'static`: a
    /// `&` reference to a value that holds none, a record that holds `&` references (with
    /// `Any`, one that owns something too), or the caller's own type parameter.
    /// A sum that holds such values is one too (`Option<&T>`, `Result<Span, E>`).
    /// A unique loan needs a move-only parameter. Its concrete instance
    /// still has to pass every storage and escape check.
    fn borrowed_argument(&self, ty: Ty, any: bool) -> Result<()> {
        if self.lends_unique(ty) && !any { return Err(error("a `&mut` reference, or a value that holds one, is not a type argument: a type parameter takes `&` references and values that hold them")); }
        match ty {
            Ty::Borrow { .. } => return Ok(()),
            // A sum that holds one is passed, returned, pointed at and stored as a view is.
            Ty::Aggregate(_) | Ty::Param { .. } | Ty::Sum(_) => {}
            _ => return Err(error("this type holds a reference and is not a type argument: pass what it holds")),
        }
        // Without `Any` the generic code copies it, so it owns nothing.
        if !any && !self.properties(ty).copy {
            if self.record_name(ty).is_some_and(|n| n.starts_with("Closure#")) { return self.copy_storage(ty); }
            return Err(error("a value that owns something as well as holding a reference is moved, not copied: it is a type argument for a type parameter declared `Any`"));
        }
        Ok(())
    }
    /// A value that can live in an allocation cell or a record field: Copy storage, or one owner.
    /// The element type of a slice type.
    pub fn slice_element(&self, id: u32) -> Ty {
        match self.slices[id as usize] {
            SliceType::Elements(element) => element,
            SliceType::Utf8 => Ty::Unsigned(Scalar::U8),
        }
    }
    pub fn literal_bytes(&self, id: u64, prefix: &std::cell::Cell<usize>) -> Option<std::sync::Arc<str>> {
        let index = usize::try_from(id).ok()?;
        let bytes = self.text_literals.get(index)?;
        prefix.set(prefix.get().max(index + 1));
        Some(bytes.clone())
    }
    /// The same table length preserves failed lookups. Keep every slot read by a
    /// retained body, and give the bodies about to be checked the current bytes.
    pub fn with_literals(&self, texts: &[String], prefix: usize) -> Option<Self> {
        if self.text_literals.len() != texts.len()
            || self.text_literals[..prefix].iter().zip(texts).any(|(old, new)| old.as_ref() != new)
        {
            return None;
        }
        let mut layouts = self.clone();
        for (slot, text) in layouts.text_literals[prefix..].iter_mut().zip(&texts[prefix..]) {
            if slot.as_ref() != text { *slot = text.as_str().into(); }
        }
        Some(layouts)
    }
    pub fn str_borrow(&mut self) -> Ty {
        let id = self.intern_slice(SliceType::Utf8);
        Ty::Borrow { mutable: false, pointee: super::logical_body::Pointee::Slice(id) }
    }
    /// `&str`, named without interning: `built` interned it first.
    pub fn known_str_borrow(&self) -> Option<Ty> {
        let id = self.slices.iter().position(|kind| *kind == SliceType::Utf8)? as u32;
        Some(Ty::Borrow { mutable: false, pointee: super::logical_body::Pointee::Slice(id) })
    }
    pub fn is_str(&self, id: u32) -> bool { self.slices[id as usize] == SliceType::Utf8 }
    fn intern_slice(&mut self, slice: SliceType) -> u32 {
        if let Some(index) = self.slices.iter().position(|kind| *kind == slice) {
            return index as u32;
        }
        let id = self.slices.len() as u32;
        self.slices.push(slice);
        id
    }
    /// The slice type `[element]`: its elements are stored values. One that holds a `&mut` is
    /// reached in place and never read out, as an element that owns something is.
    pub fn slice_of(&mut self, element: Ty) -> Result<Ty> {
        if self.immovable_type(element) { return Err(error(format!("`{}` is `!Move`: a slice's elements are stored where values are moved in and out", self.type_name(element).unwrap_or_default()))); }
        if matches!(element,Ty::Slice(_)) { return Err(error("a slice's elements are stored values, and a slice `[T]` has no size of its own: it is stored behind `&`")); }
        // Stored data, never authority: no array or heap cell holds a capability either.
        if self.authority_in(element,0) { return Err(error("a slice's elements are data, never capabilities")); }
        Ok(Ty::Slice(self.intern_slice(SliceType::Elements(element))))
    }
    pub fn storable(&self, ty: Ty) -> Result<()> {
        // A permission token is never stored (OWNERSHIP-DESIGN §5): no container or generic
        // function's type parameter holds one, so generic code never copies or drops one, and
        // none is reached through storage it could be written in. Locals, tuples, sums and
        // record fields hold tokens; `role` keeps record fields ghost.
        if self.holds_token(ty) {
            return Err(error("a permission token (`PointsTo<T>`, `PointsToRange<T>`, `AllocationToken<T>`, `GhostPool<T>`, `GhostChunks<H>`) is never stored in memory or a generic function's type: it lives in locals, tuples, sums such as `Option` and record fields")); }
        if matches!(ty,Ty::Slice(_)) {
            return Err(error("a slice `[T]` has no size of its own: it is stored behind `&`")); }
        // A `&mut`, or a value that holds one, is stored where it is moved in and out. What copies
        // an element asks `copy_storage`, which refuses it.
        // A `&` reference, or a view, is stored (`Vec<&'a T>`, `Vec<Span<'a>>`, stage 5): the
        // container carries its loans at the lifetime its type argument names, and a value
        // put in through `&mut` joins them (check/calls/named.rs).
        if matches!(ty,Ty::Borrow{..}) || self.lends(ty) { return Ok(()); }
        if matches!(ty,Ty::Unit) || !(self.properties(ty).copy || self.supported_linear(ty)) {
            return Err(error("record/allocation type arguments require non-unit storage: Copy values or one owner")); } Ok(())
    }
    /// `str` itself, which generic code holds only behind `&` (`map.get(text)` with `Q = str`).
    pub fn unsized_str(&self, t: Ty) -> bool { matches!(t, Ty::Slice(id) if self.is_str(id)) }
    /// A record that holds `&` references and no `&mut` one, or a value of a type parameter
    /// held as a view, which may be such a record: a view. It lives in locals, the checker follows
    /// its loans, and `&` and `&mut` may point at it; it is never an allocation element.
    /// One whose other fields are all copied is copied (`Span`); one that owns something
    /// beside its references is moved as an owner is.
    ///
    /// A record that holds a `&mut` is one too (stage 5): `&` and `&mut` may point at it, and
    /// it is moved, never copied. It is a type argument for a `T: Any` alone (`borrowed_argument`).
    pub fn view(&self, t: Ty) -> bool { (matches!(t, Ty::Aggregate(_)) && self.lends(t)) || self.borrowed_parameter(t) }
    fn record_index(&self, id: usize, args: &[Ty]) -> Option<u32> {
        if args.is_empty() { return self.definitions[id].plain; }
        self.generic_records.iter().copied().find(|i| {
            self.aggregates[*i as usize].origin.as_ref().is_some_and(|(d, a)| *d == id && a == args)
        })
    }
    fn record(&mut self, id: usize, args: &[Ty]) -> Result<Ty> {
        let normalized = self.nominal_arguments(args)?;
        let args = normalized.as_deref().unwrap_or(args);
        self.unmoved_arguments(&self.definitions[id].name.clone(), args)?;
        // A view, or a `&` reference to a stored value, may be a type argument: a field of that
        // type makes the record a view, and anything with a stored form refuses it below.
        for (parameter, t) in args.iter().enumerate() {
            if self.data_scalar(&self.definitions[id].name, parameter).is_some() { continue; }
            // A generated closure also names its enclosing function's
            // result parameter. It may specialize to unit without being
            // stored. Validate the actual capture fields below.
            if *t == Ty::Unit && self.definitions[id].name.starts_with("Closure#")
                && !self.definitions[id].fields.iter().any(|(_, field)| {
                    matches!(field, TemplateType::Param(i) if *i == parameter)
                })
            {
                continue;
            }
            // A `?Move` parameter is given a `!Move` record, of which it holds no value inline.
            if self.immovable_type(*t) { continue; }
            if !self.view(*t) && !matches!(t, Ty::Borrow { mutable: false, pointee } if !self.lends(pointee.ty())) { self.storable(*t)?; }
        }
        const ITSELF:&str="a record type can contain itself only through indirection: its values have a fixed size";
        let expanded = if self.formation.is_some() { self.data_arguments(&self.definitions[id].name.clone(), args)? } else { None };
        if let Some(found) = self.record_index(id, args) {
            if self.aggregates[found as usize].building { self.aggregates[found as usize].recursive=true; }
            return Ok(Ty::Aggregate(found));
        }
        if self.building_records >= 16 { return Err(error(ITSELF)); }
        // Symbolic identity is (definition,args); never expand argument names while interning.
        // The type exists before its fields do, so that an allocation inside it can name it.
        let name=self.definitions[id].name.clone();
        let concrete=args.iter().all(|t|self.concrete(*t));
        let found=self.aggregates.len(); let ty=Ty::Aggregate(found as u32);
        self.aggregates.push(Aggregate { kind:Kind::Record(name.clone()), fields:vec![], origin:Some((id,args.to_vec())), concrete,
            properties:Properties{copy:false,implicit_discard:false}, building:true, recursive:false }); self.walked_grow();
        self.building_records += 1;
        if args.is_empty() { self.definitions[id].plain = Some(found as u32); }
        else { self.generic_records.push(found as u32); }
        // A `gen fn`'s record keeps its locals between steps, and the generator is a value that
        // is returned and moved into a `for`: a `!Move` local cannot be kept there.
        let kept_by = self.generator_spans.get(&name).cloned();
        // The constructor names the state at its own parameters, even
        // if unused. Check authority on that declaration. An actual
        // callable argument may itself hold a capability. Ordinary call
        // checking and wasm-caps account for that at the call site.
        let declared_state = kept_by.is_some() && args.iter().all(|t| matches!(t, Ty::Param { .. }));
        let args = expanded.as_deref().unwrap_or(args);
        let fields=self.definitions[id].fields.clone().into_iter().map(|(field,t)| match self.materialize(&t,args) {
            Ok(ty)=>Ok(Field { name:field, ty }),
            Err(e) if kept_by.is_some() && e.message.contains("`!Move`") => {
                let shown=field.rsplit('#').next().unwrap_or(&field).to_string();
                Err(Diagnostic::new("W0401",kept_by.clone().unwrap_or_default(),format!("this `gen fn` keeps `{shown}` in the generator between its steps, and the generator is a value that moves (it is returned, and moved into a `for`): `{shown}` holds a `!Move` value, which stays where it was made. Keep it in a function the generator calls, or behind a `Box` (OWNERSHIP-DESIGN §8)")))
            }
            Err(e)=>Err(e),
        }).collect::<Result<Vec<_>>>()?;
        // Check the actual state at formation, including each abstract
        // constructor result. Substituting U64 for every parameter loses
        // both scalar lengths and the distinction between a slot and its
        // element. Open arrays reach their element through components().
        if declared_state && let Some(at) = kept_by && fields.iter().any(|f| self.authority_in(f.ty, 0)) {
            let shown = name.split('@').next().unwrap_or(&name);
            return Err(Diagnostic::new("W0401", at, format!("the generator type `{shown}` would hold authority: a `gen fn` takes no capability, nor a reference to one")));
        }
        // A record field may be a reference to a value that holds references (`&'a Node<'a>`,
        // `&'a mut Vec<&'b T>`) or a sum that holds `&` references (`Option<&'a Node<'a>>`, as a
        // generator's kept `Option` of a copy is), or one that holds a `&mut`, which is moved in.
        let recursive=self.aggregates[found].recursive;
        if recursive && fields.iter().any(|f| self.holds_inline(f.ty,ty,0)) { return Err(error(ITSELF)); }
        // A `!Move` record is never copied: a copy is a move that leaves the value behind. One
        // that holds a `!Move` value inline is `!Move` itself, and says so. A record naming
        // itself through a marker (`links: Links<Waiter>`) holds nothing of itself, and its
        // fields are judged as they are.
        let immovable=self.immovable.contains(&name);
        if !immovable && let Some(field)=fields.iter().find(|f| self.immovable_type(f.ty)) {
            let shown=name.split('@').next().unwrap_or(&name).to_string();
            let held=self.type_name(field.ty).unwrap_or_default();
            if shown.starts_with("Closure#") {
                // The synthetic record name contains a source offset. There is
                // no such name the author could use in an impl.
                return Err(error(format!("this closure would move `{}` into its captures, but `{held}` is `!Move`. Capture a reference instead", field.name)));
            }
            return Err(error(format!("`{shown}` holds a `{held}` in its field `{}`, and `{held}` is `!Move`: a record holding one inline is made in place and never moved either; say `impl !Move for {shown}`, or hold it behind a `Box` or a reference", field.name)));
        }
        // A record marked `!Copy` or `!Move` cannot be copied even when all its fields can.
        // A record that reaches itself does so through indirection, whose properties never depend
        // on what it points at: a raw pointer is copied, a box or allocation owns. So its fields
        // say what it is, as for any record (an arena's chunk header, which names the previous
        // header by a raw pointer, is copied).
        let properties=self.combine(fields.iter().map(|f|f.ty));
        let properties=if self.definitions[id].unique || immovable { Properties{copy:false,..properties} } else { properties };
        let record=&mut self.aggregates[found]; record.fields=fields; record.properties=properties; record.building=false;
        self.building_records -= 1;
        if recursive { self.settle_properties(); }
        self.order.push(LayoutEntry::Value(ty)); Ok(ty)
    }
    pub fn has_record(&self,name:&str)->bool { self.names.contains_key(name) }
    /// A declared record applied to these type arguments, when it has type parameters: with their
    /// names, for a caller that gives them by name (a closure's record, check/calls.rs).
    pub fn record_parameters(&self,name:&str)->Option<&[String]> { let id=*self.names.get(name)?; Some(self.definitions[id].parameters.as_slice()).filter(|p|!p.is_empty()) }
    pub fn record_applied(&mut self,name:&str,args:&[Ty])->Result<Ty> { let id=*self.names.get(name).ok_or_else(||error("no record of this name"))?; self.record(id,args) }
    pub fn has_alias(&self,name:&str)->bool { self.aliases.contains_key(name) }
    /// Why `Name(..base)` cannot make a record of this name, if it cannot: one with a `discard`
    /// of its own would be disposed of twice (the base and the copy each run it), and a `!Move`
    /// one would be copied out of its place. A `!Copy` base must be moved explicitly.
    pub fn spread_refusal(&self,name:&str)->Option<&'static str> {
        let id=*self.names.get(name)?;
        let declared=self.definitions[id].name.as_str();
        if self.immovable.contains(declared) { return Some("is `!Move`: a copy of its fields would be a second one, made from one in its place. Write each field of the new one"); }
        if self.definitions[id].unique { return Some("is `!Copy`: take the value apart before constructing another one"); }
        if self.own_discard.contains(declared) { return Some("has a `discard` of its own: the copy and the base would each be disposed of. Take the base apart (`let Name(...) = base`) and make the new one from its parts"); }
        None
    }
    /// A declared record's field names, in order: what labels in `Record(name: value)` name.
    pub fn record_field_names(&self,name:&str)->Option<Vec<String>> { let id=*self.names.get(name)?; Some(self.definitions[id].fields.iter().map(|(n,_)|n.clone()).collect()) }
    pub fn named_record(&self,name:&str)->Option<Ty> { let id=self.names.get(name)?;
        self.definitions[*id].plain.map(Ty::Aggregate) }
    pub fn constructor(&self,name:&str,expected:Option<Ty>)->Result<Ty> {
        if let Some(t)=self.named_record(name) { return Ok(t); }
        let matching = expected.filter(|t| self.get(*t).and_then(|record| record.origin.as_ref())
            .is_some_and(|(id, _)| self.names.get(name) == Some(id)));
        // A `${...}` text is such a record (parser/interpolation.rs): where something else is
        // expected, say what it is rather than how to settle a generic record.
        if name.starts_with("Format#") && matching.is_none() {
            return Err(error("scalar expression type mismatch: a text with `${...}` is a format, not a `&str`; print it with `console.print(...)`, write it without an end of line with `console.write_format(...)`, or add it to a String with `push_format`"));
        }
        matching.ok_or_else(|| {
            let names = self.record_parameters(name).unwrap_or_default();
            let written = names.iter().position(|n| n.contains(['.', '#'])).unwrap_or(names.len());
            let params = names[..written].join(", ");
            error(format!("generic record constructor requires a matching concrete expected type: the fields and uses do not determine `{name}<{params}>`. Write its type on the `let` or supply typed fields"))
        })
    }
    /// A generic record's type from the types of the values given for its fields, when they
    /// settle every type parameter: `Pack(data, 0)` with `data` a `allocation<U64>` is a
    /// `Pack<U64>`. `None` when a parameter is left open. The constructor's own check then
    /// holds each value to its field's type as usual.
    pub fn constructed_from(&mut self,name:&str,fields:&[Option<Ty>],given:&[Option<Ty>])->Result<Option<Ty>> {
        let Some(&id)=self.names.get(name) else { return Ok(None) };
        let d=&self.definitions[id];
        if d.parameters.is_empty()||d.fields.len()!=fields.len() { return Ok(None); }
        let mut solved=vec![None;d.parameters.len()];
        for(slot,given)in solved.iter_mut().zip(given){*slot=*given;}
        let patterns=d.fields.iter().map(|(_,t)|t.clone()).collect::<Vec<_>>();
        for(pattern,actual)in patterns.iter().zip(fields){ if let Some(actual)=actual { self.settle(pattern,*actual,&mut solved,0); } }
        let Some(args)=solved.into_iter().collect::<Option<Vec<_>>>() else { return Ok(None) };
        self.record(id,&args).map(Some)
    }
    /// The type parameters a field's declared type fixes, given the type of the value for it.
    fn settle(&self,pattern:&TemplateType,actual:Ty,solved:&mut [Option<Ty>],depth:usize) {
        use TemplateType as T;
        if depth>16 { return; }
        match pattern {
            T::Param(i) => { if let Some(slot)=solved.get_mut(*i) { if slot.is_none() { *slot=Some(actual); } } }
            T::Pointer(kind, element) => if let Ty::Pointer(actual_kind, b)=actual && *kind == actual_kind { let held=self.element_layouts[b as usize].element; self.settle(element,held,solved,depth+1); },
            T::OwnedBox(element) => if let Ty::OwnedBox(b)=actual { let held=self.element_layouts[b as usize].element; self.settle(element,held,solved,depth+1); },
            T::Token(kind, element) => if let Ty::Token(actual_kind, b)=actual && *kind == actual_kind { let held=self.element_layouts[b as usize].element; self.settle(element,held,solved,depth+1); },
            T::Allocation(element) => if let Ty::Allocation(b)=actual { if self.element_layouts[b as usize].direct { let held=self.element_layouts[b as usize].element; self.settle(element,held,solved,depth+1); } },
            T::Record(id,args) => if let Some(Aggregate{origin:Some((origin,given)),..})=self.get(actual) {
                if origin==id { for(pattern,actual)in args.iter().zip(given.clone()){ self.settle(pattern,actual,solved,depth+1); } }
            },
            T::ArrayBy(element,_) | T::Array(element,_) => if let Some(a)=self.get(actual)
                && let Kind::Array(ty,_) = a.kind { self.settle(element,ty,solved,depth+1); },
            // Through a reference, and through a slice to its elements: `Cursor(numbers.slice(), 0)`.
            T::Shared(inner)|T::Unique(inner) => match (&**inner,actual) {
                (T::Slice(element),Ty::Borrow{pointee:super::logical_body::Pointee::Slice(i),..}) if !self.is_str(i) => self.settle(element,self.slice_element(i),solved,depth+1),
                (inner,Ty::Borrow{pointee,..}) => self.settle(inner,pointee.ty(),solved,depth+1),
                _ => {}
            },
            _ => {}
        }
    }
    pub fn result(&mut self,arms:[Ty;2])->Result<Ty> {
        if let Some(id)=self.sums.iter().position(|s| s.origin.is_none() && !s.anonymous && s.arms==arms) { return Ok(Ty::Sum(id as u32)); }
        self.intern_sum(arms.to_vec(),vec!["Ok".into(),"Err".into()],None)
    }
    /// The anonymous sum with exactly these tags and payloads. Tag order does not matter and there is one per shape.
    pub fn union(&mut self, mut variants: Vec<(String,Ty)>) -> Result<Ty> {
        if variants.first().is_some_and(|(n,_)| n=="#row") { self.splice_row(&mut variants,true)?; }
        variants.sort_by(|a,b| a.0.cmp(&b.0));
        if variants.is_empty() || variants.len()>32 { return Err(error("an anonymous sum has between 1 and 32 tags")); }
        if variants.windows(2).any(|w| w[0].0==w[1].0) { return Err(error("an anonymous sum names each tag once")); }
        let same=|s:&Sum| s.anonymous && s.names.len()==variants.len() && s.names.iter().zip(&s.arms).zip(&variants).all(|((n,t),(m,u))| n==m && t==u);
        if let Some(id)=self.sums.iter().position(same) { return Ok(Ty::Sum(id as u32)); }
        let (names,arms)=variants.into_iter().unzip();
        let ty=self.intern_sum(arms,names,None)?;
        let Ty::Sum(id)=ty else { unreachable!() }; self.sums[id as usize].anonymous=true; Ok(ty)
    }
    /// How a value of the anonymous sum `from` becomes one of `to`: for each tag of `from`, its tag in `to`.
    /// Every tag of `from` must be in `to` and hold the same type. `None` when it is not a widening.
    pub fn widening(&self,from:Ty,to:Ty)->Option<Vec<u8>> {
        let (a,b)=(self.sum(from)?,self.sum(to)?);
        if !a.anonymous || !b.anonymous || from==to { return None; }
        a.names.iter().zip(&a.arms).map(|(name,arm)| b.names.iter().position(|n| n==name).filter(|at| b.arms[*at]==*arm).map(|at| at as u8)).collect()
    }
    fn intern_sum(&mut self,arms:Vec<Ty>,names:Vec<String>,origin:Option<(usize,Vec<Ty>)>)->Result<Ty> {
        if let Some(arm)=arms.iter().find(|t| self.immovable_type(**t)) {
            return Err(error(format!("`{}` is `!Move`: a `Result` or another sum holding one would move it in and out; a `!Move` value is made in its place and never moved (OWNERSHIP-DESIGN §8)", self.type_name(*arm).unwrap_or_default())));
        }
        let properties=self.combine(arms.iter().copied());
        let concrete=arms.iter().all(|t|self.concrete(*t))&&origin.iter().all(|(_,args)|args.iter().all(|t|self.concrete(*t)));
        let id=self.sums.len(); self.sums.push(Sum { arms, names, origin, concrete, properties, anonymous: false, building: false, recursive: false }); self.walked_grow(); let ty=Ty::Sum(id as u32); self.order.push(LayoutEntry::Value(ty)); Ok(ty)
    }
    /// The declared sum `id` at these type arguments.
    fn declared_sum(&mut self,id:usize,args:&[Ty])->Result<Ty> {
        let normalized = self.nominal_arguments(args)?;
        let args = normalized.as_deref().unwrap_or(args);
        self.unmoved_arguments(&self.sum_definitions[id].name.clone(), args)?;
        const ITSELF:&str="a sum type can contain itself only through indirection: its values have a fixed size";
        let expanded = if self.formation.is_some() { self.data_arguments(&self.sum_definitions[id].name.clone(), args)? } else { None };
        if let Some(found)=self.sums.iter().position(|s| s.origin.as_ref().is_some_and(|(d,a)| *d==id && a==args)) {
            if self.sums[found].building { self.sums[found].recursive=true; }
            return Ok(Ty::Sum(found as u32));
        }
        if self.sums.iter().filter(|s| s.building).count()>=16 { return Err(error(ITSELF)); }
        // The type exists before its variants do, so that an allocation inside it can name it.
        // Until then it is an owner of unknown shape; a sum that holds itself is one anyway.
        let variants=self.sum_definitions[id].variants.clone();
        let found=self.sums.len(); let ty=Ty::Sum(found as u32);
        let concrete=args.iter().all(|t|self.concrete(*t));
        self.sums.push(Sum { arms: vec![], names: variants.iter().map(|(n,_)|n.clone()).collect(), origin: Some((id,args.to_vec())), concrete,
            properties: Properties{copy:false,implicit_discard:false}, anonymous: false, building: true, recursive: false }); self.walked_grow();
        let args = expanded.as_deref().unwrap_or(args);
        let arms=variants.iter().map(|(_,t)| self.materialize(t,args)).collect::<Result<Vec<_>>>()?;
        // A variant's payload is moved in when the value is made and out when it is matched by
        // value, and the sum itself is moved as a whole: a `!Move` value is never one.
        if let Some(arm)=arms.iter().find(|t| self.immovable_type(**t)) {
            let shown=self.sum_definitions[id].name.split('@').next().unwrap_or_default().to_string();
            return Err(error(format!("`{}` is `!Move`, and `{shown}` holds one in a variant: a sum's value is moved as a whole, and its payload in and out of it, where a `!Move` value is made in its place and never moved (OWNERSHIP-DESIGN §8); hold it behind a `Box` or a reference", self.type_name(*arm).unwrap_or_default())));
        }
        let recursive=self.sums[found].recursive;
        // Naming itself is fine behind an allocation, whose handle has a fixed size; held directly, the value would have none.
        if recursive && arms.iter().any(|t| self.holds_inline(*t,ty,0)) { return Err(error(ITSELF)); }
        if recursive && arms.iter().any(|t| self.lends(*t)) { return Err(error("a sum that is stored in an allocation cannot hold a reference")); }
        let mut properties=if recursive { Properties{copy:false,implicit_discard:false} } else { self.combine(arms.iter().copied()) };
        if self.sum_definitions[id].name.starts_with("Dyn#") { properties.copy = false; }
        let concrete=concrete&&arms.iter().all(|t|self.concrete(*t));
        let sum=&mut self.sums[found]; sum.arms=arms; sum.properties=properties; sum.concrete=concrete; sum.building=false;
        if recursive { self.settle_properties(); }
        self.order.push(LayoutEntry::Value(ty)); Ok(ty)
    }
    /// A type that names itself (`Node<'a>` through `&'a GhostCell<G, Node<'a, G>>`) was named
    /// while it was being built, so a type made meanwhile (`GhostCell<G, Node<'a, G>>`) read its
    /// properties before it had any. Once no type is being built, each is read again from what it
    /// holds, until none changes.
    fn settle_properties(&mut self) {
        if self.aggregates.iter().any(|a| a.building) || self.sums.iter().any(|s| s.building) { return; }
        loop {
            let mut changed=false;
            for i in 0..self.aggregates.len() {
                let a=&self.aggregates[i];
                let properties=match (&a.kind,&a.origin) {
                    (Kind::Array(element,_),_)=>self.properties(*element),
                    // A `!Move` record is never copied, whatever its fields are (as `record` made it).
                    (Kind::Record(name),origin)=>{
                        let p=self.combine(a.fields.iter().map(|f|f.ty));
                        if origin.as_ref().is_some_and(|(id,_)| self.definitions[*id].unique) || self.immovable.contains(name) { Properties{copy:false,..p} } else { p }
                    }
                };
                if self.aggregates[i].fields.is_empty() { continue; }
                if properties!=self.aggregates[i].properties { self.aggregates[i].properties=properties; changed=true; }
            }
            for i in 0..self.sums.len() {
                let s=&self.sums[i];
                if s.recursive || s.arms.is_empty() { continue; }
                let mut properties=self.combine(s.arms.iter().copied());
                if s.origin.as_ref().is_some_and(|(id, _)| self.sum_definitions[*id].name.starts_with("Dyn#")) { properties.copy = false; }
                if properties!=self.sums[i].properties { self.sums[i].properties=properties; changed=true; }
            }
            if !changed { break; }
        }
    }
    /// Whether a value of type `t` holds a `target` directly, not behind an allocation.
    fn holds_inline(&self,t:Ty,target:Ty,depth:usize)->bool { t==target || depth<32 && match t {
        Ty::Aggregate(i)=>self.aggregates[i as usize].fields.iter().any(|f| self.holds_inline(f.ty,target,depth+1))
            || matches!(self.aggregates[i as usize].kind,Kind::Array(element,_) if self.holds_inline(element,target,depth+1)),
        Ty::Sum(i)=>self.sums[i as usize].arms.iter().any(|t| self.holds_inline(*t,target,depth+1)),
        _=>false } }
    /// The declared name of a record or sum type: where its methods are looked up.
    /// The type arguments of a declared generic type.
    pub fn arguments(&self,t:Ty)->Vec<Ty> { match t {
        Ty::Aggregate(i)=>self.opaque_returns.get(&i).map(|(_,args)|args.clone()).or_else(||self.get(t).and_then(|a|a.origin.as_ref()).map(|(_,args)|args.clone())).unwrap_or_default(),
        // The built-in `Result<T, E>` has no declaration to name its arguments: they are its arms.
        Ty::Sum(_)=>self.sum(t).and_then(|s|s.origin.as_ref()).map(|(_,args)|args.clone()).or_else(||self.result_sum(t).map(|r|r.arms.to_vec())).unwrap_or_default(),_=>Vec::new() } }
    /// Renames a record for a report: `wasm-caps` names a closure's record by where it is written,
    /// as it names the closure's methods, so a method reached through the record is found.
    pub fn rename_record(&mut self, old: &str, new: &str) {
        if let Some(id) = self.names.remove(old) { self.definitions[id].name = new.to_owned(); self.names.insert(new.to_owned(), id); }
    }
    /// The name a type's impls are filed under: its own (`nominal`), or for an anonymous record
    /// its shape's (`{0,1}`), which every record of those labels shares.
    pub fn impl_owner(&self,t:Ty)->Option<std::borrow::Cow<'_,str>> {
        if let Some(name)=self.nominal(t) { return Some(name.into()); }
        // `impl<T> Trait for &T`: the two references are types of one argument, what they point at.
        if let Ty::Borrow{mutable,pointee}=t && !matches!(pointee.ty(),Ty::Slice(_)) { return Some(if mutable { "&mut" } else { "&" }.into()); }
        if !self.is_anonymous(t) { return None; }
        Some(crate::ast::shape_name(self.get(t)?.fields.iter().map(|f|f.name.as_str())).into())
    }
    /// The type arguments an impl for this type is applied to: the type's own, or for an
    /// anonymous record its fields' types, in the order it keeps them.
    pub fn impl_arguments(&self,t:Ty)->Vec<Ty> {
        if self.is_anonymous(t) { return self.get(t).map(|a|a.fields.iter().map(|f|f.ty).collect()).unwrap_or_default(); }
        if let Ty::Borrow{pointee,..}=t && !matches!(pointee.ty(),Ty::Slice(_)) { return vec![pointee.ty()]; }
        self.arguments(t)
    }
    pub fn nominal(&self,t:Ty)->Option<&str> { match t {
        Ty::Unsigned(s)=>Some(s.layout().name),Ty::I64=>Some("I64"),Ty::F64=>Some("F64"),Ty::Bool=>Some("Bool"),
        // Both consoles are instances of the one built-in type, whose methods a library may add to.
        Ty::Console|Ty::Input=>Some("Console"),
        // So is the allocator: `impl Allocator` (library/wasm-tasks.wy).
        Ty::Allocator=>Some("Allocator"),
        // Each right is its own namespace of methods: `impl Dir<Read>`.
        Ty::Host(h)=>Some(h.name()),
        // Borrowed UTF-8 is a type a library may add methods and traits to: `impl str`.
        Ty::Slice(id) if self.is_str(id)=>Some("str"),
        // `impl Show for &str`: a trait whose `Self` is a value, given borrowed UTF-8.
        Ty::Borrow{mutable:false,pointee:super::logical_body::Pointee::Slice(id)} if self.is_str(id)=>Some("&str"),
        Ty::Aggregate(_)=>self.get(t)?.origin.as_ref().map(|(id,_)|self.definitions[*id].name.as_str()),
        // The built-in Result is a type a library may add methods to, like the console.
        // `impl Discard for ()`: the unit type takes traits, so it can stand where a bound asks one.
        Ty::Unit=>Some("()"),
        Ty::Sum(_) if self.result_sum(t).is_some()=>Some("Result"),
        Ty::Sum(_)=>self.sum(t)?.origin.as_ref().map(|(id,_)|self.sum_definitions[*id].name.as_str()),_=>None } }
    /// Whether a value of this type carries a console or allocator, at any depth of records.
    pub fn holds_capability(&self,t:Ty)->bool { self.capability_in(t,0) }
    /// Records nest without cycles (a record holds itself only through an allocation, which is not
    /// followed here), so the walk ends; past 128 levels it fails closed.
    fn capability_in(&self,t:Ty,depth:usize)->bool { match t {
        Ty::Console|Ty::Input|Ty::Allocator|Ty::Host(_)=>true,
        Ty::Aggregate(_) if depth>=128=>true,
        Ty::Aggregate(_)=>self.get(t).is_some_and(|r|r.components().any(|ty|self.capability_in(ty,depth+1))),
        _=>false } }
    /// Like `holds_capability`, and through the arms of sums as well.
    /// Whether a value of this type holds a capability anywhere: in fields, arms, allocation
    /// elements or through references. Each type is visited once, so recursive types end, and
    /// no depth cutoff is needed (there are at most a few hundred types).
    pub fn authority_in(&self,t:Ty,_depth:usize)->bool { self.authority_walk(t,&mut BTreeSet::new()) }
    fn authority_walk(&self,t:Ty,seen:&mut BTreeSet<(u8,u32)>)->bool {
        let key=match t { Ty::Aggregate(i)=>(0,i), Ty::Sum(i)=>(1,i), Ty::Allocation(i)=>(2,i), Ty::OwnedBox(i)=>(5,i), _=>(3,0) };
        if key.0<3 && !seen.insert(key) { return false; }
        match t {
            // A task may hold what its input held, but nothing generic can run it: stepping is
            // `Task.step`, which no trait offers, so a `Vec<Task>` moves tasks and never uses
            // what they hold. `wasm-caps` still lists a function holding one, and a `pure fn`
            // takes none (caps.rs).
            Ty::Host(super::host::Host::Task|super::host::Host::Thread)=>false,
            Ty::Console|Ty::Input|Ty::Allocator|Ty::Host(_)=>true,
            // A library's own authority, granted by the run: not a type argument, not in heap
            // cells, held only where `wasm-caps` sees it (found by an adversarial review).
            Ty::Aggregate(_) if self.nominal(t).is_some_and(|n| self.grantable.contains(n))=>true,
            Ty::Aggregate(_)=>self.get(t).is_some_and(|r|r.components().any(|ty|self.authority_walk(ty,seen))),
            Ty::Sum(_)=>self.sum(t).is_some_and(|s|s.arms.iter().any(|a|self.authority_walk(*a,seen))),
            // A type still being built is taken to hold one: the check fails closed.
            Ty::OwnedBox(i) | Ty::Allocation(i)=>self.element_layouts.get(i as usize).is_none_or(|b|self.authority_walk(b.element,seen)),
            // A slice holds its elements (found by an automated security review).
            Ty::Slice(i)=>self.authority_walk(self.slice_element(i),seen),
            Ty::Borrow{pointee,..}=>!matches!(pointee,super::logical_body::Pointee::Param(..))&&self.authority_walk(pointee.ty(),seen),
            _=>false,
        }
    }
    pub fn has_variant(&self,name:&str)->bool { self.variants.contains_key(name) }
    pub fn has_sum(&self,name:&str)->bool { self.sum_names.contains_key(name) }
    /// The sum type and tag a declared variant name builds. A generic sum needs the expected type.
    /// The name of the one sum with a variant of this name, when it takes no type arguments (so the
    /// variant alone says its type: `Dot == Dot` is `Shape.eq(&Dot, &Dot)`).
    /// The name a record or sum type was declared with, as a static call names it (`Shape.eq`),
    /// when the name finds that declaration.
    pub fn declared_name(&self,t:Ty)->Option<String> {
        match t {
            Ty::Sum(_) => { let (id,_)=self.sum(t)?.origin.as_ref()?; let name=&self.sum_definitions.get(*id)?.name; (self.sum_names.get(name)==Some(id)).then(|| name.clone()) }
            Ty::Aggregate(_) => { let (id,_)=self.get(t)?.origin.as_ref()?; let name=&self.definitions.get(*id)?.name; (self.names.get(name)==Some(id)).then(|| name.clone()) }
            _ => None,
        }
    }
    /// Whether some sum has a variant of this name (a generic one's included).
    pub fn is_variant(&self,name:&str)->bool { self.variants.contains_key(name) }
    pub fn plain_sum_of_variant(&self,name:&str)->Option<String> {
        let [(id,_)]=self.variants.get(name)?.as_slice() else { return None };
        let definition=&self.sum_definitions[*id];
        definition.parameters.is_empty().then(|| definition.name.clone())
    }
    /// Infer only within one identified sum. Which variant was written
    /// must not depend on a later payload happening to fit.
    pub fn variant_from(&mut self, owner: Option<&str>, tag: &str, payload: Ty) -> Option<Ty> {
        let candidates = self.variants.get(tag)?;
        let (id, index) = match owner {
            Some(sum) => {
                let id = *self.sum_names.get(sum)?;
                *candidates.iter().find(|(candidate, _)| *candidate == id)?
            }
            None => {
                let [only] = candidates.as_slice() else { return None };
                *only
            }
        };
        let definition = &self.sum_definitions[id];
        if definition.parameters.is_empty() { return None; }
        let mut solved = vec![None; definition.parameters.len()];
        self.settle(&definition.variants[index].1, payload, &mut solved, 0);
        let args = solved.into_iter().collect::<Option<Vec<_>>>()?;
        self.declared_sum(id, &args).ok()
    }
    pub fn variant(&self,name:&str,expected:Option<Ty>)->Result<(Ty,u8)> {
        let candidates=self.variants.get(name).ok_or_else(|| error("unknown variant"))?;
        for &(id,tag) in candidates {
            if let Some(t)=expected.filter(|t| self.sum(*t).is_some_and(|s| s.origin.as_ref().is_some_and(|(d,_)| *d==id))) { return Ok((t,tag as u8)); }
        }
        let &[(id,tag)]=candidates.as_slice() else {
            let types=candidates.iter().map(|(id,_)| self.sum_definitions[*id].name.as_str()).collect::<Vec<_>>().join(", ");
            return Err(error(format!("`{name}` is a variant of more than one type ({types}): build it where its type is expected, such as an annotated binding or a parameter")));
        };
        self.variant_at(id,tag,expected)
    }
    /// `Right.Io`: the variant of the sum named, whatever else has a variant of that name.
    pub fn variant_in(&self,sum:&str,name:&str,expected:Option<Ty>)->Result<(Ty,u8)> {
        let id=*self.sum_names.get(sum).ok_or_else(|| error("unknown sum type"))?;
        let &(_,tag)=self.variants.get(name).and_then(|c| c.iter().find(|(d,_)| *d==id)).ok_or_else(|| error("this type has no variant of that name"))?;
        self.variant_at(id,tag,expected)
    }
    pub fn variant_of(&self,sum:&str,name:&str)->bool { self.sum_names.get(sum).is_some_and(|id| self.variants.get(name).is_some_and(|c| c.iter().any(|(d,_)| d==id))) }
    fn variant_at(&self,id:usize,tag:usize,expected:Option<Ty>)->Result<(Ty,u8)> {
        let of=|s:&Sum| s.origin.as_ref().is_some_and(|(d,_)| *d==id);
        if let Some(t)=expected.filter(|t| self.sum(*t).is_some_and(of)) { return Ok((t,tag as u8)); }
        if self.sum_definitions[id].parameters.is_empty() {
            let found=self.sums.iter().position(of).expect("a sum without type parameters is built with the program");
            return Ok((Ty::Sum(found as u32),tag as u8));
        }
        Err(error("a variant of a generic type needs its type from the context: annotate the binding"))
    }
    pub fn get(&self,t:Ty)->Option<&Aggregate> { if let Ty::Aggregate(i)=t { self.aggregates.get(i as usize) } else { None } }
    pub fn sum(&self,t:Ty)->Option<&Sum> { if let Ty::Sum(i)=t { self.sums.get(i as usize) } else { None } }
    /// `Result<A, B>` only: the two-arm sum the proof models know.
    pub fn result_sum(&self,t:Ty)->Option<ResultSum> { self.sum(t).filter(|s| s.origin.is_none() && !s.anonymous).map(|s| ResultSum { arms: [s.arms[0], s.arms[1]] }) }

    /// The arm whose immediate record payload a scalar contract covers.
    /// Use the resolved tag, including when a user-defined optional type
    /// has its empty arm first. Anonymous sums can be retagged.
    pub fn invariant_payload(&self, ty: Ty) -> Option<(u8, &str, Ty)> {
        let sum = self.sum(ty)?;
        if sum.anonymous { return None; }
        let arm = if sum.origin.is_none() { 0 } else {
            match sum.arms.as_slice() {
                [Ty::Unit, Ty::Aggregate(_)] => 1,
                [Ty::Aggregate(_), Ty::Unit] => 0,
                _ => return None,
            }
        };
        Some((arm as u8, &sum.names[arm], sum.arms[arm]))
    }
    /// A permission token for cells of `element`: cells of a direct allocation, as
    /// `Allocation<T>`'s are (docs/pointer-memory.md, "Permission tokens").
    /// The element layout of a `Cell<T>`'s value, for `memory.cell_get`, `cell_set` and `cell_replace`.
    pub fn cell_element(&mut self, element: Ty) -> Result<u32> { self.element_layout_id(element, true) }
    pub fn token(&mut self, kind: super::logical_body::Ghost, element: Ty) -> Result<Ty> {
        Ok(Ty::Token(kind, self.element_layout_id(element, true)?))
    }
    /// The element layout `memory.address` names: a word's.
    pub fn address_layout(&mut self, element: Ty) -> Result<u32> { self.element_layout_id(element, false) }
    pub fn pointer_to(&mut self, kind: PointerKind, element: Ty) -> Result<Ty> {
        if self.immovable_type(element) { return Err(error(format!("`{}` is `!Move`: a raw pointer's operations move values in and out; reach it by reference", self.type_name(element).unwrap_or_default()))); }
        // Unit has zero stride and is only supported in direct storage.
        let id = self.element_layout_id(element, element == Ty::Unit)?;
        Ok(Ty::Pointer(kind, id))
    }
    /// The layout of a slice type by its number, as text.
    pub fn slice_layout(&self, id: usize) -> Option<String> { self.slices.get(id).map(|slice| format!("{slice:?}")) }
    pub fn element_layouts(&self)->&[ElementLayout] { &self.element_layouts }
    pub fn owner_field(&self,t:Ty)->Option<&Field> { self.get(t)?.fields.iter().find(|f| !self.properties(f.ty).copy) }
    /// The one owner field of a record that has exactly one.
    pub fn sole_owner_field(&self,t:Ty)->Option<&Field> { let mut owners=self.get(t)?.fields.iter().filter(|f| !self.properties(f.ty).copy);let first=owners.next()?;owners.next().is_none().then_some(first) }
    /// Whether `t` is a record declared as `name`. When several files declare one, each becomes
    /// `Name@file` (parser/private_types.rs), so a program with a type of its own named `Cell`
    /// changes what `record_name` gives for the library's. A rule about a library type asks this,
    /// with `sealed_in` for whose it is.
    pub fn record_called(&self,t:Ty,name:&str)->bool { self.record_name(t).is_some_and(|n| n.split('@').next()==Some(name)) }
    pub fn record_name(&self,t:Ty)->Option<&str> { match &self.get(t)?.kind { Kind::Record(name)=>Some(name),_=>None } }
    /// Whether a value of this type holds a permission token: is one, points at one, or is a
    /// tuple or sum with one in it (OWNERSHIP-DESIGN §5).
    pub fn holds_token(&self, t: Ty) -> bool { self.holds(t, |t| matches!(t, Ty::Token(..))) }
    /// Whether a value of this type holds a `GhostPool<T>`, which `memory.claim` and
    /// `memory.pool_add` change through a shared reference (OWNERSHIP-DESIGN §5).
    /// An arena's chunks (`GhostChunks<H>`) change through `&` too, and count as a pool here.
    pub fn holds_pool(&self, t: Ty) -> bool {
        self.holds(t, |t| matches!(t, Ty::Token(Ghost::Pool | Ghost::Chunks, _)))
    }
    /// Whether a value of this type changes through a shared reference to it: it holds a pool,
    /// an arena's chunks or a `Cell`.
    pub fn changes_through_shared(&self,t:Ty)->bool { self.holds_pool(t) || self.holds_cell(t) }
    /// A value that holds references (`views`), one of them a `&mut`, or to what changes through
    /// `&`, or what a type parameter stands for, which may be either.
    pub fn changing_views(&self, t: Ty) -> bool {
        self.views(t) && (self.lends_unique(t) || self.changes_through_shared(t) || self.holds(t, |t| self.borrowed_parameter(t)))
    }
    /// Whether a value of this type holds an arena's chunks (`GhostChunks<H>`).
    pub fn holds_chunks(&self, t: Ty) -> bool {
        self.holds(t, |t| matches!(t, Ty::Token(Ghost::Chunks, _)))
    }
    /// Whether a value of this type holds a `Cell` (a sealed record of that name: the standard
    /// library's, `import interior`), whose value changes through `&`.
    pub fn holds_cell(&self, t: Ty) -> bool {
        self.holds(t, |t| self.record_called(t, "Cell") && self.sealed_in(t).is_some())
    }

    /// Follow references, fields and variants up to the existing depth limit. Two fields can
    /// point back to the same record. Revisit it only when a shorter path lets us look deeper.
    /// Keep this local to one query: a recursive record may still be acquiring fields.
    fn holds(&self, t: Ty, test: impl Fn(Ty) -> bool) -> bool {
        fn visit(types: &Types, t: Ty, depth: u8, seen: &mut Vec<u8>, test: &impl Fn(Ty) -> bool) -> bool {
            if test(t) { return true; }
            if depth == 32 { return false; }
            let slot = match t {
                Ty::Borrow { pointee, .. } => return visit(types, pointee.ty(), depth + 1, seen, test),
                Ty::Aggregate(i) => i as usize,
                Ty::Sum(i) => types.aggregates.len() + i as usize,
                _ => return false,
            };
            // Flat records and sums need no scratch space.
            if depth != 0 {
                if seen.is_empty() { seen.resize(types.aggregates.len() + types.sums.len(), u8::MAX); }
                if seen[slot] <= depth { return false; }
                seen[slot] = depth;
            }
            let child = |ty| visit(types, ty, depth + 1, seen, test);
            match t {
                Ty::Aggregate(i) => types.aggregates[i as usize].components().any(child),
                Ty::Sum(i) => types.sums[i as usize].arms.iter().copied().any(child),
                _ => unreachable!(),
            }
        }
        visit(self, t, 0, &mut Vec::new(), &test)
    }
    pub fn supported_linear(&self,t:Ty)->bool { match t { Ty::OwnedBox(_) | Ty::Allocation(_) | Ty::Token(..)=>true,
        // A file being written: it must be finished or abandoned, never dropped.
        Ty::Host(super::host::Host::File(super::host::Right::Write)|super::host::Host::Task|super::host::Host::Thread|super::host::Host::P384Key)=>true,Ty::Param{owner,index}=>self.any.contains(&(owner,index)),Ty::Aggregate(i)=>self.aggregates[i as usize].building||self.owner_field(t).is_some()||self.discards_itself(t)||self.unique(t),Ty::Sum(i)=>self.sums[i as usize].building||self.sums[i as usize].arms.iter().any(|t| self.supported_linear(*t))||self.discards_itself(t),_=>false } }
    /// Whether this record family opts out of copying.
    pub fn unique(&self,t:Ty)->bool { self.get(t).and_then(|a| a.origin.as_ref()).is_some_and(|(id,_)| self.definitions[*id].unique) }
    /// Whether values of the type are made in their final place and never moved: a record that
    /// says `impl !Move` (OWNERSHIP-DESIGN §8, case 3), a `?Move` type parameter, or a sum that
    /// holds one. A record holding one must say `impl !Move` itself, and a sum, array, tuple or
    /// anonymous record holding one is refused where its type is made (`declared_sum`,
    /// `intern_sum`, `array`, `anonymous`).
    pub fn immovable_type(&self,t:Ty)->bool {
        match t {
            Ty::Aggregate(i) => !self.immovable.is_empty() && matches!(&self.aggregates[i as usize].kind, Kind::Record(name) if self.immovable.contains(name)),
            Ty::Sum(i) => self.any_immovable() && self.sums[i as usize].arms.iter().any(|arm| self.immovable_type(*arm)),
            Ty::Param{owner,index} => !self.unmoved_params.is_empty() && self.unmoved_params.contains(&(owner,index)),
            _ => false,
        }
    }
    /// Whether any type or type parameter of the program is `!Move` or `?Move`: nothing below
    /// asks further where none is.
    pub fn any_immovable(&self)->bool { !self.immovable.is_empty() || !self.unmoved_params.is_empty() }
    /// A generic type given type arguments: a `!Move` one only where its parameter says `?Move`.
    fn unmoved_arguments(&self,name:&str,args:&[Ty])->Result<()> {
        if self.immovable.is_empty() { return Ok(()); }
        for (index,t) in args.iter().enumerate() {
            if self.immovable_type(*t) && !self.unmoved.contains(&(name.to_string(),index)) {
                let shown=name.split('@').next().unwrap_or(name);
                let held=self.type_name(*t).ok().filter(|s|!s.is_empty()).unwrap_or_else(||"T".into());
                return Err(error(format!("`{held}` is `!Move`, and `{shown}`'s type parameter does not say `?Move`: a type parameter is a type whose values move, unless it says `T: ?Move` (OWNERSHIP-DESIGN §8)")));
            }
        }
        Ok(())
    }
    /// Whether the type has a `discard` written for it by hand (`own_discard`).
    pub fn discards_itself(&self,t:Ty)->bool { !self.own_discard.is_empty()&&self.nominal(t).is_some_and(|name|self.own_discard.contains(name)) }
    pub fn properties(&self,t:Ty)->Properties { match t {
        // Function parameters carry the explicit fixed CopyStorage family, never a layout.
        Ty::Param{owner,index} if self.any.contains(&(owner,index))=>Properties{copy:false,implicit_discard:false},
        // A `?Move` parameter's values are never copied, and are only held behind references.
        Ty::Param{owner,index} if !self.unmoved_params.is_empty()&&self.unmoved_params.contains(&(owner,index))=>Properties{copy:false,implicit_discard:false},
        Ty::Param{..}=>Properties{copy:true,implicit_discard:true},
        Ty::Host(super::host::Host::File(super::host::Right::Write)|super::host::Host::Task|super::host::Host::Thread|super::host::Host::P384Key)=>Properties{copy:false,implicit_discard:false},
        Ty::Console|Ty::Input|Ty::Allocator|Ty::Host(_)=>Properties{copy:false,implicit_discard:true},Ty::Borrow{mutable:false,..}=>Properties{copy:true,implicit_discard:true},
        // A unique reference is not copied; dropping one loses nothing.
        Ty::Borrow{..}=>Properties{copy:false,implicit_discard:true},
        Ty::OwnedBox(_) | Ty::Allocation(_)=>Properties{copy:false,implicit_discard:false},
        // A permission token is linear: moved, never copied, and consumed only by the operation
        // that ends it (OWNERSHIP-DESIGN §5).
        Ty::Token(..)=>Properties{copy:false,implicit_discard:false},
        Ty::Aggregate(_)|Ty::Sum(_)=>{
            let p=match t { Ty::Aggregate(i)=>self.aggregates[i as usize].properties, Ty::Sum(i)=>self.sums[i as usize].properties, _=>unreachable!() };
            // A type that says itself how it is discarded is ended by that, at its scope's end
            // too: never by doing nothing, though everything it holds would be. (One that is
            // copied has no one end: its `discard` runs where it is called.)
            if self.discards_itself(t) { Properties{copy:false,implicit_discard:false} } else { p }
        },
        _=>Properties{copy:true,implicit_discard:true} } }
    fn combine(&self,types:impl Iterator<Item=Ty>)->Properties { types.fold(Properties{copy:true,implicit_discard:true},|p,t| { let next=self.properties(t); Properties{copy:p.copy&&next.copy,implicit_discard:p.implicit_discard&&next.implicit_discard} }) }
    pub fn type_name(&self,t:Ty)->Result<String> {
        let mut out=String::new();self.name_inner(t,&mut out,0,&mut 0,None)?;Ok(out)
    }
    fn name_append(out:&mut String,s:&str)->Result<()> {
        if out.len().checked_add(s.len()).is_none_or(|n|n>super::MAX_SOURCE_BYTES){return Err(error("semantic type name complexity limit"));}
        out.push_str(s);Ok(())
    }
    /// The type as a source would write it, its references without lifetimes: what reads back as
    /// the same type. `generics` are the type parameters in scope. One no source can
    /// write (a brand, the type behind an `impl Trait` result) is noted in `hidden`, under a
    /// name it is given there and with the bounds that are known of it.
    pub fn spelled(&self, t: Ty, generics: &[String], hidden: &mut Vec<Hidden>, depth: usize) -> Option<a::Type> {
        if depth > 16 { return None; }
        let mut inner = |t: Ty| self.spelled(t, generics, hidden, depth + 1);
        let mut named = |name: &str, arguments: &[Ty]| Some(a::Type::Named(name.to_string(), arguments.iter().map(|t| inner(*t)).collect::<Option<_>>()?));
        match t {
            Ty::Param { index, .. } => generics.get(index as usize).map(|g| a::Type::Named(g.clone(), Vec::new())),
            Ty::Unit => Some(a::Type::Unit),
            Ty::OwnedBox(i) => named("Box", &[self.element_layouts[i as usize].element]),
            Ty::Allocation(i) => named("Allocation", &[self.element_layouts[i as usize].element]),
            Ty::Slice(i) if self.is_str(i) => named("str", &[]),
            Ty::Slice(i) => Some(a::Type::Slice(Box::new(inner(self.slice_element(i))?))),
            Ty::Borrow { mutable, pointee } => Some(a::Type::borrow(mutable, inner(pointee.ty())?)),
            Ty::Aggregate(i) => {
                let aggregate = &self.aggregates[i as usize];
                let brand = self.brands.iter().any(|(b, _)| *b == t);
                if brand || self.opaque_returns.contains_key(&i) { return self.hide(t, brand, generics, hidden, depth); }
                match (&aggregate.origin, &aggregate.kind) {
                    (Some((_, arguments)), Kind::Record(name)) => named(name, arguments),
                    (None, Kind::Array(element, Extent::Fixed(length))) => Some(a::Type::Array { element: Box::new(inner(*element)?), length: u64::from(*length) }),
                    (None, Kind::Array(_, Extent::Open(_))) => None,
                    (None, Kind::Record(_)) => Some(a::Type::Record(aggregate.fields.iter().map(|f| Some((f.name.clone(), inner(f.ty)?))).collect::<Option<_>>()?)),
                    _ => None,
                }
            }
            Ty::Sum(i) => {
                let sum = &self.sums[i as usize];
                if sum.anonymous { return Some(a::Type::Union(sum.names.iter().zip(&sum.arms).map(|(n, t)| Some((n.clone(), if *t == Ty::Unit { None } else { Some(inner(*t)?) }))).collect::<Option<_>>()?)); }
                match &sum.origin { Some((id, arguments)) => named(&self.sum_definitions[*id].name, arguments), None => named("Result", &sum.arms) }
            }
            Ty::Pointer(..) | Ty::Token(..) => None,
            // A number, `Bool` or a capability, which is one name and what it may do (`Console<Write>`).
            t => {
                let mut name = String::new();
                self.name_inner(t, &mut name, 0, &mut 0, None).ok()?;
                let (head, rest) = name.split_once('<').map_or((name.as_str(), None), |(head, rest)| (head, rest.strip_suffix('>')));
                Some(a::Type::Named(head.to_string(), rest.map(|r| r.split(" + ").map(|r| a::Type::Named(r.to_string(), Vec::new())).collect()).unwrap_or_default()))
            }
        }
    }
    fn hide(&self, t: Ty, brand: bool, generics: &[String], hidden: &mut Vec<Hidden>, depth: usize) -> Option<a::Type> {
        let named = |name: &str| a::Type::Named(name.to_string(), Vec::new());
        if let Some(known) = hidden.iter().find(|h| h.ty == t) { return Some(named(&known.name)); }
        let mut bounds = Vec::new();
        if brand { bounds.push("Brand".to_string()); }
        if let Some((owner, arguments)) = self.opaque_return_parts(t).map(|(owner, arguments, _)| (owner, arguments.to_vec())) {
            for bound in self.opaque_traits.get(&owner.0).into_iter().flat_map(|c| &c.heads) {
                // A parameter of the function that gave it stands for what this call gave.
                let given = |t: Ty| self.view_type(t, owner, &arguments.iter().copied().map(Some).collect::<Vec<_>>(), 0);
                let mut written = Vec::new();
                for input in &bound.inputs { written.push(self.spelled(given(*input)?, generics, hidden, depth + 1)?.render()); }
                for (label, output) in &bound.outputs { written.push(format!("{label} = {}", self.spelled(given(*output)?, generics, hidden, depth + 1)?.render())); }
                bounds.push(if written.is_empty() { bound.name.clone() } else { format!("{}<{}>", bound.name, written.join(", ")) });
            }
        }
        let name = format!("#Captured{}{}", if brand { "Brand" } else { "" }, hidden.len());
        hidden.push(Hidden { ty: t, any: self.lends(t), name: name.clone(), bounds });
        Some(named(&name))
    }
    pub(super) fn display_type(&self, t: Ty, owner: FunctionId, names: &[String]) -> Result<String> {
        let mut out = String::new();
        self.name_inner(t, &mut out, 0, &mut 0, Some((owner, names)))?;
        Ok(out)
    }

    fn name_inner(&self,t:Ty,out:&mut String,depth:usize,visits:&mut usize,scope:Option<(FunctionId,&[String])>)->Result<()> {
        *visits+=1;if depth>16||*visits>4096{return Err(error("semantic type name complexity limit"));}
        match t {
            Ty::Const(_) => {
                let c = self.constant(t).ok_or_else(|| error("unbound scalar argument"))?;
                let name = match scope { Some((owner,names)) => c.display(self,owner,names), None => c.name() };
                Self::name_append(out, &name)?;
            }
            Ty::Param { owner, index } if let Some((of, names)) = scope && owner == of =>
                Self::name_append(out, names.get(index as usize).map_or("?", String::as_str))?,
            Ty::Param{..}=>return Err(error("unbound function type parameter has no canonical concrete name")),
            Ty::Unsigned(s)=>Self::name_append(out,s.layout().name)?,Ty::I64=>Self::name_append(out,"I64")?,Ty::F64=>Self::name_append(out,"F64")?,Ty::Bool=>Self::name_append(out,"Bool")?,
            Ty::Unit=>Self::name_append(out,"()")?,Ty::Console=>Self::name_append(out,"Console<Write>")?,Ty::Input=>Self::name_append(out,"Console<Read>")?,Ty::Host(h)=>Self::name_append(out,h.name())?,Ty::Allocator=>Self::name_append(out,"Allocator")?,
            Ty::Pointer(kind, i)=>{Self::name_append(out, match kind { PointerKind::Const => "*const ", PointerKind::Mut => "*mut " })?;
                self.name_inner(self.element_layouts[i as usize].element,out,depth+1,visits,scope)?;
            },
            Ty::OwnedBox(i)=>{Self::name_append(out,"Box<")?;self.name_inner(self.element_layouts[i as usize].element,out,depth+1,visits,scope)?;Self::name_append(out,">")?;},
            Ty::Allocation(i)=>{Self::name_append(out,"Allocation<")?;self.name_inner(self.element_layouts[i as usize].element,out,depth+1,visits,scope)?;Self::name_append(out,">")?;},
            Ty::Token(kind,i)=>{Self::name_append(out,kind.name())?;Self::name_append(out,"<")?;self.name_inner(self.element_layouts[i as usize].element,out,depth+1,visits,scope)?;Self::name_append(out,">")?;},
            Ty::Slice(i) if self.is_str(i) => Self::name_append(out,"str")?,
            Ty::Slice(i)=>{Self::name_append(out,"[")?;self.name_inner(self.slice_element(i),out,depth+1,visits,scope)?;Self::name_append(out,"]")?;},
            Ty::Aggregate(i)=>{let a=&self.aggregates[i as usize];if let Some((_,args))=&a.origin {
                let Kind::Record(name)=&a.kind else{unreachable!()};
                Self::name_append(out,name)?;
                if !args.is_empty(){Self::name_append(out,"<")?;for(i,t)in args.iter().enumerate(){if i!=0{Self::name_append(out,", ")?;}self.name_inner(*t,out,depth+1,visits,scope)?;}Self::name_append(out,">")?;}
            }else if let Some(origin)=self.brands.iter().find(|(b,_)| *b==t).map(|(_,o)| o.clone()){
                // A brand: its own name, unique, then what it was opened from.
                let Kind::Record(name)=&a.kind else{unreachable!()};
                Self::name_append(out,name)?;Self::name_append(out,"(")?;Self::name_append(out,&origin)?;Self::name_append(out,")")?;
            }else if let Some((owner, arguments)) = self.opaque_returns.get(&i) {
                // `impl Read returned by view`: the bounds it was declared with, and its function.
                let bounds: Vec<&str> = self.opaque_traits.get(&owner.0).map(|c| c.heads.iter().map(|bound| bound.name.as_str()).collect()).unwrap_or_default();
                let shown = if bounds.is_empty() { "the opaque result".to_string() } else { format!("impl {}", bounds.join(" + ")) };
                match self.opaque_names.get(&owner.0) {
                    Some(function) => Self::name_append(out, &format!("{shown} returned by {function}"))?,
                    None => Self::name_append(out, &shown)?,
                }
                if !arguments.is_empty() {
                    Self::name_append(out, "<")?;
                    for (index, argument) in arguments.iter().enumerate() {
                        if index != 0 { Self::name_append(out, ", ")?; }
                        self.name_inner(*argument, out, depth + 1, visits, scope)?;
                    }
                    Self::name_append(out, ">")?;
                }
            }else if matches!(a.kind,Kind::Record(_)){Self::name_append(out,".{")?;
                for(i,f)in a.fields.iter().enumerate(){if i!=0{Self::name_append(out,", ")?;}Self::name_append(out,&f.name)?;Self::name_append(out,": ")?;self.name_inner(f.ty,out,depth+1,visits,scope)?;}Self::name_append(out,"}")?;
            }else if let Kind::Array(t,n)=a.kind{Self::name_append(out,"[")?;self.name_inner(t,out,depth+1,visits,scope)?;Self::name_append(out,"; ")?;match n { Extent::Fixed(n) => Self::name_append(out,&n.to_string())?, Extent::Open(i) => self.name_inner(Ty::Const(i),out,depth+1,visits,scope)? } Self::name_append(out,"]")?;}},
            Ty::Sum(i) if self.sums[i as usize].anonymous=>{let sum=&self.sums[i as usize];Self::name_append(out,".[")?;
                for(i,(n,t))in sum.names.iter().zip(&sum.arms).enumerate(){if i!=0{Self::name_append(out," | ")?;}Self::name_append(out,n)?;
                    if *t!=Ty::Unit{Self::name_append(out,"(")?;self.name_inner(*t,out,depth+1,visits,scope)?;Self::name_append(out,")")?;}}
                Self::name_append(out,"]")?;},
            Ty::Sum(i)=>{let sum=&self.sums[i as usize];let (name,args)=match &sum.origin{Some((id,args))=>(self.sum_definitions[*id].name.as_str(),args.clone()),None=>("Result",sum.arms.clone())};
                Self::name_append(out,name)?;
                if !args.is_empty(){Self::name_append(out,"<")?;for(i,t)in args.iter().enumerate(){if i!=0{Self::name_append(out,", ")?;}self.name_inner(*t,out,depth+1,visits,scope)?;}Self::name_append(out,">")?;}},
            Ty::Borrow{mutable,pointee}=>{Self::name_append(out,if mutable{"&mut "}else{"&"})?;self.name_inner(pointee.ty(),out,depth+1,visits,scope)?;},
        }Ok(())
    }
    pub fn concrete(&self,t:Ty)->bool { match t {
        Ty::Const(_) => self.constant(t).is_some_and(Constant::closed),
        Ty::Param{..}=>false,Ty::Pointer(_, i) | Ty::OwnedBox(i) | Ty::Allocation(i) | Ty::Token(_, i)=>self.concrete(self.element_layouts[i as usize].element),
        Ty::Aggregate(i)=>self.aggregates[i as usize].concrete,
        Ty::Sum(i)=>self.sums[i as usize].concrete,
        Ty::Borrow{pointee,..}=>self.concrete(pointee.ty()),Ty::Slice(i)=>self.concrete(self.slice_element(i)),_=>true }
    }
    /// Read a nominal view's already-interned result in the receiver's generic
    /// environment. Resolving a proof clause does not create a new layout.
    pub fn view_type(&self, t: Ty, owner: FunctionId, args: &[Option<Ty>], depth: usize) -> Option<Ty> {
        if self.concrete(t) { return Some(t); }
        if depth > 16 { return None; }
        match t {
            Ty::Param { owner: who, index } if who == owner => *args.get(index as usize)?,
            Ty::Aggregate(i) => {
                let (id, params) = self.aggregates[i as usize].origin.as_ref()?;
                let params = params.iter().map(|p| self.view_type(*p, owner, args, depth + 1)).collect::<Option<Vec<_>>>()?;
                self.record_index(*id, &params).map(Ty::Aggregate)
            }
            _ => None,
        }
    }
    pub fn substitute(&mut self,t:Ty,owner:FunctionId,args:&[Ty])->Result<Ty> { self.sub_inner(t,owner,args,0,&mut 0) }
    fn sub_inner(&mut self,t:Ty,owner:FunctionId,args:&[Ty],depth:usize,visits:&mut usize)->Result<Ty> {
        if self.concrete(t){return Ok(t);} // cached identity: no parameter to substitute, no DAG expansion
        *visits+=1;if depth>16||*visits>4096{return Err(error("semantic substitution complexity limit"));}
        Ok(match t {
            Ty::Const(_) => self.sub_constant(t, owner, args)?,
            Ty::Param{owner:o,index} if o==owner=>*args.get(index as usize).ok_or_else(||error("unbound function type parameter"))?,
            Ty::Pointer(kind, i) => {
                let element = self.sub_inner(self.element_layouts[i as usize].element,owner,args,depth+1,visits)?;
                self.pointer_to(kind, element)?
            }
            Ty::Token(kind, i) => {
                let element = self.sub_inner(self.element_layouts[i as usize].element,owner,args,depth+1,visits)?;
                self.token(kind, element)?
            }
            Ty::OwnedBox(i) => {
                let element = self.sub_inner(self.element_layouts[i as usize].element,owner,args,depth+1,visits)?;
                Ty::OwnedBox(self.element_layout_id(element, element == Ty::Unit)?)
            }
            Ty::Allocation(i) => {
                let element = self.sub_inner(self.element_layouts[i as usize].element,owner,args,depth+1,visits)?;
                Ty::Allocation(self.element_layout_id(element, self.element_layouts[i as usize].direct)?)
            }
            Ty::Slice(i) if self.is_str(i) => t,
            Ty::Slice(i)=>{let e=self.sub_inner(self.slice_element(i),owner,args,depth+1,visits)?; self.slice_of(e)?},
            Ty::Aggregate(i)=>{let a=&self.aggregates[i as usize];let origin=a.origin.clone();let kind=a.kind.clone();
                if let Some((declaration, arguments)) = self.opaque_returns.get(&i).cloned() {
                    let hidden = self.sub_inner(self.aggregates[i as usize].fields[0].ty, owner, args, depth + 1, visits)?;
                    let arguments = arguments.into_iter().map(|t| self.sub_inner(t, owner, args, depth + 1, visits)).collect::<Result<Vec<_>>>()?;
                    self.opaque_return(declaration, arguments, hidden)
                }
                else if let Some((id,params))=origin {let params=params.into_iter().map(|t|self.sub_inner(t,owner,args,depth+1,visits)).collect::<Result<Vec<_>>>()?;self.record(id,&params)?}
                else if let Kind::Array(e,n)=kind {let e=self.sub_inner(e,owner,args,depth+1,visits)?;let n=self.sub_extent(n,owner,args)?;self.array_by(e,n)?}
                else{let fields=self.aggregates[i as usize].fields.clone();let fields=fields.into_iter().map(|f|Ok((f.name,self.sub_inner(f.ty,owner,args,depth+1,visits)?))).collect::<Result<Vec<_>>>()?;self.anonymous(fields)?}},
            Ty::Sum(i) if self.sums[i as usize].anonymous=>{let names=self.sums[i as usize].names.clone();let arms=self.sums[i as usize].arms.clone();
                let variants=names.into_iter().zip(arms).map(|(n,t)|Ok((n,self.sub_inner(t,owner,args,depth+1,visits)?))).collect::<Result<Vec<_>>>()?;self.union(variants)?},
            Ty::Sum(i)=>{let sum=&self.sums[i as usize];let origin=sum.origin.clone();let arms=sum.arms.clone();
                if let Some((id,params))=origin {let params=params.into_iter().map(|t|self.sub_inner(t,owner,args,depth+1,visits)).collect::<Result<Vec<_>>>()?;self.declared_sum(id,&params)?}
                else{let a=self.sub_inner(arms[0],owner,args,depth+1,visits)?;let b=self.sub_inner(arms[1],owner,args,depth+1,visits)?;self.result([a,b])?}},
            Ty::Borrow{mutable,pointee}=>{let t=self.sub_inner(pointee.ty(),owner,args,depth+1,visits)?;
                // A reference to `()` refers to nothing, and is nothing.
                if t==Ty::Unit{return Ok(Ty::Unit);}
                // Preserve each reference layer through substitution.
                Ty::Borrow{mutable,pointee:super::logical_body::Pointee::from_ty(t).ok_or_else(||error(REFERENCE_TO_REFERENCE))?}},
            _=>t })
    }
    pub fn partial(&mut self,t:Ty,owner:FunctionId,args:&[Option<Ty>])->Result<Option<Ty>> {
        Ok(match self.partial_term(t, owner, args)? {
            PartialTerm::Ready(ty) => Some(ty),
            PartialTerm::Waiting(_) => None,
        })
    }
    pub fn partial_term(&mut self, t: Ty, owner: FunctionId, args: &[Option<Ty>]) -> Result<PartialTerm> {
        if let Ty::Param { owner: source, index } = t {
            if source != owner { return Ok(PartialTerm::Ready(t)); }
            let slot = index as usize;
            return Ok(args[slot].map_or(PartialTerm::Waiting(slot), PartialTerm::Ready));
        }
        let mut needed=vec![false;args.len()];self.parameters_in(t,owner,&mut needed);
        if let Some(i) = needed.iter().enumerate().position(|(i, n)| *n && args[i].is_none()) {
            return Ok(PartialTerm::Waiting(i));
        }
        // Unused entries retain THEIR real symbolic identity, never a physical stand-in.
        let args=args.iter().enumerate().map(|(i,t)|t.unwrap_or(Ty::Param{owner,index:i as u32})).collect::<Vec<_>>();
        self.substitute(t,owner,&args).map(PartialTerm::Ready)
    }
    /// Whether a type written in `owner`'s signature names any of its `count` type parameters:
    /// one that names none has nothing for an argument to settle.
    pub fn names_parameter(&self,t:Ty,owner:FunctionId,count:usize)->bool {
        let mut needed=vec![false;count];self.parameters_in(t,owner,&mut needed);needed.contains(&true)
    }
    fn parameters_in(&self,t:Ty,owner:FunctionId,out:&mut[bool]) {
        let mut pending=vec![t];let mut seen=vec![];
        while let Some(t)=pending.pop(){if seen.contains(&t){continue;}seen.push(t);match t {
            Ty::Param{owner:o,index} if o==owner=>out[index as usize]=true,
            Ty::Const(_) => if let Some(Constant::Linear { weights, .. }) = self.constant(t) {
                for &(f, i) in weights.keys() { if f == owner { out[i as usize] = true; } }
            },
            Ty::Pointer(_, i) | Ty::OwnedBox(i) | Ty::Allocation(i) | Ty::Token(_, i)=>pending.push(self.element_layouts[i as usize].element),
            Ty::Slice(i)=>pending.push(self.slice_element(i)),
            Ty::Aggregate(i)=>{let a=&self.aggregates[i as usize];if let Some((_,args))=self.opaque_returns.get(&i){pending.extend(args);} if let Some((_,args))=&a.origin{pending.extend(args)}else if let Kind::Array(t,len)=a.kind{pending.push(t); if let Extent::Open(i)=len { pending.push(Ty::Const(i)); }}else{pending.extend(a.fields.iter().map(|f|f.ty))}},
            Ty::Sum(i)=>{let s=&self.sums[i as usize];pending.extend(s.arms.iter().copied());if let Some((_,args))=&s.origin{pending.extend(args.iter().copied());}},Ty::Borrow{pointee,..}=>pending.push(pointee.ty()),_=>{} }
        }
    }
    /// Two types a type argument cannot both be. When one is a reference to the other, say how
    /// to read it (`for p in [...]` over records gives `&P`; a `Vec<P>` takes a `P`).
    fn conflict(&self,expected:Ty,actual:Ty)->Diagnostic {
        let borrowed=|r:Ty,v:Ty| matches!(r,Ty::Borrow{pointee,..} if pointee.ty()==v);
        if borrowed(actual,expected) { return Diagnostic::new("W0402",0..0,"generic type argument conflict: a value is expected and this is a reference to one; read it with `*`"); }
        if borrowed(expected,actual) { return Diagnostic::new("W0402",0..0,"generic type argument conflict: a reference is expected and this is a value; lend it with `&`"); }
        // `map.get("pen")`: the parameter is `&Q`, so any value given there is lent with `&`.
        if matches!(expected,Ty::Borrow{..}) && !matches!(actual,Ty::Borrow{..}) { return Diagnostic::new("W0402",0..0,"generic type argument conflict: a reference is expected and this is a value; lend it with `&`, as `map.get(&\"pen\")`"); }
        // Name both types (it said only the first sentence).
        let shown = |ty| self.display_type(ty, super::impls::IMPL, &[]);
        if let (Ok(first),Ok(here))=(shown(expected),shown(actual)) {
            return Diagnostic::new("W0402",0..0,format!("generic type argument conflict: one type parameter is given a `{first}` and a `{here}`; one call gives each type parameter one type"));
        }
        Diagnostic::new("W0402",0..0,"generic type argument conflict")
    }
    pub fn unify(&self, pattern: Ty, actual: Ty, owner: FunctionId, args: &mut [Option<Ty>]) -> Result<()> {
        self.unify_terms(pattern, actual, owner, args, false)
    }

    // Only a checked call has already established the scalar arguments.
    // Matching impl heads and reconstructing an exported call use exact
    // symbolic identities. Neither may assume a prior size judgment.
    fn unify_terms(&self, pattern: Ty, actual: Ty, owner: FunctionId, args: &mut [Option<Ty>],
        apply_sizes: bool) -> Result<()> {
        let mut pending=vec![(pattern,actual)];let mut seen=vec![];
        while let Some((p,a))=pending.pop(){
            if seen.contains(&(p,a)){continue;}seen.push((p,a));
            if seen.len()>4096{return Err(error("generic inference complexity limit"));}
            if let Ty::Param{owner:o,index}=p {if o==owner {let slot=&mut args[index as usize];
                if let Some(t)=*slot{if t!=a{
                    // Two openings' numberings: say where each came from (docs/design-brands.md).
                    if let (Some(first),Some(here))=(self.brand_origin(t),self.brand_origin(a)) {
                        let text=if here==first { format!("brand conflict: this comes from one opening of `{here}` and what it is used with here from another. Each `brand` opening numbers its own values, even of the same thing, so a value from one fits nothing from another") }
                            else { format!("brand conflict: this comes from `{here}`; what it is used with here was opened from `{first}`. Each `brand` opening numbers its own values, so a value from one fits nothing from another") };
                        return Err(Diagnostic::new("W0402",0..0,text));
                    }
                    if let Some(origin)=self.brand_origin(a).or_else(||self.brand_origin(t)) {
                        let text=format!("brand conflict: this comes from the opening of `{origin}` and is used with a value that does not: a value from a `brand` opening is used only inside that block, with values from the same opening (a helper takes them as `G: Brand`)");
                        return Err(Diagnostic::new("W0402",0..0,text));
                    }
                    return Err(self.conflict(t,a));}}else{*slot=Some(a);}continue;}}
            if p==a&&(self.concrete(p)||matches!(p,Ty::Param{..})||(!apply_sizes && matches!(p,Ty::Const(_)))){continue;}
            if apply_sizes && let Ty::Const(_) = p {
                if self.matches_term(p, owner, args, a)? { continue; }
                return Err(self.conflict(p, a));
            }
            match(p,a){
                (Ty::Allocation(a),Ty::Allocation(b)) if self.element_layouts[a as usize].direct!=self.element_layouts[b as usize].direct=>return Err(Diagnostic::new("W0402",0..0,"generic nominal shape conflict")),
                (Ty::Pointer(left, a),Ty::Pointer(right, b)) if left == right => pending.push((self.element_layouts[a as usize].element, self.element_layouts[b as usize].element)),
                (Ty::Token(left, a),Ty::Token(right, b)) if left == right => pending.push((self.element_layouts[a as usize].element, self.element_layouts[b as usize].element)),
                 (Ty::OwnedBox(a),Ty::OwnedBox(b)) | (Ty::Allocation(a),Ty::Allocation(b))=>pending.push((self.element_layouts[a as usize].element,self.element_layouts[b as usize].element)),
                (Ty::Slice(a),Ty::Slice(b)) if !self.is_str(a) && !self.is_str(b) => pending.push((self.slice_element(a),self.slice_element(b))),
                (Ty::Aggregate(left), Ty::Aggregate(right))
                    if self.opaque_returns.contains_key(&left) || self.opaque_returns.contains_key(&right) => {
                    match (self.opaque_returns.get(&left), self.opaque_returns.get(&right)) {
                        (Some((left, left_args)), Some((right, right_args))) if left == right =>
                            pending.extend(left_args.iter().copied().zip(right_args.iter().copied())),
                        _ => return Err(self.conflict(p, a)),
                    }
                },
                (Ty::Aggregate(a),Ty::Aggregate(b))=>{let a=&self.aggregates[a as usize];let b=&self.aggregates[b as usize];match(&a.origin,&b.origin){
                    (Some((ad,aa)),Some((bd,ba))) if ad==bd=>pending.extend(aa.iter().copied().zip(ba.iter().copied())),
                    (None, None) => if let (Kind::Array(a, n), Kind::Array(b, m)) = (&a.kind, &b.kind) {
                            let equal = if apply_sizes { self.matches_extent(*n, *m, owner, args)? } else { n == m };
                            if !equal { return Err(Diagnostic::new("W0402", 0..0, "generic array shape conflict")); }
                            pending.push((*a,*b));
                        }
                        else if matches!((&a.kind,&b.kind),(Kind::Record(_),Kind::Record(_)))&&a.fields.len()==b.fields.len()&&a.fields.iter().zip(&b.fields).all(|(x,y)|x.name==y.name){pending.extend(a.fields.iter().zip(&b.fields).map(|(x,y)|(x.ty,y.ty)));}
                        else{return Err(error("generic nominal shape conflict"));},
                    _=>return Err(Diagnostic::new("W0402",0..0,"generic nominal shape conflict")),}},
                (Ty::Sum(a),Ty::Sum(b))=>{let a=&self.sums[a as usize];let b=&self.sums[b as usize];match(&a.origin,&b.origin){
                    (Some((ad,aa)),Some((bd,ba))) if ad==bd=>pending.extend(aa.iter().copied().zip(ba.iter().copied())),
                    (None,None) if a.anonymous==b.anonymous && a.names==b.names=>pending.extend(a.arms.iter().copied().zip(b.arms.iter().copied())),
                    _=>return Err(Diagnostic::new("W0402",0..0,"generic nominal shape conflict")),}},
                (Ty::Borrow{mutable:a,pointee:p},Ty::Borrow{mutable:b,pointee:q}) if !a||b=>pending.push((p.ty(),q.ty())),
                _=>{
                    if let Some(origin)=self.brand_origin(a).or_else(||self.brand_origin(p)) {
                        let text=format!("brand conflict: this comes from the opening of `{origin}` and is used where a value that does not is expected: a value from a `brand` opening stays inside that block, with values from the same opening");
                        return Err(Diagnostic::new("W0402",0..0,text));
                    }
                    return Err(self.conflict(p,a));
                }
            }
        }Ok(())
    }
    pub fn generic_records(&self) -> impl Iterator<Item = (&str, &[String], bool)> {
        self.definitions.iter().filter(|definition| !definition.parameters.is_empty()).map(|definition| {
            (definition.name.as_str(), definition.parameters.as_slice(), definition.owner)
        })
    }
}

/// A record's fields that name `'self.field` (OWNERSHIP-DESIGN §8): (the field, a sibling it
/// borrows), a pair for each sibling named. A sibling may itself borrow another, never in a
/// circle. A holder's loans pass these fields by, but for what they name of the record's
/// own lifetimes and type parameters, which the second list says (`Definition::outer`). That
/// the sibling's type is `StableDeref` is checked where impls are known (check/bodies.rs).
#[allow(clippy::type_complexity)]
fn standing_fields(record: &str, generics: &[String], fields: &[(String, a::Type)]) -> Result<(Vec<(u32, u32)>, Vec<(u32, Option<Vec<u32>>)>)> {
    let shown = record.split('@').next().unwrap_or(record);
    let (mut out, mut outer) = (Vec::new(), Vec::new());
    for (k, (name, t)) in fields.iter().enumerate() {
        let owners = t.self_owners();
        if owners.is_empty() { continue; }
        for owner in owners {
            let Some(at) = fields.iter().position(|(n, _)| *n == owner) else { return Err(error(format!("`'self.{owner}` in the field `{name}` of `{shown}` names no field of `{shown}`: `'self.field` is a sibling field's heap contents"))); };
            if at == k { return Err(error(format!("the field `{name}` of `{shown}` names `'self.{owner}`, itself: it borrows a sibling's heap contents"))); }
            out.push((k as u32, at as u32));
        }
        let mut written = Vec::new();
        t.lifetimes_written(&mut written);
        if written.iter().any(|l| !l.starts_with("'self.") && l != "'static") { outer.push((k as u32, None)); continue; }
        let named: Vec<u32> = generics.iter().enumerate().filter(|(_, g)| crate::compiler::check::type_mentions(t, g)).map(|(at, _)| at as u32).collect();
        if !named.is_empty() { outer.push((k as u32, Some(named))); }
    }
    // What borrows a field reads it when it is disposed of, so it goes first: there is a first.
    if a::disposal_order(fields.len(), &out).len() < fields.len() {
        let names: Vec<String> = out.iter().map(|(d, o)| format!("`{}` borrows `{}`", fields[*d as usize].0, fields[*o as usize].0)).collect();
        return Err(error(format!("the fields of `{shown}` borrow each other in a circle ({}): none could be disposed of before the one it borrows", names.join(", "))));
    }
    Ok((out, outer))
}
// Forget cached answers about graph walks. Only the graph is semantic.
impl crate::image::Image for Walked {
    fn encode(&self, _: &mut crate::image::Writer) {}
    fn decode(_: &mut crate::image::Reader<'_>) -> Option<Self> { Some(Self::default()) }
}

impl Types {
    // Application literals can extend the table and change the length
    // (and generated spans) of the literal dispatcher after the imports.
    // Keep type creation order in the key and restore the client's spans.
    pub(super) fn library_shape(&self) -> [usize;8] {
        [self.definitions.len(),self.sum_definitions.len(),self.aggregates.len(),self.sums.len(),
            self.element_layouts.len(),self.arrays.len(),self.slices.len(),self.sites.len()]
    }

    pub(super) fn library_key(&mut self, bytes: &mut crate::image::Writer) {
        use crate::image::Image;
        let literals = std::mem::take(&mut self.text_literals);
        let sites = std::mem::take(&mut self.sites);
        self.encode(bytes);
        sites.len().encode(bytes);
        for (before,after,_) in &sites { before.encode(bytes); after.encode(bytes); }
        self.text_literals = literals;
        self.sites = sites;
    }

    /// The imported bodies can only have read literals present in the saved image.
    /// Return that length before installing the application's larger table.
    pub(super) fn use_header_positions(&mut self, header: &mut Types) -> Option<usize> {
        if !header.text_literals.starts_with(&self.text_literals) || self.sites.len() < header.sites.len() { return None; }
        let literal_prefix = self.text_literals.len();
        self.sites[..header.sites.len()].copy_from_slice(&header.sites);
        self.text_literals = std::mem::take(&mut header.text_literals);
        self.walked_grow();
        Some(literal_prefix)
    }
}

#[test]
fn held_tokens_follow_shorter_paths_through_shared_types() {
    let mut types = Types::default();
    let either = |types: &mut Types, a, b| {
        types.intern_sum(vec![a, b], vec!["Ok".into(), "Err".into()], None).unwrap()
    };
    let token = types.token(Ghost::Chunks, Ty::U64).unwrap();
    let leaf = either(&mut types, token, Ty::Unit);
    let shared = either(&mut types, leaf, Ty::Unit);
    let mut deep = shared;
    for _ in 0..30 { deep = either(&mut types, deep, Ty::Unit); }
    // At depth 32 the token is reachable. One more edge puts it out of range.
    assert!(types.holds_token(deep));
    let beyond = either(&mut types, deep, Ty::Unit);
    assert!(!types.holds_token(beyond));
    let both = either(&mut types, deep, shared);
    assert!(types.holds_token(both));
    assert!(types.holds_pool(both));
    assert!(types.holds_chunks(both));
    assert!(!types.holds_cell(both));
}

#[test]
fn held_values_bound_visits_to_a_recursive_record() {
    use super::logical_body::Pointee;
    let mut types = Types::default();
    let node = types.anonymous(vec![("left".into(), Ty::U64), ("right".into(), Ty::U64)]).unwrap();
    let link = Ty::Borrow { mutable: false, pointee: Pointee::from_ty(node).unwrap() };
    let child = types.intern_sum(vec![Ty::Unit, link], vec!["None".into(), "Some".into()], None).unwrap();
    for field in &mut types.aggregates[0].fields { field.ty = child; }
    let visits = std::cell::Cell::new(0);
    assert!(!types.holds(node, |_| {
        visits.set(visits.get() + 1);
        false
    }));
    assert!(visits.get() < 16);
}
