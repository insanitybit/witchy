use super::{Fixture, compiler_path, share_library_proofs};
use std::{fs, path::Path, process::Command};

/// These programs use the proved vector library. As in the layout tests,
/// share only the proof cache. Each test owns its sources and products.
#[test]
fn frozen_tables_and_dual_phase_parsers() {
    let binding = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING");
    let lean = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT");
    if binding.is_none() && lean.is_none() {
        eprintln!("skipped because the vector proofs require the configured checker");
        return;
    }

    let fixture = Fixture::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/static-eval");
    let table: Vec<u8> = (0..300).map(|n| (n * 73 + 11) as u8).collect();
    for name in ["table", "layout", "digits", "classes", "embed"] {
        let source = root.join(format!("{name}.wy"));
        let expected = fs::read(root.join(format!("{name}.expected"))).unwrap();
        for native in [false, true] {
            if native && !cfg!(witchy_native_host) {
                continue;
            }
            let output = fixture.0.join(if native { "program" } else { "data.wasm" });
            let mut compiler = Command::new(compiler_path());
            compiler
                .env_clear()
                .env("PATH", "")
                .arg("build")
                .arg(&source)
                .arg("-o")
                .arg(&output);
            if native {
                compiler.arg("--target=native");
            }
            if let Some(path) = &binding {
                compiler.env("WITCHY_WASM_READY_BINDING", path);
            }
            if let Some(path) = &lean {
                compiler.env("WITCHY_WASM_LEAN_ROOT", path);
            }
            let built = {
                let _turn = share_library_proofs(&mut compiler);
                compiler.output().unwrap()
            };
            assert!(
                built.status.success(),
                "{name} native={native}: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            if name == "table" {
                let bytes = fs::read(&output).unwrap();
                assert_eq!(
                    bytes
                        .windows(table.len())
                        .filter(|window| *window == table)
                        .count(),
                    1
                );
            }
            if native {
                let mut run = Command::new(&output);
                run.arg("--output");
                if matches!(name, "digits" | "classes") {
                    run.arg("--allocator");
                }
                let execution = run.output().unwrap();
                assert!(execution.status.success(), "{execution:?}");
                assert_eq!(execution.stdout, expected);
            }
        }
    }
}

/// The same source gives the same bytes: from another directory, and again after its proofs
/// and evaluated constants are at hand. A table beyond the Wasm data region is refused by
/// name and size, where native code has room for it.
#[test]
fn frozen_data_builds_repeatably_within_the_target_limit() {
    let binding = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING");
    let lean = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT");
    if binding.is_none() && lean.is_none() {
        eprintln!("skipped because the vector proofs require the configured checker");
        return;
    }
    let fixture = Fixture::new();
    let build = |source: &Path, output: &Path, native: bool| {
        let mut compiler = Command::new(compiler_path());
        compiler.env_clear().env("PATH", "").arg("build").arg(source).arg("-o").arg(output);
        if native {
            compiler.arg("--target=native");
        }
        if let Some(path) = &binding {
            compiler.env("WITCHY_WASM_READY_BINDING", path);
        }
        if let Some(path) = &lean {
            compiler.env("WITCHY_WASM_LEAN_ROOT", path);
        }
        let _turn = share_library_proofs(&mut compiler);
        compiler.output().unwrap()
    };
    let table = |count: usize| {
        format!(
            "import console
import vec

const TABLE: &'static [U64] = static(a):
    let mut words: Vec<U64> = Vec.new()
    for i in 0..{count}:
        if let Err(item) = words.push_mut(&a, i):
            static error \"allocation\"
    return words.freeze()

fn main(out: Console<Write>):
    let data = TABLE
    out.print_int(data[data.len() - 1])
"
        )
    };
    let (here, there) = (fixture.0.join("here"), fixture.0.join("another place"));
    for directory in [&here, &there] {
        fs::create_dir(directory).unwrap();
        fs::write(directory.join("main.wy"), table(300)).unwrap();
        fs::write(directory.join("big.wy"), table(9000)).unwrap();
    }
    for native in [false, true] {
        if native && !cfg!(witchy_native_host) {
            continue;
        }
        let mut products = Vec::new();
        for (directory, name) in [(&here, "first"), (&here, "second"), (&there, "first")] {
            let output = directory.join(name);
            let built = build(&directory.join("main.wy"), &output, native);
            assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
            products.push(fs::read(output).unwrap());
        }
        assert!(products[0] == products[1], "a second build differs, native={native}");
        assert!(products[0] == products[2], "a build in another directory differs, native={native}");

        let output = here.join("big");
        let built = build(&here.join("big.wy"), &output, native);
        let message = String::from_utf8_lossy(&built.stderr);
        if native {
            assert!(built.status.success(), "{message}");
            let run = Command::new(&output).arg("--output").output().unwrap();
            assert_eq!(run.stdout, b"8999\n", "{run:?}");
        } else {
            assert!(!built.status.success() && !output.exists());
            assert!(message.contains("frozen constant TABLE needs 72000 bytes, only "), "{message}");
            assert!(message.contains("remain in the Wasm data region"), "{message}");
        }
    }
}
