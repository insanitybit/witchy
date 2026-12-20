//! Exercise the actual packaged CLI, including its linked proof records.
use super::{Command, Fixture, compiler_path, fs};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

#[test]
#[ignore = "requires t/package-stdlib --proofs and the matching ready checker"]
fn packaged_library_preserves_proof_and_authority_checks() {
    let binding =
        std::env::var_os("WITCHY_WASM_TEST_READY_BINDING").expect("select the test checker");
    let scratch = Fixture::new();
    let root = scratch.0.canonicalize().unwrap();
    let cache = root.join("cache");
    let baseline = root.join("baseline");
    for dir in [&cache, &baseline] {
        fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    }
    let command = || {
        let mut c = Command::new(compiler_path());
        c.current_dir(&root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("WITCHY_WASM_READY_BINDING", &binding)
            .env("WITCHY_STDLIB_REPORT", "1");
        c
    };
    let info = command()
        .args(["precompile-stdlib", "--info"])
        .output()
        .unwrap();
    assert!(
        info.status.success() && String::from_utf8_lossy(&info.stdout).contains("current=true"),
        "{info:?}"
    );

    let output = root.join("program");
    let build = |source: &str, enabled: bool| {
        fs::write(root.join("client.wy"), source).unwrap();
        let mut c = command();
        if !enabled {
            c.env("WITCHY_STDLIB", "off");
        }
        c.env(
            "WITCHY_PROOF_CACHE",
            if enabled { &cache } else { &baseline },
        )
        .args([
            "build",
            "client.wy",
            "-o",
            "program",
            "--target=native",
            "--profile=release",
            "--measure",
        ])
        .output()
        .unwrap()
    };
    let simple = "import console\nfn main(out: Console<Write>):\n    out.print_int(42)\n";
    let original = build(simple, false);
    assert!(original.status.success(), "{original:?}");
    let expected = fs::read(&output).unwrap();
    fs::remove_file(&output).unwrap();
    let optimized = build(simple, true);
    assert!(optimized.status.success(), "{optimized:?}");
    let report = String::from_utf8_lossy(&optimized.stderr);
    for message in ["stdlib restored", "reused verified obligation"] {
        assert!(report.contains(message), "{report}");
    }
    // One build checks the few library bodies it reaches and reads none back.
    assert!(!report.contains("checked bodies"), "{report}");
    assert!(String::from_utf8_lossy(&optimized.stdout).contains("\"lean_invocations\":0"));
    assert!(fs::read(&output).unwrap() == expected);
    let unconfigured = command()
        .env_remove("WITCHY_WASM_READY_BINDING")
        .env("WITCHY_PROOF_CACHE", &cache)
        .args([
            "build",
            "client.wy",
            "-o",
            "program",
            "--target=native",
            "--profile=release",
        ])
        .output()
        .unwrap();
    assert!(
        !unconfigured.status.success()
            && String::from_utf8_lossy(&unconfigured.stderr).contains("W0402"),
        "{unconfigured:?}"
    );
    assert!(fs::read(&output).unwrap() == expected);
    // A large client can lex while its library checkpoint is decoded. A
    // suffix that fails to lex must still give the full parser's diagnostic.
    let long = format!("{simple}{}", "// application source\n".repeat(1024));
    let restored = build(&long, true);
    assert!(restored.status.success(), "{restored:?}");
    assert!(String::from_utf8_lossy(&restored.stderr).contains("declarations"));
    assert!(fs::read(&output).unwrap() == expected);
    let contract = "import console\nfn identity(x: U64) -> U64:\n    requires x == 7\n    ensures result == 8\n    return x\nfn main(out: Console<Write>):\n    out.print_int(identity(7))\n";
    for (source, diagnostic) in [
        (contract, "W0402"),
        (
            &format!("{long}fn bad():\n    let x = \"missing\n"),
            "W0005",
        ),
        (
            &simple.replace("Write", "Read"),
            "requires available Console<Write>",
        ),
    ] {
        let rejected = build(source, true);
        assert!(
            !rejected.status.success()
                && String::from_utf8_lossy(&rejected.stderr).contains(diagnostic),
            "{rejected:?}"
        );
        assert!(fs::read(&output).unwrap() == expected);
    }
    // A recorded refusal wins even over an exact hit in the compiler.
    let accepted = fs::read_to_string(baseline.join("accepted.v1")).unwrap();
    let key = accepted.split_whitespace().next().unwrap();
    let mut refusals = fs::OpenOptions::new()
        .mode(0o600)
        .create(true)
        .append(true)
        .open(cache.join("refused.v1"))
        .unwrap();
    writeln!(refusals, "{key} refused for this test").unwrap();
    drop(refusals);
    let denied = build(simple, true);
    assert!(
        !denied.status.success() && String::from_utf8_lossy(&denied.stderr).contains("W0402"),
        "{denied:?}"
    );
    assert!(fs::read(&output).unwrap() == expected);
}
