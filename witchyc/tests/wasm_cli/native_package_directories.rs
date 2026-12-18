//! The publisher receives the same borrowed right in a test and in production.
use super::{Command, Fixture, compiler_path, fs};
use std::os::unix::fs::DirBuilderExt;

#[test]
fn publish_frozen_uses_isolated_directories_and_one_shot_faults() {
    let Some(lean) = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT") else {
        eprintln!("skipped: configure WITCHY_WASM_TEST_LEAN_ROOT");
        return;
    };
    let fixture = Fixture::new();
    let root = fs::canonicalize(&fixture.0).unwrap();
    let disk = root.join("disk");
    let staged = disk.join(".grimoire-build.abc123/app/program");
    fs::create_dir_all(staged.parent().unwrap()).unwrap();
    fs::write(disk.join("main"), "old").unwrap();
    fs::write(&staged, "new").unwrap();
    fs::DirBuilder::new().mode(0o700).create(root.join("suite")).unwrap();
    fs::write(root.join("publish_stage.wy"), include_str!("../../../grimoire/native/publish_stage.wy"))
        .unwrap();
    fs::write(root.join("test.wy"), include_str!("../../../grimoire/native/test.wy")).unwrap();

    let mut command = Command::new(compiler_path());
    command
        .current_dir(&root)
        .env("WITCHY_WASM_LEAN_ROOT", lean)
        .args(["native-package-tests", "test.wy", "suite", "--run-private", "--write-dir"])
        .arg(format!("test.wy::same_operation_on_disk_and_in_memory:disk={}", disk.display()));
    if let Some(binding) = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING") {
        command.env("WITCHY_WASM_READY_BINDING", binding);
    }
    let result = command.output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8(result.stdout).unwrap().lines().count(), 6);
    assert_eq!(fs::read(disk.join("main")).unwrap(), b"new");
    assert!(!staged.exists());
}

#[test]
fn virtual_directories_are_private_to_native_package_tests() {
    let fixture = Fixture::new();
    let program = fixture.0.join("main.wy");
    fs::write(&program, "import testing\nfn main(heap: Allocator):\n    let files = testing.directory(&heap)\n    files.close()\n").unwrap();
    let native = ["build", "main.wy", "-o", "main", "--target=native"];
    for (args, expected) in [
        (&native[..], "only a package test"),
        (&["wasm", "main.wy", "-o", "main.wasm"][..], "native package test"),
    ] {
        let result = fixture.run(args);
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
    }
    for (source, expected) in [
        ("fn main(dir: Dir):\n    let n = dir.raw_test_rename_count()\n", "private to the testing library"),
        ("fn main(dir: Dir<Read>):\n    let n = dir.raw_rename()\n", "right does not allow"),
        (
            "fn main(heap: Allocator):\n    let dir: Dir = memory.test_directory(&heap)\n",
            "use testing.directory",
        ),
    ] {
        fs::write(&program, source).unwrap();
        let result = fixture.run(&native);
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
    }
}

#[test]
fn an_unused_fault_fails_even_on_an_early_return() {
    let fixture = Fixture::new();
    fs::DirBuilder::new().mode(0o700).create(fixture.0.join("suite")).unwrap();
    fs::write(
        fixture.0.join("test.wy"),
        "import testing
test fn early(heap: &Allocator) -> Result<(), Failure>:
    let files = testing.directory(heap)
    files.fail_rename(1)
    return Ok(())
",
    )
    .unwrap();
    let result = fixture.run(&["native-package-tests", "test.wy", "suite", "--run-private"]);
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("expected fault was never used"),
        "{result:?}"
    );
}
