//! Tail-call checking and shared logical-IR loop lowering for `tailrec fn` and
//! eligible self-tail-recursive functions.
//!
//! Phase 1 (`check_and_lower_self`): runs on `logical_body::Program` right after
//! type/ownership checking and before VC generation (`source_vc`) and backend
//! lowering (`wasm` and `native`).
//!   - Validates every `tailrec` function (including unreached and generic ones):
//!     non-empty recursion, closed `tailrec` SCC, strict tail position, no pending
//!     cleanup/disposal after recursive calls, no frame-local borrows in recursive
//!     arguments, no `suspends`, and no `main`.
//!   - Lowers self-tail-recursive `tailrec` functions (and straightforward
//!     eligible unannotated self-tail-recursive functions) to explicit `While`
//!     loops using shadow locals so entry parameters stay immutable for `old(...)`,
//!     `ensures`, and ABI/loan invariants.
//!
//! Phase 2 (`lower_mutual`): runs on `instances::Plan` after monomorphization and
//! before trap checking and Wasm/Native code generation.
//!   - Lowers every mutually recursive `tailrec` SCC (`|C| >= 2`) into a single
//!     shared dispatch loop over a synthetic tagged state sum (`TailState`),
//!     replacing each SCC member with a constant-stack forwarding stub.

use super::contract::{Math, Prop};
use super::instances::{Definition, Instance, Plan};
use super::logical_body::*;
use super::logical_place::{Place, Projection};
use super::semantic_types::Types;
use crate::diagnostic::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, Diagnostic>;

fn display_name(name: &str) -> String {
    super::methods::default_name(name)
        .unwrap_or_else(|| name.split('@').next().unwrap_or(name).to_string())
}

fn call_span(call: &InstanceCall, fallback: &(usize, usize)) -> std::ops::Range<usize> {
    if call.at != (0, 0) {
        call.at.0 as usize..call.at.1 as usize
    } else {
        fallback.0..fallback.1
    }
}

fn plain_place(id: u32, ty: Ty, mutable: bool) -> Place {
    Place {
        root: id,
        identity: id,
        root_ty: ty,
        ty,
        pointer: false,
        mutable,
        projections: Vec::new(),
    }
}

fn move_or_read(id: u32, ty: Ty, mutable: bool, types: &Types) -> Expr {
    let place = plain_place(id, ty, mutable);
    if ty == Ty::Unit {
        return Expr { ty, kind: Value::Unit };
    }
    let kind = if types.properties(ty).copy || matches!(ty, Ty::Borrow { .. }) {
        Value::ReadPlace(place)
    } else {
        Value::Move { slot: id, place }
    };
    Expr { ty, kind }
}

/// Belt-and-suspenders syntactic check for frame-local temporary borrows (`Value::Stored`).
fn expr_has_stored_borrow(expr: &Expr) -> bool {
    let mut found = false;
    visit_expr_values(expr, &mut |v| {
        if matches!(v, Value::Stored(..)) {
            found = true;
        }
    });
    found
}

/// Walk every `Value` inside an expression tree.
fn visit_expr_values(expr: &Expr, f: &mut impl FnMut(&Value)) {
    f(&expr.kind);
    match &expr.kind {
        Value::Unit
        | Value::U64(_)
        | Value::Bool(_)
        | Value::StaticStr(_)
        | Value::Frozen(_)
        | Value::HostArgument(_)
        | Value::EntryConsole
        | Value::EntryInput
        | Value::EntryAllocator
        | Value::EntryHost(..)
        | Value::EmptyAlloc { .. }
        | Value::TaskWord
        | Value::InTask => {}
        Value::ReadPlace(p)
        | Value::Address(p)
        | Value::Move { place: p, .. }
        | Value::Extract { place: p, .. }
        | Value::SliceOf(p, _)
        | Value::Read(p, _) => visit_place_values(p, f),
        Value::Stored(p, e) | Value::Print(p, e, _) => {
            visit_place_values(p, f);
            visit_expr_values(e, f);
        }
        Value::Exchange(a, b) => {
            visit_place_values(a, f);
            visit_place_values(b, f);
        }
        Value::Compile(_, e)
        | Value::Discard(e)
        | Value::Sum { payload: e, .. }
        | Value::Repeat(e, _)
        | Value::Retag(e, _)
        | Value::Project(e, _)
        | Value::Deref(e, _)
        | Value::Part(e, _)
        | Value::SliceWhole(e, _)
        | Value::SliceLen(e)
        | Value::Widen(e)
        | Value::ProofUtf8(e)
        | Value::Not(e)
        | Value::TaskStatus(e)
        | Value::TaskFinish(e)
        | Value::Pause(e)
        | Value::ThreadJoin(e) => visit_expr_values(e, f),
        Value::TryAlloc { allocator, capacity, .. } => {
            visit_expr_values(allocator, f);
            visit_expr_values(capacity, f);
        }
        Value::Storage { receiver, index, value, .. } => {
            visit_expr_values(receiver, f);
            visit_expr_values(index, f);
            if let Some(v) = value {
                visit_expr_values(v, f);
            }
        }
        Value::Index(a, b, _, _)
        | Value::SliceAt(a, b, _)
        | Value::SliceIndex(a, b, _)
        | Value::SliceReadLe64(a, b, _)
        | Value::SliceCopy(a, b)
        | Value::Binary(_, _, a, b)
        | Value::TaskStep(a, b) => {
            visit_expr_values(a, f);
            visit_expr_values(b, f);
        }
        Value::SlicePart(a, b, c, _)
        | Value::SliceWithin(a, b, c, _)
        | Value::TaskSpawn { allocator: a, bytes: b, entry: c } => {
            visit_expr_values(a, f);
            visit_expr_values(b, f);
            visit_expr_values(c, f);
        }
        Value::ThreadSpawn { target, entry } => {
            for op in target.operands() {
                visit_expr_values(op, f);
            }
            visit_expr_values(entry, f);
        }
        Value::Aggregate(items)
        | Value::Signed(_, items)
        | Value::Float(_, items)
        | Value::Bits(_, _, items)
        | Value::BoxOp(_, _, items)
        | Value::Worker(_, items)
        | Value::Foreign(_, items) => {
            for item in items {
                visit_expr_values(item, f);
            }
        }
        Value::Call(call) => {
            for arg in &call.args {
                visit_expr_values(arg, f);
            }
        }
        Value::Host(_, place, args) => {
            if let Some(p) = place {
                visit_place_values(p, f);
            }
            for arg in args {
                visit_expr_values(arg, f);
            }
        }
    }
}

fn visit_place_values(place: &Place, f: &mut impl FnMut(&Value)) {
    for proj in &place.projections {
        if let Projection::Index { value, .. } = proj {
            visit_expr_values(value, f);
        }
    }
}

