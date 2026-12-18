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
    for name in ["table", "layout", "digits", "classes"] {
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
