//! Value bounds for private, runtime-built tables. A root represents
//! every instance created at a particular allocation or array initializer.
//! Its upper bound includes every write on every path, including subsequent
//! loop iterations. Losing track of a writable alias invalidates the root
//! for the whole analysis. No fact licenses an access to the source table.
pub(in crate::compiler::native) mod shared;
use super::{CheckSite, Layout, Logical as V, LogicalFunction as Function, Place, Projection, Stmt, Ty};
use crate::compiler::{
    instances::Plan,
    logical_body::{Binary, Bits, Expr, InstanceCall, Reach, StorageOp},
    operations::BoxOp,
    semantic_types::Kind,
};

// Preserve the projection of an allocation through its owning record,
// a returned reference, or the first arm of a fallible construction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Array,
    Buffer,
    Owner(u32),
    Record,
    Slice,
    Cell,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Fact {
    #[default]
    Unknown,
    Upper(u64),
    Exact(u64),
    Descriptor(usize),
    Read(usize),
    Object(usize, View),
    First(usize, View),
    Both(usize, View),
    Other,
}
use Fact::*;
use View::*;

impl Fact {
    // Most consumers only need an upper bound. A loop counter bounded
    // by n cannot supply a constant field in an exported descriptor.
    fn bounded(self) -> Self {
        if let Exact(n) = self { Upper(n) } else { self }
    }
}

struct Scan<'a> {
    plan: &'a Plan,
    layout: &'a Layout<'a>,
    left: usize,
    nesting: usize,
    roots: Vec<Option<u64>>,
    classes: [u16; 16],
    // A record can carry several independently initialized owners.
    members: Vec<(usize, u32, usize, u32)>,
    // Store the use until all writes have been examined. A duplicated
    // check site cannot provide a unique identity for lowering.
    sites: Vec<(CheckSite, Option<usize>, Option<usize>)>,
    descriptors: Option<shared::Descriptors>,
}

struct Frame<'a> {
    function: &'a Function,
    locals: Vec<Option<Fact>>,
    returns: Option<Fact>,
    depth: u8,
}

impl Frame<'_> {
    fn bind(&mut self, id: u32, value: Fact) -> Option<()> {
        let local = self.function.locals.get(id as usize)?;
        let slot = self.locals.get_mut(id as usize)?;
        if slot.is_some() {
            return None;
        }
        // Scalar copies used in a store or as an index must be stable.
        *slot = Some(match value {
            Upper(_) | Exact(_) | Read(_) if !matches!(local.ty, Ty::Unsigned(_)) => Unknown,
            Upper(_) | Exact(_) | Read(_) | Other if local.mutable || self.function.addressed.contains(&id) => Unknown,
            _ => value,
        });
        Some(())
    }
}

fn loop_copy(frame: &Frame, test: &Expr, body: &[Stmt]) -> Option<(u32, u64)> {
    let V::Binary(_, Binary::Lt, left, right) = &test.kind else { return None };
    let Stmt::Set(slot, value) = body.first()? else { return None };
    let root = |x: &Expr| match &x.kind {
        V::ReadPlace(p) if !p.pointer && p.projections.is_empty() && matches!(x.ty, Ty::Unsigned(_)) => {
            Some(p.root)
        }
        _ => None,
    };
    if root(left)? != root(value)? {
        return None;
    }
    let limit = match right.kind {
        V::U64(n) => n,
        _ => match frame.locals.get(root(right)? as usize)? {
            Some(Upper(n) | Exact(n)) => *n,
            _ => return None,
        },
    };
    Some((*slot, limit.checked_sub(1)?))
}

impl<'a> Scan<'a> {
    fn new(plan: &'a Plan, layout: &'a Layout<'a>, left: usize) -> Self {
        Self {
            plan, layout, left, nesting: 0, roots: vec![], classes: [0; 16], sites: vec![],
            members: vec![], descriptors: None,
        }
    }

    fn spend(&mut self, amount: usize) -> Option<()> {
        if amount > self.left {
            self.left = 0;
            return None;
        }
        self.left -= amount;
        Some(())
    }

    fn fresh(&mut self, initial: Option<u64>, view: View) -> Option<Fact> {
        if self.roots.len() == 16 {
            return None;
        }
        let id = self.roots.len();
        self.roots.push(initial);
        self.classes[id] = 1 << id;
        Some(Object(id, view))
    }

