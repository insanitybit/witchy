use super::{Command, Fixture, fs};

#[test]
fn native_entry_returns_its_status_after_writing_output() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("tool.wy"), r#"fn command(count: U64) -> Result<(), U64>:
    match count:
        0:
            return Ok(())
        1:
            return Err(37)
        2:
            return Err(99)
        3:
            return Err(124)
        _:
            return Err(0)

fn main(args: Args, out: Console<Write>) -> Result<(), U64>:
    out.print_int(7)
    command(args.raw_count())?
    return Ok(())
"#).unwrap();
    fs::write(fixture.0.join("tool.grants.toml"), "[launch]\nversion = 1\n[args]\nargs = { count = 4, max-bytes = 8 }\n").unwrap();
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "tool.wy", "-o", "tool", "--target=native", "--manifest=tool.grants.toml"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    for (count, expected) in [0, 37, 99, 1, 1].into_iter().enumerate() {
        let mut run = Command::new(fixture.0.join("tool"));
        run.env_clear();
        if count != 0 {
            run.arg("--").args(std::iter::repeat_n("x", count));
        }
        let result = run.output().unwrap();
        assert_eq!(result.status.code(), Some(expected), "{result:?}");
        assert_eq!(result.stdout, b"7\n", "{result:?}");
    }
    // The same entry builds for Wasm: the host gives the status (fixtures in tests/fixtures/main-result).
    let wasm = fixture.run(&["wasm", "tool.wy", "-o", "tool.wasm"]);
    assert!(wasm.status.success(), "{wasm:?}");
    let other = "fn main(out: Console<Write>) -> U64:\n    return 1\n";
    fs::write(fixture.0.join("other.wy"), other).unwrap();
    let refused = fixture.run(&["wasm", "other.wy", "-o", "other.wasm"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("main returns nothing or `Result<(), U64>`"), "{refused:?}");
}

