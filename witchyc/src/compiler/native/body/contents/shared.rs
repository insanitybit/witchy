//! Carry a producer's closed set of initialized values across private
//! shared borrows. One unknown caller, even on a recursive edge, is
//! sufficient to withhold a fact. No signatures or source checks change.
use super::*;
use crate::compiler::{
    logical_visit::Visit,
    native::demand::{Bound, Input, Private},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
struct Word {
    ordinal: u32,
    low: u64,
    high: u64,
}

#[derive(Clone)]
struct Column {
    member: Option<u32>,
    pointer: u32,
    high: u64,
    words: Vec<Word>,
}

impl Column {
    // All producers must describe the same storage projection. Each
    // scalar survives independently, over the union of possible values.
    // In particular a length check must hold for the shortest producer.
    fn join(&mut self, other: &Self) -> bool {
        if (self.member, self.pointer) != (other.member, other.pointer) {
            return false;
        }
        self.high = self.high.max(other.high);
        self.words.retain_mut(|word| {
            let Ok(i) = other.words.binary_search_by_key(&word.ordinal, |w| w.ordinal) else {
                return false;
            };
            word.low = word.low.min(other.words[i].low);
            word.high = word.high.max(other.words[i].high);
            true
        });
        true
    }
}

// Element writes through a loan need not change the surrounding
// descriptor. Rewrapping the allocation, exchanging owners, or losing
// track of a descriptor write invalidates all of its scalar fields.
#[derive(Default)]
pub(super) struct Descriptors {
    fixed: Vec<(usize, Vec<(u32, u64)>)>,
    invalid: u16,
}

impl Descriptors {
    pub(super) fn invalidate(&mut self, id: usize) {
        self.invalid |= 1 << id;
    }

    pub(super) fn record(&mut self, id: usize, words: Vec<(u32, u64)>) {
        if self.fixed.iter().any(|(owner, _)| *owner == id) || words.is_empty() {
            self.invalidate(id);
        } else if self.invalid & (1 << id) == 0 {
            self.fixed.push((id, words));
        }
    }

    fn words(&self, id: usize) -> Vec<Word> {
        if self.invalid & (1 << id) != 0 { return vec![] }
        let Some((_, words)) = self.fixed.iter().find(|(i, _)| *i == id) else { return vec![] };
        // Constructor fields are recorded in source ordinal order.
        words.iter().map(|&(ordinal, n)| Word { ordinal, low: n, high: n }).collect()
    }
}

pub(in crate::compiler::native) struct Argument {
    slot: usize,
    columns: Vec<Column>,
}

pub(in crate::compiler::native) type Inputs = BTreeMap<usize, Vec<Argument>>;

impl Argument {
    // Translate source ordinals with the concrete specialization's
    // physical layout. Parameter projection is handled at ABI binding.
    pub(super) fn fields(&self, f: &Function, layout: &Layout, out: &mut Vec<(usize, u32, u64, u64)>) {
        let Ty::Borrow { mutable: false, pointee } = f.params[self.slot] else { return };
        for col in &self.columns {
            if col.words.is_empty() { continue }
            let (owner, base) = match col.member {
                Some(member) => {
                    let Ok(field) = layout.field(pointee.ty(), member) else { continue };
                    (field.ty, field.byte_offset)
                }
                None => (pointee.ty(), 0),
            };
            for &Word { ordinal, low, high } in &col.words {
                if out.len() == 16 { return }
                if let Ok(field) = layout.field(owner, ordinal)
                    && matches!(field.ty, Ty::Unsigned(s) if s.layout().size == 8)
                    && let Some(offset) = base.checked_add(field.byte_offset)
                {
                    out.push((self.slot, offset, low, high));
                }
            }
        }
    }
}

impl Scan<'_> {
    // A fresh root for each incoming field. A source field can be
    // reached only through a shared loan, so no write can distinguish
    // multiple incoming aliases of the same storage.
    pub(super) fn seed(&mut self, f: &Function, inputs: &[Argument]) -> Option<Fact> {
        let mut args = [Unknown; 8];
        for arg in inputs {
            for col in &arg.columns {
                let Object(id, owner) = self.fresh(Some(col.high), Owner(col.pointer))? else { return None };
                if let Some(member) = col.member {
                    if args[arg.slot] == Unknown {
                        args[arg.slot] = self.fresh(None, Record)?;
                    }
                    let Object(parent, Record) = args[arg.slot] else { return None };
                    self.members.push((parent, member, id, col.pointer));
                } else {
                    args[arg.slot] = Object(id, owner);
                }
            }
        }
        self.function(f, &args, 0)
    }

    fn exported(&mut self, f: &Function) -> Option<Vec<Column>> {
        let Object(id, view) = self.function(f, &[], 0)? else { return None };
        let high = |i| self.high(i).filter(|&n| n < u64::MAX);
        let words = |i| self.descriptors.as_ref().map(|d| d.words(i)).unwrap_or_default();
        match view {
            Owner(pointer) => Some(vec![Column { member: None, pointer, high: high(id)?, words: words(id) }]),
            Record => {
                let mut columns = Vec::new();
                for &(parent, member, child, pointer) in &self.members {
                    if parent == id
                        && let Some(high) = high(child)
                    {
                        columns.push(Column { member: Some(member), pointer, high, words: words(child) });
                    }
                }
                (!columns.is_empty()).then_some(columns)
            }
            _ => None,
        }
    }
}

