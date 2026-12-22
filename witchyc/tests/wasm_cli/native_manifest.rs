//! Manifest-bound native executables (docs/native-trusted-executables.md): the embedded launch
//! plan is the whole command line, and every grant is resolved before Witchy code runs.
use super::{Command, Fixture, fs};
use sha2::{Digest, Sha256};
use std::{os::unix::fs::symlink, path::Path, process::Output};

/// Each program prints 7 first, so an empty stdout means the launch stopped before guest code.
const MARK: &[u8] = b"7\n";

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn write_program(fixture: &Fixture, name: &str, source: &str, manifest: &str) -> (String, String) {
    let input = format!("{name}.wy");
    let grants = format!("{name}.grants.toml");
    fs::write(fixture.0.join(&input), source).unwrap();
    fs::write(fixture.0.join(&grants), manifest).unwrap();
    (input, grants)
}

fn build(fixture: &Fixture, name: &str, source: &str, manifest: &str) -> Output {
    let (input, grants) = write_program(fixture, name, source, manifest);
    fixture.run(&["build", &input, "-o", name, "--target=macos-arm64", &format!("--manifest={grants}")])
}

fn runtime_program(fixture: &Fixture, name: &str, source: &str, manifest: &str) {
    let (input, grants) = write_program(fixture, name, source, manifest);
    fixture.runtime_program(&input, name, Some(&grants));
}

fn run(fixture: &Fixture, name: &str, args: &[&str]) -> Output {
    Command::new(fixture.0.join(name)).current_dir(&fixture.0).args(args).output().unwrap()
}

fn refused(output: &Output, why: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "guest code ran: {output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(why), "expected {why:?}: {stderr}");
}

/// The program opens `a.txt` in its directory and prints the status and first byte.
fn reader(ty: &str) -> String {
    let mut source = format!("fn main(project: {ty}, out: Console<Write>):\n    out.print_int(7)\n");
    for byte in b"a.txt" {
        source.push_str(&format!("    project.raw_path_byte(U8.truncate({byte}))\n"));
    }
    source.push_str("    let file = project.raw_open_file()\n    out.print_int(file.raw_status())\n    out.print_int(file.raw_read_byte())\n    let closed = file.raw_close()\n");
    source
}

const PROJECT: &str = "[launch]\nversion = 1\n[flags]\nproject = { type = \"path\", required = true }\n[dirs]\nproject = { root = { from = \"arg\", name = \"project\" }, rights = [\"Read\"]";

#[test]
fn manifest_hello_prints_without_launch_flags() {
    let fixture = Fixture::new();
    let source = r#"static if target.os == .MacOS:
    fn main(out: Console<Write>):
        out.print_int(42)
else:
    fn main(other: Console<Write>):
        other.print_int(43)
"#;
    runtime_program(&fixture, "hello", source, "[launch]\nversion = 1\n");
    let hello = run(&fixture, "hello", &[]);
    assert!(hello.status.success(), "{hello:?}");
    assert_eq!(hello.stdout, b"42\n");
    // A development flag is not this executable's: refused, not ignored.
    for flag in ["--output", "--allocator", "--measure-sandbox", "--dir=/", "--deadline-ms=5", "positional", "--"] {
        refused(&run(&fixture, "hello", &[flag]), "launch refused");
    }
    // A build without a manifest keeps the development launch.
    fixture.runtime_program("hello.wy", "dev", None);
    assert_eq!(run(&fixture, "dev", &[]).status.code(), Some(2));
    assert_eq!(run(&fixture, "dev", &["--output"]).stdout, b"42\n");
    refused(&run(&fixture, "dev", &["--measure-sandbox"]), "requires --output");
    refused(&run(&fixture, "dev", &["--output", "--measure-sandbox", "--measure-sandbox"]), "usage:");
    let timed = run(&fixture, "dev", &["--output", "--measure-sandbox"]);
    assert!(timed.status.success(), "{timed:?}");
    let ns = std::str::from_utf8(&timed.stdout).unwrap()
        .strip_prefix("42\nwitchy sandbox ns ").unwrap()
        .strip_suffix('\n').unwrap();
    assert!(ns.parse::<u64>().unwrap() > 0);
    #[cfg(witchy_native_aws_lc)]
    {
        let libraries = Command::new("/usr/bin/otool")
            .arg("-L").arg(fixture.0.join("hello")).arg(fixture.0.join("dev"))
            .output().unwrap();
        assert!(libraries.status.success(), "{libraries:?}");
        assert!(!String::from_utf8_lossy(&libraries.stdout).contains("libaws_lc_fips"), "{libraries:?}");
    }
    // The review command reports the same checked plan.
    let plan = fixture.run(&["native-plan", "hello.wy", "hello.grants.toml"]);
    assert!(plan.status.success() && String::from_utf8_lossy(&plan.stdout).contains("out: Console<Write>"), "{plan:?}");
}

#[test]
fn manifest_directory_argument_is_read_only_and_link_free() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("notes/sub")).unwrap();
    fs::write(fixture.0.join("notes/a.txt"), b"A").unwrap();
    fs::write(fixture.0.join("notes/sub/a.txt"), b"S").unwrap();
    symlink("notes", fixture.0.join("alias")).unwrap();
    runtime_program(&fixture, "notes-tool", &reader("Dir<Read>"), &format!("{PROJECT} }}\n"));
    let absolute = fixture.0.canonicalize().unwrap().join("notes");
    for args in [vec!["--project", "./notes"], vec!["--project=notes"], vec!["--project", absolute.to_str().unwrap()], vec!["--project", "notes/sub/.."]] {
        let ok = run(&fixture, "notes-tool", &args);
        assert!(ok.status.success(), "{args:?}: {ok:?}");
        assert_eq!(ok.stdout, b"7\n0\n65\n", "{args:?}");
    }
    assert_eq!(run(&fixture, "notes-tool", &["--project", "notes/sub"]).stdout, b"7\n0\n83\n");
    // Missing, duplicate, unknown, positional, extra authority, a value that is a flag.
    refused(&run(&fixture, "notes-tool", &[]), "--project is required");
    refused(&run(&fixture, "notes-tool", &["--project", "notes", "--project", "notes"]), "given twice");
    refused(&run(&fixture, "notes-tool", &["--projects", "notes"]), "not a declared argument");
    refused(&run(&fixture, "notes-tool", &["--project", "notes", "extra"]), "not a declared");
    refused(&run(&fixture, "notes-tool", &["--project", "notes", "--write-dir=notes"]), "--write-dir is not a declared argument");
    refused(&run(&fixture, "notes-tool", &["--project", "notes", "--", "--dir=/"]), "no words after `--`");
    refused(&run(&fixture, "notes-tool", &["--project", "--output"]), "needs a value");
    refused(&run(&fixture, "notes-tool", &["--project="]), "a path of 1 to 4096 bytes");
    // Links are never followed, at any component; a file is not a directory.
    refused(&run(&fixture, "notes-tool", &["--project", "alias"]), "symbolic link");
    refused(&run(&fixture, "notes-tool", &["--project", "alias/sub"]), "symbolic link");
    refused(&run(&fixture, "notes-tool", &["--project", "notes/a.txt"]), "not a directory");
    refused(&run(&fixture, "notes-tool", &["--project", "missing"]), "does not exist");
    // An unrestricted path argument says so in the reviewed plan.
    let plan = fixture.run(&["native-plan", "notes-tool.wy", "notes-tool.grants.toml"]);
    assert!(String::from_utf8_lossy(&plan.stdout).contains("unrestricted"), "{plan:?}");
}