/// Find the first call inside `expr` matching `is_target`.
fn first_target_call<'a>(
    expr: &'a Expr,
    is_target: &dyn Fn(&InstanceCall) -> bool,
) -> Option<&'a InstanceCall> {
    let mut found = None;
    fn walk<'a>(
        expr: &'a Expr,
        is_target: &dyn Fn(&InstanceCall) -> bool,
        found: &mut Option<&'a InstanceCall>,
    ) {
        if found.is_some() {
            return;
        }
        if let Value::Call(call) = &expr.kind {
            for arg in &call.args {
                walk(arg, is_target, found);
                if found.is_some() {
                    return;
                }
            }
            if is_target(call) {
                *found = Some(call);
            }
            return;
        }
        match &expr.kind {
            Value::Unit
            | Value::U64(_)
            | Value::Bool(_)
            | Value::StaticStr(_)
            | Value::Frozen(_)
            | Value::HostArgument(_)
            | Value::EntryConsole
            | Value::EntryInput
            | Value::EntryAllocator
            | Value::EntryHost(..)
            | Value::EmptyAlloc { .. }
            | Value::TaskWord
            | Value::InTask => {}
            Value::ReadPlace(p)
            | Value::Address(p)
            | Value::Move { place: p, .. }
            | Value::Extract { place: p, .. }
            | Value::SliceOf(p, _)
            | Value::Read(p, _) => walk_place(p, is_target, found),
            Value::Stored(p, e) | Value::Print(p, e, _) => {
                walk_place(p, is_target, found);
                walk(e, is_target, found);
            }
            Value::Exchange(a, b) => {
                walk_place(a, is_target, found);
                walk_place(b, is_target, found);
            }
            Value::Compile(_, e)
            | Value::Discard(e)
            | Value::Sum { payload: e, .. }
            | Value::Repeat(e, _)
            | Value::Retag(e, _)
            | Value::Project(e, _)
            | Value::Deref(e, _)
            | Value::Part(e, _)
            | Value::SliceWhole(e, _)
            | Value::SliceLen(e)
            | Value::Widen(e)
            | Value::ProofUtf8(e)
            | Value::Not(e)
            | Value::TaskStatus(e)
            | Value::TaskFinish(e)
            | Value::Pause(e)
            | Value::ThreadJoin(e) => walk(e, is_target, found),
            Value::TryAlloc { allocator, capacity, .. } => {
                walk(allocator, is_target, found);
                walk(capacity, is_target, found);
            }
            Value::Storage { receiver, index, value, .. } => {
                walk(receiver, is_target, found);
                walk(index, is_target, found);
                if let Some(v) = value {
                    walk(v, is_target, found);
                }
            }
            Value::Index(a, b, _, _)
            | Value::SliceAt(a, b, _)
            | Value::SliceIndex(a, b, _)
            | Value::SliceReadLe64(a, b, _)
            | Value::SliceCopy(a, b)
            | Value::Binary(_, _, a, b)
            | Value::TaskStep(a, b) => {
                walk(a, is_target, found);
                walk(b, is_target, found);
            }
            Value::SlicePart(a, b, c, _)
            | Value::SliceWithin(a, b, c, _)
            | Value::TaskSpawn { allocator: a, bytes: b, entry: c } => {
                walk(a, is_target, found);
                walk(b, is_target, found);
                walk(c, is_target, found);
            }
            Value::ThreadSpawn { target, entry } => {
                for op in target.operands() {
                    walk(op, is_target, found);
                }
                walk(entry, is_target, found);
            }
            Value::Aggregate(items)
            | Value::Signed(_, items)
            | Value::Float(_, items)
            | Value::Bits(_, _, items)
            | Value::BoxOp(_, _, items)
            | Value::Worker(_, items)
            | Value::Foreign(_, items) => {
                for item in items {
                    walk(item, is_target, found);
                }
            }
            Value::Host(_, place, args) => {
                if let Some(p) = place {
                    walk_place(p, is_target, found);
                }
                for arg in args {
                    walk(arg, is_target, found);
                }
            }
            Value::Call(_) => unreachable!(),
        }
    }
    fn walk_place<'a>(
        place: &'a Place,
        is_target: &dyn Fn(&InstanceCall) -> bool,
        found: &mut Option<&'a InstanceCall>,
    ) {
        for proj in &place.projections {
            if let Projection::Index { value, .. } = proj {
                walk(value, is_target, found);
            }
        }
    }
    walk(expr, is_target, &mut found);
    found
}

/// Recognize a strict tail call starting at `stmts[idx]`.
/// Returns `Some((call, end_idx_exclusive, expired_locals))` if `stmts[idx..end_idx]`
/// is a valid tail-call return with no post-call computation or cleanup.
fn match_tail_call<'a>(
    stmts: &'a [Stmt],
    idx: usize,
    result_ty: Ty,
    in_tail_block: bool,
    is_target: &dyn Fn(&InstanceCall) -> bool,
) -> Option<(&'a InstanceCall, usize, Vec<u32>)> {
    match &stmts[idx] {
        // Form 1: `return callee(args...)`
        Stmt::Return(Expr { kind: Value::Call(call), .. }, expired, _) if is_target(call) => {
            Some((call, idx + 1, expired.clone()))
        }
        // Form 2: For `Unit` functions, `callee(args...); Expire*; [return ()]`
        Stmt::Eval(Expr { kind: Value::Call(call), .. })
            if result_ty == Ty::Unit && is_target(call) =>
        {
            let mut end = idx + 1;
            let mut expired = Vec::new();
            while let Some(Stmt::Expire(ids)) = stmts.get(end) {
                expired.extend(ids.iter().copied());
                end += 1;
            }
            match stmts.get(end) {
                Some(Stmt::Return(Expr { kind: Value::Unit, .. }, ret_exp, _)) => {
                    expired.extend(ret_exp.iter().copied());
                    Some((call, end + 1, expired))
                }
                None if in_tail_block => Some((call, end, expired)),
                _ => None,
            }
        }
        // Form 3: `let tmp = callee(args...); Expire*; return tmp`
        Stmt::Set(tmp, Expr { kind: Value::Call(call), .. }) if is_target(call) => {
            let mut end = idx + 1;
            let mut expired = Vec::new();
            while let Some(Stmt::Expire(ids)) = stmts.get(end) {
                expired.extend(ids.iter().copied());
                end += 1;
            }
            if let Some(Stmt::Return(expr, ret_exp, _)) = stmts.get(end) {
                let returns_tmp = match &expr.kind {
                    Value::ReadPlace(p) | Value::Move { place: p, .. } => {
                        p.root == *tmp && p.projections.is_empty() && !p.pointer
                    }
                    _ => false,
                };
                if returns_tmp {
                    expired.extend(ret_exp.iter().copied());
                    expired.retain(|id| *id != *tmp);
                    return Some((call, end + 1, expired));
                }
            }
            None
        }
        _ => None,
    }
}

/// Detect whether `stmts[idx..]` is a recursive call blocked specifically by pending
/// cleanup/disposal (`late_disposals`: `Set(tmp, Call); Eval(discard); Return(tmp)` or
/// `Eval(Call); Eval(discard); Return(())`).
fn blocked_by_cleanup(stmts: &[Stmt], idx: usize, result_ty: Ty) -> bool {
    match &stmts[idx] {
        Stmt::Set(tmp, Expr { kind: Value::Call(_), .. }) => {
            let mut cursor = idx + 1;
            let mut saw_eval = false;
            while let Some(s) = stmts.get(cursor) {
                match s {
                    Stmt::Eval(_) | Stmt::Expire(_) => {
                        if matches!(s, Stmt::Eval(_)) {
                            saw_eval = true;
                        }
                        cursor += 1;
                    }
                    Stmt::Return(expr, _, _) if saw_eval => {
                        return match &expr.kind {
                            Value::ReadPlace(p) | Value::Move { place: p, .. } => {
                                p.root == *tmp && p.projections.is_empty() && !p.pointer
                            }
                            _ => false,
                        };
                    }
                    _ => return false,
                }
            }
            false
        }
        Stmt::Eval(Expr { kind: Value::Call(_), .. }) if result_ty == Ty::Unit => {
            let mut cursor = idx + 1;
            let mut saw_eval = false;
            while let Some(s) = stmts.get(cursor) {
                match s {
                    Stmt::Eval(_) | Stmt::Expire(_) => {
                        if matches!(s, Stmt::Eval(_)) {
                            saw_eval = true;
                        }
                        cursor += 1;
                    }
                    Stmt::Return(Expr { kind: Value::Unit, .. }, _, _) if saw_eval => return true,
                    _ => return false,
                }
            }
            saw_eval
        }
        _ => false,
    }
}

/// Whether `stmts[after..]` only exits cleanly with `Unit` (for `Unit` functions).
fn trailing_unit_exit(stmts: &[Stmt], after: usize, result_ty: Ty, in_tail_block: bool) -> bool {
    if result_ty != Ty::Unit {
        return false;
    }
    let mut cursor = after;
    while let Some(Stmt::Expire(_)) = stmts.get(cursor) {
        cursor += 1;
    }
    match stmts.get(cursor) {
        Some(Stmt::Return(Expr { kind: Value::Unit, .. }, _, _)) => true,
        None => in_tail_block,
        _ => false,
    }
}

struct ValidationInfo {
    tail_calls: usize,
    has_nested_loop_tail: bool,
}