type Slot = (usize, usize);

#[derive(Clone, Copy)]
enum Actual {
    Local(Slot),
    Extent(u64),
    Unproved,
}

struct Calls {
    caller: usize,
    // Only inputs in the backward slice of a potential table consumer.
    uses: BTreeMap<Slot, Vec<Actual>>,
    altered: BTreeSet<Slot>,
    defined: Vec<bool>,
    // Cost of visiting each complete body. Charge the caller and
    // constructor again before walking their statements for an extent.
    sizes: Vec<usize>,
    left: usize,
}

impl Visit for Calls {
    fn root(&mut self, p: &Place) {
        self.left = self.left.saturating_sub(p.projections.len());
    }

    fn aggregate_fields(&mut self, fields: &[Expr]) {
        if fields.len() >= self.left {
            self.left = 0;
            return;
        }
        for field in fields {
            self.expr(field);
        }
    }

    fn operation(&mut self, e: &Expr) {
        self.left = self.left.saturating_sub(1);
        if self.left == 0 {
            return;
        }
        match &e.kind {
            V::Stored(p, _) | V::Address(p)
                if matches!(e.ty, Ty::Borrow { mutable: true, .. }) && !p.pointer =>
            {
                self.altered.insert((self.caller, p.root as usize));
            }
            V::Exchange(a, b) => {
                for p in [a, b] {
                    self.altered.insert((self.caller, p.root as usize));
                }
            }
            _ => {}
        }
    }

    fn statement(&mut self, s: &Stmt) {
        self.left = self.left.saturating_sub(1);
        if self.left == 0 {
            return;
        }
        match s {
            Stmt::StorePlace(_, p, ..) | Stmt::Replace(_, p, _) if !p.pointer => {
                self.altered.insert((self.caller, p.root as usize));
            }
            Stmt::Set(slot, _) => {
                let id = *slot as usize;
                if std::mem::replace(&mut self.defined[id], true) {
                    self.altered.insert((self.caller, id));
                }
            }
            Stmt::Match { arms, .. } => self.left = self.left.saturating_sub(arms.len()),
            _ => {}
        }
    }

    fn call(&mut self, c: &InstanceCall, task: bool) {
        let Some(id) = c.instance else {
            self.left = 0;
            return;
        };
        for (slot, arg) in c.args.iter().enumerate() {
            if self.left == 0 {
                return;
            }
            if let Some(inputs) = self.uses.get_mut(&(id as usize, slot)) {
                if inputs.len() == 32 {
                    self.left = 0;
                    return;
                }
                inputs.push(match &arg.kind {
                    _ if task => Actual::Unproved,
                    V::ReadPlace(p) | V::Address(p) if p.projections.is_empty() => {
                        Actual::Local((self.caller, p.root as usize))
                    }
                    V::SliceOf(_, n) => Actual::Extent(u64::from(n.fixed())),
                    _ => Actual::Unproved,
                });
            }
            self.expr(arg);
        }
    }
}

impl Calls {
    // A loop through a parameter, an unrecognized argument, or a
    // reassignment precludes consensus. Follow only identical forwards.
    fn sources(
        &self,
        plan: &Plan,
        key: Slot,
        depth: u8,
        left: &mut usize,
        out: &mut Vec<Actual>,
    ) -> Option<()> {
        if depth == 6 || self.altered.contains(&key) {
            return None;
        }
        let edges = self.uses.get(&key)?;
        if edges.is_empty() {
            return None;
        }
        *left = left.checked_sub(edges.len() + 1)?;
        for &actual in edges {
            if let Actual::Local(slot @ (caller, id)) = actual {
                let f = &plan.instances[caller].function;
                if f.locals.get(id)?.mutable || self.altered.contains(&slot) {
                    return None;
                }
                if id < f.params.len() {
                    if f.params[id] != plan.instances[key.0].function.params[key.1] {
                        return None;
                    }
                    self.sources(plan, slot, depth + 1, left, out)?;
                    continue;
                }
            }
            if out.len() == 32 || matches!(actual, Actual::Unproved) {
                return None;
            }
            out.push(actual);
        }
        Some(())
    }
}

