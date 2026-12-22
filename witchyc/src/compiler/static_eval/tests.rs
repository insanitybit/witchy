use super::super::{caps, compiler_session, files};
use super::*;

fn on_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(crate::compiler::COMPILER_STACK)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap()
}

fn checked(source: &str, modules: &[usize], target: Target) -> Result<Program> {
    compiler_session::analyze_target(source, modules, target)
        .map(|(checked, _)| checked.into_parts().1)
}
fn output<'a>(program: &'a Program, wanted: &str) -> &'a Expr {
    let f = program
        .functions
        .iter()
        .find(|f| constant(&f.name) == Some(wanted))
        .unwrap();
    &program.constants[&f.definition.0]
}
fn object<'a>(program: &'a Program, wanted: &str) -> &'a Frozen {
    let Value::Frozen(data) = &output(program, wanted).kind else {
        panic!("expected frozen data")
    };
    data
}
fn refused(source: &str, modules: &[usize], part: &str) {
    let err = checked(source, modules, Target::Wasm)
        .err()
        .expect("accepted an invalid initializer");
    assert!(err.message.contains(part), "expected {part}: {err:?}");
}

#[test]
fn imperative_arrays_and_runtime_calls() {
    on_stack(|| {
        let source = "const fn pairs(data: &mut [U8]):
    for i in 0..100:
        data[2 * i] = U8.truncate(48 + i / 10)
        data[2 * i + 1] = U8.truncate(48 + i % 10)

const PAIRS = static(a):
    let mut data: [U8; 200] = [0; 200]
    pairs(data.slice_mut())
    return data
const WIDTH: U64 = Usize.max()

fn main():
    let table = PAIRS
    let n = table[7]
    let mut other: [U8; 200] = [0; 200]
    pairs(other.slice_mut())
";
        // A constant reference has no hidden function result.
        crate::wasm::compile(source).unwrap();
        for target in [Target::Wasm, Target::Native] {
            let program = checked(source, &[], target).unwrap();
            let Value::Aggregate(fields) = &output(&program, "PAIRS").kind else {
                panic!("expected an array")
            };
            let bytes: Vec<u8> = fields
                .iter()
                .map(|v| {
                    if let Value::U64(n) = v.kind {
                        n as u8
                    } else {
                        panic!()
                    }
                })
                .collect();
            assert_eq!(
                String::from_utf8(bytes).unwrap(),
                (0..100).map(|i| format!("{i:02}")).collect::<String>()
            );
            let max = if target == Target::Wasm {
                u32::MAX as u64
            } else {
                u64::MAX
            };
            assert!(matches!(output(&program,"WIDTH").kind, Value::U64(n) if n==max));
            assert!(
                instances::prepare(program)
                    .unwrap()
                    .instances
                    .iter()
                    .any(|i| i.function.name == "pairs")
            );
        }
    })
}

#[test]
fn initializer_failures_and_callee_eligibility() {
    on_stack(|| {
        refused(
            "fn live() -> U64:\n    return 2\nconst N: U64 = live()\nfn main():\n    return\n",
            &[],
            "const fn",
        );
        refused(
            "fn live() -> U64:\n    return 2\nconst fn f(b: Bool) -> U64:\n    if b:\n        return live()\n    return 3\nconst N = f(false)\nfn main():\n    return\n",
            &[],
            "const fn",
        );
        refused(
            "const fn bad(out: &Console<Write>):\n    out.print_int(1)\nfn main():\n    return\n",
            &[],
            "console",
        );
        refused(
            "const fn bad(n: U8) -> U8:\n    return n + 1\nconst N = bad(255)\nfn main():\n    return\n",
            &[],
            "overflow",
        );
        refused(
            "const N: U64 = static(a):\n    let mut n: U64 = 0\n    while n < 10000000:\n        n += 1\n    return n\nfn main():\n    return\n",
            &[],
            "work limit (steps), 50000001 requested, 50000000 allowed",
        );
        refused(
            "const N: U64 = static(a):\n    return N\nfn main():\n    return\n",
            &[],
            "cyclic",
        );
        refused(
            "const N: U64 = static(a):\n    let xs: [U64; 2] = [1, 2]\n    return xs[2]\nfn main():\n    return\n",
            &[],
            "bounds",
        );
        refused("fn main():\n    static error \"no\"\n", &[], "static error");
    })
}

