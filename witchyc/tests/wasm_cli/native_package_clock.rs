//! Package tests that take `&Clock`: the clock is pinned, and only in a test image.
use super::{Command, Fixture, fs};
use std::path::{Path, PathBuf};

fn suite(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/package-clock").join(name).join("test.wy")
}

/// The suites import proved library code, so they need the pinned Lean SDK.
fn run(name: &str, options: &[&str]) -> Option<std::process::Output> {
    let Some(lean) = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT") else {
        eprintln!("skipped: configure WITCHY_WASM_TEST_LEAN_ROOT");
        return None;
    };
    let fixture = Fixture::new();
    let output = fixture.0.join("suite");
    fs::create_dir(&output).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_witchyc"));
    command.arg("native-package-tests").arg(suite(name)).arg(&output).arg("--run-private").args(options);
    command.env("WITCHY_WASM_LEAN_ROOT", lean);
    if let Some(binding) = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING") {
        command.env("WITCHY_WASM_READY_BINDING", binding);
    }
    Some(command.output().unwrap())
}

#[test]
fn a_package_test_clock_is_pinned_and_sleeps_take_no_time() {
    const CASE: &str = "test.wy::starts_where_the_runner_says";
    let Some(result) = run("pinned", &[
        "--word", &format!("{CASE}:expected=1893456000000"),
        "--clock", &format!("{CASE}:clock=1893456000000"),
    ]) else { return };
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8(result.stdout).unwrap().lines().count(), 8);

    let invalid = run("pinned", &["--clock", "test.wy::starts_at_a_fixed_instant:clock=01",
        "--case", "test.wy::starts_at_a_fixed_instant"]).unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("milliseconds since the Unix epoch"), "{invalid:?}");
}

#[test]
fn a_pinned_clock_waits_for_a_worker_and_fits_a_fixture() {
    let Some(result) = run("provided", &[]) else { return };
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn scripted_streams_share_the_timer_queue_and_explore_both_ready_orders() {
    let Some(result) = run("streams", &["--task-order", "all:4"]) else { return };
    assert!(result.status.success(), "{result:?}");
    let report = String::from_utf8(result.stdout).unwrap();
    assert_eq!(report.lines().count(), 6, "{report}");
    assert!(report.contains("test.wy::simultaneous_wake (4 task orders checked)"), "{report}");
}

#[test]
fn a_case_that_spins_on_a_pinned_clock_meets_its_deadline() {
    let Some(result) = run("spins", &[]) else { return };
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("spins passed its 100 ms deadline"), "{result:?}");
}

#[test]
fn a_case_has_one_clock() {
    if let Some(two) = run("two-clocks", &[]) {
        assert!(!two.status.success());
        assert!(String::from_utf8_lossy(&two.stderr).contains("a case takes one `&Clock`"), "{two:?}");
    }
}

#[test]
fn an_ordinary_executable_keeps_the_real_clock_and_tells_no_time() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"),
        "fn main(console: Console<Write>, clock: Clock):\n    console.print_int(clock.now_ms())\n").unwrap();
    fs::write(fixture.0.join("main.grants.toml"), "[launch]\nversion = 1\n[clock]\nclock = true\n").unwrap();
    let image = fixture.0.join("main");
    let built = Command::new(env!("CARGO_BIN_EXE_witchyc")).arg("build").arg(fixture.0.join("main.wy"))
        .arg("-o").arg(&image).arg("--target=native")
        .arg(format!("--manifest={}", fixture.0.join("main.grants.toml").display())).output().unwrap();
    assert!(built.status.success(), "{built:?}");
    let result = Command::new(image).env("WITCHY_TEST_CLOCK_MS", "5").env("WITCHY_TEST_CASE_TIME", "1").output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let now: u64 = String::from_utf8(result.stdout).unwrap().trim().parse().unwrap();
    assert!(now > 1_767_225_600_000, "{now}");
}

#[test]
fn an_ordinary_program_cannot_move_its_clock() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), "import testing\n\nfn main(clock: Clock):\n    testing.advance(&clock, 5)\n").unwrap();
    for target in [&["build", "main.wy", "-o", "main", "--target=native"][..], &["wasm", "main.wy", "-o", "main.wasm"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_witchyc")).current_dir(&fixture.0).args(target).output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("only a package test can move its clock"), "{result:?}");
    }
}

#[test]
fn replay_the_first_seed_exposing_a_stall() {
    let Some(batch) = run("task-order", &["--task-order", "2:3"]) else { return };
    assert!(!batch.status.success());
    let error = String::from_utf8_lossy(&batch.stderr);
    assert!(error.contains("got 3, expected 0"), "{batch:?}");
    assert!(error.contains("--task-order 3"), "{batch:?}");
    let replay = run("task-order", &["--task-order", "3"]).unwrap();
    assert!(!replay.status.success());
    assert_eq!(replay.stderr, batch.stderr);
    let passed = run("task-order", &["--task-order", "2"]).unwrap();
    assert!(passed.status.success(), "{passed:?}");
    for invalid in ["0", "-1", "+2", "1:", "1:0", "1:10001", "1:2:3", "18446744073709551615:2"] {
        let bad = run("task-order", &["--task-order", invalid]).unwrap();
        assert!(!bad.status.success());
        assert!(String::from_utf8_lossy(&bad.stderr).contains("positive seed"));
    }
}

#[test]
fn explore_every_small_order_and_replay_a_choice() {
    let Some(search) = run("task-order", &["--task-order", "all:10"]) else { return };
    assert!(!search.status.success());
    let error = String::from_utf8_lossy(&search.stderr);
    assert!(error.contains("got 3, expected 0") && error.contains("--task-order path:2"), "{search:?}");
    let replay = run("task-order", &["--task-order", "path:2"]).unwrap();
    assert!(!replay.status.success());
    assert_eq!(search.stderr, replay.stderr);
    let check = |order: &str| run("task-order", &["--case", "test.wy::three_ready", "--task-order", order]).unwrap();
    let complete = check("all:6");
    assert!(complete.status.success(), "{complete:?}");
    assert!(String::from_utf8_lossy(&complete.stdout).contains("6 task orders checked"), "{complete:?}");
    let partial = check("all:5");
    assert!(!partial.status.success());
    assert!(String::from_utf8_lossy(&partial.stderr).contains("search incomplete"), "{partial:?}");
    let invalid = check("path:3.3");
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("does not match"), "{invalid:?}");
}
