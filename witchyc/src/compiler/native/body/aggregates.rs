//! Local scalar replacement and stack coloring. Compute lifetimes in units
//! of top-level statements. A loop and all of its back edges occupy one
//! unit, so two values used in the same loop always interfere.
use super::{Layout, Logical, LogicalFunction, Place, Projection, Result, Stmt, Ty};
use crate::compiler::{
    logical_body::{Expr, Frozen, InstanceCall},
    logical_visit::Visit,
    semantic_types::Kind,
};

#[derive(Clone, Copy, Default)]
struct Range {
    first: usize,
    last: usize,
    indexed: bool,
    fixed_index: bool,
    fixed_store: bool,
    exposed: bool,
    definitions: u32,
    places: u32,
    index_reads: u32,
    taken: bool,
    projected: bool,
}

#[derive(Default)]
pub(in crate::compiler::native) struct Plan {
    pub visits: usize,
    pub extra: u32,
    pub bundles: bool,
    pub field_loads: bool,
    pub payloads: bool,
    pub moved_input: bool,
    pub split: usize,
    pub nested: usize,
    pub reused: usize,
    pub refused: usize,
    choices: Vec<LocalPlan>,
    pub(super) tables: Vec<std::sync::Arc<Frozen>>,
}

#[derive(Clone, Copy, Default)]
struct LocalPlan {
    storage: Choice,
    bulk: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) enum Choice {
    #[default]
    Stack,
    Words,
    Nested,
    Share(usize),
    Table(usize),
}

impl Plan {
    pub(super) fn choice(&self, index: u32) -> Choice {
        self.choices.get(index as usize).map(|p| p.storage).unwrap_or_default()
    }

    pub(super) fn bulk(&self, index: u32) -> bool {
        self.choices.get(index as usize).is_some_and(|p| p.bulk)
    }
}

struct Survey {
    ranges: Vec<Range>,
    position: usize,
    nested: bool,
}

impl Survey {
    fn touch(&mut self, id: u32) -> &mut Range {
        let range = &mut self.ranges[id as usize];
        if range.first == 0 {
            range.first = self.position;
        }
        range.last = self.position;
        range
    }
}

impl Visit for Survey {
    fn statement(&mut self, s: &Stmt) {
        match s {
            Stmt::Set(id, value) => {
                let range = self.touch(*id);
                range.definitions += 1;
                range.taken |= matches!(value.kind, Logical::Storage {
                    op: crate::compiler::operations::StorageOp::TakeUnchecked, ..
                });
            }
            Stmt::StorePlace(_, p, _, _) | Stmt::Replace(_, p, _)
                if matches!(p.projections.as_slice(), [Projection::Index { value, .. }]
                    if matches!(value.kind, Logical::U64(_))) =>
            {
                self.touch(p.root).fixed_store = true;
            }
            Stmt::Match { arms, .. } => {
                for id in arms.iter().filter_map(|a| a.binding) {
                    self.touch(id).exposed = true;
                }
            }
            _ => {}
        }
    }
    fn operation(&mut self, e: &Expr) {
        match &e.kind {
            Logical::ReadPlace(p) if !p.pointer
                && matches!(p.projections.as_slice(), [Projection::Index { .. }]) =>
            {
                self.touch(p.root).index_reads += 1;
            }
            Logical::Address(p) | Logical::SliceOf(p, _) | Logical::Stored(p, _) => {
                self.touch(p.root).exposed = true;
            }
            _ => {}
        }
    }
    fn root(&mut self, p: &Place) {
        let nested = self.nested;
        let range = self.touch(p.root);
        range.places += 1;
        range.projected |= !p.projections.is_empty();
        match p.projections.as_slice() {
            [] | [Projection::Field { .. }] if !p.pointer => {}
            [Projection::Index { value, length, .. }] if !p.pointer => {
                let fixed = matches!(value.kind, Logical::U64(n) if n < u64::from(length.fixed()));
                range.fixed_index |= fixed;
                range.indexed |= !fixed;
            }
            path if nested && !p.pointer && path.len() <= 4 && path.iter().all(|step| match step {
                Projection::Field { .. } => true,
                Projection::Index { value, length, .. } =>
                    matches!(value.kind, Logical::U64(i) if i < u64::from(length.fixed())),
            }) => {}
            _ => range.exposed = true,
        }
    }
    fn call(&mut self, c: &InstanceCall, _: bool) {
        for e in &c.args {
            self.expr(e);
        }
    }
}

