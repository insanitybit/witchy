//! Programs built only to exercise the macOS runtime. Compiler, publication
//! and proof tests still run their own builds. No test results are cached.
use super::{Fixture, LazyLock, compiler_path, fs};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

impl Fixture {
    pub(super) fn runtime_program(&self, source: &str, name: &str, grants: Option<&str>) {
        let mut args = vec!["build", source, "-o", name, "--target=macos-arm64"];
        let option;
        if let Some(path) = grants {
            option = format!("--manifest={path}");
            args.push(&option);
        }
        self.runtime_image(&args, source, name, grants, || {
            let built = self.run(&args);
            assert!(built.status.success(), "{built:?}");
        });
    }

    pub(super) fn runtime_image(
        &self,
        args: &[&str],
        source: &str,
        name: &str,
        grants: Option<&str>,
        build: impl FnOnce(),
    ) {
        let entry = self.runtime_entry(args, source, grants);
        self.materialize(&self.0.join(name), entry, build);
    }

    /// Only for self-contained, single-source drivers of the runtime ABI.
    /// The optional crypto build links additional external libraries.
    pub(super) fn rust_probe(
        &self,
        dest: &Path,
        source: &str,
        flags: &[&str],
        build: impl FnOnce(),
    ) {
        if fresh() || cfg!(witchy_native_aws_lc) {
            return build();
        }
        static TOOLCHAIN: LazyLock<Sha256> = LazyLock::new(|| {
            let version = std::process::Command::new(option_env!("RUSTC").unwrap_or("rustc"))
                .arg("-vV")
                .output()
                .unwrap();
            assert!(version.status.success(), "{version:?}");
            let mut key = Sha256::new()
                .chain_update(b"runtime probe")
                .chain_update(version.stdout);
            // The harness contains the compile and link recipes. The archive
            // is a separate linker input, independent of the Witchy compiler.
            for path in [
                std::env::current_exe().unwrap(),
                PathBuf::from(concat!(
                    env!("OUT_DIR"),
                    "/",
                    env!("WITCHY_NATIVE_ARCHIVE_FILE")
                )),
            ] {
                let mut file = fs::File::open(path).unwrap();
                key.update(file.metadata().unwrap().len().to_le_bytes());
                io::copy(&mut file, &mut key).unwrap();
            }
            key
        });
        let mut input = Sha256::new().chain_update(b"rust");
        for flag in flags {
            field(&mut input, flag.as_bytes());
        }
        field(&mut input, source.as_bytes());
        field(&mut input, &fs::read(source).unwrap());
        self.materialize(dest, Some(Entry::new(input, &TOOLCHAIN)), build);
    }

    fn materialize(&self, dest: &Path, entry: Option<Entry>, build: impl FnOnce()) {
        assert!(!dest.exists());
        if let Some(entry) = &entry
            && let Ok(data) = fs::read(&entry.path)
            && let Some((digest, image)) = data.split_at_checked(32)
            && entry.digest(image) == digest
        {
            // The launcher always gets a fresh inode, never a shared executable.
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o755)
                .open(dest)
                .unwrap();
            file.write_all(image).unwrap();
            return;
        }
        build();
        if let Some(entry) = entry {
            let image = fs::read(dest).unwrap();
            let temp = entry.path.with_extension(self.0.file_name().unwrap());
            let mut file = match fs::File::create_new(&temp) {
                Ok(file) => file,
                // A process interrupted before publication can leave a staging file.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return,
                Err(e) => panic!("create {}: {e}", temp.display()),
            };
            file.write_all(&entry.digest(&image)).unwrap();
            file.write_all(&image).unwrap();
            drop(file);
            fs::rename(temp, entry.path).unwrap();
        }
    }

    fn runtime_entry(&self, args: &[&str], source: &str, grants: Option<&str>) -> Option<Entry> {
        if fresh() {
            return None;
        }
        let program = fs::read_to_string(self.0.join(source)).unwrap();
        let manifest = grants
            .map(|p| fs::read_to_string(self.0.join(p)).unwrap())
            .unwrap_or_default();
        let fixture = self.0.file_name().unwrap().to_str().unwrap();
        if !self_contained(&program, &manifest, fixture) {
            return None;
        }
        static COMPILER: LazyLock<Sha256> = LazyLock::new(|| {
            // The compiler embeds its native runtime archive.
            let mut compiler = Sha256::new();
            io::copy(&mut fs::File::open(compiler_path()).unwrap(), &mut compiler).unwrap();
            compiler
        });
        let mut input = Sha256::new();
        for text in args
            .iter()
            .copied()
            .chain([program.as_str(), manifest.as_str()])
        {
            field(&mut input, text.as_bytes());
        }
        Some(Entry::new(input, &COMPILER))
    }
}

