use crate::compiler::scalar_vc::CheckSite;
#[cfg(witchy_native_aws_lc)]
mod agreement;
pub(super) mod aggregates;
pub(super) mod contents;
mod calls;
pub(super) mod lanes;
pub(super) mod const_div;
pub(super) mod divisors;
mod expression;
mod extent;
mod memory;
mod numbers;
mod packed;
mod records;
mod recurrences;
pub(super) mod pairs;
mod shared;
pub(super) mod scan;
pub(super) mod unroll;
pub(super) mod unswitch;
mod slices;
mod storage;
mod boxes;
mod sums;
mod tasks;

use std::collections::{BTreeMap, BTreeSet};

use super::{Function, Result, error, layout::Layout};
use crate::compiler::{
    logical_body::{Binary, Expr, Function as LogicalFunction, Stmt, Ty, Value as Logical},
    logical_place::{Place, Projection},
};
use cranelift_codegen::ir::{
    Block, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind, TrapCode, Type,
    Value,
    condcodes::IntCC,
    types::{F64, I64},
};
use cranelift_frontend::{FunctionBuilder, Variable};
use cranelift_module::{DataId, FuncId, Module};
use cranelift_object::ObjectModule;

const TRAP: TrapCode = TrapCode::unwrap_user(1);
pub(super) const LANE_BYTES: u32 = 8;
pub(super) const MAX_FRAME_BYTES: u32 = 64 * 1024;

#[derive(Clone, Copy)]
enum Local {
    Unit,
    Nested(usize, usize),
    Bundle(usize, usize, Type),
    Stack(StackSlot, Ty),
    /// A parameter in its caller's storage. Never written here.
    Address(Value),
    Table(cranelift_codegen::ir::GlobalValue),
    Scalar(Variable, Type),
    VectorPair(Variable, Type),
    Words(usize, usize),
}

#[derive(Clone, Copy)]
enum Location {
    Address(Value, Ty),
    Bundle(usize, usize, Type),
    Scalar(Variable, Type),
    VectorPair(Variable, Type, Option<u8>),
    Words(usize, usize),
}

struct Body<'a, 'b> {
    fb: FunctionBuilder<'a>,
    choices: &'b aggregates::Plan,
    contents: &'b contents::Bounds,
    lookups: Vec<super::ranges::Lookup>,
    relations: super::ranges::Relations,
    accessible_cells: usize,
    takes: Vec<super::regions::payload::Take>,
    pairs: &'b mut pairs::Pairs,
    loops: &'b mut unroll::State,
    reuse: unroll::Reuse,
    divisions: divisors::Facts,
    comparisons: super::thresholds::Inputs,
    module: &'b mut ObjectModule,
    literals: &'b mut BTreeMap<std::sync::Arc<str>, DataId>,
    tables: &'b mut super::ranges::Tables,
    frozen: &'b mut super::frozen::Data,
    functions: &'b [Function],
    plan: &'b crate::compiler::instances::Plan,
    abi: &'b Function,
    addressed: &'b BTreeSet<u32>,
    statements: &'b [Stmt],
    print: FuncId,
    layout: &'b Layout<'b>,
    locals: Vec<Local>,
    words: Vec<Variable>,
    return_slot: Option<Value>,
    /// Every slot made to hold a record argument, and those no call is using.
    argument_slots: Vec<StackSlot>,
    spare_slots: Vec<(Ty, StackSlot)>,
    /// Frame-charged snapshots available for another array read.
    spare_arrays: Vec<(Ty, StackSlot)>,
    index_mask: Option<Value>,
    path_mask: Option<Value>,
    filtered: Option<super::input::filtered::Site>,
    prepared_index: Option<(scan::index::Request, Value)>,
    entry_grants: Option<Value>,
    frame_bytes: u32,
    check_allocations: bool,
    requires_aws_lc: bool,
    /// Whether it calls a package's C code (`trusted extern fn`).
    foreign: bool,
    steps: &'b BTreeSet<u32>,
    shared_params: BTreeSet<u32>,
    reads: BTreeMap<shared::Field, Value>,
    offsets: BTreeMap<(Block, Value, Value, u32), Value>,
    quotients: BTreeMap<(Block, Value, u64), Value>,
}

pub(super) struct Lowered {
    pub divisions: divisors::Counts,
    pub comparisons: super::thresholds::Inputs,
    pub filtered: Option<super::input::filtered::Site>,
    pub frame_bytes: u32,
    pub requires_aws_lc: bool,
    pub foreign: bool,
    /// Parameters the loan rule describes, for `alias.rs`.
    pub roots: Vec<(Value, super::alias::Root)>,
    /// Individual descriptor words that may be reread in an effect-free
    /// entry guard. No disjointness or stability beyond that guard.
    pub entry_words: Vec<(Value, u64)>,
    /// Slots that only hold a record for the call they were made for.
    pub argument_slots: Vec<StackSlot>,
    /// Direct, initialized integer fields of exclusive record loans.
    /// Bit n names the word at byte offset 8 * n.
    pub mutable_words: Vec<(Value, u64)>,
    /// Including fields of nested records and direct buffer descriptors.
    pub state_words: Vec<(Value, u64)>,
    /// Data views partition storage. Only an initialized plain word
    /// records a nonzero extent here. A slice may be empty.
    pub views: Vec<(Value, super::alias::Root)>,
    pub numbers: super::alias::NumericInputs,
    pub bounds: Vec<(Value, u64, u64)>,
    pub lookups: Vec<super::ranges::Lookup>,
    pub relations: super::ranges::Relations,
    pub accessible_cells: usize,
    pub takes: Vec<super::regions::payload::Take>,
}

