use super::*;
use crate::compiler::{check::BodyCache, compiler_session};

fn compare(index: &Index, source: &str, modules: &[usize], target: Target) -> usize {
    compare_with_cache(index, source, modules, target, &mut BodyCache::default())
}

fn compare_with_cache(
    index: &Index,
    source: &str,
    modules: &[usize],
    target: Target,
    cache: &mut BodyCache,
) -> usize {
    let saved = index
        .select(source, modules, target)
        .expect("library entry");
    let run = |library, cache: &mut BodyCache| {
        let mut parser = crate::parser::Prefix::default();
        compiler_session::analyze_library(
            source,
            modules,
            target,
            Some((cache, &mut parser)),
            library,
            false,
        )
    };
    let control = run(None, &mut BodyCache::default());
    let actual = run(Some(&saved), cache);
    match (control, actual) {
        (Ok((left, _)), Ok((right, _))) => {
            assert!(left.syntax == right.syntax, "syntax differs");
            let a = &left.logical;
            let b = &right.logical;
            assert_eq!(a.main, b.main);
            assert_eq!(a.assertion_sites, b.assertion_sites);
            assert_eq!(a.secret_slots, b.secret_slots);
            assert_eq!(a.main_parameters, b.main_parameters);
            fn record(value: &impl Image) -> Vec<u8> {
                let mut bytes = Writer::default();
                value.encode(&mut bytes);
                bytes.bytes()
            }
            assert!(record(&a.types) == record(&b.types), "type table differs");
            assert!(
                record(&a.impls) == record(&b.impls),
                "implementations differ"
            );
            assert!(
                record(&a.effects) == record(&b.effects),
                "effect summaries differ"
            );
            assert_eq!(a.functions.len(), b.functions.len());
            for (a, b) in a.functions.iter().zip(&b.functions) {
                assert!(
                    record(a) == record(b),
                    "body differs for {} ({:?})",
                    a.name,
                    a.definition
                );
            }
            cache.reused()
        }
        (Err(a), Err(b)) => {
            assert_eq!((a.code, a.span, a.message), (b.code, b.span, b.message));
            0
        }
        (Err(e), Ok(_)) => panic!("library accepted rejected input {e:?}"),
        (Ok(_), Err(e)) => panic!("library rejected accepted input {e:?}"),
    }
}