/// Validate that every call to a target in `f.body` is a legal tail call.
/// Returns `Ok(ValidationInfo)` or a diagnostic pointing at the offending site.
fn validate_body(
    f: &Function,
    functions: &[Function],
    scc: &BTreeSet<FunctionId>,
    enforce_substitutions: bool,
) -> Result<ValidationInfo> {
    let shown = display_name(&f.name);
    let is_target = |c: &InstanceCall| scc.contains(&c.definition);
    let mut info = ValidationInfo {
        tail_calls: 0,
        has_nested_loop_tail: false,
    };

    fn check_block(
        stmts: &[Stmt],
        f: &Function,
        functions: &[Function],
        shown: &str,
        in_tail_block: bool,
        loop_depth: usize,
        is_target: &dyn Fn(&InstanceCall) -> bool,
        enforce_substitutions: bool,
        info: &mut ValidationInfo,
    ) -> Result<()> {
        let mut idx = 0;
        while idx < stmts.len() {
            if let Some((call, next_idx, _)) =
                match_tail_call(stmts, idx, f.result, in_tail_block, is_target)
            {
                // Ensure no recursive call inside the arguments of the tail call.
                for arg in &call.args {
                    if let Some(inner) = first_target_call(arg, is_target) {
                        let callee = display_name(&functions[inner.definition.0 as usize].name);
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(inner, &f.span),
                            format!(
                                "recursive call to `{callee}` inside an argument is not in tail position; `{shown}` is marked `tailrec` and requires every recursive call to return directly with no remaining work"
                            ),
                        ));
                    }
                }
                // Check frame-local borrow safety.
                if call.borrows_frame || call.args.iter().any(expr_has_stored_borrow) {
                    let callee = display_name(&functions[call.definition.0 as usize].name);
                    return Err(Diagnostic::new(
                        "W0401",
                        call_span(call, &f.span),
                        format!(
                            "tail-recursive call to `{callee}` borrows storage from `{shown}`'s current stack frame; pass borrowed values from the caller or pass owned/copied values instead"
                        ),
                    ));
                }
                // Check identical generic type substitutions around recursive edges.
                if enforce_substitutions {
                    let callee = &functions[call.definition.0 as usize];
                    if (!f.type_parameters.is_empty() || !callee.type_parameters.is_empty())
                        && (call.substitutions.len() != f.type_parameters.len()
                            || call
                                .substitutions
                                .iter()
                                .zip(&f.type_parameters)
                                .any(|(a, p)| *a != p.ty))
                    {
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(call, &f.span),
                            format!(
                                "polymorphic recursion requires identical type substitutions: `{shown}` reaches `{}` again with other type arguments than its own type parameters",
                                display_name(&callee.name)
                            ),
                        ));
                    }
                }
                info.tail_calls += 1;
                if loop_depth > 0 {
                    info.has_nested_loop_tail = true;
                }
                idx = next_idx;
                continue;
            }

            // Otherwise, check non-tail statements and recurse into control flow.
            match &stmts[idx] {
                Stmt::If(cond, yes, no) => {
                    if let Some(bad) = first_target_call(cond, is_target) {
                        let callee = display_name(&functions[bad.definition.0 as usize].name);
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(bad, &f.span),
                            format!(
                                "recursive call to `{callee}` in a branch condition is not in tail position; `{shown}` is marked `tailrec`"
                            ),
                        ));
                    }
                    let arm_tail = (idx + 1 == stmts.len() && in_tail_block)
                        || trailing_unit_exit(stmts, idx + 1, f.result, in_tail_block);
                    check_block(
                        yes,
                        f,
                        functions,
                        shown,
                        arm_tail,
                        loop_depth,
                        is_target,
                        enforce_substitutions,
                        info,
                    )?;
                    check_block(
                        no,
                        f,
                        functions,
                        shown,
                        arm_tail,
                        loop_depth,
                        is_target,
                        enforce_substitutions,
                        info,
                    )?;
                }
                Stmt::Match { value, arms } => {
                    if let Some(bad) = first_target_call(value, is_target) {
                        let callee = display_name(&functions[bad.definition.0 as usize].name);
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(bad, &f.span),
                            format!(
                                "recursive call to `{callee}` in a `match` value is not in tail position; `{shown}` is marked `tailrec`"
                            ),
                        ));
                    }
                    let arm_tail = (idx + 1 == stmts.len() && in_tail_block)
                        || trailing_unit_exit(stmts, idx + 1, f.result, in_tail_block);
                    for arm in arms {
                        check_block(
                            &arm.body,
                            f,
                            functions,
                            shown,
                            arm_tail,
                            loop_depth,
                            is_target,
                            enforce_substitutions,
                            info,
                        )?;
                    }
                }
                Stmt::While(cond, body, _) => {
                    if let Some(bad) = first_target_call(cond, is_target) {
                        let callee = display_name(&functions[bad.definition.0 as usize].name);
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(bad, &f.span),
                            format!(
                                "recursive call to `{callee}` in a loop condition is not in tail position; `{shown}` is marked `tailrec`"
                            ),
                        ));
                    }
                    check_block(
                        body,
                        f,
                        functions,
                        shown,
                        false,
                        loop_depth + 1,
                        is_target,
                        enforce_substitutions,
                        info,
                    )?;
                }
                Stmt::Set(_, expr) | Stmt::Eval(expr) => {
                    if let Some(bad) = first_target_call(expr, is_target) {
                        let callee = display_name(&functions[bad.definition.0 as usize].name);
                        let msg = if matches!(&expr.kind, Value::Call(c) if is_target(c))
                            && blocked_by_cleanup(stmts, idx, f.result)
                        {
                            format!(
                                "recursive call to `{callee}` cannot be a tail call because pending cleanup runs after it; close or scope owned values before the tail call"
                            )
                        } else {
                            format!(
                                "recursive call to `{callee}` is not in tail position; `{shown}` is marked `tailrec` and requires every recursive call to return directly with no remaining work"
                            )
                        };
                        return Err(Diagnostic::new("W0401", call_span(bad, &f.span), msg));
                    }
                }
                Stmt::StorePlace(_, place, _, expr) | Stmt::Replace(_, place, expr) => {
                    for proj in &place.projections {
                        if let Projection::Index { value, .. } = proj
                            && let Some(bad) = first_target_call(value, is_target)
                        {
                            let callee = display_name(&functions[bad.definition.0 as usize].name);
                            return Err(Diagnostic::new(
                                "W0401",
                                call_span(bad, &f.span),
                                format!(
                                    "recursive call to `{callee}` is not in tail position; `{shown}` is marked `tailrec`"
                                ),
                            ));
                        }
                    }
                    if let Some(bad) = first_target_call(expr, is_target) {
                        let callee = display_name(&functions[bad.definition.0 as usize].name);
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(bad, &f.span),
                            format!(
                                "recursive call to `{callee}` is not in tail position; `{shown}` is marked `tailrec`"
                            ),
                        ));
                    }
                }
                Stmt::Return(expr, _, _) => {
                    if let Some(bad) = first_target_call(expr, is_target) {
                        let callee = display_name(&functions[bad.definition.0 as usize].name);
                        return Err(Diagnostic::new(
                            "W0401",
                            call_span(bad, &f.span),
                            format!(
                                "recursive call to `{callee}` is not in tail position because work remains before returning; `{shown}` is marked `tailrec`"
                            ),
                        ));
                    }
                }
                Stmt::Expire(_) | Stmt::Break | Stmt::Continue | Stmt::Trap(_) => {}
            }
            idx += 1;
        }
        Ok(())
    }

    check_block(
        &f.body,
        f,
        functions,
        &shown,
        true,
        0,
        &is_target,
        enforce_substitutions,
        &mut info,
    )?;
    Ok(info)
}

/// Remap local IDs throughout a statement list, expression tree, or place.
fn remap_stmts(stmts: &mut [Stmt], map: &dyn Fn(u32) -> u32) {
    for stmt in stmts {
        match stmt {
            Stmt::Set(id, expr) => {
                *id = map(*id);
                remap_expr(expr, map);
            }
            Stmt::StorePlace(_, place, _, expr) => {
                remap_place(place, map);
                remap_expr(expr, map);
            }
            Stmt::Replace(id, place, expr) => {
                *id = map(*id);
                remap_place(place, map);
                remap_expr(expr, map);
            }
            Stmt::Eval(expr) => remap_expr(expr, map),
            Stmt::Return(expr, expired, _) => {
                remap_expr(expr, map);
                for id in expired {
                    *id = map(*id);
                }
            }
            Stmt::Expire(ids) => {
                for id in ids {
                    *id = map(*id);
                }
            }
            Stmt::If(cond, yes, no) => {
                remap_expr(cond, map);
                remap_stmts(yes, map);
                remap_stmts(no, map);
            }
            Stmt::While(cond, body, inv) => {
                remap_expr(cond, map);
                remap_stmts(body, map);
                for prop in &mut inv.scalar {
                    if let Ok(rewritten) = remap_prop(prop, map, false) {
                        *prop = rewritten;
                    }
                }
            }
            Stmt::Match { value, arms } => {
                remap_expr(value, map);
                for arm in arms {
                    if let Some(binding) = &mut arm.binding {
                        *binding = map(*binding);
                    }
                    remap_stmts(&mut arm.body, map);
                }
            }
            Stmt::Break | Stmt::Continue | Stmt::Trap(_) => {}
        }
    }
}