pub(super) fn lower(
    mut fb: FunctionBuilder<'_>,
    module: &mut ObjectModule,
    literals: &mut BTreeMap<std::sync::Arc<str>, DataId>,
    frozen: &mut super::frozen::Data,
    tables: &mut super::ranges::Tables,
    functions: &[Function],
    print: FuncId,
    layout: &Layout<'_>,
    function: &LogicalFunction,
    plan: &crate::compiler::instances::Plan,
    abi: &Function,
    entry_function: bool,
    check_allocations: bool,
    price_guards: bool,
    resume_guards: bool,
    promote_fields: bool,
    carry_state: bool,
    choices: &aggregates::Plan,
    contents: &contents::Bounds,
    constraints: &[super::demand::Bound],
    pairs: &mut pairs::Pairs,
    loops: &mut unroll::State,
) -> Result<Lowered> {
    let entry = fb.create_block();
    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);
    let mut args = fb.block_params(entry).to_vec().into_iter();
    let return_slot = if abi.indirect_result() {
        args.next()
    } else {
        None
    };
    let mut body = Body {
        fb,
        choices,
        contents,
        lookups: Vec::new(),
        relations: Default::default(),
        accessible_cells: 0,
        takes: Vec::new(),
        pairs,
        loops,
        reuse: Default::default(),
        divisions: Default::default(),
        comparisons: Default::default(),
        module,
        literals,
        frozen,
        tables,
        functions,
        plan,
        abi,
        addressed: &function.addressed,
        statements: &function.body,
        print,
        layout,
        locals: Vec::with_capacity(function.locals.len()),
        words: Vec::new(),
        return_slot,
        argument_slots: Vec::new(),
        spare_slots: Vec::new(),
        spare_arrays: Vec::new(),
        index_mask: None,
        path_mask: None,
        filtered: None,
        prepared_index: None,
        entry_grants: None,
        frame_bytes: 0,
        check_allocations,
        requires_aws_lc: false,
        foreign: false,
        steps: &function.steps,
        shared_params: function
            .locals
            .iter()
            .take(function.params.len())
            .filter(|l| {
                matches!(l.ty, Ty::Borrow { mutable: false, pointee } if layout.is_plain_data(pointee.ty()))
                    && !l.mutable
                    && !function.addressed.contains(&l.id)
            })
            .map(|l| l.id)
            .collect(),
        reads: BTreeMap::new(),
        offsets: BTreeMap::new(),
        quotients: BTreeMap::new(),
    };
    body.charge_frame(choices.extra)?;
    for local in &function.locals {
        let count = layout.lanes(local.ty)?;
        let storage = if count == 0 {
            Local::Unit
        } else if abi.inputs.get(local.id as usize) == Some(&super::demand::Input::Address) {
            // Replaced by its address when the parameters are bound below.
            body.charge_frame(count)?;
            Local::Unit
        } else if let aggregates::Choice::Table(index) = choices.choice(local.id) {
            body.charge_frame(count)?;
            Local::Table(body.frozen_global(&choices.tables[index])?)
        } else if count == 1
            && (matches!(
                local.ty,
                Ty::Unsigned(_) | Ty::Bool | Ty::I64 | Ty::F64 | Ty::Borrow { .. }
            ) || (body.abi.temporaries && matches!(local.ty, Ty::Pointer(_, _))))
            && !function.addressed.contains(&local.id)
        {
            // A pointer value can stay in SSA when its local has no
            // address. This says nothing about aliasing of the pointee.
            // Keep the same storage budget regardless of register allocation.
            body.charge_frame(count)?;
            let ty = if local.ty == Ty::F64 { F64 } else { I64 };
            Local::Scalar(body.fb.declare_var(ty), ty)
        } else if choices.bundles
            && matches!(choices.choice(local.id), aggregates::Choice::Words)
            && let Some((ty, n)) = lanes::carrier(layout, local.ty)
        {
            body.charge_frame(count)?;
            let start = body.words.len();
            body.words.extend((0..n / 2).map(|_| body.fb.declare_var(ty)));
            Local::Bundle(start, body.words.len(), ty)
        } else if !function.addressed.contains(&local.id) && let Some(carrier) = layout.vector_pair(local.ty)? {
            body.charge_frame(count)?;
            Local::VectorPair(body.fb.declare_var(carrier), carrier)
        } else if !function.addressed.contains(&local.id)
            && (matches!(local.ty, Ty::Borrow { pointee: crate::compiler::logical_body::Pointee::Slice(_), .. })
                || matches!(choices.choice(local.id), aggregates::Choice::Words | aggregates::Choice::Nested)
                || layout.small_record(local.ty, body.pairs.records)?
                || (count <= 4 && matches!(local.ty, Ty::Sum(_))
                    && constraints.iter().any(|proof| proof.slot == local.id as usize))
                || matches!(abi.inputs.get(local.id as usize), Some(super::demand::Input::Fields(_))))
        {
            body.charge_frame(count)?;
            let start = body.words.len();
            body.words.extend((0..count).map(|_| body.fb.declare_var(I64)));
            if matches!(choices.choice(local.id), aggregates::Choice::Nested) {
                Local::Nested(start, body.words.len())
            } else {
                Local::Words(start, body.words.len())
            }
        } else {
            if let aggregates::Choice::Share(owner) = choices.choice(local.id)
                && let Local::Stack(slot, ty) = body.locals[owner]
                && ty == local.ty
            {
                body.charge_frame(count)?;
                Local::Stack(slot, ty)
            } else {
                Local::Stack(body.slot(local.ty)?, local.ty)
            }
        };
        body.locals.push(storage);
    }
    let mut roots = Vec::new();
    let mut entry_words = Vec::new();
    let mut mutable_words = Vec::new();
    let mut state_words = Vec::new();
    let mut fields_left = 64usize;
    let mut guard_fields = 32usize;
    let mut views = Vec::new();
    let mut numbers = super::alias::NumericInputs::default();
    let mut bounds = Vec::new();
    // Bound both the walk and the number of retained owner offsets over
    // the entire function, even for repeated nested record parameters.
    let mut alias_fields = 4096;
    for (i, ty) in function.params.iter().enumerate() {
        match abi.inputs[i] {
            super::demand::Input::Omit => continue,
            super::demand::Input::Constant(word) => {
                let value = body.constant(word);
                body.set(i as u32, &[value])?;
                continue;
            }
            super::demand::Input::Fields(bits) => {
                let mut words = vec![body.constant(0); layout.lanes(*ty)? as usize];
                for field in super::demand::fields(bits) {
                    words[field] = args.next().ok_or_else(|| error("missing record field"))?;
                }
                body.set(i as u32, &words)?;
                continue;
            }
            super::demand::Input::Address => {
                let value = args.next().ok_or_else(|| error("missing record address"))?;
                body.locals[i] = Local::Address(value);
                // Like a shared loan: nothing writes the record while the
                // call runs, and loans of it may be among the arguments.
                let shared = crate::compiler::logical_body::Pointee::from_ty(*ty)
                    .map(|pointee| Ty::Borrow { mutable: false, pointee });
                if let Some(shared) = shared
                    && let Some(root) = alias_root(layout, shared, &mut alias_fields)?
                {
                    roots.push((value, root));
                }
                continue;
            }
            super::demand::Input::All => {}
        }
        if abi.bundle_args
            && let Some((_, n)) = lanes::carrier(layout, *ty)
        {
            if let Local::Bundle(start, end, _) = body.locals[i] {
                for k in start..end {
                    let arg = args.next().ok_or_else(|| error("missing array argument"))?;
                    body.fb.def_var(body.words[k], arg);
                }
                continue;
            }
            let mut words = Vec::with_capacity(n as usize);
            for _ in 0..n / 2 {
                words.extend(body.vector_pair_words(args.next().expect("private array argument")));
            }
            body.set(i as u32, &words)?;
            continue;
        }
        if layout.vector_pair(*ty)?.is_some() {
            let vector = args.next().ok_or_else(|| error("missing vector pair argument"))?;
            if let Local::VectorPair(var, _) = body.locals[i] {
                body.fb.def_var(var, vector);
            } else {
                let words = body.vector_pair_words(vector);
                body.set(i as u32, &words)?;
            }
            continue;
        }
        let mut values = args
            .by_ref()
            .take(layout.lanes(*ty)? as usize)
            .collect::<Vec<_>>();
        // Use the actual entry words, after argument omission, constants,
        // field projection and hidden ABI arguments have been accounted for.
        match (values.as_slice(), *ty) {
            ([value], Ty::U64) => numbers.insert(*value),
            ([value], Ty::Borrow { mutable: false, pointee }) => {
                for &(slot, offset, low, high) in &contents.fields {
                    if slot == i { body.relations.fields.push((*value, offset, low, high)) }
                }
                if let Some(a) = layout.types.get(pointee.ty())
                    && let crate::compiler::semantic_types::Kind::Array(element, n) = a.kind
                {
                    match element {
                        Ty::F64 => body.comparisons.table(*value, n.fixed()),
                        Ty::U64 | Ty::I64 => body.comparisons.words(*value, n.fixed()),
                        _ => {}
                    }
                }
            }
            ([_, len], Ty::Borrow { pointee, .. }) if matches!(pointee.ty(), Ty::Slice(_)) => numbers.insert(*len),
            _ => {}
        }
        if let ([value], Some(root)) = (values.as_slice(), alias_root(layout, *ty, &mut alias_fields)?) {
            if promote_fields && root.mutable && root.owners.is_empty() && mutable_words.len() < 8
                && let Ty::Borrow { pointee, .. } = *ty
                && let Some(a) = layout.types.get(pointee.ty())
                && matches!(a.kind, crate::compiler::semantic_types::Kind::Record(_))
                && a.fields.len() <= 16
            {
                // Restrict speculative reads to whole, non-overlapping
                // scalar fields. A physical word alone could include
                // padding, an inactive payload or an owner descriptor.
                let mut mask = 0u64;
                for (i, field) in a.fields.iter().enumerate() {
                    if !matches!(field.ty, Ty::U64 | Ty::I64) { continue }
                    let offset = layout.field(pointee.ty(), i as u32)?.byte_offset;
                    if offset % 8 == 0 && offset < 512 && offset + 8 <= root.bytes {
                        mask |= 1 << (offset / 8);
                    }
                }
                if mask != 0 { mutable_words.push((*value, mask)); }
            }
            if carry_state && root.mutable && fields_left > 0 && state_words.len() < 8
                && let Ty::Borrow { pointee, .. } = *ty
            {
                let mask = record_words(layout, pointee.ty(), 0, 0, &mut fields_left)?;
                if mask != 0 { state_words.push((*value, mask)); }
            }
            roots.push((*value, root));
        } else if let Ty::Borrow { mutable, pointee } = *ty {
            // An exclusive record can own elements containing other
            // owners. Its direct scalar fields are still initialized.
            // Passing such a guard to a continuation grants no alias
            // region for the record and no access through the owner.
            if resume_guards && mutable && entry_words.len() < 8
                && let [base] = values.as_slice()
            {
                let mask = record_words(layout, pointee.ty(), 0, 0, &mut guard_fields)?;
                if mask != 0 { entry_words.push((*base, mask)); }
            }
            // A shared record can contain interior-mutable cells. It
            // need not qualify for an alias region. Only record exact
            // physical words, excluding all padding and indirect data.
            if price_guards && !mutable && entry_words.len() < 8
                && let ([base], record @ Ty::Aggregate(_)) = (values.as_slice(), pointee.ty())
                && let Some(a) = layout.types.get(record)
                && matches!(a.kind, crate::compiler::semantic_types::Kind::Record(_))
                && a.fields.len() <= 16
                && let Ok(storage) = layout.storage(record)
            {
                let mut mask = 0u64;
                for cell in storage.cells.iter().take(16) {
                    if cell.bytes == 8 && cell.offset % 8 == 0 && cell.offset < 512 {
                        mask |= 1 << (cell.offset / 8);
                    }
                }
                if mask != 0 { entry_words.push((*base, mask)); }
            }
            // The second word of a slice is a count, never a storage
            // root. Empty slices can alias but cannot access any byte.
            let pointer = match (values.as_slice(), pointee.ty()) {
                ([p, _], Ty::Slice(slice)) if layout.is_plain_data(layout.types.slice_element(slice)) => Some(*p),
                ([p], value) if layout.is_plain_data(value) => Some(*p),
                _ => None,
            };
            if let Some(value) = pointer {
                let bytes = if matches!(pointee.ty(), Ty::U64 | Ty::I64 | Ty::F64) { 8 } else { 0 };
                views.push((value, super::alias::Root { mutable, bytes, owners: BTreeSet::new() }));
            }
        }
        if let Some(proof) = constraints.iter().find(|b| b.slot == i) {
            // Keep the caller's full evaluation. Only the descriptor length
            // explicit discriminant or numeric word can be constant.
            let word = match (values.as_mut_slice(), *ty) {
                ([v], Ty::U64) => Some(v),
                ([tag, ..], Ty::Sum(_)) if layout.zero_arm(*ty).is_none() => Some(tag),
                ([_, len], Ty::Borrow { pointee, .. }) if matches!(pointee.ty(), Ty::Slice(_)) => Some(len),
                _ => None,
            };
            if let Some(v) = word {
                if proof.low == proof.high {
                    *v = body.constant(proof.low);
                } else {
                    bounds.push((*v, proof.low, proof.high));
                }
            }
        }
        body.set(i as u32, &values)?;
    }
    if let Some(index) = &abi.index {
        if index.uses_index() { body.index_mask = args.next(); }
        body.path_mask = if index.takes_path_mask() { args.next() } else { body.returned_mask(index)? };
    }
    // The synthetic logical EntryConsole assignment is emitted below using this value.
    if entry_function {
        body.entry_grants = args.next();
    }
    let config = body.module.isa().frontend_config();
    if body.block(&function.body, None)? {
        if function.result != Ty::Unit {
            return Err(error("function falls through without a value"));
        }
        if entry_function {
            body.emit_entry_return(None)?;
        } else {
            body.fb.ins().return_(&[]);
        }
    }
    body.fb.seal_all_blocks();
    body.fb.finalize(config);
    Ok(Lowered {
        divisions: body.divisions.counts,
        comparisons: body.comparisons,
        filtered: body.filtered,
        frame_bytes: body.frame_bytes,
        requires_aws_lc: body.requires_aws_lc,
        foreign: body.foreign,
        roots,
        argument_slots: body.argument_slots,
        entry_words,
        mutable_words,
        state_words,
        views,
        numbers,
        bounds,
        lookups: body.lookups,
        relations: body.relations,
        accessible_cells: body.accessible_cells,
        takes: body.takes,
    })
}

