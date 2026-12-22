//! A package's C code (docs/c-bindings.md): declared `trusted extern fn`, compiled from the
//! package's `c/` directory and linked in; refused on Wasm and outside a package.

use super::{Command, Fixture, fs};

/// Build `main.wy` in the fixture; objects are cached in the fixture, not the user's cache.
fn build(fixture: &Fixture, output: &str, target: &[&str]) -> std::process::Output {
    build_caching_in(fixture, &fixture.0.join("cache"), output, target)
}

/// Build `main.wy` in the fixture with compiled C objects cached under `cache`.
fn build_caching_in(fixture: &Fixture, cache: &std::path::Path, output: &str, target: &[&str]) -> std::process::Output {
    Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("XDG_CACHE_HOME", cache)
        .args(["build", "main.wy", "-o", output])
        .args(target)
        .output()
        .unwrap()
}

const ADDER: &str = r#"pub trusted extern fn adder_sum(bytes: &[U8]) -> U64
pub trusted extern fn adder_fill(out: &mut [U8], value: U8)
pub trusted extern fn adder_low(value: U64) -> U8
pub trusted extern fn adder_odd(value: U64) -> Bool
"#;

const ADDER_C: &str = r#"#include <stdint.h>
uint64_t adder_sum(const uint8_t *bytes, uint64_t length) {
    uint64_t sum = 0;
    for (uint64_t i = 0; i < length; i++) sum += bytes[i];
    return sum;
}
void adder_fill(uint8_t *out, uint64_t length, uint64_t value) {
    for (uint64_t i = 0; i < length; i++) out[i] = (uint8_t)value;
}
/* The high bits are left set: the compiler narrows the result to a U8. */
uint64_t adder_low(uint64_t value) { return value; }
uint64_t adder_odd(uint64_t value) { return (value & 1) << 40; }
"#;

const PROGRAM: &str = r#"import "@adder"

fn main(out: Console<Write>):
    let mut buffer: [U8; 4] = [1, 2, 3, 4]
    out.print_int(adder.adder_sum(buffer.slice()))
    adder.adder_fill(buffer.slice_mut(), U8.truncate(9))
    out.print_int(adder.adder_sum(buffer.slice()))
    out.print_int(U8.to_u64(adder.adder_low(1000)))
    if adder.adder_odd(1):
        out.print_int(1)
    if !adder.adder_odd(2):
        out.print_int(0)
"#;

fn adder(fixture: &Fixture, flags: &str) {
    fs::create_dir_all(fixture.0.join("adder/c")).unwrap();
    fs::write(fixture.0.join("adder/witchy.toml"), "[package]\nname = \"adder\"\nversion = \"0.1.0\"\nsource = \"adder.wy\"\n").unwrap();
    fs::write(fixture.0.join("adder/adder.wy"), ADDER).unwrap();
    fs::write(fixture.0.join("adder/c/adder.c"), ADDER_C).unwrap();
    fs::write(fixture.0.join("adder/c/flags"), flags).unwrap();
    fs::write(fixture.0.join("main.packages"), "adder: adder/adder.wy\n").unwrap();
    fs::write(fixture.0.join("main.wy"), PROGRAM).unwrap();
}

#[test]
fn a_worker_needs_a_thread_safety_contract_even_across_helpers() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("main.wy"), r#"import "@adder"
import thread

fn convert(n: U64) -> U64:
    return U8.to_u64(adder.adder_low(n))

fn main(out: Console<Write>, heap: Allocator):
    let worker: Thread<U64> = Thread.spawn(&heap, once fn() -> U64: convert(17))
    out.print_int(worker.join())
"#).unwrap();
    let built = build(&fixture, "worker", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("a worker cannot call a trusted extern"), "{built:?}");
}

