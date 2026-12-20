//! Records that hold `&` references. What must hold: such a value keeps everything it was made
//! from lent for as long as it, a copy of it, or anything read out of it is in use; it is never
//! stored, never pointed at, and never returned past what it borrows.
use crate::diagnostic::Diagnostic;
const PRELUDE: &str = "type Point:\n    x: U64\n    y: U64\n\ntype Seen<'a>:\n    point: &'a Point\n    n: U64\n\nfn sum(seen: Seen) -> U64:\n    let point = seen.point\n    return point.x + point.y + seen.n\n\nfn bump(point: &mut Point):\n    point.x += 1\n\nfn make(point: &Point) -> Seen:\n    return Seen(point, 2)\n\nfn find(point: &Point, n: U64) -> Result<Seen, U64>:\n    if n > 9:\n        return Err(n)\n    return Ok(Seen(point, n))\n\n";
const LENT: &str = "this value is lent";
fn checked(body: &str) -> Result<(), Diagnostic> {
    let source = format!("{PRELUDE}{body}\nfn main(console: Console<Write>):\n    return\n");
    let logical = super::check::program(&super::parse(&source)?)?; super::instances::prepare(logical)?; Ok(())
}
fn refused(body: &str, why: &str) { let message = checked(body).expect_err(body).message.to_string(); assert!(message.contains(why), "{body}: {message}"); }
#[test]
fn a_view_is_made_copied_read_passed_and_returned() {
    checked("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    let again = seen\n    let first = sum(seen) + sum(again)\n    bump(&mut point)\n    return first + sum(Seen(&point, 1))\n").unwrap();
    checked("fn run(point: &Point) -> Seen:\n    let seen = Seen(point, 2)\n    return seen\n").unwrap();
    checked("fn run(seen: Seen) -> Seen:\n    return Seen(seen.point, seen.n + 1)\n").unwrap();
    checked("fn run(seen: Seen) -> &Point:\n    return seen.point\n").unwrap();
    checked("fn run() -> U64:\n    let point = Point(3, 4)\n    let mut seen = make(&point)\n    seen.n = 7\n    seen.n += 1\n    return sum(seen)\n").unwrap();
    checked("fn run() -> U64:\n    let point = Point(3, 4)\n    match find(&point, 3):\n        Ok(seen):\n            return sum(seen)\n        Err(code):\n            return code\n").unwrap();
    checked("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run() -> U64:\n    let point = Point(3, 4)\n    let holder = Holder(Seen(&point, 1), 2)\n    return sum(holder.seen) + holder.count\n").unwrap();
    checked("fn run() -> U64:\n    let point = Point(3, 4)\n    let pair = .{count: 2, seen: Seen(&point, 1)}\n    return sum(pair.seen) + pair.count\n").unwrap();
    checked("type Slice<'a, T>:\n    item: &'a T\n    n: U64\n\nfn head<T>(slice: Slice<T>) -> &T:\n    return slice.item\n\nfn run() -> U64:\n    let point = Point(3, 4)\n    let slice: Slice<Point> = Slice(&point, 1)\n    let inner = head(slice)\n    return inner.x\n").unwrap();
    checked("impl Seen:\n    fn total(self: Seen) -> U64:\n        return sum(self)\n\nfn run() -> U64:\n    let point = Point(3, 4)\n    return Seen(&point, 1).total()\n").unwrap();
}
#[test]
fn what_a_view_borrows_stays_lent_while_the_view_is_in_use() {
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    bump(&mut point)\n    return sum(seen)\n", LENT);
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    point.x = 9\n    return sum(seen)\n", LENT);
    // A copy, a reference read out of it, a record or a sum around it, and a view made from it by a call.
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    let again = seen\n    bump(&mut point)\n    return sum(again)\n", LENT);
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    let inner = seen.point\n    bump(&mut point)\n    return inner.x\n", LENT);
    refused("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run() -> U64:\n    let mut point = Point(3, 4)\n    let holder = Holder(Seen(&point, 1), 2)\n    bump(&mut point)\n    return holder.count\n", LENT);
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let pair = .{count: 2, seen: Seen(&point, 1)}\n    bump(&mut point)\n    return pair.count\n", LENT);
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let found = find(&point, 3)\n    bump(&mut point)\n    match found:\n        Ok(seen):\n            return sum(seen)\n        Err(code):\n            return code\n", LENT);
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    match find(&point, 3):\n        Ok(seen):\n            bump(&mut point)\n            return sum(seen)\n        Err(code):\n            return code\n", LENT);
    refused("fn more(seen: Seen) -> Seen:\n    return Seen(seen.point, seen.n + 1)\n\nfn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = more(make(&point))\n    bump(&mut point)\n    return sum(seen)\n", LENT);
    refused("fn inner(seen: Seen) -> &Point:\n    return seen.point\n\nfn run() -> U64:\n    let mut point = Point(3, 4)\n    let inner = inner(make(&point))\n    bump(&mut point)\n    return inner.x\n", LENT);
    // A view declared before a loop is in use through the whole loop.
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    let mut total: U64 = 0\n    for round in 0..3:\n        total += sum(seen)\n        bump(&mut point)\n    return total\n", LENT);
    // Beside a `&mut` to the same value in one call.
    refused("fn both(seen: Seen, point: &mut Point) -> U64:\n    return 0\n\nfn run() -> U64:\n    let mut point = Point(3, 4)\n    let seen = Seen(&point, 5)\n    return both(seen, &mut point)\n", "");
    // From a `&mut` parameter, lent on as `&`.
    refused("fn run(point: &mut Point) -> U64:\n    let seen = Seen(&*point, 5)\n    bump(point)\n    return sum(seen)\n", "");
    checked("fn run(point: &mut Point) -> U64:\n    let seen = Seen(&*point, 5)\n    let first = sum(seen)\n    bump(point)\n    return first\n").unwrap();
}
#[test]
fn a_view_is_not_returned_past_what_it_borrows() {
    const ORIGIN: &str = "must borrow from a reference parameter";
    refused("fn run() -> Seen<'static>:\n    let point = Point(3, 4)\n    return Seen(&point, 1)\n", ORIGIN);
    refused("fn run() -> Seen<'static>:\n    let point = Point(3, 4)\n    let seen = Seen(&point, 1)\n    return seen\n", ORIGIN);
    refused("fn run(point: Point) -> Seen<'static>:\n    return Seen(&point, 1)\n", ORIGIN);
    refused("fn run() -> Result<Seen<'static>, U64>:\n    let point = Point(3, 4)\n    return Ok(Seen(&point, 1))\n", ORIGIN);
    refused("fn run() -> &'static Point:\n    let point = Point(3, 4)\n    let seen = Seen(&point, 1)\n    return seen.point\n", ORIGIN);
    refused("fn run() -> .{count: U64, seen: Seen<'static>}:\n    let point = Point(3, 4)\n    return .{count: 1, seen: Seen(&point, 1)}\n", ORIGIN);
}
#[test]
fn a_view_is_never_stored_pointed_at_or_rebound() {
    // A shared reference to a view is a type (docs/design-references-to-views.md); `&mut` is not yet.
    checked("fn run(seen: &Seen) -> U64:\n    return 0\n").unwrap();
    checked("fn run(seen: &mut Seen) -> U64:\n    (*seen).n += 1\n    return 0\n").unwrap();
    refused("fn run(seen: &mut Seen, other: Seen):\n    *seen = other\n", "lifetime may not live long enough (an invariant position)");
    checked("fn run<'a>(seen: &mut Seen<'a>, other: Seen<'a>):\n    *seen = other\n").unwrap();
    // A part that holds no reference is lent like any field (the view has a place in the frame).
    checked("fn look(n: &U64) -> U64:\n    return *n\n\nfn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    return look(&seen.n)\n").unwrap();
    checked("fn set(n: &mut U64):\n    *n = 1\n\nfn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 1)\n    set(&mut seen.n)\n    return seen.n\n").unwrap();
    checked("fn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    let kept = &seen.n\n    return *kept\n").unwrap();
    // A record may hold a `&mut` reference (stage 5): `references_tests`, `unique_reference_tests`.
    checked("type Cursor<'a>:\n    point: &'a mut Point\n\nfn run() -> U64:\n    return 0\n").unwrap();
    // In a function with a contract too.
    checked("fn run(a: &Point, b: &Point) -> U64:\n    ensures result == 0\n    proof:\n        auto\n    let mut seen = Seen(a, 1)\n    seen.point = b\n    return 0\n").unwrap();
    // Opened into names, each of which keeps what the whole value borrowed to its own last
    // use (docs/decisions.md, 2026-11-22); never with `let mut`, which could be bound again.
    checked("fn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    let Seen(inner, n) = seen\n    return n + inner.x\n").unwrap();
    checked("fn run(point: &Point) -> U64:\n    let pair = .{count: 2, seen: Seen(point, 1)}\n    let .{count, seen} = pair\n    return count + sum(seen)\n").unwrap();
    checked("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let Seen(inner, n) = Seen(&point, 1)\n    let x = inner.x\n    bump(&mut point)\n    return n + x\n").unwrap();
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let Seen(inner, n) = Seen(&point, 1)\n    bump(&mut point)\n    return n + inner.x\n", "");
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let pair = .{count: 2, seen: Seen(&point, 1)}\n    let .{count, seen} = pair\n    bump(&mut point)\n    return count + sum(seen)\n", "");
    refused("fn run(point: &Point) -> U64:\n    let pair = (2, Seen(point, 1))\n    let mut (count, seen) = pair\n    return count\n", "opened with `let`, not `let mut`");
    // A box holds one since stage 5, and its result is read as the view's.
    checked("fn run(items: Box<Seen>) -> Box<Seen>:\n    return items\n").unwrap();
    // An array holds them as a Vec does; what one element borrows, the array keeps lent.
    checked("fn run(point: &Point) -> U64:\n    let pair: [Seen; 2] = [Seen(point, 1), Seen(point, 2)]\n    return pair[1].n\n").unwrap();
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let pair: [Seen; 2] = [Seen(&point, 1), Seen(&point, 2)]\n    bump(&mut point)\n    return sum(pair[0])\n", "this value is lent");
    // A `&mut` too, written out once for each element (`references/array-mut*.wy`).
    checked("fn run(a: U64) -> U64:\n    let mut b = a\n    let mut pair = [&mut b]\n    *pair[0] = 2\n    return b\n").unwrap();
    refused("fn run(a: U64) -> U64:\n    let mut b = a\n    let mut pair = [&mut b]\n    b = 1\n    *pair[0] = 2\n    return b\n", "this value is lent");
    refused("fn run(a: U64) -> U64:\n    let mut b = a\n    let pair = [&mut b; 2]\n    return 0\n", "a repeated array element is copied");
    // A record may hold a reference to a value that holds references, its own type too
    // (docs/decisions.md, 2026-12-11); reading through both levels keeps both lent.
    checked("type Loop<'a>:\n    next: &'a Loop<'a>\n    n: U64\n\nfn run() -> U64:\n    return 0\n").unwrap();
    checked("type Outer<'a>:\n    inner: &'a Seen<'a>\n\nfn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    let outer = Outer(&seen)\n    let inner = outer.inner\n    let p = inner.point\n    return p.x\n").unwrap();
    refused("type Outer<'a>:\n    inner: &'a Seen<'a>\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let seen = Seen(&point, 1)\n    let outer = Outer(&seen)\n    bump(&mut point)\n    let inner = outer.inner\n    return inner.n\n", LENT);
    // Exchanged in place, each holds what the other borrowed.
    checked("fn run(point: &Point) -> U64:\n    let mut a = Seen(point, 1)\n    let mut b = Seen(point, 2)\n    memory.exchange(&mut a, &mut b)\n    return 0\n").unwrap();
    refused("fn run(point: &Point) -> U64:\n    let mut own = Point(1, 2)\n    let mut a = Seen(point, 1)\n    let mut b = Seen(&own, 2)\n    memory.exchange(&mut a, &mut b)\n    bump(&mut own)\n    return sum(a)\n", LENT);
    // A view is a type argument for any type parameter (docs/wasm-views.md): what it borrows
    // stays lent through the call.
    checked("fn same<T>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    return sum(same(Seen(point, 1)))\n").unwrap();
    refused("fn same<T>(value: T) -> T:\n    return value\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let seen = same(Seen(&point, 1))\n    bump(&mut point)\n    return seen.n\n", LENT);
    // A record holding a reference beside an owner is no copied view: generic code would
    // duplicate the owner.
    refused("type Mixed<'a>:\n    point: &'a Point\n    items: Box<U64>\n\nfn twice<T>(x: T) -> T:\n    return x\n\nfn run(point: &Point, items: Box<U64>) -> U64:\n    let m = twice(Mixed(point, items))\n    return 0\n", "declared `Any`");
    assert!(checked("fn keep<T>(x: T) -> Box<T>:\n    unreachable\n\nfn run(point: &Point) -> U64:\n    let b = keep(Seen(point, 1))\n    return 0\n").is_err());
}
#[test]
fn a_reference_in_a_view_is_read_in_place_and_a_proof_over_numbers_follows_it() {
    checked("fn run(seen: Seen) -> U64:\n    return seen.point.x\n").unwrap();
    checked("type Pick<'a>:\n    item: &'a U64\n\nfn run(pick: Pick) -> U64:\n    return *pick.item\n").unwrap();
    checked("fn run(seen: &Seen, n: U64) -> U64:\n    ensures result == n\n    proof:\n        auto\n    let x = seen.point.x\n    return n\n").unwrap();
    // A proof over numbers follows one as a function with no contract does: given, named in a
    // clause, copied, taken apart, made and given back. The proofs themselves are judged by
    // `tests/fixtures/views/contract-field*.wy`.
    const C: &str = ":\n    ensures result == n\n    proof:\n        auto\n";
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    return n\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let total = sum(seen)\n    return n\n")).unwrap();
    checked("fn run(seen: Seen, n: U64) -> U64:\n    ensures result == seen.n\n    proof:\n        auto\n    return seen.n\n").unwrap();
    checked("fn run(seen: Seen, n: U64) -> U64:\n    requires seen.n == n\n    ensures result == n\n    proof:\n        auto\n    return n\n").unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let mut i: U64 = 0\n    while i < n:\n        invariant seen.n == seen.n\n        i += 1\n    return n\n")).unwrap();
    // (An `assert` is refused in such a function whatever it names.)
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    assert seen.n == seen.n\n    return n\n"), "assertions");
    // Its numbers are read, and so is a reference in it, bound or borrowed.
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    return n + seen.n - seen.n\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let point = seen.point\n    return n + point.x - point.x\n")).unwrap();
    checked(&format!("fn at(point: &&Point) -> U64:\n    return 0\n\nfn run(seen: Seen, n: U64) -> U64{C}    return n + at(&seen.point)\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let w = seen\n    let p = w.point\n    return n + p.x - p.x\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let w = seen\n    return n\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let Seen(inner, m) = seen\n    return n + inner.x - inner.x\n")).unwrap();
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    match seen:\n        other:\n            return n\n"), "requires a value of a sum type");
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let mut t: U64 = 0\n    for i in 0..n:\n        invariant seen.n == seen.n\n        t = i\n    return n\n")).unwrap();
    // A copy of it, a view made from it, one in a record or a sum, and one returned.
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let again = seen\n    return n + sum(again) - sum(again)\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let more = Seen(seen.point, 1)\n    return n\n")).unwrap();
    checked(&format!("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run(seen: Seen, n: U64) -> U64{C}    let holder = Holder(seen, 1)\n    return n\n")).unwrap();
    checked(&format!("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run(holder: Holder, n: U64) -> U64{C}    let total = sum(holder.seen)\n    return n\n")).unwrap();
    checked(&format!("fn run(found: Result<Seen, U64>, n: U64) -> U64{C}    return n\n")).unwrap();
    checked(&format!("type Either<'a>:\n    Left(Seen<'a>)\n    Right(U64)\n\nfn run(either: Either, n: U64) -> U64{C}    return n\n")).unwrap();
    checked(&format!("type Wrap<'a>:\n    inner: Seen<'a>\n\nfn run(wrap: Result<Wrap, U64>, n: U64) -> U64{C}    return n\n")).unwrap();
    checked(&format!("type Wrap<'a>:\n    inner: Result<Seen<'a>, U64>\n\nfn run(wrap: Wrap, n: U64) -> U64{C}    return n\n")).unwrap();
    checked("fn run(seen: Seen, n: U64) -> Seen:\n    ensures n == n\n    proof:\n        auto\n    return seen\n").unwrap();
    checked("fn run(seen: Seen, n: U64) -> Result<Seen, U64>:\n    ensures n == n\n    proof:\n        auto\n    return Ok(seen)\n").unwrap();
    // One that can change what it refers to.
    checked(&format!("type Hand<'a>:\n    point: &'a mut Point\n\nfn run(hand: Hand, n: U64) -> U64{C}    return n\n")).unwrap();
    checked(&format!("type Both<'a>:\n    seen: Seen<'a>\n    hand: &'a mut Point\n\nfn run(both: Both, n: U64) -> U64{C}    return n\n")).unwrap();
    checked("fn run(point: &Point, n: U64) -> U64:\n    ensures result == n\n    proof:\n        auto\n    let seen = Seen(point, n)\n    return n\n").unwrap();
    checked("fn run(point: &Point, n: U64) -> U64:\n    ensures result == n\n    proof:\n        auto\n    match find(point, n):\n        Ok(seen):\n            return n\n        Err(code):\n            return n\n").unwrap();
    refused("sealed type Span<'a>:\n    point: &'a Point\n    from: U64\n    invariant from <= 4\n\nfn run() -> U64:\n    return 0\n", "states no invariant");
}
#[test]
fn a_view_variable_is_given_new_loans_in_place_of_its_old_ones() {
    checked("fn more(seen: Seen) -> Seen:\n    return Seen(seen.point, seen.n + 1)\n\nfn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 0)\n    while seen.n < 5:\n        seen = more(seen)\n    seen = Seen(point, 9)\n    seen = Seen(seen.point, 8)\n    return sum(seen)\n").unwrap();
    checked("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let mut seen = Seen(&point, 0)\n    seen = Seen(&point, 2)\n    let total = sum(seen)\n    bump(&mut point)\n    return total\n").unwrap();
    // A by-value parameter, and a view held in a sum.
    checked("fn run(given: Seen) -> U64:\n    let mut seen = given\n    seen = Seen(seen.point, 2)\n    return sum(seen)\n").unwrap();
    checked("fn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 0)\n    match find(seen.point, 3):\n        Ok(found):\n            seen = found\n        Err(code):\n            return code\n    return sum(seen)\n").unwrap();
    // Given new loans in place of its old ones (stage B1): another source, and a local declared
    // after it, which lives as long.
    checked("fn run(a: &Point, b: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    seen = Seen(b, 2)\n    return sum(seen)\n").unwrap();
    checked("fn run(a: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    let local = Point(3, 4)\n    seen = Seen(&local, 2)\n    return sum(seen)\n").unwrap();
    // Assigned in a loop's body: `b` is free once `seen` is read for the last time in a round, and
    // still lent at the start of the next.
    checked("fn run() -> U64:\n    let a = Point(1, 2)\n    let mut b = Point(3, 4)\n    let mut seen = Seen(&a, 1)\n    let mut total: U64 = 0\n    for round in 0..3:\n        total += sum(seen)\n        bump(&mut b)\n        seen = Seen(&b, 2)\n    return total\n").unwrap();
    refused("fn run() -> U64:\n    let a = Point(1, 2)\n    let mut b = Point(3, 4)\n    let mut seen = Seen(&a, 1)\n    let mut total: U64 = 0\n    for round in 0..3:\n        bump(&mut b)\n        total += sum(seen)\n        seen = Seen(&b, 2)\n    return total\n", LENT);
    // The loans it holds do not end at the assignment.
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let mut seen = Seen(&point, 0)\n    seen = Seen(seen.point, 2)\n    bump(&mut point)\n    return sum(seen)\n", LENT);
    // A reference field, or a view inside a record, is assigned too: the whole variable keeps
    // what it held and takes on what the new value borrows.
    checked("fn run(a: &Point, b: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    seen.point = b\n    return sum(seen)\n").unwrap();
    checked("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run(a: &Point) -> U64:\n    let mut holder = Holder(Seen(a, 1), 2)\n    holder.seen = Seen(a, 3)\n    return holder.count\n").unwrap();
    refused("fn run() -> U64:\n    let a = Point(1, 2)\n    let mut seen = Seen(&a, 1)\n    if true:\n        let b = Point(3, 4)\n        seen.point = &b\n    return sum(seen)\n", "does not live long enough");
    refused("fn run() -> U64:\n    let a = Point(1, 2)\n    let mut b = Point(3, 4)\n    let mut seen = Seen(&a, 1)\n    seen.point = &b\n    bump(&mut b)\n    return sum(seen)\n", LENT);
    checked("fn run(a: &Point) -> U64:\n    let mut found = find(a, 1)\n    found = find(a, 2)\n    return 0\n").unwrap();
}
#[test]
fn views_through_try_and_over_values_with_no_name() {
    checked("fn run(point: &Point) -> Result<U64, U64>:\n    let seen = find(point, 3)?\n    return Ok(sum(seen))\n").unwrap();
    refused("fn run() -> Result<U64, U64>:\n    let mut point = Point(3, 4)\n    let seen = find(&point, 3)?\n    bump(&mut point)\n    return Ok(sum(seen))\n", LENT);
    refused("fn run() -> Result<Seen<'static>, U64>:\n    let point = Point(3, 4)\n    let seen = find(&point, 3)?\n    return Ok(seen)\n", "must borrow from a reference parameter");
    // A view is made of named values: a value with no name has no place to point at.
    assert!(checked("fn run() -> U64:\n    let seen = Seen(&Point(1, 2), 3)\n    return sum(seen)\n").is_err());
    assert!(checked("fn run() -> Seen<'static>:\n    return Seen(&Point(1, 2), 3)\n").is_err());
    // Where a call makes the place, the view still cannot leave or be kept past it.
    refused("fn run() -> Seen<'static>:\n    return make(&Point(1, 2))\n", "must borrow from a reference parameter");
    // A copy with no name is gone where its statement ends, as Rust's temporary is: a view of
    // it kept past that is refused (each pass's would be in one cell, review of stage B1).
    refused("fn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 3)\n    for round in 0..3:\n        seen = make(&Point(round, 2))\n    return sum(seen)\n", "a value with no name is still borrowed where its statement ends");
    checked("fn run() -> U64:\n    return sum(make(&Point(1, 2)))\n").unwrap();
}
/// Any type parameter may be given a view, as in Rust (LIFETIMES-DESIGN.md §3.2): the generic
/// body is checked once, reading a value of it as one that borrows what its caller lent, and the
/// caller keeps that lent through the call's result. One bounded `'static` is given none.
#[test]
fn any_type_parameter_may_be_given_a_view() {
    const STORED: &str = "a Vec or record stores values";
    const INVARIANT: &str = "(an invariant position)";
    const STATIC: &str = "does not live long enough";
    checked("fn same<T: Any>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    return sum(same(Seen(point, 1)))\n").unwrap();
    checked("fn same<T>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    let again = same(point)\n    return again.x\n").unwrap();
    checked("fn inner<U>(value: U) -> U:\n    return value\n\nfn outer<T>(value: T) -> T:\n    return inner(value)\n\nfn run(point: &Point) -> U64:\n    return sum(outer(Seen(point, 1)))\n").unwrap();
    // `&mut` is not a type argument; a reference to a view is, as any `&` is.
    refused("fn same<T>(value: T) -> U64:\n    return 0\n\nfn run(point: &mut Point) -> U64:\n    return same(point)\n", "a `&mut` reference, or a value that holds one, is not a type argument");
    checked("fn same<T>(value: T) -> U64:\n    return 0\n\nfn run(seen: &Seen) -> U64:\n    return same(seen)\n").unwrap();
    // Not `Any`: copied, so no owner. With `Any`: moved, and ended once.
    checked("fn twice<T>(value: T) -> U64:\n    let a = value\n    let b = value\n    return 0\n").unwrap();
    assert!(checked("fn same<T>(value: T) -> U64:\n    return 0\n\nfn run(items: Box<U64>) -> U64:\n    return same(items)\n").is_err());
    refused("fn twice<T: Any>(value: T) -> U64:\n    let a = value\n    let b = value\n    return 0\n", "moved");
    refused("fn drop_it<T: Any>(value: T) -> U64:\n    return 0\n", "still holds an owner");
    // Stored in a box (stage 5): the box carries the view's loan, and is an owner to hand on.
    refused("fn keep<T>(value: T) -> Box<T>:\n    unreachable\n\nfn run(point: &Point) -> U64:\n    let kept = keep(Seen(point, 1))\n    return 0\n", "still holds an owner");
    checked("fn keep<T>(value: T) -> U64:\n    let pair: [T; 2] = [value, value]\n    return 0\n\nfn run(point: &Point) -> U64:\n    return keep(Seen(point, 1))\n").unwrap();
    // Assigned: the result borrows what either argument does.
    checked("fn pick<T>(a: T, b: T) -> T:\n    let mut held = a\n    held = b\n    return held\n").unwrap();
    refused("fn pick<T>(a: T, b: T) -> T:\n    let mut held = a\n    held = b\n    return held\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let other = Point(3, 4)\n    let seen = pick(Seen(&other, 1), Seen(&point, 2))\n    bump(&mut point)\n    return seen.n\n", LENT);
    // Written through `&mut`: the caller writes there only what the place already borrows.
    const PUT: &str = "fn put<T>(slot: &mut T, value: T):\n    *slot = value\n\n";
    checked(&format!("{PUT}fn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 1)\n    put(&mut seen, Seen(point, 2))\n    return seen.n\n")).unwrap();
    // A local written so joins what is written (stage 5): `seen` then borrows `other` too.
    checked(&format!("{PUT}fn run(point: &Point) -> U64:\n    let other = Point(3, 4)\n    let mut seen = Seen(point, 1)\n    put(&mut seen, Seen(&other, 2))\n    return seen.n\n")).unwrap();
    refused(&format!("{PUT}fn run(point: &Point) -> U64:\n    let mut other = Point(3, 4)\n    let mut seen = Seen(point, 1)\n    put(&mut seen, Seen(&other, 2))\n    bump(&mut other)\n    return sum(seen)\n"), LENT);
    checked("type Pair<T>:\n    left: T\n    n: U64\n\nfn put<T>(slot: &mut Pair<T>, value: T):\n    (*slot).left = value\n\nfn run(point: &Point) -> U64:\n    let other = Point(3, 4)\n    let mut pair = Pair(Seen(point, 1), 1)\n    put(&mut pair, Seen(&other, 2))\n    return pair.n\n").unwrap();
    // Returned only when it borrows from what the caller lent.
    refused("fn bad<T>(value: T) -> &'static T:\n    return &value\n", "must borrow from a reference parameter");
    // A trait's function that gives `Self` and names no lifetime gives one that borrows only what
    // its `Self`-typed arguments do: an impl whose result borrows `point` is refused where it is
    // written, so generic code may keep what `T.made(&point)` gives.
    checked("trait Made:\n    fn made(point: &Point) -> Self\n\nfn fresh<T: Made>() -> T:\n    let point = Point(1, 2)\n    let made: T = T.made(&point)\n    return made\n").unwrap();
    refused("trait Made:\n    fn made(point: &Point) -> Self\n\nimpl Made for Seen:\n    fn made(point: &Point) -> Seen:\n        return Seen(point, 0)\n", "lifetime may not live long enough");
    for (result, made, read) in [("Result<T, U64>", "Ok(value)", "0"), ("(T, U64)", "(value, 1)", "kept.1"), ("Pair<T>", "Pair(value, 1)", "kept.n")] {
        let body = format!("type Pair<T>:\n    left: T\n    n: U64\n\nfn wrap<T>(value: T) -> {result}:\n    return {made}\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let kept = wrap(Seen(&point, 1))\n    bump(&mut point)\n    let again = kept\n    return {read}\n");
        refused(&body, LENT);
    }
    // An impl for a generic record is an impl for the record of a view.
    const SIZE: &str = "type Pair<T>:\n    left: T\n    n: U64\n\ntrait Size:\n    fn size(self: &Self) -> U64\n\n";
    checked(&format!("{SIZE}impl<T> Size for Pair<T>:\n    fn size(self: &Pair<T>) -> U64:\n        return self.n\n\nfn size_of<X: Size>(value: X) -> U64:\n    return value.size()\n\nfn run(point: &Point) -> U64:\n    let pair = Pair(Seen(point, 1), 2)\n    return size_of(pair) + pair.size()\n")).unwrap();
    // An associated type that holds a reference names its lifetime: the impl's own.
    const SEQ: &str = "type Holder<'a>:\n    point: &'a Point\n\ntrait Seq:\n    type Item\n    fn first(self: &Self) -> Self.Item\n\n";
    refused(&format!("{SEQ}impl Seq for Holder:\n    type Item = Seen\n    fn first(self: &Holder) -> Seen:\n        return Seen(self.point, 0)\n"), "missing lifetime specifier");
    let named = format!("{SEQ}impl<'a> Seq for Holder<'a>:\n    type Item = Seen<'a>\n    fn first(self: &Holder<'a>) -> Seen<'a>:\n        return Seen(self.point, 0)\n\n");
    checked(&format!("{named}fn run(point: &Point) -> U64:\n    let holder = Holder(point)\n    return sum(holder.first())\n")).unwrap();
    refused(&format!("{named}fn same<S: Seq>(seq: S, item: S.Item) -> S.Item:\n    return item\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let other = Point(3, 4)\n    let seen = same(Holder(&other), Seen(&point, 1))\n    bump(&mut point)\n    return seen.n\n"), LENT);
    refused("trait Seq:\n    type Item: Any + Any\n    fn first(self: &Self) -> Self.Item\n", "an associated type is declared");
    // `'static`: given no view, and a caller's own type parameter is given only where it is
    // bounded `'static` too.
    refused("fn keep<T: 'static>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    return sum(keep(Seen(point, 1)))\n", STATIC);
    refused("fn keep<T: 'static>(value: T) -> T:\n    return value\n\nfn pass<U>(value: U) -> U:\n    return keep(value)\n", "the parameter type `U` may not live long enough");
    checked("fn keep<T: 'static>(value: T) -> T:\n    return value\n\nfn pass<U: 'static>(value: U) -> U:\n    return keep(value)\n").unwrap();
}
#[test]
fn a_refusal_of_a_type_or_an_instance_has_a_place() {
    // Each was reported for the whole program, with no line.
    let placed = |source: &str, why: &str, at: &str| {
        let refusal = checked(source).unwrap_err();
        assert!(refusal.message.contains(why), "{source}: {}", refusal.message);
        let whole = format!("{PRELUDE}{source}");
        assert!(whole[refusal.span.clone()].starts_with(at) || whole[refusal.span.start..].starts_with(at), "{source}: at `{}`", &whole[refusal.span.clone()]);
    };
    placed("fn pick(seen: &mut Seen, ok: Bool) -> Result<&mut Seen, U64>:\n    if ok:\n        return Ok(seen)\n    return Err(1)\n", "missing lifetime specifier", "pick");
    placed("type Id:\n    k: U64\n\nimpl fn(Seen, Seen) -> Seen for Id:\n    fn call(self: &Id, seen: Seen, other: Seen) -> Seen:\n        return seen\n", "missing lifetime specifier", "call");
    placed("type Wrap<T>:\n    inner: T\n\nfn deep<T>(value: T, n: U64) -> U64:\n    if n == 0:\n        return 0\n    return deep(Wrap(value), n - 1)\n", "polymorphic recursion", "deep");
}
