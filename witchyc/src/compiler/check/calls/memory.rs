//! Type and ownership checks for the `memory` namespace primitives.
use super::*;
use crate::compiler::logical_body::{EntryGrant, Ghost, PointerKind, WorkerOp, WorkerTarget};

impl Checker<'_> {
    /// A pool is changed through `&` (`claim`, `pool_add`), and the proof follows it by the place
    /// the operand names. Two parameters that each reach a pool through a reference may reach
    /// one pool, which the proof would count twice (review of P1b, `p01`, `p12`, `p16`). So a
    /// function that changes a pool is given at most one parameter that reaches a pool through a
    /// reference. A pool the function owns, or one it was given by value, is its own.
    fn one_lent_pool(&self) -> Result<()> {
        let lent = (0..self.parameters as usize).filter(|p| { let ty = self.locals[*p].ty; self.layouts.holds_pool(ty) && self.layouts.lends(ty) }).count();
        if lent > 1 { return Err(error("a function that claims from or adds to a pool is given at most one parameter that reaches a `GhostPool` through a reference: two such parameters may reach one pool, whose claimed cells would be counted apart. Pass the one pool, or a record that holds the pools")); }
        Ok(())
    }
}

impl Checker<'_> {
    fn follow_cell(&mut self, args: &[a::Expr], op: crate::compiler::operations::BoxOp) -> Result<(Ty, Value)> {
        let [witness, address] = args else { return Err(error("following a pointer takes an initialized element loan and a pointer")); };
        if !self.scalar_proof { return Err(self.proof_required("following a pointer requires a proof of its live allocation")); }
        let (saved, mark) = (self.lent(), self.carried.len());
        let witness = self.expr(witness)?;
        let Ty::Borrow { mutable, pointee } = witness.ty else { return Err(error("following a pointer requires an element loan")); };
        if mutable != (op == crate::compiler::operations::BoxOp::FollowLoanMut) { return Err(error("pointer access requires compatible loan mutability")); }
        let address = self.expr(address)?;
        let Ty::Pointer(kind, id) = address.ty else { return Err(error("following a pointer requires a typed pointer")); };
        let compatible = kind == PointerKind::Mut || !mutable;
        if !compatible || self.layouts.element_layouts()[id as usize].element != pointee.ty() {
            return Err(error("pointer and loan must have matching element type and compatible mutability"));
        }
        let result = witness.ty;
        self.keep(saved, mark, result);
        Ok((result, Value::BoxOp(op, id, vec![witness, address])))
    }

    /// A permission token's kind and element layout, from the operand's written form: `&mut cell`,
    /// `&cell`, a reference local, or a token by name.
    fn token_hint(&self, arg: &a::Expr) -> Option<(Ghost, u32)> {
        let ty = match &arg.kind {
            a::Expression::Unary("&" | "&mut", value) => self.hint(value),
            _ => self.hint(arg).map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty }),
        };
        match ty { Some(Ty::Token(kind, id)) => Some((kind, id)), _ => None }
    }
    /// A token operand: a token of `kind` (any kind when `None`) moved in, or lent when `lent`
    /// says how. It is a local or a field of one, by name: tokens are erased, and code evaluates
    /// only the run-time operands (docs/pointer-memory.md, "Permission tokens").
    fn token_operand(&mut self, arg: &a::Expr, kind: Option<Ghost>, lent: Option<bool>, element: Option<u32>) -> Result<Expr> {
        let checked = match lent {
            None => self.expr(arg)?,
            Some(mutable) => {
                let (found, id) = self.token_hint(arg).ok_or_else(|| error(if mutable { "a token operation takes the token lent `&mut`, as in `&mut cell`" } else { "a token operation takes the token lent `&`, as in `&cell`" }))?;
                self.argument(arg, Ty::Borrow { mutable, pointee: Pointee::Token(found, id) })?
            }
        };
        let token = match checked.ty { Ty::Borrow { pointee: Pointee::Token(k, id), .. } if lent.is_some() => Some((k, id)), Ty::Token(k, id) if lent.is_none() => Some((k, id)), _ => None };
        let Some((found, id)) = token else { return Err(error(match kind {
            Some(Ghost::PointsTo) => "a token operation takes a `PointsTo<T>` here", Some(Ghost::Range) => "a token operation takes a `PointsToRange<T>` here",
            Some(Ghost::Allocation) => "a token operation takes the `AllocationToken<T>` here", Some(Ghost::Pool) => "a token operation takes a `GhostPool<T>` here",
            Some(Ghost::Chunks) => "a chunk operation takes a `GhostChunks<H>` here",
            None => "a token operation takes a permission token here" })); };
        if kind.is_some_and(|kind| kind != found) || element.is_some_and(|element| element != id) {
            let wanted = kind.map_or("permission token", Ghost::name);
            return Err(error(format!("a token operation takes a `{wanted}` for the same element type here; this is a `{}`", self.layouts.type_name(checked.ty).unwrap_or_default())));
        }
        let named = matches!(&checked.kind, Value::Move { place, .. } | Value::ReadPlace(place) | Value::Address(place)
            if place.projections.iter().all(|p| matches!(p, crate::compiler::logical_place::Projection::Field { .. })));
        if !named { return Err(error("a permission token is given to a token operation by name: a local, a field of one, or a reference local")); }
        Ok(checked)
    }
    /// A raw pointer operand of a token operation, for cells of the token's element type.
    fn token_pointer(&mut self, arg: &a::Expr, element: u32, mutable: bool) -> Result<Expr> {
        let pointer = self.expr(arg)?;
        let Ty::Pointer(kind, id) = pointer.ty else { return Err(error("a token operation reaches its cell through a raw pointer (`*mut T`), as `into_parts` gives one")); };
        if self.layouts.element_layouts()[id as usize].element != self.layouts.element_layouts()[element as usize].element {
            return Err(error("the raw pointer and the token must be for the same element type"));
        }
        if mutable && kind != PointerKind::Mut { return Err(error("writing, taking or lending a cell `&mut` needs a `*mut T` pointer")); }
        Ok(pointer)
    }
    /// The header type of `GhostChunks<H>` and its slots' element: `H` is a record whose
    /// fields are, in order, the previous chunk's header (`*mut H`, null for the oldest), the
    /// slots (`*mut T`), their count (`U64`) and how many of them hold values once the chunk is
    /// not the newest (`U64`). The proof reads these fields of a header (scalar_vc/tokens.rs),
    /// so the layout is checked where a chunk operation is written.
    fn chunk_layout(&self, header: u32) -> Result<(Ty, Ty)> {
        let h = self.layouts.element_layouts()[header as usize].element;
        let refused = || error("`GhostChunks<H>` holds chunks whose header `H` is a record of four fields: the previous header (`*mut H`), the slots (`*mut T`), their count (`U64`) and how many hold values (`U64`)");
        let record = self.layouts.get(h).filter(|r| matches!(r.kind, crate::compiler::semantic_types::Kind::Record(_))).ok_or_else(refused)?;
        let [previous, slots, count, used] = record.fields.as_slice() else { return Err(refused()) };
        let (Ty::Pointer(PointerKind::Mut, back), Ty::Pointer(PointerKind::Mut, cells), Ty::Unsigned(Scalar::U64), Ty::Unsigned(Scalar::U64)) = (previous.ty, slots.ty, count.ty, used.ty) else { return Err(refused()) };
        if self.layouts.element_layouts()[back as usize].element != h { return Err(refused()); }
        Ok((h, self.layouts.element_layouts()[cells as usize].element))
    }
    /// A raw pointer operand given by name (a local or a field of one), which a ghost operation
    /// reads only in its proof: code evaluates nothing for it.
    fn named_pointer(&mut self, arg: &a::Expr, element: Ty) -> Result<Expr> {
        let pointer = self.expr(arg)?;
        let Ty::Pointer(PointerKind::Mut, id) = pointer.ty else { return Err(error("a chunk operation takes the header's `*mut H`, as `into_parts` gave it")); };
        if self.layouts.element_layouts()[id as usize].element != element { return Err(error("the raw pointer must be to the chunks' header type")); }
        let named = matches!(&pointer.kind, Value::ReadPlace(place) | Value::Move { place, .. }
            if place.projections.iter().all(|p| matches!(p, crate::compiler::logical_place::Projection::Field { .. })));
        if !named { return Err(error("a chunk operation is given the header's raw pointer by name: a local or a field of one")); }
        Ok(pointer)
    }
    /// The operations on an arena's chunks (OWNERSHIP-DESIGN §7). Each is proved, as every
    /// token operation is (scalar_vc/tokens.rs `token_op`).
    fn chunk_call(&mut self, method: &str, args: &[a::Expr], expected: Option<Ty>) -> Result<(Ty, Value)> {
        use crate::compiler::operations::BoxOp;
        let arity = match method { "chunks" => 0, "chunks_end" | "chunk_pop" => 1, "chunk_header" => 2, "chunk_claim" => 3, _ => 8 };
        if args.len() != arity { return Err(error(format!("memory.{method} takes {arity} operand{}", if arity == 1 { "" } else { "s" }))); }
        Ok(match method {
            "chunks" => {
                let Some(ty @ Ty::Token(Ghost::Chunks, header)) = expected else { return Err(error("memory.chunks() makes an empty `GhostChunks<H>`: its type comes from where it goes, as a record field's")); };
                self.chunk_layout(header)?;
                (ty, Value::BoxOp(BoxOp::ChunksNew, header, Vec::new()))
            }
            "chunks_end" => {
                let chunks = self.token_operand(&args[0], Some(Ghost::Chunks), None, None)?;
                let Ty::Token(_, header) = chunks.ty else { unreachable!("chunks") };
                (Ty::Unit, Value::BoxOp(BoxOp::ChunksEnd, header, vec![chunks]))
            }
            // A new newest chunk: its header (the allocation, the cell and the empty ranges
            // `memory.cell` left on either side of it) and its slots (the allocation and a pool
            // of every slot), through the chunks lent `&`.
            "chunk_push" => {
                let (found, header) = self.token_hint(&args[0]).ok_or_else(|| error("memory.chunk_push takes the chunks lent `&`: `memory.chunk_push(&chunks, raw, whole, before, cell, after, slots, pool)`"))?;
                if found != Ghost::Chunks { return Err(error("memory.chunk_push takes a `GhostChunks<H>` lent `&`")); }
                self.one_lent_pool()?;
                let (h, t) = self.chunk_layout(header)?;
                let Ty::Token(_, cells) = self.layouts.token(Ghost::Range, t)? else { unreachable!("a token") };
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let chunks = self.token_operand(&args[0], Some(Ghost::Chunks), Some(false), Some(header))?;
                    let raw = self.named_pointer(&args[1], h)?;
                    let mut operands = vec![chunks, raw];
                    for (at, kind) in [(2, Ghost::Allocation), (3, Ghost::Range), (4, Ghost::PointsTo), (5, Ghost::Range)] {
                        operands.push(self.token_operand(&args[at], Some(kind), None, Some(header))?);
                    }
                    operands.push(self.token_operand(&args[6], Some(Ghost::Allocation), None, Some(cells))?);
                    operands.push(self.token_operand(&args[7], Some(Ghost::Pool), None, Some(cells))?);
                    Ok(operands)
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let operands = checked?;
                self.unlend((saved, mark));
                (Ty::Unit, Value::BoxOp(BoxOp::ChunkPush, header, operands))
            }
            // The newest chunk's header, lent `&` for as long as the chunks are.
            "chunk_header" => {
                let (found, header) = self.token_hint(&args[0]).ok_or_else(|| error("memory.chunk_header takes the chunks lent `&` and the newest header's raw pointer"))?;
                if found != Ghost::Chunks { return Err(error("memory.chunk_header takes a `GhostChunks<H>` lent `&`")); }
                self.one_lent_pool()?;
                let (h, _) = self.chunk_layout(header)?;
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let chunks = self.token_operand(&args[0], Some(Ghost::Chunks), Some(false), Some(header))?;
                    let raw = self.expr(&args[1])?;
                    let Ty::Pointer(PointerKind::Mut, id) = raw.ty else { return Err(error("memory.chunk_header takes the header's `*mut H`")); };
                    if self.layouts.element_layouts()[id as usize].element != h { return Err(error("the raw pointer must be to the chunks' header type")); }
                    Ok((chunks, raw))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (chunks, raw) = checked?;
                let pointee = Pointee::from_ty(h).ok_or_else(|| error("a header is lent only when it is a storable value"))?;
                let ty = Ty::Borrow { mutable: false, pointee };
                // The header is the chunks' loan: it lives while the chunks are lent.
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(BoxOp::ChunkHeader, header, vec![chunks, raw]))
            }
            // The newest chunk's next unclaimed slot, given its value and lent `&mut` for as long
            // as the chunks are lent: its token stays parked in the chunk, full.
            "chunk_claim" => {
                let (found, header) = self.token_hint(&args[0]).ok_or_else(|| error("memory.chunk_claim takes the chunks lent `&`, a pointer to the newest chunk's next slot and the value"))?;
                if found != Ghost::Chunks { return Err(error("memory.chunk_claim takes a `GhostChunks<H>` lent `&`")); }
                self.one_lent_pool()?;
                let (_, t) = self.chunk_layout(header)?;
                let Ty::Token(_, cells) = self.layouts.token(Ghost::Range, t)? else { unreachable!("a token") };
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let chunks = self.token_operand(&args[0], Some(Ghost::Chunks), Some(false), Some(header))?;
                    let pointer = self.token_pointer(&args[1], cells, true)?;
                    self.element_limits.push(t);
                    let value = self.expect(&args[2], t)?;
                    Ok((chunks, pointer, value))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (chunks, pointer, value) = checked?;
                let pointee = Pointee::from_ty(t).ok_or_else(|| error("a slot is lent only when its element is a storable value"))?;
                let ty = Ty::Borrow { mutable: true, pointee };
                // The reference is the chunks' loan: it lives while the chunks are lent.
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(BoxOp::ChunkClaim, cells, vec![chunks, pointer, value]))
            }
            // The newest chunk taken off, once no claim's reference is in use: the rest of the
            // chunks, then the header's allocation token, the empty range before its cell, the
            // cell, the empty range after it, the slots' allocation token and their pool.
            _ => {
                let chunks = self.token_operand(&args[0], Some(Ghost::Chunks), None, None)?;
                let Ty::Token(_, header) = chunks.ty else { unreachable!("chunks") };
                let (h, t) = self.chunk_layout(header)?;
                let mut fields = vec![chunks.ty];
                for kind in [Ghost::Allocation, Ghost::Range, Ghost::PointsTo, Ghost::Range] { fields.push(self.layouts.token(kind, h)?); }
                fields.push(self.layouts.token(Ghost::Allocation, t)?);
                fields.push(self.layouts.token(Ghost::Pool, t)?);
                let ty = self.layouts.anonymous(fields.into_iter().enumerate().map(|(at, ty)| (at.to_string(), ty)).collect())?;
                (ty, Value::BoxOp(BoxOp::ChunkPop, header, vec![chunks]))
            }
        })
    }
    /// The permission token operations (OWNERSHIP-DESIGN §5, docs/pointer-memory.md). Each is
    /// proved: only a function with a scalar contract has one, and its proof shows the operation's
    /// `requires` (scalar_vc/tokens.rs).
    fn token_call(&mut self, method: &str, args: &[a::Expr], expected: Option<Ty>) -> Result<(Ty, Value)> {
        use crate::compiler::operations::BoxOp;
        if !self.scalar_proof { return Err(self.proof_required("a permission token operation is proved: it is allowed only in a function with a scalar contract (`requires`/`ensures`)")); }
        // An arena's chunks (OWNERSHIP-DESIGN §7, docs/library-arena.md): a stack of chunks,
        // each a one-cell header allocation and a pool of slots, kept for claiming through a
        // shared reference. Every chunk below the newest has every slot claimed.
        if method.starts_with("chunk") { return self.chunk_call(method, args, expected); }
        let arity = match method { "into_parts" | "pool" | "pool_parts" => 1, "split" | "join" | "cell" | "take" | "borrow" | "borrow_mut" | "pool_add" => 2,
            "from_parts" | "unsplit" | "init" | "borrow_slice" | "borrow_slice_mut" | "claim" => 3, _ => 4 };
        if args.len() != arity { return Err(error(format!("memory.{method} takes {arity} operand{}", if arity == 1 { "" } else { "s" }))); }
        let pair = |this: &mut Self, fields: Vec<Ty>| -> Result<Ty> {
            this.layouts.anonymous(fields.into_iter().enumerate().map(|(at, ty)| (at.to_string(), ty)).collect())
        };
        Ok(match method {
            "into_parts" => {
                let owner = self.expr(&args[0])?;
                let Ty::Allocation(id) = owner.ty else { return Err(error("memory.into_parts takes an owned `Allocation<T>`")); };
                if !self.layouts.element_layouts()[id as usize].direct { return Err(error("memory.into_parts takes an owned `Allocation<T>`")); }
                let element = self.layouts.element_layouts()[id as usize].element;
                let raw = self.layouts.pointer_to(PointerKind::Mut, element)?;
                let whole = self.layouts.token(Ghost::Allocation, element)?;
                let range = self.layouts.token(Ghost::Range, element)?;
                let Ty::Token(_, token) = range else { unreachable!("a token type") };
                (pair(self, vec![raw, whole, range])?, Value::BoxOp(BoxOp::IntoParts, token, vec![owner]))
            }
            "from_parts" | "release" => {
                let raw = self.expr(&args[0])?;
                let Ty::Pointer(PointerKind::Mut, pointer) = raw.ty else { return Err(error("returning an allocation to owner mode takes the `*mut T` that `into_parts` gave")); };
                let element = self.layouts.element_layouts()[pointer as usize].element;
                let Ty::Token(_, token) = self.layouts.token(Ghost::Range, element)? else { unreachable!("a token type") };
                let whole = self.token_operand(&args[1], Some(Ghost::Allocation), None, Some(token))?;
                let range = self.token_operand(&args[2], Some(Ghost::Range), None, Some(token))?;
                if method == "from_parts" {
                    (Ty::Allocation(token), Value::BoxOp(BoxOp::FromParts, token, vec![raw, whole, range]))
                } else {
                    let capacity = self.expect(&args[3], Ty::U64)?;
                    (Ty::Unit, Value::BoxOp(BoxOp::Release, token, vec![raw, whole, range, capacity]))
                }
            }
            "split" | "cell" => {
                let range = self.token_operand(&args[0], Some(Ghost::Range), None, None)?;
                let Ty::Token(_, token) = range.ty else { unreachable!("a token") };
                let at = self.expect(&args[1], Ty::U64)?;
                let element = self.layouts.element_layouts()[token as usize].element;
                let fields = if method == "split" { vec![range.ty, range.ty] } else { vec![range.ty, self.layouts.token(Ghost::PointsTo, element)?, range.ty] };
                (pair(self, fields)?, Value::BoxOp(if method == "split" { BoxOp::Split } else { BoxOp::Cell }, token, vec![range, at]))
            }
            "join" => {
                let left = self.token_operand(&args[0], Some(Ghost::Range), None, None)?;
                let Ty::Token(_, token) = left.ty else { unreachable!("a token") };
                let right = self.token_operand(&args[1], Some(Ghost::Range), None, Some(token))?;
                (left.ty, Value::BoxOp(BoxOp::Join, token, vec![left, right]))
            }
            "unsplit" => {
                let before = self.token_operand(&args[0], Some(Ghost::Range), None, None)?;
                let Ty::Token(_, token) = before.ty else { unreachable!("a token") };
                let cell = self.token_operand(&args[1], Some(Ghost::PointsTo), None, Some(token))?;
                let after = self.token_operand(&args[2], Some(Ghost::Range), None, Some(token))?;
                (before.ty, Value::BoxOp(BoxOp::Unsplit, token, vec![before, cell, after]))
            }
            // A pool of cells kept for claiming through a shared reference (OWNERSHIP-DESIGN
            // §5): made from an empty range, grown by an empty range after its end, and taken
            // apart, once no claim's reference is in use, into the claimed cells and the rest.
            "pool" => {
                let range = self.token_operand(&args[0], Some(Ghost::Range), None, None)?;
                let Ty::Token(_, token) = range.ty else { unreachable!("a token") };
                (Ty::Token(Ghost::Pool, token), Value::BoxOp(BoxOp::PoolNew, token, vec![range]))
            }
            "pool_add" => {
                self.one_lent_pool()?;
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let pool = self.token_operand(&args[0], Some(Ghost::Pool), Some(false), None)?;
                    let Ty::Borrow { pointee: Pointee::Token(_, token), .. } = pool.ty else { unreachable!("a pool") };
                    let range = self.token_operand(&args[1], Some(Ghost::Range), None, Some(token))?;
                    Ok((pool, range, token))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (pool, range, token) = checked?;
                self.unlend((saved, mark));
                (Ty::Unit, Value::BoxOp(BoxOp::PoolAdd, token, vec![pool, range]))
            }
            // The pool's next unclaimed cell, given its value and lent `&mut` for as long as the
            // pool is lent: its token stays parked in the pool, full, until the pool is taken
            // apart, which no live claim allows.
            "claim" => {
                let (found, token) = self.token_hint(&args[0]).ok_or_else(|| error("memory.claim takes a pool lent `&`, a pointer to its next unclaimed cell and the value: `memory.claim(&pool, pointer, value)`"))?;
                if found != Ghost::Pool { return Err(error("memory.claim takes a `GhostPool<T>` lent `&`")); }
                self.one_lent_pool()?;
                let element = self.layouts.element_layouts()[token as usize].element;
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let pool = self.token_operand(&args[0], Some(Ghost::Pool), Some(false), Some(token))?;
                    let pointer = self.token_pointer(&args[1], token, true)?;
                    self.element_limits.push(element);
                    let value = self.expect(&args[2], element)?;
                    Ok((pool, pointer, value))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (pool, pointer, value) = checked?;
                let pointee = Pointee::from_ty(element).ok_or_else(|| error("a cell is lent only when its element is a storable value"))?;
                let ty = Ty::Borrow { mutable: true, pointee };
                // The reference is the pool's loan: it lives while the pool is lent.
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(BoxOp::PoolClaim, token, vec![pool, pointer, value]))
            }
            "pool_parts" => {
                let pool = self.token_operand(&args[0], Some(Ghost::Pool), None, None)?;
                let Ty::Token(_, token) = pool.ty else { unreachable!("a token") };
                let element = self.layouts.element_layouts()[token as usize].element;
                let range = self.layouts.token(Ghost::Range, element)?;
                (pair(self, vec![range, range])?, Value::BoxOp(BoxOp::PoolParts, token, vec![pool]))
            }
            "borrow_slice" | "borrow_slice_mut" => {
                // A whole range lent as a slice: the pointer to its first cell, the range lent,
                // and the slice's length, which code needs and the proof shows is the range's.
                let mutable = method == "borrow_slice_mut";
                let (kind, token) = self.token_hint(&args[1]).ok_or_else(|| error(format!("memory.{method} lends a range as a slice: `memory.{method}(pointer, {}range, length)`", if mutable { "&mut " } else { "&" })))?;
                if kind != Ghost::Range { return Err(error("a slice is lent from a `PointsToRange<T>`; one cell is lent with `memory.borrow` or `memory.borrow_mut`")); }
                let element = self.layouts.element_layouts()[token as usize].element;
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let pointer = self.token_pointer(&args[0], token, mutable)?;
                    let range = self.token_operand(&args[1], Some(Ghost::Range), Some(mutable), Some(token))?;
                    let length = self.expect(&args[2], Ty::U64)?;
                    Ok((pointer, range, length))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (pointer, range, length) = checked?;
                let Ty::Slice(id) = self.layouts.slice_of(element)? else { unreachable!("a slice type") };
                let ty = Ty::Borrow { mutable, pointee: Pointee::Slice(id) };
                // The slice is the range's loan: it lives while the range is lent.
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(if mutable { BoxOp::TokenSliceMut } else { BoxOp::TokenSlice }, token, vec![pointer, range, length]))
            }
            _ => {
                // `init`, `take`, `borrow`, `borrow_mut`: the pointer, then the token lent.
                let mutable = method != "borrow";
                let (kind, token) = self.token_hint(&args[1]).ok_or_else(|| error("a cell operation takes a raw pointer and its `PointsTo<T>` lent, as in `memory.init(pointer, &mut cell, value)`"))?;
                if kind != Ghost::PointsTo { return Err(error("a cell operation takes a `PointsTo<T>`: split one cell from a range with `memory.cell`")); }
                let element = self.layouts.element_layouts()[token as usize].element;
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let pointer = self.token_pointer(&args[0], token, mutable && method != "borrow")?;
                    let cell = self.token_operand(&args[1], Some(Ghost::PointsTo), Some(mutable), Some(token))?;
                    let value = if method == "init" { self.element_limits.push(element); Some(self.expect(&args[2], element)?) } else { None };
                    Ok((pointer, cell, value))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (pointer, cell, value) = checked?;
                match method {
                    "init" => { self.unlend((saved, mark)); (Ty::Unit, Value::BoxOp(BoxOp::TokenInit, token, vec![pointer, cell, value.expect("init value")])) }
                    "take" => { self.unlend((saved, mark)); self.element_limits.push(element); (element, Value::BoxOp(BoxOp::TokenTake, token, vec![pointer, cell])) }
                    _ => {
                        let pointee = Pointee::from_ty(element).ok_or_else(|| error("a cell is lent only when its element is a storable value"))?;
                        let ty = Ty::Borrow { mutable, pointee };
                        // The reference is the token's loan: it lives while the token is lent.
                        self.keep(saved, mark, ty);
                        (ty, Value::BoxOp(if mutable { BoxOp::TokenBorrowMut } else { BoxOp::TokenBorrow }, token, vec![pointer, cell]))
                    }
                }
            }
        })
    }

    pub(super) fn memory_call(
        &mut self,
        method: &str,
        args: &[a::Expr],
        expected: Option<Ty>,
    ) -> Result<(Ty, Value)> {
        // Only the shipped wrappers may pair raw handles with their result type
        // or switch the ambient task. Never infer trust from the module's name.
        if method.starts_with("thread_") && !self.reach.standard(self.module) {
            return Err(error("raw thread operations are private to the standard library; use import thread"));
        }
        if matches!(method, "ask" | "pause_forwarded") && !self.reach.standard(self.module) {
            return Err(error("raw scheduler tokens are private to the standard library; use import tasks or scheduler"));
        }
        // A word is any number: a box made of one is memory nothing gave the caller, and with it
        // any capability. No proof covers it, so no other code may ask.
        if matches!(method, "box_into_word" | "box_from_word") && !self.reach.standard(self.module) {
            return Err(error(format!("memory.{method} is private to the standard library: a word is not proof of a live box")));
        }
        if method == "utf8_unchecked" {
            if !self.memory_proof {
                return Err(self.proof_required("refining bytes to UTF-8 requires a memory proof"));
            }
            let [source] = args else { return Err(error("utf8_unchecked takes one shared byte slice")); };
            let Ty::Slice(bytes) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
            let source = self.argument(source, Ty::Borrow { mutable: false, pointee: Pointee::Slice(bytes) })?;
            return Ok((self.layouts.str_borrow(), Value::ProofUtf8(Box::new(source))));
        }
        // `extern SYMBOL`: the body the parser gives a `trusted extern fn` (docs/c-bindings.md),
        // which source cannot write (a method name has no space). Its parameters, passed on.
        if let Some(symbol) = method.strip_prefix("extern ") {
            let Ty::Slice(bytes) = self.layouts.slice_of(Ty::Unsigned(Scalar::U8))? else { unreachable!() };
            let mut values = Vec::with_capacity(args.len());
            for arg in args {
                let value = self.expr(arg)?;
                let passed = match value.ty {
                    Ty::Unsigned(_) | Ty::I64 | Ty::Bool => true,
                    Ty::Borrow { pointee: Pointee::Slice(id), .. } => id == bytes,
                    Ty::Borrow { mutable: false, pointee: Pointee::Host(crate::compiler::host::Host::Dir(_)) } => true,
                    _ => false,
                };
                if !passed {
                    return Err(error(format!("`{symbol}` is a C function: its parameters are unsigned integers, `I64`, `Bool`, byte slices (`&[U8]`, `&mut [U8]`) and `&Dir<…>`")));
                }
                values.push(value);
            }
            let ty = expected.unwrap_or(Ty::Unit);
            if !matches!(ty, Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::Bool) {
                return Err(error(format!("`{symbol}` is a C function: it gives back an unsigned integer, `I64`, `Bool` or nothing")));
            }
            return Ok((ty, Value::Foreign(symbol.into(), values)));
        }
        Ok(match method {
            "test_directory" => {
                use crate::compiler::host::{Host, HostOp, Right};
                if !self.reach.standard(self.module) {
                    return Err(error("use testing.directory to create a virtual directory in a package test"));
                }
                let [allocator] = args else { return Err(error("memory.test_directory takes an allocator borrow")); };
                let saved = (self.lent(), self.carried.len());
                let allocator = self.argument(allocator, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                self.unlend(saved);
                (Ty::Host(Host::Dir(Right::All)), Value::Host(HostOp::TestDirectory, None, vec![allocator?]))
            }
            "fresh_position" => {
                let [allocator] = args else { return Err(error("memory.fresh_position takes an allocator borrow")); };
                let saved = (self.lent(), self.carried.len());
                let allocator = self.argument(allocator, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                self.unlend(saved);
                (Ty::U64, Value::BoxOp(crate::compiler::operations::BoxOp::FreshPosition, 0, vec![allocator?]))
            }
            "null_ptr" => {
                let Some(ty @ Ty::Pointer(PointerKind::Const | PointerKind::Mut, _)) = expected else {
                    return Err(error("null_ptr requires a raw pointer type"));
                };
                if !args.is_empty() { return Err(error("null_ptr takes no arguments")); }
                (ty, Value::U64(0))
            }
            "wrapping_add" => {
                let [pointer, count] = args else {
                    return Err(error("memory.wrapping_add takes a typed raw pointer and an element count"));
                };
                let pointer = self.expr_expected(pointer, expected)?;
                let Ty::Pointer(PointerKind::Const | PointerKind::Mut, id) = pointer.ty else {
                    return Err(error("memory.wrapping_add requires a typed raw pointer"));
                };
                let count = self.expect(count, Ty::U64)?;
                (pointer.ty, Value::BoxOp(crate::compiler::operations::BoxOp::WrappingAdd, id, vec![pointer, count]))
            }
            "ptr_address" => {
                let [arg] = args else { return Err(error(format!("memory.{method} takes one pointer"))); };
                let pointer = self.expr(arg)?;
                let Ty::Pointer(_, id) = pointer.ty else { return Err(error("a pointer address requires a typed pointer")); };
                (Ty::U64, Value::BoxOp(crate::compiler::operations::BoxOp::PointerAddress, id, vec![pointer]))
            }
            // `memory.try_box_with(&allocator, fn() -> T: ...)`: a box whose value is made where
            // it is, after the allocation succeeds (OWNERSHIP-DESIGN §8, case 3). The work holds
            // nothing that needs disposing, so when there is no memory, leaving it unrun loses
            // nothing.
            "try_box_with" => {
                if self.contracted { return Err(error("a function with a contract cannot use `memory.try_box_with`: its proof model has no step for it")); }
                let Some(ty) = expected else { return Err(error("try_box_with requires a result type: `Result<Box<T>, ()>`")); };
                let Some([box_ty, Ty::Unit]) = self.layouts.result_sum(ty).map(|s| s.arms) else {
                    return Err(error("try_box_with requires a result type: `Result<Box<T>, ()>`"));
                };
                let Ty::OwnedBox(id) = box_ty else { return Err(error("try_box_with requires a box in the success arm: `Result<Box<T>, ()>`")); };
                let item = self.layouts.element_layouts()[id as usize].element;
                let [grant, work] = args else { return Err(error("try_box_with takes an allocator loan and the work that makes the value, `fn() -> T: ...`")); };
                self.element_limits.push(item);
                let (saved, mark) = (self.lent(), self.carried.len());
                let grant = self.argument(grant, Ty::Borrow { mutable: false, pointee: Pointee::Allocator })?;
                // A closure written here implements `fn() -> T` (it moves nothing in); work handed
                // over from elsewhere is `once fn() -> T`. A local closure that implements
                // `fn() -> T` is called through a loan, and is disposed of at its scope end as any.
                let written = matches!(&work.kind, a::Expression::Call(callee, _) if matches!(&callee.kind, a::Expression::Name(n) if n.starts_with("Closure#")))
                    || matches!(&work.kind, a::Expression::Name(n) if self.scope.get(n).and_then(|local| self.layouts.nominal(local.ty))
                        .is_some_and(|closure| closure.starts_with("Closure#") && self.impls.found_by_trait(closure).iter().any(|t| crate::compiler::methods::call_bound(t))));
                let call = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(work.clone()), if written { "call" } else { "call_once" }.into()), span: work.span.clone() }), Vec::new()), span: work.span.clone() };
                let value = self.expect(&call, item)?;
                let Value::Call(made) = &value.kind else { return Err(error("try_box_with takes the work that makes the value, `fn() -> T: ...`")); };
                if let Some(work) = made.args.first() && !self.layouts.properties(work.ty).implicit_discard {
                    return Err(error("the work given to `memory.try_box_with` takes over a value that must be disposed of: it runs only once the box is allocated, and would otherwise be lost. Lend what it needs instead"));
                }
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(crate::compiler::operations::BoxOp::AllocateWith, id, vec![grant, value]))
            }
            // `memory.address(&value)`: where a value is, as a word (unchecked).
            "address" => {
                if self.contracted { return Err(error("a function with a contract cannot use `memory.address`")); }
                let [arg] = args else { return Err(error("memory.address takes one reference")); };
                let (saved, mark) = (self.lent(), self.carried.len());
                let loan = self.expr(arg)?;
                let Ty::Borrow { pointee, .. } = loan.ty else { return Err(error("memory.address takes a reference: `memory.address(&value)`")); };
                if matches!(pointee, Pointee::Allocation(_) | Pointee::Slice(_)) || pointee.ty() == Ty::Unit { return Err(error("memory.address takes a reference to a sized value")); }
                // The address is all that is read: the operation names a word's layout, so a
                // generic pointee (`T: ?Move`) needs none of its own.
                let id = self.layouts.address_layout(Ty::U64)?;
                self.unlend((saved, mark));
                (Ty::U64, Value::BoxOp(crate::compiler::operations::BoxOp::AddressOf, id, vec![loan]))
            }
            "try_box" => {
                use crate::compiler::operations::BoxOp;
                let [grant, value] = args else { return Err(error("try_box takes an allocator loan and a value")); };
                let known = if let Some(ty) = expected {
                    let Some([owner, item]) = self.layouts.result_sum(ty).map(|s| s.arms) else {
                        return Err(error("try_box requires a result type such as Result<Box<T>, T>"));
                    };
                    let Ty::OwnedBox(id) = owner else {
                        return Err(error("try_box requires a box in the success arm"));
                    };
                    if self.layouts.element_layouts()[id as usize].element != item { return Err(error("try_box returns the original item on failure")); }
                    Some((ty, id, item))
                } else { None };
                let (saved, mark) = (self.lent(), self.carried.len());
                let grant = self.argument(grant, Ty::Borrow { mutable: false, pointee: Pointee::Allocator })?;
                // Check the payload exactly once in source order. In an
                // open context both arms follow from that same payload.
                let (ty, id, value) = if let Some((ty, id, item)) = known {
                    (ty, id, self.expect(value, item)?)
                } else {
                    let value = self.expr(value)?;
                    let owner = self.layouts.boxed_value(value.ty)?;
                    let Ty::OwnedBox(id) = owner else { unreachable!() };
                    (self.layouts.result([owner, value.ty])?, id, value)
                };
                self.element_limits.push(value.ty);
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(BoxOp::AllocateOwned, id, vec![grant, value]))
            }
            "unbox" => {
                let [arg] = args else { return Err(error("unbox takes one owner")); };
                let owner = self.expr(arg)?;
                let Ty::OwnedBox(id) = owner.ty else { return Err(error("unbox takes an owning Box<T>")); };
                let element = self.layouts.element_layouts()[id as usize].element;
                if self.layouts.any_immovable() && !self.in_place && self.layouts.immovable_type(element) {
                    return Err(error(format!("a `{}` is `!Move`: it stays in its box, which is disposed of where its scope ends, the value in place", self.moveless(element))));
                }
                self.element_limits.push(element);
                (element, Value::BoxOp(crate::compiler::operations::BoxOp::IntoInner, id, vec![owner]))
            }
            // `memory.box_into_word(owner)`: the box's address, its ownership given up to
            // whoever holds the word. `memory.box_from_word(word)`: the box again. Unchecked.
            "box_into_word" => {
                let [arg] = args else { return Err(error("box_into_word takes one owner")); };
                let owner = self.expr(arg)?;
                let Ty::OwnedBox(id) = owner.ty else { return Err(error("box_into_word takes an owning Box<T>")); };
                (Ty::U64, Value::BoxOp(crate::compiler::operations::BoxOp::IntoWord, id, vec![owner]))
            }
            // `memory.thread_spawn(&allocator, work)`: start an OS thread that runs the closure
            // `work` (`once fn() -> R`, which does not pause), moved to it. `Ok(RawThread)`,
            // or `Err(work)` when no thread starts (on Wasm, always). Used by
            // library/wasm-thread.wy, which keeps the handle with its result type.
            "thread_supported" if args.is_empty() => (Ty::Bool, Value::Worker(WorkerOp::Supported, vec![])),
            "thread_cancelled" if args.is_empty() => (Ty::Bool, Value::Worker(WorkerOp::Cancelled, vec![])),
            "thread_movable" if args.is_empty() => (Ty::Unit, Value::Worker(WorkerOp::Movable, vec![])),
            "thread_transfer" if args.is_empty() => (Ty::Unit, Value::Worker(WorkerOp::Transfer, vec![])),
            "thread_test_order" if args.len() == 1 => {
                (Ty::U64, Value::Worker(WorkerOp::TestOrder, vec![self.expect(&args[0], Ty::U64)?]))
            }
            "thread_team" if args.len() == 1 => {
                (Ty::U64, Value::Worker(WorkerOp::Team, vec![self.expect(&args[0], Ty::U64)?]))
            }
            "thread_coordinated" if args.len() == 1 => {
                let ty = expected.ok_or_else(|| error("a coordinated call needs its result type"))?;
                let entry = self.expect(&args[0], ty)?;
                if !matches!(entry.kind, Value::Call(_)) {
                    return Err(error("expected the child group entry call"));
                }
                (ty, Value::Worker(WorkerOp::Coordinated, vec![entry]))
            }
            "thread_local_park" if args.len() == 1 => {
                let entry = self.expect(&args[0], Ty::U64)?;
                if !matches!(entry.kind, Value::Call(_)) {
                    return Err(error("expected the single-worker parking call"));
                }
                (Ty::U64, Value::Worker(WorkerOp::WasmPark, vec![entry]))
            }
            "thread_attach" if args.len() == 2 => {
                let saved = (self.lent(), self.carried.len());
                let task = self.argument(&args[0], Ty::Borrow { mutable: false, pointee: Pointee::Host(crate::compiler::host::Host::Task) });
                self.unlend(saved);
                (Ty::Unit, Value::Worker(WorkerOp::Attach, vec![task?, self.expect(&args[1], Ty::U64)?]))
            }
            "thread_gate_new" if args.len() == 2 => {
                let saved = (self.lent(), self.carried.len());
                let allocator = self.argument(&args[0], Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                self.unlend(saved);
                (Ty::U64, Value::Worker(WorkerOp::GateNew, vec![allocator?, self.expect(&args[1], Ty::U64)?]))
            }
            "thread_gate" if args.len() == 3 => {
                let values = args.iter().map(|arg| self.expect(arg, Ty::U64)).collect::<Result<Vec<_>>>()?;
                (Ty::U64, Value::Worker(WorkerOp::Gate, values))
            }
            "thread_open" => {
                let [grant, width, jobs, bytes] = args else { return Err(error("expected allocator and worker limits")); };
                let saved = (self.lent(), self.carried.len());
                let allocator = self.argument(grant, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                self.unlend(saved);
                let mut values = vec![allocator?];
                for arg in [width, jobs, bytes] { values.push(self.expect(arg, Ty::U64)?); }
                (Ty::U64, Value::Worker(WorkerOp::Open, values))
            }
            "thread_stat" | "thread_close" => {
                let (ty, op) = match (method, args.len()) {
                    ("thread_stat", 2) => (Ty::U64, WorkerOp::Stat),
                    ("thread_close", 1) => (Ty::Unit, WorkerOp::Close),
                    _ => return Err(error("invalid worker pool operation")),
                };
                let values = args.iter().map(|arg| self.expect(arg, Ty::U64)).collect::<Result<_>>()?;
                (ty, Value::Worker(op, values))
            }
            "thread_token" | "thread_ready" | "thread_cancel" => {
                let [raw] = args else { return Err(error("expected one job")); };
                let (ty, op) = match method {
                    "thread_token" => (Ty::U64, WorkerOp::Token),
                    "thread_ready" => (Ty::Bool, WorkerOp::Ready),
                    _ => (Ty::Unit, WorkerOp::Cancel),
                };
                let saved = (self.lent(), self.carried.len());
                let loan = self.argument(raw, Ty::Borrow { mutable: false, pointee: Pointee::Host(crate::compiler::host::Host::Thread) });
                self.unlend(saved);
                (ty, Value::Worker(op, vec![loan?]))
            }
            "thread_spawn" | "thread_submit" | "thread_inline" => {
                if self.contracted || self.suspends { return Err(error("worker entry requires a nonsuspending library wrapper without a contract")); }
                let (target, work, loan) = match (method, args) {
                    ("thread_inline", [work, loan @ ..]) if loan.len() <= 1 => (None, work, loan),
                    ("thread_submit", [id, retained, work, loan @ ..]) if loan.len() <= 1 => {
                        let values = [self.expect(id, Ty::U64)?, self.expect(retained, Ty::U64)?];
                        (Some(WorkerTarget::Pool(Box::new(values))), work, loan)
                    }
                    ("thread_spawn", [allocator, work]) => {
                        let saved = (self.lent(), self.carried.len());
                        let allocator = self.argument(allocator, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                        self.unlend(saved);
                        (Some(WorkerTarget::Dedicated(Box::new(allocator?))), work, &args[..0])
                    }
                    _ => return Err(error("invalid worker entry arguments")),
                };
                // A direct checked call keeps both the worker and its typed
                // arguments visible to the normal effect and instance passes.
                let method = a::Expr { kind: a::Expression::Field(Box::new(work.clone()), "call_once".into()), span: work.span.clone() };
                let call = a::Expr { kind: a::Expression::Call(Box::new(method), loan.to_vec()), span: work.span.clone() };
                let entry = self.expr(&call)?;
                let Value::Call(ref instance) = entry.kind else { return Err(error("memory.thread_spawn runs a closure that takes over what it needs: `fn() -> U64: count(file)`")) };
                let Some(given) = instance.args.first() else { return Err(error("a worker takes one owned input")) };
                let input_ty = given.ty;
                for (ty, what) in [(input_ty, "takes over"), (entry.ty, "gives back")] {
                    if self.layouts.lends(ty) || matches!(ty, Ty::Borrow { .. }) {
                        return Err(error(format!("what a thread {what} moves to another thread, so it holds no references")));
                    }
                    if let Some(shown) = self.unbounded_parameter(ty) {
                        return Err(error(format!("the parameter type `{shown}` may not live long enough: what a thread {what} moves to another thread, which may outlive this call; bound it `{shown}: 'static`")));
                    }
                }
                let Some(target) = target else {
                    return Ok((entry.ty, Value::Worker(WorkerOp::Inline, vec![entry])));
                };
                let ty = self.layouts.result([Ty::Host(crate::compiler::host::Host::Thread), input_ty])?;
                (ty, Value::ThreadSpawn { target, entry: Box::new(entry) })
            }
            // `memory.thread_join(thread)`: wait for the thread and take what its work gave back,
            // of the type the context names (`let result: R = memory.thread_join(raw)`).
            // Unchecked: nothing ties that type to the work but the code that keeps the handle.
            "thread_join" => {
                let Some(ty) = expected else { return Err(error("memory.thread_join requires a typed context, as in `let result: R = memory.thread_join(thread)`")); };
                let [arg] = args else { return Err(error("memory.thread_join takes one thread")); };
                let thread = self.expect(arg, Ty::Host(crate::compiler::host::Host::Thread))?;
                (ty, Value::ThreadJoin(Box::new(thread)))
            }
            "box_from_word" => {
                let Some(ty @ Ty::OwnedBox(id)) = expected else { return Err(error("box_from_word requires a Box<T> context, as in `let owner: Box<T> = memory.box_from_word(word)`")); };
                let [arg] = args else { return Err(error("box_from_word takes one word")); };
                let word = self.expect(arg, Ty::U64)?;
                (ty, Value::BoxOp(crate::compiler::operations::BoxOp::FromWord, id, vec![word]))
            }
            "as_ptr" | "as_mut_ptr" | "raw_ref" | "raw_mut" | "box_ref" | "box_mut" => {
                use crate::compiler::operations::BoxOp;
                let follow = matches!(method, "raw_ref" | "raw_mut");
                if args.len() != if follow { 2 } else { 1 } { return Err(error("a box operation takes its owner loan and a pointer when recovering a reference")); }
                let arg = &args[0];
                let ty = match &arg.kind {
                    a::Expression::Unary("&" | "&mut", target) => self.hint(target),
                    _ => self.hint(arg).and_then(|ty| match ty { Ty::Borrow { pointee, .. } => Some(pointee.ty()), _ => None }),
                };
                if matches!(method, "as_ptr" | "as_mut_ptr")
                    && let Some(Ty::Allocation(id)) = ty
                {
                    let mutable = method == "as_mut_ptr";
                    let kind = if mutable { PointerKind::Mut } else { PointerKind::Const };
                    let allocation = &self.layouts.element_layouts()[id as usize];
                    if !allocation.direct {
                        return Err(error("forming a raw allocation pointer requires Allocation<T>"));
                    }
                    let element = allocation.element;
                    let result = self.layouts.pointer_to(kind, element)?;
                    let (saved, mark) = (self.lent(), self.carried.len());
                    let owner = self.argument(arg, Ty::Borrow { mutable, pointee: Pointee::Allocation(id) })?;
                    self.keep(saved, mark, result);
                    return Ok((result, Value::BoxOp(BoxOp::FromAllocation, id, vec![owner])));
                }
                if let Some(Ty::OwnedBox(id)) = ty {
                    let mutable = matches!(method, "box_mut" | "as_mut_ptr" | "raw_mut");
                    let element = self.layouts.element_layouts()[id as usize].element;
                    let pointee = Pointee::from_ty(element).ok_or_else(|| error("box element must be storable"))?;
                    let loan = Ty::Borrow { mutable, pointee };
                    let (result, operation) = match method {
                        "box_ref" => (loan, BoxOp::BorrowOwned),
                        "box_mut" => (loan, BoxOp::BorrowOwnedMut),
                        "as_ptr" => (Ty::Pointer(PointerKind::Const, id), BoxOp::FromBox),
                        "as_mut_ptr" => (Ty::Pointer(PointerKind::Mut, id), BoxOp::FromBox),
                        "raw_ref" => (loan, BoxOp::Follow),
                        "raw_mut" => (loan, BoxOp::FollowMut),
                        _ => return Err(error("unsupported operation on a non-null Box<T>")),
                    };
                    if operation.proved() && !self.scalar_proof {
                        return Err(self.proof_required("raw pointer access requires a proof of its live allocation"));
                    }
                    let (saved, mark) = (self.lent(), self.carried.len());
                    let owner = self.argument(arg, Ty::Borrow { mutable, pointee: Pointee::OwnedBox(id) })?;
                    let mut operands = vec![owner];
                    if follow {
                        let pointer = self.expr(&args[1])?;
                        let Ty::Pointer(kind @ (PointerKind::Const | PointerKind::Mut), target) = pointer.ty else {
                            return Err(error("raw access requires a typed raw pointer"));
                        };
                        if target != id || (mutable && kind != PointerKind::Mut) {
                            return Err(error("raw pointer element type or mutability does not match this access"));
                        }
                        operands.push(pointer);
                    }
                    self.keep(saved, mark, result);
                    return Ok((result, Value::BoxOp(operation, id, operands)));
                }
                if matches!(method, "raw_ref" | "raw_mut") {
                    let op = if method == "raw_mut" { BoxOp::FollowLoanMut } else { BoxOp::FollowLoan };
                    return self.follow_cell(args, op);
                }
                if matches!(method, "as_ptr" | "as_mut_ptr") {
                    let (saved, mark) = (self.lent(), self.carried.len());
                    let loan = self.expr(arg)?;
                    let Ty::Borrow { mutable, pointee } = loan.ty else { return Err(error("forming a raw pointer requires a loan")); };
                    if method == "as_mut_ptr" && !mutable { return Err(error("forming a mutable raw pointer requires an exclusive loan")); }
                    if matches!(pointee, Pointee::Allocation(_) | Pointee::Slice(_)) {
                        return Err(error("forming a raw pointer requires a sized data loan, Box<T>, or Allocation<T>"));
                    }
                    let kind = if method == "as_mut_ptr" { PointerKind::Mut } else { PointerKind::Const };
                    let result = self.layouts.pointer_to(kind, pointee.ty())?;
                    let Ty::Pointer(_, id) = result else { unreachable!("constructed pointer") };
                    self.keep(saved, mark, result);
                    return Ok((result, Value::BoxOp(BoxOp::FromLoan, id, vec![loan])));
                }
                return Err(error("box_ref and box_mut require a loan of Box<T>"));
            }
            "try_grow" => {
                let [grant, owner, old, length, requested] = args else {
                    return Err(error("memory.try_grow takes an allocator loan, owned Allocation, old capacity, initialized length and new capacity"));
                };
                if self.record_proof.is_none() {
                    return Err(self.proof_required("memory.try_grow requires a record proof of the allocation's initialized prefix and growth"));
                }
                let (saved, mark) = (self.lent(), self.carried.len());
                let grant = self.argument(grant, Ty::Borrow { mutable: false, pointee: Pointee::Allocator })?;
                let hint = expected.and_then(|ty| self.layouts.result_sum(ty)).map(|sum| sum.arms[0]);
                let owner = self.expr_expected(owner, hint)?;
                let Ty::Allocation(id) = owner.ty else {
                    return Err(error("memory.try_grow requires an owned Allocation<T>"));
                };
                let layout = &self.layouts.element_layouts()[id as usize];
                if !layout.direct {
                    return Err(error("memory.try_grow requires an owned Allocation<T>"));
                }
                self.element_limits.push(layout.element);
                let old = self.expect(old, Ty::U64)?;
                let length = self.expect(length, Ty::U64)?;
                let requested = self.expect(requested, Ty::U64)?;
                let ty = self.layouts.result([owner.ty, owner.ty])?;
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(crate::compiler::operations::BoxOp::TryGrow, id, vec![grant, owner, old, length, requested]))
            }
            "try_allocate" => {
                let ty = expected.ok_or_else(|| error("memory.try_allocate requires Result<Allocation<T>, U64> context"))?;
                let arms = self.layouts.result_sum(ty).ok_or_else(|| error("memory.try_allocate requires Result<Allocation<T>, U64> context"))?.arms;
                let [Ty::Allocation(buffer), error_ty] = arms else { return Err(error("memory.try_allocate requires Result<Allocation<T>, U64> context")); };
                if error_ty != Ty::U64 { return Err(error("memory.try_allocate error type must be U64")); }
                let [allocator, capacity] = args else { return Err(error("memory.try_allocate takes an allocator borrow and capacity")); };
                let saved = (self.lent(), self.carried.len());
                let allocator = self.argument(allocator, Ty::Borrow { mutable: false, pointee: Pointee::Allocator });
                let result = allocator.and_then(|allocator| Ok((allocator, self.expect(capacity, Ty::U64)?)));
                self.unlend(saved);
                let (allocator, capacity) = result?;
                if !self.layouts.element_layouts()[buffer as usize].direct {
                    return Err(error("memory.try_allocate returns an Allocation<T>"));
                }
                (ty, Value::TryAlloc { allocator: Box::new(allocator), capacity: Box::new(capacity), type_id: buffer + 1 })
            }
            // An `Allocation<T>` of capacity zero. It takes no allocator, so making one is not
            // an allocation: no heap traffic, no budget, and no failure arm.
            "empty_allocation" => {
                let ty = expected.ok_or_else(|| error("memory.empty_allocation requires Allocation<T> context"))?;
                let Ty::Allocation(buffer) = ty else { return Err(error("memory.empty_allocation requires Allocation<T> context")); };
                if !args.is_empty() { return Err(error("memory.empty_allocation takes no arguments")); }
                if !self.layouts.element_layouts()[buffer as usize].direct {
                    return Err(error("memory.empty_allocation returns an Allocation<T>"));
                }
                (ty, Value::EmptyAlloc { type_id: buffer + 1 })
            }
            "lend_enclosing" => {
                let [walk, member, edge, focus] = args else { return Err(error("lend_enclosing takes a structural loan, a member, its link and a shared focus")); };
                if !self.scalar_proof { return Err(self.proof_required("lending from a recursive footprint requires a scalar proof")); }
                let (saved, mark) = (self.lent(), self.carried.len());
                let walk = self.expr(walk)?;
                let Ty::Borrow { mutable: false, pointee } = walk.ty else { return Err(error("the structural witness must be a shared loan")); };
                let member = self.expect(member, walk.ty)?;
                let edge = self.expr(edge)?;
                let Ty::Pointer(PointerKind::Const, id) = edge.ty else { return Err(error("the member link must be a shared pointer to the node")); };
                if self.layouts.element_layouts()[id as usize].element != pointee.ty() { return Err(error("member and link must designate the same element type")); }
                let focus = self.expect(focus, walk.ty)?;
                let result = walk.ty;
                self.keep(saved, mark, result);
                (result, Value::BoxOp(crate::compiler::operations::BoxOp::Enclosing, id, vec![walk, member, edge, focus]))
            }
            // Tasks (library/wasm-tasks.wy). A function with a contract has no proof model
            // for a pause, so it neither pauses nor runs a task.
            "pause" | "ask" | "step" | "finish" | "status" | "first_word" if self.contracted => return Err(error("a function with a contract cannot run, make or pause a task")),
            // `memory.pause(token)`: only where the signature says the function may pause,
            // so the effect check (effects.rs) sees every pause through signatures.
            "pause" => {
                if !self.suspends { return Err(error("`memory.pause` is only in a function whose signature says it may pause: `-> T suspends`")); }
                // It returns the word the step that resumes the task hands it.
                let [token] = args else { return Err(error("memory.pause takes one U64, what the task waits for")); };
                let token = Expr { ty: Ty::U64, kind: Value::BoxOp(crate::compiler::operations::BoxOp::PauseToken, 0, vec![self.expect(token, Ty::U64)?]) };
                (Ty::U64, Value::Pause(Box::new(token)))
            }
            // `memory.pause_forwarded(token)`: a pause whose token is not masked (`PauseToken`):
            // what a task stepped here paused with, handed up (`join`), or a waiter's entry
            // (library/wasm-scheduler.wy). Unchecked: the scheduler writes where a waiter's
            // entry says.
            "pause_forwarded" => {
                if !self.suspends { return Err(error("`memory.pause_forwarded` is only in a function whose signature says it may pause: `-> T suspends`")); }
                let [token] = args else { return Err(error("memory.pause_forwarded takes one U64")); };
                let token = self.expect(token, Ty::U64)?;
                (Ty::U64, Value::Pause(Box::new(token)))
            }
            // `memory.ask(request)`: a pause whose token names a request to the scheduler
            // stepping the task, by the address of the box given up (the asker takes it back
            // from the same word). Unchecked: the scheduler reads what the address holds.
            "ask" => {
                if !self.suspends { return Err(error("`memory.ask` is only in a function whose signature says it may pause: `-> T suspends`")); }
                let [request] = args else { return Err(error("memory.ask takes one box, the request")); };
                let owner = self.expr(request)?;
                let Ty::OwnedBox(id) = owner.ty else { return Err(error("memory.ask takes an owning Box<T>, the request")); };
                let word = Expr { ty: Ty::U64, kind: Value::BoxOp(crate::compiler::operations::BoxOp::AskToken, id, vec![owner]) };
                (Ty::U64, Value::Pause(Box::new(word)))
            }
            // `memory.step(task, word)`: runs a `&mut Task` until it finishes, Ok(()), or
            // pauses, Err(token); a paused task's pause returns `word`.
            "step" => {
                let [task, word] = args else { return Err(error("memory.step takes a `&mut Task` and the U64 its pause returns")); };
                let word = self.expect(word, Ty::U64)?;
                let saved = (self.lent(), self.carried.len());
                let task = self.argument(task, Ty::Borrow { mutable: true, pointee: Pointee::Host(crate::compiler::host::Host::Task) });
                self.unlend(saved);
                let ty = self.layouts.result([Ty::Unit, Ty::U64])?;
                (ty, Value::TaskStep(Box::new(task?), Box::new(word)))
            }
            // `memory.first_word()`: in a task, before its first pause, the word its first
            // step handed in (CANCELLED when it was cancelled before it began).
            "first_word" => {
                if !args.is_empty() { return Err(error("memory.first_word takes nothing")); }
                (Ty::U64, Value::TaskWord)
            }
            // `memory.in_task()`: whether this code runs inside a task (a runtime's `block_on`,
            // which blocks until its work finishes, refuses to run there).
            "in_task" => {
                if !args.is_empty() { return Err(error("memory.in_task takes nothing")); }
                (Ty::Bool, Value::InTask)
            }
            // `memory.poll(entries)`: waits until one of the wait entries (a `&mut [U64]` of
            // `handle << 8 | wanted`) is ready, a timer among them is due, or the run's cap; marks
            // each and gives how many are ready. It takes no capability: an entry only names a
            // socket, listener or timer the program already holds, and any other number reads as
            // closed (host.rs `HostOp::Poll`).
            "poll" => {
                if self.contracted { return Err(error("a function with a contract cannot wait on the host")); }
                let [entries] = args else { return Err(error("memory.poll takes one `&mut [U64]`, the wait entries")); };
                let Ty::Slice(id) = self.layouts.slice_of(Ty::U64)? else { unreachable!() };
                let saved = (self.lent(), self.carried.len());
                let entries = self.expect(entries, Ty::Borrow { mutable: true, pointee: Pointee::Slice(id) });
                self.unlend(saved);
                (Ty::U64, Value::Host(crate::compiler::host::HostOp::Poll, None, vec![entries?]))
            }
            // `memory.status(&task)`: 0 not yet stepped, 1 paused, 2 finished.
            "status" => {
                let [task] = args else { return Err(error("memory.status takes one `&Task`")); };
                let saved = (self.lent(), self.carried.len());
                let task = self.argument(task, Ty::Borrow { mutable: false, pointee: Pointee::Host(crate::compiler::host::Host::Task) });
                self.unlend(saved);
                (Ty::U64, Value::TaskStatus(Box::new(task?)))
            }
            // `memory.finish(task)`: gives back a finished task's memory; an unfinished one traps.
            "finish" => {
                let [task] = args else { return Err(error("memory.finish consumes one Task")); };
                let moved = if matches!(&task.kind, a::Expression::Unary("move", _)) { task.clone() } else { a::Expr { kind: a::Expression::Unary("move", Box::new(task.clone())), span: task.span.clone() } };
                (Ty::Unit, Value::TaskFinish(Box::new(self.expect(&moved, Ty::Host(crate::compiler::host::Host::Task))?)))
            }
            // `memory.share(&allocator)`: another handle to the one heap, for a holder
            // that must own one (a task's input). It adds no authority: whoever lends
            // `&Allocator` already lets the borrower allocate.
            "share" if self.contracted => return Err(error("a function with a contract cannot share an allocator")),
            // The clock, randomness and standard output too: each has one value per run, and a
            // task or thread given its own learns nothing a lent reference would not tell it.
            "share" => {
                let [given] = args else { return Err(error("memory.share takes one `&Allocator`, `&Clock`, `&Rand` or `&Console<Write>`")); };
                use crate::compiler::host::Host;
                let (ty, pointee, value) = match self.hint(given) {
                    Some(Ty::Borrow { pointee: Pointee::Host(host @ (Host::Clock | Host::Rand)), .. }) => (Ty::Host(host), Pointee::Host(host), Value::EntryHost(host, EntryGrant::Default)),
                    // Standard output: one stream per run, which a thread's own handle writes to
                    // as a lent `&Console<Write>` would.
                    Some(Ty::Borrow { pointee: Pointee::Console, .. }) => (Ty::Console, Pointee::Console, Value::EntryConsole),
                    _ => (Ty::Allocator, Pointee::Allocator, Value::EntryAllocator),
                };
                let saved = (self.lent(), self.carried.len());
                let checked = self.argument(given, Ty::Borrow { mutable: false, pointee });
                self.unlend(saved);
                checked?;
                (ty, value)
            }
            "into_parts" | "from_parts" | "release" | "split" | "join" | "cell" | "unsplit" | "init" | "take" | "borrow" | "borrow_mut"
                | "borrow_slice" | "borrow_slice_mut" | "pool" | "pool_add" | "claim" | "pool_parts"
                | "chunks" | "chunks_end" | "chunk_push" | "chunk_header" | "chunk_claim" | "chunk_pop" => return self.token_call(method, args, expected),
            // `Cell<T>` (library/wasm-interior.wy): its value copied out of, or into, a shared
            // reference to it. Only that type's own file in the standard library names these,
            // so nothing else is written through `&` (docs/language.md, "Cell").
            "cell_get" | "cell_set" | "cell_replace" => {
                let arity = if method == "cell_get" { 1 } else { 2 };
                if args.len() != arity { return Err(error(format!("memory.{method} takes {arity} operand{}", if arity == 1 { "" } else { "s" }))); }
                let cell = self.expr(&args[0])?;
                let Ty::Borrow { mutable: false, pointee: Pointee::Aggregate(record) } = cell.ty else { return Err(error(format!("memory.{method} takes a `&Cell<T>`"))); };
                let record = Ty::Aggregate(record);
                let own = self.layouts.record_name(record) == Some("Cell") && self.layouts.sealed_in(record) == Some(self.module) && self.reach.standard(self.module);
                if !own { return Err(error(format!("memory.{method} is `Cell<T>`'s own: use `cell.get()` and `cell.set(value)` (`import interior`)"))); }
                let element = self.layouts.get(record).and_then(|r| r.fields.first().map(|f| f.ty)).ok_or_else(|| error("a `Cell<T>` holds one value"))?;
                let id = self.layouts.cell_element(element)?;
                if method == "cell_get" {
                    (element, Value::BoxOp(crate::compiler::operations::BoxOp::CellGet, id, vec![cell]))
                } else {
                    self.element_limits.push(element);
                    let value = self.expect(&args[1], element)?;
                    if method == "cell_set" {
                        (Ty::Unit, Value::BoxOp(crate::compiler::operations::BoxOp::CellSet, id, vec![cell, value]))
                    } else {
                        (element, Value::BoxOp(crate::compiler::operations::BoxOp::CellReplace, id, vec![cell, value]))
                    }
                }
            }
            // `Rc<T>` (library/wasm-counted.wy): its handles are boxes of one `Counted<T>`. Only
            // that file in the standard library names these, so the count and the handles
            // change together.
            "counted_share" | "counted_end" => {
                use crate::compiler::operations::BoxOp;
                if self.contracted { return Err(error(format!("a function with a contract cannot use `memory.{method}`: its proof model has no step for it"))); }
                let [arg] = args else { return Err(error(format!("memory.{method} takes one handle"))); };
                let share = method == "counted_share";
                let (saved, mark) = (self.lent(), self.carried.len());
                let handle = self.expr(arg)?;
                let owner = match handle.ty {
                    Ty::Borrow { mutable: false, pointee } if share => pointee.ty(),
                    ty if !share => ty,
                    _ => return Err(error("memory.counted_share takes a `&Box<Counted<T>>`")),
                };
                let Ty::OwnedBox(id) = owner else { return Err(error(format!("memory.{method} takes the box of a `Counted<T>`"))); };
                let record = self.layouts.element_layouts()[id as usize].element;
                let own = self.layouts.record_name(record) == Some("Counted") && self.layouts.sealed_in(record) == Some(self.module) && self.reach.standard(self.module);
                if !own { return Err(error(format!("memory.{method} is `Rc<T>`'s own"))); }
                // The backends count in the record's first field.
                let count = self.layouts.get(record).and_then(|r| r.fields.first().map(|f| f.ty));
                let counted = count.is_some_and(|cell| self.layouts.record_name(cell) == Some("Cell")
                    && self.layouts.get(cell).is_some_and(|r| r.fields.len() == 1 && r.fields[0].ty == Ty::U64));
                if !counted { return Err(error("a `Counted<T>` begins with its count, a `Cell<U64>`")); }
                if share {
                    self.unlend((saved, mark));
                    (owner, Value::BoxOp(BoxOp::CountedShare, id, vec![handle]))
                } else {
                    (self.layouts.result([owner, Ty::Unit])?, Value::BoxOp(BoxOp::CountedEnd, id, vec![handle]))
                }
            }
            // `GhostCell<G, T>` (library/wasm-ghost.wy): its value lent `&mut` through a shared
            // reference to the cell, for as long as that reference. Only that type's own file in
            // the standard library names it, where each use takes the brand's `&mut GhostToken<G>`
            // for the same lifetime, so the token's loan says when the value may change
            // (OWNERSHIP-DESIGN §6, docs/library-ghost.md).
            "ghost_mut" => {
                let [cell] = args else { return Err(error("memory.ghost_mut takes one `&GhostCell<G, T>`")); };
                let (saved, mark) = (self.lent(), self.carried.len());
                let cell = self.expr(cell)?;
                let Ty::Borrow { mutable: false, pointee: Pointee::Aggregate(record) } = cell.ty else { return Err(error("memory.ghost_mut takes a `&GhostCell<G, T>`")); };
                let record = Ty::Aggregate(record);
                let own = self.layouts.record_name(record) == Some("GhostCell") && self.layouts.sealed_in(record) == Some(self.module) && self.reach.standard(self.module);
                if !own { return Err(error("memory.ghost_mut is `GhostCell<G, T>`'s own: use `cell.borrow_mut(&mut token)` (`import ghost`)")); }
                let element = self.layouts.get(record).and_then(|r| r.fields.first().map(|f| f.ty)).ok_or_else(|| error("a `GhostCell<G, T>` holds one value"))?;
                let pointee = Pointee::from_ty(element).ok_or_else(|| error("a `GhostCell<G, T>` holds a storable value"))?;
                let id = self.layouts.cell_element(element)?;
                let ty = Ty::Borrow { mutable: true, pointee };
                self.keep(saved, mark, ty);
                (ty, Value::BoxOp(crate::compiler::operations::BoxOp::GhostMut, id, vec![cell]))
            }
            "release_allocation" => {
                let [owner, capacity] = args else { return Err(error("release_allocation takes an owned Allocation and its capacity")); };
                let owner = self.expr(owner)?;
                let Ty::Allocation(id) = owner.ty else { return Err(error("release_allocation requires an owned Allocation")); };
                if !self.layouts.element_layouts()[id as usize].direct { return Err(error("release_allocation requires an owned Allocation")); }
                let capacity = self.expect(capacity, Ty::U64)?;
                (Ty::Unit, Value::Storage { op: StorageOp::ReleaseAllocation,
                    receiver: Box::new(owner), index: Box::new(capacity), value: None, buffer: id })
            }
            "get_unchecked" => {
                let [arg, index] = args else {
                    return Err(error("memory.get_unchecked takes a shared allocation reference and a U64 index"));
                };
                let buffer = self.buffer_argument(arg)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                self.layouts.copy_storage(element)?;
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: false, pointee: Pointee::Allocation(buffer) })?;
                    let index = self.expect(index, Ty::U64)?;
                    Ok((receiver, index))
                })();
                self.unlend(saved);
                let (receiver, index) = checked?;
                (element, Value::Storage { op: StorageOp::GetUnchecked, receiver: Box::new(receiver), index: Box::new(index), value: None, buffer })
            }
            "ref_unchecked" | "mut_unchecked" => {
                let mutable = method == "mut_unchecked";
                let op = if mutable { StorageOp::MutUnchecked } else { StorageOp::RefUnchecked };
                let [arg, position] = args else {
                    return Err(error("a cell loan takes a storage reference and an index"));
                };
                let buffer = self.buffer_argument(arg)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                let pointee = Pointee::from_ty(element).ok_or_else(|| error("a cell loan needs a storable element"))?;
                let ty = Ty::Borrow { mutable, pointee };
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable, pointee: Pointee::Allocation(buffer) })?;
                    Ok((receiver, self.expect(position, Ty::U64)?))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (receiver, index) = checked?;
                // Keep the owner's loan until the last use of the resulting reference.
                self.keep(saved, mark, ty);
                (ty, Value::Storage { op, receiver: Box::new(receiver), index: Box::new(index), value: None, buffer })
            }
            // `memory.slice_unchecked(&buffer, from, to)`: cells `from..to` as a slice. Its
            // precondition (from <= to <= capacity, each cell initialized) is proved.
            // `slice_mut_unchecked(&mut buffer, from, to)` is the same, lent uniquely: its
            // elements may be written, never left without a value (the proof is the same).
            "slice_unchecked" | "slice_mut_unchecked" => {
                let mutable = method == "slice_mut_unchecked";
                let [arg, from, to] = args else {
                    return Err(error("memory.slice_unchecked takes an Allocation reference and two U64 positions"));
                };
                let buffer = self.buffer_argument(arg)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                let Ty::Slice(id) = self.layouts.slice_of(element)? else { unreachable!() };
                let ty = Ty::Borrow { mutable, pointee: Pointee::Slice(id) };
                let (saved, mark) = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable, pointee: Pointee::Allocation(buffer) })?;
                    let from = self.expect(from, Ty::U64)?;
                    let to = self.expect(to, Ty::U64)?;
                    Ok((receiver, from, to))
                })();
                if checked.is_err() { self.loans = saved.loans.clone(); }
                let (receiver, from, to) = checked?;
                // The cells stay where they are: the buffer is lent while the slice is used.
                self.keep(saved, mark, ty);
                (ty, Value::Storage { op: StorageOp::SliceUnchecked, receiver: Box::new(receiver), index: Box::new(from), value: Some(Box::new(to)), buffer })
            }
            "init_unchecked" => {
                let [arg, index, item] = args else {
                    return Err(error("memory.init_unchecked takes exclusive Allocation reference, U64 index and item"));
                };
                let buffer = self.buffer_argument(arg)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let index = self.expect(index, Ty::U64)?;
                    // Unlike checked init, payload ALWAYS executes; the exclusive
                    // receiver loan remains live through index and payload checking.
                    let value = self.expect(item, element)?;
                    Ok((receiver, index, value))
                })();
                self.unlend(saved);
                let (receiver, index, value) = checked?;
                (Ty::Unit, Value::Storage { op: StorageOp::InitUnchecked, receiver: Box::new(receiver),
                    index: Box::new(index), value: Some(Box::new(value)), buffer })
            }
            "move_prefix_unchecked" => {
                let [from, to, count] = args else {
                    return Err(error("memory.move_prefix_unchecked takes two exclusive Allocation references of one element type and a U64 count"));
                };
                let buffer = self.buffer_argument(from)?;
                if self.buffer_argument(to)? != buffer {
                    return Err(error("memory.move_prefix_unchecked moves between allocations of one element type"));
                }
                let element = self.layouts.element_layouts()[buffer as usize].element;
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                // Both buffers are lent uniquely at once: the loan check refuses one
                // buffer passed twice.
                let checked: Result<_> = (|| {
                    let source = self.argument(from, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let target = self.argument(to, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let count = self.expect(count, Ty::U64)?;
                    Ok((source, target, count))
                })();
                self.unlend(saved);
                let (source, target, count) = checked?;
                (Ty::Unit, Value::Storage { op: StorageOp::MovePrefixUnchecked, receiver: Box::new(source),
                    index: Box::new(count), value: Some(Box::new(target)), buffer })
            }
            "discard_range_unchecked" => {
                let [arg, from, to] = args else {
                    return Err(error("memory.discard_range_unchecked takes an exclusive Allocation reference and a start and end"));
                };
                let buffer = self.buffer_argument(arg)?;
                let storage = &self.layouts.element_layouts()[buffer as usize];
                if !storage.direct || !self.layouts.properties(storage.element).copy {
                    return Err(error("memory.discard_range_unchecked requires an Allocation of Copy elements"));
                }
                let saved = (self.lent(), self.carried.len());
                let checked = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let from = self.expect(from, Ty::U64)?;
                    let to = self.expect(to, Ty::U64)?;
                    Ok((receiver, from, to))
                })();
                self.unlend(saved);
                let (receiver, from, to) = checked?;
                (Ty::Unit, Value::Storage { op: StorageOp::DiscardRangeUnchecked, receiver: Box::new(receiver),
                    index: Box::new(from), value: Some(Box::new(to)), buffer })
            }
            "take_prefix_unchecked" => {
                let [arg, count] = args else {
                    return Err(error("memory.take_prefix_unchecked takes an exclusive Allocation reference and a U64 count"));
                };
                let buffer = self.buffer_argument(arg)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                // Emptying an owner's cell would lose the owner.
                if !self.layouts.properties(element).copy {
                    return Err(error("memory.take_prefix_unchecked empties Copy elements only: an element that holds an owner is taken out, not dropped"));
                }
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let count = self.expect(count, Ty::U64)?;
                    Ok((receiver, count))
                })();
                self.unlend(saved);
                let (receiver, count) = checked?;
                (Ty::Unit, Value::Storage { op: StorageOp::TakePrefixUnchecked, receiver: Box::new(receiver),
                    index: Box::new(count), value: None, buffer })
            }
            "read_word_unchecked" => {
                let [arg, at, count] = args else {
                    return Err(error("memory.read_word_unchecked takes an Allocation<U8> reference, a U64 position and a U64 count"));
                };
                let buffer = self.buffer_argument(arg)?;
                if self.layouts.element_layouts()[buffer as usize].element != Ty::Unsigned(crate::compiler::scalar::Scalar::U8) {
                    return Err(error("memory.read_word_unchecked reads bytes: its allocation must be an Allocation<U8>"));
                }
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: false, pointee: Pointee::Allocation(buffer) })?;
                    let at = self.expect(at, Ty::U64)?;
                    let count = self.expect(count, Ty::U64)?;
                    Ok((receiver, at, count))
                })();
                self.unlend(saved);
                let (receiver, at, count) = checked?;
                (Ty::U64, Value::Storage { op: StorageOp::ReadWordUnchecked, receiver: Box::new(receiver),
                    index: Box::new(at), value: Some(Box::new(count)), buffer })
            }
            "init_word_unchecked" => {
                let [arg, at, word, count] = args else {
                    return Err(error("memory.init_word_unchecked takes an exclusive Allocation<U8> reference, a U64 position, a U64 word and a U64 count"));
                };
                let buffer = self.buffer_argument(arg)?;
                if self.layouts.element_layouts()[buffer as usize].element != Ty::Unsigned(crate::compiler::scalar::Scalar::U8) {
                    return Err(error("memory.init_word_unchecked writes bytes: its allocation must be an Allocation<U8>"));
                }
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let at = self.expect(at, Ty::U64)?;
                    let word = self.expect(word, Ty::U64)?;
                    let count = self.expect(count, Ty::U64)?;
                    Ok((receiver, at, word, count))
                })();
                self.unlend(saved);
                let (receiver, at, word, count) = checked?;
                let pair = Expr { ty: Ty::Unit, kind: Value::Aggregate(vec![word, count]) };
                (Ty::Unit, Value::Storage { op: StorageOp::InitWordUnchecked, receiver: Box::new(receiver),
                    index: Box::new(at), value: Some(Box::new(pair)), buffer })
            }
            "fill_unchecked" => {
                let [arg, count, item] = args else {
                    return Err(error("memory.fill_unchecked takes an exclusive Allocation reference, a U64 count and an item"));
                };
                let buffer = self.buffer_argument(arg)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                // One value in many cells is a copy of it.
                if !self.layouts.properties(element).copy {
                    return Err(error("memory.fill_unchecked fills with Copy elements only: an owner cannot be in two cells"));
                }
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(arg, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let count = self.expect(count, Ty::U64)?;
                    let value = self.expect(item, element)?;
                    Ok((receiver, count, value))
                })();
                self.unlend(saved);
                let (receiver, count, value) = checked?;
                (Ty::Unit, Value::Storage { op: StorageOp::FillUnchecked, receiver: Box::new(receiver),
                    index: Box::new(count), value: Some(Box::new(value)), buffer })
            }
            "init_slice_unchecked" => {
                let [target, at, source] = args else {
                    return Err(error("memory.init_slice_unchecked takes a mutable buffer, an offset and a shared slice"));
                };
                let buffer = self.buffer_argument(target)?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                if !matches!(element, Ty::Unsigned(s) if s.layout().maximum() < u64::MAX) {
                    return Err(error("memory.init_slice_unchecked requires a narrow unsigned element type"));
                }
                let Ty::Slice(slice) = self.layouts.slice_of(element)? else { unreachable!("slice type") };
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let target = self.argument(target, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let at = self.expect(at, Ty::U64)?;
                    let source = self.argument(source, Ty::Borrow { mutable: false, pointee: Pointee::Slice(slice) })?;
                    Ok((target, at, source))
                })();
                self.unlend(saved);
                let (target, at, source) = checked?;
                (Ty::Unit, Value::Storage { op: StorageOp::InitSliceUnchecked, receiver: Box::new(target),
                    index: Box::new(at), value: Some(Box::new(source)), buffer })
            }
            "copy_into_unchecked" => {
                let [from, to, at, count] = args else {
                    return Err(error("memory.copy_into_unchecked takes an Allocation reference, an exclusive Allocation reference of the same element type, a U64 offset and a U64 count"));
                };
                let buffer = self.buffer_argument(from)?;
                if self.buffer_argument(to)? != buffer {
                    return Err(error("memory.copy_into_unchecked copies between allocations of one element type"));
                }
                let element = self.layouts.element_layouts()[buffer as usize].element;
                // A copy of an owner would be a second owner of one thing.
                if !self.layouts.properties(element).copy {
                    return Err(error("memory.copy_into_unchecked copies Copy elements only: an element that holds an owner is moved, not copied"));
                }
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let source = self.argument(from, Ty::Borrow { mutable: false, pointee: Pointee::Allocation(buffer) })?;
                    let target = self.argument(to, Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let at = self.expect(at, Ty::U64)?;
                    let count = self.expect(count, Ty::U64)?;
                    Ok((source, target, at, count))
                })();
                self.unlend(saved);
                let (source, target, at, count) = checked?;
                let pair = Expr { ty: Ty::Unit, kind: Value::Aggregate(vec![target, at]) };
                (Ty::Unit, Value::Storage { op: StorageOp::CopyIntoUnchecked, receiver: Box::new(source),
                    index: Box::new(count), value: Some(Box::new(pair)), buffer })
            }
            "take_unchecked" | "replace_unchecked" => {
                let replacing = method == "replace_unchecked";
                if args.len() != if replacing { 3 } else { 2 } {
                    return Err(error("unchecked take or replace takes an exclusive Allocation loan, index and (for replace) the new value"));
                }
                let buffer = self.buffer_argument(&args[0])?;
                let element = self.layouts.element_layouts()[buffer as usize].element;
                self.element_limits.push(element);
                let saved = (self.lent(), self.carried.len());
                let checked: Result<_> = (|| {
                    let receiver = self.argument(&args[0], Ty::Borrow { mutable: true, pointee: Pointee::Allocation(buffer) })?;
                    let index = self.expect(&args[1], Ty::U64)?;
                    let value = args.get(2).map(|item| self.expect(item, element).map(Box::new)).transpose()?;
                    Ok((receiver, index, value))
                })();
                self.unlend(saved);
                let (receiver, index, value) = checked?;
                let op = if replacing { StorageOp::ReplaceUnchecked } else { StorageOp::TakeUnchecked };
                (element, Value::Storage { op, receiver: Box::new(receiver),
                    index: Box::new(index), value, buffer })
            }
            _ => return Err(error(format!("unsupported memory primitive: `memory.{method}`"))),
        })
    }
}
