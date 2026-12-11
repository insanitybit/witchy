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
    refused("fn run(seen: &mut Seen, other: Seen):\n    *seen = other\n", "only its fields that hold none are changed");
    // A part that holds no reference is lent like any field (the view has a place in the frame).
    checked("fn look(n: &U64) -> U64:\n    return *n\n\nfn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    return look(&seen.n)\n").unwrap();
    checked("fn set(n: &mut U64):\n    *n = 1\n\nfn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 1)\n    set(&mut seen.n)\n    return seen.n\n").unwrap();
    checked("fn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    let kept = &seen.n\n    return *kept\n").unwrap();
    refused("type Cursor<'a>:\n    point: &'a mut Point\n\nfn run() -> U64:\n    return 0\n", "holds a `&` reference, not `&mut`");
    refused("fn run(a: &Point, b: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    seen.point = b\n    return sum(seen)\n", "bound once");
    // Opened into names, each of which keeps what the whole value borrowed to its own last
    // use (docs/decisions.md, 2026-11-22); never with `let mut`, which could be bound again.
    checked("fn run(point: &Point) -> U64:\n    let seen = Seen(point, 1)\n    let Seen(inner, n) = seen\n    return n + inner.x\n").unwrap();
    checked("fn run(point: &Point) -> U64:\n    let pair = .{count: 2, seen: Seen(point, 1)}\n    let .{count, seen} = pair\n    return count + sum(seen)\n").unwrap();
    checked("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let Seen(inner, n) = Seen(&point, 1)\n    let x = inner.x\n    bump(&mut point)\n    return n + x\n").unwrap();
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let Seen(inner, n) = Seen(&point, 1)\n    bump(&mut point)\n    return n + inner.x\n", "");
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let pair = .{count: 2, seen: Seen(&point, 1)}\n    let .{count, seen} = pair\n    bump(&mut point)\n    return count + sum(seen)\n", "");
    refused("fn run(point: &Point) -> U64:\n    let pair = (2, Seen(point, 1))\n    let mut (count, seen) = pair\n    return count\n", "opened with `let`, not `let mut`");
    assert!(checked("fn run(items: Box<Seen>) -> Box<Seen>:\n    return items\n").is_err());
    assert!(checked("fn run(point: &Point) -> U64:\n    let pair: [Seen; 2] = [Seen(point, 1), Seen(point, 2)]\n    return 0\n").is_err());
    assert!(checked("type Loop<'a>:\n    next: &'a Loop<'a>\n    n: U64\n\nfn run() -> U64:\n    return 0\n").is_err());
    refused("type Outer<'a>:\n    inner: &'a Seen<'a>\n\nfn run() -> U64:\n    return 0\n", "not at a value that holds a reference");
    refused("fn run(point: &Point) -> U64:\n    let mut a = Seen(point, 1)\n    let mut b = Seen(point, 2)\n    memory.exchange(&mut a, &mut b)\n    return 0\n", "");
    // A view is a type argument for a type parameter declared `Borrowed` (docs/wasm-views.md):
    // what it borrows stays lent through the call.
    checked("fn same<T: Borrowed>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    return sum(same(Seen(point, 1)))\n").unwrap();
    refused("fn same<T: Borrowed>(value: T) -> T:\n    return value\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let seen = same(Seen(&point, 1))\n    bump(&mut point)\n    return seen.n\n", LENT);
    // A record holding a reference beside an owner is no copied view: generic code would
    // duplicate the owner.
    assert!(checked("type Mixed<'a>:\n    point: &'a Point\n    items: Box<U64>\n\nfn twice<T>(x: T) -> T:\n    return x\n\nfn run(point: &Point, items: Box<U64>) -> U64:\n    let m = twice(Mixed(point, items))\n    return 0\n").is_err());
    refused("type Mixed<'a>:\n    point: &'a Point\n    items: Box<U64>\n\nfn twice<T: Borrowed>(x: T) -> T:\n    return x\n\nfn run(point: &Point, items: Box<U64>) -> U64:\n    let m = twice(Mixed(point, items))\n    return 0\n", "declared `Any + Borrowed`");
    assert!(checked("fn keep<T>(x: T) -> Box<T>:\n    unreachable\n\nfn run(point: &Point) -> U64:\n    let b = keep(Seen(point, 1))\n    return 0\n").is_err());
}
#[test]
fn a_reference_in_a_view_is_used_by_name_and_no_proof_reads_a_view() {
    const NAME: &str = "used by name";
    refused("fn run(seen: Seen) -> U64:\n    return seen.point.x\n", NAME);
    refused("type Pick<'a>:\n    item: &'a U64\n\nfn run(pick: Pick) -> U64:\n    return *pick.item\n", NAME);
    const PROOF: &str = "cannot use a record that holds a reference yet";
    // Given one whole, a proof over numbers hands it on to calls and knows nothing of it
    // (`check.rs` `opaque_view`); its clauses do not name it.
    const C: &str = ":\n    ensures result == n\n    proof:\n        auto\n";
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    return n\n")).unwrap();
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let total = sum(seen)\n    return n\n")).unwrap();
    refused("fn run(seen: Seen, n: U64) -> U64:\n    ensures result == seen.n\n    proof:\n        auto\n    return seen.n\n", PROOF);
    refused("fn run(seen: Seen, n: U64) -> U64:\n    requires seen.n == n\n    ensures result == n\n    proof:\n        auto\n    return n\n", PROOF);
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let mut i: U64 = 0\n    while i < n:\n        invariant seen.n == seen.n\n        i += 1\n    return n\n"), PROOF);
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    assert seen.n == seen.n\n    return n\n"), PROOF);
    // Its numbers are read; a reference in it is not, bound or borrowed.
    checked(&format!("fn run(seen: Seen, n: U64) -> U64{C}    return n + seen.n - seen.n\n")).unwrap();
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let point = seen.point\n    return n + point.x - point.x\n"), PROOF);
    refused(&format!("fn at(point: &&Point) -> U64:\n    return 0\n\nfn run(seen: Seen, n: U64) -> U64{C}    return n + at(&seen.point)\n"), "");
    // Review: a copy, or the record taken apart, gave the reference under another name.
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let w = seen\n    let p = w.point\n    return n + p.x - p.x\n"), PROOF);
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let w = seen\n    return n\n"), PROOF);
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let Seen(inner, m) = seen\n    return n + inner.x - inner.x\n"), PROOF);
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    match seen:\n        other:\n            return n\n"), "");
    // Review: a `for` loop's invariant is a clause too.
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let mut t: U64 = 0\n    for i in 0..n:\n        invariant seen.n == seen.n\n        t = i\n    return n\n"), PROOF);
    // Not a copy of it, a view made from it, one in a record or a sum, or one returned.
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let again = seen\n    return n + sum(again) - sum(again)\n"), PROOF);
    refused(&format!("fn run(seen: Seen, n: U64) -> U64{C}    let more = Seen(seen.point, 1)\n    return n\n"), PROOF);
    refused(&format!("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run(seen: Seen, n: U64) -> U64{C}    let holder = Holder(seen, 1)\n    return n\n"), PROOF);
    refused(&format!("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run(holder: Holder, n: U64) -> U64{C}    let total = sum(holder.seen)\n    return n\n"), PROOF);
    refused(&format!("fn run(found: Result<Seen, U64>, n: U64) -> U64{C}    return n\n"), PROOF);
    refused(&format!("type Either<'a>:\n    Left(Seen<'a>)\n    Right(U64)\n\nfn run(either: Either, n: U64) -> U64{C}    return n\n"), PROOF);
    refused(&format!("type Wrap<'a>:\n    inner: Seen<'a>\n\nfn run(wrap: Result<Wrap, U64>, n: U64) -> U64{C}    return n\n"), PROOF);
    refused(&format!("type Wrap<'a>:\n    inner: Result<Seen<'a>, U64>\n\nfn run(wrap: Wrap, n: U64) -> U64{C}    return n\n"), "stored values cannot contain references");
    refused("fn run(seen: Seen, n: U64) -> Seen:\n    ensures n == n\n    proof:\n        auto\n    return seen\n", PROOF);
    refused("fn run(seen: Seen, n: U64) -> Result<Seen, U64>:\n    ensures n == n\n    proof:\n        auto\n    return Ok(seen)\n", PROOF);
    // Not one that can change what it refers to, and not one whose type states an invariant.
    refused(&format!("type Hand<'a>:\n    point: &'a mut Point\n\nfn run(hand: Hand, n: U64) -> U64{C}    return n\n"), "");
    refused(&format!("type Both<'a>:\n    seen: Seen<'a>\n    hand: &'a mut Point\n\nfn run(both: Both, n: U64) -> U64{C}    return n\n"), "");
    refused("fn run(point: &Point, n: U64) -> U64:\n    ensures result == n\n    proof:\n        auto\n    let seen = Seen(point, n)\n    return n\n", PROOF);
    refused("fn run(point: &Point, n: U64) -> U64:\n    ensures result == n\n    proof:\n        auto\n    match find(point, n):\n        Ok(seen):\n            return n\n        Err(code):\n            return n\n", PROOF);
    refused("sealed type Span<'a>:\n    point: &'a Point\n    from: U64\n    invariant from <= 4\n\nfn run() -> U64:\n    return 0\n", "states no invariant");
}
#[test]
fn a_view_variable_is_assigned_only_what_borrows_from_what_it_already_borrows() {
    const SAME: &str = "borrows from what it already borrows";
    checked("fn more(seen: Seen) -> Seen:\n    return Seen(seen.point, seen.n + 1)\n\nfn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 0)\n    while seen.n < 5:\n        seen = more(seen)\n    seen = Seen(point, 9)\n    seen = Seen(seen.point, 8)\n    return sum(seen)\n").unwrap();
    checked("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let mut seen = Seen(&point, 0)\n    seen = Seen(&point, 2)\n    let total = sum(seen)\n    bump(&mut point)\n    return total\n").unwrap();
    // A by-value parameter, and a view held in a sum.
    checked("fn run(given: Seen) -> U64:\n    let mut seen = given\n    seen = Seen(seen.point, 2)\n    return sum(seen)\n").unwrap();
    checked("fn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 0)\n    match find(seen.point, 3):\n        Ok(found):\n            seen = found\n        Err(code):\n            return code\n    return sum(seen)\n").unwrap();
    // Another source would have to be lent from before the assignment, on every pass of a loop.
    refused("fn run(a: &Point, b: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    seen = Seen(b, 2)\n    return sum(seen)\n", SAME);
    refused("fn run() -> U64:\n    let a = Point(1, 2)\n    let mut b = Point(3, 4)\n    let mut seen = Seen(&a, 1)\n    let mut total: U64 = 0\n    for round in 0..3:\n        total += sum(seen)\n        bump(&mut b)\n        seen = Seen(&b, 2)\n    return total\n", SAME);
    refused("fn run(a: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    let local = Point(3, 4)\n    seen = Seen(&local, 2)\n    return sum(seen)\n", SAME);
    // The loans it holds do not end at the assignment.
    refused("fn run() -> U64:\n    let mut point = Point(3, 4)\n    let mut seen = Seen(&point, 0)\n    seen = Seen(seen.point, 2)\n    bump(&mut point)\n    return sum(seen)\n", LENT);
    // Only a whole variable: a reference field, a view inside a record and a sum stay bound once.
    refused("fn run(a: &Point, b: &Point) -> U64:\n    let mut seen = Seen(a, 1)\n    seen.point = a\n    return sum(seen)\n", "bound once");
    refused("type Holder<'a>:\n    seen: Seen<'a>\n    count: U64\n\nfn run(a: &Point) -> U64:\n    let mut holder = Holder(Seen(a, 1), 2)\n    holder.seen = Seen(a, 3)\n    return holder.count\n", "bound once");
    refused("fn run(a: &Point) -> U64:\n    let mut found = find(a, 1)\n    found = find(a, 2)\n    return 0\n", "bound once");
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
    refused("fn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 3)\n    for round in 0..3:\n        seen = make(&Point(round, 2))\n    return sum(seen)\n", "borrows from what it already borrows");
}
/// A type parameter declared `Borrowed` (docs/wasm-views.md): its value is held as a view is,
/// in the generic body, which is checked once.
#[test]
fn a_borrowed_type_parameter_is_held_as_a_view() {
    const NOT: &str = "only for a type parameter declared `Borrowed`";
    const ONCE: &str = "only its fields that hold none are changed";
    const STORED: &str = "a Vec or record stores values";
    // Admission is at the call, with the place of the call.
    let source = "fn same<T>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    return sum(same(Seen(point, 1)))\n";
    let refusal = checked(source).unwrap_err();
    assert!(refusal.message.contains(NOT) && refusal.message.contains("(here `T`)"), "{}", refusal.message);
    let whole = format!("{PRELUDE}{source}");
    assert_eq!(&whole[refusal.span.clone()], "same(Seen(point, 1))");
    refused("fn same<T: Any>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    return sum(same(Seen(point, 1)))\n", NOT);
    refused("fn same<T>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    let again = same(point)\n    return again.x\n", NOT);
    // One `Borrowed` type parameter is a type argument only for another.
    refused("fn inner<U>(value: U) -> U:\n    return value\n\nfn outer<T: Borrowed>(value: T) -> T:\n    return inner(value)\n", NOT);
    checked("fn inner<U: Borrowed>(value: U) -> U:\n    return value\n\nfn outer<T: Borrowed>(value: T) -> T:\n    return inner(value)\n\nfn run(point: &Point) -> U64:\n    return sum(outer(Seen(point, 1)))\n").unwrap();
    // A `&` reference to a stored value is one; `&mut`, and a reference to a view, are not.
    checked("fn same<T: Borrowed>(value: T) -> T:\n    return value\n\nfn run(point: &Point) -> U64:\n    let again = same(point)\n    return again.x\n").unwrap();
    refused("fn same<T: Borrowed>(value: T) -> U64:\n    return 0\n\nfn run(point: &mut Point) -> U64:\n    return same(point)\n", "a `&mut` reference, or a value that holds one, is not a type argument");
    refused("fn same<T: Borrowed>(value: T) -> U64:\n    return 0\n\nfn run(seen: &Seen) -> U64:\n    return same(seen)\n", "pass the value itself");
    // Not `Any`: copied, so no owner. With `Any`: moved, and ended once.
    checked("fn twice<T: Borrowed>(value: T) -> U64:\n    let a = value\n    let b = value\n    return 0\n").unwrap();
    assert!(checked("fn same<T: Borrowed>(value: T) -> U64:\n    return 0\n\nfn run(items: Box<U64>) -> U64:\n    return same(items)\n").is_err());
    refused("fn twice<T: Any + Borrowed>(value: T) -> U64:\n    let a = value\n    let b = value\n    return 0\n", "moved");
    refused("fn drop_it<T: Any + Borrowed>(value: T) -> U64:\n    return 0\n", "still holds an owner");
    // Never stored.
    refused("fn keep<T: Borrowed>(value: T, all: Box<T>) -> U64:\n    return 0\n", STORED);
    refused("fn keep<T: Any + Borrowed>(value: T) -> Box<T>:\n    unreachable\n", STORED);
    refused("type Pair<T>:\n    left: T\n    right: T\n\nfn keep<T: Borrowed>(value: T, all: Box<Pair<T>>) -> U64:\n    return 0\n", STORED);
    refused("fn keep<T: Borrowed>(value: T) -> U64:\n    let pair: [T; 2] = [value, value]\n    return 0\n", "is kept in a local or a record field, not stored");
    refused("type Maybe<T>:\n    inner: Result<T, U64>\n\nfn keep<T: Borrowed>(value: T) -> U64:\n    let m: Maybe<T> = Maybe(Ok(value))\n    return 0\n", "a record field is no `Option` or `Result`");
    // Bound once; a record of it is assigned only what borrows from what it borrows.
    refused("fn pick<T: Borrowed>(a: T, b: T) -> T:\n    let mut held = a\n    held = b\n    return held\n", "bound once with `let`");
    refused("type Pair<T>:\n    left: T\n    n: U64\n\nfn pick<T: Borrowed>(a: T, b: T) -> U64:\n    let mut held = Pair(a, 1)\n    held.left = b\n    return held.n\n", "bound once with `let`");
    refused("type Pair<T>:\n    left: T\n    n: U64\n\nfn pick<T: Borrowed>(a: T, b: T) -> U64:\n    let mut held = Pair(a, 1)\n    held = Pair(b, 2)\n    return held.n\n", "borrows from what it already borrows");
    // Lent with `&` and `&mut`; never replaced whole through `&mut`.
    checked("fn look<T: Borrowed>(value: &T) -> U64:\n    return 0\n\nfn change<T: Borrowed>(value: &mut T) -> U64:\n    return look(&*value)\n\nfn run(point: &Point) -> U64:\n    let mut seen = Seen(point, 1)\n    return change(&mut seen) + look(&seen)\n").unwrap();
    refused("fn put<T: Borrowed>(slot: &mut T, value: T):\n    *slot = value\n", ONCE);
    refused("type Pair<T>:\n    left: T\n    n: U64\n\nfn put<T: Borrowed>(slot: &mut Pair<T>, value: T):\n    (*slot).left = value\n", ONCE);
    refused("type Pair<T>:\n    left: T\n    n: U64\n\nfn put<T: Borrowed>(slot: &mut Pair<T>, value: Pair<T>):\n    *slot = value\n", ONCE);
    checked("type Pair<T>:\n    left: T\n    n: U64\n\nfn put<T: Borrowed>(slot: &mut Pair<T>):\n    (*slot).n = 2\n").unwrap();
    assert!(checked("fn put<T: Borrowed>(slot: &mut T, value: T):\n    let mut mine = value\n    memory.exchange(slot, &mut mine)\n").is_err());
    refused("fn set<U>(slot: &mut U, value: U):\n    *slot = value\n\nfn put<T: Borrowed>(slot: &mut T, value: T):\n    set(slot, value)\n", NOT);
    // Returned only when it borrows from what the caller lent.
    refused("fn bad<T: Borrowed>(value: T) -> &'static T:\n    return &value\n", "must borrow from a reference parameter");
    refused("trait Made:\n    fn made(point: &Point) -> Self\n\nfn fresh<T: Borrowed + Made>() -> T:\n    let point = Point(1, 2)\n    let made: T = T.made(&point)\n    return made\n", "must borrow from a reference parameter");
    // The caller: what the arguments borrow is lent while the result is in use, whatever holds the type parameter.
    const MADE: &str = "trait Made:\n    fn made(point: &Point) -> Self\n\nimpl Made for Seen:\n    fn made(point: &Point) -> Seen:\n        return Seen(point, 0)\n\nfn pick<T: Borrowed + Made>(point: &Point) -> T:\n    return T.made(point)\n\n";
    // A `T` names no parameter's lifetime, so `pick`'s result borrows nothing: its body may not
    // give what `T.made(point)` gives, which may borrow `point` (a trait's function that writes
    // no lifetime and gives `Self` keeps every argument lent).
    refused(&format!("{MADE}fn run() -> U64:\n    let mut point = Point(1, 2)\n    let seen: Seen = pick(&point)\n    bump(&mut point)\n    return seen.n\n"), "lifetime may not live long enough");
    refused(&format!("{MADE}fn run() -> U64:\n    let mut point = Point(1, 2)\n    let seen: Seen = pick(&point)\n    let n = seen.n\n    bump(&mut point)\n    return n\n"), "lifetime may not live long enough");
    // Called directly, the implementation's own reading holds: its result borrows `point`.
    refused("trait Made:\n    fn made(point: &Point) -> Self\n\nimpl Made for Seen:\n    fn made(point: &Point) -> Seen:\n        return Seen(point, 0)\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let seen = Seen.made(&point)\n    bump(&mut point)\n    return seen.n\n", LENT);
    for (result, made, read) in [("Result<T, U64>", "Ok(value)", "0"), ("(T, U64)", "(value, 1)", "kept.1"), ("Pair<T>", "Pair(value, 1)", "kept.n")] {
        let body = format!("type Pair<T>:\n    left: T\n    n: U64\n\nfn wrap<T: Borrowed>(value: T) -> {result}:\n    return {made}\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let kept = wrap(Seen(&point, 1))\n    bump(&mut point)\n    let again = kept\n    return {read}\n");
        refused(&body, LENT);
    }
    // An impl's type parameter has kinds too: asked for by a bound, and called as a method.
    const SIZE: &str = "type Pair<T>:\n    left: T\n    n: U64\n\ntrait Size:\n    fn size(self: &Self) -> U64\n\n";
    refused(&format!("{SIZE}impl<T> Size for Pair<T>:\n    fn size(self: &Pair<T>) -> U64:\n        return self.n\n\nfn size_of<X: Borrowed + Size>(value: X) -> U64:\n    return value.size()\n\nfn run(point: &Point) -> U64:\n    return size_of(Pair(Seen(point, 1), 2))\n"), NOT);
    refused(&format!("{SIZE}impl<T> Size for Pair<T>:\n    fn size(self: &Pair<T>) -> U64:\n        return self.n\n\nfn run(point: &Point) -> U64:\n    let pair = Pair(Seen(point, 1), 2)\n    return pair.size()\n"), NOT);
    checked(&format!("{SIZE}impl<T: Borrowed> Size for Pair<T>:\n    fn size(self: &Pair<T>) -> U64:\n        return self.n\n\nfn size_of<X: Borrowed + Size>(value: X) -> U64:\n    return value.size()\n\nfn run(point: &Point) -> U64:\n    let pair = Pair(Seen(point, 1), 2)\n    return size_of(pair) + pair.size()\n")).unwrap();
    // An associated type is given a view only where the trait declares it `Borrowed`.
    const SEQ: &str = "type Holder<'a>:\n    point: &'a Point\n\n";
    refused(&format!("{SEQ}trait Seq:\n    type Item\n    fn first(self: &Self) -> Self.Item\n\nimpl Seq for Holder:\n    type Item = Seen\n    fn first(self: &Holder) -> Seen:\n        return Seen(self.point, 0)\n"), "declare it `type Name: Borrowed` in the trait");
    refused(&format!("{SEQ}trait Seq:\n    type Item: Any\n    fn first(self: &Self) -> Self.Item\n\nimpl Seq for Holder:\n    type Item = Seen\n    fn first(self: &Holder) -> Seen:\n        return Seen(self.point, 0)\n"), "this associated type is a stored value");
    let borrowed = format!("{SEQ}trait Seq:\n    type Item: Borrowed\n    fn first(self: &Self) -> Self.Item\n\nimpl Seq for Holder:\n    type Item = Seen\n    fn first(self: &Holder) -> Seen:\n        return Seen(self.point, 0)\n\n");
    checked(&format!("{borrowed}fn run(point: &Point) -> U64:\n    let holder = Holder(point)\n    return sum(holder.first())\n")).unwrap();
    refused(&format!("{borrowed}fn keep<S: Borrowed + Seq>(seq: S, all: Box<S.Item>) -> U64:\n    return 0\n"), STORED);
    refused(&format!("{borrowed}fn keep<T, S: Borrowed + Seq<Item = T>>(seq: S) -> U64:\n    return 0\n\nfn run(point: &Point) -> U64:\n    return keep(Holder(point))\n"), NOT);
    refused(&format!("{borrowed}fn same<S: Borrowed + Seq>(seq: S, item: S.Item) -> S.Item:\n    return item\n\nfn run() -> U64:\n    let mut point = Point(1, 2)\n    let other = Point(3, 4)\n    let seen = same(Holder(&other), Seen(&point, 1))\n    bump(&mut point)\n    return seen.n\n"), LENT);
    refused("trait Seq:\n    type Item: Borrowed + Borrowed\n    fn first(self: &Self) -> Self.Item\n", "names each of its kinds once");
    // No proof reads one.
    refused("fn pick<T: Borrowed>(value: T, n: U64) -> U64:\n    requires n > 0\n    return n\n", "a function with a contract cannot use a record that holds a reference yet");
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
    const STORED: &str = "stored values cannot contain references";
    placed("fn pick(seen: &mut Seen, ok: Bool) -> Result<&mut Seen, U64>:\n    if ok:\n        return Ok(seen)\n    return Err(1)\n", STORED, "pick");
    placed("type Wrap<T>:\n    inner: T\n\nfn run<T: Borrowed>(value: T) -> U64:\n    let held: Option<&Wrap<T>> = None\n    return 1\n", STORED, "None");
    placed("type Id:\n    k: U64\n\nimpl fn(Seen) -> Seen for Id:\n    fn call(self: &Id, seen: Seen) -> Seen:\n        return seen\n", "its result holds no reference", "impl");
    placed("type Wrap<T>:\n    inner: T\n\nfn deep<T>(value: T, n: U64) -> U64:\n    if n == 0:\n        return 0\n    return deep(Wrap(value), n - 1)\n", "polymorphic recursion", "deep");
}
