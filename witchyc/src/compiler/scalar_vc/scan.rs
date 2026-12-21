//! Structural scans for loop effects and proof coverage.
use super::*;

pub(super) fn loop_effects(condition: &Expr, body: &[Stmt]) -> (BTreeSet<u32>, bool) {
    let mut assigned = BTreeSet::new();
    let mut breaks = false;
    let mut scan = Scan::Loop {
        assigned: &mut assigned,
        breaks: &mut breaks,
    };
    scan.statements(body, true);
    scan.expression(condition);
    (assigned, breaks)
}

/// The locals that evaluating these expressions may assign, lend to change, or move.
pub(super) fn assigned_by(expressions: &[Expr]) -> BTreeSet<u32> {
    let mut assigned = BTreeSet::new();
    let mut breaks = false;
    let mut scan = Scan::Loop { assigned: &mut assigned, breaks: &mut breaks };
    for e in expressions { scan.expression(e); }
    assigned
}

pub(super) struct Coverage {
    pub(super) arithmetic: bool,
    pub(super) indexes: bool,
    pub(super) slices: bool,
    pub(super) boxes: bool,
    pub(super) proved_sites: BTreeMap<CheckSite, bool>,
    has_slice_reads: bool,
}

pub(super) fn coverage(body: &[Stmt], covered: &BTreeSet<usize>) -> Coverage {
    let mut result = Coverage {
        arithmetic: true,
        indexes: true,
        slices: true,
        boxes: true,
        proved_sites: BTreeMap::new(),
        has_slice_reads: false,
    };
    Scan::Coverage {
        covered,
        result: &mut result,
    }
    .statements(body, false);
    result.slices &= result.has_slice_reads;
    result
}

enum Scan<'a> {
    Loop {
        assigned: &'a mut BTreeSet<u32>,
        breaks: &'a mut bool,
    },
    Coverage {
        covered: &'a BTreeSet<usize>,
        result: &'a mut Coverage,
    },
}