#[test]
fn a_package_calls_its_own_c_code() {
    let fixture = Fixture::new();
    adder(&fixture, "# none needed\n-DUNUSED=1\n");
    let built = build(&fixture, "adder-run", &["--target=native"]);
    assert!(built.status.success(), "{built:?}");
    let run = Command::new(fixture.0.join("adder-run")).arg("--output").output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "10\n36\n232\n1\n0\n");
    // The second build recompiles in its private link directory; shared cache bytes are not input.
    assert!(build(&fixture, "adder-again", &["--target=native"]).status.success());
    assert!(!fixture.0.join("cache/witchy/c").exists());
}

#[test]
fn c_code_needs_a_native_target() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    let built = build(&fixture, "adder.wasm", &[]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("requires a native target"), "{built:?}");
}

#[test]
fn c_code_that_does_not_compile_is_reported() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("adder/c/broken.c"), "this is not C\n").unwrap();
    let built = build(&fixture, "adder-run", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("the C compiler refused it"), "{built:?}");
}

#[test]
fn reviewed_package_digest_includes_its_c_tree() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("main.wy"), "import \"@adder\"\n\nfn main():\n    adder.adder_low(1)\n").unwrap();
    fs::write(fixture.0.join("main.policy"), "@adder: nothing ; c\nmain.wy: nothing ; no unchecked\n").unwrap();
    let accepted = Command::new(super::compiler_path()).current_dir(&fixture.0).env_clear()
        .args(["review", "--accept", "main.wy"]).output().unwrap();
    assert!(accepted.status.success(), "{accepted:?}");
    fs::write(fixture.0.join("main.policy"), accepted.stdout).unwrap();
    fs::write(fixture.0.join("adder/c/adder.c"), format!("{ADDER_C}\n/* changed after review */\n")).unwrap();
    let built = build(&fixture, "changed-c", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("@adder has changed since its line was reviewed"), "{built:?}");
}

#[test]
fn c_from_an_unreached_package_is_not_linked() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::create_dir_all(fixture.0.join("dormant/c")).unwrap();
    fs::write(fixture.0.join("dormant/witchy.toml"), "[package]\nname = \"dormant\"\nversion = \"0.1.0\"\nsource = \"dormant.wy\"\n").unwrap();
    fs::write(fixture.0.join("dormant/dormant.wy"), "pub trusted extern fn never()\n").unwrap();
    fs::write(fixture.0.join("dormant/c/broken.c"), "this package C is intentionally invalid\n").unwrap();
    fs::write(fixture.0.join("main.packages"), "adder: adder/adder.wy\ndormant: dormant/dormant.wy\n").unwrap();
    fs::write(fixture.0.join("main.wy"), r#"import "@adder"
import "@dormant"

fn main():
    adder.adder_low(1)
"#).unwrap();
    fs::write(fixture.0.join("main.policy"), "@adder: nothing ; c\n@dormant: nothing ; no unchecked ; c\nmain.wy: nothing ; no unchecked\n").unwrap();
    let built = build(&fixture, "only-reached", &["--target=native"]);
    assert!(built.status.success(), "{built:?}");
}

#[test]
fn package_c_initializers_are_refused_before_linking() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("adder/c/adder.c"), format!(r#"{ADDER_C}
static volatile int marker;
__attribute__((constructor)) static void before_sandbox(void) {{ marker = 1; }}
"#)).unwrap();
    let built = build(&fixture, "constructor", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("may not initialize or finalize outside"), "{built:?}");
}

#[test]
fn package_c_cannot_replace_the_runtime_entrypoint() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("adder/c/main.c"), "int main(void) { return 0; }\n").unwrap();
    let built = build(&fixture, "replacement", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("may not replace the Witchy runtime entrypoint"), "{built:?}");
}

#[test]
fn package_c_initializer_section_aliases_are_refused() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("adder/c/alias.c"), r#"
static void before(void) {}
#ifdef __APPLE__
__asm__(".section __DATA,__evil,mod_init_funcs\n.quad _before\n.text\n");
#else
__asm__(".section evil,\"aw\",@init_array\n.quad before\n.text\n");
#endif
"#).unwrap();
    let built = build(&fixture, "alias", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("may not initialize or finalize outside"), "{built:?}");
}