    fn forget(&mut self, fact: Fact) {
        if let Descriptor(id) = fact && let Some(words) = &mut self.descriptors {
            words.invalidate(id);
        }
        if let Object(id, view) | First(id, view) | Both(id, view) = fact {
            self.roots[id] = Some(u64::MAX);
            if view == Record {
                for &(parent, _, child, _) in &self.members {
                    if parent == id {
                        self.roots[child] = Some(u64::MAX);
                    }
                }
            }
        }
    }

    // Prefix transfers and owner swaps join possible sources of any
    // initialized cell. Later writes or escapes apply to the whole class,
    // including on a different iteration or the allocation-failure path.
    fn unite(&mut self, a: usize, b: usize) {
        let merged = self.classes[a] | self.classes[b];
        for set in &mut self.classes {
            if *set & merged != 0 {
                *set = merged;
            }
        }
    }

    fn high(&self, id: usize) -> Option<u64> {
        self.roots
            .iter()
            .enumerate()
            .filter_map(|(i, &bound)| if self.classes[id] & (1 << i) != 0 { bound } else { None })
            .max()
    }

    fn write(&mut self, id: usize, value: Fact) {
        let high = if let Upper(n) = value.bounded() { n } else { u64::MAX };
        self.roots[id] = Some(high.max(self.roots[id].unwrap_or(0)));
    }

    fn index(&mut self, frame: &mut Frame, e: &Expr, site: CheckSite, source: Fact) -> Option<()> {
        let value = self.expr(frame, e)?;
        if frame.depth == 0 && !matches!(site, CheckSite::Array(u32::MAX) | CheckSite::Slice(u32::MAX)) {
            if self.sites.len() == 64 {
                return None;
            }
            let element = match source {
                Object(id, Array | Slice) => Some(id),
                _ => None,
            };
            self.sites.push((site, if let Read(id) = value { Some(id) } else { None }, element));
        }
        Some(())
    }

    fn place(&mut self, frame: &mut Frame, p: &Place) -> Option<Fact> {
        let mut fact = frame.locals.get(p.root as usize)?.unwrap_or_default();
        for step in &p.projections {
            self.spend(1)?;
            if let Projection::Index { value, site, .. } = step {
                self.index(frame, value, CheckSite::Array(*site), fact)?;
            }
            fact = match (fact, step) {
                (Object(id, Record), Projection::Field { ordinal }) => self
                    .members
                    .iter()
                    .find_map(|&(parent, member, child, pointer)| {
                        (parent == id && member == *ordinal).then_some(Object(child, Owner(pointer)))
                    })
                    .unwrap_or_default(),
                (Object(id, Owner(field)), Projection::Field { ordinal }) if field == *ordinal => {
                    Object(id, Buffer)
                }
                (Object(id, Owner(_)), Projection::Field { .. }) if self.descriptors.is_some() => Descriptor(id),
                (Object(id, Array), Projection::Index { .. }) => Object(id, Cell),
                _ => Unknown,
            };
        }
        Some(fact)
    }