fn remap_place(place: &mut Place, map: &dyn Fn(u32) -> u32) {
    place.root = map(place.root);
    place.identity = map(place.identity);
    for proj in &mut place.projections {
        if let Projection::Index { value, .. } = proj {
            remap_expr(value, map);
        }
    }
}

fn remap_expr(expr: &mut Expr, map: &dyn Fn(u32) -> u32) {
    match &mut expr.kind {
        Value::Unit
        | Value::U64(_)
        | Value::Bool(_)
        | Value::StaticStr(_)
        | Value::Frozen(_)
        | Value::HostArgument(_)
        | Value::EntryConsole
        | Value::EntryInput
        | Value::EntryAllocator
        | Value::EntryHost(..)
        | Value::EmptyAlloc { .. }
        | Value::TaskWord
        | Value::InTask => {}
        Value::ReadPlace(p)
        | Value::Address(p)
        | Value::SliceOf(p, _)
        | Value::Read(p, _) => remap_place(p, map),
        Value::Move { slot, place } => {
            *slot = map(*slot);
            remap_place(place, map);
        }
        Value::Extract { wrapper, place } => {
            *wrapper = map(*wrapper);
            remap_place(place, map);
        }
        Value::Stored(p, e) | Value::Print(p, e, _) => {
            remap_place(p, map);
            remap_expr(e, map);
        }
        Value::Exchange(a, b) => {
            remap_place(a, map);
            remap_place(b, map);
        }
        Value::Compile(_, e)
        | Value::Discard(e)
        | Value::Sum { payload: e, .. }
        | Value::Repeat(e, _)
        | Value::Retag(e, _)
        | Value::Project(e, _)
        | Value::Deref(e, _)
        | Value::Part(e, _)
        | Value::SliceWhole(e, _)
        | Value::SliceLen(e)
        | Value::Widen(e)
        | Value::ProofUtf8(e)
        | Value::Not(e)
        | Value::TaskStatus(e)
        | Value::TaskFinish(e)
        | Value::Pause(e)
        | Value::ThreadJoin(e) => remap_expr(e, map),
        Value::TryAlloc { allocator, capacity, .. } => {
            remap_expr(allocator, map);
            remap_expr(capacity, map);
        }
        Value::Storage { receiver, index, value, .. } => {
            remap_expr(receiver, map);
            remap_expr(index, map);
            if let Some(v) = value {
                remap_expr(v, map);
            }
        }
        Value::Index(a, b, _, _)
        | Value::SliceAt(a, b, _)
        | Value::SliceIndex(a, b, _)
        | Value::SliceReadLe64(a, b, _)
        | Value::SliceCopy(a, b)
        | Value::Binary(_, _, a, b)
        | Value::TaskStep(a, b) => {
            remap_expr(a, map);
            remap_expr(b, map);
        }
        Value::SlicePart(a, b, c, _)
        | Value::SliceWithin(a, b, c, _)
        | Value::TaskSpawn { allocator: a, bytes: b, entry: c } => {
            remap_expr(a, map);
            remap_expr(b, map);
            remap_expr(c, map);
        }
        Value::ThreadSpawn { target, entry } => {
            match target {
                WorkerTarget::Dedicated(e) => remap_expr(e, map),
                WorkerTarget::Pool(pair) => {
                    remap_expr(&mut pair[0], map);
                    remap_expr(&mut pair[1], map);
                }
            }
            remap_expr(entry, map);
        }
        Value::Aggregate(items)
        | Value::Signed(_, items)
        | Value::Float(_, items)
        | Value::Bits(_, _, items)
        | Value::BoxOp(_, _, items)
        | Value::Worker(_, items)
        | Value::Foreign(_, items) => {
            for item in items {
                remap_expr(item, map);
            }
        }
        Value::Call(call) => {
            for arg in &mut call.args {
                remap_expr(arg, map);
            }
        }
        Value::Host(_, place, args) => {
            if let Some(p) = place {
                remap_place(p, map);
            }
            for arg in args {
                remap_expr(arg, map);
            }
        }
    }
}

fn remap_prop(prop: &Prop, map: &dyn Fn(u32) -> u32, resolve_old: bool) -> Result<Prop> {
    prop.rewrite(&mut |m| match m {
        Math::Binding(id) => Ok(Math::Binding(map(*id))),
        Math::OldBinding(id) => Ok(if resolve_old {
            Math::Binding(*id)
        } else {
            Math::OldBinding(*id)
        }),
        Math::Observe { root, function, before } => Ok(Math::Observe {
            root: if *before { *root } else { map(*root) },
            function: *function,
            before: *before,
        }),
        Math::Field { root, path, ty, before } => Ok(Math::Field {
            root: if *before || *root == super::contract::RESULT {
                *root
            } else {
                map(*root)
            },
            path: path.clone(),
            ty: *ty,
            before: *before,
        }),
        other => Ok(other.clone()),
    })
}

/// Whether `stmts` definitely exits on every control-flow path (never falls through).
fn always_exits(stmts: &[Stmt]) -> bool {
    let Some(last) = stmts.last() else {
        return false;
    };
    match last {
        Stmt::Return(..) | Stmt::Continue | Stmt::Break | Stmt::Trap(_) => true,
        Stmt::If(_, yes, no) => !no.is_empty() && always_exits(yes) && always_exits(no),
        Stmt::Match { arms, .. } => !arms.is_empty() && arms.iter().all(|a| always_exits(&a.body)),
        _ => false,
    }
}