#[test]
fn manifest_within_keeps_an_argument_under_its_root() {
    let fixture = Fixture::new();
    for dir in ["allowed/notes/deep", "outside"] { fs::create_dir_all(fixture.0.join(dir)).unwrap(); }
    for file in ["allowed/a.txt", "allowed/notes/a.txt", "allowed/notes/deep/a.txt", "outside/a.txt"] { fs::write(fixture.0.join(file), b"A").unwrap(); }
    symlink("../outside", fixture.0.join("allowed/escape")).unwrap();
    let manifest = format!("{PROJECT}, within = {{ from = \"cwd\", path = \"allowed\" }} }}\n");
    runtime_program(&fixture, "within", &reader("Dir<Read>"), &manifest);
    let root = fixture.0.canonicalize().unwrap();
    for args in [vec!["--project", "allowed/notes"], vec!["--project", "allowed"], vec!["--project", root.join("allowed/notes/deep").to_str().unwrap()]] {
        let ok = run(&fixture, "within", &args);
        assert!(ok.status.success(), "{args:?}: {ok:?}");
    }
    refused(&run(&fixture, "within", &["--project", "outside"]), "outside the directory it is restricted to");
    refused(&run(&fixture, "within", &["--project", "allowed/../outside"]), "`..`");
    refused(&run(&fixture, "within", &["--project", "allowed/escape"]), "symbolic link");
    refused(&run(&fixture, "within", &["--project", "."]), "outside the directory");
    // A path relative to a startup directory already below the root is below it.
    let absolute = format!("{PROJECT}, within = {{ from = \"literal\", value = \"{}\" }} }}\n", root.join("allowed").display());
    runtime_program(&fixture, "within-absolute", &reader("Dir<Read>"), &absolute);
    let nested = Command::new(fixture.0.join("within-absolute")).current_dir(fixture.0.join("allowed/notes")).args(["--project", "deep"]).output().unwrap();
    assert!(nested.status.success(), "{nested:?}");
    assert_eq!(nested.stdout, b"7\n0\n65\n");

    // A mount below the root is another device: macOS mounts its Preboot volume there.
    let devices = format!("{PROJECT}, within = {{ from = \"literal\", value = \"/System/Volumes\" }} }}\n");
    runtime_program(&fixture, "devices", "fn main(project: Dir<Read>, out: Console<Write>):\n    out.print_int(7)\n", &devices);
    assert_eq!(run(&fixture, "devices", &["--project", "/System/Volumes"]).stdout, MARK);
    refused(&run(&fixture, "devices", &["--project", "/System/Volumes/Preboot"]), "another device");

    // A restricted file has one link: a hard link inside could name a file outside.
    fs::hard_link(fixture.0.join("outside/a.txt"), fixture.0.join("allowed/linked.txt")).unwrap();
    fs::write(fixture.0.join("allowed/plain.txt"), b"P").unwrap();
    let files = "[launch]\nversion = 1\n[flags]\nconfig = { type = \"path\" }\n[files]\nconfig = { path = { from = \"arg\", name = \"config\" }, within = { from = \"cwd\", path = \"allowed\" } }\n";
    runtime_program(&fixture, "config", "fn main(config: File<Read>, out: Console<Write>):\n    out.print_int(7)\n    out.print_int(config.raw_read_byte())\n", files);
    assert_eq!(run(&fixture, "config", &["--config", "allowed/plain.txt"]).stdout, b"7\n80\n");
    refused(&run(&fixture, "config", &["--config", "allowed/linked.txt"]), "more than one link");
    refused(&run(&fixture, "config", &["--config", "outside/a.txt"]), "outside the directory");
}

#[test]
fn manifest_sources_resolve_through_one_typed_resolver() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("data/.hidden")).unwrap();
    fs::write(fixture.0.join("data/a.txt"), b"D").unwrap();
    fs::write(fixture.0.join("data/.secret"), b"X").unwrap();
    fs::write(fixture.0.join("input.txt"), b"I").unwrap();
    // cwd with the data-only policy: a dot name is not a data name.
    let mut source = reader("Dir<Read>");
    for byte in b".secret" { source.push_str(&format!("    project.raw_path_byte(U8.truncate({byte}))\n")); }
    source.push_str("    out.print_int(project.raw_probe())\n");
    let cwd = "[launch]\nversion = 1\n[dirs]\nproject = { root = { from = \"cwd\", path = \"data\" }, rights = [\"Read\"], policy = \"data-only\" }\n";
    runtime_program(&fixture, "cwd", &source, cwd);
    assert_eq!(run(&fixture, "cwd", &[]).stdout, b"7\n0\n68\n0\n");
    let plain = cwd.replace(", policy = \"data-only\"", "");
    runtime_program(&fixture, "cwd-plain", &source, &plain);
    assert_eq!(run(&fixture, "cwd-plain", &[]).stdout, b"7\n0\n68\n1\n");

    // home comes from the account database, whatever $HOME says.
    let home = "[launch]\nversion = 1\n[dirs]\nproject = { root = { from = \"home\" }, rights = [\"Read\"] }\n";
    runtime_program(&fixture, "home", "fn main(project: Dir<Read>, out: Console<Write>):\n    out.print_int(7)\n", home);
    let launched = Command::new(fixture.0.join("home")).env("HOME", "/nonexistent").output().unwrap();
    assert_eq!(launched.stdout, MARK, "{launched:?}");
    let missing = home.replace("from = \"home\" }", "from = \"home\", path = \"witchy-absent-for-manifest-test\" }");
    runtime_program(&fixture, "home-missing", "fn main(project: Dir<Read>, out: Console<Write>):\n    out.print_int(7)\n", &missing);
    refused(&run(&fixture, "home-missing", &[]), "does not exist");

    // An inherited descriptor, checked against the grant's kind, and the launcher's stdin.
    let input = "fn main(input: Console<Read>, out: Console<Write>):\n    out.print_int(7)\n    out.print_int(input.next_byte())\n";
    runtime_program(&fixture, "fd", input, "[launch]\nversion = 1\n[input]\ninput = { from = \"fd\", number = 3 }\n");
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    assert_eq!(shell("exec ./fd 3<input.txt").stdout, b"7\n73\n");
    refused(&shell("exec ./fd 3<data"), "not a read-only file");
    refused(&shell("exec ./fd 3<>input.txt"), "not a read-only file");
    refused(&shell("exec ./fd 3<&-"), "not an open descriptor");
    runtime_program(&fixture, "stdin", input, "[launch]\nversion = 1\n[input]\ninput = { stdin = true }\n");
    assert_eq!(shell("exec ./stdin <input.txt").stdout, b"7\n73\n");

    // Env reads only its named variables; Args only the words after `--`.
    let env = "fn main(environment: Env, words: Args, out: Console<Write>):\n    out.print_int(7)\n    out.print_int(words.raw_count())\n";
    runtime_program(&fixture, "env", env, "[launch]\nversion = 1\n[env]\nenvironment = [\"LANG\"]\n[args]\nwords = { count = 2, max-bytes = 16 }\n");
    assert_eq!(run(&fixture, "env", &["--", "a", "--output"]).stdout, b"7\n2\n");
    refused(&run(&fixture, "env", &["--", "a", "b", "c"]), "words after `--` are at most 2");
    refused(&run(&fixture, "env", &["a"]), "not a declared");
}