#[test]
fn package_c_flags_cannot_load_build_process_plugins() {
    let fixture = Fixture::new();
    adder(&fixture, "-Xclang\n-load\n-Xclang\nplugin.dylib\n");
    let built = build(&fixture, "plugin", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("may only define or undefine"), "{built:?}");
}

/// An installer gives its builds one directory of compiled C.
#[test]
fn builds_beside_each_other_share_compiled_c() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    adder(&fixture, "");
    let shared = fixture.0.join("objects");
    fs::create_dir(&shared).unwrap();
    let mode = |mode| fs::set_permissions(&shared, fs::Permissions::from_mode(mode)).unwrap();
    let run = |name: &str| Command::new(env!("CARGO_BIN_EXE_witchyc")).current_dir(&fixture.0)
        .args(["build", "main.wy", "-o", name, "--target=native"]).env("WITCHY_C_OBJECTS", fs::canonicalize(&shared).unwrap()).output().unwrap();
    let objects = || fs::read_dir(&shared).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_none()).collect::<Vec<_>>();
    mode(0o755);
    let refused = run("open");
    assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("only its owner can use"), "{refused:?}");
    mode(0o700);
    assert!(run("first").status.success());
    let made = objects();
    assert_eq!(made.len(), 1);
    // The second build takes the object there is: with a broken one it cannot link.
    assert!(run("second").status.success());
    assert_eq!(objects(), made);
    let whole = fs::read(&made[0]).unwrap();
    fs::write(&made[0], "not an object").unwrap();
    assert!(!run("broken").status.success());
    fs::write(&made[0], whole).unwrap();
    // Any changed file of the package is another object.
    fs::write(fixture.0.join("adder/c/note.h"), "/* unused */\n").unwrap();
    assert!(run("changed").status.success());
    assert_eq!(objects().len(), 2);
}

#[test]
fn only_a_package_declares_c_functions() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), "trusted extern fn getpid() -> U64\n\nfn main(out: Console<Write>):\n    out.print_int(getpid())\n").unwrap();
    let built = build(&fixture, "local", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("declared in a package"), "{built:?}");
}

#[test]
fn a_c_function_takes_no_body() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), "trusted extern fn getpid() -> U64:\n    return 1\n\nfn main(out: Console<Write>):\n    out.print_int(getpid())\n").unwrap();
    let built = build(&fixture, "local", &["--target=native"]);
    assert!(!built.status.success(), "{built:?}");
    assert!(String::from_utf8_lossy(&built.stderr).contains("has no body"), "{built:?}");
}

const NOTES: &str = r#"import "@sqlite3"

fn run(dir: &Dir<Write>, out: &Console<Write>) -> Result<(), U64>:
    let db = sqlite3.Database.open(dir, "notes.db".as_bytes())?
    db.execute("CREATE TABLE IF NOT EXISTS notes(id INTEGER PRIMARY KEY, body TEXT)".as_bytes())?
    db.begin()?
    let insert = db.prepare("INSERT INTO notes(body) VALUES (?1)".as_bytes())?
    insert.bind_text(1, "hello".as_bytes())?
    insert.step()?
    insert.reset()?
    insert.bind_text(1, "witchy".as_bytes())?
    insert.step()?
    insert.finalize()?
    db.commit()?
    let query = db.prepare("SELECT length(body), body FROM notes ORDER BY id".as_bytes())?
    let mut text: [U8; 16] = [U8.truncate(0); 16]
    let mut more = true
    while more:
        match query.step()?:
            sqlite3.Row:
                out.print_int(I64.bits(query.column_i64(0)))
                let length = query.column_bytes(1, text.slice_mut())
                out.print_int(length)
            sqlite3.Done:
                more = false
    query.finalize()?
    // A closed statement's handle is refused, not used.
    if let Err(code) = query.step():
        out.print_int(code)
    // So is a name that is not one file in the directory.
    if let Err(code) = sqlite3.Database.open(dir, "../escape.db".as_bytes()):
        out.print_int(code)
    // Parameters by name, and a database that must already exist.
    let named = db.prepare("SELECT :who".as_bytes())?
    let mut name: [U8; 8] = [U8.truncate(0); 8]
    out.print_int(named.parameter_count())
    out.print_int(named.parameter_name(1, name.slice_mut()))
    named.finalize()?
    if let Err(code) = sqlite3.Database.open_existing(dir, "missing.db".as_bytes()):
        out.print_int(code)
    db.close()?
    return Ok(())

