use super::{Command, Fixture, fs};

fn build(fixture: &Fixture, target: &str) {
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "main.wy", "-o", "threads", target])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
}

const SOURCE: &str = r#"import thread

fn sum(seed: U64, count: U64) -> U64:
    let mut total = seed
    let mut index = 0
    while index < count:
        total = (total * 31 + index) % 1000000007
        index = index + 1
    return total

fn bytes(file: File<Read>) -> U64:
    let mut buffer: [U8; 256] = [U8.truncate(0); 256]
    let mut total = 0
    let mut done = false
    while !done:
        let count = file.raw_read(buffer.slice_mut())
        total = total + count
        done = count == 0
    let closed = file.raw_close()
    return total

fn main(out: Console<Write>, allocator: Allocator, file: File<Read>):
    let seed: U64 = 7
    let counted: Thread<U64> = Thread.spawn(&allocator, fn() -> U64: bytes(file))
    let summed: Thread<(U64, U64)> = Thread.spawn(&allocator, once fn() -> (U64, U64): (sum(seed, 1000), seed))
    let mine = sum(seed, 1000)
    let (theirs, given) = summed.join()
    out.print_int(counted.join())
    out.print_int(mine)
    out.print_int(theirs)
    out.print_int(given)
"#;

#[test]
fn native_threads_run_work_moved_to_them_and_join_its_result() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), SOURCE).unwrap();
    fs::write(fixture.0.join("input"), vec![b'x'; 300_000]).unwrap();
    fixture.native_program("main.wy", "threads", None);
    let run = Command::new(fixture.0.join("threads"))
        .current_dir(&fixture.0)
        .args(["--output", "--allocator", "--file=input"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let lines: Vec<&str> = std::str::from_utf8(&run.stdout).unwrap().lines().collect();
    assert_eq!(lines[0], "300000", "{run:?}");
    assert_eq!(lines[1], lines[2], "{run:?}");
    assert_eq!(lines[3], "7", "{run:?}");
}

#[test]
fn native_threads_run_in_parallel() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"import thread

fn spin(seed: U64) -> U64:
    let mut total = seed
    let mut index = 0
    while index < 50000000:
        total = (total * 31 + index) % 1000000007
        index = index + 1
    return total

fn main(out: Console<Write>, allocator: Allocator):
    let one: U64 = 1
    let two: U64 = 2
    let three: U64 = 3
    let a: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: spin(one))
    let b: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: spin(two))
    let c: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: spin(three))
    let d = spin(4)
    out.print_int((a.join() + b.join() + c.join() + d) % 1000)
"#,
    )
    .unwrap();
    build(&fixture, "--target=native");
    // Four equal shares of work; run in parallel they take about one share's time, and
    // one after another four. The bound leaves room for a loaded machine.
    let started = std::time::Instant::now();
    let run = Command::new(fixture.0.join("threads"))
        .args(["--output", "--allocator"])
        .output()
        .unwrap();
    let parallel = started.elapsed();
    assert!(run.status.success(), "{run:?}");
    let source = fs::read_to_string(fixture.0.join("main.wy")).unwrap();
    let serial_source = source
        .replace("Thread.spawn(&allocator, once fn() -> U64: spin(one))", "spin_now(one)")
        .replace("Thread.spawn(&allocator, once fn() -> U64: spin(two))", "spin_now(two)")
        .replace("Thread.spawn(&allocator, once fn() -> U64: spin(three))", "spin_now(three)")
        .replace(": Thread<U64>", ": Later")
        .replace("fn main(", "type Later:\n    value: U64\n\nimpl Later:\n    fn join(self: Later) -> U64:\n        return self.value\n\nfn spin_now(seed: U64) -> Later:\n    return Later(spin(seed))\n\nfn main(");
    fs::write(fixture.0.join("main.wy"), serial_source).unwrap();
    build(&fixture, "--target=native");
    let started = std::time::Instant::now();
    let serial = Command::new(fixture.0.join("threads"))
        .args(["--output", "--allocator"])
        .output()
        .unwrap();
    let one_after_another = started.elapsed();
    assert!(serial.status.success(), "{serial:?}");
    assert_eq!(run.stdout, serial.stdout);
    if std::thread::available_parallelism().map_or(1, |n| n.get()) >= 4 {
        // Four threads against one: well under the serial time even on a busy machine.
        assert!(parallel * 3 < one_after_another * 2, "{parallel:?} with threads, {one_after_another:?} without");
    }
}

#[test]
fn a_thread_builds_for_wasm_and_runs_on_native() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"import thread

fn sum(seed: U64, count: U64) -> U64:
    let mut total = seed
    let mut index = 0
    while index < count:
        total = (total * 31 + index) % 1000000007
        index = index + 1
    return total

fn main(out: Console<Write>, allocator: Allocator):
    let seed: U64 = 7
    let summed: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: sum(seed, 1000))
    out.print_int(summed.join() - sum(seed, 1000))
"#,
    )
    .unwrap();
    // Wasm builds it, with no thread: the work runs in `spawn` (run by the Wasmtime host's
    // tests); native runs it on a thread.
    let wasm = fixture.run(&["build", "main.wy", "-o", "main.wasm"]);
    assert!(wasm.status.success(), "{wasm:?}");
    build(&fixture, "--target=native");
    let native = Command::new(fixture.0.join("threads")).args(["--output", "--allocator"]).output().unwrap();
    assert_eq!(native.stdout, b"0\n", "{native:?}");
}

#[test]
fn a_threads_work_never_pauses() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"import thread

fn wait(token: U64) -> U64 suspends:
    return memory.pause(token)

fn main(out: Console<Write>, allocator: Allocator):
    let token: U64 = 5
    let waited: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: wait(token))
    out.print_int(waited.join())
"#,
    )
    .unwrap();
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .args(["build", "main.wy", "-o", "threads", "--target=native"])
        .output()
        .unwrap();
    assert!(!built.status.success(), "{built:?}");
}

#[test]
fn worker_context_does_not_inherit_the_resuming_task() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), include_str!("../fixtures/thread/context.wy")).unwrap();
    let mut compiler = Command::new(super::compiler_path());
    compiler.current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "main.wy", "-o", "threads", "--target=native"]);
    if let Some(binding) = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING") {
        compiler.env("WITCHY_WASM_READY_BINDING", binding);
    } else if let Some(root) = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT") {
        compiler.env("WITCHY_WASM_LEAN_ROOT", root);
    } else {
        eprintln!("skipped worker context test because the task library needs the proof toolchain");
        return;
    }
    let turn = super::share_library_proofs(&mut compiler);
    let built = compiler.output().unwrap();
    drop(turn);
    assert!(built.status.success(), "{built:?}");
    let run = Command::new(fixture.0.join("threads"))
        .args(["--output", "--allocator"]).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, include_bytes!("../fixtures/thread/context.expected"), "{run:?}");
}