#[test]
fn manifest_changes_cannot_replace_the_prior_executable() {
    let fixture = Fixture::new();
    let source = "fn main(out: Console<Write>):\n    out.print_int(42)\n";
    assert!(build(&fixture, "app", source, "[launch]\nversion = 1\n").status.success());
    let published = fs::read(fixture.0.join("app")).unwrap();
    // An extra grant, an unknown section, an unsupported version: refused, output intact.
    for manifest in ["[launch]\nversion = 1\n[clock]\nclock = true\n", "[launch]\nversion = 1\n[magic]\nx = 1\n", "[launch]\nversion = 2\n", ""] {
        let rebuilt = build(&fixture, "app", source, manifest);
        assert!(!rebuilt.status.success(), "{manifest}: {rebuilt:?}");
        assert_eq!(fs::read(fixture.0.join("app")).unwrap(), published, "{manifest}");
    }
    // The manifest is not the output.
    fs::write(fixture.0.join("app.grants.toml"), "[launch]\nversion = 1\n").unwrap();
    let same = fixture.run(&["build", "app.wy", "-o", "app.grants.toml", "--target=macos-arm64", "--manifest=app.grants.toml"]);
    assert!(!same.status.success() && fs::read(fixture.0.join("app.grants.toml")).unwrap() == b"[launch]\nversion = 1\n", "{same:?}");
    // A resident session names the manifest's digest with each request.
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let mut child = Command::new(super::compiler_path()).current_dir(&fixture.0)
        .args(["build-session", "app.wy", "-o", "app", "--target=native", "--manifest=app.grants.toml"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut requests = child.stdin.take().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap());
    let manifest = b"[launch]\nversion = 1\n";
    let source = "fn main(out: Console<Write>):\n    out.print_int(43)\n";
    fs::write(fixture.0.join("app.wy"), source).unwrap();
    writeln!(requests, "build one {} {}", digest(source.as_bytes()), digest(manifest)).unwrap();
    let mut reply = String::new();
    replies.read_line(&mut reply).unwrap();
    assert!(reply.contains("witchy.native-build.v1"), "{reply}");
    assert_eq!(run(&fixture, "app", &[]).stdout, b"43\n");
    let published = fs::read(fixture.0.join("app")).unwrap();
    // The manifest changed after the request was made for it: refused, output intact.
    fs::write(fixture.0.join("app.grants.toml"), "[launch]\nversion = 1\n# changed\n").unwrap();
    writeln!(requests, "build two {} {}", digest(source.as_bytes()), digest(manifest)).unwrap();
    drop(requests);
    assert!(!child.wait().unwrap().success());
    assert_eq!(fs::read(fixture.0.join("app")).unwrap(), published);
}

#[cfg(witchy_native_aws_lc)]
#[test]
fn manifest_signer_takes_its_seed_from_a_declared_descriptor() {
    let fixture = Fixture::new();
    let source = "fn main(out: Console<Write>, targets: Signer):\n    out.print_int(7)\n    let mut short: [U8; 1] = [0]\n    out.print_int(targets.raw_public_key(short.slice_mut()))\n";
    let manifest = "[launch]\nversion = 1\n[flags]\nkey-fd = { type = \"fd\", secret = true }\n[secrets]\ntargets = { use = \"sign/witchy-2/targets\", from = { from = \"arg\", name = \"key-fd\" } }\n";
    runtime_program(&fixture, "signer", source, manifest);
    fs::write(fixture.0.join("seed"), [1; 32]).unwrap();
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    assert_eq!(shell("exec ./signer --key-fd 3 3<seed").stdout, b"7\n2\n");
    refused(&shell("exec ./signer --key-fd 4 3<seed 4<&-"), "not an open descriptor");
    refused(&shell("exec ./signer --key-fd 3 --secret-slot=targets:sign/witchy-2/targets:fd:3 3<seed"), "not a declared argument");
    refused(&shell("exec ./signer 3<seed"), "--key-fd is required");
    // The descriptor number is never echoed as a value; a short seed is refused.
    fs::write(fixture.0.join("short"), [1; 31]).unwrap();
    refused(&shell("exec ./signer --key-fd=3 3<short"), "could not be bound");
}

/// Each environment secret of a plan keeps its own source name: a later record must not
/// change what an earlier slot is compared by, so two distinct names are both bound.
#[cfg(witchy_native_aws_lc)]
#[test]
fn manifest_environment_secrets_keep_their_own_names() {
    let fixture = Fixture::new();
    let source = "fn main(out: Console<Write>, one: Secret<Seal>, two: Secret<Seal>):\n    out.print_int(7)\n";
    let manifest = "[launch]\nversion = 1\n[secrets]\none = { use = \"seal\", from = \"env:TOKEN_A\" }\ntwo = { use = \"seal\", from = \"env:TOKEN_B\" }\n";
    runtime_program(&fixture, "pair", source, manifest);
    let ran = Command::new(fixture.0.join("pair")).current_dir(&fixture.0).env("TOKEN_A", "a").env("TOKEN_B", "b").output().unwrap();
    assert!(ran.status.success() && ran.stdout == b"7\n", "{ran:?}");
    // One name for two slots is still refused before guest code runs.
    let manifest = "[launch]\nversion = 1\n[secrets]\none = { use = \"seal\", from = \"env:TOKEN_A\" }\ntwo = { use = \"seal\", from = \"env:TOKEN_A\" }\n";
    let built = build(&fixture, "same", source, manifest);
    if built.status.success() {
        let ran = Command::new(fixture.0.join("same")).current_dir(&fixture.0).env("TOKEN_A", "a").output().unwrap();
        assert!(!ran.status.success() && ran.stdout.is_empty(), "{ran:?}");
    }
}

/// A read file and an input are fixed objects opened before entry: beside a secret, each is
/// compared with the secrets' sources by device and inode, in either launch mode.
#[cfg(witchy_native_aws_lc)]
#[test]
fn manifest_secret_sources_are_no_file_or_input_grant() {
    let fixture = Fixture::new();
    let source = "fn main(out: Console<Write>, token: Secret<Reveal>, config: File<Read>, input: Console<Read>):\n    out.print_int(7)\n    out.print_int(token.raw_byte(0))\n    out.print_int(config.raw_read_byte())\n    out.print_int(input.next_byte())\n";
    let manifest = "[launch]\nversion = 1\n[flags]\nconfig = { type = \"path\" }\ntoken-fd = { type = \"fd\", secret = true }\n[secrets]\ntoken = { use = \"reveal-bytes\", from = { from = \"arg\", name = \"token-fd\" } }\n[files]\nconfig = { from = \"arg\", name = \"config\" }\n[input]\ninput = { stdin = true }\n";
    runtime_program(&fixture, "tool", source, manifest);
    fs::write(fixture.0.join("key"), b"K").unwrap();
    fs::write(fixture.0.join("config"), b"C").unwrap();
    fs::write(fixture.0.join("input"), b"I").unwrap();
    fs::hard_link(fixture.0.join("key"), fixture.0.join("key-link")).unwrap();
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    assert_eq!(shell("exec ./tool --config config --token-fd 3 3<key <input").stdout, b"7\n75\n67\n73\n");
    refused(&shell("exec ./tool --config key --token-fd 3 3<key <input"), "no secret's source");
    refused(&shell("exec ./tool --config key-link --token-fd 3 3<key <input"), "no secret's source");
    refused(&shell("exec ./tool --config config --token-fd 3 3<key <key-link"), "a secret's source");
    // The development launch applies the same rule.
    fixture.runtime_program("tool.wy", "dev", None);
    let flags = "--output --input-stdin --secret-slot=token:reveal-bytes:fd:3";
    assert_eq!(shell(&format!("exec ./dev {flags} --file=config 3<key <input")).stdout, b"7\n75\n67\n73\n");
    refused(&shell(&format!("exec ./dev {flags} --file=key-link 3<key <input")), "File<Read>");
    refused(&shell(&format!("exec ./dev {flags} --file=config 3<key <key")), "a secret's source");
}

/// The resident compiler builds a manifest-bound executable for a request naming the
/// compiler inputs' key and the manifest's digest; a request made for other inputs or another
/// manifest leaves the prior executable intact.
#[test]
fn manifest_compiler_session_binds_the_request_to_its_manifest() {
    let fixture = Fixture::new();
    let session = super::CompilerSession::start(&fixture.0, |_| {});
    // Left by an earlier compiler whose PID was reused.
    let stale = fixture.0.join(format!(".witchy-native-{}-0", session.id()));
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("program.o"), b"prior staging").unwrap();
    let request = |args: &[&str]| session.request(args);
    let manifest = "[launch]\nversion = 1\n";
    fs::write(fixture.0.join("main.wy"), "fn main(out: Console<Write>):\n    out.print_int(44)\n").unwrap();
    fs::write(fixture.0.join("main.grants.toml"), manifest).unwrap();
    let (status, key) = request(&["input-key", "main.wy"]);
    assert_eq!(status, 0, "{key:?}");
    let key = key[0].trim().to_string();
    let (status, built) = request(&["build-native", "main.wy", "app", "main.grants.toml", &key, &digest(manifest.as_bytes())]);
    assert_eq!(status, 0, "{built:?}");
    assert_eq!(run(&fixture, "app", &[]).stdout, b"44\n");
    assert_eq!(fs::read(stale.join("program.o")).unwrap(), b"prior staging");
    assert!(!fixture.0.join(format!(".witchy-native-{}-1", session.id())).exists());
    let published = fs::read(fixture.0.join("app")).unwrap();
    // Another manifest than the request's, then other inputs than the key's.
    let (status, _) = request(&["build-native", "main.wy", "app", "main.grants.toml", &key, &digest(b"[launch]\nversion = 1\n# other\n")]);
    assert_eq!(status, 1);
    fs::write(fixture.0.join("main.wy"), "fn main(out: Console<Write>):\n    out.print_int(45)\n").unwrap();
    let (status, refused) = request(&["build-native", "main.wy", "app", "main.grants.toml", &key, &digest(manifest.as_bytes())]);
    assert_eq!(status, 1);
    assert!(refused[1].contains("compiler inputs changed"), "{refused:?}");
    assert_eq!(fs::read(fixture.0.join("app")).unwrap(), published);
    // Refusals neither publish nor evict the preceding successful compilation.
    fs::write(fixture.0.join("main.wy"), "fn main(out: Console<Write>):\n    out.print_int(44)\n").unwrap();
    let (status, again) = request(&["build-native", "main.wy", "app", "main.grants.toml", &key, &digest(manifest.as_bytes())]);
    assert_eq!(status, 0, "{again:?}");
    assert!(again[0].contains("\"reused_functions\":1"), "{again:?}");
    assert_eq!(fs::read(fixture.0.join("app")).unwrap(), published);
    session.finish();
}

/// Review of 5ab1de72: a descriptor argument named a descriptor the launch had itself opened
/// (the read-only root, the startup directory), turning it into a writable grant. Only
/// descriptors open before the launch opened anything are inherited.
#[test]
fn manifest_descriptor_sources_are_only_inherited_ones() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("cfg")).unwrap();
    fs::create_dir_all(fixture.0.join("data")).unwrap();
    let root = fixture.0.canonicalize().unwrap();
    let mut source = String::from("fn main(cfg: Dir<Read>, out: Dir<Write>, console: Console<Write>):\n    console.print_int(7)\n");
    for byte in b"pwned" { source.push_str(&format!("    out.raw_path_byte(U8.truncate({byte}))\n")); }
    source.push_str("    console.print_int(out.raw_make_dir())\n");
    let manifest = format!("[launch]\nversion = 1\n[flags]\nout-fd = {{ type = \"fd\" }}\n[dirs]\ncfg = {{ root = \"{}\", rights = [\"Read\"] }}\nout = {{ root = {{ from = \"arg\", name = \"out-fd\" }}, rights = [\"Write\"] }}\n", root.join("cfg").display());
    runtime_program(&fixture, "alias", &source, &manifest);
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    for number in ["3", "4", "5"] {
        // Closed by the shell itself: on macOS a pipe another test thread is creating can be
        // inherited before it is marked close-on-exec.
        refused(&shell(&format!("exec 3>&- 4>&- 5>&-; exec ./alias --out-fd {number}")), "not an open descriptor");
    }
    assert!(!fixture.0.join("cfg/pwned").exists());
    // A descriptor the launcher passes still works.
    let ok = shell("exec ./alias --out-fd 3 3<data");
    assert_eq!(ok.stdout, b"7\n0\n", "{ok:?}");
    assert!(fixture.0.join("data/pwned").is_dir() && !fixture.0.join("cfg/pwned").exists());
}