#[test]
fn only_reuse_identical_checked_inputs() {
    on_stack(|| {
        let source = "fn runtime() -> U64:\n    return 1\nconst fn step(n: U64) -> U64:\n    let k = n + 1\n    return k\nconst N = step(4)\nfn main():\n    let v = 1\n";
        // Another compiler test may evict any process cache entry between
        // these requests. Use the production evaluator with a private cache.
        let cache = Default::default();
        let read = |s: &str| {
            let (checked, _) = compiler_session::analyze_target(s, &[], Target::Wasm).unwrap();
            let (syntax, mut program) = checked.into_parts();
            program.constants.clear();
            evaluate_with_cache(&syntax, &mut program, Target::Wasm, Some(s), &cache).unwrap();
            let Value::U64(v) = output(&program, "N").kind else {
                panic!("expected a scalar")
            };
            v
        };
        let entries = || cache.lock().unwrap().len();
        assert_eq!(read(source), 5);
        assert_eq!(entries(), 1);
        assert_eq!(read(&source.replace("v = 1", "v = 2")), 5);
        assert_eq!(entries(), 1);
        assert_eq!(read(&source.replace("n + 1", "n + 2")), 6);
        assert_eq!(read(&source.replace("step(4)", "step(7)")), 8);
        assert_eq!(entries(), 3);
        // A longer, earlier runtime body moves every span in the evaluator.
        assert_eq!(read(&source.replace("return 1", "return 100000")), 5);
        assert_eq!(entries(), 3);

        let text = "const fn first(input: &str) -> U8:
    let bytes = input.as_bytes()
    return bytes[0]
const N: U8 = first(\"x\")
fn main():
    let s = \"a\"
";
        assert_eq!(read(text), b'x' as u64);
        assert_eq!(read(&text.replace("\"a\"", "\"b\"")), b'x' as u64);
        assert_eq!(entries(), 4);
        assert_eq!(read(&text.replace("\"x\"", "\"z\"")), b'z' as u64);
        assert_eq!(entries(), 5);
    });
}

fn fixture(name: &str) -> (String, Vec<usize>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/static-eval")
        .join(name);
    let (s, parts) = files::read_bundle(&path).unwrap();
    (s, files::starts(&parts))
}

#[test]
fn digits_and_regex_share_the_runtime_parser() {
    on_stack(|| {
        for file in ["digits.wy", "classes.wy"] {
            let (s, modules) = fixture(file);
            for target in [Target::Wasm, Target::Native] {
                if target == Target::Native && !cfg!(witchy_native_host) {
                    continue;
                }
                let p = checked(&s, &modules, target).unwrap();
                if file == "digits.wy" {
                    assert_eq!(object(&p, "DIGITS").bytes, [0, 7, 3, 2, 9, 8]);
                } else {
                    let Value::Aggregate(fields) = &output(&p, "PROGRAM").kind else {
                        panic!()
                    };
                    let Value::Frozen(code) = &fields[0].kind else {
                        panic!()
                    };
                    let Value::Frozen(masks) = &fields[1].kind else {
                        panic!()
                    };
                    assert_eq!(code.bytes, [97, 122, 1, 97, 122, 0, 48, 57, 1]);
                    assert_eq!(masks.length, 128);
                    for (i, word) in masks.bytes.chunks_exact(8).enumerate() {
                        let expected = match i as u8 {
                            b'a'..=b'z' => 3u64,
                            b'0'..=b'9' => 4,
                            _ => 0,
                        };
                        assert_eq!(word, expected.to_le_bytes());
                    }
                    assert!(matches!(output(&p, "INVALID").kind, Value::U64(1)));
                }
            }
        }
    })
}

#[test]
fn freezing_checks_layout_and_resource_limits() {
    on_stack(|| {
        let (prefix, modules) = files::standard_client("wasm-vec.wy").unwrap();
        let prefix = prefix.rsplit_once("fn main(").unwrap().0;
        let source = format!(
            "{prefix}
type Entry:
    byte: U8
    word: U32

const DATA: &'static [Entry] = static(a):
    let mut xs: Vec<Entry> = Vec.new()
    for i in 0..300:
        if let Err(item) = xs.push_mut(&a, Entry(byte: 255, word: U32.truncate(i))):
            static error \"allocation\"
    return xs.freeze()

const EMPTY: &'static [U8] = static(a):
    let buffer: Vec<U8> = Vec.new()
    return buffer.freeze()

const LAST: U32 = static(a):
    let bytes = DATA
    return bytes[299].word

fn main():
    let bytes = DATA
    let k = bytes[299].word
"
        );
        for target in [Target::Wasm, Target::Native] {
            if target == Target::Native && !cfg!(witchy_native_host) {
                continue;
            }
            let program = checked(&source, &modules, target).unwrap();
            let table = object(&program, "DATA");
            assert!(matches!(output(&program, "LAST").kind, Value::U64(299)));
            assert_eq!(table.length, 300);
            assert_eq!(table.bytes.len(), 2400);
            assert_eq!(&table.bytes[2392..], &[255, 0, 0, 0, 43, 1, 0, 0]);
            assert!(object(&program, "EMPTY").bytes.is_empty());
        }
        let too_big = format!(
            "{prefix}
const BIG: U64 = static(a):
    let result: Result<Vec<U64>, U64> = Vec.with_capacity(&a, 4000000)
    match result:
        Ok(v):
            v.discard()
            return 1
        Err(code):
            return 0
fn main():
    return
"
        );
        refused(&too_big, &modules, "memory limit");
    })
}

#[test]
fn temporary_vector_checksum_and_recovery() {
    on_stack(|| {
        let (s, modules) = fixture("digits.wy");
        let prefix = s.split_once("const DIGITS").unwrap().0;
        let source = format!(
            "{prefix}
const CHECKSUM = static(allocator):
    match digits.parse_digits(&allocator, \"0,7,3\"):
        Ok(parsed):
            let mut sum: U64 = 0
            for i in 0..parsed.len():
                sum += U8.to_u64(parsed[i])
            parsed.discard()
            return sum
        Err(problem):
            return 99

const RETAINED = static(allocator):
    let mut v: Vec<U8> = Vec.new()
    for i in 0..24:
        if let Err(item) = v.push_mut(&allocator, U8.truncate(i)):
            let size = v.len()
            let mut sum: U64 = 0
            for j in 0..size:
                sum += U8.to_u64(v[j])
            v.discard()
            return sum + U8.to_u64(item)
    v.discard()
    return 1000
fn main():
    let n = CHECKSUM + RETAINED
"
        );
        for (failure, checksum, sum) in [
            (None, 10, 1000),
            (Some(0), 99, 0),
            (Some(1), 10, 10),
            (Some(2), 10, 78),
        ] {
            FAIL_AFTER.set(failure);
            let p = checked(&source, &modules, Target::Wasm).unwrap();
            assert!(matches!(output(&p, "CHECKSUM").kind, Value::U64(n) if n == checksum));
            assert!(matches!(output(&p, "RETAINED").kind, Value::U64(n) if n == sum));
        }
        FAIL_AFTER.set(None);
    })
}

#[test]
fn parser_offsets_follow_decoded_bytes_and_records() {
    on_stack(|| {
        let (s, modules) = fixture("digits.wy");
        let prefix = s.rsplit_once("fn main(").unwrap().0;
        for (input, byte, expected) in [("0,7,", 4, "\""), ("0,\\t", 2, "\\t"), ("0,é", 2, "é")] {
            let source = format!(
                "{}fn main():\n    return\n",
                prefix.replace("0,7,3,2,9,8", input)
            );
            let e = checked(&source, &modules, Target::Wasm).unwrap_err();
            assert!(
                e.message
                    .contains(&format!("expected a digit at byte {byte}")),
                "{e:?}"
            );
            assert_eq!(&source[e.span], expected);
        }
        let source = "type Problem:
    message: &'static str
    offset: U64
const N: U64 = static(a):
    let why = Problem(\"expected a word\", 2)
    static error why
fn main():
    return
";
        refused(source, &[], "expected a word at byte 2");
    });
}

#[test]
fn initialization_is_fallible_and_has_no_runtime_authority() {
    on_stack(|| {
        let (s, modules) = fixture("digits.wy");
        let source = format!(
            "{}fn main():\n    let bytes = DIGITS\n",
            s.rsplit_once("fn main(").unwrap().0
        );
        let small = source.replace("0,7,3,2,9,8", "0,7,3");
        let data = checked(&small, &modules, Target::Wasm).unwrap();
        assert_eq!(object(&data, "DIGITS").bytes, [0, 7, 3]);
        let p = checked(&source, &modules, Target::Wasm).unwrap();
        let authority = caps::report(&p, p.main_parameters);
        assert!(!authority.contains("Allocator"));
        assert!(
            authority.contains("1 reachable functions hold no capability"),
            "{authority}"
        );
        let plan = instances::prepare(p).unwrap();
        assert!(
            plan.instances
                .iter()
                .all(|i| !i.function.name.contains("parse_digits")
                    && !i.function.name.starts_with("Vec.")
                    && !i.function.name.starts_with("#constant"))
        );
        for at in [0, 1] {
            FAIL_AFTER.set(Some(at));
            refused(&source, &modules, "could not allocate digit buffer");
        }
        FAIL_AFTER.set(None);
        refused(
            &source.replace("0,7,3,2,9,8", "0,7,"),
            &modules,
            "expected a digit at byte 4",
        );
        refused(
            &source.replace("0,7,3,2,9,8", "0;7"),
            &modules,
            "expected a comma at byte 1",
        );
        refused(
            &source.replace(
                "return parsed.freeze()",
                "let copy = parsed.freeze()\n            return parsed.freeze()",
            ),
            &modules,
            "moved",
        );
        refused(&source.replace("return parsed.freeze()",
            "let loan = parsed.as_slice()\n            let frozen = parsed.freeze()\n            let n = loan.len()\n            return frozen"), &modules, "this value is lent");
        refused(
            &source.replace("return parsed.freeze()", "return parsed.as_slice()"),
            &modules,
            "borrow",
        );
    })
}

#[test]
fn scalar_substitution_agrees_with_typed_execution() {
    on_stack(|| {
        let source = "const fn simple(n: U64) -> U64:
    return n * 2 + n % 7
const fn checked(n: U64) -> U64:
    let doubled = n * 2
    return doubled + n % 7
const EARLY = simple(17)
const LATE = checked(17)
const MATCHED: Bool = EARLY == LATE
const OK = false && 1 / 0 == 0
const SHORT: Bool = static(a):
    return false && 1 / 0 == 0
fn main():
    let matched = MATCHED
";
        let p = checked(source, &[], Target::Wasm).unwrap();
        assert!(matches!(output(&p, "MATCHED").kind, Value::Bool(true)));
        assert!(matches!(output(&p, "SHORT").kind, Value::Bool(false)));
        refused(
            &source.replace("false && 1 / 0 == 0", "false && 7"),
            &[],
            "Bool",
        );
        refused(
            &source.replace("simple(17)", "simple(18446744073709551615)"),
            &[],
            "overflow",
        );
        refused(
            &source.replace("checked(17)", "checked(18446744073709551615)"),
            &[],
            "overflow",
        );
        for (ty, rhs, why) in [
            ("U64", "1 << 64", "shift"),
            ("Usize", "Usize.checked(4294967296)", "overflow"),
            ("U64", "1 / 0", "zero"),
            (
                "I64",
                "I64.from_bits(9223372036854775807) + I64.from_bits(1)",
                "overflow",
            ),
        ] {
            refused(
                &format!("const K: {ty} = static(a):\n    return {rhs}\nfn main():\n    return\n"),
                &[],
                why,
            );
        }
    })
}

#[test]
fn frozen_sum_uses_active_target_cells_only() {
    on_stack(|| {
        let (source, modules) = fixture("layout.wy");
        for target in [Target::Wasm, Target::Native] {
            if target == Target::Native && !cfg!(witchy_native_host) {
                continue;
            }
            let p = checked(&source, &modules, target).unwrap();
            assert!(matches!(output(&p, "WIDE").kind, Value::U64(256)));
            let table = object(&p, "OPS");
            let mut expected = [0u8; 48];
            expected[16] = 1;
            expected[if target == Target::Wasm { 20 } else { 24 }] = 255;
            expected[32] = 2;
            expected[41] = 1;
            assert_eq!(table.length, 3);
            assert_eq!(table.bytes, expected);
        }
    })
}

#[test]
fn diagnostic_chain_and_depth_cover_cross_function_recursion() {
    on_stack(|| {
        refused(
            "const A: U64 = static(a):\n    return B\nconst B: U64 = static(b):\n    return A\nfn main():\n    let x = A\n",
            &[],
            "A -> B -> A",
        );
        refused(
            "const fn recurse(n: U64) -> U64:\n    return recurse(n + 1)\nconst N = recurse(0)\nfn main():\n    return\n",
            &[],
            "call depth",
        );
        refused(
            "fn runtime() -> U64:\n    return 3\nconst fn wrong<T>(n: T) -> U64:\n    return runtime()\nfn main():\n    return\n",
            &[],
            "const fn",
        );
    })
}

#[test]
fn publication_rejects_interior_mutability_authority_and_temporary_views() {
    on_stack(|| {
        let (s, starts) = files::standard_client("wasm-interior.wy").unwrap();
        let prefix = s.rsplit_once("fn main(").unwrap().0;
        let s = format!(
            "{prefix}
type Wrapper:
    field: Cell<U64>

const BAD: Wrapper = static(a):
    static error \"no escaping cell\"
fn main():
    return
"
        );
        refused(&s, &starts, "immutable");
        refused(
            "const BAD: Allocator = static(a):\n    return a\nfn main():\n    return\n",
            &[],
            "immutable",
        );
        refused(
            "const BAD: &'static [U8] = static(a):\n    let bytes: [U8; 2] = [1, 2]\n    return bytes.slice()\nfn main():\n    return\n",
            &[],
            "borrow",
        );
    });
}

#[test]
fn successful_publication_drops_abandoned_data_and_supports_immutable_reads() {
    on_stack(|| {
        let (s, starts) = files::standard_client("wasm-vec.wy").unwrap();
        let prefix = s.rsplit_once("fn main(").unwrap().0;
        let s = format!(
            "{prefix}
const TABLE = static(a):
    let mut bytes: Vec<U8> = Vec.new()
    if let Err(item) = bytes.push_mut(&a, 77):
        static error \"allocation\"
    let frozen = bytes.freeze()
    let mut result: Vec<U8> = Vec.new()
    if let Err(item) = result.push_mut(&a, frozen[0] + 1):
        static error \"allocation\"
    return result.freeze()

const FROM_TABLE: U8 = static(a):
    let t = TABLE
    return t[0] + 1

fn main():
    let value = FROM_TABLE
"
        );
        // A fresh evaluator must import TABLE, even with memoization disabled.
        FAIL_AFTER.set(Some(2));
        let p = checked(&s, &starts, Target::Wasm).unwrap();
        FAIL_AFTER.set(None);
        assert_eq!(READS.get(), 1);
        assert_eq!(object(&p, "TABLE").bytes, [78]);
        assert!(matches!(output(&p, "FROM_TABLE").kind, Value::U64(79)));
        refused(
            &s.replace(
                "let frozen = bytes.freeze()",
                "let mut frozen = bytes.freeze()\n    frozen[0] = 1",
            ),
            &starts,
            "mut",
        );
    });
}

#[test]
fn exported_typed_values_and_functions_keep_module_scope() {
    on_stack(|| {
        let module = "pub const fn count_digits(input: &str) -> U64:
    let bytes = input.as_bytes()
    let mut count: U64 = 0
    for i in 0..bytes.len():
        if bytes[i] >= 48 && bytes[i] <= 57:
            count += 1
    return count

pub const DIGITS: U64 = count_digits(\"a1b2\")
";
        let client = "import counters 0 1
const TOTAL: U64 = static(a):
    let mut data: [U64; 2] = [counters.DIGITS, 4]
    let before = data
    data[0] = counters.count_digits(\"123\")
    return before[0] + data[0]

fn main():
    let total = TOTAL
";
        let program = checked(
            &format!("{module}{client}"),
            &[0, module.len()],
            Target::Wasm,
        )
        .unwrap();
        assert!(matches!(output(&program, "DIGITS").kind, Value::U64(2)));
        assert!(matches!(output(&program, "TOTAL").kind, Value::U64(5)));
        let private = module.replace("pub const DIGITS", "const DIGITS");
        assert!(
            checked(
                &format!("{private}{client}"),
                &[0, private.len()],
                Target::Wasm
            )
            .is_err()
        );
    })
}

#[test]
fn compact_regex_program_can_also_be_chosen_before_publication() {
    on_stack(|| {
        let (source, modules) = fixture("classes.wy");
        let compact = source
            .replace("\"[a-z]+[a-z][0-9]+\", 1024", "\"[a-z]+[a-z][0-9]+\", 128")
            .replace("\"[z-a]\"", &format!("\"{}\"", "[0-9]".repeat(64)));
        let program = checked(&compact, &modules, Target::Wasm).unwrap();
        let Value::Aggregate(fields) = &output(&program, "PROGRAM").kind else {
            panic!()
        };
        assert!(
            matches!(&fields[0].kind, Value::Frozen(data) if data.bytes == [97,122,1,97,122,0,48,57,1])
        );
        assert!(
            matches!(&fields[1].kind, Value::Frozen(data) if data.length == 0 && data.bytes.is_empty())
        );
        assert!(matches!(output(&program, "INVALID").kind, Value::U64(315)));
    });
}

#[test]
fn a_private_checked_name_does_not_shadow_a_local_array_length() {
    on_stack(|| {
        let library = "const WIDTH: U8 = 99\n";
        let client = "import library 0
const fn successor(n: U64) -> U64:
    return n + 1
const WIDTH = 2
const COUNT = successor(WIDTH)
fn main():
    let xs: [U64; COUNT] = [1, 2, 3]
    let ys: [U64; 3] = [0; COUNT]
";
        checked(
            &format!("{library}{client}"),
            &[0, library.len()],
            Target::Wasm,
        )
        .unwrap();
        let late = "const WIDTH: U64 = static(a):
    return 3
fn main():
    let xs: [U64; WIDTH] = [1, 2, 3]
";
        refused(late, &[], "before body checking");
        refused(
            &late.replace("[U64; WIDTH] = [1, 2, 3]", "[U64; 3] = [0; WIDTH]"),
            &[],
            "before body checking",
        );
    });
}

#[test]
fn entry_edits_restore_inferred_constants_but_changed_inputs_are_checked_again() {
    on_stack(|| {
        let source = "const fn first(input: &str) -> U8:
    let bytes = input.as_bytes()
    return bytes[0]
const N = first(\"a\")

fn main():
    let v: U8 = N + 1
";
        let mut bodies = crate::compiler::check::BodyCache::default();
        let mut prefix = crate::parser::Prefix::default();
        let mut edit = |s: &str| {
            compiler_session::analyze_with_bodies(
                s,
                &[],
                Target::Wasm,
                Some((&mut bodies, &mut prefix)),
            )
            .map(|(checked, _)| {
                let program = checked.into_parts().1;
                let Value::U64(value) = output(&program, "N").kind else {
                    panic!()
                };
                (bodies.reused(), value)
            })
        };
        assert_eq!(edit(source).unwrap().1, 97);
        let (reused, value) = edit(&source.replace("+ 1", "+ 2")).unwrap();
        assert!(reused >= 2);
        assert_eq!(value, 97);
        assert_eq!(edit(&source.replace("\"a\"", "\"x\"")).unwrap().1, 120);
        assert!(edit(&source.replace("\"a\"", "\"\"")).is_err());
        assert!(edit(&source.replace("N + 1", "N + false")).is_err());
        assert_eq!(edit(source).unwrap().1, 97);
    })
}

#[test]
fn generic_trait_calls_only_need_const_implementations_on_static_paths() {
    on_stack(|| {
        let source = "trait Score:
    fn score(self: &Self) -> U64

type Fixed:
    n: U64
type Live:
    n: U64

impl Score for Fixed:
    const fn score(self: &Fixed) -> U64:
        return self.n
impl Score for Live:
    fn score(self: &Live) -> U64:
        return self.n

const fn read_score<T: Score>(item: &T) -> U64:
    return item.score()

const COUNT: U64 = static(a):
    let item = Fixed(4)
    return read_score(&item)

fn main():
    let other = Live(5)
    let both = read_score(&other) + COUNT
";
        let p = checked(source, &[], Target::Wasm).unwrap();
        assert!(matches!(output(&p, "COUNT").kind, Value::U64(4)));
        let runtime = source.replace("Fixed(4)", "Live(4)");
        refused(&runtime, &[], "is a runtime function");
        refused(
            &runtime.replace(
                "    return read_score(&item)",
                "    if false:\n        return read_score(&item)\n    return 4",
            ),
            &[],
            "is a runtime function",
        );
        // Direct calls have to be valid even before a generic is used.
        refused(
            "fn live() -> U64:\n    return 1\nconst fn bad<T>(x: T) -> U64:\n    return live()\nfn main():\n    return\n",
            &[],
            "is a runtime function",
        );
    });
}

#[test]
fn frozen_ring_preserves_holes_and_an_initialized_zero() {
    on_stack(|| {
        let (source, modules) = fixture("sparse.wy");
        for target in [Target::Wasm, Target::Native] {
            if target == Target::Native && !cfg!(witchy_native_host) { continue; }
            let p = checked(&source, &modules, target).unwrap();
            let ring = object(&p, "RING");
            let [link] = &ring.links[..] else { panic!("one backing allocation") };
            assert!(link.owner);
            assert_eq!(link.target.length, 10);
            assert_eq!(link.target.vacant, [0xfe, 1]);
            assert!(link.target.bytes[..8].iter().all(|b| *b == 0));
            assert!(matches!(output(&p, "FIRST").kind, Value::U64(42)));
            let mut machine = Machine::new("READ", &[], &p.types, target, &p.constants);
            let id = machine.import(&link.target, Ty::U64, 0).unwrap();
            let mut get = |i| machine.storage(StorageOp::GetUnchecked, Data::Owner(id), i, None);
            assert!(matches!(get(0), Ok(Data::Number(0))));
            for i in 1..9 {
                assert!(matches!(get(i), Err(e) if e.message.contains("vacant")));
            }
            assert!(matches!(get(9), Ok(Data::Number(42))));
            assert!(matches!(get(10), Err(e) if e.message.contains("out of bounds")));
        }
    })
}

#[test]
fn nested_storage_is_linked_once_and_read_back() {
    on_stack(|| {
        let (source, modules) = fixture("nested.wy");
        for target in [Target::Wasm, Target::Native] {
            if target == Target::Native && !cfg!(witchy_native_host) {
                continue;
            }
            let width = if target == Target::Wasm { 4 } else { 8 };
            let p = checked(&source, &modules, target).unwrap();
            // Read through the frozen rows and records, not computed beside them.
            assert!(matches!(output(&p, "SECOND").kind, Value::U64(307)));
            let words = object(&p, "WORDS");
            assert_eq!(words.length, 2);
            assert_eq!(words.links.len(), 2);
            assert_eq!(words.links[0].target.bytes, b"alpha");
            for link in &words.links {
                assert!(!link.owner);
                assert_eq!(link.width, width);
                // The place of an address is zero until the module is laid out.
                let at = link.offset as usize;
                assert!(words.bytes[at..at + width as usize].iter().all(|byte| *byte == 0));
                assert!(link.target.links.is_empty());
            }
            // A row without elements leads to an empty object, never to nothing.
            let rows = object(&p, "ROWS");
            assert!(rows.links.iter().all(|link| link.owner && link.target.vacant.is_empty()));
            assert_eq!(rows.links.iter().map(|link| link.target.length).collect::<Vec<_>>(), [0, 1, 2, 3]);
            assert_eq!(object(&p, "TREE").length, 1);
        }
    })
}

#[test]
fn a_shared_object_is_one_and_doubling_is_bounded() {
    on_stack(|| {
        let (source, modules) = files::standard_client("wasm-vec.wy").unwrap();
        let prefix = source.rsplit_once("fn main(").unwrap().0;
        let twice = format!(
            "{prefix}
type Pair:
    left: &'static [U64]
    right: &'static [U64]
const PAIR: &'static Pair = static(a):
    let mut v: Vec<U64> = Vec.new()
    if let Err(item) = v.push_mut(&a, 9):
        static error \"room\"
    let shared = v.freeze()
    let pair = Pair(shared, shared)
    return pair.freeze()
fn main():
    return
"
        );
        let p = checked(&twice, &modules, Target::Wasm).unwrap();
        let pair = object(&p, "PAIR");
        assert!(Arc::ptr_eq(&pair.links[0].target, &pair.links[1].target));
        // Each level leads twice to the one before it, so 40 of them would be walked 2^40 times.
        let mut levels = String::from("type L0:\n    n: U64\n");
        let mut body = String::from("    let l0 = L0(1)\n    let r0 = l0.freeze()\n");
        for i in 1..40 {
            levels += &format!("type L{i}:\n    a: &'static L{0}\n    b: &'static L{0}\n", i - 1);
            body += &format!("    let l{i} = L{i}(r{0}, r{0})\n    let r{i} = l{i}.freeze()\n", i - 1);
        }
        refused(
            &format!("{levels}const DEEP: &'static L39 = static(a):\n{body}    return r39\nfn main():\n    return\n"),
            &[],
            "too many times",
        );
    })
}

#[test]
fn floating_point_is_the_programs_own() {
    on_stack(|| {
        let p = checked(
            "const fn f(n: U64) -> F64:\n    return F64.sqrt(F64.from_u64(n)) / 3.0\nconst A: F64 = f(2)\nconst NAN: U64 = F64.bits(F64.sqrt(0.0 - 1.0))\nconst T: I64 = F64.to_i64(0.0 - 2.9)\nfn main():\n    return\n",
            &[],
            Target::Wasm,
        )
        .unwrap();
        let Value::Float(_, bits) = &output(&p, "A").kind else { panic!("expected a number") };
        assert!(matches!(bits[0].kind, Value::U64(n) if n == (2f64.sqrt() / 3.0).to_bits()));
        assert!(matches!(output(&p, "NAN").kind, Value::U64(0x7ff8_0000_0000_0000)));
        refused(
            "const T: I64 = F64.to_i64(9223372036854775808.0)\nfn main():\n    return\n",
            &[],
            "outside I64",
        );
    })
}

#[test]
fn cells_that_emptied_and_filled_again_are_read_right() {
    on_stack(|| {
        let (source, modules) = files::standard_client("wasm-vec.wy").unwrap();
        let prefix = source.rsplit_once("fn main(").unwrap().0;
        let program = |body: &str| format!("{prefix}\nconst KEPT: &'static [U64] = static(a):\n    let mut v: Vec<U64> = Vec.new()\n{body}    return v.freeze()\nfn main():\n    return\n");
        let p = checked(&program("    for n in 0..9:
        if let Err(item) = v.push_mut(&a, n):
            static error \"room\"
    if v[8] != 8:
        static error \"read\"
    let _ = v.take_last_mut()
    let _ = v.take_last_mut()
    if let Err(item) = v.push_mut(&a, 70):
        static error \"room\"
    if v[7] != 70 || v.len() != 8:
        static error \"read again\"
"), &modules, Target::Wasm).unwrap();
        // Spare room is not published.
        let kept = object(&p, "KEPT");
        assert_eq!((kept.length, kept.bytes.len(), kept.bytes[56]), (8, 64, 70));
        // Reading an element makes a slice of the vector. That must not cost its whole length:
        // 20,000 reads of 20,000 elements would be 400 million steps, past the limit.
        checked(&program("    let mut sum: U64 = 0
    for n in 0..20000:
        if let Err(item) = v.push_mut(&a, 1):
            static error \"room\"
    for i in 0..20000:
        sum = sum + v[i]
    if sum != 20000:
        static error \"sum\"
"), &modules, Target::Wasm).unwrap();
    })
}

#[test]
fn what_derive_writes_runs_only_where_all_it_calls_may() {
    on_stack(|| {
        let (source, modules) = files::standard_client("wasm-vec.wy").unwrap();
        let prefix = source.rsplit_once("fn main(").unwrap().0;
        let program = format!("{prefix}
type Bag derive(Discard):
    items: Vec<U64>
type Slow:
    n: U64
impl Slow:
    pub fn discard(self: Slow):
        return
type Holder derive(Discard):
    slow: Slow
fn at_run_time(held: Holder):
    held.discard()
const COUNT: U64 = static(a):
    let mut bag = Bag(Vec.new())
    if let Err(item) = bag.items.push_mut(&a, 9):
        static error \"room\"
    let count = bag.items.len()
    bag.discard()
    return count
fn main():
    return
");
        // `Holder` is fine at run time, and only a constant that ends one is refused.
        let p = checked(&program, &modules, Target::Wasm).unwrap();
        let reached = program.replace("    let count = bag.items.len()\n", "    let count = bag.items.len()\n    let held = Holder(Slow(1))\n    held.discard()\n");
        assert_ne!(reached, program);
        refused(&reached, &modules, "is a runtime function");
        assert!(matches!(output(&p, "COUNT").kind, Value::U64(1)));
    })
}

#[test]
fn text_can_be_frozen_whole() {
    on_stack(|| {
        let (source, modules) = files::standard_client("wasm-string.wy").unwrap();
        let prefix = source.rsplit_once("fn main(").unwrap().0;
        let p = checked(&format!("{prefix}
const NAME: &'static String = static(a):
    let Ok(mut text) = String.from_str(&a, \"h\") else Err(code):
        static error \"room\"
    if let Err(code) = text.push(&a, 233):
        static error \"room\"
    if let Err(code) = text.push_decimal(&a, 42):
        static error \"room\"
    return text.freeze()
const SIZE: U64 = NAME.as_bytes().len()
fn main():
    return
"), &modules, Target::Wasm).unwrap();
        assert_eq!(object(&p, "NAME").links[0].target.bytes, "h\u{e9}42".as_bytes());
        assert!(matches!(output(&p, "SIZE").kind, Value::U64(5)));
    })
}
