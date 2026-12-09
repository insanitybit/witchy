//! Traits: declaring, implementing, bounding, and what each refusal says.
use crate::diagnostic::Diagnostic;
const TYPES:&str="trait Area:\n    fn area(self: &Self) -> U64\n\ntrait Same:\n    fn same(self: &Self, other: &Self) -> Bool\n\ntype Square:\n    side: U64\n\ntype Plain:\n    value: U64\n\ntype Holder:\n    data: Box<U8>\n\ntype Pair<T>:\n    first: T\n    second: T\n\nimpl Area for Square:\n    fn area(self: &Square) -> U64:\n        return (*self).side\n\nimpl Area for Holder:\n    fn area(self: &Holder) -> U64:\n        return 1\n\nimpl Same for Square:\n    fn same(self: &Square, other: &Square) -> Bool:\n        return (*self).side == (*other).side\n\nimpl<T: Same> Same for Pair<T>:\n    fn same(self: &Pair<T>, other: &Pair<T>) -> Bool:\n        return (*self).first.same(&(*other).first)\n\nfn twice<T: Area>(shape: &T) -> U64:\n    return shape.area() + shape.area()\n\n";
fn checked(rest:&str)->Result<(),Diagnostic>{
    let source=format!("{TYPES}{rest}\nfn main():\n    return\n");
    let logical=super::check::program(&super::parse(&source)?)?;super::instances::prepare(logical)?;Ok(())
}
fn refused(rest:&str)->String{checked(rest).expect_err(rest).message.to_string()}
#[test]
fn bounded_code_calls_the_methods_of_its_bounds(){
    checked("fn run(square: Square) -> U64:\n    return twice(&square) + square.area()\n").unwrap();
    checked("fn both<T: Area + Same>(left: &T, right: &T) -> U64:\n    if left.same(right):\n        return left.area()\n    return twice(right)\n\nfn run(square: Square) -> U64:\n    return both(&square, &square)\n").unwrap();
    // `Any` and a trait together: an owner is passed through and still measured.
    checked("fn keep<T: Any + Area>(shape: T) -> T:\n    let size = shape.area()\n    return shape\n\nfn run(holder: Holder) -> Holder:\n    return keep(holder)\n").unwrap();
    checked("fn run(left: Pair<Square>, right: Pair<Square>) -> Bool:\n    return left.same(&right)\n").unwrap();
}
#[test]
fn a_bound_is_met_by_an_impl_or_by_the_callers_own_bound(){
    assert!(refused("fn run(plain: Plain) -> U64:\n    return twice(&plain)\n").contains("`Plain` does not implement `Area`"));
    assert!(refused("fn outer<T>(shape: &T) -> U64:\n    return twice(shape)\n").contains("does not implement `Area`"));
    assert!(refused("fn outer<T: Same>(shape: &T) -> U64:\n    return twice(shape)\n").contains("does not implement `Area`"));
    // A conditional impl holds only where its own bound does.
    assert!(refused("fn run(left: Pair<Plain>, right: Pair<Plain>) -> Bool:\n    return left.same(&right)\n").contains("`Plain` does not implement `Same`"));
    assert!(refused("fn outer<T: Missing>(shape: &T) -> U64:\n    return 0\n").contains("names a declared trait"));
}
#[test]
fn a_type_parameter_has_only_the_methods_of_its_bounds(){
    assert!(refused("fn outer<T>(shape: &T) -> U64:\n    return shape.area()\n").contains("no trait this type parameter is bound by"));
    assert!(refused("fn outer<T: Same>(shape: &T) -> U64:\n    return shape.area()\n").contains("no trait this type parameter is bound by"));
}
#[test]
fn an_impl_matches_its_trait(){
    assert!(refused("impl Area for Plain:\n    fn area(self: &Plain, extra: U64) -> U64:\n        return 1\n").contains("must match the trait's"));
    assert!(refused("impl Area for Plain:\n    fn area(self: Plain) -> U64:\n        return 1\n").contains("must match the trait's"));
    assert!(refused("impl Area for Plain:\n    fn area(self: &Plain) -> Bool:\n        return true\n").contains("must match the trait's"));
    assert!(refused("impl Same for Plain:\n    fn other(self: &Plain) -> U64:\n        return 1\n").contains("not one of the trait's"));
    assert!(refused("trait Two:\n    fn one(self: &Self) -> U64\n    fn two(self: &Self) -> U64\n\nimpl Two for Plain:\n    fn one(self: &Plain) -> U64:\n        return 1\n").contains("provides every method"));
    assert!(refused("impl Missing for Plain:\n    fn area(self: &Plain) -> U64:\n        return 1\n").contains("names a declared trait"));
    assert!(refused("impl Area for Square:\n    fn area(self: &Square) -> U64:\n        return 2\n").contains("implements a trait once"));
    assert!(refused("impl Area for Plain:\n    fn area(self: &Plain) -> U64:\n        requires self.value > 0\n        ensures result == 1\n        proof:\n            auto\n        return 1\n").contains("cannot add `requires`"));
}
#[test]
fn signatures_and_bodies_are_where_they_belong(){
    assert!(checked("trait Bad:\n    fn area(self: &Self) -> U64:\n        return 1\n").is_err());
    assert!(checked("fn bare(value: U64) -> U64\n").is_err());
    assert!(checked("impl Area for Plain:\n    fn area(self: &Plain) -> U64\n").is_err());
}
#[test]
fn the_unit_type_takes_a_trait(){
    // `Discard` is the language's, and `()` is discarded by doing nothing: it meets the bound
    // alone and inside a `Result`, as a value a generic function is handed.
    let drop="fn drop_it<R: Any + Discard>(value: R):\n    value.discard()\n\nfn nothing():\n    return\n\nfn fine() -> Result<(), U64>:\n    return Ok(())\n\n";
    checked(&format!("{drop}fn run():\n    drop_it(())\n    drop_it(nothing())\n    drop_it(fine())\n")).unwrap();
    // A program's own trait is implemented for it the same way; its receiver is the one unit parameter.
    checked("trait Zero:\n    fn zero(self: Self) -> U64\n\nimpl Zero for ():\n    fn zero(self: ()) -> U64:\n        return 0\n\nfn ask<T: Zero>(value: T) -> U64:\n    return value.zero()\n\nfn run() -> U64:\n    return ask(())\n").unwrap();
    // A trait `()` has no impl of is still refused, by its name.
    assert!(refused("fn outer<T: Area>(shape: T) -> U64:\n    return 0\n\nfn run() -> U64:\n    return outer(())\n").contains("`()` does not implement `Area`"));
    // Only a trait is implemented for it, once, and no other function takes a unit parameter.
    assert!(refused("impl ():\n    fn zero(self: ()) -> U64:\n        return 0\n").contains("names a declared type"));
    assert!(refused("impl Discard for ():\n    fn discard(self: ()):\n        return\n\nfn run<R: Discard>(value: R):\n    value.discard()\n").contains("implements a trait once"));
    assert!(refused("fn take(value: ()) -> U64:\n    return 0\n").contains("unit parameters are unsupported"));
}
#[test]
fn a_bound_handed_on_fixes_the_callees_type_parameter(){
    // `R` of `inner` is in no parameter: `W: Makes<R>`, handed on as `outer`'s own `W: Makes<R>`, fixes it.
    let makes="trait Makes<R>:\n    fn make(self: &Self) -> R\n\nfn inner<R, W: Makes<R>>(work: &W) -> U64:\n    let made: R = work.make()\n    return 1\n\n";
    checked(&format!("{makes}fn outer<R, W: Makes<R>>(work: &W) -> U64:\n    return inner(work)\n")).unwrap();
    // With no such bound of its own, nothing fixes it.
    assert!(refused(&format!("{makes}fn outer<W>(work: &W) -> U64:\n    return inner(work)\n")).contains("ambiguous type arguments"));
}
const ERRORS:&str="type Low:\n    code: U64\n\ntype High:\n    Number(U64)\n    Lower(Low)\n\nimpl From<U64> for High:\n    fn from(code: U64) -> High:\n        return Number(code)\n\nimpl From<Low> for High:\n    fn from(low: Low) -> High:\n        return Lower(low)\n\nfn number() -> Result<U64, U64>:\n    return Err(1)\n\nfn low() -> Result<U64, Low>:\n    return Err(Low(2))\n\nfn flag() -> Result<U64, Bool>:\n    return Err(true)\n\nfn lift<F: From<U64>>(code: U64) -> F:\n    return From.from(code)\n\n";
#[test]
fn question_mark_converts_through_the_from_of_the_error_it_met(){
    let with=|rest:&str|checked(&format!("{ERRORS}{rest}"));
    let refused=|rest:&str|with(rest).expect_err(rest).message.to_string();
    // Two conversions into one type: each `?` calls the one that takes its error.
    with("fn both() -> Result<U64, High>:\n    let a = number()?\n    let b = low()?\n    return Ok(a + b)\n").unwrap();
    // Written out, the value's type chooses.
    with("fn run() -> High:\n    let low = Low(1)\n    return High.from(low)\n").unwrap();
    with("fn run() -> High:\n    return High.from(7)\n").unwrap();
    assert!(refused("fn run() -> High:\n    return High.from(true)\n").contains("`High` has no `impl From<Bool>`"));
    // A bound is met by the conversion from that type, and `From.from` calls it.
    with("fn run() -> High:\n    return lift(3)\n").unwrap();
    assert!(refused("fn run() -> Low:\n    return lift(3)\n").contains("`Low` does not implement `From<U64>`"));
    // No conversion: the refusal names the impl to write.
    assert!(refused("fn run() -> Result<U64, High>:\n    let a = flag()?\n    return Ok(a)\n").contains("`impl From<Bool> for High`"));
    // A method named `from` is not one.
    assert!(refused("impl Low:\n    pub fn from(flag: Bool) -> Low:\n        return Low(0)\n\nfn run() -> Result<U64, Low>:\n    let a = flag()?\n    return Ok(a)\n").contains("`impl From<Bool> for Low`"));
    // One impl for each pair of types, an alias being the type it names.
    assert!(refused("impl From<U64> for High:\n    fn from(code: U64) -> High:\n        return Number(code + 1)\n").contains("`High` already has a conversion from `U64`"));
    assert!(refused("type Code = U64\n\nimpl From<Code> for High:\n    fn from(code: Code) -> High:\n        return Number(code + 1)\n").contains("`High` already has a conversion from `U64`"));
    assert!(refused("impl<T> From<T> for T:\n    fn from(value: T) -> T:\n        return value\n").contains("made of itself already"));
    assert!(refused("impl From<Bool> for High:\n    fn from(flag: Bool) -> U64:\n        return 1\n").contains("must match the trait's"));
}
#[test]
fn an_anonymous_record_has_discard_when_each_field_does(){
    const DROP:&str="fn drop_it<R: Any + Discard>(value: R):\n    value.discard()\n\n";
    checked(&format!("{DROP}fn run():\n    let pair: (U64, Bool) = (1, true)\n    drop_it(pair)\n")).unwrap();
    checked(&format!("{DROP}fn run():\n    let nested: ((U64, U64), Bool, U64) = ((1, 2), true, 3)\n    drop_it(nested)\n    let labelled = .{{left: 1, right: (2, 3)}}\n    labelled.discard()\n")).unwrap();
    // A field without the trait: the tuple does not have it either.
    assert!(refused(&format!("{DROP}fn run(holder: Holder):\n    drop_it((holder, 1))\n")).contains("`Holder` does not implement `Discard`"));
    // `Discard` alone: it has no other trait.
    assert!(refused("fn run() -> U64:\n    let pair: (U64, U64) = (1, 2)\n    return twice(&pair)\n").contains("does not implement `Area`"));
}