impl Scan<'_> {
    fn assign(&mut self, local: u32) {
        if let Self::Loop { assigned, .. } = self {
            assigned.insert(local);
        }
    }

    fn slice_site(&mut self, operand: &Expr, id: u32) {
        let node = operand as *const Expr as usize | SLICE_NODE;
        self.check_site(node, id);
    }

    // A nonzero divisor is independent of the definition-wide overflow
    // flag. All occurrences of the same operation must be covered.
    fn divisor(&mut self, node: usize, id: u32, op: Binary) {
        if let Self::Coverage { covered, result } = self
            && id != u32::MAX
        {
            let site = if matches!(op, Binary::Rem) { CheckSite::Remainder(id) } else { CheckSite::Quotient(id) };
            *result.proved_sites.entry(site).or_insert(true) &= covered.contains(&node);
        }
    }

    fn check_site(&mut self, node: usize, id: u32) {
        self.site(node);
        if let Self::Coverage { covered, result } = self {
            // Duplicated expressions need coverage in every context.
            let site = match node & 3 {
                SLICE_NODE => CheckSite::Slice(id),
                INDEX_NODE => CheckSite::Array(id),
                0 => CheckSite::Arithmetic(id),
                _ => unreachable!("mandatory box checks have no optional site"),
            };
            *result.proved_sites.entry(site).or_insert(true) &= covered.contains(&node);
        }
    }

    fn site(&mut self, node: usize) {
        let Self::Coverage { covered, result } = self else {
            return;
        };
        let complete = match node & 3 {
            BOX_NODE => &mut result.boxes,
            SLICE_NODE => {
                result.has_slice_reads = true;
                &mut result.slices
            }
            INDEX_NODE => &mut result.indexes,
            _ => &mut result.arithmetic,
        };
        if *complete {
            *complete = covered.contains(&node);
        }
    }

    fn statements(&mut self, statements: &[Stmt], own_loop: bool) {
        for statement in statements {
            match statement {
                Stmt::Set(id, e) => {
                    self.assign(*id);
                    self.expression(e);
                }
                Stmt::StorePlace(id, place, op, e) => {
                    if matches!(op, Some(Binary::Add | Binary::Sub | Binary::Mul))
                        && matches!(place.ty, Ty::Unsigned(_))
                    {
                        self.check_site(statement as *const Stmt as usize, *id);
                    }
                    if let Some(op @ (Binary::Div | Binary::Rem)) = op
                        && matches!(place.ty, Ty::Unsigned(_))
                    {
                        self.divisor(statement as *const Stmt as usize, *id, *op);
                    }
                    self.assign(place.root);
                    self.place(place);
                    self.expression(e);
                }
                Stmt::Eval(e) | Stmt::Return(e, _, _) => self.expression(e),
                Stmt::Replace(local, place, e) => {
                    self.assign(*local);
                    self.assign(place.root);
                    self.place(place);
                    self.expression(e);
                }
                Stmt::If(condition, yes, no) => {
                    self.expression(condition);
                    self.statements(yes, own_loop);
                    self.statements(no, own_loop);
                }
                Stmt::While(condition, body, _) => {
                    self.expression(condition);
                    self.statements(body, false);
                }
                Stmt::Match { value, arms } => {
                    self.expression(value);
                    for arm in arms {
                        if let Some(binding) = arm.binding {
                            self.assign(binding);
                        }
                        self.statements(&arm.body, own_loop);
                    }
                }
                Stmt::Break if own_loop => {
                    if let Self::Loop { breaks, .. } = self {
                        **breaks = true;
                    }
                }
                // A continue returns to the head. A nested break leaves its own loop.
                Stmt::Expire(_) | Stmt::Break | Stmt::Continue | Stmt::Trap(_) => {}
            }
        }
    }

    fn index(&mut self, value: &Expr, length: Extent, id: u32) {
        if !matches!(value.kind, Value::U64(k) if length.contains(k)) {
            self.check_site(value as *const Expr as usize | INDEX_NODE, id);
        }
    }

    fn place(&mut self, place: &Place) {
        for projection in &place.projections {
            if let Projection::Index { value, length, site } = projection {
                self.index(value, *length, *site);
                self.expression(value);
            }
        }
    }

    fn expression(&mut self, e: &Expr) {
        if matches!(e.kind, Value::BoxOp(op, _, _) if op.proved()) {
            self.site(e as *const Expr as usize | BOX_NODE);
        }
        if let Value::Bits(id, op @ (Bits::Shl | Bits::Shr), _) = &e.kind
            && *id != u32::MAX
            && let Ty::Unsigned(scalar) = e.ty
            && let Self::Coverage { covered, result } = self
        {
            let key = CheckSite::Shift(*id, *op == Bits::Shl, scalar.layout().bits);
            *result.proved_sites.entry(key).or_insert(true) &= covered.contains(&(e as *const Expr as usize));
        }
        if let Value::Binary(id, op @ (Binary::Div | Binary::Rem), _, _) = &e.kind
            && matches!(e.ty, Ty::Unsigned(_))
        {
            self.divisor(e as *const Expr as usize, *id, *op);
        }
        if let Value::Binary(id, Binary::Add | Binary::Sub | Binary::Mul, _, _) = &e.kind
            && matches!(e.ty, Ty::Unsigned(_))
        {
            self.check_site(e as *const Expr as usize, *id);
        }
        match &e.kind {
            Value::Frozen(_) | Value::StaticStr(_)
            | Value::Unit
            | Value::U64(_)
            | Value::Bool(_)
            | Value::EntryConsole
            | Value::EntryInput
            | Value::EntryAllocator
            | Value::EmptyAlloc { .. }
            | Value::TaskWord
            | Value::InTask
            | Value::EntryHost(..) | Value::HostArgument(_) => {}
            Value::ReadPlace(place) | Value::Move { place, .. } | Value::Address(place) => {
                self.place(place);
                if matches!(e.ty, Ty::Borrow { mutable: true, .. }) {
                    self.assign(place.root);
                }
            }
            Value::Extract { place, .. } => self.place(place),
            Value::Stored(place, inner) => {
                self.assign(place.root);
                self.place(place);
                self.expression(inner);
            }
            Value::TryAlloc {
                allocator,
                capacity,
                ..
            } => {
                self.expression(allocator);
                self.expression(capacity);
            }
            Value::Compile(_, inner) | Value::Discard(inner)
            | Value::ProofUtf8(inner) | Value::Widen(inner)
            | Value::Not(inner)
            | Value::Project(inner, _)
            | Value::Retag(inner, _)
            | Value::Repeat(inner, _) => self.expression(inner),
            Value::Storage {
                receiver,
                index,
                value,
                ..
            } => {
                self.expression(receiver);
                self.expression(index);
                if let Some(value) = value {
                    self.expression(value);
                }
            }
            Value::Aggregate(fields)
            | Value::Signed(_, fields)
            | Value::Float(_, fields)
            | Value::Bits(_, _, fields)
            | Value::BoxOp(_, _, fields) => {
                for field in fields {
                    self.expression(field);
                }
            }
            Value::Sum { payload, .. } => self.expression(payload),
            Value::Index(a, b, length, site) => {
                self.index(b, *length, *site);
                self.expression(a);
                self.expression(b);
            }
            Value::SliceReadLe64(a, b, id) | Value::SliceAt(a, b, crate::compiler::logical_body::Reach::Trap(id)) => {
                self.slice_site(b, *id);
                self.expression(a);
                self.expression(b);
            }
            Value::Binary(_, _, a, b) | Value::SliceAt(a, b, _) | Value::SliceCopy(a, b) => {
                self.expression(a);
                self.expression(b);
            }
            // A read with no test (a counted `for`) needs no goal to lose one.
            Value::SliceIndex(a, b, tested) => {
                if let Some(id) = tested {
                    self.slice_site(b, *id);
                }
                self.expression(a);
                self.expression(b);
            }
            Value::SliceOf(place, _) => {
                self.place(place);
                if matches!(e.ty, Ty::Borrow { mutable: true, .. }) {
                    self.assign(place.root);
                }
            }
            Value::SliceLen(inner) | Value::Deref(inner, _) | Value::Part(inner, _) | Value::SliceWhole(inner, _) => self.expression(inner),
            Value::SlicePart(a, b, c, Some(id)) | Value::SliceWithin(a, b, c, id) => {
                self.slice_site(b, *id);
                self.expression(a);
                self.expression(b);
                self.expression(c);
            }
            Value::SlicePart(a, b, c, None) => {
                self.expression(a);
                self.expression(b);
                self.expression(c);
            }
            Value::Call(call) => {
                for argument in &call.args {
                    self.expression(argument);
                }
            }
            Value::Print(place, value, _) => {
                self.place(place);
                self.expression(value);
            }
            Value::Read(place, _) => self.place(place),
            Value::Host(_, place, operands) => {
                if let Some(place) = place {
                    self.place(place);
                }
                for operand in operands {
                    self.expression(operand);
                }
            }
            Value::Exchange(left, right) => {
                for place in [left, right] {
                    self.assign(place.root);
                    self.place(place);
                }
            }
            Value::TaskSpawn {
                allocator,
                bytes,
                entry,
            } => {
                for value in [allocator, bytes, entry] {
                    self.expression(value);
                }
            }
            Value::TaskStep(value, word) => {
                self.expression(value);
                self.expression(word);
            }
            Value::TaskFinish(value) | Value::TaskStatus(value) | Value::Pause(value) | Value::ThreadJoin(value) => {
                self.expression(value)
            }
            Value::ThreadSpawn { target, entry } => {
                for arg in target.operands() { self.expression(arg); }
                self.expression(entry);
            }
            Value::Worker(_, args) | Value::Foreign(_, args) => {
                for arg in args { self.expression(arg); }
            }
        }
    }
}