fn self_contained(program: &str, manifest: &str, fixture: &str) -> bool {
    // The compiler digest includes the built-in thread module. Exclude
    // every other import and any reference to the current fixture.
    let body = program.strip_prefix("import thread\n").unwrap_or(program);
    !body.contains("import") && !program.contains(fixture) && !manifest.contains(fixture)
}

#[test]
fn runtime_cache_excludes_external_inputs() {
    let source = "import thread\nfn main():\n    return\n";
    assert!(self_contained(source, "", "fixture-id"));
    assert!(!self_contained(
        "import thread\nimport console\n",
        "",
        "fixture-id"
    ));
    assert!(!self_contained(
        "import \"relative.wy\"\n",
        "",
        "fixture-id"
    ));
    assert!(!self_contained("import thread_extra\n", "", "fixture-id"));
    assert!(!self_contained("print(\"fixture-id\")", "", "fixture-id"));
    assert!(!self_contained(
        source,
        "dir = \"/tmp/fixture-id\"",
        "fixture-id"
    ));
}

fn field(hash: &mut Sha256, data: &[u8]) {
    hash.update(data.len().to_le_bytes());
    hash.update(data);
}

fn fresh() -> bool {
    cfg!(witchy_native_sanitized) || std::env::var_os("WITCHY_TEST_FRESH").is_some()
}

struct Entry {
    path: PathBuf,
    prefix: Sha256,
}

impl Entry {
    fn new(input: Sha256, toolchain: &Sha256) -> Self {
        static ROOT: LazyLock<PathBuf> = LazyLock::new(|| {
            let root = compiler_path().parent().unwrap().join("runtime-fixtures");
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let meta = root.symlink_metadata().unwrap();
                    assert!(meta.is_dir() && meta.mode() & 0o077 == 0);
                    assert_eq!(meta.uid(), compiler_path().metadata().unwrap().uid());
                }
                Err(e) => panic!("create {}: {e}", root.display()),
            }
            root
        });
        // One entry per input, replaced on a toolchain edit.
        let key = input.finalize();
        Self {
            path: ROOT.join(format!("{key:x}.bin")),
            prefix: toolchain.clone().chain_update(key),
        }
    }

    fn digest(&self, image: &[u8]) -> [u8; 32] {
        self.prefix.clone().chain_update(image).finalize().into()
    }
}

#[test]
fn runtime_images_are_private_and_follow_the_program_and_grants() {
    let fixture = Fixture::new();
    let other = Fixture::new();
    fs::create_dir(fixture.0.join("notes")).unwrap();
    fs::create_dir(other.0.join("notes")).unwrap();
    let run = |root: &Fixture, value: u16, flag: &str| {
        fs::write(
            root.0.join("main.wy"),
            format!(
                "fn main(project: Dir<Read>, out: Console<Write>):\n    out.print_int({value})\n"
            ),
        )
        .unwrap();
        fs::write(root.0.join("plan.toml"), format!(
            "[launch]\nversion = 1\n[flags]\n{flag} = {{ type = \"path\", required = true }}\n\
             [dirs]\nproject = {{ root = {{ from = \"arg\", name = \"{flag}\" }}, rights = [\"Read\"] }}\n"
        )).unwrap();
        root.runtime_program("main.wy", "app", Some("plan.toml"));
        std::process::Command::new(root.0.join("app"))
            .current_dir(&root.0)
            .args(["--project", "notes"])
            .output()
            .unwrap()
    };
    assert_eq!(run(&fixture, 123, "project").stdout, b"123\n");
    assert_eq!(run(&other, 123, "project").stdout, b"123\n");
    assert_ne!(
        fixture.0.join("app").metadata().unwrap().ino(),
        other.0.join("app").metadata().unwrap().ino()
    );
    fs::remove_file(other.0.join("app")).unwrap();
    assert_eq!(run(&other, 456, "project").stdout, b"456\n");
    fs::remove_file(other.0.join("app")).unwrap();
    assert_eq!(run(&other, 456, "another").status.code(), Some(2));
}
