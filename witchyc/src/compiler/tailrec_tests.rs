use super::*;
use crate::diagnostic::Diagnostic;

fn check_and_plan(source: &str) -> Result<(logical_body::Program, instances::Plan), Diagnostic> {
    let syntax = parse(source)?;
    let logical = check::program(&syntax)?;
    let plan = instances::prepare(logical.clone())?;
    Ok((logical, plan))
}

fn refuse(source: &str, needle: &str) {
    let err = parse(source)
        .and_then(|syntax| check::program(&syntax))
        .and_then(instances::prepare)
        .err()
        .unwrap_or_else(|| panic!("expected refusal containing `{needle}`, but accepted:\n{source}"));
    assert!(
        err.message.contains(needle),
        "expected `{needle}` in `{}`\nsource:\n{source}",
        err.message
    );
}

#[test]
fn self_tailrec_lowers_to_loop_without_self_calls() {
    let source = "tailrec fn sum(n: U64, acc: U64) -> U64:
    if n == 0:
        return acc
    return sum(n - 1, acc + n)

fn main():
    let _ = sum(100, 0)
";
    let (logical, _plan) = check_and_plan(source).unwrap();
    let f = logical.functions.iter().find(|f| f.name == "sum").unwrap();
    assert!(f.calls.is_empty(), "self call edge should be removed");
    assert!(
        f.body.iter().any(|s| matches!(s, logical_body::Stmt::While(..))),
        "self tailrec should lower to a While loop"
    );
    assert!(compile(source).is_ok());
}

#[test]
fn automatic_self_tco_lowers_eligible_unannotated_function() {
    let source = "fn sum(n: U64, acc: U64) -> U64:
    if n == 0:
        return acc
    return sum(n - 1, acc + n)

fn main():
    let _ = sum(100, 0)
";
    let (logical, _) = check_and_plan(source).unwrap();
    let f = logical.functions.iter().find(|f| f.name == "sum").unwrap();
    assert!(f.calls.is_empty(), "eligible self-tail function should auto-lower");
    assert!(f.body.iter().any(|s| matches!(s, logical_body::Stmt::While(..))));
    assert!(compile(source).is_ok());
}

#[test]
fn self_tailrec_supports_unit_methods_generics_and_nested_loops() {
    let source = "type Counter:
    step: U64

impl Counter:
    tailrec fn climb(self: &Self, cur: U64, target: U64) -> U64:
        if cur >= target:
            return cur
        return self.climb(cur + (*self).step, target)

tailrec fn repeat<T>(n: U64, value: T) -> T:
    if n == 0:
        return value
    return repeat<T>(n - 1, value)

tailrec fn countdown_unit(n: U64, out: &Console<Write>):
    if n > 0:
        out.print_int(n)
        countdown_unit(n - 1, out)

tailrec fn nested(n: U64) -> U64:
    if n == 0:
        return 42
    let mut i: U64 = 0
    while i < 4:
        if i == 2:
            return nested(n - 1)
        i += 1
    return 0

fn main(out: Console<Write>):
    let c = Counter(3)
    out.print_int(c.climb(0, 10))
    out.print_int(repeat<U64>(10, 7))
    countdown_unit(3, &out)
    out.print_int(nested(5))
";
    let (logical, _) = check_and_plan(source).unwrap();
    for name in ["Counter.climb", "repeat", "countdown_unit", "nested"] {
        let f = logical.functions.iter().find(|f| f.name == name).unwrap();
        assert!(
            f.body.iter().any(|s| matches!(s, logical_body::Stmt::While(..))),
            "{name} should lower to a loop"
        );
    }
    assert!(compile(source).is_ok());
}