fn direct(f: &Function, id: usize) -> Option<(&InstanceCall, &[Stmt])> {
    for (i, stmt) in f.body.iter().enumerate() {
        if let Stmt::Set(slot, expr) = stmt
            && *slot as usize == id
            && let V::Call(c) = &expr.kind
        {
            return Some((c, &f.body[..i]));
        }
    }
    None
}

struct Touch(u32, bool);
impl Visit for Touch {
    fn statement(&mut self, s: &Stmt) {
        self.1 |= matches!(s, Stmt::Set(id, _) if *id == self.0);
    }
    fn root(&mut self, p: &Place) {
        self.1 |= p.root == self.0;
    }
    fn call(&mut self, c: &InstanceCall, _: bool) {
        for a in &c.args {
            self.expr(a);
        }
    }
}

fn moved(e: &Expr) -> Option<u32> {
    if let V::Move { place: p, slot } = &e.kind
        && p.projections.is_empty()
        && !p.pointer
        && *slot == p.root
    {
        Some(*slot)
    } else {
        None
    }
}

// Follow a freshly constructed descriptor up to its first use, through
// whole-owner moves and successful result binding. Even one intervening
// borrow would need a separate proof of metadata stability.
fn creation(prefix: &[Stmt], mut root: u32) -> Option<(&InstanceCall, bool)> {
    for stmt in prefix.iter().rev() {
        match stmt {
            Stmt::Set(slot, e) if *slot == root => {
                if let V::Call(c) = &e.kind {
                    return Some((c, false));
                }
                root = moved(e)?;
            }
            Stmt::Match { value, arms }
                if let V::Call(c) = &value.kind
                    && let [ok, err] = arms.as_slice()
                    && let [Stmt::Set(slot, e)] = ok.body.as_slice()
                    && *slot == root
                    && moved(e).is_some()
                    && moved(e) == ok.binding
                    && matches!(err.body.as_slice(), [Stmt::Trap(_) | Stmt::Return(..)]) =>
            {
                return Some((c, true));
            }
            _ => {
                let mut touch = Touch(root, false);
                touch.block(std::slice::from_ref(stmt));
                if touch.1 {
                    return None;
                }
            }
        }
    }
    None
}

fn strip(mut e: &Expr) -> &Expr {
    while let V::Widen(inner) = &e.kind {
        e = inner;
    }
    e
}

struct Constructor<'a> {
    f: &'a Function,
    calls: &'a Calls,
    instance: usize,
    field: usize,
    fallible: bool,
    known: Vec<Option<u64>>,
    returned: Option<u64>,
    rejected: bool,
}

impl Constructor<'_> {
    fn number(&self, e: &Expr) -> Option<u64> {
        let scalar = strip(e);
        if !matches!(e.ty, Ty::Unsigned(_)) || !matches!(scalar.ty, Ty::Unsigned(_)) {
            return None;
        }
        match &scalar.kind {
            V::U64(n) => Some(*n),
            V::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                let l = self.f.locals.get(p.root as usize)?;
                if l.mutable
                    || self.f.addressed.contains(&p.root)
                    || self.calls.altered.contains(&(self.instance, p.root as usize))
                {
                    return None;
                }
                self.known[p.root as usize]
            }
            _ => None,
        }
    }

    fn record(&mut self, s: &Stmt) -> Option<()> {
        match s {
            Stmt::Set(id, e) => self.known[*id as usize] = self.number(e),
            Stmt::Return(e, ..) => {
                let record = if self.fallible {
                    let V::Sum { arm, payload } = &e.kind else { return None };
                    if *arm != 0 {
                        return Some(());
                    }
                    payload.as_ref()
                } else {
                    e
                };
                let V::Aggregate(fields) = &record.kind else { return None };
                let n = self.number(fields.get(self.field)?)?;
                self.returned = Some(n.min(self.returned.unwrap_or(n)));
            }
            _ => {}
        }
        Some(())
    }
}

impl Visit for Constructor<'_> {
    fn statement(&mut self, s: &Stmt) {
        if self.record(s).is_none() {
            self.rejected = true;
        }
    }
    fn call(&mut self, _: &InstanceCall, _: bool) {}
}

