//! A name given a `&mut` to one place, once (`let r = &mut x`): the body read as if each use of the
//! name were written with the place itself.
//!
//! While the name is in use nothing else reaches the place (the loans say so), and the name always
//! stands for the same one, so `*r = 5` is `x = 5` and `set(r, 5)` is `set(&mut x, 5)`. The walk
//! then follows both as it follows the place. It decides nothing about loans, and says nothing of a
//! name given a place by a branch, of a place behind an index, or of a reference kept in a record or
//! a sum: there a write may reach any of several places, and the walk forgets what was lent
//! (`Context::lend_under`).
use super::*;
use std::{borrow::Cow, sync::Arc};

/// `function`, with every such name replaced by its place; itself when it has none.
pub(super) fn resolved<'f>(types: &Types, function: &'f Function) -> Cow<'f, Function> {
    let names: Vec<u32> = function.locals.iter().skip(function.params.len())
        .filter(|local| matches!(local.ty, Ty::Borrow { mutable: true, pointee } if !matches!(pointee.ty(), Ty::Slice(_)))).map(|local| local.id).collect();
    if names.is_empty() { return Cow::Borrowed(function); }
    let mut out = Cow::Borrowed(function);
    // In the order they are made, so a name given a part of what another stands for finds that
    // other's place written already.
    for name in names {
        let Some(given) = given(&out.body, name) else { continue };
        let Some(base) = base(types, &out, given) else { continue };
        let root = base.root;
        let mut body = out.body.as_ref().clone();
        let mut rewriter = Rewriter { name, base, whole: given.clone(), ty: out.locals[name as usize].ty, left: false };
        rewriter.block(&mut body);
        if rewriter.left { continue; }
        let out = out.to_mut();
        out.body = Arc::new(body);
        // A place only the compiler named is called by the name the program gave the reference.
        if out.local_names.get(&root).is_some_and(|held| held.starts_with('?')) && let Some(written) = out.local_names.get(&name).cloned() {
            out.local_names.insert(root, written);
        }
    }
    out
}