#[test]
fn contracted_tailrec_generates_scalar_vc_goals_without_cycle_error() {
    let source = "nopanic tailrec fn add_down(n: U64, acc: U64) -> U64:
    requires n <= 1000
    requires acc <= 1000
    requires n + acc <= 2000
    invariant n + acc == old(n) + old(acc)
    ensures result == n + acc
    proof:
        auto
    if n == 0:
        return acc
    return add_down(n - 1, acc + 1)

fn main():
    let _ = add_down(10, 20)
";
    let syntax = parse(source).unwrap();
    let logical = check::program(&syntax).unwrap();
    let goals = source_vc::prepare(&logical).unwrap();
    assert!(!goals.is_empty(), "contracted tailrec should generate proof goals");
    instances::prepare(logical).unwrap();
}

#[test]
fn const_tailrec_evaluates_at_compile_time() {
    let source = "const tailrec fn sum(n: U64, acc: U64) -> U64:
    if n == 0:
        return acc
    return sum(n - 1, acc + n)

const TOTAL: U64 = sum(100, 0)

fn main(out: Console<Write>):
    out.print_int(TOTAL)
";
    let (_, _) = check_and_plan(source).unwrap();
    assert!(compile(source).is_ok());
}

#[test]
fn mutual_tailrec_lowers_to_shared_dispatch_loop() {
    let source = "tailrec fn is_even(n: U64) -> Bool:
    if n == 0:
        return true
    return is_odd(n - 1)

tailrec fn is_odd(n: U64) -> Bool:
    if n == 0:
        return false
    return is_even(n - 1)

fn main(out: Console<Write>):
    if is_even(100):
        out.print_int(1)
";
    let (_, plan) = check_and_plan(source).unwrap();
    let dispatch = plan
        .instances
        .iter()
        .find(|i| i.function.name.starts_with("tailrec#dispatch#"))
        .expect("synthesized dispatch loop");
    assert!(
        dispatch
            .function
            .body
            .iter()
            .any(|s| matches!(s, logical_body::Stmt::While(..))),
        "dispatch function should contain a While loop"
    );
    for name in ["is_even", "is_odd"] {
        let inst = plan.instances.iter().find(|i| i.function.name == name).unwrap();
        assert_eq!(inst.function.body.len(), 1, "{name} should be a 1-statement forwarding stub");
    }
    assert!(compile(source).is_ok());
}

#[test]
fn mutual_tailrec_supports_differing_signatures_owners_borrows_and_generics() {
    let source = "tailrec fn a(n: U64, xs: &[U64], held: Box<U64>) -> U64:
    if n == 0:
        return memory.unbox(held) + xs.len()
    return b(n - 1, xs, true, held)

tailrec fn b(n: U64, xs: &[U64], flag: Bool, held: Box<U64>) -> U64:
    if n == 0:
        return memory.unbox(held)
    if flag:
        return a(n - 1, xs, held)
    return b(n - 1, xs, true, held)

tailrec fn ping<T>(n: U64, x: T) -> T:
    if n == 0:
        return x
    return pong<T>(n - 1, x)

tailrec fn pong<T>(n: U64, x: T) -> T:
    if n == 0:
        return x
    return ping<T>(n - 1, x)

fn main(out: Console<Write>, alloc: Allocator):
    let arr: [U64; 2] = [1, 2]
    let Ok(boxed) = memory.try_box(&alloc, 9) else Err(_):
        return
    out.print_int(a(10, arr.slice(), boxed))
    out.print_int(ping<U64>(10, 42))
";
    let (_, plan) = check_and_plan(source).unwrap();
    let dispatches = plan
        .instances
        .iter()
        .filter(|i| i.function.name.starts_with("tailrec#dispatch#"))
        .count();
    assert_eq!(dispatches, 2, "expected 2 dispatch loops (a/b and ping/pong)");
    assert!(compile(source).is_ok());
}

