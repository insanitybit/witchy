//! Build the native helper that checks proofs with an installed Lean, on ARM64 macOS or Linux. Run it from
//! the repository's root. See witchyc/docs/wasm-proof-session-helper.md.
//!
//! The helper is `Resident.lean` compiled to C, the Rust adapter `native.rs`, and a runtime of its
//! own: Lean's shared libraries and the imports the checker always loads, packed. A binding file
//! names the helper and its runtime by path and content, and the compiler reads it. The binding is
//! a record of a build by whoever runs this, not a signature. The Lean SDK is only read.
mod process;
#[path = "../../proof-session/system.rs"]
mod system;

use process::{Scratch, run};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const USAGE: &str = "usage: proof-checker shared DIR COMPILER SDK
       proof-checker new DIR COMPILER SDK
       proof-checker plain DIR COMPILER SDK

`shared` keeps a checker in DIR, builds it again only when an input changed, and prints the path of
its binding, DIR/ready-binding.txt. `new` builds one in the new directory DIR. `plain` builds the
diagnostic helper that uses the SDK itself and has no binding. The paths must be absolute.";

const BUILDER: &str = "witchyc/tools/dev/src/proof_checker.rs";
const ADAPTER: &str = "witchyc/tools/proof-session/native.rs";
const SYSTEM: &str = "witchyc/tools/proof-session/system.rs";
const PRELUDE: &str = "witchyc/src/compiler/proof_prelude.lean.in";
const AUDIT: &str = "witchyc/src/compiler/proof_audit.lean.in";
const BODY: &str = "witchyc/tools/proof-session-body/Resident.lean";
const PLAIN: &str = "witchyc/tools/proof-session/Resident.lean";

const HELPER: &str = "proof-session-helper";
const BINDING: &str = "ready-binding.txt";
const RECORD: &str = "build.json";

