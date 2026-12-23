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
    assert!(refused("impl Area for Square:\n    fn area(self: &Square) -> U64:\n        return 2\n").contains("this impl of `Area` overlaps another"));
    assert!(refused("impl Area for Plain:\n    fn area(self: &Plain) -> U64:\n        requires self.value > 0\n        ensures result == 1\n        proof:\n            auto\n        return 1\n").contains("cannot add `requires`"));
}
#[test]
fn signatures_and_bodies_are_where_they_belong(){
    // A trait method with a body is a default (`an_impl_has_the_default_methods_it_leaves_out`).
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
    assert!(refused("impl Discard for ():\n    fn discard(self: ()):\n        return\n\nfn run<R: Discard>(value: R):\n    value.discard()\n").contains("this impl of `Discard` overlaps another"));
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
    assert!(refused("fn run() -> High:\n    return High.from(true)\n").contains("`High` does not implement `From<Bool>`; it implements `From<U64>` and `From<Low>`"));
    // A bound is met by the conversion from that type, and `From.from` calls it.
    with("fn run() -> High:\n    return lift(3)\n").unwrap();
    assert!(refused("fn run() -> Low:\n    return lift(3)\n").contains("`Low` does not implement `From<U64>`"));
    // No conversion: the refusal names the impl to write.
    assert!(refused("fn run() -> Result<U64, High>:\n    let a = flag()?\n    return Ok(a)\n").contains("`impl From<Bool> for High`"));
    // A method named `from` is not one.
    assert!(refused("impl Low:\n    pub fn from(flag: Bool) -> Low:\n        return Low(0)\n\nfn run() -> Result<U64, Low>:\n    let a = flag()?\n    return Ok(a)\n").contains("`impl From<Bool> for Low`"));
    // One impl for each pair of types, an alias being the type it names.
    assert!(refused("impl From<U64> for High:\n    fn from(code: U64) -> High:\n        return Number(code + 1)\n").contains("this impl of `From` overlaps another"));
    assert!(refused("type Code = U64\n\nimpl From<Code> for High:\n    fn from(code: Code) -> High:\n        return Number(code + 1)\n").contains("this impl of `From` overlaps another"));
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
const HOLDS:&str="trait Holds<T>:\n    fn count(self: &Self) -> U64\n\nimpl<T> Holds<T> for Pair<T>:\n    fn count(self: &Pair<T>) -> U64:\n        return 2\n\ntype Both<T, P>:\n    left: P\n    spare: T\n\nimpl<T, P: Holds<T>> Holds<T> for Both<T, P>:\n    fn count(self: &Both<T, P>) -> U64:\n        return (*self).left.count() + 1\n\nfn total<C: Holds<U64>>(holder: &C) -> U64:\n    return holder.count()\n\nfn any<T, C: Holds<T>>(holder: &C) -> U64:\n    return holder.count()\n\n";
#[test]
fn a_bound_with_arguments_is_met_by_an_impl_with_type_parameters_of_its_own(){
    // The impl's trait arguments name its own parameters: the type's arguments take their place.
    checked(&format!("{HOLDS}fn run(pair: Pair<U64>) -> U64:\n    return total(&pair)\n")).unwrap();
    assert!(refused(&format!("{HOLDS}fn run(pair: Pair<Bool>) -> U64:\n    return total(&pair)\n")).contains("`Pair<Bool>` does not implement `Holds<U64>`; it implements `Holds<Bool>`"));
    // A parameter only a bound names is fixed by what the impl gives the type.
    checked(&format!("{HOLDS}fn run(pair: Pair<Bool>) -> U64:\n    return any(&pair)\n")).unwrap();
    // In generic code the arguments are the caller's own parameter.
    checked(&format!("{HOLDS}fn outer<T>(pair: &Pair<T>) -> U64:\n    return any(pair)\n\nfn run(pair: Pair<U64>) -> U64:\n    return outer(&pair)\n")).unwrap();
    assert!(refused(&format!("{HOLDS}fn outer<T>(pair: &Pair<T>) -> U64:\n    return total(pair)\n")).contains("does not implement `Holds<U64>`"));
    // The impl's own bounds give arguments too, read the same way.
    checked(&format!("{HOLDS}fn run(both: Both<U64, Pair<U64>>) -> U64:\n    return total(&both)\n")).unwrap();
    assert!(refused(&format!("{HOLDS}fn run(both: Both<U64, Pair<Bool>>) -> U64:\n    return total(&both)\n")).contains("`Pair<Bool>` does not implement `Holds<U64>`"));
}
const ONCE:&str="fn run_once<R: Any, W: Any + once fn() -> R>(work: W) -> R:\n    return work.call_once()\n\nfn spent<T: Any + Discard>(value: T) -> U64:\n    value.discard()\n    return 1\n\n";
#[test]
fn the_compilers_own_names_are_not_written_in_source(){
    // A call trait is written `fn(A) -> R` or `once fn(A) -> R`: in a bound, an impl, a
    // declaration, a type, an expression. No fixture holds these, since no `.wy` file in the
    // repository writes such a name.
    let call="write the trait as `fn(A) -> R`";
    let once="write the trait as `once fn(A) -> R`";
    assert!(refused("fn apply<F: WitchyFn1<U64, U64>>(f: F) -> U64:\n    return f.call(1)\n").contains(call));
    assert!(refused("type Plain:\n    k: U64\n\nimpl WitchyFn1<U64, U64> for Plain:\n    fn call(self: &Plain, a0: U64) -> U64:\n        return a0\n").contains(call));
    assert!(refused("trait WitchyFn2<A, B, R>:\n    fn grab(self: &Self, a: A, b: B) -> A\n").contains(call));
    assert!(refused("fn run_once<R: Any, W: Any + WitchyOnce0<R>>(work: W) -> R:\n    return work.call_once()\n").contains(once));
    assert!(refused("type Job:\n    n: U64\n\nimpl WitchyOnce1<U64, U64> for Job:\n    fn call_once(self: Job, a0: U64) -> U64:\n        return a0\n    fn discard(self: Job):\n        return\n").contains(once));
    // Every other name of the compiler's own: the template names, and any like them.
    let own="a name that begins `Witchy` and a capital letter is the compiler's own";
    for name in ["WitchyCall", "WitchyClosure", "WitchyResult", "WitchyArgument0", "WitchyFormat", "WitchyGrants", "WitchyThing"] {
        assert!(refused(&format!("type {name}:\n    n: U64\n")).contains(own), "{name}");
        assert!(refused(&format!("fn run(n: U64) -> U64:\n    let made: {name} = n\n    return n\n")).contains(own), "{name}");
    }
    // A derive recipe is source too.
    assert!(refused("derive Marked:\n    impl WitchyFn1<U64, U64> for Self:\n        fn call(self: &Self, a0: U64) -> U64:\n            return a0\n").contains(call));
    // In a comment or a literal it is text, and a name in another case is a program's own.
    checked("// WitchyFn1 was the name.\nfn witchy_fn(n: U64) -> U64:\n    let Witchyness: U64 = n\n    return Witchyness\n").unwrap();
}
#[test]
fn a_closure_in_a_generic_function_is_generic_over_the_parameters_it_names(){
    // Work that takes over a `T`: `Closure<T>` with `impl<T: Any + Discard> once fn() -> U64`.
    checked(&format!("{ONCE}fn through<T: Any + Discard>(value: T) -> U64:\n    let held: T = value\n    return run_once(fn() -> U64: spent(held))\n\nfn run(n: U64, pair: (U64, Bool)) -> U64:\n    return through(n) + through(pair)\n")).unwrap();
    // One inside another: the outer names what the inner does.
    checked(&format!("{ONCE}fn through<T: Any + Discard>(value: T) -> U64:\n    let held: T = value\n    return run_once(fn() -> U64: run_once(fn() -> U64: spent(held)) + 1)\n\nfn run(n: U64) -> U64:\n    return through(n)\n")).unwrap();
    // Called again and again: it borrows a `T` and takes one by reference.
    checked("fn both<T: Same>(left: &T, right: &T) -> Bool:\n    let check = fn(other: &T) -> Bool: other.same(left)\n    return check(right) && check(left)\n\nfn run(square: Square) -> Bool:\n    return both(&square, &square)\n").unwrap();
    // In a method of a generic type, naming the impl's parameter and the method's own.
    checked(&format!("{ONCE}impl<T: Any + Discard> Pair<T>:\n    fn spend<U: Any + Discard>(self: Pair<T>, other: U) -> U64:\n        let Pair(first, second) = self\n        let mine: T = first\n        let also: T = second\n        let theirs: U = other\n        return run_once(fn() -> U64: spent(mine) + spent(also) + spent(theirs))\n\nfn run(pair: Pair<U64>, flag: Bool) -> U64:\n    return pair.spend(flag)\n")).unwrap();
    // It names `T` in its argument alone: the record's type arguments are given, not inferred.
    checked("fn run_with<T: Any, W: Any + once fn(&T) -> U64>(work: W, lent: &T) -> U64:\n    return work.call_once(lent)\n\nfn measured<T: Any + Area>(shape: &T, times: U64) -> U64:\n    return run_with(once fn(shape: &T) -> U64: shape.area() * times, shape)\n\nfn run(square: Square) -> U64:\n    return measured(&square, 3)\n").unwrap();
    // What it takes over is given up if it never runs: the parameter says how.
    assert!(refused(&format!("{ONCE}fn keep<T: Any>(value: T) -> T:\n    return value\n\nfn through<T: Any>(value: T) -> T:\n    let held: T = value\n    return run_once(once fn() -> T: keep(held))\n")).contains("`held` is taken over by this closure"));
    // Its bounds are the function's: another shape is still refused.
    assert!(refused(&format!("{ONCE}fn wants<W: Any + once fn() -> Bool>(work: W) -> Bool:\n    return work.call_once()\n\nfn through<T: Any + Discard>(value: T) -> Bool:\n    let held: T = value\n    return wants(fn() -> U64: spent(held))\n")).contains("does not implement `once fn() -> Bool`"));
    // Without `Any`, work could be copied and run twice, whatever it holds.
    assert!(refused(&format!("{ONCE}fn twice_run<W: once fn() -> U64>(work: W) -> U64:\n    let a = work\n    return a.call_once() + work.call_once()\n\nfn through<T: Any + Discard>(value: T) -> U64:\n    let held: T = value\n    return twice_run(fn() -> U64: spent(held))\n\nfn run(holder: Holder) -> U64:\n    return through(holder)\n")).contains("could be copied and run twice"));
}
#[test]
fn a_record_of_numbers_taken_over_by_work_needs_no_discard(){
    // What work took over is given up as a scope's end gives up a value of its type.
    checked(&format!("{ONCE}fn sized(pair: Pair<U64>, plain: Plain) -> U64:\n    return pair.first + plain.value\n\nfn run(pair: Pair<U64>, plain: Plain) -> U64:\n    return run_once(fn() -> U64: sized(pair, plain))\n")).unwrap();
}
const START:&str="trait Start:\n    fn zero() -> Self\n    fn value(self: &Self) -> U64\n\nimpl Start for U64:\n    fn zero() -> U64:\n        return 0\n    fn value(self: &U64) -> U64:\n        return *self\n\nimpl Start for Square:\n    fn zero() -> Square:\n        return Square(0)\n    fn value(self: &Square) -> U64:\n        return (*self).side\n\ntrait Made<E>:\n    fn made(from: E) -> Self\n\nimpl Made<U64> for Square:\n    fn made(from: U64) -> Square:\n        return Square(from)\n\n";
#[test]
fn a_method_without_a_receiver_is_called_on_a_type_parameter(){
    checked(&format!("{START}fn first<T: Start>(like: &T) -> U64:\n    let zero: T = T.zero()\n    return zero.value() + T.zero().value()\n\nfn run(square: Square, n: U64) -> U64:\n    return first(&square) + first(&n)\n")).unwrap();
    // The trait's arguments are the bound's.
    checked(&format!("{START}fn build<T: Made<U64>>(n: U64) -> T:\n    return T.made(n)\n\nfn run() -> Square:\n    return build(3)\n")).unwrap();
    assert!(refused(&format!("{START}fn build<T: Made<U64>>(yes: Bool) -> T:\n    return T.made(yes)\n")).contains("does not implement `Made<Bool>`"));
    // In a closure, which is then generic over `T`.
    checked(&format!("{START}fn later<T: Start>(like: &T, n: U64) -> U64:\n    let add = fn(more: U64) -> U64: T.zero().value() + more\n    return add(n)\n\nfn run(square: Square) -> U64:\n    return later(&square, 2)\n")).unwrap();
    assert!(refused(&format!("{START}fn read<T: Start>(like: &T) -> U64:\n    return T.value(like)\n")).contains("`value` takes a receiver"));
    assert!(refused(&format!("{START}fn read<T: Same>(like: &T) -> T:\n    return T.zero()\n")).contains("no trait `T` is bound by has a method `zero`"));
}

const KEEPS:&str="trait Keeps<T>:\n    fn hold(self: &Self, value: T) -> U64\n\nimpl Keeps<U64> for Plain:\n    fn hold(self: &Plain, value: U64) -> U64:\n        return value\n\nimpl Keeps<Bool> for Plain:\n    fn hold(self: &Plain, value: Bool) -> U64:\n        return 0\n\n";
#[test]
fn a_type_takes_an_impl_for_each_list_of_trait_arguments(){
    let with=|rest:&str|checked(&format!("{KEEPS}{rest}"));
    let refused=|rest:&str|with(rest).expect_err(rest).message.to_string();
    // The argument's type says which impl: by a method call, the trait's name, or a bound.
    with("fn run(plain: Plain) -> U64:\n    return plain.hold(1) + plain.hold(true) + Keeps.hold(&plain, false)\n").unwrap();
    with("fn through<T: Keeps<Bool>>(holder: &T) -> U64:\n    return holder.hold(true)\n\nfn run(plain: Plain) -> U64:\n    return through(&plain)\n").unwrap();
    // A bare number is a `U64`; no impl is tried for another type.
    assert!(refused("impl Keeps<U8> for Square:\n    fn hold(self: &Square, value: U8) -> U64:\n        return 1\n\nimpl Keeps<Bool> for Square:\n    fn hold(self: &Square, value: Bool) -> U64:\n        return 1\n\nfn run(square: Square) -> U64:\n    return square.hold(1)\n").contains("`Square` does not implement `Keeps<U64>`; it implements `Keeps<U8>` and `Keeps<Bool>`"));
    assert!(refused("fn through<T: Keeps<Bool>>(holder: &T) -> U64:\n    return holder.hold(true)\n\nfn run(square: Square) -> U64:\n    return through(&square)\n").contains("`Square` does not implement `Keeps<Bool>`"));
}
#[test]
fn no_two_impls_fit_one_type_and_argument_list(){
    let with=|rest:&str|checked(&format!("{KEEPS}{rest}"));
    let refused=|rest:&str|with(rest).expect_err(rest).message.to_string();
    assert!(refused("impl Keeps<U64> for Plain:\n    fn hold(self: &Plain, value: U64) -> U64:\n        return 2\n").contains("this impl of `Keeps` overlaps another"));
    // An alias is the type it names.
    assert!(refused("type Flag = Bool\n\nimpl Keeps<Flag> for Plain:\n    fn hold(self: &Plain, value: Flag) -> U64:\n        return 2\n").contains("this impl of `Keeps` overlaps another"));
    // An impl for every type beside a type's own: the headers are compared, never the bounds.
    assert!(refused("impl<X: Area> Keeps<U64> for X:\n    fn hold(self: &X, value: U64) -> U64:\n        return 2\n").contains("this impl of `Keeps` overlaps another"));
    with("impl<X: Area> Keeps<Square> for X:\n    fn hold(self: &X, value: Square) -> U64:\n        return 2\n").unwrap();
    // Over a generic type: `Pair<U64>` would have both of the first two; no type makes `Pair<T>` a `T`.
    assert!(refused("impl<T> Keeps<T> for Pair<T>:\n    fn hold(self: &Pair<T>, value: T) -> U64:\n        return 1\n\nimpl<T> Keeps<U64> for Pair<T>:\n    fn hold(self: &Pair<T>, value: U64) -> U64:\n        return 2\n").contains("this impl of `Keeps` overlaps another"));
    with("impl<T> Keeps<T> for Pair<T>:\n    fn hold(self: &Pair<T>, value: T) -> U64:\n        return 1\n\nimpl<T> Keeps<Pair<T>> for Pair<T>:\n    fn hold(self: &Pair<T>, value: Pair<T>) -> U64:\n        return 2\n").unwrap();
    // Two impls for every type.
    assert!(refused("trait Mark<T>:\n    fn mark(self: &Self, value: T) -> U64\n\nimpl<X> Mark<U64> for X:\n    fn mark(self: &X, value: U64) -> U64:\n        return 1\n\nimpl<X> Mark<X> for X:\n    fn mark(self: &X, value: X) -> U64:\n        return 2\n").contains("this impl of `Mark` overlaps another"));
}
const SEQ:&str="trait Seq:\n    type Item\n    fn first(self: &Self) -> Self.Item\n\nimpl Seq for Square:\n    type Item = U64\n    fn first(self: &Square) -> U64:\n        return self.side\n\nimpl Seq for Plain:\n    type Item = Bool\n    fn first(self: &Plain) -> Self.Item:\n        return self.value > 0\n\nfn head<I: Seq>(seq: &I) -> I.Item:\n    return seq.first()\n\n";
#[test]
fn an_impl_gives_each_associated_type_of_its_trait_once(){
    let with=|rest:&str|checked(&format!("{SEQ}{rest}"));
    let refused=|rest:&str|with(rest).expect_err(rest).message.to_string();
    assert!(refused("impl Seq for Holder:\n    fn first(self: &Holder) -> U64:\n        return 1\n").contains("gives its associated type `Item`"));
    assert!(refused("impl Seq for Holder:\n    type Item = U64\n    type Other = U64\n    fn first(self: &Holder) -> U64:\n        return 1\n").contains("`Seq` has no associated type `Other`"));
    assert!(refused("impl Seq for Holder:\n    type Item = U64\n    type Item = U64\n    fn first(self: &Holder) -> U64:\n        return 1\n").contains("`Item` is given twice"));
    assert!(refused("impl Seq for Holder:\n    type Item = Bool\n    fn first(self: &Holder) -> U64:\n        return 1\n").contains("must match the trait's"));
    // `type Item` is a copied value; `type Item: Any` may be an owner.
    assert!(refused("impl Seq for Holder:\n    type Item = Holder\n    fn first(self: &Holder) -> Holder:\n        return Holder(Box.new(1))\n").contains("declare it `type Item: Any`"));
    // For every type the impl could give: one that names an `Any` parameter may be an owner.
    assert!(refused("impl<T: Any> Seq for Pair<T>:\n    type Item = Pair<T>\n    fn first(self: &Pair<T>) -> Pair<T>:\n        return Pair(self.first, self.second)\n").contains("`Pair<T>` is not copied"));
    with("type Wrap<T>:\n    n: U64\n\nimpl<T> Seq for Wrap<T>:\n    type Item = Pair<T>\n    fn first(self: &Wrap<T>) -> Pair<T>:\n        return self.first()\n").unwrap();
    // A reference or a view names its lifetime: the impl's own. Given through the impl's type
    // parameter, it is the type argument's.
    let view="type View<'a>:\n    s: &'a Square\n\ntype Wrap<T>:\n    n: U64\n\n";
    assert!(refused(&format!("{view}impl Seq for Holder:\n    type Item = View\n    fn first(self: &Holder) -> View:\n        return self.first()\n")).contains("missing lifetime specifier"));
    assert!(refused("impl Seq for Holder:\n    type Item = &U64\n    fn first(self: &Holder) -> &U64:\n        return self.first()\n").contains("missing lifetime specifier"));
    with("type Held<'a>:\n    s: &'a Square\n\nimpl<'a> Seq for Held<'a>:\n    type Item = &'a Square\n    fn first(self: &Held<'a>) -> &'a Square:\n        return self.s\n").unwrap();
    with(&format!("{view}impl<T> Seq for Wrap<T>:\n    type Item = T\n    fn first(self: &Wrap<T>) -> T:\n        return self.first()\n\nfn count<I: Seq>(seq: &I) -> U64:\n    return 1\n\nfn run(wrap: Wrap<View>) -> U64:\n    return count(&wrap)\n")).unwrap();
    with("trait Family:\n    type Item<T>\nimpl Family for Square:\n    type Item<U> = U\n").unwrap();
    assert!(refused("trait Family:\n    type Item<T>\nimpl Family for Square:\n    type Item = U64\n").contains("missing family parameters"));
    with("trait Defaulted:\n    type Item = U64\nimpl Defaulted for Square\n").unwrap();
    assert!(refused("trait Bad:\n    type Item = Self.Item\n").contains("cyclic associated type binding"));
    assert!(refused("trait Bad:\n    const SIZE: U8\n").contains("an associated constant has kind U64 or Bool"));
}
#[test]
fn generic_code_names_an_associated_type_and_a_bound_binds_it(){
    let with=|rest:&str|checked(&format!("{SEQ}{rest}"));
    let refused=|rest:&str|with(rest).expect_err(rest).message.to_string();
    // The parameter's type gives the item's.
    with("fn run(square: Square, plain: Plain) -> U64:\n    let n: U64 = head(&square)\n    let b: Bool = head(&plain)\n    return n\n").unwrap();
    assert!(refused("fn run(plain: Plain) -> U64:\n    return head(&plain)\n").contains("Bool"));
    // Handed on, it is the same type; it is no other.
    with("fn outer<I: Seq>(seq: &I) -> I.Item:\n    let item: I.Item = head(seq)\n    return item\n").unwrap();
    assert!(with("fn outer<I: Seq>(seq: &I) -> U64:\n    return head(seq)\n").is_err());
    assert!(with("fn outer<I: Seq, J: Seq>(seq: &I, other: &J) -> I.Item:\n    return head(other)\n").is_err());
    // Bound to a type, or to another parameter.
    with("fn sum<I: Seq<Item = U64>>(seq: &I) -> U64:\n    return seq.first() + head(seq)\n\nfn run(square: Square) -> U64:\n    return sum(&square)\n").unwrap();
    assert!(refused("fn sum<I: Seq<Item = U64>>(seq: &I) -> U64:\n    return seq.first()\n\nfn run(plain: Plain) -> U64:\n    return sum(&plain)\n").contains("`Plain` gives `Bool` as its `Item`, and a `U64` is asked for here"));
    with("fn item<T, I: Seq<Item = T>>(seq: &I) -> T:\n    return seq.first()\n\nfn run(square: Square) -> U64:\n    return item(&square)\n").unwrap();
    with("fn pair<A: Seq, B: Seq<Item = A.Item>>(a: &A, b: &B) -> A.Item:\n    return b.first()\n\nfn run(square: Square) -> U64:\n    return pair(&square, &square)\n").unwrap();
    assert!(refused("fn pair<A: Seq, B: Seq<Item = A.Item>>(a: &A, b: &B) -> A.Item:\n    return b.first()\n\nfn run(square: Square, plain: Plain) -> U64:\n    return pair(&square, &plain)\n").contains("as its `Item`"));
    // Opaque: no methods, and the item's type never says whose it is.
    assert!(refused("fn outer<I: Seq>(seq: &I) -> U64:\n    return seq.first().area()\n").contains("an associated type, which has no methods here"));
    assert!(refused("fn pick<I: Seq>(item: I.Item) -> U64:\n    return 1\n\nfn run() -> U64:\n    return pick(3)\n").contains("nothing given here fixes `I`"));
    // Of two bounds, it is bound in the one meant.
    let bag="trait Bag:\n    type Item\n    fn any(self: &Self) -> Self.Item\n\n";
    assert!(refused(&format!("{bag}fn outer<I: Seq + Bag>(seq: &I) -> I.Item:\n    return seq.first()\n")).contains("is the associated type of two of `I`'s bounds"));
    with(&format!("{bag}fn outer<T, I: Seq<Item = T> + Bag>(seq: &I) -> T:\n    return seq.first()\n")).unwrap();
    assert!(refused("fn outer<I: Seq>(seq: &I) -> I.Other:\n    return seq.first()\n").contains("`I.Other` names no associated type"));
    // An adapter gives its inner type's item.
    with("type Skip<I>:\n    inner: I\n\nimpl<I: Seq> Seq for Skip<I>:\n    type Item = I.Item\n    fn first(self: &Skip<I>) -> I.Item:\n        return self.inner.first()\n\nfn run(square: Square) -> U64:\n    let twice: Skip<Skip<Square>> = Skip(Skip(square))\n    return head(&twice)\n").unwrap();
}

#[test]
fn opaque_return_preserves_trait_arguments_and_associated_equalities() {
    let program = super::parse(
        "fn items<T>() -> impl Iterator<Item = T> + Discard:\n    unreachable\n",
    ).unwrap();
    let declaration = program.declarations.iter().find_map(|declaration| {
        match declaration {
            crate::ast::Declaration::Function(function) if function.name == "items" => Some(function),
            _ => None,
        }
    }).unwrap();
    assert_eq!(declaration.result.render(), "impl Iterator<Item = T> + Discard");
}

#[test]
fn opaque_returns_check_the_hidden_type_and_its_declared_bound() {
    let missing_bound = refused("fn make() -> impl Area:\n    return Plain(3)\n");
    assert!(missing_bound.contains("`Plain` does not implement `Area`"), "{missing_bound}");
    let different_returns = refused(
        "fn make(flag: Bool) -> impl Area:\n    if flag:\n        return Square(3)\n    return Plain(3)\n",
    );
    assert!(different_returns.contains("type mismatch"), "{different_returns}");
}

#[test]
fn opaque_returns_have_declaration_identity() {
    checked("fn make() -> impl Area:\n    return Square(3)\n\nfn use_result():\n    let _ = make()\n").unwrap();
    let distinct = refused(
        "fn make() -> impl Area:\n    return Square(3)\n\nfn other() -> impl Area:\n    return Square(3)\n\nfn use_result(flag: Bool):\n    let _ = if flag: make() else: other()\n",
    );
    assert!(distinct.contains("mismatch"), "{distinct}");
}

#[test]
fn opaque_results_expose_only_their_declared_trait_methods() {
    checked(
        "fn make() -> impl Area:\n    return Square(3)\n\nfn use_result() -> U64:\n    let value = make()\n    return value.area()\n",
    ).unwrap();
    let hidden = refused(
        "impl Square:\n    fn extra(self: &Square) -> U64:\n        return 99\n\nfn make() -> impl Area:\n    return Square(3)\n\nfn use_result() -> U64:\n    let value = make()\n    return value.extra()\n",
    );
    assert!(hidden.contains("no declared bound"), "{hidden}");
}

#[test]
fn opaque_return_can_be_used_before_its_declaration() {
    checked(
        "fn use_result() -> U64:\n    let value = make()\n    return value.area()\n\nfn make() -> impl Area:\n    return Square(3)\n",
    ).unwrap();
}

#[test]
fn opaque_returns_resolve_forwarded_types_in_dependency_order() {
    checked(
        "fn outer() -> impl Area:\n    return middle()\n\nfn middle() -> impl Area:\n    return inner()\n\nfn inner() -> impl Area:\n    return Square(3)\n\nfn use_result() -> U64:\n    let value = outer()\n    return value.area()\n",
    ).unwrap();
    let cycle = refused(
        "fn outer() -> impl Area:\n    return inner()\n\nfn inner() -> impl Area:\n    return outer()\n",
    );
    assert!(cycle.contains("hidden type depends on an unresolved opaque return"), "{cycle}");
}

#[test]
fn opaque_return_dispatches_through_a_generic_consumer() {
    let source = format!("{TYPES}fn make() -> impl Area:\n    return Square(3)\n\nfn main():\n    let value = make()\n    let _ = twice(&value)\n");
    let logical = super::check::program(&super::parse(&source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
}

#[test]
fn opaque_iterator_exposes_and_checks_its_item_type() {
    let iterator = "type Count:\n    current: U64\n\nimpl Iterator for Count:\n    type Item = U64\n    fn next(self: &mut Count) -> Option<U64>:\n        if self.current == 0:\n            return None\n        self.current -= 1\n        return Some(self.current)\n";
    let source = format!("{iterator}\nfn count() -> impl Iterator<Item = U64>:\n    return Count(3)\n\nfn main():\n    for item in count():\n        let copy: U64 = item\n");
    let logical = super::check::program(&super::parse(&source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let generic = format!("{iterator}\nfn count() -> impl Iterator<Item = U64>:\n    return Count(3)\n\nfn first<I: Iterator<Item = U64>>(sequence: I) -> U64:\n    for item in sequence:\n        return item\n    return 0\n\nfn main():\n    let _ = first(count())\n");
    let logical = super::check::program(&super::parse(&generic).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let wrong = source.replace("Iterator<Item = U64>", "Iterator<Item = Bool>");
    let diagnostic = super::check::program(&super::parse(&wrong).unwrap()).err().unwrap();
    assert!(diagnostic.message.contains("gives `U64` as its `Item`"), "{}", diagnostic.message);
}

#[test]
fn owning_opaque_iterator_requires_and_uses_its_discard_bound() {
    let source = "type Count:\n    storage: Box<U64>\n    current: U64\n\nimpl Iterator for Count:\n    type Item = U64\n    fn next(self: &mut Count) -> Option<U64>:\n        if self.current == 0:\n            return None\n        self.current -= 1\n        return Some(self.current)\n\nimpl Discard for Count:\n    fn discard(self: Count):\n        let Count(storage, current) = self\n        let _ = memory.unbox(storage)\n\nfn count(storage: Box<U64>) -> impl Iterator<Item = U64> + Discard:\n    return Count(storage, 3)\n\nfn first(storage: Box<U64>) -> U64:\n    for item in count(storage):\n        return item\n    return 0\n\nfn main():\n    return\n";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let no_discard = source.replace("Item = U64> + Discard", "Item = U64>");
    let diagnostic = super::check::program(&super::parse(&no_discard).unwrap()).err().unwrap();
    assert!(diagnostic.message.contains("must expose its cleanup"), "{}", diagnostic.message);
}

#[test]
fn opaque_result_retains_only_its_declared_input_loan() {
    let source = "trait Read:\n    fn read(self: &Self) -> U64\n\ntype View<'a>:\n    number: &'a U64\n\nimpl<'a> Read for View<'a>:\n    fn read(self: &View<'a>) -> U64:\n        let number = self.number\n        return *number\n\nfn make<'a>(input: &'a U64, scratch: &U64) -> impl Read + 'a:\n    return View(input)\n\nfn main():\n    let mut input: U64 = 3\n    let mut scratch: U64 = 4\n    let view = make(&input, &scratch)\n    scratch = 5\n    let _ = view.read()\n";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let wrong_origin = source.replace("return View(input)", "return View(scratch)");
    let diagnostic = super::check::program(&super::parse(&wrong_origin).unwrap()).err().unwrap();
    assert!(diagnostic.message.contains("borrowed from `scratch`"), "{}", diagnostic.message);
    let live_loan = source.replace("scratch = 5", "input = 5");
    assert!(super::check::program(&super::parse(&live_loan).unwrap()).is_err());
    let dangling = source.replace("return View(input)", "let local: U64 = 7\n    return View(&local)");
    assert!(super::check::program(&super::parse(&dangling).unwrap()).is_err());
}

#[test]
fn trait_methods_returning_self_preserve_the_opaque_identity() {
    let source = "trait Advance:\n    fn advance(self: Self) -> Self\n    fn get(self: &Self) -> U64\n\ntype Counter:\n    value: U64\n\nimpl Advance for Counter:\n    fn advance(self: Counter) -> Counter:\n        return Counter(self.value + 1)\n    fn get(self: &Counter) -> U64:\n        return self.value\n\nfn make() -> impl Advance:\n    return Counter(41)\n\nfn main():\n    let start = make()\n    let end = start.advance()\n    let answer: U64 = end.get()\n";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
}

#[test]
fn trait_methods_preserve_self_inside_sum_results() {
    let source = "trait Step:\n    fn step(self: Self) -> Option<Self>\n    fn get(self: &Self) -> U64\n\ntype Counter:\n    value: U64\n\nimpl Step for Counter:\n    fn step(self: Counter) -> Option<Counter>:\n        return Some(Counter(self.value + 1))\n    fn get(self: &Counter) -> U64:\n        return self.value\n\nfn make() -> impl Step:\n    return Counter(41)\n\nfn main():\n    let start = make()\n    match start.step():\n        Some(next):\n            let answer: U64 = next.get()\n        None:\n            return\n";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
}

#[test]
fn opaque_trait_inputs_are_inferred_from_the_public_bound() {
    let source = "trait ReadAs<T>:\n    fn read(self: &Self) -> T\n\ntype Number:\n    value: U64\n\nimpl ReadAs<U64> for Number:\n    fn read(self: &Number) -> U64:\n        return self.value\n\nfn make() -> impl ReadAs<U64>:\n    return Number(3)\n\nfn main():\n    let value = make()\n    let answer = value.read()\n";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
}

#[test]
fn each_generic_opaque_instantiation_keeps_its_public_associated_type() {
    let source = "trait Read:\n    type Item\n    fn read(self: &Self) -> Self.Item\n\ntype Stored<T>:\n    item: T\n\nimpl<T> Read for Stored<T>:\n    type Item = T\n    fn read(self: &Stored<T>) -> T:\n        return self.item\n\nfn store<T>(value: T) -> impl Read<Item = T>:\n    return Stored(value)\n\nfn main():\n    let numeric = store(42)\n    let boolean = store(true)\n    let n: U64 = numeric.read()\n    let b: Bool = boolean.read()\n";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let swapped = source.replace("let b: Bool = boolean.read()", "let b: Bool = numeric.read()");
    assert!(super::check::program(&super::parse(&swapped).unwrap()).is_err());
}

#[test]
fn recursive_opaque_return_uses_the_hidden_type_of_its_base_case() {
    let source = format!("{TYPES}fn make(n: U64) -> impl Area:\n    if n == 0:\n        return Square(3)\n    return make(n - 1)\n\nfn main():\n    let value = make(3)\n    let answer: U64 = value.area()\n");
    let logical = super::check::program(&super::parse(&source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let reordered = source.replace(
        "if n == 0:\n        return Square(3)\n    return make(n - 1)",
        "if n != 0:\n        return make(n - 1)\n    return Square(3)",
    );
    let logical = super::check::program(&super::parse(&reordered).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
}

#[test]
fn a_generic_owning_opaque_adapter_forwards_discard() {
    let source = r#"
type Resource:
    data: Box<U64>

impl Discard for Resource:
    fn discard(self: Resource):
        let Resource(data) = self
        let _ = memory.unbox(data)

type Adapter<T>:
    owner: T
    remaining: U64

impl<T: Any> Iterator for Adapter<T>:
    type Item = U64
    fn next(self: &mut Adapter<T>) -> Option<U64>:
        if self.remaining == 0:
            return None
        self.remaining -= 1
        return Some(self.remaining)

impl<T: Any + Discard> Discard for Adapter<T>:
    fn discard(self: Adapter<T>):
        let Adapter(owner, remaining) = self
        owner.discard()

fn adapt<T: Any + Discard>(owner: T) -> impl Iterator<Item = U64> + Discard:
    return Adapter(owner, 3)

fn first(resource: Resource) -> U64:
    for item in adapt(resource):
        return item
    return 0

fn main(allocator: Allocator) -> Result<(), U64>:
    let data: Box<U64> = memory.try_box(&allocator, 42)?
    let _ = first(Resource(data))
    return Ok(())
"#;
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
}

#[test]
fn hidden_sum_variants_share_the_opaque_returns_lifetime() {
    let source = r#"
trait Tell:
    fn tell(self: &Self) -> U64

type Choice<'a>:
    Empty
    Present(&'a U64)

impl<'a> Tell for Choice<'a>:
    fn tell(self: &Choice<'a>) -> U64:
        return 7

fn view<'a>(input: &'a U64, other: &U64) -> impl Tell + 'a:
    return Present(input)

fn main():
    return
"#;
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    super::instances::prepare(logical).unwrap();
    let wrong_origin = source.replace("return Present(input)", "return Present(other)");
    let diagnostic = super::check::program(&super::parse(&wrong_origin).unwrap()).err().unwrap();
    assert!(diagnostic.message.contains("borrowed from `other`"), "{}", diagnostic.message);
}
const DEFAULTS:&str="trait Sized:\n    fn size(self: &Self) -> U64\n    fn doubled(self: &Self) -> U64:\n        return self.size() * 2\n    fn larger(self: &Self, other: &Self) -> Bool:\n        return self.doubled() > other.doubled()\n\nimpl Sized for Plain:\n    fn size(self: &Plain) -> U64:\n        return self.value\n\n";
#[test]
fn an_impl_has_the_default_methods_it_leaves_out(){
    // On the type, through a bound, and one default through another.
    checked(&format!("{DEFAULTS}fn run(plain: Plain) -> U64:\n    return plain.doubled()\n")).unwrap();
    checked(&format!("{DEFAULTS}fn through<T: Sized>(value: &T) -> Bool:\n    return value.larger(value)\n\nfn run(plain: Plain) -> Bool:\n    return through(&plain)\n")).unwrap();
    // An impl that writes the method has its own, and a generic impl has the default too.
    checked(&format!("{DEFAULTS}impl Sized for Square:\n    fn size(self: &Square) -> U64:\n        return self.side\n    fn doubled(self: &Square) -> U64:\n        return 7\n\nimpl<T: Sized> Sized for Pair<T>:\n    fn size(self: &Pair<T>) -> U64:\n        return self.first.size()\n\nfn run(pair: Pair<Square>) -> U64:\n    return pair.doubled()\n")).unwrap();
    // A method with no default is still the impl's to write.
    assert!(refused(&format!("{DEFAULTS}impl Sized for Square:\n    fn doubled(self: &Square) -> U64:\n        return 7\n")).contains("provides every method of the trait that has no default"));
}
#[test]
fn a_default_method_is_checked_against_its_trait_alone(){
    // `Self` is a type parameter bound by the trait: no field, and no other trait's method.
    assert!(refused("trait Sized:\n    fn size(self: &Self) -> U64\n    fn side_of(self: &Self) -> U64:\n        return self.side\n").contains("field place requires a record"));
    assert!(refused("trait Sized:\n    fn size(self: &Self) -> U64\n    fn other(self: &Self) -> U64:\n        return self.area()\n").contains("no trait this type parameter is bound by"));
    // A message names `Self` as the source does.
    let message=refused("trait Sized:\n    fn size(self: &Self) -> U64\n    fn other(self: &Self) -> U64:\n        return held(self)\n\nfn held<T: Any + Area>(shape: &T) -> U64:\n    return shape.area()\n");
    assert!(crate::diagnostic::source_spelling(&message).contains("`Self` does not implement `Area`"),"{message}");
    // A required generic method can be declared without a default.
    checked("trait Sized:\n    fn size(self: &Self) -> U64\n    fn plus<T>(self: &Self, other: T) -> U64\n").unwrap();
}
#[test]
fn a_type_parameter_has_a_trait_from_an_impl_for_every_type(){
    // `T: Area` has `Twice` from the impl for every `Area`, where a bound asks for it.
    checked("trait Twice:\n    fn twice_area(self: &Self) -> U64\n\nimpl<T: Area> Twice for T:\n    fn twice_area(self: &T) -> U64:\n        return self.area() * 2\n\nfn wants<T: Twice>(value: &T) -> U64:\n    return value.twice_area()\n\nfn outer<T: Area>(value: &T) -> U64:\n    return wants(value)\n").unwrap();
    assert!(refused("trait Twice:\n    fn twice_area(self: &Self) -> U64\n\nimpl<T: Area> Twice for T:\n    fn twice_area(self: &T) -> U64:\n        return self.area() * 2\n\nfn wants<T: Twice>(value: &T) -> U64:\n    return value.twice_area()\n\nfn outer<T: Same>(value: &T) -> U64:\n    return wants(value)\n").contains("does not implement `Area`"));
}
const SHARED:&str="trait Sized:\n    fn size(self: &Self) -> U64\n\ntrait Weighed:\n    fn size(self: &Self) -> U64\n\ntype Crate:\n    side: U64\n\nimpl Sized for Crate:\n    fn size(self: &Crate) -> U64:\n        return self.side\n\nimpl Weighed for Crate:\n    fn size(self: &Crate) -> U64:\n        return self.side * 9\n\n";
#[test]
fn two_traits_give_one_type_a_method_of_one_name(){
    // Each is called through its trait, or through a bound, which names one of them.
    checked(&format!("{SHARED}fn run(c: Crate) -> U64:\n    return Sized.size(&c) + Weighed.size(&c)\n")).unwrap();
    checked(&format!("{SHARED}fn held<T: Weighed>(value: &T) -> U64:\n    return value.size()\n\nfn run(c: Crate) -> U64:\n    return held(&c)\n")).unwrap();
    // The plain call names neither.
    assert!(refused(&format!("{SHARED}fn run(c: Crate) -> U64:\n    return c.size()\n")).contains("two traits give this type a method `size`"));
    // The type's own method of the name is what the plain call means.
    checked(&format!("{SHARED}impl Crate:\n    fn size(self: &Crate) -> U64:\n        return 1\n\nfn run(c: Crate) -> U64:\n    return c.size() + Sized.size(&c)\n")).unwrap();
    // One trait twice is still an overlap, and a type has one method of a name of its own.
    assert!(checked(&format!("{SHARED}impl Sized for Crate:\n    fn size(self: &Crate) -> U64:\n        return 2\n")).is_err());
    assert!(refused(&format!("{SHARED}impl Crate:\n    fn size(self: &Crate) -> U64:\n        return 1\n\nimpl Crate:\n    fn size(self: &Crate) -> U64:\n        return 2\n")).contains("a type has one method of each name of its own"));
}
const SUPERS:&str="trait Ranked: Area:\n    fn rank(self: &Self) -> U64\n\ntype Tile:\n    side: U64\n\nimpl Area for Tile:\n    fn area(self: &Tile) -> U64:\n        return self.side * self.side\n\nimpl Ranked for Tile:\n    fn rank(self: &Tile) -> U64:\n        return self.side\n\n";
#[test]
fn a_supertrait_is_a_bound_wherever_its_trait_is_one(){
    // A `T: Ranked` has `Area`'s methods, and is given where an `Area` is asked for.
    checked(&format!("{SUPERS}fn both<T: Ranked>(value: &T) -> U64:\n    return value.rank() + value.area()\n\nfn wants<T: Area>(value: &T) -> U64:\n    return value.area()\n\nfn hands<T: Ranked>(value: &T) -> U64:\n    return wants(value)\n\nfn run(tile: Tile) -> U64:\n    return both(&tile) + hands(&tile)\n")).unwrap();
    // A default method of the trait calls them too.
    checked(&format!("{SUPERS}trait Scored: Area:\n    fn bonus(self: &Self) -> U64\n    fn score(self: &Self) -> U64:\n        return self.area() + self.bonus()\n")).unwrap();
    // The other way there is nothing: an `Area` is not `Ranked`.
    assert!(refused(&format!("{SUPERS}fn down<T: Area>(value: &T) -> U64:\n    return value.rank()\n")).contains("no trait this type parameter is bound by"));
}
#[test]
fn an_impl_is_refused_where_its_type_lacks_a_supertrait(){
    assert!(refused("trait Ranked: Area:\n    fn rank(self: &Self) -> U64\n\ntype Tile:\n    side: U64\n\nimpl Ranked for Tile:\n    fn rank(self: &Tile) -> U64:\n        return self.side\n").contains("`Tile` does not implement `Area`"));
    assert!(refused("trait Ranked: Missing:\n    fn rank(self: &Self) -> U64\n").contains("a supertrait names a declared trait"));
    assert!(refused("trait Up: Down:\n    fn up(self: &Self) -> U64\n\ntrait Down: Up:\n    fn down(self: &Self) -> U64\n").contains("is its own supertrait"));
}
#[test]
fn a_where_clause_is_a_bound_of_its_parameter(){
    checked("fn held<T>(value: &T) -> U64 where T: Area:\n    return value.area()\n\nfn run(square: Square) -> U64:\n    return held(&square)\n").unwrap();
    checked("type Both<A, B>:\n    left: A\n    right: B\n\nimpl<A, B> Area for Both<A, B> where A: Area, B: Area:\n    fn area(self: &Both<A, B>) -> U64:\n        return self.left.area() + self.right.area()\n").unwrap();
    assert!(refused("fn held<T>(value: &T) -> U64 where U: Area:\n    return 1\n").contains("a `where` clause bounds a type parameter declared here"));
    assert!(refused("fn held<T>(value: &T) -> U64 where T: Area, T.Item: Area:\n    return 1\n").contains("`T.Item` is not one"));
}
#[test]
fn a_trait_gives_a_method_with_type_parameters_of_its_own(){
    let given="trait Sized:\n    fn size(self: &Self) -> U64\n    fn plus<T: Sized>(self: &Self, other: &T) -> U64:\n        return self.size() + other.size()\n\nimpl Sized for Square:\n    fn size(self: &Square) -> U64:\n        return self.side\n\nimpl Sized for Plain:\n    fn size(self: &Plain) -> U64:\n        return self.value\n\n";
    // On a type that implements the trait, and through a bound.
    checked(&format!("{given}fn run(square: Square, plain: Plain) -> U64:\n    return square.plus(&plain)\n")).unwrap();
    checked(&format!("{given}fn held<A: Sized, B: Sized>(a: &A, b: &B) -> U64:\n    return a.plus(b)\n\nfn run(square: Square, plain: Plain) -> U64:\n    return held(&square, &plain)\n")).unwrap();
    // An override keeps the generic signature. A type without the trait has no method.
    checked(&format!("{given}type Other:\n    n: U64\n\nimpl Sized for Other:\n    fn size(self: &Other) -> U64:\n        return 1\n    fn plus<T: Sized>(self: &Other, other: &T) -> U64:\n        return 2\n")).unwrap();
    assert!(refused(&format!("{given}fn run(holder: Holder, plain: Plain) -> U64:\n    return holder.plus(&plain)\n")).contains("no method of this name"));
}

#[test]
fn projection_evidence() {
    use super::logical_body::Ty;
    let prelude = "trait Read<T>:\n    type Out\n    fn read(self: &Self, arg: T) -> Self.Out\n";
    let source = |bounds: &str, result: &str| format!(
        "{prelude}fn probe<I: {bounds}, T>(input: &I, x: {result}) -> {result}:\n    return x\nfn main():\n    return\n"
    );
    let bounds = "Read<T, Out = U64> + Read<Bool, Out = Bool>";
    let program = super::parse(&source(bounds, "(I as Read<T>).Out")).unwrap();
    let declarations = super::check::reflect(&program).unwrap();
    let sig = &declarations.signatures["probe"];
    let Ty::Param { owner, index: 1 } = sig.projections[0].arguments[0] else { panic!("lost scoped argument") };
    let atom = |ty: Ty| match ty {
        Ty::Param { owner: scope, index } if scope == owner => format!("p0.{index}"),
        Ty::U64 => "U64".into(),
        Ty::Bool => "Bool".into(),
        _ => panic!("unsupported evidence term {ty:?}"),
    };
    assert_eq!(sig.projections.len(), 2);
    for p in &sig.projections {
        assert_eq!(p.arguments.len(), 1);
        println!("projection-v1 premise {} {} {} {} {}", atom(p.receiver), p.trait_name, atom(p.arguments[0]), p.name, atom(p.ty));
    }
    assert_eq!(sig.result, Ty::U64);
    println!("projection-v1 result {}", atom(sig.result));
    super::check::program(&program).unwrap();
    for (given, result, expected, verdict) in [
        (bounds, "I.Out", "(I as Read<Bool>).Out", "ambiguous"),
        ("Read<T, Out = U64> + Read<T, Out = Bool>", "U64", "conflicting bindings", "conflict"),
        (bounds, "(I as Read<U64>).Out", "no bound gives", "missing"),
    ] {
        let message = refused(&source(given, result).replace("fn main():\n    return\n", ""));
        assert!(message.contains(expected), "{message}");
        println!("projection-v1 {verdict}");
    }

    let schema = "trait Row:\n    type Key\ntrait Table:\n    type Row: Row\ntrait Database:\n    type Table: Table\n";
    let db = super::parse(&format!("{schema}fn key<D: Database>(db: &D, k: D.Table.Row.Key) -> D.Table.Row.Key:\n    return k\nfn main():\n    return\n")).unwrap();
    let declarations = super::check::reflect(&db).unwrap();
    let sig = &declarations.signatures["key"];
    let Ty::Param { owner, index: 3 } = sig.result else { panic!("lost key projection") };
    assert_eq!(sig.projections.len(), 3);
    for (i, p) in sig.projections.iter().enumerate() {
        assert!(p.arguments.is_empty());
        assert_eq!(p.receiver, Ty::Param { owner, index: i as u32 });
        let Ty::Param { owner: scope, index } = p.ty else { panic!("missing path step") };
        assert_eq!(scope, owner);
        assert_eq!(index, i as u32 + 1);
        println!("projection-v1 path p0.{} {} {} p0.{index}", i, p.trait_name, p.name);
    }
    println!("projection-v1 key p0.3");
    super::check::program(&db).unwrap();
    for ty in ["Square", "Plain"] {
        let program = format!("trait Score:\n    fn score(self: &Self) -> U64\nimpl Score for Square:\n    fn score(self: &Square) -> U64:\n        self.side\ntype Needed<T: Score> = U64\nfn read(x: Needed<{ty}>) -> U64:\n    x\n");
        let result = checked(&program);
        if let Err(err) = &result {
            assert!(err.message.contains("`Plain` does not implement `Score`"), "{err:?}");
        }
        assert_eq!(result.is_ok(), ty == "Square");
        println!("projection-v1 alias {ty} {}", result.is_ok());
    }
    let add = super::parse("trait Add<Rhs = Self>:\n    type Output\n    fn add(self: Self, other: Rhs) -> Self.Output\nfn plus<T: Add>(a: T, b: T) -> T.Output:\n    a.add(b)\nfn main():\n    return\n").unwrap();
    let declarations = super::check::reflect(&add).unwrap();
    let sig = &declarations.signatures["plus"];
    let [p] = sig.projections.as_slice() else { panic!("missing output") };
    assert_eq!(p.arguments, [sig.params[0]]);
    assert!(matches!(sig.params[0], Ty::Param { index: 0, .. }));
    assert_eq!(p.receiver, sig.params[0]);
    println!("projection-v1 default p0.0 {} p0.0", p.trait_name);
    super::check::program(&add).unwrap();

    let event = "trait Encode:\n    fn encode(self: &Self) -> U64\ntype Event<T>:\n    payload: T\nimpl Encode for Event<U64>:\n    fn encode(self: &Event<U64>) -> U64:\n        self.payload\nfn emit<T>(e: &Event<T>) -> U64 where Event<T>: Encode:\n    e.encode()\nfn outer<T>(e: &Event<T>) -> U64 where Event<T>: Encode:\n    emit(e)\n";
    for ty in ["U64", "Bool"] {
        let result = checked(&format!("{event}fn run(e: &Event<{ty}>) -> U64:\n    outer(e)\n"));
        if let Err(err) = &result {
            assert!(err.message.contains("does not implement `Encode`"), "{err:?}");
        }
        assert_eq!(result.is_ok(), ty == "U64");
        println!("projection-v1 where Event<{ty}> Encode {}", result.is_ok());
    }

    let storage = "trait Storage:
    type Buffer<T, const N: U64>: Any = [T; N]
type Defaulted:
    tag: U64
impl Storage for Defaulted
type Inline:
    tag: U64
type Heap:
    tag: U64
impl Storage for Inline:
    type Buffer<E, const K: U64> = [E; K]
impl Storage for Heap:
    type Buffer<E, const K: U64> = Box<[E; K]>
fn main():
    return
";
    let mut program = super::check::program(&super::parse(storage).unwrap()).unwrap();
    for policy in ["Inline", "Heap", "Defaulted"] {
        let [implementation] = program.impls.own("Storage", policy) else { panic!("missing storage impl") };
        for length in [16, 64] {
            let size = program.types.intern_constant(super::semantic_types::Constant::Number(length)).unwrap();
            let result = program.impls.project(&mut program.types, implementation.this, "Storage",
                &[Ty::U64, size], "Buffer", None, 0).unwrap();
            let (boxed, inner) = match result {
                Ty::OwnedBox(id) => (true, program.types.element_layouts()[id as usize].element),
                _ => (false, result),
            };
            let super::semantic_types::Kind::Array(Ty::U64, width) = program.types.get(inner).unwrap().kind
                else { panic!("wrong family representation") };
            let width = width.fixed();
            assert_eq!(width as u64, length);
            assert_eq!(boxed, policy == "Heap");
            println!("projection-v1 family {policy} U64 {width} {boxed}");
        }
    }

    let ordered = "type Packet<E, const Ready: Bool, const Count: U64>:
    data: E
trait Policy:
    type Input<const On: Bool, T, const N: U64> = Packet<T, On, N>
type Selected:
    id: U64
impl Policy for Selected
fn main():
    return
";
    let mut program = super::check::program(&super::parse(ordered).unwrap()).unwrap();
    let [selected] = program.impls.own("Policy", "Selected") else { panic!("missing policy") };
    use super::semantic_types::Constant;
    let flag = program.types.intern_constant(Constant::Flag(true)).unwrap();
    let size = program.types.intern_constant(Constant::Number(7)).unwrap();
    let inputs = [flag, Ty::U64, size];
    for (x, &a) in inputs.iter().enumerate() {
        for (y, &b) in inputs.iter().enumerate() {
            for (z, &c) in inputs.iter().enumerate() {
                let result = program.impls.project(&mut program.types, selected.this, "Policy",
                    &[a, b, c], "Input", None, 0);
                if let Ok(packet) = result {
                    assert_eq!(program.types.nominal(packet), Some("Packet"));
                    assert_eq!(program.types.arguments(packet), [Ty::U64, flag, size]);
                }
                println!("projection-v1 ordered {x}{y}{z} {}", result.is_ok());
            }
        }
    }
}

#[test]
fn dynamic_dispatch_only_emits_converted_targets() {
    let source = "dyn trait Rule:
    fn accepts(self: &Self) -> Bool
type Used:
    n: U64
type Unused:
    n: U64
impl Rule for Used:
    fn accepts(self: &Used) -> Bool:
        return self.n == 4
impl Rule for Unused:
    fn accepts(self: &Unused) -> Bool:
        return false
fn check(rule: &dyn Rule) -> Bool:
    return rule.accepts()
fn main():
    let item = Used(4)
    if !check(&item):
        unreachable
";
    let logical = super::check::program(&super::parse(source).unwrap()).unwrap();
    let plan = super::instances::prepare(logical).unwrap();
    let names: Vec<_> = plan.instances.iter().map(|i| i.function.name.as_str()).collect();
    assert!(names.contains(&"Used.accepts"), "{names:?}");
    assert!(!names.contains(&"Unused.accepts"), "{names:?}");
}

#[test]
fn one_path_in_a_branching_schema() {
    for depth in [4, 8, 13] {
        let mut source = String::new();
        for n in 0..depth {
            let next = n+1;
            source.push_str(&format!("trait T{n}:
    type Left: T{next}
    type Right: T{next}
    fn left(self: Self) -> Self.Left
    fn right(self: Self) -> Self.Right
"));
        }
        let path = format!("D{}.Value", ".Left".repeat(depth));
        let chain = ".left()".repeat(depth);
        source.push_str(&format!("trait T{depth}:
    type Value
    fn get(self: Self) -> Self.Value
type Record<D: T0>:
    value: {path}
    input: D
fn leaf<D: T0>(d: &D, x: {path}) -> {path}:
    return x
fn read<D: T0>(r: &Record<D>) -> {path}:
    return r.value
fn carry<P: T0>(r: Record<P>) -> Record<P>:
    return r
fn deep<D: T0>(d: D) -> {path}:
    return d{chain}.get()
type Envelope<G: T0>:
    record: Record<G>
fn forward<D: T0>(r: &Envelope<D>, flag: Bool) -> {path}:
    let keep: {path} = r.record.value
    if flag:
        return pass(r.record.input, keep)
    else:
        return keep
fn pass<D: T0>(d: D, v: {path}) -> {path}:
    return v
fn through<D: T0>(r: &Envelope<D>) -> {path}:
    let mid = r.record.input
    let value = mid{chain}.get()
    return value
trait Branch = T0
type Folder<D: Branch, M = Bool>:
    input: D
    marker: M
impl<D: Branch, M> Folder<D, M>:
    fn from_leaf(self: &Folder<D, M>, v: {path}) -> {path}:
        return v
fn via_folder<D: Branch>(r: &Folder<D>, v: {path}) -> {path}:
    r.from_leaf(v)
fn again<D: Branch>(d: D, n: Bool) -> D.Left:
    if n:
        return again(d, false)
    return d.left()
fn unused<D: T0>(d: D, n: U64) -> U64:
    let sample = [n, n]
    let k = n
    return k + 1
fn main():
    return
"));
        let program = super::parse(&source).unwrap();
        let declarations = super::check::reflect(&program).unwrap();
        let signature = &declarations.signatures["leaf"];
        assert_eq!(signature.params[1],signature.result);
        assert!(declarations.signatures["unused"].projections.is_empty());
        let again = &declarations.signatures["again"].projections;
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].name, "Left");
        // Each step uses just the projection its signature names.
        // Check the whole chain, including the parent slot and head.
        for name in ["leaf", "read", "carry", "forward", "pass", "via_folder", "deep", "through"] {
            let projections = &declarations.signatures[name].projections;
            assert_eq!(projections.len(), depth + 1, "{name}");
            for (i, p) in projections.iter().enumerate() {
                assert_eq!(p.trait_name, format!("T{i}"), "{name}");
                assert_eq!(p.name, if i == depth { "Value" } else { "Left" }, "{name}");
                if i != 0 { assert_eq!(p.receiver, projections[i - 1].ty, "{name}"); }
            }
        }
        super::check::program(&program).unwrap();
        let other = source.replacen("d.left()", "d.right()", 1);
        let error = super::check::program(&super::parse(&other).unwrap()).err().unwrap();
        let sibling = path.replacen("D.Left", "D.Right", 1);
        assert!(error.message.contains(&format!("expected `{path}`, found `{sibling}`")), "{}", error.message);
    }
}

/// Run only in the offline type-model comparison. A rejection must
/// concern the mutation itself, even in the absence of a concrete call.
#[test]
#[ignore = "offline projection comparison"]
fn projection_grid() {
    for seed in 0..40 {
        let query = seed % 5;
        let outputs = ["U64", "Bool"];
        let a = outputs[seed / 5 % 2];
        let b = outputs[if query == 4 { 1 - seed / 5 % 2 } else { seed / 10 % 2 }];
        let input = if query == 4 { "T" } else { "Bool" };
        let mut bounds = [format!("Read<T, Out = {a}>"), format!("Read<{input}, Out = {b}>")];
        if seed >= 20 { bounds.reverse(); }
        let path = match query {
            1 => "(I as Read<Bool>).Out",
            2 => "I.Out",
            3 => "(I as Read<U64>).Out",
            _ => "(I as Read<T>).Out",
        };
        let source = format!("trait Read<K>:\n    type Out\n    fn read(self: &Self, key: K) -> Self.Out\nfn probe<I: {}, T>(input: &I, x: {path}) -> {path}:\n    return x\nfn main():\n    return\n", bounds.join(" + "));
        let checked = super::parse(&source).and_then(|program| {
            let decls = super::check::reflect(&program)?;
            super::check::program(&program)?;
            Ok(decls.signatures["probe"].result)
        });
        let verdict = match checked {
            Ok(result) => {
                match result {
                    super::logical_body::Ty::U64 => "U64",
                    super::logical_body::Ty::Bool => "Bool",
                    t => panic!("seed {seed}: unexpected output {t:?}\n{source}"),
                }
            }
            Err(error) => {
                let message = error.message;
                if message.contains("conflicting bindings") { "conflict" }
                else if message.contains("no bound gives") { "missing" }
                else if message.contains("associated type of two") { "ambiguous" }
                else { panic!("seed {seed}: {message}\n{source}"); }
            }
        };
        println!("grid-v1 {seed} {verdict}");
    }
}

/// Vary the two trait applications and both ends of the interval.
#[test]
#[ignore = "offline associated constant comparison"]
fn constant_grid() {
    for seed in 0..32 {
        let keys = ["U64", "Bool"];
        let given = keys[seed % 2];
        let wanted = keys[seed / 2 % 2];
        let lo = 1 + seed / 4 % 2;
        let hi = 4 + seed / 8 % 2;
        let heads = if seed < 16 { "Layout<U64> + Layout<Bool>" } else { "Layout<Bool> + Layout<U64>" };
        let source = format!("trait Layout<K>:
    const WIDTH: U64
fn need<T: Any + Layout<{wanted}>>(x: &T) -> U64 where T.WIDTH >= 2, T.WIDTH <= 4:
    return T.WIDTH
fn probe<T: Any + {heads}>(x: &T) -> U64 where (T as Layout<{given}>).WIDTH >= {lo}, (T as Layout<{given}>).WIDTH <= {hi}:
    return need(x)
fn main():
    return
");
        let verdict = match super::parse(&source).and_then(|p| super::check::program(&p)) {
            Ok(_) => true,
            Err(e) if e.message.contains(&format!("Layout<{wanted}>.WIDTH")) && e.message.contains("2..=4") => false,
            Err(e) => panic!("seed {seed}: {}\n{source}", e.message),
        };
        println!("constant-v1 {seed} {verdict}");
    }
}

#[test]
#[ignore = "offline implementation selection comparison"]
fn implementation_grid() {
    for seed in 0..64usize {
        let types = ["U64", "Bool"];
        let input = types[seed / 2 % 2];
        let size = 1 + seed % 2;
        let wanted = types[seed / 8 % 2];
        let arg = if wanted == "Bool" { "true" } else { "1" };
        let n = 1 + seed / 4 % 2;
        let receiver = if seed / 16 % 2 == 0 { "A" } else { "B" };
        let blanket = "impl<T: Tagged> Fetch<U64, 1> for T:
    fn read(self: &T, k: U64) -> U64:
        return 11
";
        let exact = format!("impl Fetch<{input}, {size}> for A:
    fn read(self: &A, k: {input}) -> U64:
        return 22
");
        let heads = if seed < 32 { format!("{blanket}{exact}") } else { format!("{exact}{blanket}") };
        let source = format!("trait Fetch<K, const N: U64>:
    fn read(self: &Self, k: K) -> U64
type A:
    n: U64
type B:
    n: U64
trait Tagged:
    fn tag(self: &Self) -> U64
impl Tagged for A:
    fn tag(self: &A) -> U64:
        return self.n
impl Tagged for B:
    fn tag(self: &B) -> U64:
        return self.n
{heads}
fn use_it<R: Fetch<{wanted}, {n}>>(r: &R) -> U64:
    return r.read({arg})
fn main():
    let x = {receiver}(4)
    if use_it(&x) == 0:
        unreachable
");
        let verdict = match super::parse(&source).and_then(|p| super::check::program(&p)) {
            Ok(logical) => {
                let plan = super::instances::prepare(logical).unwrap();
                let methods: Vec<_> = plan.instances.iter().map(|i| i.function.name.as_str())
                    .filter(|name| name.contains(".read")).collect();
                match methods.as_slice() {
                    [only] if only.starts_with("A.") => "exact",
                    [only] if only.starts_with('#') => "blanket",
                    _ => panic!("seed {seed}: {methods:?}"),
                }
            }
            Err(e) if e.message.contains("overlaps another") => "overlap",
            Err(e) if e.message.contains("does not implement") && e.message.contains("Fetch") => "missing",
            Err(e) => panic!("seed {seed}: {}\n{source}", e.message),
        };
        println!("implementation-v1 {seed} {verdict}");
    }
}

#[test]
#[ignore = "offline relation transfer comparison"]
fn size_pair_grid() {
    let ops = ["<", "<=", ">", ">=", "==", "!="];
    let pairs = ["X, Y", "Y, X", "X, X", "2 * X + 1, 2 * Y + 1", "X + 1, Y"];
    for (i, assumption) in ops.iter().enumerate() {
        for (j, goal) in ops.iter().enumerate() {
            for (k, args) in pairs.iter().enumerate() {
                let source = format!("fn need<const A: U64, const B: U64>() -> U64 where A {goal} B:
    return A
fn probe<const X: U64, const Y: U64>() -> U64 where X <= 5, Y <= 5, X {assumption} Y:
    return need<{args}>()
fn main():
    return
");
                let verdict = match super::parse(&source).and_then(|p| super::check::program(&p)) {
                    Ok(_) => true,
                    Err(e) if e.message.contains("cannot establish the size relation") => false,
                    Err(e) => panic!("{}\n{source}", e.message),
                };
                println!("pair-v1 {i} {j} {k} {verdict}");
            }
        }
    }
}

#[test]
#[ignore = "offline symbolic array inference comparison"]
fn extent_grid() {
    use super::semantic_types::Constant;
    for a in 1..=4 {
        for b in 1..=4 {
            for c in 1..=6 {
                for d in 1..=4 {
                    let source = format!("fn width<const N: U64>(x: &[U64; {a} * N + {b}]) -> U64 where N <= 24:
    return N
fn caller<const N: U64>(x: &[U64; {c} * N + {d}]) -> U64 where N <= 10:
    return width(x)
fn main():
    return
");
                    let evidence = match super::parse(&source).and_then(|p| super::check::program(&p)) {
                        Ok(program) => {
                            let f = program.functions.iter().find(|f| f.name == "caller").unwrap();
                            let edge = f.calls.iter().find(|e| program.functions[e.definition.0 as usize].name == "width").unwrap();
                            let [answer] = edge.substitutions.as_slice() else { panic!("missing argument: {source}") };
                            if let super::logical_body::Ty::Param { owner, index } = *answer {
                                assert_eq!((owner, index), (f.definition, 0));
                                "1 0".to_owned()
                            } else {
                                let Some(Constant::Linear { base, weights, .. }) = program.types.constant(*answer)
                                    else { panic!("inferred a closed value: {source}") };
                                assert_eq!(weights.len(), 1);
                                let k = weights[&(f.definition, 0)];
                                format!("{k} {base}")
                            }
                        }
                        Err(e) if e.message.contains("array lengths do not determine one whole-number solution")
                            || e.message.contains("const argument of kind `U64` expected 0..=24") => "reject".into(),
                        Err(e) => panic!("{}\n{source}", e.message),
                    };
                    println!("extent-v1 {a} {b} {c} {d} {evidence}");
                }
            }
        }
    }
}

#[test]
#[ignore = "offline scalar header comparison"]
fn header_grid() {
    use super::semantic_types::Constant;
    let patterns = [
        ("<const X: U64>", "X, 1"), ("<const X: U64>", "X, 2"),
        ("<const X: U64>", "1, X"), ("<const X: U64>", "2, X"),
        ("<const X: U64>", "X, X"), ("<const X: U64, const Y: U64>", "X, Y"),
        ("<const X: U64, const Y: U64>", "Y, X"), ("", "2, 1"),
    ];
    let base = "type Grid<const W: U64, const H: U64>:
    value: U64
trait Reader:
    fn ordinal(self: &Self) -> U64
";
    let heads = ["", "&", "&mut "];
    let header = |i: usize| {
        let (binders, arguments) = patterns[i % patterns.len()];
        let target = format!("{}Grid<{arguments}>", heads[i / patterns.len()]);
        format!("impl{binders} Reader for {target}:
    fn ordinal(self: &{target}) -> U64:
        return 40
")
    };
    let count = heads.len() * patterns.len();
    for i in 0..count {
        let first = header(i);
        for j in 0..count {
            let second = header(j);
            let source = format!("{base}{first}{second}fn main():\n    return\n");
            let overlap = match super::parse(&source).and_then(|p| super::check::program(&p)) {
                Ok(_) => false,
                Err(e) if e.message.contains("overlaps another") => true,
                Err(e) => panic!("{}\n{source}", e.message),
            };
            println!("header-v2 overlap {i} {j} {overlap}");
        }
        for (r, actual) in ["g", "&g", "&mut g"].iter().enumerate() {
            for x in 1..=3 {
                for y in 1..=3 {
                    let source = format!("{base}{first}fn read<R: Any + Reader>(x: &R) -> U64:
    return x.ordinal()
fn main():
    let mut g = Grid<{x}, {y}>(3)
    let value = {actual}
    let _ = read(&value)
");
                    let result = super::parse(&source).and_then(|p| super::check::program(&p))
                        .and_then(super::instances::prepare);
                    let evidence = match result {
                        Ok(plan) => {
                            let mut selected = plan.instances.iter().filter(|i| i.function.name.contains(".ordinal"));
                            let instance = selected.next().expect("selected method");
                            assert!(selected.next().is_none());
                            let mut out = "yes".to_owned();
                            for &t in &instance.arguments {
                                let Some(Constant::Number(n)) = plan.types.constant(t) else { panic!("unexpected argument: {source}") };
                                out.push_str(&format!(" {n}"));
                            }
                            out
                        }
                        Err(e) if e.message.contains("does not implement `Reader`") => "no".to_owned(),
                        Err(e) => panic!("{}\n{source}", e.message),
                    };
                    println!("header-v2 bind {i} {r} {x} {y} {evidence}");
                }
            }
        }
    }
}

#[test]
#[ignore = "offline data formation comparison"]
fn formation_grid() {
    // No concrete impl can fill a gap. The argument order at the
    // application is deliberately different from the declaration's.
    fn clause(i: usize, slots: [&str; 2], life: &str) -> String {
        let head = ["Codec", "OtherCodec"][i / 12];
        let root = slots[(i / 2) % 2];
        let input = slots[i % 2];
        let receiver = match (i / 4) % 3 {
            0 => format!("Event<{root}>"),
            1 => format!("Other<{root}>"),
            _ => format!("for<'{life}> &'{life} {root}"),
        };
        format!("{receiver}: {head}<{input}>")
    }
    let base = "trait Codec<Key>:
    fn code(self: &Self, k: Key) -> U64
trait OtherCodec<Key>:
    fn other(self: &Self, k: Key) -> U64
type Event<A>:
    value: A
type Other<A>:
    data: A
";
    let shapes = [
        (" = U64", "n"),
        (":\n    field: U64", "Witness(n)"),
        (":\n    Present(U64)\n    Unavailable", "Present(n)"),
    ];
    for (shape, (body, init)) in shapes.iter().enumerate() {
        for i in 0..12 {
            let required = clause(i, ["T","K"], "a");
            for j in 0..24 {
                let provided = clause(j, ["X","Y"], "b");
                let src = format!("{base}type Witness<T, K> where {required}{body}
fn via<X, Y>(n: U64) where {provided}:
    let proof_value: Witness<Y, X> = {init}
fn main():
    return
");
                let ok = match super::parse(&src).and_then(|p| super::check::program(&p)) {
                    Ok(_) => true,
                    Err(e) if e.message.contains("does not implement `Codec<") => false,
                    Err(e) => panic!("{}\n{src}",e.message),
                };
                println!("formation-v1 {shape} {i} {j} {ok}");
            }
        }
    }
}

#[test]
#[ignore = "offline fixed dynamic interface comparison"]
fn view_grid() {
    for seed in 0..128usize {
        let input = ["Request", "Pulse"][seed & 1];
        let output = ["Response", "Echo"][seed >> 1 & 1];
        let wanted = ["Request", "Pulse"][seed >> 2 & 1];
        let result = ["Response", "Echo"][seed >> 3 & 1];
        let effect = if seed & 16 == 0 { "" } else { " suspends" };
        let quiet = if seed & 32 == 0 {
            ""
        } else {
            "    nosuspend:\n    "
        };
        let body = if seed & 64 == 0 { output } else { "Wrong" };
        let source = format!(
            "dyn trait Read<A>:
    type Out
    fn get(self: &Self, value: A) -> Self.Out{effect}
type Request:
    n: U64
type Pulse:
    n: U64
type Response<T>:
    n: T
type Echo<T>:
    n: T
type Wrong<T>:
    n: T
type Device:
    id: U64
impl Read<{input}> for Device:
    type Out = {output}<U64>
    fn get(self: &Device, value: {input}) -> {output}<U64>:
        return {body}(value.n + 1)
fn through<T: Any + Read<{wanted}, Out = {result}<U64>>>(r: &T) -> {result}<U64>:
    return r.get({wanted}(41))
fn read(r: &dyn Read<{wanted}, Out = {result}<U64>>) -> {result}<U64>:
{quiet}    return through(r)
fn worker(n: U64) suspends:
    let d = Device(n)
    let x = read(&d)
    if x.n != 42:
        unreachable
fn main(allocator: Allocator):
    let Ok(made): Task = Task.spawn(&allocator, 4096, worker, 1) else Err(back):
        return
    let mut task = made
    match memory.step(&mut task, 0):
        Ok:
            memory.finish(task)
        Err(token):
            unreachable
"
        );
        let verdict = match super::parse(&source)
            .and_then(|p| super::check::program(&p))
            .and_then(super::instances::prepare)
        {
            Ok(_) => true,
            Err(e)
                if e.message.contains("with a matching implementation")
                    || e.message.contains("no matching implementation")
                    || e.message.contains("nosuspend")
                    || e.message.contains("Wrong") =>
            {
                false
            }
            Err(e) => panic!("seed {seed}: {}\n{source}", e.message),
        };
        println!("view-v1 {seed} {verdict}");
    }
}

/// The shared length comes from a selected application. The element
/// types do not contribute to its identity. The receiver and inputs do.
#[test]
#[ignore = "offline comparison of associated lengths"]
fn dimension_grid() {
    for seed in 0..128 {
        let inputs = ["U64", "Bool"];
        let first = inputs[seed % 2];
        let second = inputs[seed / 2 % 2];
        let lo = 1 + seed / 4 % 2;
        let hi = 4 + seed / 8 % 2;
        let heads = if seed / 16 % 2 == 0 {
            "Layout<U64> + Layout<Bool>"
        } else {
            "Layout<Bool> + Layout<U64>"
        };
        let receiver = if seed / 32 % 2 == 0 { "T" } else { "U" };
        let element = if seed / 64 % 2 == 0 { "U64" } else { "U16" };
        let source = format!("trait Layout<K>:
    const WIDTH: U64
fn pair<const N: U64>(xs: &[U8; N], ys: &[{element}; N]) -> U64 where N >= 2, N <= 4:
    return N
fn probe<T: Any + {heads}, U: Any + {heads}>(t: &T, u: &U, xs: &[U8; (T as Layout<{first}>).WIDTH], ys: &[{element}; ({receiver} as Layout<{second}>).WIDTH]) -> U64 where (T as Layout<{first}>).WIDTH >= {lo}, (T as Layout<{first}>).WIDTH <= {hi}:
    return pair(xs, ys)
fn main():
    return
");
        let verdict = match super::parse(&source).and_then(|p| super::check::program(&p)) {
            Ok(_) => true,
            Err(e) if e.message.contains("associated length") && e.message.contains("2..=4") => false,
            Err(e) if e.message.contains("pointee mismatch") && e.message.contains(".WIDTH") => false,
            Err(e) => panic!("seed {seed}: {}\n{source}", e.message),
        };
        println!("dimension-v1 {seed} {verdict}");
    }
}

/// Compare the resolved clause and the selected read in a checked
/// body, before proving the clause. A nonidentical pair can still have
/// equal values at one implementation.
#[test]
#[ignore = "offline comparison of scalar clauses"]
fn scalar_clauses() {
    use super::contract::{Math, Prop};
    use super::logical_body::Ty;
    for seed in 0..1024 {
        let kind = if seed / 256 % 2 == 0 { "U64" } else { "Bool" };
        let bounds = if seed < 512 { "Left<K> + Left<Bool> + Right<K> + Right<Bool>" }
            else { "Right<Bool> + Right<K> + Left<Bool> + Left<K>" };
        let read = |n: usize| {
            let r = ["T", "U"][n % 2];
            let head = ["Left", "Right"][n / 2 % 2];
            let arg = ["K", "Bool"][n / 4 % 2];
            let item = ["X", "Y"][n / 8 % 2];
            format!("({r} as {head}<{arg}>).{item}")
        };
        let source = format!("trait Left<A>:
    const X: {kind}
    const Y: {kind}
trait Right<A>:
    const X: {kind}
    const Y: {kind}
fn probe<K, T: Any + {bounds}, U: Any + {bounds}>(k: K, t: &T, u: &U) -> {kind}:
    ensures result == {}
    return {}
fn main():
    return
", read(seed % 16), read(seed / 16 % 16));
        let parsed = super::parse(&source).unwrap();
        let declarations = super::check::reflect(&parsed).unwrap_or_else(|e| panic!("{seed}: {}\n{source}", e.message));
        let sig = &declarations.signatures["probe"];
        let program = super::check::program(&parsed).unwrap_or_else(|e| panic!("{seed}: {}\n{source}", e.message));
        let f = program.functions.iter().find(|f| f.name == "probe").unwrap();
        let slot = |index| Ty::Param { owner: f.definition, index };
        let key = |ty: Ty| {
            let p = sig.projections.iter().find(|p| p.ty == ty).expect("scalar projection");
            let [arg] = p.arguments.as_slice() else { panic!("one input") };
            let arg = if *arg == slot(0) { "p0.0" } else { assert_eq!(*arg, Ty::Bool); "Bool" };
            let (item, family) = super::methods::scalar(&p.name).unwrap();
            assert_eq!(family, kind);
            let Ty::Param { owner, index } = p.receiver else { panic!("expected a direct input") };
            assert_eq!(owner, f.definition);
            format!("p0.{index} {} {arg} {item}", p.trait_name)
        };
        let clause = &f.contract.as_ref().unwrap().ensures[0].value;
        let written = match clause {
            Prop::Compare("=", Math::Result, Math::Const(i)) => slot(*i),
            Prop::Binary("↔", lhs, rhs) if **lhs == Prop::Truth(Math::Result) => {
                let Prop::Truth(Math::Const(i)) = **rhs else { panic!("flag in a clause") };
                slot(i)
            }
            _ => panic!("unexpected clause {clause:?}"),
        };
        let [call] = f.calls.as_slice() else { panic!("one call at seed {seed}") };
        let method = &program.functions[call.definition.0 as usize];
        assert!(method.required);
        let (head, item) = method.name.split_once(".#const#").unwrap();
        let (i, _) = method.type_parameters.iter().enumerate().find(|(_, p)|
            p.name.strip_prefix("Self.").and_then(super::methods::scalar) == Some((item, kind))).unwrap();
        let body = call.substitutions[i];
        let p = sig.projections.iter().find(|p| p.ty == body).unwrap();
        assert_eq!(p.trait_name, head);
        assert_eq!(call.substitutions[0], p.receiver);
        assert_eq!(call.substitutions[1..2], p.arguments);
        assert_eq!(super::methods::scalar(&p.name), Some((item, kind)));
        println!("clause-v1 {seed} {kind} {} {} {}", key(written), key(body), written == body);
    }
}

#[test]
#[ignore = "offline comparison of scalar conversions and unique references"]
fn refinement_grid() {
    use super::logical_body::{Stmt, Value};
    use super::logical_place::Projection;
    const KINDS: [&str; 4] = ["U64", "I64", "Bool", "U8"];
    let mut decls = String::new();
    for kind in KINDS {
        let (left, right) = if kind == "Bool" { ("self", "!self") }
            else { ("self != 0", "self != 1") };
        decls += &format!("type Left{kind} = {kind} where {left}\ntype Right{kind} = {kind} where {right}\n");
    }
    for seed in 0..288 {
        let prefix = |i: usize| ["", "Left", "Right"][i % 3];
        let src = format!("{}{}", prefix(seed / 8), KINDS[seed % 4]);
        let dst = format!("{}{}", prefix(seed / 24), KINDS[(seed % 4 + seed / 4 % 2) % 4]);
        let mode = seed / 72;
        let probe = match mode {
            0 => format!("fn probe(x: {src}) -> {dst}:\n    return x"),
            1 => format!("fn probe(out: &mut {dst}, x: {src}):\n    *out = x"),
            2 => format!("fn probe(out: &mut {dst}, x: {src}):\n    let y = x\n    *out = y"),
            _ => format!("fn consume(slot: &mut {dst}):\n    return\nfn probe(x: &mut {src}):\n    consume(x)"),
        };
        let source = format!("{decls}{probe}\nfn main():\n    return\n");
        let parsed = super::parse(&source).unwrap();
        let program = match super::check::program(&parsed) {
            Ok(program) => program,
            Err(e) => {
                assert!(e.message.contains("scalar expression type mismatch")
                    || e.message.contains("borrow pointee mismatch"), "{seed}: {}\n{source}", e.message);
                println!("refine-v1 {seed} reject");
                continue;
            }
        };
        let f = program.functions.iter().find(|f| f.name == "probe").unwrap();
        let label = |t| program.types.display_type(t, f.definition, &[]).unwrap();
        let decision = if mode == 3 {
            let [edge] = f.calls.as_slice() else { panic!("one reference call at {seed}") };
            let callee = &program.functions[edge.definition.0 as usize];
            assert_eq!(callee.name, "consume");
            assert_eq!(f.params, callee.params);
            "same"
        } else {
            let e = f.body.iter().find_map(|s| match (s, mode) {
                (Stmt::Return(e, ..), 0) | (Stmt::StorePlace(_, _, None, e), 1 | 2) => Some(e),
                _ => None,
            }).unwrap_or_else(|| panic!("{seed}: {:?}", f.body));
            assert_eq!(label(e.ty), dst);
            let (input, checked) = if let Value::Call(call) = &e.kind {
                let conversion = &program.functions[call.definition.0 as usize];
                assert_eq!(conversion.name, super::refinement::constructor(&dst));
                let [input] = call.args.as_slice() else { panic!("one argument at {seed}") };
                assert_eq!(conversion.params, [input.ty]);
                assert_eq!(conversion.result, e.ty);
                assert!(call.contract_site.is_some());
                let contract = conversion.contract.as_ref().unwrap();
                assert!(!contract.requires.is_empty() && !contract.ensures.is_empty());
                (input, true)
            } else { (e, false) };
            let Value::ReadPlace(place) = &input.kind else { panic!("expected read at {seed}") };
            assert_eq!(label(place.root_ty), src);
            let projected = match place.projections.as_slice() {
                [] => { assert_eq!(place.root_ty, input.ty); false }
                [Projection::Field { ordinal: 0 }] => {
                    let (name, base) = program.types.refinement(place.root_ty).unwrap();
                    assert_eq!(name, src);
                    assert_eq!(base, input.ty);
                    true
                }
                _ => panic!("unexpected read at {seed}"),
            };
            if checked { "prove" } else if projected { "read" } else { "same" }
        };
        println!("refine-v1 {seed} {decision}");
    }
}

#[test]
#[ignore = "offline comparison of static method results, captures and overrides"]
fn opaque_grid() {
    use super::logical_body::{Stmt, Value};
    const PREFIX: &str = "trait Readout<T>:
    fn take(self: Self) -> T
type Link<'s, T>:
    value: &'s T
impl<'s, T> Readout<T> for Link<'s, T>:
    fn take(self: Link<'s, T>) -> T:
        return *self.value
type Extra<'s, T>:
    value: &'s T
impl<'s, T> Readout<T> for Extra<'s, T>:
    fn take(self: Extra<'s, T>) -> T:
        return *self.value
type Missing<'s, T>:
    value: &'s T
";
    for seed in 0..216 {
        let captures = ["'a", "'b", "'a + 'b"][seed % 3];
        let source = ["x", "y"][seed / 3 % 2];
        let route = seed / 6 % 3;
        let write = ["", "    x = y\n", "    y = x\n"][seed / 18 % 3];
        let (scalar, literal) = [("U64", "42"), ("Bool", "true")][seed / 54 % 2];
        let record = ["Link", "Missing"][seed / 108];
        let method = |receiver| format!("    fn make<'a, 'b, T: 'static>(self: &{receiver}, x: &'a T, y: &'b T) -> impl Readout<T> + {captures}");
        let body = format!(":\n        return {record}({source})");
        let provided = if route == 0 { "" } else { &body };
        let explicit = match route {
            0 => format!("{}{body}\n", method("Maker")),
            1 => String::new(),
            _ => format!("{}:\n        return Extra(x)\n", method("Maker")),
        };
        let source = format!("{PREFIX}trait Factory:
{}{provided}
    fn tag(self: &Self) -> U64
type Maker:
    n: U64
impl Factory for Maker:
{explicit}    fn tag(self: &Maker) -> U64:
        return self.n
fn generic<F: Factory, E: 'static>(m: &F, x: &E, y: &E) -> E:
    let each = m.make(x, y)
    return each.take()
fn main():
    let m = Maker(0)
    let mut x: {scalar} = {literal}
    let mut y: {scalar} = {literal}
    let _ = generic(&m, &x, &y)
    let item = m.make(&x, &y)
{write}    let _ = item.take()
", method("Self"));
        let parsed = super::parse(&source).unwrap();
        let mut program = match super::check::program(&parsed) {
            Ok(program) => program,
            Err(e) => {
                assert!(e.message.contains("lifetime may not live long enough")
                    || e.message.contains("is lent")
                    || e.message.contains("does not implement `Readout"), "{seed}: {}\n{source}", e.message);
                println!("opaque-v1 {seed} reject");
                continue;
            }
        };
        let main = program.functions.iter().find(|f| f.name == "main").unwrap();
        let item = main.body.iter().find_map(|s| match s {
            Stmt::Set(i, e) if main.local_names.get(i).is_some_and(|n| n == "item") => Some(e),
            _ => None,
        }).expect("a bound result");
        let Value::Call(call) = &item.kind else { panic!("method call at {seed}") };
        let (owner, inputs, hidden) = program.types.opaque_return_parts(item.ty).unwrap();
        let producer = &program.functions[owner.0 as usize];
        assert!(!producer.required && !producer.unchecked);
        let defaulted = producer.name == crate::parser::default_function("Factory", "make");
        if !defaulted { assert_eq!(owner, call.definition); }
        let arg = *inputs.last().unwrap();
        let display = |t| program.types.display_type(t, main.definition, &[]).unwrap();
        let repr = display(hidden);
        let data = display(arg);
        assert!(program.types.opaque_bound(item.ty, "Readout", &[arg]).unwrap().is_some());
        let origin = if defaulted { "default" } else { "impl" };
        super::instances::prepare(program).unwrap();
        println!("opaque-v1 {seed} {origin} {repr} {data}");
    }
}

// Each consumer occurs in a different branch. Only pick relates the
// sources. Read the checked bindings back, including in defaulted cases.
#[test]
#[ignore = "offline comparison of connected type slots and literal checking"]
fn inference_grid() {
    use super::logical_body::Stmt;
    const PREFIX: &str = "type Pair<A, B>:
    left: A
    right: B
type Cell<T>:
    value: T
fn keep<T>(x: T) -> T:
    return x
fn wrap<T>(x: T) -> Cell<T>:
    return Cell(x)
fn pick<T>(x: T, y: T) -> T:
    return x
fn check(flag: Bool):
";
    for seed in 0..1024 {
        let literal = |bit: usize| if (seed >> bit) & 1 == 0 { 42 } else { 256 };
        let (a, b) = (literal(4), literal(5));
        let join = if seed & 64 == 0 { "" } else { "    let _ = pick(a, b)\n" };
        let (setup, x, y) = match seed / 128 % 4 {
            0 => ("    let p = Pair(a, b)\n", "p.left", "p.right"),
            1 => ("    let x = wrap(a)\n    let y = wrap(b)\n", "x.value", "y.value"),
            2 => ("    let x = [a; 2]\n    let y = [b; 3]\n", "x[0]", "y[0]"),
            _ => ("    let x = keep(keep(a))\n    let y = keep(keep(b))\n", "x", "y"),
        };
        let demand = |value: &str, ty: usize| {
            let annotation = ["", ": U8", ": U16", ": U64"][ty];
            format!("        let used{annotation} = {value}")
        };
        let (mut yes, mut no) = (demand(x, seed % 4), demand(y, seed / 4 % 4));
        if seed >= 512 { std::mem::swap(&mut yes, &mut no); }
        let source = format!("{PREFIX}    let a = {a}
    let b = {b}
{join}{setup}    if flag:
{yes}
    else:
{no}
fn main():
    check(true)
");
        let parsed = super::parse(&source).unwrap();
        match super::check::program(&parsed) {
            Err(e) => {
                assert!(e.message.contains("integer literal exceeds scalar range")
                    || e.message.contains("generic type argument conflict")
                    || e.message.contains("unsigned numbers of different widths"),
                    "{seed}: {}\n{source}", e.message);
                println!("infer-v1 {seed} reject");
            }
            Ok(program) => {
                let f = program.functions.iter().find(|f| f.name == "check").unwrap();
                let width = |name: &str| {
                    let ty = f.body.iter().find_map(|s| match s {
                        Stmt::Set(i, e) if f.local_names.get(i).is_some_and(|n| n == name) => Some(e.ty),
                        _ => None,
                    }).unwrap();
                    program.types.display_type(ty, f.definition, &[]).unwrap()
                };
                println!("infer-v1 {seed} {} {}", width("a"), width("b"));
            }
        }
    }
}

mod method_evidence;

mod box_evidence;

mod alias_evidence;

mod subject_evidence;

mod sealed_evidence;

mod capture_evidence;

mod header_evidence;

mod named_evidence;

mod closed_evidence;

mod ranked;

mod equation_scope;

mod equation_use;

mod borrowed_method;

mod header_selection;

mod impl_body;