/// Rewrite self-tail calls inside a function body into parameter updates + `Continue`
/// (or `jump_flag = true; Break` when inside nested `While` loops).
fn rewrite_self_block(
    stmts: Vec<Stmt>,
    self_def: FunctionId,
    result_ty: Ty,
    params: &[Ty],
    cur: &[u32],
    temps: &[u32],
    jump_flag: Option<u32>,
    in_tail_block: bool,
    loop_depth: usize,
    types: &Types,
) -> (Vec<Stmt>, bool) {
    let is_target = |c: &InstanceCall| c.definition == self_def;
    let mut out = Vec::with_capacity(stmts.len());
    let mut saw_nested_jump = false;
    let mut idx = 0;
    while idx < stmts.len() {
        if let Some((_, next_idx, expired)) =
            match_tail_call(&stmts, idx, result_ty, in_tail_block, &is_target)
        {
            // Extract owned `args` from the matched statement.
            let args = match &stmts[idx] {
                Stmt::Return(Expr { kind: Value::Call(c), .. }, ..)
                | Stmt::Eval(Expr { kind: Value::Call(c), .. })
                | Stmt::Set(_, Expr { kind: Value::Call(c), .. }) => c.args.clone(),
                _ => unreachable!(),
            };
            // Evaluate all arguments left-to-right into temporaries first (parallel update).
            for (k, arg) in args.into_iter().enumerate() {
                if params[k] == Ty::Unit {
                    out.push(Stmt::Eval(arg));
                } else {
                    out.push(Stmt::Set(temps[k], arg));
                }
            }
            for (k, &ty) in params.iter().enumerate() {
                if ty != Ty::Unit {
                    out.push(Stmt::Set(cur[k], move_or_read(temps[k], ty, true, types)));
                }
            }
            let cur_set: BTreeSet<u32> = cur.iter().copied().collect();
            let filtered: Vec<u32> = expired
                .into_iter()
                .filter(|id| !cur_set.contains(id))
                .collect();
            if !filtered.is_empty() {
                out.push(Stmt::Expire(filtered));
            }
            if loop_depth == 0 {
                out.push(Stmt::Continue);
            } else {
                let flag = jump_flag.expect("jump flag allocated for nested loop tail call");
                out.push(Stmt::Set(
                    flag,
                    Expr {
                        ty: Ty::Bool,
                        kind: Value::Bool(true),
                    },
                ));
                out.push(Stmt::Break);
                saw_nested_jump = true;
            }
            idx = next_idx;
            continue;
        }

        let arm_tail = (idx + 1 == stmts.len() && in_tail_block)
            || trailing_unit_exit(&stmts, idx + 1, result_ty, in_tail_block);
        let stmt = stmts[idx].clone();
        match stmt {
            Stmt::If(cond, yes, no) => {
                let (yes, j1) = rewrite_self_block(
                    yes,
                    self_def,
                    result_ty,
                    params,
                    cur,
                    temps,
                    jump_flag,
                    arm_tail,
                    loop_depth,
                    types,
                );
                let (no, j2) = rewrite_self_block(
                    no,
                    self_def,
                    result_ty,
                    params,
                    cur,
                    temps,
                    jump_flag,
                    arm_tail,
                    loop_depth,
                    types,
                );
                saw_nested_jump |= j1 || j2;
                out.push(Stmt::If(cond, yes, no));
            }
            Stmt::Match { value, arms } => {
                let mut new_arms = Vec::with_capacity(arms.len());
                for arm in arms {
                    let (body, j) = rewrite_self_block(
                        arm.body,
                        self_def,
                        result_ty,
                        params,
                        cur,
                        temps,
                        jump_flag,
                        arm_tail,
                        loop_depth,
                        types,
                    );
                    saw_nested_jump |= j;
                    new_arms.push(Arm {
                        payload: arm.payload,
                        binding: arm.binding,
                        body,
                    });
                }
                out.push(Stmt::Match {
                    value,
                    arms: new_arms,
                });
            }
            Stmt::While(cond, body, inv) => {
                let (body, inner_jump) = rewrite_self_block(
                    body,
                    self_def,
                    result_ty,
                    params,
                    cur,
                    temps,
                    jump_flag,
                    false,
                    loop_depth + 1,
                    types,
                );
                out.push(Stmt::While(cond, body, inv));
                if inner_jump {
                    let flag = jump_flag.expect("jump flag allocated");
                    let action = if loop_depth == 0 {
                        Stmt::Continue
                    } else {
                        saw_nested_jump = true;
                        Stmt::Break
                    };
                    out.push(Stmt::If(
                        Expr {
                            ty: Ty::Bool,
                            kind: Value::ReadPlace(plain_place(flag, Ty::Bool, true)),
                        },
                        vec![action],
                        Vec::new(),
                    ));
                }
            }
            other => out.push(other),
        }
        idx += 1;
    }
    (out, saw_nested_jump)
}

/// Lower a validated self-tail-recursive function `f` into a `While(true)` loop.
fn lower_self_function(f: &mut Function, has_nested_loop_tail: bool, types: &Types) -> Result<()> {
    let n = f.params.len();
    let self_def = f.definition;

    // 1. Allocate mutable shadow locals `cur[0..n]` and scratch `temps[0..n]`.
    let mut cur = Vec::with_capacity(n);
    for k in 0..n {
        let id = f.locals.len() as u32;
        let span = f.locals[k].span;
        f.locals.push(LogicalLocal {
            id,
            ty: f.params[k],
            mutable: true,
            span,
        });
        if let Some(name) = f.local_names.get(&(k as u32)).cloned() {
            f.local_names.insert(id, name);
        }
        if f.addressed.remove(&(k as u32)) {
            f.addressed.insert(id);
        }
        cur.push(id);
    }
    let mut temps = Vec::with_capacity(n);
    for k in 0..n {
        let id = f.locals.len() as u32;
        f.locals.push(LogicalLocal {
            id,
            ty: f.params[k],
            mutable: true,
            span: None,
        });
        temps.push(id);
    }
    let jump_flag = if has_nested_loop_tail {
        let id = f.locals.len() as u32;
        f.locals.push(LogicalLocal {
            id,
            ty: Ty::Bool,
            mutable: true,
            span: None,
        });
        Some(id)
    } else {
        None
    };

    // 2. Remap all references to entry parameters `0..n` inside the body to `cur[0..n]`.
    let map_param = |id: u32| {
        if (id as usize) < n {
            cur[id as usize]
        } else {
            id
        }
    };
    let mut body = std::sync::Arc::make_mut(&mut f.body).clone();
    remap_stmts(&mut body, &map_param);
    if let Some(arms) = &mut f.layout_arms {
        for arm in std::sync::Arc::make_mut(arms) {
            remap_expr(&mut arm.test, &map_param);
        }
    }
    f.steps = f.steps.iter().map(|&id| map_param(id)).collect();
    f.overwrites = f.overwrites.iter().map(|&id| map_param(id)).collect();

    // 3. Rewrite all self-tail calls into parallel temp updates + Continue (or jump_flag + Break).
    let (mut loop_body, _) = rewrite_self_block(
        body,
        self_def,
        f.result,
        &f.params,
        &cur,
        &temps,
        jump_flag,
        true,
        0,
        types,
    );
    if let Some(flag) = jump_flag {
        loop_body.insert(
            0,
            Stmt::Set(
                flag,
                Expr {
                    ty: Ty::Bool,
                    kind: Value::Bool(false),
                },
            ),
        );
    }
    // For Unit functions, a base-case path falling off the end must return (), not loop forever.
    if f.result == Ty::Unit && !always_exits(&loop_body) {
        loop_body.push(Stmt::Return(
            Expr {
                ty: Ty::Unit,
                kind: Value::Unit,
            },
            Vec::new(),
            None,
        ));
    }

    // 4. Build loop invariants for contracted scalar functions.
    let mut invariants = Invariants::default();
    if let Some(contract) = &mut f.contract
        && contract.memory.is_none()
        && contract.record.is_none()
    {
        invariants.at = Some(f.span);
        for clause in contract.requires.iter().chain(&contract.assumed) {
            invariants
                .scalar
                .push(remap_prop(&clause.value, &map_param, false)?);
        }
        for clause in std::mem::take(&mut contract.tail_invariants) {
            invariants
                .scalar
                .push(remap_prop(&clause.value, &map_param, true)?);
        }
    }

    // 5. Assemble entry prologue + `While(true)` loop.
    let mut new_body = Vec::with_capacity(n + 1);
    for k in 0..n {
        if f.params[k] != Ty::Unit {
            new_body.push(Stmt::Set(
                cur[k],
                move_or_read(k as u32, f.params[k], false, types),
            ));
        }
    }
    new_body.push(Stmt::While(
        Expr {
            ty: Ty::Bool,
            kind: Value::Bool(true),
        },
        loop_body,
        invariants,
    ));

    f.body = new_body.into();
    f.calls.retain(|edge| edge.definition != self_def);
    Ok(())
}