/// Scan of 34f2764c: descriptor numbers were checked against an inherited set and read again
/// later, after the slot binder had closed one and startup could reuse it. Each source's
/// descriptor is now copied once before anything is opened, one number reaches one source, and
/// a number the launcher did not pass is refused before anything is bound.
#[cfg(witchy_native_aws_lc)]
#[test]
fn manifest_descriptor_numbers_are_copied_once_and_never_shared() {
    let fixture = Fixture::new();
    let source = "fn main(out: Console<Write>, targets: Signer, input: Console<Read>):\n    out.print_int(7)\n    let mut short: [U8; 1] = [0]\n    out.print_int(targets.raw_public_key(short.slice_mut()))\n    out.print_int(input.next_byte())\n";
    let manifest = "[launch]\nversion = 1\n[flags]\nkey-fd = { type = \"fd\", secret = true }\nin-fd = { type = \"fd\" }\n[secrets]\ntargets = { use = \"sign/witchy-2/targets\", from = { from = \"arg\", name = \"key-fd\" } }\n[input]\ninput = { from = \"arg\", name = \"in-fd\" }\n";
    runtime_program(&fixture, "tool", source, manifest);
    fs::write(fixture.0.join("seed"), [1; 32]).unwrap();
    fs::write(fixture.0.join("input"), b"I").unwrap();
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    assert_eq!(shell("exec ./tool --key-fd 3 --in-fd 4 3<seed 4<input").stdout, b"7\n2\n73\n");
    // One number, two sources.
    refused(&shell("exec ./tool --key-fd 3 --in-fd 3 3<seed"), "another source also names");
    // A number not passed (which the signer's closed copy could otherwise free for reuse).
    for number in ["4", "5", "6"] {
        refused(&shell(&format!("exec ./tool --key-fd 3 --in-fd {number} 3<seed {number}<&-")), "not an open descriptor");
    }
}

/// The granted directory contains a plain file and a hard link to a file outside it.
fn hard_link_fixture() -> Fixture {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("root")).unwrap();
    fs::write(fixture.0.join("outside"), b"Z").unwrap();
    fs::write(fixture.0.join("root/plain"), b"P").unwrap();
    fs::hard_link(fixture.0.join("outside"), fixture.0.join("root/linked")).unwrap();
    fixture
}

#[test]
fn native_directory_operations_refuse_files_with_more_than_one_link() {
    let fixture = hard_link_fixture();
    let path = |source: &mut String, path: &str| for byte in path.bytes() { source.push_str(&format!("    dir.raw_path_byte(U8.truncate({byte}))\n")); };
    let mut source = String::from("fn reads(dir: &Dir<Read>, out: &Console<Write>):\n");
    for (index, name) in ["plain", "linked"].iter().enumerate() {
        path(&mut source, name);
        source.push_str(&format!("    let read{index} = dir.raw_open_file()\n    out.print_int(read{index}.raw_status())\n    let closed{index} = read{index}.raw_close()\n"));
    }
    source.push_str("fn writes(dir: &Dir<Write>, out: &Console<Write>):\n");
    for (index, opener) in ["raw_open_file", "raw_open_append"].iter().enumerate() {
        path(&mut source, "linked");
        source.push_str(&format!("    let write{index} = dir.{opener}()\n    let wrote{index} = write{index}.raw_write_byte(U8.truncate(66))\n    out.print_int(write{index}.raw_close())\n"));
    }
    path(&mut source, "linked");
    source.push_str("    dir.raw_rename_from()\n");
    path(&mut source, "moved");
    source.push_str("    out.print_int(dir.raw_rename())\n");
    path(&mut source, "plain");
    source.push_str("    dir.raw_rename_from()\n");
    path(&mut source, "linked");
    source.push_str("    out.print_int(dir.raw_rename())\n");
    source.push_str("fn main(dir: Dir, out: Console<Write>):\n    out.print_int(7)\n    reads(&dir, &out)\n    writes(&dir, &out)\n");
    fs::write(fixture.0.join("dir.wy"), &source).unwrap();
    fixture.runtime_program("dir.wy", "dir", None);
    // Status 2 is InvalidPath: read plain 0, then linked refused for read, replace, append,
    // as a rename source and as a rename target.
    let expected = b"7\n0\n2\n2\n2\n2\n2\n";
    let dev = Command::new(fixture.0.join("dir")).current_dir(&fixture.0).args(["--output", "--dir=root", "--dir-rights=read,write"]).output().unwrap();
    assert_eq!(dev.stdout, expected, "{dev:?}");
    assert_eq!(fs::read(fixture.0.join("outside")).unwrap(), b"Z");
    let manifest = "[launch]\nversion = 1\n[dirs]\ndir = { root = { from = \"cwd\", path = \"root\" }, rights = [\"Read\", \"Write\"] }\n";
    runtime_program(&fixture, "dir-manifest", &source, manifest);
    assert_eq!(run(&fixture, "dir-manifest", &[]).stdout, expected);
    assert_eq!(fs::read(fixture.0.join("outside")).unwrap(), b"Z");
    assert!(fixture.0.join("root/linked").exists() && !fixture.0.join("root/moved").exists());
}

#[test]
fn native_file_grants_refuse_files_with_more_than_one_link() {
    let fixture = hard_link_fixture();
    let file = "fn main(config: File<Read>, out: Console<Write>):\n    out.print_int(7)\n    out.print_int(config.raw_read_byte())\n";
    fs::write(fixture.0.join("file.wy"), file).unwrap();
    fixture.runtime_program("file.wy", "file", None);
    assert_eq!(Command::new(fixture.0.join("file")).current_dir(&fixture.0).args(["--output", "--file=root/plain"]).output().unwrap().stdout, b"7\n80\n");
    refused(&Command::new(fixture.0.join("file")).current_dir(&fixture.0).args(["--output", "--file=root/linked"]).output().unwrap(), "one link");
    runtime_program(&fixture, "file-manifest", file, "[launch]\nversion = 1\n[files]\nconfig = { from = \"cwd\", path = \"root/linked\" }\n");
    refused(&run(&fixture, "file-manifest", &[]), "one link");
}

#[test]
fn native_console_input_refuses_files_with_more_than_one_link() {
    let fixture = hard_link_fixture();
    let input = "fn main(input: Console<Read>, out: Console<Write>):\n    out.print_int(7)\n    out.print_int(input.next_byte())\n";
    fs::write(fixture.0.join("input.wy"), input).unwrap();
    fixture.runtime_program("input.wy", "input", None);
    refused(&Command::new(fixture.0.join("input")).current_dir(&fixture.0).args(["--output", "--input=root/linked"]).output().unwrap(), "--input");
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    refused(&shell("exec ./input --output --input-stdin <root/linked"), "more than one link");
    assert_eq!(shell("exec ./input --output --input-stdin <root/plain").stdout, b"7\n80\n");
}

/// A program over the raw Exec operations (no library import, so no proof checker): each step
/// runs a name and prints the output and exit code, or 1000 plus the error code (2 invalid, 3 too
/// large, 4 not found, 6 timed out, 128 and a signal for stopped). `shared` is a `raw_share` value.
struct Step<'a> { name: &'a str, args: &'a [&'a str], env: &'a [(&'a str, &'a str)], share: &'a [u64], pass: Option<u32>, deadline_ms: Option<u32> }
fn step<'a>(name: &'a str, args: &'a [&'a str]) -> Step<'a> { Step { name, args, env: &[], share: &[], pass: None, deadline_ms: None } }
fn line(source: &mut String, text: String) { source.push_str(&format!("    {text}\n")); }
fn bytes(source: &mut String, index: usize, operation: &str, text: &str) {
    for byte in text.bytes() { line(source, format!("command{index}.{operation}(U8.truncate({byte}))")); }
}
fn exec_program(steps: &[Step]) -> String {
    let mut source = String::from("fn main(out: Console<Write>, exec: Exec):\n    out.print_int(7)\n");
    for (index, step) in steps.iter().enumerate() {
        let run = format!("run{index}");
        line(&mut source, format!("let command{index} = exec.raw_command()"));
        bytes(&mut source, index, "raw_name_byte", step.name);
        for arg in step.args { bytes(&mut source, index, "raw_arg_byte", arg); line(&mut source, format!("command{index}.raw_arg_end()")); }
        for (name, value) in step.env { bytes(&mut source, index, "raw_env_name_byte", name); bytes(&mut source, index, "raw_env_value_byte", value); line(&mut source, format!("command{index}.raw_env_end()")); }
        for share in step.share { line(&mut source, format!("command{index}.raw_share({share})")); }
        if let Some(ms) = step.deadline_ms { line(&mut source, format!("command{index}.raw_deadline_ms({ms})")); }
        if let Some(fd) = step.pass { line(&mut source, format!("command{index}.raw_pass({fd})")); }
        line(&mut source, format!("let {run} = command{index}.raw_run()\n    if {run}.raw_status() == 0:\n        let mut byte{index} = {run}.raw_out_byte()\n        while byte{index} < 256:\n            out.print_byte(U8.truncate(byte{index}))\n            byte{index} = {run}.raw_out_byte()\n        out.print_int({run}.raw_code())\n    else:\n        out.print_int(1000 + {run}.raw_status())"));
    }
    source
}