// Extent of a zero-based storage view whose endpoint is an unchanged
// field. Prove a minimum over all successful constructor returns.
fn extent(plan: &Plan, calls: &Calls, caller: usize, id: usize, left: &mut usize) -> Option<u64> {
    *left = left.checked_sub(calls.sizes[caller])?;
    let (call, prefix) = direct(&plan.instances[caller].function, id)?;
    let [arg] = call.args.as_slice() else { return None };
    let V::Address(p) = &arg.kind else { return None };
    if p.pointer || !p.projections.is_empty() {
        return None;
    }
    let method = call.instance? as usize;
    *left = left.checked_sub(*calls.sizes.get(method)?)?;
    let accessor = &plan.instances[method].function;
    let [Stmt::Return(e, ..)] = accessor.body.as_slice() else { return None };
    let V::Storage { op: StorageOp::SliceUnchecked, receiver, index, value: Some(end), .. } = &e.kind else {
        return None;
    };
    let V::Address(storage) = &receiver.kind else { return None };
    if storage.root != 0
        || !storage.pointer
        || !matches!(storage.projections.as_slice(), [Projection::Field { .. }])
        || !matches!(index.kind, V::U64(0))
    {
        return None;
    }
    let V::ReadPlace(len) = &strip(end).kind else { return None };
    let [Projection::Field { ordinal }] = len.projections.as_slice() else { return None };
    if !len.pointer || len.root != 0 {
        return None;
    }
    let (make, fallible) = creation(prefix, p.root)?;
    let instance = make.instance? as usize;
    *left = left.checked_sub(*calls.sizes.get(instance)?)?;
    let f = &plan.instances[instance].function;
    if f.suspends || f.locals.len() > 64 {
        return None;
    }
    let mut ctor = Constructor {
        f,
        instance,
        calls,
        field: *ordinal as usize,
        fallible,
        known: vec![None; f.locals.len()],
        returned: None,
        rejected: false,
    };
    for (slot, e) in make.args.iter().enumerate() {
        if let V::U64(n) = e.kind
            && matches!(e.ty, Ty::Unsigned(_))
        {
            ctor.known[slot] = Some(n);
        }
    }
    ctor.block(&f.body);
    if ctor.rejected { None } else { ctor.returned }
}

fn selection(
    plan: &Plan,
    layout: &Layout,
    private: &Private,
    budget: usize,
    linked: bool,
) -> Option<(Calls, BTreeMap<usize, Vec<Column>>)> {
    let tasks = private.adapters.as_ref()?;
    if plan.instances.len() > 256 || budget < 64 {
        return None;
    }
    let mut calls = Calls {
        caller: 0,
        uses: BTreeMap::new(),
        altered: BTreeSet::new(),
        defined: Vec::new(),
        sizes: Vec::new(),
        left: budget,
    };
    let mut exports = BTreeMap::new();
    let scan = Scan::new(plan, layout, 0);
    // Cheap screen ahead of the interprocedural walk. Seek a constructor
    // returning data of the same type that another body borrows to index.
    let mut requested = Vec::new();
    for instance in &plan.instances {
        let f = &instance.function;
        if f.checks == 0
            || f.suspends
            || f.params.len() > 8
            || !f.params.iter().any(|ty| {
                matches!(ty, Ty::Borrow {pointee, ..} if matches!(pointee.ty(), Ty::Slice(_))
                || layout.types.get(pointee.ty()).is_some_and(|a| matches!(a.kind, Kind::Array(..))))
            })
        {
            continue;
        }
        for ty in &f.params {
            let Ty::Borrow { mutable: false, pointee } = ty else { continue };
            let t = pointee.ty();
            if requested.len() < 16
                && !requested.contains(&t)
                && layout.types.get(t).is_some_and(|a| {
                    matches!(a.kind, Kind::Record(_))
                        && a.fields.len() <= 16
                        && a.fields.iter().any(|field| scan.owner(field.ty))
                })
                && !layout.types.changes_through_shared(t)
            {
                requested.push(t);
            }
        }
    }
    if requested.is_empty() {
        return None;
    }
    for (i, instance) in plan.instances.iter().enumerate() {
        let f = &instance.function;
        if !requested.contains(&f.result) || f.suspends {
            continue;
        }
        let limit = calls.left.min(4096);
        let mut scan = Scan::new(plan, layout, limit);
        scan.descriptors = linked.then(Descriptors::default);
        if let Some(cols) = scan.exported(f) {
            exports.insert(i, cols);
        }
        calls.left -= limit - scan.left;
    }
    if exports.is_empty() {
        return None;
    }
    for (i, instance) in plan.instances.iter().enumerate() {
        let f = &instance.function;
        if i == plan.main as usize || tasks.contains(&i) || f.suspends || f.params.len() > 8 {
            continue;
        }
        if !f
            .params
            .iter()
            .any(|t| matches!(t, Ty::Borrow {mutable:false, pointee} if requested.contains(&pointee.ty())))
        {
            continue;
        }
        for (slot, ty) in f.params.iter().enumerate() {
            if let Ty::Borrow { pointee, .. } = ty
                && (requested.contains(&pointee.ty()) || matches!(pointee.ty(), Ty::Slice(_)))
            {
                calls.uses.insert((i, slot), vec![]);
            }
        }
    }
    if calls.uses.is_empty() {
        return None;
    }
    for (i, instance) in plan.instances.iter().enumerate() {
        let f = &instance.function;
        let before = calls.left;
        calls.left = calls.left.checked_sub(f.locals.len() + 1)?;
        if f.body.len().max(f.checked_nodes) > calls.left {
            return None;
        }
        calls.caller = i;
        calls.defined.clear();
        calls.defined.resize(f.locals.len(), false);
        calls.defined[..f.params.len()].fill(true);
        calls.block(&f.body);
        calls.sizes.push(before - calls.left);
        if calls.left == 0 {
            return None;
        }
    }
    Some((calls, exports))
}