/// The adapter uses the object layout of exactly this Lean.
const LEAN: &str = "Lean (version 4.37.0,";
const HEADERS: [(&str, &str); 2] = [
    ("lean.h", "f996ee1ef856c03e969ecf9563c4012c565e322df61f3636d3e58bdb1ae18cd5"),
    ("config.h", "e1abf0687bccdf7496ec031aa6a958aff29c8e7141ff32b62e90934fbe929873"),
];

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let built = match &words[..] {
        [mode, directory, compiler, sdk] if [directory, compiler, sdk].iter().all(|p| Path::new(p).is_absolute()) => {
            build(mode, Path::new(directory), Path::new(compiler), Path::new(sdk))
        }
        _ => Err(USAGE.to_owned()),
    };
    match built {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn build(mode: &str, directory: &Path, compiler: &Path, sdk: &Path) -> Result<PathBuf> {
    let repository = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut builder = Builder { compiler: canonical(compiler)?, sdk: canonical(sdk)?, rustc: PathBuf::new(), mbx: on_path("mbx")?, repository, packed: mode != "plain", environment: Vec::new() };
    // A rustc found on PATH may be a rustup proxy, which needs more environment than a build has.
    builder.rustc = canonical(Path::new(text(Command::new("rustup").args(["which", "rustc"]))?.trim()))?;
    builder.environment = vec![
        ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".to_owned()),
        ("LEAN_PATH", shown(&builder.sdk.join("lib/lean"))?),
    ];
    // Lean's Linux SDK has a C compiler of its own.
    if cfg!(target_os = "macos") {
        builder.environment.push(("LEAN_CC", "/usr/bin/clang".to_owned()));
    }
    let parent = canonical(if mode == "shared" { directory } else { directory.parent().ok_or(USAGE)? })?;
    if parent.starts_with(&builder.sdk) || parent.starts_with(&builder.repository) {
        return Err(format!("{}: the checker must be outside the SDK and the source tree", parent.display()));
    }
    match mode {
        "shared" => builder.shared(&parent),
        "new" | "plain" => {
            let out = Scratch::at(parent.join(directory.file_name().ok_or(USAGE)?))?;
            builder.generation(out.path(), &builder.inputs()?, None)?;
            let built = out.path().join(if mode == "new" { BINDING } else { HELPER });
            out.keep();
            Ok(built)
        }
        _ => Err(USAGE.to_owned()),
    }
}

struct Builder {
    compiler: PathBuf,
    sdk: PathBuf,
    rustc: PathBuf,
    mbx: PathBuf,
    repository: PathBuf,
    /// With a runtime of its own and a binding.
    packed: bool,
    /// The whole environment of each command.
    environment: Vec<(&'static str, String)>,
}

/// A checker built before: its directory, its binding and its record.
struct Previous {
    directory: PathBuf,
    binding: String,
    record: Value,
}

impl Builder {
    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env_clear().envs(self.environment.iter().map(|(name, value)| (name, value)));
        command
    }

    fn sources(&self) -> Vec<&'static str> {
        if self.packed { vec![BUILDER, BODY, ADAPTER, SYSTEM, PRELUDE, AUDIT] } else { vec![BUILDER, PLAIN, ADAPTER, PRELUDE] }
    }

    /// Everything a checker depends on but the SDK's content.
    fn inputs(&self) -> Result<Value> {
        let sources = self.sources().into_iter().map(|path| Ok((path.to_owned(), digest(&self.repository.join(path))?.into()))).collect::<Result<serde_json::Map<_, _>>>()?;
        let (clang, sysroot, deployment) = if cfg!(target_os = "macos") {
            let sysroot = canonical(Path::new(text(self.command("/usr/bin/xcrun").arg("--show-sdk-path"))?.trim()))?;
            (PathBuf::from("/usr/bin/clang"), shown(&sysroot)?, text(self.command("/usr/bin/sw_vers").arg("-productVersion"))?)
        } else {
            (self.sdk.join("bin/clang"), String::new(), String::new())
        };
        Ok(json!({
            "sources": sources,
            "sdk": shown(&self.sdk)?,
            "rustc": shown(&self.rustc)?,
            "rustc_sha256": digest(&self.rustc)?,
            "rustc_version": text(self.command(&self.rustc).arg("-vV"))?,
            "clang": text(self.command(clang).arg("--version"))?,
            "sysroot": sysroot,
            "deployment": deployment.trim(),
            "shared_cache": system_libraries()?,
        }))
    }

    /// The identity of an SDK's or a packed runtime's content, as the compiler reads it.
    fn identity(&self, root: &Path, domain: &str) -> Result<String> {
        let mut command = self.command(&self.compiler);
        command.arg("wasm-toolchain-id").arg(root);
        if root == self.sdk {
            command.arg("--bootstrap-source");
        }
        let identity: Value = serde_json::from_str(&text(&mut command)?).map_err(|e| format!("wasm-toolchain-id: {e}"))?;
        match identity["hex"].as_str() {
            Some(hex) if hex.len() == 64 && identity["algorithm"] == "sha256" && identity["domain"] == domain => Ok(hex.to_owned()),
            _ => Err(format!("{}: unexpected identity {identity}", root.display())),
        }
    }

    fn sdk_identity(&self) -> Result<String> {
        self.identity(&self.sdk, "witchy.scalar.lean-source-sdk.v1")
    }

    fn runtime_identity(&self, runtime: &Path) -> Result<String> {
        self.identity(runtime, "witchy.scalar.packed-imports.v1")
    }

    fn shared(&self, directory: &Path) -> Result<PathBuf> {
        let binding = directory.join(BINDING);
        // A second bootstrap waits for the checker already being built.
        let lock = fs::File::options().create(true).append(true).open(directory.join("bootstrap.lock")).map_err(|e| format!("{}: {e}", directory.display()))?;
        lock.lock().map_err(|e| format!("{}: {e}", directory.display()))?;
        let inputs = self.inputs()?;
        let previous = previous(directory);
        if previous.as_ref().is_some_and(|previous| self.current(previous, &inputs)) {
            return Ok(binding);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
        let out = Scratch::at(directory.join(format!("checker.{now}")))?;
        self.generation(out.path(), &inputs, previous.as_ref())?;
        if self.inputs()? != inputs {
            return Err("an input changed while the checker was built".to_owned());
        }
        let staged = directory.join("ready-binding.new");
        write(&staged, &read(&out.path().join(BINDING))?)?;
        fs::rename(&staged, &binding).map_err(|e| format!("{}: {e}", binding.display()))?;
        out.keep();
        Ok(binding)
    }

    fn current(&self, previous: &Previous, inputs: &Value) -> bool {
        previous.record["inputs"] == *inputs
            && self.runtime_identity(&previous.directory.join("runtime")).is_ok_and(|id| previous.binding.lines().any(|line| line.strip_prefix("sdk_sha256=") == Some(&id)))
            && self.sdk_identity().is_ok_and(|id| previous.record["sdk_sha256"] == *id)
    }

    /// Build a checker in the new directory `out`.
    fn generation(&self, out: &Path, inputs: &Value, previous: Option<&Previous>) -> Result<()> {
        let compiler = digest(&self.compiler)?;
        let sdk = self.sdk_identity()?;
        let (resident, generated, adapter) = (out.join("Resident.lean"), out.join("Resident.c"), out.join("native.rs"));
        write(&resident, &read(&self.repository.join(if self.packed { BODY } else { PLAIN }))?)?;
        write(&adapter, &read(&self.repository.join(ADAPTER))?)?;
        if self.packed {
            write(&out.join("system.rs"), &read(&self.repository.join(SYSTEM))?)?;
            // Resident.lean compiles in the copy beside it.
            write(&out.join("proof_audit.lean.in"), &read(&self.repository.join(AUDIT))?)?;
        }
        let field = |name: &str| inputs[name].as_str().unwrap_or_default().to_owned();
        let (shared_cache, sysroot) = (field("shared_cache"), field("sysroot"));
        let command = |program: &Path| {
            let mut command = self.command(program);
            command.current_dir(out);
            if cfg!(target_os = "macos") {
                command.env("MACOSX_DEPLOYMENT_TARGET", field("deployment"));
            }
            if self.packed {
                command.env("WITCHY_FIXED_HEADER", &shared_cache);
            }
            command
        };

        let lean = self.sdk.join("bin/lean");
        let version = text(command(&lean).arg("--version"))?;
        if !version.starts_with(LEAN) {
            return Err(format!("{}: expected {LEAN}, found {version}", lean.display()));
        }
        for (name, expected) in HEADERS {
            let header = self.sdk.join("include/lean").join(name);
            if digest(&header)? != expected {
                return Err(format!("{}: not the header of the Lean this adapter is written for", header.display()));
            }
        }
        text(command(&lean).args(["--trust=0", "--threads=1", "--memory=2048", "-c"]).arg(&generated).arg("-o").arg(out.join("Resident.olean")).arg(&resident))?;
        let mut signatures = vec![
            "lean_object* witchy_resident_deadline(uint32_t);",
            "LEAN_EXPORT lean_object* witchy_resident_main(lean_object*, lean_object*, lean_object*);",
        ];
        if self.packed {
            signatures.extend(["uint8_t witchy_use_fixed_header();", "LEAN_EXPORT lean_object* witchy_save_header(lean_object*, lean_object*, uint8_t);"]);
        }
        let declarations = read(&generated)?;
        if let Some(missing) = signatures.into_iter().find(|signature| !declarations.contains(signature)) {
            return Err(format!("Lean's C does not declare `{missing}`, which the adapter needs"));
        }

        let runtime = if self.packed { self.runtime(out)? } else { self.sdk.clone() };
        let helper = out.join(HELPER);
        let mut compile = command(&self.mbx);
        compile.args(["exec", "--project-root"]).arg(&self.repository).arg(&self.rustc);
        compile.args(["--edition=2024", "--crate-type=lib", "--emit=obj", "-Copt-level=2", "-Cpanic=abort"]);
        if self.packed {
            compile.args(["--cfg", "witchy_body"]);
        }
        text(compile.arg(&adapter).arg("-o").arg(out.join("native.o")))?;
        let libraries = runtime.join("lib/lean");
        let mut link = command(&self.sdk.join("bin/leanc"));
        link.args(["-O2", "-leanshared"]).arg(format!("-Wl,-rpath,{}", shown(&libraries)?)).arg("-L").arg(self.sdk.join("lib"));
        if !sysroot.is_empty() {
            link.args(["-isysroot", &sysroot]);
        }
        link.arg("-o").arg(&helper).arg(&generated).arg(out.join("native.o"));
        if cfg!(target_os = "linux") {
            // Here `-leanshared` names only the library that loads the others.
            link.args(["-lleanshared_3", "-lleanshared_2", "-lleanshared_1", "-lleanshared", "-lInit_shared"]);
        }
        text(&mut link)?;

        let mut record = json!({ "inputs": inputs, "sdk_sha256": sdk });
        if self.packed {
            // The packed modules depend only on the SDK, the system's libraries and what packs them.
            let modules = json!({ "sdk": sdk, "shared_cache": shared_cache, "packer": inputs["sources"][BODY] });
            let reused = previous.is_some_and(|previous| reuse_modules(previous, &runtime, &modules));
            let action = if reused { "--reuse-fixed-modules" } else { "--install-fixed-header" };
            text(command(&helper).arg(action).arg(&self.sdk).arg(runtime.join("fixed-header.snap")))?;
            record["modules"] = modules;
            record["modules_sha256"] = digest(&runtime.join("fixed-header.modules"))?.into();
        }
        if self.sdk_identity()? != sdk || digest(&self.compiler)? != compiler {
            return Err("the SDK or the compiler changed while the checker was built".to_owned());
        }
        for source in self.sources() {
            if inputs["sources"][source] != *digest(&self.repository.join(source))? {
                return Err(format!("{source}: changed while the checker was built"));
            }
        }
        if self.packed {
            check_links(&helper, &libraries, &shown(&libraries)?)?;
            write(&runtime.join("fixed-header.chunked-v1"), "")?;
            let mut source = Vec::new();
            for (i, path) in [BODY, ADAPTER, AUDIT, SYSTEM].into_iter().enumerate() {
                if i != 0 {
                    source.push(0);
                }
                source.extend(read(&self.repository.join(path))?.into_bytes());
            }
            let fields = [
                "witchy.ready-toolchain.v2".to_owned(),
                format!("helper={}", shown(&helper)?),
                format!("helper_sha256={}", digest(&helper)?),
                format!("sdk={}", shown(&runtime)?),
                format!("sdk_sha256={}", self.runtime_identity(&runtime)?),
                "helper_mode=body-interface-v2".to_owned(),
                format!("source_sha256={:x}", Sha256::digest(&source)),
                "trust_policy=selected_readonly_generation_no_concurrent_mutation".to_owned(),
                format!("{}{shared_cache}", system::FIELD),
            ];
            if fields.iter().any(|field| field.contains(['\n', '\r'])) {
                return Err("a path in the binding has a line break".to_owned());
            }
            write(&out.join(BINDING), &(fields.join("\n") + "\n"))?;
        }
        write(&out.join(RECORD), &format!("{record:#}\n"))
    }

    /// Lean's shared libraries in a runtime of the checker's own.
    fn runtime(&self, out: &Path) -> Result<PathBuf> {
        let runtime = out.join("runtime");
        let libraries = runtime.join("lib/lean");
        fs::create_dir_all(&libraries).map_err(|e| format!("{}: {e}", libraries.display()))?;
        let mut copies = Vec::new();
        for entry in fs::read_dir(self.sdk.join("lib/lean")).map_err(|e| format!("{}: {e}", self.sdk.display()))? {
            let library = entry.map_err(|e| e.to_string())?.path();
            if library.extension().is_some_and(|x| x == LIBRARY) {
                let copy = libraries.join(library.file_name().unwrap());
                copy_file(&library, &copy)?;
                copies.push(copy);
            }
        }
        for copy in copies {
            check_links(&copy, &libraries, BESIDE)?;
        }
        Ok(runtime)
    }
}

/// The checker `directory` is bound to, if its files are as they were left.
fn previous(directory: &Path) -> Option<Previous> {
    let binding = fs::read_to_string(directory.join(BINDING)).ok()?;
    let field = |name: &str| binding.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
    let helper = Path::new(field("helper")?);
    let generation = helper.parent()?;
    let sound = generation.parent()? == directory
        && helper.file_name()? == HELPER
        && fs::canonicalize(helper).ok()? == helper
        && fs::read_to_string(generation.join(BINDING)).ok()? == binding
        && digest(helper).ok()? == field("helper_sha256")?;
    let record = serde_json::from_str(&fs::read_to_string(generation.join(RECORD)).ok()?).ok()?;
    sound.then(|| Previous { directory: generation.to_owned(), binding: binding.clone(), record })
}

fn reuse_modules(previous: &Previous, runtime: &Path, modules: &Value) -> bool {
    let copy = runtime.join("fixed-header.modules");
    if previous.record["modules"] != *modules {
        return false;
    }
    let reused = copy_file(&previous.directory.join("runtime/fixed-header.modules"), &copy).is_ok() && digest(&copy).is_ok_and(|id| previous.record["modules_sha256"] == *id);
    if !reused {
        let _ = fs::remove_file(&copy);
    }
    reused
}

/// A library or the helper may load only system libraries and the runtime's own, which it must
/// look for in one place.
fn check_links(file: &Path, libraries: &Path, search: &str) -> Result<()> {
    let packaged = |name: &str| libraries.join(name).is_file();
    let (stray, found) = if cfg!(target_os = "macos") {
        let linked = text(Command::new("/usr/bin/otool").arg("-L").arg(file))?;
        (macos::unpackaged(&linked, packaged).map(str::to_owned), macos::search_paths(&text(Command::new("/usr/bin/otool").arg("-l").arg(file))?))
    } else {
        let listed = text(Command::new("/usr/bin/readelf").args(["-W", "-d"]).arg(file))?;
        (linux::unpackaged(&listed, packaged).map(str::to_owned), linux::search_paths(&listed))
    };
    if let Some(library) = stray {
        return Err(format!("{}: loads {library}, which is not in the runtime", file.display()));
    }
    // A library that loads nothing of the runtime's may have no search path.
    if found.iter().any(|path| path != search) || (search != BESIDE && found.len() != 1) {
        return Err(format!("{}: unexpected library search paths {found:?}", file.display()));
    }
    Ok(())
}

/// Where Lean's own libraries look for each other. On Linux the first place is `lib`, which
/// holds no file in a packed runtime: its identity allows none.
const BESIDE: &str = if cfg!(target_os = "macos") { "@loader_path" } else { "$ORIGIN/..:$ORIGIN" };
const LIBRARY: &str = if cfg!(target_os = "macos") { "dylib" } else { "so" };

mod macos {
    use regex::Regex;

    /// The first library `otool -L` lists that is neither the system's nor packaged.
    pub fn unpackaged(linked: &str, packaged: impl Fn(&str) -> bool) -> Option<&str> {
        linked.lines().skip(1).map(|line| line.trim().split(" (compatibility version").next().unwrap_or_default()).find(|library| {
            !library.starts_with("/usr/lib/") && !library.starts_with("/System/Library/") && !library.strip_prefix("@rpath/").is_some_and(|name| !name.contains('/') && packaged(name))
        })
    }

    /// The search paths `otool -l` lists.
    pub fn search_paths(commands: &str) -> Vec<String> {
        let pattern = Regex::new(r"cmd LC_RPATH\s+cmdsize \d+\s+path (.*?) \(offset").unwrap();
        pattern.captures_iter(commands).map(|m| m[1].to_owned()).collect()
    }
}

mod linux {
    /// What an entry of the dynamic section `readelf -d` prints has between brackets.
    fn entries<'a>(listed: &'a str, kinds: &'static [&'static str]) -> impl Iterator<Item = &'a str> {
        listed.lines().filter(move |line| kinds.iter().any(|kind| line.contains(kind))).filter_map(|line| Some(line.split_once('[')?.1.rsplit_once(']')?.0))
    }

    /// The first library that is neither glibc's nor packaged. From glibc 2.34, which the builder
    /// requires, `libpthread`, `libdl` and `librt` hold nothing: the identity names the others.
    pub fn unpackaged(listed: &str, packaged: impl Fn(&str) -> bool) -> Option<&str> {
        const GLIBC: [&str; 6] = ["libc.so.6", "libm.so.6", "ld-linux-aarch64.so.1", "libpthread.so.0", "libdl.so.2", "librt.so.1"];
        entries(listed, &["(NEEDED)"]).find(|name| !GLIBC.contains(name) && (name.contains('/') || !packaged(name)))
    }

    pub fn search_paths(listed: &str) -> Vec<String> {
        entries(listed, &["(RPATH)", "(RUNPATH)"]).map(str::to_owned).collect()
    }
}