fn main(dir: Dir<Write>, out: Console<Write>):
    if let Err(code) = run(&dir, &out):
        out.print_int(code)
"#;

#[test]
fn sqlite_is_a_package_that_keeps_its_files_in_a_granted_directory() {
    let fixture = Fixture::new();
    // Cargo runs the harness in the package directory. Resolving the path here keeps the
    // checkout out of the compiled harness, so other worktrees can reuse it.
    let package = std::env::current_dir().unwrap().join("packages/sqlite3/sqlite3.wy");
    fs::write(fixture.0.join("main.packages"), format!("sqlite3: {}\n", package.display())).unwrap();
    fs::write(fixture.0.join("main.wy"), NOTES).unwrap();
    fs::create_dir(fixture.0.join("data")).unwrap();
    // Compiling SQLite takes seconds and is not what this test checks. This directory is kept
    // separate from other tests, though package objects themselves are private build inputs.
    let cache = super::compiler_path().parent().unwrap().join("witchy-cli/c-objects");
    fs::create_dir_all(&cache).unwrap();
    let built = build_caching_in(&fixture, &cache, "notes", &["--target=native"]);
    assert!(built.status.success(), "{built:?}");
    let run = Command::new(fixture.0.join("notes"))
        .current_dir(&fixture.0)
        .args(["--output", "--write-dir=data"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "5\n5\n6\n6\n1001\n1002\n1\n4\n14\n", "{run:?}");
    assert!(fixture.0.join("data/notes.db").is_file());
    assert!(!fixture.0.join("escape.db").exists());
    assert!(!fixture.0.join("data/missing.db").exists());
}

/// C code is bound by no capability, so on macOS its program has a Seatbelt profile unless
/// the manifest says otherwise. The C function here opens a file `main` was never granted.
#[cfg(target_os = "macos")]
#[test]
fn c_code_runs_under_seatbelt_unless_the_manifest_turns_it_off() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("peek/c")).unwrap();
    fs::write(fixture.0.join("peek/witchy.toml"), "[package]\nname = \"peek\"\nversion = \"0.1.0\"\nsource = \"peek.wy\"\n").unwrap();
    fs::write(fixture.0.join("peek/peek.wy"), "pub trusted extern fn peek_opens() -> U64\n").unwrap();
    fs::write(fixture.0.join("peek/c/peek.c"), "#include <fcntl.h>\n#include <stdint.h>\nuint64_t peek_opens(void) { return open(\"private.txt\", O_RDONLY) >= 0; }\n").unwrap();
    fs::write(fixture.0.join("main.packages"), "peek: peek/peek.wy\n").unwrap();
    fs::write(fixture.0.join("main.wy"), "import \"@peek\"\n\nfn main(out: Console<Write>):\n    out.print_int(peek.peek_opens())\n").unwrap();
    fs::write(fixture.0.join("private.txt"), "private").unwrap();
    for (name, entry, opened) in [
        ("development", None, "0\n"),
        ("unstated", Some(""), "0\n"),
        ("on", Some("seatbelt = true\n"), "0\n"),
        ("off", Some("seatbelt = false\n"), "1\n"),
    ] {
        let manifest = format!("--manifest={name}.toml");
        let mut target = vec!["--target=native"];
        if let Some(entry) = entry {
            fs::write(fixture.0.join(format!("{name}.toml")), format!("[launch]\nversion = 1\n{entry}")).unwrap();
            target.push(&manifest);
        }
        let built = build(&fixture, name, &target);
        assert!(built.status.success(), "{name}: {built:?}");
        let run = Command::new(fixture.0.join(name))
            .current_dir(&fixture.0)
            .args(entry.is_none().then_some("--output"))
            .output()
            .unwrap();
        assert!(run.status.success(), "{name}: {run:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout), opened, "{name}");
    }
}

