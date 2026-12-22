//! Shared traversal of specialized executable bodies. A spawn captures its
//! entry arguments immediately but schedules the entry call for later.
use super::{
    logical_body::{Expr, InstanceCall, Stmt, Value},
    logical_place::{Place, Projection},
};
pub(super) trait Visit {
    fn root(&mut self, _: &Place) {}
    fn allocator(&mut self, e: &Expr) {
        self.expr(e);
    }
    fn aggregate_fields(&mut self, fields: &[Expr]) {
        for field in fields {
            self.expr(field);
        }
    }
    fn operation(&mut self, _: &Expr) {}
    fn pinned_call(&mut self, e: &Expr) {
        self.expr(e);
    }
    fn statement(&mut self, _: &Stmt) {}
    fn call(&mut self, c: &InstanceCall, task: bool);
    fn place(&mut self, p: &Place) {
        self.root(p);
        for proj in &p.projections {
            if let Projection::Index { value, .. } = proj {
                self.expr(value);
            }
        }
    }
    fn expr(&mut self, e: &Expr) {
        self.operation(e);
        use Value::*;
        match &e.kind {
            Call(c) => {
                self.call(c, false);
            }
            TaskSpawn {
                allocator,
                bytes,
                entry,
            } => {
                self.allocator(allocator);
                self.expr(bytes);
                if let Call(c) = &entry.kind {
                    self.call(c, true);
                } else {
                    self.expr(entry);
                }
            }
            // A thread's work, like a task's, takes its argument now and runs later.
            ThreadSpawn { target, entry } => {
                match target {
                    super::logical_body::WorkerTarget::Dedicated(allocator) => self.allocator(allocator),
                    super::logical_body::WorkerTarget::Pool(args) => {
                        for arg in args.iter() { self.expr(arg); }
                    }
                }
                if let Call(c) = &entry.kind {
                    self.call(c, true);
                } else {
                    self.expr(entry);
                }
            }
            Worker(super::logical_body::WorkerOp::WasmPark | super::logical_body::WorkerOp::Coordinated, args) => {
                self.pinned_call(&args[0]);
            }
            Worker(super::logical_body::WorkerOp::Open | super::logical_body::WorkerOp::GateNew, args) => {
                self.allocator(&args[0]);
                for arg in &args[1..] { self.expr(arg); }
            }
            Worker(_, args) | Foreign(_, args) => {
                for arg in args {
                    self.expr(arg);
                }
            }
            ReadPlace(p)
            | Address(p)
            | Move { place: p, .. }
            | Extract { place: p, .. }
            | SliceOf(p, _)
            | Read(p, _) => self.place(p),
            Exchange(a, b) => {
                self.place(a);
                self.place(b);
            }
            Stored(p, v) | Print(p, v, _) => {
                self.place(p);
                self.expr(v);
            }
            Host(_, p, args) => {
                if let Some(p) = p {
                    self.place(p);
                }
                for a in args {
                    self.expr(a);
                }
            }
            BoxOp(
                super::operations::BoxOp::FreshPosition
                | super::operations::BoxOp::TryGrow
                | super::operations::BoxOp::AllocateOwned
                | super::operations::BoxOp::AllocateWith,
                _,
                args,
            ) => {
                self.allocator(&args[0]);
                for a in &args[1..] {
                    self.expr(a);
                }
            }
            Aggregate(args) => self.aggregate_fields(args),
            Signed(_, args)
            | Float(_, args)
            | Bits(_, _, args)
            | BoxOp(_, _, args) => {
                for a in args {
                    self.expr(a);
                }
            }
            Storage {
                receiver,
                index,
                value,
                ..
            } => {
                self.expr(receiver);
                self.expr(index);
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            SlicePart(a, b, c, _) | SliceWithin(a, b, c, _) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Binary(_, _, a, b)
            | Index(a, b, ..)
            | SliceAt(a, b, _)
            | SliceIndex(a, b, _)
            | SliceReadLe64(a, b, _)
            | SliceCopy(a, b)
            | TaskStep(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            TryAlloc {
                allocator: a,
                capacity: b,
                ..
            } => {
                self.allocator(a);
                self.expr(b);
            }
            Compile(_, v) | Discard(v)
            | Sum { payload: v, .. }
            | Repeat(v, _)
            | Retag(v, _)
            | Project(v, _)
            | Deref(v, _)
            | Part(v, _)
            | SliceWhole(v, _)
            | SliceLen(v)
            | Widen(v)
            | ProofUtf8(v)
            | Not(v)
            | TaskStatus(v)
            | TaskFinish(v)
            | ThreadJoin(v)
            | Pause(v) => self.expr(v),
            Frozen(_) | StaticStr(_)
            | Unit
            | U64(_)
            | Bool(_)
            | EntryConsole
            | EntryInput
            | EntryAllocator
            | EmptyAlloc { .. }
            | EntryHost(..)
            | HostArgument(_)
            | TaskWord
            | InTask => {}
        }
    }
    fn block(&mut self, body: &[Stmt]) {
        for s in body {
            self.statement(s);
            match s {
                Stmt::Set(_, v) | Stmt::Eval(v) | Stmt::Return(v, ..) => self.expr(v),
                Stmt::StorePlace(_, p, _, v) | Stmt::Replace(_, p, v) => {
                    self.place(p);
                    self.expr(v);
                }
                Stmt::If(v, a, b) => {
                    self.expr(v);
                    self.block(a);
                    self.block(b);
                }
                Stmt::While(v, b, _) => {
                    self.expr(v);
                    self.block(b);
                }
                Stmt::Match { value, arms } => {
                    self.expr(value);
                    for a in arms {
                        self.block(&a.body);
                    }
                }
                Stmt::Trap(_) | Stmt::Expire(_) | Stmt::Break | Stmt::Continue => {}
            }
        }
    }
}

/// Whether a body calls a package's C function. Only the body the parser gives a
/// `trusted extern fn` does, so this finds the file that declares one.
pub(super) fn calls_foreign(body: &[Stmt]) -> bool {
    struct Foreign(bool);
    impl Visit for Foreign {
        fn call(&mut self, c: &InstanceCall, _: bool) {
            for a in &c.args {
                self.expr(a);
            }
        }
        fn operation(&mut self, e: &Expr) {
            self.0 |= matches!(e.kind, Value::Foreign(..));
        }
    }
    let mut found = Foreign(false);
    found.block(body);
    found.0
}