/// The exact system libraries: the packed imports hold addresses in them.
fn system_libraries() -> Result<String> {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::{CStr, c_char, c_int, c_void};
        unsafe extern "C" {
            fn gnu_get_libc_version() -> *const c_char;
            fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        }
        let version = unsafe { CStr::from_ptr(gnu_get_libc_version()) }.to_string_lossy();
        let mut parts = version.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
        if (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) < (2, 34) {
            return Err(format!("the proof checker needs glibc 2.34 or later, found {version}"));
        }
        // The helper loads it, and this program may not have.
        const NOW: c_int = 2;
        if unsafe { dlopen(c"libm.so.6".as_ptr(), NOW) }.is_null() {
            return Err("libm.so.6 does not load".to_owned());
        }
    }
    let mut out = [0; system::LONGEST];
    let end = system::identity(&mut out).ok_or("the system's libraries have no identity")?;
    Ok(String::from_utf8_lossy(&out[..end]).into_owned())
}

/// What a command that succeeds prints.
fn text(command: &mut Command) -> Result<String> {
    let output = run(command, Duration::from_secs(120))?;
    match output {
        Some(output) if output.code == 0 => Ok(output.stdout),
        Some(output) => Err(format!("{command:?}: exit {}\n{}{}", output.code, output.stdout, output.stderr)),
        None => Err(format!("{command:?}: ran out of time")),
    }
}