// Only fixed, initialized scalar projections qualify for an extra read.
// Do not include padding, hidden allocation handles or inactive arms.
fn record_words(
    layout: &Layout, ty: Ty, base: u64, depth: usize, left: &mut usize,
) -> Result<u64> {
    use crate::compiler::{scalar::Scalar, semantic_types::Kind};
    let Some(record) = layout.types.get(ty) else { return Ok(0) };
    if depth >= 4 || !matches!(record.kind, Kind::Record(_)) { return Ok(0) }
    let mut mask = 0;
    for i in 0..record.fields.len() {
        if *left == 0 { break }
        *left -= 1;
        let field = layout.field(ty, i as u32)?;
        let offset = base + u64::from(field.byte_offset);
        if offset >= 512 { continue }
        match field.ty {
            Ty::I64 | Ty::U64 | Ty::Unsigned(Scalar::Size64) if offset % 8 == 0 => {
                mask |= 1 << (offset / 8);
            }
            Ty::Aggregate(_) => mask |= record_words(layout, field.ty, offset, depth + 1, left)?,
            _ => {}
        }
    }
    Ok(mask)
}

/// A record or array whose storage the loan rule separates. For a shared
/// record, shared views stored in it join the same read group as the record.
fn alias_root(layout: &Layout, ty: Ty, fields_left: &mut usize) -> Result<Option<super::alias::Root>> {
    let Ty::Borrow { mutable, pointee: crate::compiler::logical_body::Pointee::Aggregate(id) } = ty else {
        return Ok(None);
    };
    let record = Ty::Aggregate(id);
    let mut owners = std::collections::BTreeSet::new();
    if !pointer_offsets(layout, record, !mutable, 0, &mut owners, 0, fields_left)? { return Ok(None); }
    let bytes = if layout.aggregate(record)?.fields.is_empty() { 0 } else { layout.storage(record)?.size };
    Ok(Some(super::alias::Root { mutable, owners, bytes }))
}