/// The Exec library natively, from launch plans: the same programs and output as the Wasm fixtures.
#[test]
fn native_exec_library_matches_the_wasm_fixtures() {
    let fixture = Fixture::new();
    let fixtures = Path::new("tests/fixtures/host");
    // The library's text and Vec code is proved: this needs the proof checker, as
    // wasm_cli.rs's proof tests do.
    let Some(binding) = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING") else {
        eprintln!("skipped: WITCHY_WASM_TEST_READY_BINDING is not set, and the library's Vec code is proved");
        return;
    };
    let root = fixture.0.canonicalize().unwrap();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::create_dir_all(root.join("data/sub")).unwrap();
    fs::write(root.join("data/marker"), "top\n").unwrap();
    fs::write(root.join("data/sub/marker"), "below\n").unwrap();
    for (from, name) in [("exec-bin", "greet"), ("exec-command-bin", "answer"), ("exec-command-bin", "nap"), ("exec-command-bin", "where"), ("exec-command-bin", "showenv")] {
        write_exec_fixture(&bin.join(name), &fs::read_to_string(fixtures.join(from).join(name)).unwrap());
    }
    fs::write(bin.join("notes"), "not a program\n").unwrap();
    for (name, extra) in [("exec", ""), ("exec-command", ""), ("exec-command-env", ""),
        ("exec-command-cwd", "[dirs]\ndata = { root = { from = \"cwd\", path = \"data\" }, rights = [\"Read\"] }\n")] {
        let manifest = format!("[launch]\nversion = 1\n[exec]\nexec = {{ dir = \"{}\" }}\n{extra}", bin.display());
        fs::write(root.join(format!("{name}.wy")), fs::read_to_string(fixtures.join(format!("{name}.wy"))).unwrap()).unwrap();
        fs::write(root.join(format!("{name}.grants.toml")), manifest).unwrap();
        let mut command = Command::new(super::compiler_path());
        command.args(["build", &format!("{name}.wy"), "-o", name, "--target=macos-arm64", &format!("--manifest={name}.grants.toml")])
            .current_dir(&root).env("WITCHY_WASM_READY_BINDING", &binding);
        if let Some(lean) = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT") { command.env("WITCHY_WASM_LEAN_ROOT", lean); }
        let turn = super::share_library_proofs(&mut command);
        let built = command.output().unwrap();
        drop(turn);
        assert!(built.status.success(), "{built:?}");
        let ran = Command::new(root.join(name)).current_dir(&root).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        assert_eq!(String::from_utf8_lossy(&ran.stdout), fs::read_to_string(fixtures.join(format!("{name}.expected"))).unwrap(), "{name}: {ran:?}");
    }
}

fn write_exec_fixture(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A plain name is a program beside the executable (`true`), reached through a link to it as well,
/// or in the plan's directory; a name with a `/` is a path from the current directory.
#[test]
fn native_exec_finds_programs_by_name_and_by_path() {
    let fixture = Fixture::new();
    let root = fixture.0.canonicalize().unwrap();
    for dir in ["installed", "elsewhere", "links"] { fs::create_dir(root.join(dir)).unwrap(); }
    write_exec_fixture(&root.join("installed/tool"), "#!/bin/sh\necho \"installed $#\"\n");
    write_exec_fixture(&root.join("elsewhere/tool"), "#!/bin/sh\necho \"elsewhere $#\"\n");
    fs::write(root.join("installed/notes"), "not a program\n").unwrap();
    let source = exec_program(&[step("tool", &["a b; c", ""]), step("./elsewhere/tool", &[]), step("/usr/bin/true", &[]), step("notes", &[]), step("absent", &[]), step("", &[])]);
    let expected = "7\ninstalled 2\n0\nelsewhere 0\n0\n0\n1004\n1004\n1002\n";
    runtime_program(&fixture, "beside", &source, "[launch]\nversion = 1\nsandbox = false\n[exec]\nexec = true\n");
    fs::rename(root.join("beside"), root.join("installed/beside")).unwrap();
    symlink("../installed/beside", root.join("links/beside")).unwrap();
    for path in ["installed/beside", "links/beside"] {
        let ran = Command::new(root.join(path)).current_dir(&root).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), expected, "{path}: {ran:?}");
    }
    let plan = fixture.run(&["native-plan", "beside.wy", "beside.grants.toml"]);
    assert!(String::from_utf8_lossy(&plan.stdout).contains("can run any program as the launching user"), "{plan:?}");
    runtime_program(&fixture, "named", &source, "[launch]\nversion = 1\nsandbox = false\n[exec]\nexec = { dir = { from = \"cwd\", path = \"installed\" } }\n");
    let ran = Command::new(root.join("named")).current_dir(&root).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), expected, "{ran:?}");
    fixture.runtime_program("beside.wy", "dev", None);
    let dev = Command::new(root.join("dev")).current_dir(&root).args(["--output", &format!("--exec={}/installed", root.display())]).output().unwrap();
    // With no manifest it is confined: no program outside the grant's directory and the system's.
    assert_eq!(String::from_utf8_lossy(&dev.stdout), "7\ninstalled 2\n0\n1004\n0\n1004\n1004\n1002\n", "{dev:?}");
    refused(&Command::new(root.join("dev")).arg("--output").output().unwrap(), "Exec requires");
}

/// A program granted Exec is confined, and so is what it starts: to its own grants, the grant's
/// directory and the system's programs. `sandbox = false` is how a manifest asks for neither.
#[test]
fn native_exec_confines_the_programs_it_starts() {
    let fixture = Fixture::new();
    let root = fixture.0.canonicalize().unwrap();
    for dir in ["bin", "granted"] { fs::create_dir(root.join(dir)).unwrap(); }
    fs::write(root.join("private.txt"), "private\n").unwrap();
    fs::write(root.join("granted/open.txt"), "granted\n").unwrap();
    write_exec_fixture(&root.join("bin/probe"), &format!(
        "#!/bin/sh\n/bin/cat '{0}/granted/open.txt'\n/bin/cat '{0}/private.txt' 2>/dev/null || echo unread\n(echo x >'{0}/made.txt') 2>/dev/null || echo unwritten\n(echo x >'{0}/granted/made.txt') 2>/dev/null || echo unwritten\n", root.display()));
    let source = exec_program(&[step("probe", &[])]).replacen("exec: Exec", "exec: Exec, data: Dir<Read>", 1);
    let grants = "[exec]\nexec = { dir = { from = \"cwd\", path = \"bin\" } }\n[dirs]\ndata = { root = { from = \"cwd\", path = \"granted\" }, rights = [\"Read\"] }\n";
    for (name, entry, expected) in [
        ("confined", "", "7\ngranted\nunread\nunwritten\nunwritten\n0\n"),
        ("stated", "sandbox = true\n", "7\ngranted\nunread\nunwritten\nunwritten\n0\n"),
        ("open", "sandbox = false\n", "7\ngranted\nprivate\n0\n"),
    ] {
        runtime_program(&fixture, name, &source, &format!("[launch]\nversion = 1\n{entry}{grants}"));
        let ran = Command::new(root.join(name)).current_dir(&root).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), expected, "{name}: {ran:?}");
        assert_eq!(root.join("made.txt").exists(), name == "open", "{name}");
    }
    let plan = fixture.run(&["native-plan", "open.wy", "open.grants.toml"]);
    assert!(String::from_utf8_lossy(&plan.stdout).contains("NO OS SANDBOX"), "{plan:?}");
}