/// What `name` is given, when one `let` gives it and nothing else does.
fn given(body: &[Stmt], name: u32) -> Option<&Expr> {
    fn walk<'b>(body: &'b [Stmt], name: u32, found: &mut Vec<Option<&'b Expr>>) {
        for statement in body {
            match statement {
                Stmt::Set(id, e) if *id == name => found.push(Some(e)),
                Stmt::Replace(id, ..) if *id == name => found.push(None),
                Stmt::If(_, yes, no) => { walk(yes, name, found); walk(no, name, found); }
                Stmt::While(_, body, _) => walk(body, name, found),
                Stmt::Match { arms, .. } => for arm in arms {
                    if arm.binding == Some(name) { found.push(None); }
                    walk(&arm.body, name, found);
                },
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(body, name, &mut found);
    match found.as_slice() { [only] => *only, _ => None }
}

/// The one place the reference `e` points at, for as long as the name given it is in use.
fn base(types: &Types, function: &Function, e: &Expr) -> Option<Place> {
    if !matches!(e.ty, Ty::Borrow { mutable: true, .. }) { return None; }
    let mut place = match &e.kind {
        Value::Address(place) => place.clone(),
        // `&mut *c.n` and `&mut c.p.x`, where the field of `c` is the `&mut` (`through_held`).
        Value::ReadPlace(held) if !held.projections.is_empty() => held.clone(),
        Value::Part(given, beyond) => match &given.kind {
            Value::ReadPlace(held) if !held.projections.is_empty() => {
                let mut place = held.clone();
                place.projections.extend(beyond.iter().map(|ordinal| Projection::Field { ordinal: *ordinal }));
                place
            }
            _ => return None,
        },
        _ => return None,
    };
    let Ty::Borrow { pointee, .. } = e.ty else { return None };
    place.ty = pointee.ty();
    place.mutable = true;
    // By fields alone: an index may be something else by the time the name is used.
    if !place.projections.iter().all(|step| matches!(step, Projection::Field { .. })) { return None; }
    let mut ty = function.locals.get(place.root as usize)?.ty;
    let mut through = false;
    if let Ty::Borrow { pointee, .. } = ty {
        if !place.pointer { return None; }
        (ty, through) = (pointee.ty(), true);
    }
    for step in &place.projections {
        if let Ty::Borrow { pointee, .. } = ty { (ty, through) = (pointee.ty(), true); }
        if types.changes_through_shared(ty) { return None; }
        let Projection::Field { ordinal } = step else { return None };
        ty = types.get(ty)?.fields.get(*ordinal as usize)?.ty;
    }
    // A reference on the way that is given another place leaves the name where it was.
    if through && reseated(&function.body, place.root, if (place.root as usize) < function.params.len() { 0 } else { 1 }) { return None; }
    Some(place)
}

/// Whether a reference `root` holds, or is, may be given another place: it is given a value more
/// than `once` times, or a part of it that holds a reference is assigned.
fn reseated(body: &[Stmt], root: u32, once: usize) -> bool {
    fn walk(body: &[Stmt], root: u32, sets: &mut usize, assigned: &mut bool) {
        for statement in body {
            match statement {
                Stmt::Set(id, _) if *id == root => *sets += 1,
                Stmt::StorePlace(id, place, _, e) if *id == root || place.root == root => *assigned |= !tracked(e.ty),
                Stmt::Replace(id, place, _) if *id == root || place.root == root => *assigned = true,
                Stmt::If(_, yes, no) => { walk(yes, root, sets, assigned); walk(no, root, sets, assigned); }
                Stmt::While(_, body, _) => walk(body, root, sets, assigned),
                Stmt::Match { arms, .. } => for arm in arms {
                    if arm.binding == Some(root) { *sets += 1; }
                    walk(&arm.body, root, sets, assigned);
                },
                _ => {}
            }
        }
    }
    let (mut sets, mut assigned) = (0, false);
    walk(body, root, &mut sets, &mut assigned);
    sets > once || assigned
}

struct Rewriter { name: u32, base: Place, whole: Expr, ty: Ty,
    /// A use this does not read as the place: the body stays as it was.
    left: bool }
impl Rewriter {
    fn place(&mut self, place: &mut Place) {
        for step in &mut place.projections { if let Projection::Index { value, .. } = step { self.expr(value); } }
        if place.root != self.name { return; }
        // The name's own slot, not what it points at.
        if !place.pointer { self.left = true; return; }
        let mut whole = self.base.clone();
        whole.projections.append(&mut place.projections);
        (whole.ty, whole.mutable) = (place.ty, place.mutable);
        *place = whole;
    }
    fn expr(&mut self, e: &mut Expr) {
        // The reference itself, given on or copied.
        if let Value::ReadPlace(place) | Value::Move { place, .. } = &e.kind && place.root == self.name && place.projections.is_empty() && e.ty == self.ty {
            *e = self.whole.clone();
            return;
        }
        // `&mut *r`: what the name was given, so that a name given this one is read the same way.
        if let Value::Address(place) = &e.kind && place.root == self.name && place.pointer && place.projections.is_empty() && e.ty == self.ty {
            *e = self.whole.clone();
            return;
        }
        use Value::*;
        match &mut e.kind {
            Frozen(_) | StaticStr(_) | Unit | U64(_) | Bool(_) | EntryConsole | EntryInput | EntryAllocator | EmptyAlloc { .. } | EntryHost(..) | HostArgument(_) | TaskWord | InTask => {}
            ReadPlace(p) | Address(p) | Move { place: p, .. } | Extract { place: p, .. } | SliceOf(p, _) | Read(p, _) => self.place(p),
            Exchange(a, b) => { self.place(a); self.place(b); }
            Stored(p, v) | Print(p, v, _) => { self.place(p); self.expr(v); }
            Host(_, p, args) => { if let Some(p) = p { self.place(p); } self.all(args); }
            Call(call) => self.all(&mut call.args),
            Aggregate(args) | Signed(_, args) | Float(_, args) | Bits(_, _, args) | BoxOp(_, _, args) | Worker(_, args) | Foreign(_, args) => self.all(args),
            Storage { receiver, index, value, .. } => { self.expr(receiver); self.expr(index); if let Some(v) = value { self.expr(v); } }
            TryAlloc { allocator: a, capacity: b, .. } | Binary(_, _, a, b) | Index(a, b, ..) | SliceAt(a, b, _) | SliceIndex(a, b, _) | SliceReadLe64(a, b, _) | SliceCopy(a, b) | TaskStep(a, b) => { self.expr(a); self.expr(b); }
            SlicePart(a, b, c, _) | SliceWithin(a, b, c, _) => { self.expr(a); self.expr(b); self.expr(c); }
            Compile(_, v) | Discard(v) | Sum { payload: v, .. } | Repeat(v, _) | Retag(v, _) | Project(v, _) | Deref(v, _) | Part(v, _) | SliceWhole(v, _) | SliceLen(v) | Widen(v) | ProofUtf8(v)
            | Not(v) | TaskStatus(v) | TaskFinish(v) | ThreadJoin(v) | Pause(v) => self.expr(v),
            // Work that runs later holds no `&mut` of this function's.
            TaskSpawn { .. } | ThreadSpawn { .. } => self.left = true,
        }
    }
    fn all(&mut self, args: &mut [Expr]) { for arg in args { self.expr(arg); } }
    fn math(&mut self, m: &Math) -> Math {
        match m {
            Math::Binding(id) if *id == self.name => self.field(&[], self.base.ty, false),
            Math::Field { root, path, ty, before } if *root == self.name => self.field(path, *ty, *before),
            Math::Observe { root, .. } if *root == self.name => { self.left = true; m.clone() }
            _ => m.clone(),
        }
    }
    fn field(&self, path: &[u32], ty: Ty, before: bool) -> Math {
        let path = join(&prefix(&self.base), path);
        if path.is_empty() && !self.base.pointer { Math::Binding(self.base.root) } else { Math::Field { root: self.base.root, path, ty, before } }
    }
    fn block(&mut self, body: &mut [Stmt]) {
        for statement in body {
            match statement {
                Stmt::Set(id, _) if *id == self.name => *statement = Stmt::Eval(Expr { ty: Ty::Unit, kind: Value::Unit }),
                Stmt::Set(_, e) | Stmt::Eval(e) | Stmt::Return(e, ..) => self.expr(e),
                Stmt::StorePlace(id, place, _, e) | Stmt::Replace(id, place, e) => {
                    self.place(place);
                    if *id == self.name { *id = self.base.root; }
                    self.expr(e);
                }
                Stmt::If(e, yes, no) => { self.expr(e); self.block(yes); self.block(no); }
                Stmt::While(e, body, invariants) => {
                    self.expr(e);
                    if !invariants.memory.is_empty() || !invariants.record.is_empty() { self.left = true; }
                    for clause in &mut invariants.scalar {
                        match clause.rewrite(&mut |m| Ok(self.math(m))) { Ok(read) => *clause = read, Err(_) => self.left = true }
                    }
                    self.block(body);
                }
                Stmt::Match { value, arms } => { self.expr(value); for arm in arms { self.block(&mut arm.body); } }
                Stmt::Trap(_) | Stmt::Expire(_) | Stmt::Break | Stmt::Continue => {}
            }
        }
    }
}