#[test]
fn tailrec_refuses_all_invalid_forms() {
    // 1. Non-tail arithmetic
    refuse(
        "tailrec fn f(n: U64) -> U64:\n    if n == 0:\n        return 0\n    return n + f(n - 1)\nfn main():\n    let _ = f(1)\n",
        "not in tail position",
    );
    // 2. Recursive call inside argument of tail call
    refuse(
        "tailrec fn f(n: U64) -> U64:\n    if n == 0:\n        return 0\n    return f(f(n - 1))\nfn main():\n    let _ = f(1)\n",
        "not in tail position",
    );
    // 3. Binding recursive result then computing
    refuse(
        "tailrec fn f(n: U64) -> U64:\n    if n == 0:\n        return 0\n    let r = f(n - 1)\n    return r + 1\nfn main():\n    let _ = f(1)\n",
        "not in tail position",
    );
    // 4. Recursive call in branch condition
    refuse(
        "tailrec fn f(n: U64) -> U64:\n    if n == 0:\n        return 0\n    if f(n - 1) == 0:\n        return 1\n    return 2\nfn main():\n    let _ = f(1)\n",
        "not in tail position",
    );
    // 5. Pending cleanup (`using` / `Discard`) after tail call
    refuse(
        "type G:\n    v: U64\nimpl Discard for G:\n    fn discard(self: G):\n        let _ = self.v\ntailrec fn f(n: U64) -> U64:\n    if n == 0:\n        return 0\n    using g = G(n):\n        return f(n - 1)\nfn main():\n    let _ = f(1)\n",
        "pending cleanup",
    );
    // 6. Borrowing a frame-local variable into recursive tail call
    refuse(
        "tailrec fn f(n: U64, r: &U64) -> U64:\n    if n == 0:\n        return *r\n    let next = n - 1\n    return f(next, &next)\nfn main():\n    let x: U64 = 1\n    let _ = f(1, &x)\n",
        "borrows storage from",
    );
    // 7. Borrowing a value parameter of the current frame into recursive tail call
    refuse(
        "tailrec fn f(n: U64, r: &U64) -> U64:\n    if n == 0:\n        return *r\n    return f(n - 1, &n)\nfn main():\n    let x: U64 = 1\n    let _ = f(1, &x)\n",
        "borrows storage from",
    );
    // 8. Temporary borrow (`&42`) into recursive tail call
    refuse(
        "tailrec fn f(n: U64, r: &U64) -> U64:\n    if n == 0:\n        return *r\n    return f(n - 1, &42)\nfn main():\n    let x: U64 = 1\n    let _ = f(1, &x)\n",
        "borrows storage from",
    );
    // 9. No recursive call
    refuse(
        "tailrec fn f(x: U64) -> U64:\n    return x + 1\nfn main():\n    let _ = f(1)\n",
        "makes no recursive call",
    );
    // 10. `main` cannot be `tailrec`
    refuse(
        "tailrec fn main():\n    return\n",
        "`main` cannot be marked `tailrec`",
    );
    // 11. Mutual recursion with non-`tailrec` peer
    refuse(
        "tailrec fn a(n: U64) -> U64:\n    if n == 0:\n        return 0\n    return b(n - 1)\nfn b(n: U64) -> U64:\n    if n == 0:\n        return 1\n    return a(n - 1)\nfn main():\n    let _ = a(2)\n",
        "to also be marked `tailrec`",
    );
    // 12. Mutual recursion with non-tail call in peer
    refuse(
        "tailrec fn a(n: U64) -> U64:\n    if n == 0:\n        return 0\n    return b(n - 1)\ntailrec fn b(n: U64) -> U64:\n    if n == 0:\n        return 1\n    return 1 + a(n - 1)\nfn main():\n    let _ = a(2)\n",
        "not in tail position",
    );
    // 13. `invariant` header on non-`tailrec` function
    refuse(
        "fn f(n: U64) -> U64:\n    invariant n >= 0\n    return n\nfn main():\n    let _ = f(1)\n",
        "requires `tailrec fn`",
    );
    // 14. `tailrec` on trait signature
    refuse(
        "trait T:\n    tailrec fn step(self: &Self) -> U64\nfn main():\n    return\n",
        "not a trait method signature",
    );
}