#[test]
fn loan_offsets_charge_nested_fields_and_abandon_incomplete_roots() {
    use crate::compiler::logical_body::Pointee;
    let mut types = crate::compiler::semantic_types::Types::default();
    let shared = |ty| Ty::Borrow { mutable: false, pointee: Pointee::from_ty(ty).unwrap() };
    let inner = types.anonymous(vec![("a".into(), shared(Ty::U64)), ("b".into(), Ty::U64)]).unwrap();
    let outer = types.anonymous(vec![("a".into(), shared(Ty::U64)), ("b".into(), inner)]).unwrap();
    let layout = Layout::new(&types);
    let mut fields = 7;
    let root = alias_root(&layout, shared(outer), &mut fields).unwrap().unwrap();
    assert_eq!(root.owners, [0, 8].into());
    assert_eq!(fields, 3);
    // After discovering a pointer in the outer record, the remaining
    // budget cannot cover its second field. Never keep a partial root.
    assert!(alias_root(&layout, shared(outer), &mut fields).unwrap().is_none());
    assert_eq!(fields, 1);
}

/// A fixed nested record is still inline. Walking it takes no extra
/// pointer hop. Record only statically located, first-hop pointers.
/// Never infer an owner from bits in a sum, a loan, or a buffer element.
fn pointer_offsets(
    layout: &Layout, record: Ty, shared: bool, base: i64, owners: &mut BTreeSet<i64>, depth: u8,
    fields_left: &mut usize,
) -> Result<bool> {
    if depth >= 8 { return Ok(false); }
    // A `!Move` record may point into itself, so its storage is reached through a pointer it
    // holds as well as through the loan of it (OWNERSHIP-DESIGN §8, case 3).
    if layout.types.immovable_type(record) && !layout.types.standing(record).is_empty() { return Ok(false); }
    let aggregate = layout.aggregate(record)?;
    if matches!(aggregate.kind, crate::compiler::semantic_types::Kind::Array(..))
        && layout.is_plain_data(record) { return Ok(true); }
    let fields = aggregate.fields.len();
    let Some(remaining) = fields_left.checked_sub(fields) else { return Ok(false) };
    *fields_left = remaining;
    for ordinal in 0..fields as u32 {
        let field = layout.field(record, ordinal)?;
        let offset = base + i64::from(field.byte_offset);
        match field.ty {
            Ty::Allocation(buffer) => {
                let Some(data) = layout.types.element_layouts().get(buffer as usize) else { return Ok(false) };
                if !data.direct || !layout.is_plain_data(data.element) { return Ok(false); }
                owners.insert(offset);
            }
            Ty::Borrow { mutable: false, pointee } if shared => {
                // A loan carried by an exclusive record would still be
                // shared with other readers. Never assign it to that
                // record's exclusive payload group. A slice's length
                // is a number, so only the first lane is collected.
                match pointee.ty() {
                    Ty::Slice(id) if layout.is_plain_data(layout.types.slice_element(id)) => {}
                    ty @ Ty::Aggregate(_) if !layout.types.changes_through_shared(ty) => {}
                    ty if layout.is_plain_data(ty) => {}
                    _ => return Ok(false),
                }
                owners.insert(offset);
            }
            other if layout.is_plain_data(other) => {}
            nested @ Ty::Aggregate(_) if matches!(layout.aggregate(nested)?.kind, crate::compiler::semantic_types::Kind::Record(_)) => {
                if !pointer_offsets(layout, nested, shared, offset, owners, depth + 1, fields_left)? { return Ok(false); }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

impl Body<'_, '_> {
    fn switch_to(&mut self, block: Block) {
        self.reads.clear();
        self.offsets.clear();
        self.quotients.clear();
        self.fb.switch_to_block(block);
    }

    fn charge_frame(&mut self, lanes: u32) -> Result<u32> {
        let bytes = lanes * LANE_BYTES;
        self.frame_bytes += bytes;
        if self.frame_bytes > MAX_FRAME_BYTES {
            return Err(error("function exceeds the 64 KiB native frame limit"));
        }
        Ok(bytes)
    }

    fn slot(&mut self, ty: Ty) -> Result<StackSlot> {
        self.charge_frame(self.layout.lanes(ty)?)?;
        self.physical_slot(ty)
    }

    fn physical_slot(&mut self, ty: Ty) -> Result<StackSlot> {
        let storage = self.layout.storage(ty)?;
        Ok(self.fb.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            storage.size.max(1),
            storage.align.trailing_zeros() as u8,
        )))
    }

    fn scratch(&mut self, ty: Ty) -> Result<Value> {
        let slot = self.slot(ty)?;
        Ok(self.fb.ins().stack_addr(I64, slot, 0))
    }

    fn entry_grant(&mut self, bit: i64) -> Result<Value> {
        let mask = self.entry_grants.ok_or_else(|| error("host grant outside native entry"))?;
        Ok(self.fb.ins().band_imm_s(mask, bit))
    }

    fn local_address(&mut self, id: u32) -> Result<Value> {
        let slot = match self.locals[id as usize] {
            Local::Stack(slot, _) => slot,
            Local::Address(value) => return Ok(value),
            // A local that takes no bytes (a tuple or record of permission tokens alone): no
            // access reads through its address, so any word stands for it.
            Local::Unit => return Ok(self.fb.ins().iconst(I64, 0)),
            Local::Table(..)
            | Local::Scalar(..)
            | Local::VectorPair(..)
            | Local::Words(..)
            | Local::Nested(..)
            | Local::Bundle(..) => {
                return Err(error("local address was not recorded by the checker"));
            }
        };
        Ok(self.fb.ins().stack_addr(I64, slot, 0))
    }

    fn load_word(&mut self, addr: Value) -> Value {
        self.fb.ins().load(I64, MemFlagsData::new(), addr, 0)
    }

    fn read_location(&mut self, location: Location) -> Result<Vec<Value>> {
        match location {
            Location::Address(addr, ty) => self.load_expression(addr, ty),
            Location::Bundle(start, end, _) => {
                let mut out = Vec::with_capacity(2 * (end - start));
                for k in start..end {
                    let v = self.fb.use_var(self.words[k]);
                    out.extend(self.vector_pair_words(v));
                }
                Ok(out)
            }
            Location::Scalar(var, _) => Ok(vec![self.fb.use_var(var)]),
            Location::Words(start, end) => Ok(self.words[start..end].iter()
                .map(|&word| self.fb.use_var(word)).collect()),
            Location::VectorPair(var, _, lane) => {
                let vector = self.fb.use_var(var);
                Ok(match lane {
                    Some(lane) => vec![self.fb.ins().extractlane(vector, lane)],
                    None => self.vector_pair_words(vector),
                })
            }
        }
    }

    fn write_location(&mut self, location: Location, values: &[Value]) -> Result<()> {
        match location {
            Location::Address(addr, ty) => self.store_typed(addr, ty, values),
            Location::Bundle(start, end, ty) => {
                for (k, pair) in (start..end).zip(values.chunks_exact(2)) {
                    let v = self.pack_pair_values(pair, ty);
                    self.fb.def_var(self.words[k], v);
                }
                Ok(())
            }
            Location::Words(start, end) => {
                for (index, &value) in (start..end).zip(values) {
                    let word = self.words[index];
                    let bits = self.bitcast_to(value, I64);
                    self.fb.def_var(word, bits);
                }
                Ok(())
            }
            Location::VectorPair(var, ty, lane) => {
                let value = match lane {
                    Some(lane) => {
                        let vector = self.fb.use_var(var);
                        let lane_ty = self.fb.func.dfg.value_type(vector).lane_type();
                        let field = self.bitcast_to(values[0], lane_ty);
                        self.fb.ins().insertlane(vector, field, lane)
                    }
                    None => self.pack_pair_values(values,ty),
                };
                self.fb.def_var(var, value);
                Ok(())
            }
            Location::Scalar(var, ty) => {
                let value = self.bitcast_to(values[0], ty);
                self.fb.def_var(var, value);
                Ok(())
            }
        }
    }

    fn set(&mut self, local: u32, values: &[Value]) -> Result<()> {
        self.forget_local(local);
        let location = match self.locals[local as usize] {
            Local::Unit => return Ok(()),
            Local::Table(_) => return Err(error("unexpected assignment to a constant table")),
            Local::Address(..) => return Err(error("unexpected assignment to a parameter in its caller's storage")),
            Local::Stack(_, ty) => Location::Address(self.local_address(local)?, ty),
            Local::Bundle(start, end, ty) => Location::Bundle(start, end, ty),
            Local::Scalar(var, ty) => Location::Scalar(var, ty),
            Local::VectorPair(var, ty) => Location::VectorPair(var, ty, None),
            Local::Words(start, end) | Local::Nested(start, end) => Location::Words(start, end),
        };
        self.write_location(location, values)
    }

    fn locate(&mut self, place: &Place) -> Result<Location> {
        if !place.pointer
            && place.projections.is_empty()
            && let Local::Scalar(var, ty) = self.locals[place.root as usize]
        {
            return Ok(Location::Scalar(var, ty));
        }
        if !place.pointer
            && let Local::Bundle(start, end, ty) = self.locals[place.root as usize]
        {
            return match place.projections.as_slice() {
                [] => Ok(Location::Bundle(start, end, ty)),
                [Projection::Field { ordinal }] if (*ordinal as usize) < (end - start) * 2 => {
                    Ok(Location::VectorPair(
                        self.words[start + *ordinal as usize / 2],
                        ty,
                        Some((*ordinal % 2) as u8),
                    ))
                }
                [Projection::Index { value, length, .. }]
                    if let Logical::U64(n) = value.kind
                        && n < u64::from(length.fixed())
                        && length.fixed() as usize == (end - start) * 2 =>
                {
                    Ok(Location::VectorPair(self.words[start + n as usize / 2], ty, Some((n % 2) as u8)))
                }
                _ => Err(error("invalid private vector projection")),
            };
        }
        if !place.pointer && let Local::Nested(mut at, end) = self.locals[place.root as usize] {
            let mut ty = place.root_ty;
            for projection in &place.projections {
                let ordinal = match projection {
                    Projection::Field { ordinal } => *ordinal,
                    Projection::Index { value, length, .. }
                        if let Logical::U64(i) = value.kind && i < u64::from(length.fixed()) => i as u32,
                    _ => return Err(error("invalid nested word projection")),
                };
                let field = self.layout.field(ty, ordinal)?;
                at += field.lane_offset as usize;
                ty = field.ty;
            }
            let stop = at + self.layout.lanes(ty)? as usize;
            if stop > end || ty != place.ty {
                return Err(error("invalid nested word span"));
            }
            return Ok(Location::Words(at, stop));
        }
        if !place.pointer && let Local::Words(start, end) = self.locals[place.root as usize] {
            return match place.projections.as_slice() {
                [] => Ok(Location::Words(start, end)),
                [Projection::Field { ordinal }] if (*ordinal as usize) < end - start => {
                    let at = start + *ordinal as usize;
                    Ok(Location::Words(at, at + 1))
                }
                [Projection::Index { value, length, .. }]
                    if let Logical::U64(i) = value.kind
                        && i < u64::from(length.fixed()) && length.fixed() as usize == end - start => {
                    let at = start + i as usize;
                    Ok(Location::Words(at, at + 1))
                }
                _ => Err(error("invalid projection from a native word record")),
            };
        }
        if !place.pointer && let Local::VectorPair(var, ty) = self.locals[place.root as usize] {
            let lane = match place.projections.as_slice() {
                [] => None,
                [Projection::Field { ordinal }] => Some(*ordinal as u8),
                _ => return Err(error("invalid projection from a native vector pair")),
            };
            return Ok(Location::VectorPair(var, ty, lane));
        }
        Ok(Location::Address(self.place(place)?, place.ty))
    }

    /// Read a value before effects in its indices. Through a quiet prefix
    /// the array cannot change. At the first possible call or write, save
    /// just the remaining subarray and read the whole suffix from it.
    fn read_place<R>(
        &mut self,
        place: &Place,
        read: impl FnOnce(&mut Self, Location) -> Result<R>,
    ) -> Result<R> {
        if let Some(first) = place.first_effectful_index()
            && !matches!(self.locals[place.root as usize], Local::Table(_))
        {
            let base = self.base_address(place)?;
            let (prefix, suffix) = place.projections.split_at(first);
            let (from, ty) = self.project(base, place.root_ty, prefix)?;
            let slot = match self.spare_arrays.iter().position(|&(array, _)| array == ty) {
                Some(i) => self.spare_arrays.swap_remove(i).1,
                None => self.slot(ty)?,
            };
            let saved = self.fb.ins().stack_addr(I64, slot, 0);
            self.copy_record(from, saved, ty)?;
            let (addr, element) = self.project(saved, ty, suffix)?;
            let result = read(self, Location::Address(addr, element))?;
            // Nested indices can read the same array. Reuse the slot only
            // after the selected value has been loaded or copied out.
            self.spare_arrays.push((ty, slot));
            return Ok(result);
        }
        let location = self.locate(place)?;
        read(self, location)
    }

    fn place(&mut self, place: &Place) -> Result<Value> {
        let base = self.base_address(place)?;
        Ok(self.project(base, place.root_ty, &place.projections)?.0)
    }

    fn base_address(&mut self, place: &Place) -> Result<Value> {
        if matches!(place.root_ty, Ty::Slice(_)) {
            return Err(error(
                "slice storage must be accessed with indexing or len()",
            ));
        }
        Ok(match (place.pointer, self.locals[place.root as usize]) {
            (true, Local::Scalar(var, _)) => self.fb.use_var(var),
            (true, _) => {
                let slot = self.local_address(place.root)?;
                self.load_word(slot)
            }
            (false, Local::Table(global)) if matches!(place.projections.as_slice(), [Projection::Index { .. }]) =>
                self.fb.ins().symbol_value(I64, global),
            (false, _) => self.local_address(place.root)?,
        })
    }

    fn project(&mut self, mut addr: Value, mut ty: Ty, projections: &[Projection]) -> Result<(Value, Ty)> {
        for projection in projections {
            match projection {
                Projection::Field { ordinal } => {
                    let field = self.layout.field(ty, *ordinal)?;
                    addr = self.fb.ins().iadd_imm_s(addr, i64::from(field.byte_offset));
                    ty = field.ty;
                }
                Projection::Index { value, length, site } => {
                    let index = self.one(value)?;
                    let len = (!self.abi.proved_array_bounds
                        && !self.abi.proved_sites.contains(&CheckSite::Array(*site))
                        && !self.contents.covers(*site, length.fixed()))
                        .then(|| self.fb.ins().iconst(I64, i64::from(length.fixed())));
                    ty = self.layout.array(ty, length.fixed())?;
                    addr = self.index_address(addr, index, len, ty, None)?;
                }
            }
        }
        Ok((addr, ty))
    }

    fn index_trap(&mut self, past: Value, index: Value, len: Value, high: Option<u64>) {
        let trap = self.fb.ins().trapnz(past, TRAP);
        if let Some(high) = high && self.lookups.len() < 64 {
            self.lookups.push(super::ranges::Lookup { trap, index, len, high });
        }
    }

    fn index_address(
        &mut self,
        addr: Value,
        index: Value,
        checked_length: Option<Value>,
        ty: Ty,
        high: Option<u64>,
    ) -> Result<Value> {
        if let Some(len) = checked_length {
            let past = self
                .fb
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
            self.index_trap(past, index, len, high);
        }
        let stride = self.layout.storage(ty)?.size;
        Ok(self.offset(addr, index, stride))
    }

    // Scalar SSA uses the native register class. Calls and flattened payloads
    // carry uninterpreted 64-bit lanes.
    fn bitcast_to(&mut self, value: Value, ty: Type) -> Value {
        if self.fb.func.dfg.value_type(value) == ty {
            value
        } else {
            self.fb.ins().bitcast(ty, MemFlagsData::new(), value)
        }
    }

    fn abi_lanes(&mut self, expr: &Expr) -> Result<Vec<Value>> {
        let mut lanes = self.expr(expr)?;
        if expr.ty == Ty::F64 {
            lanes[0] = self.bitcast_to(lanes[0], I64);
        }
        Ok(lanes)
    }

    fn one(&mut self, expr: &Expr) -> Result<Value> {
        match self.expr(expr)?.as_slice() {
            [value] if expr.ty == Ty::F64 => Ok(self.bitcast_to(*value, F64)),
            [value] => Ok(*value),
            _ => Err(error("expected one native value lane")),
        }
    }

    fn lower_loop(&mut self, condition: &Expr, statements: &[Stmt]) -> Result<()> {
        if self.recurrence_batch(condition, statements)? {
            return Ok(());
        }
        let (folds, streams) = (self.loops.folds, self.loops.streams);
        if self.scan_prefix(condition, statements)? {
            return Ok(());
        }
        if self.unroll(condition, statements)? || self.shared_loop(condition, statements)? {
            return Ok(());
        }
        if self.loops.folds == folds && self.loops.streams == streams
            && self.extent_guard(condition, statements)?
        {
            return Ok(());
        }
        let tail = if !self.loops.widen {
            None
        } else if self.loops.folds != folds {
            Some(unroll::Tail::Fold)
        } else if self.loops.streams != streams {
            Some(unroll::Tail::Stream)
        } else {
            None
        };
        let previous = std::mem::replace(&mut self.loops.fold_tail, tail);
        let result = self.scalar_loop(condition, statements);
        self.loops.fold_tail = previous;
        result
    }

    fn infinite_loop(&mut self, statements: &[Stmt]) -> Result<()> {
        let head = self.fb.create_block();
        self.fb.ins().jump(head, &[]);
        self.switch_to(head);
        if self.block(statements, Some((head, head)))? {
            self.fb.ins().jump(head, &[]);
        }
        Ok(())
    }

    fn scalar_loop(&mut self, condition: &Expr, statements: &[Stmt]) -> Result<()> {
        let previous = self.prepared_index;
        if let Some(index) = self.prepare_index(condition, statements) {
            self.prepared_index = Some(index);
        }
        let (head, run, exit) = (
            self.fb.create_block(),
            self.fb.create_block(),
            self.fb.create_block(),
        );
        self.fb.ins().jump(head, &[]);
        self.switch_to(head);
        self.branch(condition, run, exit)?;
        self.switch_to(run);
        self.skip_plain_bytes(condition, statements, exit);
        if self.block(statements, Some((head, exit)))? {
            self.fb.ins().jump(head, &[]);
        }
        self.prepared_index = previous;
        self.switch_to(exit);
        Ok(())
    }

    fn conditional(
        &mut self,
        condition: &Expr,
        known: Option<Value>,
        yes: &[Stmt],
        no: &[Stmt],
        loop_blocks: Option<(Block, Block)>,
    ) -> Result<bool> {
        // Adding a predicate to an SSA counter has the same checked
        // overflow as adding one on the taken arm. Adding zero is total.
        // Evaluate the predicate exactly once, before reading the counter.
        // Stores through an address and arms with cleanup keep their CFG.
        if self.loops.increments && no.is_empty()
            && let [statement] = yes
            && let Some(id) = unroll::increment(statement, true)
            && let Local::Scalar(counter, I64) = self.locals[id as usize]
        {
            let site = match statement {
                Stmt::StorePlace(site, _, Some(_), _) => *site,
                Stmt::StorePlace(_, _, None, Expr { kind: Logical::Binary(site, ..), .. }) => *site,
                _ => unreachable!(),
            };
            let step = match known {
                Some(bit) => bit,
                None => {
                    let value = self.one(condition)?;
                    let bit = self.fb.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
                    self.fb.ins().uextend(I64, bit)
                }
            };
            let old = self.fb.use_var(counter);
            let sum = self.binary_typed(Binary::Add, old, step, Ty::U64, site, false);
            self.forget_local(id);
            self.fb.def_var(counter, sum);
            return Ok(true);
        }
        let (then, otherwise, join) = (
            self.fb.create_block(),
            self.fb.create_block(),
            self.fb.create_block(),
        );
        if let Some(result) = known {
            self.fb.ins().brif(result, then, &[], otherwise, &[]);
        } else {
            self.branch(condition, then, otherwise)?;
        }
        // All incoming edges to these arms are now present.
        // Resolve unchanged operands before querying arithmetic
        // facts. Loop headers remain open for their backedges.
        if self.divisions.has_facts() {
            self.fb.seal_block(then);
            self.fb.seal_block(otherwise);
        }
        self.switch_to(then);
        let yes = self.block(yes, loop_blocks)?;
        if yes {
            self.fb.ins().jump(join, &[]);
        }
        self.switch_to(otherwise);
        let no = self.block(no, loop_blocks)?;
        if no {
            self.fb.ins().jump(join, &[]);
        }
        if !(yes || no) {
            return Ok(false);
        }
        if self.divisions.has_facts() {
            self.fb.seal_block(join);
        }
        self.switch_to(join);
        Ok(true)
    }

    fn block(&mut self, statements: &[Stmt], loop_blocks: Option<(Block, Block)>) -> Result<bool> {
        let mut consumed = 0;
        for (pos, statement) in statements.iter().enumerate() {
            if pos < consumed { continue; }
            match statement {
                Stmt::Set(local, value) => {
                    // The sole, effect-free initializer was emitted as read-only module data.
                    if matches!(self.locals[*local as usize], Local::Table(_)) {
                        continue;
                    }
                    if self.entry_grants.is_some() && matches!(value.kind, Logical::EntryAllocator)
                        && self.abi.inputs[*local as usize] == super::demand::Input::Omit {
                        continue;
                    }
                    if let Local::Bundle(start, end, ty) = self.locals[*local as usize] {
                        let vs = self.bundle(value, ty)?;
                        self.set_bundle(start, end, &vs);
                        continue;
                    }
                    if let Local::VectorPair(var, _) = self.locals[*local as usize] {
                        let vector = self.vector_pair_expr(value)?;
                        self.fb.def_var(var, vector);
                        continue;
                    }
                    if self.pairs.array_moves && self.array_move(*local, value)? {
                        continue;
                    }
                    if self.pairs.snapshots && self.numeric_snapshot(*local, value)? {
                        continue;
                    }
                    if self.record_into_local(*local, value, true)? {
                        continue;
                    }
                    if self.result_into_local(*local, value, true)? {
                        continue;
                    }
                    let values = self.expr(value)?;
                    if self.pairs.array_moves && matches!(value.kind, Logical::Aggregate(_))
                        && self.store_words(*local, &values)?
                    {
                        continue;
                    }
                    self.set(*local, &values)?;
                }
                Stmt::StorePlace(_, place, _, value) | Stmt::Replace(_, place, value) => {
                    let op = match statement {
                        Stmt::StorePlace(site, _, op, _) => op.map(|op| (op, *site)),
                        _ => None,
                    };
                    // A token written to a token place: erased, so only the value's own effects
                    // remain (docs/pointer-memory.md, "Permission tokens").
                    if self.layout.lanes(place.ty)? == 0 && self.layout.types.holds_token(place.ty) {
                        self.expr(value)?;
                        continue;
                    }
                    if self.pairs.array_moves && op.is_none() && !place.pointer
                        && place.projections.is_empty() && self.array_move(place.root, value)?
                    {
                        continue;
                    }
                    if op.is_none() && !place.pointer && place.projections.is_empty()
                        && self.record_into_local(place.root, value, false)?
                    {
                        continue;
                    }
                    if op.is_none()
                        && self.loops.destinations
                        && !place.pointer
                        && place.projections.is_empty()
                        && self.result_into_local(place.root, value, false)?
                    {
                        continue;
                    }
                    let location = self.locate(place)?;
                    if op.is_none()
                        && let Location::Bundle(start, end, ty) = location
                    {
                        let vs = self.bundle(value, ty)?;
                        self.set_bundle(start, end, &vs);
                        continue;
                    }
                    if op.is_none() && let Location::VectorPair(var, _, None) = location {
                        let vector = self.vector_pair_expr(value)?;
                        self.fb.def_var(var, vector);
                        continue;
                    }
                    let values = if let Some((op, site)) = op {
                        let old = self.read_location(location)?[0];
                        let step = matches!(op, Binary::Add) && place.projections.is_empty() && !place.pointer
                            && self.steps.contains(&place.root) && place.ty == Ty::U64
                            && matches!(value.kind, Logical::U64(1));
                        let right = self.one(value)?;
                        vec![self.binary_typed(op, old, right, place.ty, site, step)]
                    } else {
                        self.expr(value)?
                    };
                    if place.pointer {
                        self.reads.clear();
                    } else {
                        self.forget_local(place.root);
                    }
                    self.write_location(location, &values)?;
                }
                Stmt::Eval(value) => {
                    self.expr(value)?;
                }
                Stmt::Expire(ids) => {
                    for id in ids {
                        self.forget_local(*id);
                    }
                }
                Stmt::Return(value, _, _) => {
                    self.emit_return(value)?;
                    return Ok(false);
                }
                Stmt::If(condition, yes, no) => {
                    if !self.conditional(condition, None, yes, no, loop_blocks)? {
                        return Ok(false);
                    }
                }
                Stmt::While(condition, body, _) => {
                    if matches!(condition.kind, Logical::Bool(true)) && !has_loop_break(body) {
                        self.infinite_loop(body)?;
                        return Ok(false);
                    }
                    if self.loops.fusion
                        && let Some(next) = self.fuse_numeric(statements, pos)?
                    {
                        consumed = next;
                        continue;
                    }
                    if !self.permutation(&statements[..pos], condition, body)?
                        && !self.unswitch(condition, body)?
                    {
                        self.lower_loop(condition, body)?;
                    }
                }
                Stmt::Break | Stmt::Continue => {
                    let (head, exit) =
                        loop_blocks.ok_or_else(|| error("loop control outside a loop"))?;
                    let destination = if matches!(statement, Stmt::Break) {
                        exit
                    } else {
                        head
                    };
                    self.fb.ins().jump(destination, &[]);
                    return Ok(false);
                }
                Stmt::Trap(_) => {
                    self.fb.ins().trap(TRAP);
                    return Ok(false);
                }
                Stmt::Match { value, arms } => {
                    if !self.match_sum(value, arms, loop_blocks)? {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    fn binary_typed(&mut self, op: Binary, left: Value, right: Value, ty: Ty, site: u32, step: bool) -> Value {
        let proved_site = step || self.proved_operation(op, site)
            || (ty == Ty::U64 && self.loops.extent_sites.contains(&(site, op)));
        // Both operands have already executed. Only the exact division
        // site can establish nonzero. Preserve any traps in its inputs.
        if proved_site && matches!(op, Binary::Div | Binary::Rem) && matches!(ty, Ty::Unsigned(_)) {
            return self.proved_division(op, left, right, site);
        }
        if (proved_site || self.abi.proved_arithmetic) && matches!(ty, Ty::Unsigned(_)) {
            match op {
                Binary::Add => return self.fb.ins().iadd(left, right),
                Binary::Sub => return self.fb.ins().isub(left, right),
                Binary::Mul => {
                    let product = self.fb.ins().imul(left, right);
                    if self.abi.divisors {
                        self.divisions.product(product, left, right);
                    }
                    return product;
                }
                _ => {}
            }
        }
        // Private calls can reconstruct literals in the callee. Cranelift
        // leaves checked operations in place even if the overflow flag is
        // dead. Both operands have already been evaluated in source order.
        if let Ty::Unsigned(scalar) = ty
            && matches!(op, Binary::Add | Binary::Sub | Binary::Mul)
            && let Some(a) = self.literal_word(left)
            && let Some(b) = self.literal_word(right)
        {
            let result = match op {
                Binary::Add => a.checked_add(b),
                Binary::Sub => a.checked_sub(b),
                Binary::Mul => a.checked_mul(b),
                _ => unreachable!(),
            };
            if let Some(word) = result.filter(|n| *n <= scalar.layout().maximum()) {
                return self.constant(word);
            }
        }
        let value = self.binary(op, left, right);
        self.narrow(value, ty)
    }

    fn literal_word(&self, value: Value) -> Option<u64> {
        use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};
        let dfg = &self.fb.func.dfg;
        let ValueDef::Result(inst, 0) = dfg.value_def(dfg.resolve_aliases(value)) else {
            return None;
        };
        match dfg.insts[inst] {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits() as u64),
            _ => None,
        }
    }

    fn binary(&mut self, op: Binary, left: Value, right: Value) -> Value {
        use Binary::*;
        let comparison = match op {
            Add | Sub | Mul => {
                let (value, overflow) = match op {
                    Add => self.fb.ins().uadd_overflow(left, right),
                    Sub => self.fb.ins().usub_overflow(left, right),
                    _ => self.fb.ins().umul_overflow(left, right),
                };
                self.fb.ins().trapnz(overflow, TRAP);
                return value;
            }
            Div => return self.fb.ins().udiv(left, right),
            Rem => return self.fb.ins().urem(left, right),
            Eq => IntCC::Equal,
            Ne => IntCC::NotEqual,
            Lt => IntCC::UnsignedLessThan,
            Le => IntCC::UnsignedLessThanOrEqual,
            Gt => IntCC::UnsignedGreaterThan,
            Ge => IntCC::UnsignedGreaterThanOrEqual,
            And | Or => unreachable!("short-circuit operators handled in expression lowering"),
        };
        let value = self.fb.ins().icmp(comparison, left, right);
        self.fb.ins().uextend(I64, value)
    }
}

fn has_loop_break(statements: &[Stmt]) -> bool {
    statements.iter().any(|stmt| match stmt {
        Stmt::Break => true,
        Stmt::If(_, yes, no) => has_loop_break(yes) || has_loop_break(no),
        Stmt::Match { arms, .. } => arms.iter().any(|arm| has_loop_break(&arm.body)),
        // Breaks inside an inner loop belong to that inner loop.
        Stmt::While(..) => false,
        _ => false,
    })
}

// Follow a returned value backwards through consecutive local bindings.
// Callers must account for the entire prefix before bypassing a call.
// A write to an input could change the meaning of a later formal read.
pub(super) fn unbind<'a>(mut e: &'a Expr, prefix: &mut &'a [Stmt], inputs: usize) -> &'a Expr {
    while let [rest @ .., Stmt::Set(id, value)] = *prefix {
        let Logical::ReadPlace(p) = &e.kind else { break };
        if (*id as usize) < inputs || p.pointer || !p.projections.is_empty()
            || p.root != *id || e.ty != value.ty
        {
            break;
        }
        e = value;
        *prefix = rest;
    }
    e
}