// The first touch must be a top-level definition. Count every occurrence
// of the root, including destinations, loans and whole-value reads. Only
// exact indexed reads may observe this storage. Keep index evaluation,
// the original check sites and the full logical frame charge.
fn literal_table(
    f: &LogicalFunction, id: u32, ty: Ty, range: Range, layout: &Layout<'_>,
) -> Option<Frozen> {
    if !cfg!(target_endian = "little") || range.definitions != 1
        || range.places == 0 || range.places != range.index_reads
    {
        return None;
    }
    let Stmt::Set(dest, value) = f.body.get(range.first.checked_sub(1)?)? else { return None };
    if *dest != id || value.ty != ty { return None; }
    let Kind::Array(element @ Ty::Unsigned(scalar), crate::compiler::logical_body::Extent::Fixed(n @ 4..=256)) = layout.types.get(ty)?.kind else {
        return None;
    };
    let Logical::Aggregate(fields) = &value.kind else { return None };
    if fields.len() != n as usize { return None; }
    let width = usize::from(scalar.layout().size);
    let mut bytes = Vec::with_capacity(width * fields.len());
    for field in fields {
        let Logical::U64(word) = field.kind else { return None };
        if field.ty != element || word > scalar.layout().maximum() { return None; }
        bytes.extend_from_slice(&word.to_le_bytes()[..width]);
    }
    Some(Frozen { bytes, length: u64::from(n), capacity: u64::from(n), name: String::new(), links: vec![], vacant: vec![], reach: 0 })
}

// Check the entire tree, including unused subobjects. Never represent
// ownership or padding as an extra word. The child and depth bounds
// also exclude huge arrays of zero-sized items.
pub(in crate::compiler::native) fn numeric_tree(
    layout: &Layout<'_>, ty: Ty, depth: u8, left: &mut usize,
    extra_leaf: &mut impl FnMut(Ty) -> bool,
) -> Result<bool> {
    numeric_tree_with_budget(layout, ty, depth, left, &mut false, extra_leaf)
}