pub(in crate::compiler::native) fn incoming(
    plan: &Plan,
    layout: &Layout,
    private: &mut Private,
    budget: usize,
    linked: bool,
) -> Inputs {
    let mut inputs = Inputs::new();
    let Some((calls, exports)) = selection(plan, layout, private, budget, linked) else { return inputs };
    let mut left = calls.left;
    let mut sites = vec![];
    for &(i, slot) in calls.uses.keys() {
        let f = &plan.instances[i].function;
        let Ty::Borrow { mutable: false, pointee } = f.params[slot] else { continue };
        if f.checks == 0 || !matches!(pointee.ty(), Ty::Aggregate(_)) {
            continue;
        }
        sites.clear();
        if calls.sources(plan, (i, slot), 0, &mut left, &mut sites).is_none() {
            continue;
        }
        let mut agreed: Option<Vec<Column>> = None;
        let valid = sites.iter().all(|s| {
            let Actual::Local((caller, id)) = *s else { return false };
            let src = &plan.instances[caller].function;
            if src.locals[id].ty != pointee.ty() || src.body.len() > left {
                return false;
            }
            left -= src.body.len();
            let Some((call, _)) = direct(src, id) else { return false };
            let Some(cols) = call.instance.and_then(|target| exports.get(&(target as usize))) else {
                return false;
            };
            if linked {
                let cost: usize = cols.iter().map(|c| 1 + c.words.len()).sum();
                let Some(remaining) = left.checked_sub(cost) else { return false };
                left = remaining;
            }
            let Some(first) = &mut agreed else {
                agreed = Some(cols.clone());
                return true;
            };
            first.len() == cols.len() && first.iter_mut().zip(cols).all(|(a, b)| {
                (linked || a.high == b.high) && a.join(b)
            })
        });
        if valid && let Some(columns) = agreed {
            inputs.entry(i).or_default().push(Argument { slot, columns });
        }
    }
    for &i in inputs.keys() {
        for (slot, ty) in plan.instances[i].function.params.iter().enumerate() {
            if !matches!(ty, Ty::Borrow {pointee, ..} if matches!(pointee.ty(), Ty::Slice(_)))
                || private.inputs[i].get(slot) != Some(&Input::All)
                || private.bounds.get(&i).is_some_and(|ranges| ranges.iter().any(|r| r.slot == slot))
            {
                continue;
            }
            sites.clear();
            if calls.sources(plan, (i, slot), 0, &mut left, &mut sites).is_none() {
                continue;
            }
            let mut low = u64::MAX;
            let valid = sites.iter().all(|s| {
                let length = match *s {
                    Actual::Extent(n) => Some(n),
                    Actual::Local((caller, id)) => extent(plan, &calls, caller, id, &mut left),
                    _ => None,
                };
                let Some(n) = length else { return false };
                low = low.min(n);
                true
            });
            if valid && low > 0 && low < u64::MAX {
                private.bounds.entry(i).or_default().push(Bound { slot, low, high: u64::MAX });
            }
        }
    }
    inputs
}