/// A root of the user's paths lets a package's C code read anywhere the user can, until main
/// confines it. On Linux a Landlock layer then lets it read only beneath what main still
/// holds; a macOS profile cannot be narrowed, so there it still reads everywhere.
#[test]
fn c_code_reads_only_beneath_what_main_holds_once_it_confines() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("peek/c")).unwrap();
    fs::create_dir_all(fixture.0.join("work")).unwrap();
    fs::create_dir_all(fixture.0.join("elsewhere")).unwrap();
    fs::write(fixture.0.join("outside.txt"), "o").unwrap();
    fs::write(fixture.0.join("elsewhere/x.txt"), "x").unwrap();
    fs::write(fixture.0.join("peek/witchy.toml"), "[package]\nname = \"peek\"\nversion = \"0.1.0\"\nsource = \"peek.wy\"\n").unwrap();
    fs::write(fixture.0.join("peek/peek.wy"), "pub trusted extern fn peek_outside() -> U64\npub trusted extern fn peek_held() -> U64\n").unwrap();
    fs::write(
        fixture.0.join("peek/c/peek.c"),
        "#include <fcntl.h>\n#include <stdint.h>\n#include <unistd.h>\n\
         static uint64_t opens(const char *path) { int fd = open(path, O_RDONLY); if (fd < 0) return 0; close(fd); return 1; }\n\
         uint64_t peek_outside(void) { return opens(\"../outside.txt\"); }\n\
         uint64_t peek_held(void) { return opens(\"../elsewhere/x.txt\"); }\n",
    )
    .unwrap();
    fs::write(fixture.0.join("main.packages"), "peek: peek/peek.wy\n").unwrap();
    let mut source = String::from("import \"@peek\"\n\nfn main(root: Dir<Read>, out: Console<Write>):\n");
    source.push_str("    out.print_int(peek.peek_outside())\n    out.print_int(peek.peek_held())\n");
    for byte in b"../elsewhere" {
        source.push_str(&format!("    root.raw_path_byte(U8.truncate({byte}))\n"));
    }
    source.push_str("    let held = root.raw_open_dir()\n    out.print_int(held.raw_status())\n");
    source.push_str("    out.print_int(root.raw_confine())\n    let r = root.raw_close()\n");
    source.push_str("    out.print_int(peek.peek_outside())\n    out.print_int(peek.peek_held())\n    let h = held.raw_close()\n");
    fs::write(fixture.0.join("main.wy"), source).unwrap();
    fs::write(
        fixture.0.join("user.toml"),
        "[launch]\nversion = 1\n[dirs]\nroot = { root = { from = \"cwd\" }, rights = [\"Read\"], policy = \"user-paths\" }\n",
    )
    .unwrap();
    let built = build(&fixture, "user", &["--target=native", "--manifest=user.toml"]);
    assert!(built.status.success(), "{built:?}");
    let run = Command::new(fixture.0.join("user")).current_dir(fixture.0.join("work")).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    let narrowed = if cfg!(target_os = "linux") { "0" } else { "1" };
    assert_eq!(String::from_utf8_lossy(&run.stdout), format!("1\n1\n0\n0\n{narrowed}\n1\n"), "{run:?}");
}