#[test]
fn native_command_line_words_are_data() {
    let fixture = Fixture::new();
    let source = r#"fn main(args: Args, out: Console<Write>):
    for index in 0..args.raw_count():
        let length = args.raw_select(index)
        for byte in 0..length:
            out.print_byte(U8.truncate(args.raw_byte(byte)))
        out.print_byte(U8.truncate(10))
"#;
    let manifest = "[launch]\nversion = 1\n[args]\nargs = { count = 3, max-bytes = 32, command-line = true }\n";
    fs::write(fixture.0.join("words.wy"), source).unwrap();
    fs::write(fixture.0.join("words.toml"), manifest).unwrap();
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "words.wy", "-o", "words", "--target=native", "--manifest=words.toml"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");

    let run = |words: &[&str]| {
        Command::new(fixture.0.join("words")).env_clear().args(words).output().unwrap()
    };
    let empty = run(&[]);
    assert!(empty.status.success() && empty.stdout.is_empty(), "{empty:?}");
    let passed = run(&["--dir=/etc", "--", "café"]);
    assert!(passed.status.success(), "{passed:?}");
    assert_eq!(passed.stdout, "--dir=/etc\n--\ncafé\n".as_bytes());
    for invalid in [
        run(&["a", "b", "c", "d"]),
        run(&["a word whose bytes exceed the configured maximum"]),
    ] {
        assert_eq!(invalid.status.code(), Some(2), "{invalid:?}");
        assert!(invalid.stdout.is_empty(), "{invalid:?}");
    }

    fs::write(fixture.0.join("words.toml"), format!("{manifest}\n[flags]\ndata = {{ type = \"path\", required = true }}\n")).unwrap();
    let refused = fixture.run(&["native-plan", "words.wy", "words.toml"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("cannot be combined with declared launch flags"), "{refused:?}");
}

#[test]
fn native_stderr_has_its_own_stream_grant() {
    let fixture = Fixture::new();
    let source = "fn main(out: Console<Write>, error: Stderr) -> Result<(), U64>:\n    out.print_int(7)\n    error.print_int(9)\n    return Err(17)\n";
    fs::write(fixture.0.join("tool.wy"), source).unwrap();
    let manifest = "[launch]\nversion = 1\n";
    fs::write(fixture.0.join("tool.toml"), manifest).unwrap();
    let missing = fixture.run(&["native-plan", "tool.wy", "tool.toml"]);
    assert!(!missing.status.success(), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("[stderr].error"), "{missing:?}");
    fs::write(fixture.0.join("tool.toml"), format!("{manifest}[stderr]\nerror = true\n")).unwrap();
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "tool.wy", "-o", "tool", "--target=native", "--manifest=tool.toml"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let binary = fixture.0.join("tool");
    let result = Command::new(&binary).env_clear().output().unwrap();
    assert_eq!(result.status.code(), Some(17), "{result:?}");
    assert_eq!(result.stdout, b"7\n", "{result:?}");
    assert_eq!(result.stderr, b"9\n", "{result:?}");

    let duplex = fixture.0.join("duplex");
    fs::write(&duplex, b"preserved").unwrap();
    let descriptor = fs::OpenOptions::new().read(true).write(true).open(&duplex).unwrap();
    let rejected = Command::new(&binary).env_clear().stderr(descriptor).output().unwrap();
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(rejected.stdout.is_empty(), "{rejected:?}");
    assert_eq!(fs::read(duplex).unwrap(), b"preserved");

    let unit_source = source.replace(" -> Result<(), U64>", "").replace("    return Err(17)\n", "");
    fs::write(fixture.0.join("tool.wy"), unit_source).unwrap();
    let wasm = fixture.run(&["wasm", "tool.wy", "-o", "tool.wasm"]);
    assert!(!wasm.status.success(), "{wasm:?}");
    assert!(String::from_utf8_lossy(&wasm.stderr).contains("Stderr requires a native target"), "{wasm:?}");
}

#[test]
fn native_exec_takes_the_command_deadline_it_asks_for() {
    let fixture = Fixture::new();
    let bin = fixture.0.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy("/usr/bin/true", bin.join("true")).unwrap();
    fs::write(fixture.0.join("tool.wy"), r#"fn main(exec: Exec, out: Console<Write>, err: Stderr):
    err.print_int(9)
    for index in 0..2:
        let deadline: U64 = if index == 0: 2500 else: 4000
        exec.raw_name_byte(U8.truncate(116))
        exec.raw_name_byte(U8.truncate(114))
        exec.raw_name_byte(U8.truncate(117))
        exec.raw_name_byte(U8.truncate(101))
        exec.raw_deadline_ms(deadline)
        let run = exec.raw_run()
        out.print_int(run.raw_status())
"#).unwrap();
    fs::write(fixture.0.join("launch.toml"), format!(
        "[launch]\nversion = 1\n[stderr]\nerr = true\n[exec]\nexec = {{ dir = \"{}\", programs = [\"true\"] }}\n",
        bin.canonicalize().unwrap().display(),
    )).unwrap();
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "tool.wy", "-o", "tool", "--target=native", "--manifest=launch.toml"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let tool = fixture.0.join("tool");
    let diagnostics = fixture.0.join("diagnostics");
    let run = Command::new(&tool)
        .env_clear()
        .stderr(fs::File::create(&diagnostics).unwrap())
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    // A command's deadline is the program's own: the launch sets no ceiling.
    assert_eq!(run.stdout, b"0\n0\n", "{run:?}");
    assert_eq!(fs::read(&diagnostics).unwrap(), b"9\n");

    let program = bin.join("true");
    let before = fs::read(&program).unwrap();
    let writer = fs::OpenOptions::new().write(true).open(&program).unwrap();
    let refused = Command::new(&tool).env_clear().stderr(writer).output().unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert_eq!(fs::read(program).unwrap(), before);
}