#[test]
fn every_copy_of_a_site_needs_its_own_evidence() {
    let one = || Box::new(Expr { ty: Ty::U64, kind: Value::U64(1) });
    let add = |id| Stmt::Eval(Expr {
        ty: Ty::U64,
        kind: Value::Binary(id, Binary::Add, one(), one()),
    });
    let original = add(7);
    let body = [original.clone(), add(8), original];
    let nodes = body.each_ref().map(|stmt| {
        let Stmt::Eval(e) = stmt else { unreachable!() };
        e as *const Expr as usize
    });
    for mask in 0..8 {
        let covered = (0..3).filter(|i| mask & (1 << i) != 0).map(|i| nodes[i]).collect();
        let facts = coverage(&body, &covered);
        assert_eq!(facts.arithmetic, mask == 7);
        assert_eq!(facts.proved_sites[&CheckSite::Arithmetic(7)], mask & 5 == 5);
        assert_eq!(facts.proved_sites[&CheckSite::Arithmetic(8)], mask & 2 != 0);
        // Rebuilding the body preserves ordinals but invalidates the local scan.
        let rebuilt = coverage(&body.clone(), &covered);
        assert_eq!(rebuilt.proved_sites.len(), 2);
        assert!(rebuilt.proved_sites.values().all(|proved| !proved));
    }
}