    fn block(&mut self, frame: &mut Frame, body: &[Stmt]) -> Option<()> {
        if self.nesting >= 80 {
            return None;
        }
        self.nesting += 1;
        for stmt in body {
            self.spend(1)?;
            match stmt {
                Stmt::Set(id, e) => {
                    let fact = self.expr(frame, e)?;
                    frame.bind(*id, fact)?;
                }
                Stmt::StorePlace(_, p, op, e) => {
                    let target = self.place(frame, p)?;
                    let value = self.expr(frame, e)?;
                    if let Object(id, Cell) = target
                        && (p.pointer || !p.projections.is_empty())
                        && op.is_none()
                        && matches!(p.ty, Ty::Unsigned(_))
                    {
                        self.write(id, value);
                    } else {
                        self.forget(target);
                        self.forget(value);
                        if matches!(target, Upper(_) | Exact(_) | Read(_)) {
                            return None;
                        }
                    }
                }
                Stmt::Eval(e) => {
                    self.expr(frame, e)?;
                }
                Stmt::Return(e, ..) => {
                    let value = self.expr(frame, e)?;
                    frame.returns = Some(match (frame.returns, value) {
                        (None, _) => value,
                        (Some(a), b) if a == b => a,
                        (Some(a @ First(..)), Other) | (Some(Other), a @ First(..)) => a,
                        (Some(Both(a, x)), Both(b, y)) if x == y && x != Record => {
                            self.forget(Descriptor(a));
                            self.forget(Descriptor(b));
                            self.unite(a, b);
                            Both(a, x)
                        }
                        (Some(a), b) => {
                            self.forget(a);
                            self.forget(b);
                            Unknown
                        }
                    });
                }
                Stmt::If(e, a, b) => {
                    self.expr(frame, e)?;
                    self.block(frame, a)?;
                    self.block(frame, b)?;
                }
                Stmt::While(e, body, _) => {
                    self.expr(frame, e)?;
                    // At the first operation on the taken edge a direct
                    // copy of the tested counter is below the unchanged
                    // endpoint. The counter itself need not be invariant.
                    if let Some((slot, high)) = loop_copy(frame, e, body) {
                        self.spend(2)?;
                        frame.bind(slot, Upper(high))?;
                        self.block(frame, &body[1..])?;
                    } else {
                        self.block(frame, body)?;
                    }
                }
                Stmt::Match { value, arms } => {
                    let source = self.expr(frame, value)?;
                    // Never silently drop a tracked reference at a tag
                    // boundary. Only the sum facts describe its payload.
                    if matches!(source, Object(..)) {
                        return None;
                    }
                    self.spend(arms.len())?;
                    for (arm, path) in arms.iter().enumerate() {
                        if let Some(slot) = path.binding {
                            let fact = match (source, arm) {
                                (First(id, view), 0) | (Both(id, view), _) => Object(id, view),
                                _ => Unknown,
                            };
                            frame.bind(slot, fact)?;
                        }
                        self.block(frame, &path.body)?;
                    }
                }
                Stmt::Break | Stmt::Continue | Stmt::Expire(_) | Stmt::Trap(_) => {}
                Stmt::Replace(..) => return None,
            }
        }
        self.nesting -= 1;
        Some(())
    }

    fn function(&mut self, f: &Function, args: &[Fact], depth: u8) -> Option<Fact> {
        if f.suspends || f.locals.len() > 192 || depth > 6 {
            return None;
        }
        self.spend(f.locals.len())?;
        let mut frame = Frame { function: f, locals: vec![None; f.locals.len()], returns: None, depth };
        for id in 0..f.params.len() {
            frame.bind(id as u32, args.get(id).copied().unwrap_or_default())?;
        }
        self.block(&mut frame, &f.body)?;
        Some(frame.returns.unwrap_or_default())
    }

    fn row(&self, ty: Ty) -> bool {
        self.layout.types.get(ty).is_some_and(|a| matches!(a.kind, Kind::Array(Ty::Unsigned(_), _)))
    }

    fn element(&self, ty: Ty) -> View {
        let element = if let Ty::Borrow { pointee, .. } = ty { pointee.ty() } else { ty };
        if self.row(element) { Array } else { Cell }
    }

    fn allocation(&self, ty: Ty) -> bool {
        match ty {
            Ty::Allocation(i) => {
                self.layout.types.element_layouts().get(i as usize).is_some_and(|el| {
                    el.direct && (matches!(el.element, Ty::Unsigned(_)) || self.row(el.element))
                })
            }
            _ => false,
        }
    }

    fn owner(&self, ty: Ty) -> bool {
        self.allocation(ty)
            || matches!(ty, Ty::Aggregate(_))
                && self.layout.aggregate(ty).is_ok_and(|a| {
                    matches!(a.kind, Kind::Record(_))
                        && a.fields.len() <= 64
                        && a.fields.iter().any(|field| self.allocation(field.ty))
                })
    }

    // Inspect a direct specialized helper with the actual table identities
    // and upper bounds at this call. No assumption about a method name,
    // package, inferred purity or the success of physical inlining.
    fn call(&mut self, frame: &mut Frame, call: &InstanceCall) -> Option<Fact> {
        if call.args.len() > 12 {
            return None;
        }
        let mut inputs = [Unknown; 12];
        let args = &mut inputs[..call.args.len()];
        for (arg, slot) in call.args.iter().zip(args.iter_mut()) {
            *slot = self.expr(frame, arg)?;
        }
        let result =
            self.layout.types.sum(call.result).and_then(|sum| sum.arms.first()).copied().unwrap_or(call.result);
        if !args.iter().any(|v| matches!(v, Object(..) | First(..) | Both(..))) && !self.owner(result) {
            return Some(Unknown);
        }
        let target = &self.plan.instances.get(call.instance? as usize)?.function;
        if args.len() != target.params.len() {
            return None;
        }
        self.function(target, args, frame.depth + 1)
    }