/// A child has no variable, descriptor or input but what it is given, and one past its deadline is
/// stopped with everything in its process group.
#[test]
fn native_exec_gives_a_program_only_what_the_command_says() {
    let fixture = Fixture::new();
    let root = fixture.0.canonicalize().unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    write_exec_fixture(&root.join("bin/probe"), "#!/bin/sh\necho \"given=${GIVEN-unset} secret=${SECRET-unset}\"\nfor fd in 3 4 5 6 7 8 9; do if [ -e /dev/fd/$fd ]; then echo \"open $fd\"; fi; done\nread line && echo \"read $line\"\nexit 3\n");
    write_exec_fixture(&root.join("bin/slow"), "#!/bin/sh\n/bin/sleep 10 &\nexec /bin/sleep 10\n");
    let source = exec_program(&[
        step("probe", &[]),
        Step { env: &[("GIVEN", "1")], share: &[3], ..step("probe", &[]) },
        Step { env: &[("SECRET", "replaced")], share: &[3], ..step("probe", &[]) },
        Step { share: &[1, 2], ..step("probe", &[]) },
        Step { pass: Some(4), ..step("probe", &[]) },
        Step { pass: Some(9), ..step("probe", &[]) },
        Step { deadline_ms: Some(900), ..step("slow", &[]) },
    ]);
    runtime_program(&fixture, "run", &source, "[launch]\nversion = 1\n[exec]\nexec = { dir = { from = \"cwd\", path = \"bin\" } }\n");
    let started = std::time::Instant::now();
    let ran = Command::new("/bin/sh").current_dir(&root).env("SECRET", "s3cret")
        .args(["-c", "echo typed | ./run 3<run.wy 4<run.wy"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "7\ngiven=unset secret=unset\n3\ngiven=1 secret=s3cret\n3\ngiven=unset secret=replaced\n3\ngiven=unset secret=unset\nread typed\n3\ngiven=unset secret=unset\nopen 4\n3\n1002\n1006\n", "{ran:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4), "{:?}", started.elapsed());
}

/// A signal to stop ends the program running and then this one, as 128 and the signal; one that
/// asked to catch it hears of it from the run and goes on.
#[test]
fn native_exec_stops_the_program_it_runs_when_asked_to_stop() {
    let fixture = Fixture::new();
    let root = fixture.0.canonicalize().unwrap();
    write_exec_fixture(&root.join("wait"), "#!/bin/sh\necho $$ >started.tmp\nmv started.tmp started\nexec /bin/sleep 20\n");
    let plain = exec_program(&[step("wait", &[]), step("/bin/echo", &["after"])]);
    let catching = plain.replacen("    out.print_int(7)\n", "    out.print_int(7)\n    exec.raw_share(4)\n", 1);
    for (name, source, output, code) in [("plain", plain.as_str(), "7\n", 143), ("catching", &catching, "7\n1143\nafter\n0\n", 0)] {
        // The program it runs writes in a directory no grant names.
        runtime_program(&fixture, name, source, "[launch]\nversion = 1\nsandbox = false\n[exec]\nexec = true\n");
        let _ = fs::remove_file(root.join("started"));
        let running = Command::new(root.join(name)).current_dir(&root).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !root.join("started").exists() { assert!(std::time::Instant::now() < until); std::thread::sleep(std::time::Duration::from_millis(5)); }
        let child = fs::read_to_string(root.join("started")).unwrap();
        assert!(Command::new("/bin/kill").args(["-TERM", &running.id().to_string()]).status().unwrap().success());
        let ended = running.wait_with_output().unwrap();
        assert_eq!((String::from_utf8_lossy(&ended.stdout).as_ref(), ended.status.code()), (output, Some(code)), "{name}: {ended:?}");
        assert!(!Command::new("/bin/kill").args(["-0", child.trim()]).output().unwrap().status.success(), "{name}: the child is still running");
    }
}

/// A written file in a launch plan: its directory is resolved as a directory source is (links,
/// `within`, device), the file is made or replaced whole when closed, or with `mode = "create"`
/// made only if absent; a file with a second name is not replaced.
#[test]
fn manifest_written_file_is_made_in_its_resolved_directory() {
    let fixture = Fixture::new();
    for dir in ["allowed/out", "outside"] { fs::create_dir_all(fixture.0.join(dir)).unwrap(); }
    fs::write(fixture.0.join("outside/target"), b"Z").unwrap();
    symlink("../outside", fixture.0.join("allowed/escape")).unwrap();
    let source = "fn main(result: File<Write>, out: Console<Write>):\n    out.print_int(7)\n    let wrote = result.raw_write_byte(U8.truncate(65))\n    out.print_int(result.raw_close())\n";
    let manifest = |mode: &str| format!("[launch]\nversion = 1\n[flags]\nresult = {{ type = \"path\" }}\n[files]\nresult = {{ path = {{ from = \"arg\", name = \"result\" }}, mode = \"{mode}\", within = {{ from = \"cwd\", path = \"allowed\" }} }}\n");
    assert!(build(&fixture, "replace", source, &manifest("replace")).status.success());
    assert!(build(&fixture, "create", source, &manifest("create")).status.success());
    assert_eq!(run(&fixture, "replace", &["--result", "allowed/out/a"]).stdout, b"7\n0\n");
    assert_eq!(fs::read(fixture.0.join("allowed/out/a")).unwrap(), b"A");
    assert_eq!(run(&fixture, "replace", &["--result", "allowed/out/a"]).stdout, b"7\n0\n");
    // Made only if absent: status 6 (exists), the file unchanged.
    fs::write(fixture.0.join("allowed/out/a"), b"kept").unwrap();
    assert_eq!(run(&fixture, "create", &["--result", "allowed/out/a"]).stdout, b"7\n6\n");
    assert_eq!(fs::read(fixture.0.join("allowed/out/a")).unwrap(), b"kept");
    assert_eq!(run(&fixture, "create", &["--result", "allowed/out/new"]).stdout, b"7\n0\n");
    refused(&run(&fixture, "replace", &["--result", "outside/target"]), "outside the directory");
    refused(&run(&fixture, "replace", &["--result", "allowed/escape/target"]), "symbolic link");
    refused(&run(&fixture, "replace", &["--result", "allowed/../outside/target"]), "`..`");
    refused(&run(&fixture, "replace", &["--result", "allowed/out/"]), "names no file");
    fs::hard_link(fixture.0.join("outside/target"), fixture.0.join("allowed/out/linked")).unwrap();
    assert_eq!(run(&fixture, "replace", &["--result", "allowed/out/linked"]).stdout, b"7\n2\n");
    assert_eq!(fs::read(fixture.0.join("outside/target")).unwrap(), b"Z");
    let plan = fixture.run(&["native-plan", "create.wy", "create.grants.toml"]);
    assert!(String::from_utf8_lossy(&plan.stdout).contains("made only if absent"), "{plan:?}");
}

/// An optional argument stands for its declared default when absent, and a
/// native launch has no limits: `[limits]` is refused.
#[test]
fn manifest_optional_arguments_and_no_limits() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("default")).unwrap();
    fs::create_dir_all(fixture.0.join("given")).unwrap();
    fs::write(fixture.0.join("default/a.txt"), b"D").unwrap();
    fs::write(fixture.0.join("given/a.txt"), b"G").unwrap();
    let manifest = "[launch]\nversion = 1\n[flags]\nproject = { type = \"path\", required = false, default = { from = \"cwd\", path = \"default\" } }\n[dirs]\nproject = { root = { from = \"arg\", name = \"project\" }, rights = [\"Read\"] }\n";
    runtime_program(&fixture, "tool", &reader("Dir<Read>"), manifest);
    assert_eq!(run(&fixture, "tool", &[]).stdout, b"7\n0\n68\n");
    assert_eq!(run(&fixture, "tool", &["--project", "given"]).stdout, b"7\n0\n71\n");
    let plan = String::from_utf8(fixture.run(&["native-plan", "tool.wy", "tool.grants.toml"]).stdout).unwrap();
    assert!(plan.contains("or when absent default under the startup directory"), "{plan}");
    let limited = build(&fixture, "limited", &reader("Dir<Read>"), &format!("{manifest}[limits]\noutput-bytes = 4\n"));
    assert!(!limited.status.success(), "{limited:?}");
    assert!(String::from_utf8_lossy(&limited.stderr).contains("native launches have no limits"), "{limited:?}");
    refused(&run(&fixture, "tool", &["--output-bytes=1000"]), "not a declared argument");
}