#[test]
fn divisor_evidence_requires_all_copies_and_matches_the_operator() {
    let word = || Box::new(Expr { ty: Ty::U64, kind: Value::U64(1) });
    let operation = |id, op| Stmt::Eval(Expr {
        ty: Ty::U64,
        kind: Value::Binary(id, op, word(), word()),
    });
    let div = operation(7, Binary::Div);
    let body = [div.clone(), operation(7, Binary::Rem), div, operation(u32::MAX, Binary::Div)];
    let nodes = body.each_ref().map(|stmt| {
        let Stmt::Eval(e) = stmt else { unreachable!() };
        e as *const Expr as usize
    });
    for mask in 0..16 {
        let covered = (0..4).filter(|i| mask & (1 << i) != 0).map(|i| nodes[i]).collect();
        let facts = coverage(&body, &covered);
        assert!(facts.arithmetic);
        assert_eq!(facts.proved_sites.len(), 2);
        assert_eq!(facts.proved_sites[&CheckSite::Quotient(7)], mask & 5 == 5);
        assert_eq!(facts.proved_sites[&CheckSite::Remainder(7)], mask & 2 != 0);
        assert!(coverage(&body.clone(), &covered).proved_sites.values().all(|proved| !proved));
    }
}

#[test]
fn shift_evidence_matches_every_copy_direction_and_width() {
    let shift = |id, op, ty| {
        let word = || Expr { ty, kind: Value::U64(1) };
        Stmt::Eval(Expr { ty, kind: Value::Bits(id, op, vec![word(), word()]) })
    };
    let left = shift(7, Bits::Shl, Ty::U64);
    let byte = Ty::Unsigned(crate::compiler::scalar::Scalar::U8);
    let body = [
        left.clone(), left, shift(7, Bits::Shr, Ty::U64),
        shift(7, Bits::Shl, byte), shift(u32::MAX, Bits::Shl, byte),
    ];
    let nodes = body.each_ref().map(|stmt| {
        let Stmt::Eval(e) = stmt else { unreachable!() };
        e as *const Expr as usize
    });
    for mask in 0..32 {
        let covered = (0..5).filter(|i| mask & (1 << i) != 0).map(|i| nodes[i]).collect();
        let facts = coverage(&body, &covered);
        assert_eq!(facts.proved_sites.len(), 3);
        assert_eq!(facts.proved_sites[&CheckSite::Shift(7, true, 64)], mask & 3 == 3);
        assert_eq!(facts.proved_sites[&CheckSite::Shift(7, false, 64)], mask & 4 != 0);
        assert_eq!(facts.proved_sites[&CheckSite::Shift(7, true, 8)], mask & 8 != 0);
        assert!(coverage(&body.clone(), &covered).proved_sites.values().all(|v| !v));
    }
}