    fn expr(&mut self, frame: &mut Frame, e: &Expr) -> Option<Fact> {
        if self.nesting >= 80 {
            return None;
        }
        self.nesting += 1;
        let result = self.evaluate(frame, e);
        self.nesting -= 1;
        result
    }

    fn evaluate(&mut self, frame: &mut Frame, e: &Expr) -> Option<Fact> {
        self.spend(1)?;
        let fact = match &e.kind {
            V::U64(n) if matches!(e.ty, Ty::Unsigned(_)) => {
                if self.descriptors.is_some() { Exact(*n) } else { Upper(*n) }
            }
            V::ReadPlace(p) | V::Move { place: p, .. } | V::Extract { place: p, .. } => {
                let place = self.place(frame, p)?;
                match place {
                    Object(id, Cell) if matches!(e.ty, Ty::Unsigned(_)) => Read(id),
                    Descriptor(_) => Unknown,
                    _ => place,
                }
            }
            V::Address(p) => {
                let place = self.place(frame, p)?;
                if let Descriptor(_) = place {
                    self.forget(place);
                    Unknown
                } else {
                    place
                }
            }
            V::SliceOf(p, _) => match self.place(frame, p)? {
                Object(id, Array) => Object(id, Slice),
                _ => Unknown,
            },
            V::SliceIndex(xs, i, _) | V::SliceAt(xs, i, _) => {
                let source = self.expr(frame, xs)?;
                if let V::SliceIndex(_, _, Some(site)) | V::SliceAt(_, _, Reach::Trap(site)) = e.kind {
                    self.index(frame, i, CheckSite::Slice(site), source)?;
                } else {
                    self.expr(frame, i)?;
                }
                match source {
                    Object(id, Slice) if matches!(e.ty, Ty::Unsigned(_)) => Read(id),
                    Object(id, Slice) if matches!(e.kind, V::SliceAt(_, _, Reach::Result)) => {
                        First(id, self.element(self.layout.types.result_sum(e.ty)?.arms[0]))
                    }
                    Object(id, Slice) => Object(id, self.element(e.ty)),
                    _ => Unknown,
                }
            }
            V::Index(a, i, _, site) => {
                let source = self.expr(frame, a)?;
                self.index(frame, i, CheckSite::Array(*site), source)?;
                if let Object(id, Array) = source { Read(id) } else { Unknown }
            }
            V::Widen(x) => self.expr(frame, x)?,
            V::Binary(_, op, a, b) => {
                let lhs = self.expr(frame, a)?;
                let rhs = self.expr(frame, b)?;
                match (op, lhs.bounded(), rhs.bounded()) {
                    (Binary::Div, Upper(a), _)
                        if let V::U64(b) = b.kind
                            && b != 0 =>
                    {
                        Upper(a / b)
                    }
                    (Binary::Rem, Upper(a), Upper(b)) if b > 0 => Upper(a.min(b - 1)),
                    (Binary::Rem, _, Upper(n)) if n > 0 => Upper(n - 1),
                    (Binary::Add, Upper(a), Upper(b)) => a.checked_add(b).map_or(Unknown, Upper),
                    (Binary::Mul, Upper(a), Upper(b)) => a.checked_mul(b).map_or(Unknown, Upper),
                    _ => Unknown,
                }
            }
            V::Bits(_, op, args) => {
                let mut limit = u64::MAX;
                for arg in args {
                    if let Upper(n) = self.expr(frame, arg)?.bounded() {
                        limit = limit.min(n);
                    }
                }
                if *op == Bits::And { Upper(limit) } else { Unknown }
            }
            V::Repeat(element, _) => {
                let fact = self.expr(frame, element)?;
                if let Upper(n) = fact.bounded()
                    && matches!(element.ty, Ty::Unsigned(_))
                {
                    self.fresh(Some(n), Array)?
                } else {
                    self.forget(fact);
                    Unknown
                }
            }
            V::Aggregate(fields) => {
                let kind = &self.layout.aggregate(e.ty).ok()?.kind;
                let array = matches!(kind, Kind::Array(Ty::Unsigned(_), _));
                let mut high = 0;
                let mut owner = Unknown;
                let mut words = Vec::new();
                for (ordinal, field) in fields.iter().enumerate() {
                    let fact = self.expr(frame, field)?;
                    if let Exact(n) = fact && !array && ordinal < 16
                        && matches!(field.ty, Ty::Unsigned(s) if s.layout().size == 8)
                    {
                        words.push((ordinal as u32, n));
                    }
                    match fact.bounded() {
                        Upper(n) => high = high.max(n),
                        Object(id, Buffer) if matches!(kind, Kind::Record(_)) && owner == Unknown => {
                            owner = Object(id, Owner(ordinal as u32))
                        }
                        Object(child, Owner(pointer))
                            if matches!(kind, Kind::Record(_))
                                && matches!(owner, Unknown | Object(_, Record)) =>
                        {
                            if owner == Unknown {
                                owner = self.fresh(None, Record)?;
                            }
                            let Object(parent, Record) = owner else { return None };
                            if self.members.len() == 16 {
                                return None;
                            }
                            self.members.push((parent, ordinal as u32, child, pointer));
                        }
                        other => {
                            self.forget(other);
                            high = u64::MAX;
                        }
                    }
                }
                if let Object(id, Owner(_)) = owner && let Some(d) = &mut self.descriptors {
                    d.record(id, words);
                }
                if array && high < u64::MAX { self.fresh(Some(high), Array)? } else { owner }
            }
            V::Sum { arm, payload } => {
                let value = self.expr(frame, payload)?;
                match (arm, value) {
                    (_, Object(id, view))
                        if self.layout.types.result_sum(e.ty).is_some_and(|r| r.arms[0] == r.arms[1]) =>
                    {
                        Both(id, view)
                    }
                    (0, Object(id, view)) => First(id, view),
                    (0, _) => {
                        self.forget(value);
                        Unknown
                    }
                    _ => {
                        self.forget(value);
                        Other
                    }
                }
            }
            V::TryAlloc { allocator, capacity, .. } => {
                self.expr(frame, allocator)?;
                self.expr(frame, capacity)?;
                if self.allocation(self.layout.types.result_sum(e.ty)?.arms[0]) {
                    let Object(id, view) = self.fresh(None, Buffer)? else { return None };
                    First(id, view)
                } else {
                    Unknown
                }
            }
            V::EmptyAlloc { .. } if self.allocation(e.ty) => self.fresh(None, Buffer)?,
            V::Exchange(a, b) => {
                let left = self.place(frame, a)?;
                let right = self.place(frame, b)?;
                match (left, right) {
                    (Object(i, v), Object(j, w)) if v == w && v != Record && a.ty == b.ty => {
                        self.forget(Descriptor(i));
                        self.forget(Descriptor(j));
                        self.unite(i, j);
                    }
                    (Descriptor(i), Descriptor(j)) => {
                        self.forget(Descriptor(i));
                        self.forget(Descriptor(j));
                    }
                    (Unknown, Unknown) => {}
                    _ => return None,
                }
                Unknown
            }
            V::BoxOp(BoxOp::TryGrow, _, args) => {
                // Only the initialized prefix survives. Failure returns the
                // original allocation. No bound on capacity follows.
                let [grant, data, old, len, requested] = args.as_slice() else { return None };
                self.expr(frame, grant)?;
                let owner = self.expr(frame, data)?;
                for arg in [old, len, requested] {
                    self.expr(frame, arg)?;
                }
                if let Object(id, Buffer) = owner {
                    self.forget(Descriptor(id));
                    Both(id, Buffer)
                } else { Unknown }
            }
            V::Storage { op, receiver, index, value, .. } => {
                let buffer = self.expr(frame, receiver)?;
                self.expr(frame, index)?;
                let data = match value {
                    Some(v) => self.expr(frame, v)?,
                    None => Unknown,
                };
                let Object(id, Buffer) = buffer else {
                    self.forget(data);
                    return Some(Unknown);
                };
                use StorageOp::*;
                match op {
                    GetUnchecked | TakeUnchecked if self.row(e.ty) => Object(id, Array),
                    GetUnchecked | TakeUnchecked => Read(id),
                    RefUnchecked | MutUnchecked => Object(id, self.element(e.ty)),
                    SliceUnchecked => Object(id, Slice),
                    InitUnchecked | FillUnchecked | ReplaceUnchecked => {
                        // Keep the union of all initialized values of a
                        // fixed row, including writes through row loans.
                        if let Object(row, Array) = data {
                            self.unite(id, row);
                        } else {
                            self.write(id, data);
                        }
                        if !matches!(op, ReplaceUnchecked) {
                            Unknown
                        } else if self.row(e.ty) {
                            Object(id, Array)
                        } else {
                            Read(id)
                        }
                    }
                    MovePrefixUnchecked => {
                        let Object(target, Buffer) = data else { return None };
                        self.unite(id, target);
                        Unknown
                    }
                    TakePrefixUnchecked | DiscardRangeUnchecked | ReleaseAllocation => Unknown,
                    _ => return None,
                }
            }
            V::Call(call) => self.call(frame, call)?,
            V::Print(place, x, _) => {
                self.place(frame, place)?;
                self.expr(frame, x)?;
                Unknown
            }
            V::SliceLen(x) | V::Not(x) | V::Discard(x) => {
                self.expr(frame, x)?;
                Unknown
            }
            V::Unit | V::Bool(_) | V::StaticStr(_) | V::EntryAllocator | V::EntryConsole => Unknown,
            _ => return None,
        };
        Some(fact)
    }
}