/// A secret beside a read-only directory: every file the directory opens is compared with the
/// secrets' objects on the opened descriptor, and one stops the run. A launcher that passes a
/// key on a pipe names the key file's identity (`--secret-object`, a plan's `object`), which no
/// grant may then reach. A writable directory beside a secret stays refused.
#[cfg(witchy_native_aws_lc)]
#[test]
fn secrets_beside_directories_and_declared_secret_objects() {
    use std::os::unix::fs::MetadataExt;
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("data")).unwrap();
    fs::write(fixture.0.join("data/key"), b"K").unwrap();
    fs::write(fixture.0.join("data/plain"), b"P").unwrap();
    let mut source = String::from("fn main(out: Console<Write>, token: Secret<Reveal>, data: Dir<Read>):\n    out.print_int(7)\n");
    let open = |source: &mut String, name: &str, index: usize| {
        for byte in name.bytes() { source.push_str(&format!("    data.raw_path_byte(U8.truncate({byte}))\n")); }
        source.push_str(&format!("    let file{index} = data.raw_open_file()\n    out.print_int(file{index}.raw_status())\n    let closed{index} = file{index}.raw_close()\n"));
    };
    open(&mut source, "plain", 0);
    open(&mut source, "key", 1);
    fs::write(fixture.0.join("dir.wy"), &source).unwrap();
    fixture.runtime_program("dir.wy", "dir", None);
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).output().unwrap();
    // The denial calls _exit, so stream the lines that show how far the program got.
    let flags = "--output --stream-output --secret-slot=token:reveal-bytes:fd:3 --dir=data";
    // The plain file opens; the key's own file, by any name, ends the run.
    let stopped = shell(&format!("exec ./dir {flags} 3<data/key"));
    assert!(!stopped.status.success() && stopped.stdout.starts_with(b"7\n0\n") && !stopped.stdout.ends_with(b"0\n0\n"), "{stopped:?}");
    fs::write(fixture.0.join("other"), b"O").unwrap();
    assert_eq!(shell(&format!("exec ./dir {flags} 3<other")).stdout, b"7\n0\n0\n");
    // A key passed on a pipe: the runtime sees only the pipe, unless the launcher names the file.
    let identity = fs::metadata(fixture.0.join("data/key")).unwrap();
    let object = format!("{}:{}", identity.dev(), identity.ino());
    assert_eq!(shell(&format!("cat data/key | (exec ./dir {flags} 3<&0 </dev/null)")).stdout, b"7\n0\n0\n");
    let named = shell(&format!("cat data/key | (exec ./dir {flags} --secret-object={object} 3<&0 </dev/null)"));
    assert!(!named.status.success() && !named.stdout.ends_with(b"0\n0\n"), "{named:?}");
    // The same in a launch plan, with the object as a declared argument.
    let manifest = "[launch]\nversion = 1\n[flags]\ntoken-fd = { type = \"fd\", secret = true }\nkey-object = { type = \"object\" }\n[secrets]\ntoken = { use = \"reveal-bytes\", from = { from = \"arg\", name = \"token-fd\" }, object = { from = \"arg\", name = \"key-object\" } }\n[dirs]\ndata = { root = { from = \"cwd\", path = \"data\" }, rights = [\"Read\"] }\n";
    assert!(build(&fixture, "planned", &source, manifest).status.success());
    let ok = shell("exec ./planned --token-fd 3 --key-object 1:1 3<other");
    assert_eq!(ok.stdout, b"7\n0\n0\n", "{ok:?}");
    let planned = shell(&format!("cat data/key | (exec ./planned --token-fd 3 --key-object {object} 3<&0 </dev/null)"));
    assert!(!planned.status.success() && !planned.stdout.ends_with(b"0\n0\n"), "{planned:?}");
    refused(&shell("exec ./planned --token-fd 3 --key-object 1 3<other"), "DEVICE:INODE");
    // Writable directories beside a secret: allowed at build and at launch (round 3, item 3).
    let writable = manifest.replace("rights = [\"Read\"]", "rights = [\"Write\"]");
    let write_source = "fn main(out: Console<Write>, token: Secret<Reveal>, data: Dir<Write>):\n    out.print_int(7)\n";
    assert!(build(&fixture, "writable", write_source, &writable).status.success());
}

/// Round 3, item 3, and the scan of its first commit: secrets beside writable directories.
/// A writable root that holds a secret's object at any depth (so also any directory on the way
/// to it) is refused at launch, by an identity walk on opened descriptors. One moved in after
/// launch, by another process, is still neither read, written, moved nor dropped: every open to
/// read or to append compares the opened descriptor first (a match stops the run), and a rename
/// (either side, of a file or of a directory holding one, in every mode), remove or replace
/// whose tree holds a secret's object is refused. Creates write new files.
#[cfg(witchy_native_aws_lc)]
#[test]
fn secrets_beside_writable_directories_by_descriptor() {
    use std::io::{Read, Write};
    use std::os::unix::fs::MetadataExt;
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("data/sub")).unwrap();
    fs::create_dir_all(fixture.0.join("keys")).unwrap();
    fs::write(fixture.0.join("keys/key"), b"K").unwrap();
    fs::write(fixture.0.join("data/decoy"), b"D").unwrap();
    let path = |source: &mut String, dir: &str, name: &str, indent: &str| {
        for byte in name.bytes() { source.push_str(&format!("{indent}{dir}.raw_path_byte(U8.truncate({byte}))\n")); }
    };
    let mut source = String::from("fn main(out: Console<Write>, input: Console<Read>, token: Secret<Reveal>, view: Dir<Read>, data: Dir<Write>):\n    out.print_int(7)\n");
    // A create-only create: a new file.
    path(&mut source, "data", "fresh", "    ");
    source.push_str("    let fresh = data.raw_open_new()\n    let a = fresh.raw_write_byte(U8.truncate(65))\n    out.print_int(fresh.raw_close())\n");
    // Wait for the key to be moved in, to data/sub/key.
    source.push_str("    out.print_int(input.next_byte())\n");
    // Rename the directory holding it, rename it, remove it, replace it: refused (2).
    for (from, to) in [("sub", "elsewhere"), ("sub/key", "moved"), ("decoy", "sub/key")] {
        path(&mut source, "data", from, "    ");
        source.push_str("    data.raw_rename_from()\n");
        path(&mut source, "data", to, "    ");
        source.push_str("    out.print_int(data.raw_rename())\n");
    }
    path(&mut source, "data", "sub/key", "    ");
    source.push_str("    out.print_int(data.raw_remove())\n");
    path(&mut source, "data", "sub/key", "    ");
    source.push_str("    let replaced = data.raw_open_file()\n    let b = replaced.raw_write_byte(U8.truncate(66))\n    out.print_int(replaced.raw_close())\n");
    // Append to it: the opened descriptor is the key's; the run stops before a byte.
    path(&mut source, "data", "sub/key", "    ");
    source.push_str("    let appended = data.raw_open_append()\n    let c = appended.raw_write_byte(U8.truncate(67))\n    out.print_int(appended.raw_close())\n");
    fs::write(fixture.0.join("ops.wy"), &source).unwrap();
    fixture.runtime_program("ops.wy", "ops", None);
    let shell = |script: &str| Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", script]).stdin(std::process::Stdio::null()).output().unwrap();
    let flags = "--output --stream-output --input-stdin --secret-slot=token:reveal-bytes:fd:3 --dir=data --write-dir=data";
    // A writable root holding the key, directly or below a directory: refused at launch.
    fs::rename(fixture.0.join("keys/key"), fixture.0.join("data/key")).unwrap();
    refused(&shell(&format!("exec ./ops {flags} 3<data/key")), "holds a secret's object");
    fs::rename(fixture.0.join("data/key"), fixture.0.join("data/sub/key")).unwrap();
    refused(&shell(&format!("exec ./ops {flags} 3<data/sub/key")), "holds a secret's object");
    fs::rename(fixture.0.join("data/sub/key"), fixture.0.join("keys/key")).unwrap();
    // The key outside at launch, moved in by another process while the run waits.
    let mut run = Command::new("/bin/sh").current_dir(&fixture.0).args(["-c", &format!("exec ./ops {flags} 3<keys/key")])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut first = [0u8; 4];
    run.stdout.as_mut().unwrap().read_exact(&mut first).unwrap();
    assert_eq!(&first, b"7\n0\n");
    fs::rename(fixture.0.join("keys/key"), fixture.0.join("data/sub/key")).unwrap();
    run.stdin.take().unwrap().write_all(b"x").unwrap();
    let ops = run.wait_with_output().unwrap();
    assert!(!ops.status.success(), "{ops:?}");
    assert_eq!(String::from_utf8_lossy(&ops.stdout), "120\n2\n2\n2\n2\n2\n", "{ops:?}");
    assert_eq!(fs::read(fixture.0.join("data/sub/key")).unwrap(), b"K");
    assert_eq!(fs::read(fixture.0.join("data/fresh")).unwrap(), b"A");
    assert_eq!(fs::read(fixture.0.join("data/decoy")).unwrap(), b"D");
    fs::rename(fixture.0.join("data/sub/key"), fixture.0.join("keys/key")).unwrap();

    // A racing process moves the key in and out under the decoy's name while the guest appends
    // to and reads that name: whatever each open reached, the key's inode is neither read nor
    // written (a launch that found it in the root is refused).
    let mut race = String::from("fn main(out: Console<Write>, token: Secret<Reveal>, view: Dir<Read>, data: Dir<Write>):\n    let mut i: U64 = 0\n    while i < 200:\n");
    path(&mut race, "data", "decoy", "        ");
    race.push_str("        let appended = data.raw_open_append()\n        let w = appended.raw_write_byte(U8.truncate(66))\n        let closed = appended.raw_close()\n");
    path(&mut race, "view", "decoy", "        ");
    race.push_str("        let read = view.raw_open_file()\n        if read.raw_status() == 0:\n            out.print_int(read.raw_read_byte())\n        let shut = read.raw_close()\n        i = i + 1\n");
    fs::write(fixture.0.join("race.wy"), &race).unwrap();
    fixture.runtime_program("race.wy", "race", None);
    let mut key = fs::File::open(fixture.0.join("keys/key")).unwrap();
    let identity = key.metadata().unwrap();
    let root = fixture.0.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let swapping = {
        let (stop, root) = (stop.clone(), root.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = fs::rename(root.join("data/decoy"), root.join("keys/decoy"));
                let _ = fs::rename(root.join("keys/key"), root.join("data/decoy"));
                let _ = fs::rename(root.join("data/decoy"), root.join("keys/key"));
                let _ = fs::rename(root.join("keys/decoy"), root.join("data/decoy"));
            }
        })
    };
    let race_flags = "--output --secret-slot=token:reveal-bytes:fd:3 --dir=data --write-dir=data";
    // The key's file by its identity (volfs), whatever its name is now.
    let invocation = format!("exec ./race {race_flags} 3</.vol/{}/{}", identity.dev(), identity.ino());
    let results = std::thread::scope(|scope| {
        let start = || (0..5).map(|_| shell(&invocation)).collect::<Vec<_>>();
        let batches: Vec<_> = (0..4).map(|_| scope.spawn(start)).collect();
        batches.into_iter().map(|batch| batch.join()).collect::<Vec<_>>()
    });
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    swapping.join().unwrap();
    let mut stopped = 0;
    for ran in results.into_iter().flat_map(|batch| batch.unwrap()) {
        assert!(!String::from_utf8_lossy(&ran.stdout).lines().any(|line| line == "75"), "the key's byte was read: {ran:?}");
        stopped += usize::from(!ran.status.success());
    }
    let mut bytes = Vec::new();
    use std::io::Seek;
    key.seek(std::io::SeekFrom::Start(0)).unwrap();
    key.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"K", "the key's inode was written");
    assert!(stopped > 0, "no run reached the key's inode through a moved name: the race did not run");
}

