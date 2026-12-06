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
    let target = if cfg!(target_os = "macos") { "--target=macos-arm64" } else { "--target=linux-arm64" };
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "tool.wy", "-o", "tool", target, "--manifest=tool.grants.toml"])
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
    let refused = fixture.run(&["wasm", "tool.wy", "-o", "tool.wasm"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("main must return unit"), "{refused:?}");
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
    let target = if cfg!(target_os = "macos") { "--target=macos-arm64" } else { "--target=linux-arm64" };
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "words.wy", "-o", "words", target, "--manifest=words.toml"])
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