fn on_path(name: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).map(|directory| directory.join(name)).find(|file| file.is_file());
    canonical(&found.ok_or_else(|| format!("{name} is not on PATH"))?)
}

fn canonical(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn shown(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| format!("{}: not UTF-8", path.display()))
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    fs::File::open(path).and_then(|mut file| std::io::copy(&mut file, &mut hash)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!("{:x}", hash.finalize()))
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to).map(|_| ()).map_err(|e| format!("{}: {e}", from.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_system_and_packaged_libraries_may_be_loaded() {
        let listed = |library: &str| format!("/x/helper:\n\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1.0.0)\n\t{library} (compatibility version 0.0.0, current version 0.0.0)\n");
        let packaged = |name: &str| name == "libleanshared.dylib";
        for fine in ["@rpath/libleanshared.dylib", "/System/Library/Frameworks/A.framework/A"] {
            assert_eq!(macos::unpackaged(&listed(fine), packaged), None, "{fine}");
        }
        for bad in ["@rpath/other.dylib", "/opt/homebrew/lib/libgmp.dylib", "libleanshared.dylib", "@rpath/../libleanshared.dylib"] {
            assert_eq!(macos::unpackaged(&listed(bad), packaged), Some(bad));
        }
    }

    #[test]
    fn every_search_path_is_found() {
        let commands = "Load command 9\n          cmd LC_RPATH\n      cmdsize 32\n         path /a b/lib (offset 12)\nLoad command 10\n          cmd LC_RPATH\n      cmdsize 32\n         path @loader_path (offset 12)\n";
        assert_eq!(macos::search_paths(commands), ["/a b/lib", "@loader_path"]);
        assert!(macos::search_paths("Load command 1\n cmd LC_UUID\n").is_empty());
    }

    #[test]
    fn a_linux_library_loads_only_glibc_and_the_runtime() {
        let listed = |library: &str| format!(" 0x01d (RUNPATH)            Library runpath: [$ORIGIN/..:$ORIGIN]\n 0x001 (NEEDED)             Shared library: [libc.so.6]\n 0x001 (NEEDED)             Shared library: [{library}]\n");
        let packaged = |name: &str| name == "libleanshared.so";
        assert_eq!(linux::unpackaged(&listed("libleanshared.so"), packaged), None);
        for bad in ["libgmp.so.10", "/x/libleanshared.so", "libc++.so.1"] {
            assert_eq!(linux::unpackaged(&listed(bad), packaged), Some(bad));
        }
        assert_eq!(linux::search_paths(&listed("x")), ["$ORIGIN/..:$ORIGIN"]);
    }

    #[test]
    fn an_image_is_for_the_libraries_it_was_made_with() {
        let made = system_libraries().unwrap();
        let mut out = [0; system::LONGEST];
        let end = system::identity(&mut out).unwrap();
        assert!(system::same(made.as_bytes(), &out[..end]));
        assert!(system::same(b"aa-bb-cc", b"aa-bb"));
        for other in ["aa-b", "aa-bc", "", "aa-bb-cc-dd"] {
            assert!(!system::same(b"aa-bb-cc", other.as_bytes()), "{other}");
        }
    }
}