fn on_compiler_stack(f: fn()) {
    std::thread::Builder::new()
        .stack_size(crate::compiler::COMPILER_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn compatible_and_changed_clients() {
    // Keep routine checks small. Release qualification also repeats these
    // cases with the full transitive imports and literals of console.
    on_compiler_stack(|| check_clients("wasm-word.wy"));
}

fn check_clients(file: &str) {
    let image = build(&[(file, "")], false).unwrap();
    assert!(
        image == build(&[(file, "")], false).unwrap(),
        "library image must be reproducible"
    );
    let mut wrong = image.clone();
    wrong[1] ^= 1;
    assert!(Index::open(wrong.leak()).is_none());
    let index = Index::open(image.leak()).unwrap();
    assert!(index.evidence().unwrap().is_empty());
    let (source, starts) = files::standard_client(file).unwrap();
    let end = *starts.last().unwrap();
    let (lib, client) = source.split_at(end);
    let prefix = format!(
        "{lib}// an extra line\n{}",
        client.split_once("fn main").unwrap().0
    );
    let mut changed = source.clone();
    changed.replace_range(0..1, " ");
    assert!(index.select(&changed, &starts, Target::Wasm).is_none());
    assert!(index.select(&source, &starts, Target::Native).is_none());
    let entry = if file == "wasm-console.wy" {
        "fn main(c: Console<Write>):\n    c.line(\"ok\")\n    c.print_int(twice(4))\n"
    } else {
        "fn main():\n    let x = twice(4)\n    return\n"
    };
    let extended = format!("{prefix}fn twice(x: U64) -> U64:\n    return x + x\n{entry}");
    let mut cache = BodyCache::default();
    let imported = compare_with_cache(&index, &extended, &starts, Target::Wasm, &mut cache);
    assert!(imported > 0);
    if file == "wasm-console.wy" {
        // A changed application literal should preserve the local helper as well as the imports.
        let edited = extended.replace("c.line(\"ok\")", "c.line(\"go\")");
        assert_ne!(edited, extended);
        assert!(compare_with_cache(&index, &edited, &starts, Target::Wasm, &mut cache) > imported);
    }
    let mut mixed = starts.clone();
    let first = format!("{prefix}pub fn twice(n: U64) -> U64:\n    return n + n\n");
    mixed.push(first.len());
    let mixed_source = format!(
        "{first}import math {}\nfn main():\n    let n = math.twice(2)\n    return\n",
        starts.len() - 1
    );
    assert_eq!(compare(&index, &mixed_source, &mixed, Target::Wasm), 0);
    let extra_type = format!(
        "{prefix}type Record:\n    n: U64\nfn main():\n    let r = Record(8)\n    return\n"
    );
    assert_eq!(compare(&index, &extra_type, &starts, Target::Wasm), 0);
    for client in [
        "type WideProduct:\n    n: U64\nfn main():\n    return\n",
        "fn WideProduct<const N: U64>() -> U64:\n    return N\nfn main():\n    return\n",
        "type String:\n    n: U64\nfn main():\n    return\n",
        "fn main():\n    let x: Bool = 2\n    return\n",
        "fn main():\n    let x = WitchyFn1()\n    return\n",
        "fn main():\n    let x = \"${name@1}\"\n    return\n",
        "fn main():\n    let x = 1\n   return\n",
        "fn main():\n    static if target.backend == .Wasm:\n        return\n    else:\n        return\n",
        "fn main():\n    let x = Vec.new()\n    return\n",
        "fn main(out: Console<Read>):\n    out.line(\"denied\")\n",
        "const COUNT: U64 = 7\nfn main(out: Console<Write>):\n    out.print_int(COUNT)\n",
        "const LIMIT: U64 = 9\nfn main():\n    let n = LIMIT\n    return\n",
        "const COUNT: U64 = 7\nfn count<const N: U64>() -> U64:\n    return N\nfn main():\n    let n = count<COUNT>() + count<2>()\n    return\n",
        "type Row<const N: U64>:\n    data: [U64; N]\nfn main():\n    let r = Row<2>([1, 2])\n    return\n",
        "fn count<const N: U64>() -> U64:\n    return N\nfn main():\n    let n = count()\n    return\n",
        "const CANCELLED: U64 = 0\nfn main():\n    let n = CANCELLED\n    return\n",
        "fn main():\n    let n = tasks.CANCELLED\n    return\n",
        "fn main():\n    let n = CANCELLED\n    return\n",
        "fn identity<T>(x: T) -> T:\n    return x\nfn main():\n    let n = identity(3)\n    return\n",
        "fn main():\n    return\nfn main():\n    return\n",
    ] {
        compare(&index, &format!("{prefix}{client}"), &starts, Target::Wasm);
    }
}

#[test]
#[ignore = "release qualification across all library roots and targets"]
fn all_standard_roots() {
    on_compiler_stack(|| {
        check_clients("wasm-console.wy");
        check_clients("wasm-tasks.wy");
        let image = standard_library_image(false).unwrap();
        let index = Index::open(image.leak()).unwrap();
        let (mut hits, mut syntax, mut total) = (0, 0, 0);
        for &(file, _) in files::STANDARD {
            let (source, starts) = files::standard_client(file).unwrap();
            for target in [Some(Target::Wasm), Target::native_host()]
                .into_iter()
                .flatten()
            {
                eprintln!("comparing {file} wasm={}", target == Target::Wasm);
                hits += usize::from(compare(&index, &source, &starts, target) > 0);
                syntax += usize::from(index.select(&source, &starts, target).unwrap().has_syntax());
                // Exercise a shorter image with other dependencies after
                // it. The test parser compares each resume with fresh syntax.
                if let Some(earlier) = index.select(&source, &starts[..starts.len() - 1], target)
                    && earlier.has_syntax()
                {
                    crate::parser::parse_imports(
                        &source,
                        &starts,
                        target,
                        Some(&mut Default::default()),
                        Some(&earlier),
                    )
                    .expect("mixed import prefix");
                }
                total += 1;
            }
        }
        eprintln!(
            "reused library bodies in {hits} of {total} clients, {syntax} parser checkpoints"
        );
        assert_eq!(hits, total, "a library root lost body reuse");
    });
}