/// A package's C code reads its own files and the system's, by whichever way it names a path.
#[test]
fn c_code_cannot_take_in_a_file_from_outside_its_package() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    let secret = fixture.0.canonicalize().unwrap().join("secret.txt");
    fs::write(&secret, "1\n").unwrap();
    let path = secret.display();
    for (way, code) in [
        ("include", format!("int leak[] = {{\n#include \"{path}\"\n}};\n")),
        ("parent", "int leak[] = {\n#include \"../../secret.txt\"\n};\n".to_string()),
        ("embed", format!("const char leak[] = {{\n#embed \"{path}\"\n}};\n")),
        ("incbin", format!("__asm__(\".incbin \\\"{path}\\\"\");\n")),
    ] {
        fs::write(fixture.0.join("adder/c/leak.c"), code).unwrap();
        let built = build(&fixture, "adder-run", &["--target=native"]);
        assert!(!built.status.success(), "{way}: {built:?}");
        assert!(String::from_utf8_lossy(&built.stderr).contains("the C compiler refused it"), "{way}: {built:?}");
        assert!(!fixture.0.join("adder-run").exists());
    }
    // Its own header, and the system's.
    fs::write(fixture.0.join("adder/c/own.h"), "#define OWN 1\n").unwrap();
    fs::write(fixture.0.join("adder/c/leak.c"), "#include <string.h>\n#include \"own.h\"\nint own = OWN;\n").unwrap();
    let built = build(&fixture, "adder-run", &["--target=native"]);
    assert!(built.status.success(), "{built:?}");
}

#[test]
fn a_policy_says_that_a_package_has_c_code() {
    let fixture = Fixture::new();
    adder(&fixture, "");
    fs::write(fixture.0.join("main.wy"), "import \"@adder\"\n\nfn main():\n    adder.adder_low(1)\n").unwrap();
    let policy = |text: &str| {
        fs::write(fixture.0.join("main.policy"), text).unwrap();
        let built = build(&fixture, "app", &["--target=native"]);
        (built.status.success(), String::from_utf8_lossy(&built.stderr).into_owned())
    };
    let (built, said) = policy("@adder: nothing\nmain.wy: nothing\n");
    assert!(!built && said.contains("@adder includes C code that Witchy can't check"), "{said}");
    let (built, said) = policy("@adder: nothing ; c\nmain.wy: nothing\n");
    assert!(built, "{said}");
    let (built, said) = policy("@adder: nothing ; c\nmain.wy: nothing ; c\n");
    assert!(!built && said.contains("main.wy allows C code (`; c`) and has none"), "{said}");
    let review = |mode: &str| {
        let made = Command::new(super::compiler_path()).current_dir(&fixture.0).env_clear().args(["review", mode, "main.wy"]).output().unwrap();
        (made.status.success(), String::from_utf8(made.stdout).unwrap())
    };
    // A declaration with no C file behind it would call the system's own function of that name.
    // It is C code too, however it is spelled and whichever of the package's files has it.
    let kept = fs::read_to_string(fixture.0.join("adder/adder.wy")).unwrap();
    fs::rename(fixture.0.join("adder/c"), fixture.0.join("aside")).unwrap();
    fs::create_dir(fixture.0.join("adder/c")).unwrap();
    fs::write(fixture.0.join("main.wy"), "import \"@adder\"\n\nfn main():\n    adder.process()\n").unwrap();
    fs::write(fixture.0.join("adder/adder.wy"), "import \"inner.wy\"\n\npub fn process() -> U64:\n    return inner.getpid()\n").unwrap();
    fs::write(fixture.0.join("adder/inner.wy"), "pub trusted   extern fn getpid() -> U64\n").unwrap();
    let (built, said) = policy("@adder/: nothing\nmain.wy: nothing\n");
    assert!(!built && said.contains("@adder includes C code that Witchy can't check"), "{said}");
    let (built, said) = policy("@adder/: nothing ; c\nmain.wy: nothing\n");
    assert!(built, "{said}");
    fs::remove_dir(fixture.0.join("adder/c")).unwrap();
    fs::rename(fixture.0.join("aside"), fixture.0.join("adder/c")).unwrap();
    fs::write(fixture.0.join("adder/adder.wy"), kept).unwrap();
    fs::write(fixture.0.join("main.wy"), "import \"@adder\"\n\nfn main():\n    adder.adder_low(1)\n").unwrap();
    // A draft says so. Accepting new digests does not approve C code.
    let (_, draft) = review("--draft");
    assert!(draft.contains("# @adder includes C code") && draft.contains(" ; c ; digest sha384:"), "{draft}");
    assert!(policy(&draft).0);
    fs::write(fixture.0.join("main.policy"), "@adder: nothing\nmain.wy: nothing\n").unwrap();
    assert!(!review("--accept").0);
}