#[derive(Default)]
pub(in crate::compiler::native) struct Bounds {
    indices: Vec<(CheckSite, u64)>,
    elements: Vec<(CheckSite, u64)>,
    pub(super) fields: Vec<(usize, u32, u64, u64)>,
}

impl Bounds {
    pub(super) fn covers(&self, site: u32, length: u32) -> bool {
        self.limit(CheckSite::Array(site)).is_some_and(|high| high < u64::from(length))
    }

    pub(super) fn limit(&self, site: CheckSite) -> Option<u64> {
        self.indices.iter().find_map(|&(key, n)| (key == site).then_some(n))
    }

    pub(super) fn element(&self, site: CheckSite) -> Option<u64> {
        self.elements.iter().find_map(|&(key, n)| (key == site).then_some(n))
    }

    pub(in crate::compiler::native) fn count(&self) -> usize {
        self.indices.len()
    }

    pub(in crate::compiler::native) fn linked(&self) -> (usize, usize) {
        (self.elements.len(), self.fields.len())
    }
}

pub(in crate::compiler::native) fn analyze(
    f: &Function,
    plan: &Plan,
    layout: &Layout<'_>,
    budget: &mut usize,
    inputs: &[shared::Argument],
) -> Bounds {
    if *budget == 0 || f.checks == 0 || f.locals.len() > 192 || f.suspends {
        return Bounds::default();
    }
    let allowance = (*budget).min(2048);
    let mut scan = Scan::new(plan, layout, allowance);
    if !f.locals.iter().any(|local| {
        let ty = match local.ty {
            Ty::Borrow { pointee, .. } => pointee.ty(),
            ty => ty,
        };
        matches!(ty, Ty::Slice(_)) || layout.types.get(ty).is_some_and(|a| matches!(a.kind, Kind::Array(..)))
    }) {
        return Bounds::default();
    }
    if inputs.is_empty()
        && !f.locals.iter().skip(f.params.len()).any(|local| {
            let ty = local.ty;
            scan.owner(ty)
                || matches!(ty, Ty::Aggregate(_))
                    && layout.aggregate(ty).is_ok_and(|a| matches!(a.kind, Kind::Array(Ty::Unsigned(_), _)))
        })
    {
        return Bounds::default();
    }
    let result = scan.seed(f, inputs);
    *budget -= allowance - scan.left;
    if result.is_none() {
        return Bounds::default();
    }
    let mut safe = Bounds::default();
    for input in inputs {
        input.fields(f, layout, &mut safe.fields);
    }
    scan.sites.sort_unstable();
    for group in scan.sites.chunk_by(|a, b| a.0 == b.0) {
        let &[(site, index, source)] = group else { continue };
        let high = |id| scan.high(id).filter(|&n| n != u64::MAX);
        if let Some(n) = index.and_then(high) {
            safe.indices.push((site, n));
        }
        if !safe.fields.is_empty() && let Some(n) = source.and_then(high) {
            safe.elements.push((site, n));
        }
    }
    safe
}