/// Phase 1 entry point: validate all `tailrec` functions (self and mutual) and
/// lower self-tail-recursive functions (both `tailrec` and eligible automatic
/// self-TCO candidates) into explicit loops in `logical_body::Program`.
pub(super) fn check_and_lower_self(
    program: &mut Program,
    proof_views: &BTreeMap<u32, std::ops::Range<usize>>,
) -> Result<()> {
    let count = program.functions.len();
    let def_to_idx: BTreeMap<FunctionId, usize> = program
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.definition, i))
        .collect();
    let edges: Vec<Vec<usize>> = program
        .functions
        .iter()
        .map(|f| {
            if f.unchecked || f.required {
                Vec::new()
            } else {
                f.calls
                    .iter()
                    .filter_map(|e| def_to_idx.get(&e.definition).copied())
                    .collect()
            }
        })
        .collect();
    let comp = super::call_graph::components(&edges);
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, &c) in comp.iter().enumerate() {
        members.entry(c).or_default().push(i);
    }

    // First pass: validate all `tailrec` functions and identify self-loop lowering targets.
    let mut self_lower: Vec<(usize, bool)> = Vec::new();
    for i in 0..count {
        let f = &program.functions[i];
        if f.unchecked || f.required {
            continue;
        }
        let scc_indices = &members[&comp[i]];
        let is_self = edges[i].contains(&i);
        let is_recursive = scc_indices.len() > 1 || is_self;

        if let Some(span) = f.tailrec.clone() {
            let shown = display_name(&f.name);
            if f.definition == program.main {
                return Err(Diagnostic::new(
                    "W0401",
                    span,
                    "`main` cannot be marked `tailrec`",
                ));
            }
            if f.suspends {
                return Err(Diagnostic::new(
                    "W0401",
                    span,
                    format!("`{shown}` is `suspends` and cannot be marked `tailrec`"),
                ));
            }
            if !is_recursive {
                return Err(Diagnostic::new(
                    "W0401",
                    span,
                    format!("`{shown}` is marked `tailrec` but makes no recursive call"),
                ));
            }
            // Mutual recursion requires every function in the SCC to be `tailrec`.
            for &peer in scc_indices {
                if program.functions[peer].tailrec.is_none() {
                    let peer_name = display_name(&program.functions[peer].name);
                    return Err(Diagnostic::new(
                        "W0401",
                        span,
                        format!(
                            "`{shown}` is `tailrec`, so mutual recursion through `{peer_name}` requires `{peer_name}` to also be marked `tailrec`"
                        ),
                    ));
                }
            }
            let scc_defs: BTreeSet<FunctionId> = scc_indices
                .iter()
                .map(|&j| program.functions[j].definition)
                .collect();
            let info = validate_body(f, &program.functions, &scc_defs, true)?;
            if info.tail_calls == 0 {
                return Err(Diagnostic::new(
                    "W0401",
                    span,
                    format!("`{shown}` is marked `tailrec` but makes no recursive call"),
                ));
            }
            if scc_indices.len() == 1 {
                self_lower.push((i, info.has_nested_loop_tail));
            } else {
                // Mutual `tailrec`: header `invariant` is only supported on self-`tailrec`.
                if let Some(contract) = &f.contract
                    && !contract.tail_invariants.is_empty()
                {
                    return Err(Diagnostic::new(
                        "W0401",
                        contract.tail_invariants[0].span.clone(),
                        format!(
                            "`invariant` on `{shown}` is only supported on self-recursive `tailrec` functions"
                        ),
                    ));
                }
            }
        } else if is_self
            && scc_indices.len() == 1
            && f.definition != program.main
            && !f.params.is_empty()
            && !f.suspends
            && !f.const_fn
            && f.contract.is_none()
            && !f.derived
            && !f.name.starts_with("#constant")
            && !proof_views.contains_key(&f.definition.0)
        {
            // Automatic self-tail-call elimination for straightforward eligible functions.
            let mut scc_defs = BTreeSet::new();
            scc_defs.insert(f.definition);
            if let Ok(info) = validate_body(f, &program.functions, &scc_defs, true)
                && info.tail_calls > 0
                && !info.has_nested_loop_tail
            {
                self_lower.push((i, false));
            }
        }
    }

    // Second pass: perform self-loop lowering.
    for (i, has_nested_loop_tail) in self_lower {
        let f = &mut program.functions[i];
        lower_self_function(f, has_nested_loop_tail, &program.types)?;
    }

    Ok(())
}

// ============================================================================
// Phase 2: Mutually recursive `tailrec` SCC dispatch-loop lowering on Plan
// ============================================================================

/// Collect all concrete `call.instance` targets from a statement block.
fn collect_instance_calls(stmts: &[Stmt], out: &mut Vec<usize>) {
    for stmt in stmts {
        match stmt {
            Stmt::Set(_, e) | Stmt::Eval(e) | Stmt::Return(e, ..) => {
                collect_expr_instance_calls(e, out);
            }
            Stmt::StorePlace(_, p, _, e) | Stmt::Replace(_, p, e) => {
                for proj in &p.projections {
                    if let Projection::Index { value, .. } = proj {
                        collect_expr_instance_calls(value, out);
                    }
                }
                collect_expr_instance_calls(e, out);
            }
            Stmt::If(c, yes, no) => {
                collect_expr_instance_calls(c, out);
                collect_instance_calls(yes, out);
                collect_instance_calls(no, out);
            }
            Stmt::While(c, body, _) => {
                collect_expr_instance_calls(c, out);
                collect_instance_calls(body, out);
            }
            Stmt::Match { value, arms } => {
                collect_expr_instance_calls(value, out);
                for arm in arms {
                    collect_instance_calls(&arm.body, out);
                }
            }
            Stmt::Expire(_) | Stmt::Break | Stmt::Continue | Stmt::Trap(_) => {}
        }
    }
}

fn collect_expr_instance_calls(expr: &Expr, out: &mut Vec<usize>) {
    visit_expr_values(expr, &mut |v| {
        if let Value::Call(call) = v
            && let Some(inst) = call.instance
        {
            let idx = inst as usize;
            if !out.contains(&idx) {
                out.push(idx);
            }
        }
    });
}

struct ArmLayout {
    /// Non-unit `(original_param_index, ty)` pairs in parameter order.
    non_unit: Vec<(usize, Ty)>,
    /// Payload type of this arm in `TailState` (`Unit`, single `Ty`, or synthetic record `Ty`).
    payload_ty: Ty,
    /// Temporary locals in the dispatch function used to evaluate arguments when jumping to this arm.
    temps: Vec<u32>,
}

fn pack_payload(
    arm: &ArmLayout,
    values: Vec<Expr>,
    types: &Types,
    eval_prefix: &mut Vec<Stmt>,
) -> Expr {
    let mut packed = Vec::with_capacity(arm.non_unit.len());
    let mut non_unit_iter = arm.non_unit.iter().peekable();
    for (param_idx, expr) in values.into_iter().enumerate() {
        if non_unit_iter.peek().is_some_and(|&&(idx, _)| idx == param_idx) {
            non_unit_iter.next();
            packed.push(expr);
        } else {
            eval_prefix.push(Stmt::Eval(expr));
        }
    }
    match packed.len() {
        0 => Expr {
            ty: Ty::Unit,
            kind: Value::Unit,
        },
        1 => packed.into_iter().next().unwrap(),
        _ => {
            let _ = types;
            Expr {
                ty: arm.payload_ty,
                kind: Value::Aggregate(packed),
            }
        }
    }
}