/// Scan of Grimoire's placement commit: a launcher that checked a root binds it. `identity =
/// { from = "arg", name = ID }` on a directory or read file: the runtime opens the root as the
/// plan says and refuses unless the opened object is the DEVICE:INODE given, so a name swapped
/// after the launcher's check cannot substitute another directory.
#[test]
fn manifest_identity_binds_a_checked_root() {
    use std::os::unix::fs::MetadataExt;
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("data")).unwrap();
    fs::create_dir_all(fixture.0.join("other")).unwrap();
    fs::write(fixture.0.join("data/a.txt"), b"D").unwrap();
    let manifest = "[launch]\nversion = 1\n[flags]\ndata-id = { type = \"object\" }\n[dirs]\nproject = { root = { from = \"cwd\", path = \"data\" }, rights = [\"Read\"], identity = { from = \"arg\", name = \"data-id\" } }\n";
    assert!(build(&fixture, "bound", &reader("Dir<Read>"), manifest).status.success());
    let checked = fs::metadata(fixture.0.join("data")).unwrap();
    let id = format!("{}:{}", checked.dev(), checked.ino());
    assert_eq!(run(&fixture, "bound", &["--data-id", &id]).stdout, b"7\n0\n68\n");
    // Swapped after the check: the name now reaches another directory.
    fs::rename(fixture.0.join("data"), fixture.0.join("checked")).unwrap();
    fs::rename(fixture.0.join("other"), fixture.0.join("data")).unwrap();
    refused(&run(&fixture, "bound", &["--data-id", &id]), "not the one named DEVICE:INODE");
    refused(&run(&fixture, "bound", &[]), "data-id");
}


/// Whether macOS confines the running process `pid`.
fn confined(pid: u32) -> bool {
    unsafe extern "C" {
        fn sandbox_check(pid: i32, operation: *const std::ffi::c_char, kind: i32, ...) -> i32;
    }
    // SAFETY: with no operation the call takes the process and a zero filter kind.
    match unsafe { sandbox_check(pid as i32, std::ptr::null(), 0) } {
        0 => false,
        1 => true,
        other => panic!("sandbox_check gave {other}"),
    }
}

#[test]
fn a_program_without_c_code_installs_seatbelt_only_when_its_manifest_asks() {
    use std::io::{Read, Write};
    let fixture = Fixture::new();
    // The program answers one byte, so it is past its launch, then waits for the end of input.
    let source = "fn main(input: Console<Read>, problem: Stderr):\n    problem.print_int(input.next_byte())\n    problem.print_int(input.next_byte())\n";
    for (name, entry, expected) in [
        ("unstated", "", false),
        ("off", "seatbelt = false\n", false),
        ("on", "seatbelt = true\n", true),
    ] {
        runtime_program(&fixture, name, source, &format!("[launch]\nversion = 1\n{entry}[input]\ninput = {{ stdin = true }}\n[stderr]\nproblem = true\n"));
        let mut child = Command::new(fixture.0.join(name)).current_dir(&fixture.0)
            .stdin(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"a").unwrap();
        let mut first = [0; 3];
        child.stderr.as_mut().unwrap().read_exact(&mut first).unwrap();
        let found = confined(child.id());
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success(), "{name}");
        assert_eq!(&first, b"97\n", "{name}");
        assert_eq!(found, expected, "{name}");
    }
}

/// A root granted with `policy = "user-paths"` opens what a user types: a path through `..`,
/// an absolute one (on macOS the temporary directory is itself below the link `/var`) and one
/// through a link. What it opens reaches only below itself, and `confine` ends the root.
#[test]
fn main_opens_the_paths_its_user_names_until_it_confines_its_root() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("work/plain")).unwrap();
    fs::create_dir_all(fixture.0.join("elsewhere")).unwrap();
    fs::write(fixture.0.join("work/inside.txt"), "i").unwrap();
    fs::write(fixture.0.join("outside.txt"), "o").unwrap();
    fs::write(fixture.0.join("elsewhere/x.txt"), "x").unwrap();
    symlink("../elsewhere", fixture.0.join("work/link")).unwrap();
    let absolute = format!("{}/outside.txt", fixture.0.display());
    // Each line stages a path and prints the open's status, then the first byte read.
    let count = std::cell::Cell::new(0);
    let open = |dir: &str, path: &str| {
        let n = count.get();
        count.set(n + 1);
        let mut text = String::new();
        for byte in path.bytes() {
            text.push_str(&format!("    {dir}.raw_path_byte(U8.truncate({byte}))\n"));
        }
        text.push_str(&format!("    let f{n} = {dir}.raw_open_file()\n    let s{n} = f{n}.raw_status()\n    out.print_int(s{n})\n    if s{n} == 0:\n        out.print_int(f{n}.raw_read_byte())\n    let c{n} = f{n}.raw_close()\n"));
        text
    };
    let child = |path: &str| {
        let mut text = String::new();
        for byte in path.bytes() {
            text.push_str(&format!("    root.raw_path_byte(U8.truncate({byte}))\n"));
        }
        text
    };
    let mut source = String::from("fn main(root: Dir<Read>, out: Console<Write>):\n    out.print_int(7)\n");
    for path in ["inside.txt", "./inside.txt", "../outside.txt", absolute.as_str(), "link/x.txt", "missing.txt", "plain"] {
        source.push_str(&open("root", path));
    }
    source.push_str(&child("plain"));
    source.push_str("    let plain = root.raw_open_dir()\n    out.print_int(plain.raw_confine())\n    let p = plain.raw_close()\n");
    source.push_str(&child("link"));
    source.push_str("    let linked = root.raw_open_dir()\n    out.print_int(linked.raw_status())\n");
    source.push_str(&open("linked", "x.txt"));
    source.push_str(&open("linked", "../outside.txt"));
    let confining = "    out.print_int(root.raw_confine())\n    let r = root.raw_close()\n";
    source.push_str(confining);
    source.push_str(&open("linked", "x.txt"));
    source.push_str("    let l = linked.raw_close()\n");
    let manifest = "[launch]\nversion = 1\n[dirs]\nroot = { root = { from = \"cwd\" }, rights = [\"Read\"], policy = \"user-paths\" }\n";
    runtime_program(&fixture, "typed", &source, manifest);
    let output = Command::new(fixture.0.join("typed")).current_dir(fixture.0.join("work")).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    // Each open's status, and after a success the first byte: 0 opened, 1 missing, 2 refused,
    // 4 the wrong kind. Confining a directory that is not the root is 4.
    let expected = [
        "7", "0", "105", "0", "105", "0", "111", "0", "111", "0", "120", "1", "4",
        "4", "0", "0", "120", "2", "0", "0", "120",
    ];
    let lines = |output: &Output| String::from_utf8_lossy(&output.stdout).lines().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(lines(&output), expected, "{output:?}");
    // A Seatbelt profile lets such a root read anywhere the user can.
    runtime_program(&fixture, "sealed", &source, &manifest.replace("version = 1\n", "version = 1\nseatbelt = true\n"));
    let output = Command::new(fixture.0.join("sealed")).current_dir(fixture.0.join("work")).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(lines(&output), expected, "{output:?}");
    // Without the policy the same root refuses every path that leaves it or follows a link.
    let plain = manifest.replace(", policy = \"user-paths\"", "");
    // It stops at the link, which it cannot open.
    let status = "    out.print_int(linked.raw_status())\n";
    let strict_source = format!("{}{status}    let l = linked.raw_close()\n    let r = root.raw_close()\n", &source[..source.find(status).unwrap()]);
    runtime_program(&fixture, "strict", &strict_source, &plain);
    let output = Command::new(fixture.0.join("strict")).current_dir(fixture.0.join("work")).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let strict = lines(&output);
    assert_eq!(strict, ["7", "0", "105", "2", "2", "2", "2", "1", "4", "4", "2"], "{output:?}");
}