pub(in crate::compiler::native) fn numeric_tree_with_budget(
    layout: &Layout<'_>, ty: Ty, depth: u8, left: &mut usize, refused: &mut bool,
    extra_leaf: &mut impl FnMut(Ty) -> bool,
) -> Result<bool> {
    if *left == 0 {
        *refused = true;
        return Ok(false);
    }
    *left -= 1;
    match ty {
        Ty::Unsigned(_) | Ty::Bool | Ty::I64 | Ty::F64 => Ok(true),
        Ty::Aggregate(_) if depth > 0 => {
            let a = layout.aggregate(ty)?;
            if !matches!(a.kind, Kind::Record(_) | Kind::Array(..))
                || a.fields.is_empty()
            {
                return Ok(false);
            }
            if a.fields.len() > *left {
                *refused = true;
                return Ok(false);
            }
            for field in &a.fields {
                if !numeric_tree_with_budget(layout, field.ty, depth - 1, left, refused, extra_leaf)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Ok(extra_leaf(ty)),
    }
}

pub(in crate::compiler::native) fn analyze(
    f: &LogicalFunction,
    layout: &Layout<'_>,
    budget: &mut usize,
    nested: bool,
    bundles: bool,
    array_moves: bool,
    payloads: bool,
    direct_result: bool,
    mut sites: Option<&mut String>,
) -> Result<Plan> {
    macro_rules! record {
        ($($args:tt)*) => {
            if let Some(log) = sites.as_deref_mut() {
                use std::fmt::Write as _;
                if !log.is_empty() { log.push(','); }
                write!(log, $($args)*).unwrap();
            }
        };
    }

    let mut plan = Plan { bundles, ..Plan::default() };
    let inputs = payloads && direct_result;
    let first = if bundles || inputs { 0 } else { f.params.len() };
    let cost = f.checked_nodes.saturating_add(f.locals.len());
    if cost > *budget
        || cost > 8192
        || f.locals.len() > 1024
        || !f
            .locals
            .iter()
            .skip(first)
            .any(|l| matches!(l.ty, Ty::Aggregate(_))
                && (!f.addressed.contains(&l.id) || (array_moves
                    && layout.types.get(l.ty).is_some_and(|a| matches!(a.kind, Kind::Array(..)))))
                && (l.id as usize >= f.params.len() || inputs || super::lanes::carrier(layout, l.ty).is_some()))
    {
        return Ok(plan);
    }
    *budget -= cost;
    plan.visits = cost;
    let mut scan = Survey {
        ranges: vec![Range::default(); f.locals.len()],
        position: 0,
        nested,
    };
    for (i, statement) in f.body.iter().enumerate() {
        scan.position = i + 1;
        scan.block(std::slice::from_ref(statement));
    }
    plan.choices.resize(f.locals.len(), LocalPlan::default());
    let mut slots: Vec<(usize, Ty, usize)> = vec![];
    let mut remaining = 64;
    for (id, l) in f.locals.iter().enumerate().skip(first) {
        let r = scan.ranges[id];
        if !matches!(l.ty, Ty::Aggregate(_))
            || r.first == 0
        {
            continue;
        }
        // Leave fixed fields visible to sparse promotion and dead-store
        // elimination. A wide initializer could otherwise hide an entire
        // field behind an overlapping access, even before a later borrow.
        plan.choices[id].bulk = array_moves && !r.fixed_store && (!r.fixed_index || r.indexed);
        // Parameters are live from entry and can never share storage
        // with locals even when their first read occurs late in the body.
        // A whole owner can pass directly to a consuming call. Leave
        // indirect results to joint input and return-slot promotion.
        // Pricing just the input makes the full fallback look cheap.
        let moved_input = inputs && id < f.params.len() && r.definitions == 0
            && !layout.is_plain_data(l.ty);
        let transferred = payloads && !r.projected && !l.mutable && !r.exposed
            && (moved_input || r.taken && r.definitions == 1);
        if id < f.params.len() && !transferred && (r.indexed || super::lanes::carrier(layout, l.ty).is_none()) {
            continue;
        }
        // A local whose address is taken has storage of its own until the function returns, past
        // the block that declares it: a generator's step reads one local through a reference
        // made in an earlier state of the same step (parser/generator.rs, and the fixture
        // generators/step-borrows-local). The Wasm frame gives every such local its own too.
        if r.exposed || f.addressed.contains(&l.id) {
            record!("local{id}=exposed");
            continue;
        }
        if id >= f.params.len() && !l.mutable && r.indexed
            && let Some(table) = literal_table(f, l.id, l.ty, r, layout)
        {
            record!("local{id}=table({})", table.length);
            plan.choices[id].storage = Choice::Table(plan.tables.len());
            plan.tables.push(std::sync::Arc::new(table));
            plan.split += 1;
            continue;
        }
        let lanes = layout.lanes(l.ty)?;
        // A whole-record move only needs to carry the original lanes.
        // This includes a tagged payload or an owner. No address, field
        // assignment, binding or projection can expose a physical copy.
        if transferred && (2..=remaining.min(16)).contains(&lanes) {
            remaining -= lanes;
            record!("local{id}={}({lanes})", if r.taken { "take" } else { "input" });
            plan.choices[id].storage = Choice::Nested;
            plan.moved_input |= moved_input;
            plan.split += 1;
            continue;
        }
        if id < f.params.len() && super::lanes::carrier(layout, l.ty).is_none() {
            continue;
        }
        match layout.aggregate(l.ty)?.kind {
            Kind::Record(_) if lanes > 2 && layout.scalar_record(l.ty)? => {}
            // Packed bytes require byte-addressed indexing, even for a constant subscript.
            Kind::Array(_, n) if n.fixed() > 256 => continue,
            Kind::Array(Ty::Unsigned(_) | Ty::Bool | Ty::I64 | Ty::F64, _) if lanes > 0 => {}
            Kind::Record(_) | Kind::Array(..)
                if nested && !r.indexed && lanes > 0 && lanes <= remaining.min(8) => {
                let fields = &layout.aggregate(l.ty)?.fields;
                let limit = (*budget).min(24);
                if fields.len() >= limit || !fields.iter().any(|f| matches!(f.ty, Ty::Aggregate(_))) {
                    continue;
                }
                let mut left = limit;
                let eligible = numeric_tree(layout, l.ty, 4, &mut left, &mut |_| false)?;
                *budget -= limit - left;
                plan.visits += limit - left;
                if !eligible {
                    continue;
                }
                remaining -= lanes;
                record!("local{id}=nested({lanes})");
                plan.choices[id].storage = Choice::Nested;
                plan.nested += 1;
                plan.split += 1;
                continue;
            }
            _ => continue,
        }
        // Every field is one scalar. No owners, pointers, padding reads
        // or user cleanup can observe an earlier inhabitant of this slot.
        // The variable budget counts physical carriers. The original
        // logical frame charge is independent of this choice.
        let variables =
            if bundles && super::lanes::carrier(layout, l.ty).is_some() { lanes / 2 } else { lanes };
        if !r.indexed && lanes <= 8 && variables <= remaining {
            remaining -= variables;
            record!("local{id}=words({lanes})");
            plan.choices[id].storage = Choice::Words;
            plan.split += 1;
        } else if id < f.params.len() {
            continue;
        } else if let Some((owner, _, last)) = slots
            .iter_mut()
            .find(|(_, ty, last)| *ty == l.ty && *last < r.first)
        {
            record!("local{id}=share(local{owner})");
            plan.choices[id].storage = Choice::Share(*owner);
            *last = r.last;
            plan.reused += 1;
        } else {
            if slots.len() < 32 {
                slots.push((id, l.ty, r.last));
            }
            record!("local{id}=stack({lanes})");
            plan.refused += 1;
        }
    }
    Ok(plan)
}