fn rewrite_mutual_block(
    stmts: Vec<Stmt>,
    result_ty: Ty,
    state_local: u32,
    state_ty: Ty,
    jump_flag: Option<u32>,
    scc_map: &BTreeMap<u32, usize>,
    arm_layouts: &[ArmLayout],
    in_tail_block: bool,
    loop_depth: usize,
    types: &Types,
) -> (Vec<Stmt>, bool) {
    let is_target = |c: &InstanceCall| c.instance.is_some_and(|id| scc_map.contains_key(&id));
    let mut out = Vec::with_capacity(stmts.len());
    let mut saw_nested_jump = false;
    let mut idx = 0;

    while idx < stmts.len() {
        if let Some((call, next_idx, expired)) =
            match_tail_call(&stmts, idx, result_ty, in_tail_block, &is_target)
        {
            let target_arm = scc_map[&call.instance.unwrap()];
            let layout = &arm_layouts[target_arm];
            let args = match &stmts[idx] {
                Stmt::Return(Expr { kind: Value::Call(c), .. }, ..)
                | Stmt::Eval(Expr { kind: Value::Call(c), .. })
                | Stmt::Set(_, Expr { kind: Value::Call(c), .. }) => c.args.clone(),
                _ => unreachable!(),
            };
            // Evaluate all arguments left-to-right into this target arm's scratch temporaries.
            let mut slot = 0usize;
            for (param_idx, arg) in args.into_iter().enumerate() {
                if layout
                    .non_unit
                    .get(slot)
                    .is_some_and(|&(idx, _)| idx == param_idx)
                {
                    out.push(Stmt::Set(layout.temps[slot], arg));
                    slot += 1;
                } else {
                    out.push(Stmt::Eval(arg));
                }
            }
            // Build `TailState::Arm(payload)` from the temporaries.
            let payload = match layout.non_unit.len() {
                0 => Expr {
                    ty: Ty::Unit,
                    kind: Value::Unit,
                },
                1 => move_or_read(layout.temps[0], layout.non_unit[0].1, true, types),
                _ => Expr {
                    ty: layout.payload_ty,
                    kind: Value::Aggregate(
                        layout
                            .temps
                            .iter()
                            .zip(&layout.non_unit)
                            .map(|(&tmp, &(_, ty))| move_or_read(tmp, ty, true, types))
                            .collect(),
                    ),
                },
            };
            out.push(Stmt::Set(
                state_local,
                Expr {
                    ty: state_ty,
                    kind: Value::Sum {
                        arm: target_arm as u8,
                        payload: Box::new(payload),
                    },
                },
            ));
            if !expired.is_empty() {
                out.push(Stmt::Expire(expired));
            }
            if loop_depth == 0 {
                out.push(Stmt::Continue);
            } else {
                let flag = jump_flag.expect("jump flag allocated for nested loop mutual tail call");
                out.push(Stmt::Set(
                    flag,
                    Expr {
                        ty: Ty::Bool,
                        kind: Value::Bool(true),
                    },
                ));
                out.push(Stmt::Break);
                saw_nested_jump = true;
            }
            idx = next_idx;
            continue;
        }

        let arm_tail = (idx + 1 == stmts.len() && in_tail_block)
            || trailing_unit_exit(&stmts, idx + 1, result_ty, in_tail_block);
        let stmt = stmts[idx].clone();
        match stmt {
            Stmt::If(cond, yes, no) => {
                let (yes, j1) = rewrite_mutual_block(
                    yes,
                    result_ty,
                    state_local,
                    state_ty,
                    jump_flag,
                    scc_map,
                    arm_layouts,
                    arm_tail,
                    loop_depth,
                    types,
                );
                let (no, j2) = rewrite_mutual_block(
                    no,
                    result_ty,
                    state_local,
                    state_ty,
                    jump_flag,
                    scc_map,
                    arm_layouts,
                    arm_tail,
                    loop_depth,
                    types,
                );
                saw_nested_jump |= j1 || j2;
                out.push(Stmt::If(cond, yes, no));
            }
            Stmt::Match { value, arms } => {
                let mut new_arms = Vec::with_capacity(arms.len());
                for arm in arms {
                    let (body, j) = rewrite_mutual_block(
                        arm.body,
                        result_ty,
                        state_local,
                        state_ty,
                        jump_flag,
                        scc_map,
                        arm_layouts,
                        arm_tail,
                        loop_depth,
                        types,
                    );
                    saw_nested_jump |= j;
                    new_arms.push(Arm {
                        payload: arm.payload,
                        binding: arm.binding,
                        body,
                    });
                }
                out.push(Stmt::Match {
                    value,
                    arms: new_arms,
                });
            }
            Stmt::While(cond, body, inv) => {
                let (body, inner_jump) = rewrite_mutual_block(
                    body,
                    result_ty,
                    state_local,
                    state_ty,
                    jump_flag,
                    scc_map,
                    arm_layouts,
                    false,
                    loop_depth + 1,
                    types,
                );
                out.push(Stmt::While(cond, body, inv));
                if inner_jump {
                    let flag = jump_flag.expect("jump flag allocated");
                    let action = if loop_depth == 0 {
                        Stmt::Continue
                    } else {
                        saw_nested_jump = true;
                        Stmt::Break
                    };
                    out.push(Stmt::If(
                        Expr {
                            ty: Ty::Bool,
                            kind: Value::ReadPlace(plain_place(flag, Ty::Bool, true)),
                        },
                        vec![action],
                        Vec::new(),
                    ));
                }
            }
            other => out.push(other),
        }
        idx += 1;
    }
    (out, saw_nested_jump)
}

/// Detect whether any intra-SCC tail call in `stmts` occurs inside a `Stmt::While`.
fn has_nested_loop_instance_tail(
    stmts: &[Stmt],
    scc_map: &BTreeMap<u32, usize>,
    in_loop: bool,
) -> bool {
    for stmt in stmts {
        match stmt {
            Stmt::Set(_, e) | Stmt::Eval(e) | Stmt::Return(e, ..) if in_loop => {
                let mut found = false;
                visit_expr_values(e, &mut |v| {
                    if let Value::Call(c) = v
                        && c.instance.is_some_and(|id| scc_map.contains_key(&id))
                    {
                        found = true;
                    }
                });
                if found {
                    return true;
                }
            }
            Stmt::If(_, yes, no) => {
                if has_nested_loop_instance_tail(yes, scc_map, in_loop)
                    || has_nested_loop_instance_tail(no, scc_map, in_loop)
                {
                    return true;
                }
            }
            Stmt::Match { arms, .. } => {
                if arms
                    .iter()
                    .any(|arm| has_nested_loop_instance_tail(&arm.body, scc_map, in_loop))
                {
                    return true;
                }
            }
            Stmt::While(_, body, _) => {
                if has_nested_loop_instance_tail(body, scc_map, true) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Phase 2 entry point: lower every mutually recursive `tailrec` SCC in `plan.instances`
/// into a shared dispatch loop with constant-stack forwarding stubs.
pub(super) fn lower_mutual(plan: &mut Plan) -> Result<()> {
    let count = plan.instances.len();
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (i, inst) in plan.instances.iter().enumerate() {
        collect_instance_calls(&inst.function.body, &mut edges[i]);
        edges[i].retain(|&to| to < count);
    }
    let comp = super::call_graph::components(&edges);
    let mut components: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, &c) in comp.iter().enumerate() {
        components.entry(c).or_default().push(i);
    }

    let mut sccs: Vec<Vec<usize>> = components
        .into_values()
        .filter(|members| {
            members.len() >= 2
                && members
                    .iter()
                    .all(|&idx| plan.instances[idx].function.tailrec.is_some())
        })
        .collect();
    // Deterministic ordering by smallest instance index.
    sccs.sort_by_key(|m| m[0]);

    for (scc_ordinal, members) in sccs.into_iter().enumerate() {
        let ret_ty = plan.instances[members[0]].function.result;
        if members
            .iter()
            .any(|&idx| plan.instances[idx].function.result != ret_ty)
        {
            return Err(Diagnostic::new(
                "W0401",
                plan.instances[members[0]]
                    .function
                    .tailrec
                    .clone()
                    .unwrap_or(0..0),
                "mutually recursive `tailrec` functions must share the same return type",
            ));
        }

        // Map concrete instance index -> SCC arm ordinal `0..K`.
        let scc_map: BTreeMap<u32, usize> = members
            .iter()
            .enumerate()
            .map(|(arm, &inst_idx)| (inst_idx as u32, arm))
            .collect();

        // Build per-arm payload types and synthetic `TailState` sum type.
        let mut arm_payload_tys = Vec::with_capacity(members.len());
        let mut non_units: Vec<Vec<(usize, Ty)>> = Vec::with_capacity(members.len());
        for &inst_idx in &members {
            let f = &plan.instances[inst_idx].function;
            let nu: Vec<(usize, Ty)> = f
                .params
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, ty)| *ty != Ty::Unit)
                .collect();
            let payload_ty = match nu.len() {
                0 => Ty::Unit,
                1 => nu[0].1,
                _ => plan
                    .types
                    .tail_state_record(nu.iter().map(|&(_, ty)| ty).collect())?,
            };
            arm_payload_tys.push(payload_ty);
            non_units.push(nu);
        }
        let state_ty = plan.types.tail_state_sum(arm_payload_tys.clone())?;

        // Build the shared dispatch function.
        let dispatch_idx = plan.instances.len() as u32;
        let dispatch_def = FunctionId(plan.definitions.len() as u32);
        let dispatch_name = format!("tailrec#dispatch#{scc_ordinal}");
        let mut dispatch_locals: Vec<LogicalLocal> = Vec::new();
        let mut dispatch_addressed: BTreeSet<u32> = BTreeSet::new();
        let mut dispatch_steps: BTreeSet<u32> = BTreeSet::new();
        let mut dispatch_overwrites: BTreeSet<u32> = BTreeSet::new();
        let mut dispatch_limits: Vec<Ty> = Vec::new();
        let mut total_checks: u32 = 0;

        // Local 0: entry parameter `init_state: TailState`
        dispatch_locals.push(LogicalLocal {
            id: 0,
            ty: state_ty,
            mutable: false,
            span: None,
        });
        // Local 1: loop-carried mutable `state: TailState`
        let state_local = 1u32;
        dispatch_locals.push(LogicalLocal {
            id: state_local,
            ty: state_ty,
            mutable: true,
            span: None,
        });
        // Optional Local 2: `jump_flag: Bool` if any member tail-calls from inside a nested loop.
        let needs_jump_flag = members
            .iter()
            .any(|&idx| has_nested_loop_instance_tail(&plan.instances[idx].function.body, &scc_map, false));
        let jump_flag = if needs_jump_flag {
            let id = dispatch_locals.len() as u32;
            dispatch_locals.push(LogicalLocal {
                id,
                ty: Ty::Bool,
                mutable: true,
                span: None,
            });
            Some(id)
        } else {
            None
        };

        // Allocate scratch temporaries for each target arm.
        let mut arm_layouts = Vec::with_capacity(members.len());
        for (arm, nu) in non_units.into_iter().enumerate() {
            let mut temps = Vec::with_capacity(nu.len());
            for &(_, ty) in &nu {
                let id = dispatch_locals.len() as u32;
                dispatch_locals.push(LogicalLocal {
                    id,
                    ty,
                    mutable: true,
                    span: None,
                });
                temps.push(id);
            }
            arm_layouts.push(ArmLayout {
                non_unit: nu,
                payload_ty: arm_payload_tys[arm],
                temps,
            });
        }

        // Build each match arm by remapping and rewriting member `k`'s body.
        let mut match_arms = Vec::with_capacity(members.len());
        let first_span = plan.instances[members[0]].function.span;
        let first_module = plan.instances[members[0]].function.module;
        let all_pure = members.iter().all(|&idx| plan.instances[idx].function.pure);

        for (arm_idx, &inst_idx) in members.iter().enumerate() {
            let f = &plan.instances[inst_idx].function;
            let offset = dispatch_locals.len() as u32;
            for local in &f.locals {
                let shifted = offset + local.id;
                dispatch_locals.push(LogicalLocal {
                    id: shifted,
                    ty: local.ty,
                    mutable: local.mutable || (local.id as usize) < f.params.len(),
                    span: local.span,
                });
            }
            for &id in &f.addressed {
                dispatch_addressed.insert(offset + id);
            }
            for &id in &f.steps {
                dispatch_steps.insert(offset + id);
            }
            for &id in &f.overwrites {
                dispatch_overwrites.insert(offset + id);
            }
            for &t in &f.element_limits {
                if !dispatch_limits.contains(&t) {
                    dispatch_limits.push(t);
                }
            }
            total_checks = total_checks.saturating_add(f.checks);

            let layout = &arm_layouts[arm_idx];
            let mut arm_prefix = Vec::new();
            let binding = match layout.non_unit.len() {
                0 => None,
                1 => Some(offset + layout.non_unit[0].0 as u32),
                _ => {
                    let pack_id = dispatch_locals.len() as u32;
                    dispatch_locals.push(LogicalLocal {
                        id: pack_id,
                        ty: layout.payload_ty,
                        mutable: false,
                        span: None,
                    });
                    // Unpack fields of the tuple record into this member's parameter locals.
                    for (field_ord, &(param_idx, ty)) in layout.non_unit.iter().enumerate() {
                        let field_place = Place {
                            root: pack_id,
                            identity: pack_id,
                            root_ty: layout.payload_ty,
                            ty,
                            pointer: false,
                            mutable: false,
                            projections: vec![Projection::Field {
                                ordinal: field_ord as u32,
                            }],
                        };
                        let kind = if plan.types.properties(ty).copy || matches!(ty, Ty::Borrow { .. })
                        {
                            Value::ReadPlace(field_place)
                        } else {
                            Value::Move {
                                slot: pack_id,
                                place: field_place,
                            }
                        };
                        arm_prefix.push(Stmt::Set(
                            offset + param_idx as u32,
                            Expr { ty, kind },
                        ));
                    }
                    Some(pack_id)
                }
            };
            // Initialize any Unit parameter locals cleanly.
            for (param_idx, &ty) in f.params.iter().enumerate() {
                if ty == Ty::Unit {
                    arm_prefix.push(Stmt::Set(
                        offset + param_idx as u32,
                        Expr {
                            ty: Ty::Unit,
                            kind: Value::Unit,
                        },
                    ));
                }
            }

            let mut remapped_body = f.body.as_ref().clone();
            remap_stmts(&mut remapped_body, &|id| offset + id);
            let (mut rewritten, _) = rewrite_mutual_block(
                remapped_body,
                ret_ty,
                state_local,
                state_ty,
                jump_flag,
                &scc_map,
                &arm_layouts,
                true,
                0,
                &plan.types,
            );
            if ret_ty == Ty::Unit && !always_exits(&rewritten) {
                rewritten.push(Stmt::Return(
                    Expr {
                        ty: Ty::Unit,
                        kind: Value::Unit,
                    },
                    Vec::new(),
                    None,
                ));
            }
            arm_prefix.extend(rewritten);
            match_arms.push(Arm {
                payload: layout.payload_ty,
                binding,
                body: arm_prefix,
            });
        }

        // Assemble dispatch function body:
        //   state = move init_state
        //   while true:
        //     [jump_flag = false]
        //     match move state: ...
        let mut loop_body = Vec::new();
        if let Some(flag) = jump_flag {
            loop_body.push(Stmt::Set(
                flag,
                Expr {
                    ty: Ty::Bool,
                    kind: Value::Bool(false),
                },
            ));
        }
        loop_body.push(Stmt::Match {
            value: move_or_read(state_local, state_ty, true, &plan.types),
            arms: match_arms,
        });
        let dispatch_body = vec![
            Stmt::Set(
                state_local,
                move_or_read(0, state_ty, false, &plan.types),
            ),
            Stmt::While(
                Expr {
                    ty: Ty::Bool,
                    kind: Value::Bool(true),
                },
                loop_body,
                Invariants::default(),
            ),
        ];

        let dispatch_fn = Function {
            const_fn: false,
            derived: true,
            definition: dispatch_def,
            type_parameters: Vec::new(),
            outputs: None,
            scalar_premises: None,
            calls: Vec::new(),
            contract: None,
            name: dispatch_name.clone(),
            checked_nodes: 0,
            checks: total_checks,
            params: vec![state_ty],
            result: ret_ty,
            locals: dispatch_locals,
            local_names: BTreeMap::new(),
            body: dispatch_body.into(),
            addressed: dispatch_addressed,
            element_limits: dispatch_limits,
            layout_arms: None,
            required: false,
            unchecked: false,
            nopanic: None,
            tailrec: None,
            module: first_module,
            pure: all_pure,
            suspends: false,
            steps: dispatch_steps,
            overwrites: dispatch_overwrites,
            call_spans: Vec::new(),
            span: first_span,
        };
        plan.definitions.push(Definition {
            name: dispatch_name,
            checked_nodes: 0,
            checks: total_checks,
        });
        plan.instances.push(Instance {
            definition: dispatch_def,
            arguments: Vec::new(),
            function: dispatch_fn,
        });

        // Replace each SCC member's body with a forwarding stub to `dispatch_idx`.
        for (arm_idx, &inst_idx) in members.iter().enumerate() {
            let layout = &arm_layouts[arm_idx];
            let f = &mut plan.instances[inst_idx].function;
            let param_count = f.params.len();
            let mut stub_body = Vec::new();
            let param_exprs: Vec<Expr> = f
                .params
                .iter()
                .enumerate()
                .map(|(k, &ty)| move_or_read(k as u32, ty, false, &plan.types))
                .collect();
            let payload = pack_payload(layout, param_exprs, &plan.types, &mut stub_body);
            let init_state = Expr {
                ty: state_ty,
                kind: Value::Sum {
                    arm: arm_idx as u8,
                    payload: Box::new(payload),
                },
            };
            stub_body.push(Stmt::Return(
                Expr {
                    ty: ret_ty,
                    kind: Value::Call(InstanceCall {
                        definition: dispatch_def,
                        instance: Some(dispatch_idx),
                        contract_site: None,
                        substitutions: Vec::new(),
                        args: vec![init_state],
                        result: ret_ty,
                        borrows_frame: false,
                        at: (f.span.0 as u32, f.span.1 as u32),
                    }),
                },
                Vec::new(),
                None,
            ));
            f.locals.truncate(param_count);
            f.addressed.clear();
            f.steps.clear();
            f.overwrites.clear();
            f.layout_arms = None;
            f.body = stub_body.into();
        }
    }

    Ok(())
}
