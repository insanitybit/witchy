mod confine;
#[cfg(witchy_prelinked_runtime)]
mod prelinked;

use super::{NativeObject, Times};
use std::{
    fs,
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

#[cfg(target_os = "macos")]
thread_local! {
    static QUALIFICATION: std::cell::OnceCell<(PathBuf, Vec<String>)> = const { std::cell::OnceCell::new() };
}

#[cfg(target_os = "macos")]
pub(in crate::compiler) fn configure_qualification(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = fs::symlink_metadata(root)?;
    if !root.is_absolute() || !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other("qualification requires a private absolute directory"));
    }
    let cache = root.join("links");
    let metadata_cache = fs::symlink_metadata(&cache)?;
    if !metadata_cache.is_dir() || metadata_cache.uid() != metadata.uid()
        || metadata_cache.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other("qualification requires a private link cache"));
    }
    let plan = fs::read_to_string(root.join("link-plan"))?;
    let args: Vec<_> = plan.split_terminator('\0').map(str::to_owned).collect();
    if args.first().is_none_or(|arg| !Path::new(arg).is_absolute()) {
        return Err(io::Error::other("qualification linker is not an absolute path"));
    }
    QUALIFICATION.with(|config| config.set((cache, args)))
        .map_err(|_| io::Error::other("qualification linker already configured"))
}

static NEXT: AtomicU64 = AtomicU64::new(0);
const RUNTIME_ARCHIVE: &str = env!("WITCHY_NATIVE_ARCHIVE_FILE");
const ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/", env!("WITCHY_NATIVE_ARCHIVE_FILE")));

/// One build-session pins Clang's choice of linker and SDK for plain links.
/// Every request still links its own object in a new private directory.
#[derive(Default)]
pub(in crate::compiler) struct LinkSession {
    #[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
    plain: std::cell::OnceCell<Option<Vec<String>>>,
}

#[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
impl LinkSession {
    fn run(&self, driver: &mut Command, dir: &Path) -> io::Result<std::process::Output> {
        match self.plain.get() {
            Some(Some(args)) => Command::new(&args[0]).args(&args[1..]).current_dir(dir).output(),
            Some(None) => driver.output(),
            None => {
                // Capture the actual first link. A separate dry run would make
                // even a one-request session pay a second driver startup.
                let linked = driver.arg("-v").output()?;
                if linked.status.success() {
                    let _ = self.plain.set(plain_link(&linked.stderr));
                }
                Ok(linked)
            }
        }
    }
}

#[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
fn plain_link(trace: &[u8]) -> Option<Vec<String>> {
    // Accept only the single, unambiguous Apple driver trace with the
    // installed ld. Extra diagnostics, quoting or a new format leave all
    // subsequent requests on the system driver. Never invoke a shell.
    let mut lines = std::str::from_utf8(trace).ok()?.lines();
    lines.next()?.strip_prefix("Apple clang version ")?;
    lines.next()?.strip_prefix("Target: arm64-apple-")?;
    lines.next()?.strip_prefix("Thread model: ")?;
    let bin = lines.next()?.strip_prefix("InstalledDir: ")?;
    let (ld, tail) = lines.next()?.strip_prefix(" \"")?.split_once("\" ")?;
    if lines.next().is_some() || !Path::new(bin).is_absolute() || ld != format!("{bin}/ld")
        || !ld.ends_with("/usr/bin/ld") || ld.contains(['"', '\\'])
    {
        return None;
    }
    let args: Vec<_> = tail.split(' ').collect();
    if args.iter().any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_graphic())
        || s.contains(['"', '\'', '\\', '@']))
        || args.iter().filter(|&&s| s == "-o").count() != 1
        || !args.windows(2).any(|a| a == ["-o", "image"])
        || !args.windows(2).any(|a| a == ["-arch", "arm64"])
        || !args.windows(2).any(|a| a == [RUNTIME_ARCHIVE, "program.o"])
        || !args.contains(&"-dead_strip")
    {
        return None;
    }
    Some(std::iter::once(ld).chain(args).map(str::to_owned).collect())
}

#[cfg(all(test, target_os = "macos", not(witchy_native_sanitized)))]
#[test]
fn plain_links_require_one_unambiguous_driver_command() {
    let trace = concat!(
        "Apple clang version 21.0.0\nTarget: arm64-apple-darwin\nThread model: posix\n",
        "InstalledDir: /tools/usr/bin\n",
        " \"/tools/usr/bin/ld\" -arch arm64 -syslibroot /SDK -o image -dead_strip ",
        "libwitchy_runtime.a program.o -lSystem\n",
    );
    assert_eq!(plain_link(trace.as_bytes()).unwrap(), [
        "/tools/usr/bin/ld", "-arch", "arm64", "-syslibroot", "/SDK", "-o", "image",
        "-dead_strip", "libwitchy_runtime.a", "program.o", "-lSystem",
    ]);
    for bad in [
        trace.replace("/bin/ld", "/bin/tool"), trace.replace("arm64", "x86_64"),
        trace.replace("ld\"", "ld\" -o elsewhere"), trace.replace("image", "elsewhere"),
        trace.replace("-lSystem", "@options"), trace.replace("/SDK", "\"/my SDK\""),
        trace.replace("program.o", "foreign.o"), trace.replace(" -dead_strip", ""),
        format!("{trace} \"/tools/usr/bin/ld\" -o image\n"),
    ] {
        assert_eq!(plain_link(bad.as_bytes()), None, "{bad}");
    }
}

/// All linker writes are private, on the output filesystem, until final publication.
pub(in crate::compiler) struct Image(PathBuf);

impl Image {
    fn stage(parent: &Path) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        for _ in 0..64 {
            let path = parent.join(format!(
                ".witchy-native-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not reserve a private native link directory",
        ))
    }

    pub fn publish(&self, output: &Path) -> Result<(), String> {
        fs::rename(self.0.join("image"), output).map_err(|e| format!("{}: {e}", output.display()))
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(in crate::compiler) fn link(
    output: &Path,
    object: &NativeObject,
    c_sources: &[std::sync::Arc<super::super::files::PackageC>],
    times: &mut Times,
    links: Option<&LinkSession>,
) -> Result<Image, String> {
    let phase = Instant::now();
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let image = Image::stage(parent).map_err(|e| e.to_string())?;
    #[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
    let qualification = (!object.requires_aws_lc && !object.foreign)
        .then(|| QUALIFICATION.with(|config| config.get().cloned())).flatten();
    #[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
    let cache_entry = qualification.as_ref().map(|(cache, _)| {
        super::super::proof_digest::bytes(&object.bytes).map(|digest| cache.join(digest))
    }).transpose().map_err(|e| e.to_string())?;
    #[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
    if let Some(entry) = &cache_entry {
        match fs::copy(entry, image.0.join("image")) {
            Ok(_) => {
                times.object_ns += phase.elapsed().as_nanos();
                return Ok(image);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    #[cfg(witchy_prelinked_runtime)]
    if qualification.is_none() && !object.requires_aws_lc && !object.foreign
        && let Some(bytes) = prelinked::link(&object.bytes)
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        fs::OpenOptions::new().write(true).create_new(true).mode(0o777)
            .open(image.0.join("image")).and_then(|mut file| file.write_all(&bytes))
            .map_err(|e| e.to_string())?;
        times.prelinked = true;
        times.link_ns = phase.elapsed().as_nanos();
        return Ok(image);
    }
    fs::write(image.0.join("program.o"), &object.bytes).map_err(|e| e.to_string())?;
    stage_runtime(&image.0.join(RUNTIME_ARCHIVE), object)
        .map_err(|e| e.to_string())?;
    times.object_ns += phase.elapsed().as_nanos();

    let phase = Instant::now();
    #[cfg(target_os = "macos")]
    let mut linker =
        Command::new(option_env!("WITCHY_NATIVE_SANITIZER_CLANG").unwrap_or("/usr/bin/clang"));
    #[cfg(target_os = "macos")]
    linker.args(["-arch", "arm64", "-Wl,-dead_strip"]);
    #[cfg(witchy_native_sanitized)]
    linker.args(["--ld-path=/usr/bin/ld", "-fsanitize=address,undefined"]);
    #[cfg(all(witchy_native_aws_lc, target_os = "macos"))]
    if object.requires_aws_lc {
        let lib = Path::new(env!("WITCHY_NATIVE_AWS_LC_INSTALLED")).join("lib");
        linker
            .arg(lib.join("libaws_lc_fips_0_14_4_crypto.dylib"))
            .args(["-Xlinker", "-rpath", "-Xlinker"])
            .arg(&lib)
            .arg("-Wl,-dead_strip_dylibs");
    }
    #[cfg(target_os = "linux")]
    let mut linker = {
        // A scoped launcher can omit PATH. GCC needs to locate its own
        // installation from the invoked name, even when the OS can find cc.
        if std::env::var_os("PATH").is_none() {
            let mut linker = Command::new("/usr/bin/cc");
            linker.env("PATH", "/usr/bin:/bin");
            linker
        } else {
            Command::new("cc")
        }
    };
    #[cfg(target_os = "linux")]
    // The runtime archive also contains the test-only I/O adapters.
    linker.args(["-pie", "-Wl,--gc-sections,-z,now,-z,noexecstack"]);
    linker.current_dir(&image.0);
    // Force the runtime's main object and its program imports before untrusted C definitions;
    // repeat the archive afterwards for runtime exports C calls (`witchy_dir_descriptor`).
    if object.foreign {
        #[cfg(target_os = "macos")]
        linker.args(["program.o", "-Wl,-u,_main", RUNTIME_ARCHIVE]);
        #[cfg(target_os = "linux")]
        linker.args(["program.o", "-Wl,--undefined=main", RUNTIME_ARCHIVE]);
        for compiled in compile_c(&image.0, c_sources)? {
            linker.arg(compiled);
        }
        linker.args([RUNTIME_ARCHIVE, "-o", "image"]);
    } else {
        linker.args([RUNTIME_ARCHIVE, "program.o", "-o", "image"]);
    }
    #[cfg(target_os = "linux")]
    if object.foreign {
        linker.args(["-lm", "-lpthread", "-ldl"]);
    }
    #[cfg(all(witchy_native_aws_lc, target_os = "linux"))]
    {
        fs::write(
            image.0.join("aws_lc_fips.a"),
            include_bytes!(concat!(
                env!("WITCHY_NATIVE_AWS_LC_INSTALLED"),
                "/lib/libaws_lc_fips_0_14_4_crypto.a"
            )),
        )
        .map_err(|e| e.to_string())?;
        linker.arg("aws_lc_fips.a").arg("-lpthread");
    }
    #[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
    let linked = if let Some((_, args)) = qualification {
        Command::new(&args[0]).current_dir(&image.0).args(&args[1..]).output()
    } else if let Some(links) = links && !object.foreign && !object.requires_aws_lc {
        links.run(&mut linker, &image.0)
    } else {
        linker.output()
    };
    #[cfg(any(not(target_os = "macos"), witchy_native_sanitized))]
    let linked = {
        let _ = links;
        linker.output()
    };
    let linked = linked.map_err(|e| format!("start native linker: {e}"))?;
    times.link_ns = phase.elapsed().as_nanos();
    if !linked.status.success() {
        return Err(format!(
            "native link failed: {}",
            String::from_utf8_lossy(&linked.stderr).trim()
        ));
    }
    #[cfg(all(target_os = "macos", not(witchy_native_sanitized)))]
    if let Some(entry) = cache_entry {
        let cached = image.0.join("cached-image");
        fs::copy(image.0.join("image"), &cached).map_err(|e| e.to_string())?;
        match fs::hard_link(&cached, entry) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(image)
}

#[cfg_attr(not(all(witchy_native_aws_lc, target_os = "macos")), allow(unused_variables))]
fn stage_runtime(path: &Path, object: &NativeObject) -> io::Result<()> {
    #[cfg(all(witchy_native_aws_lc, target_os = "macos"))]
    if !object.requires_aws_lc {
        use std::io::Write;
        const PREFIX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/runtime_plain_prefix"));
        const SUFFIX_LEN: usize = u64::from_le_bytes(*include_bytes!(concat!(
            env!("OUT_DIR"), "/runtime_shared_suffix_len"
        ))) as usize;
        let mut file = fs::File::create(path)?;
        file.write_all(PREFIX)?;
        return file.write_all(&ARCHIVE[ARCHIVE.len() - SUFFIX_LEN..]);
    }
    fs::write(path, ARCHIVE)
}

/// Compile the C code of the packages a program calls into (docs/c-bindings.md): each `.c` file
/// of each package's `c/` directory, with the flags its `c/flags` file lists, one per line.
/// Objects stay in the private link directory and are freshly compiled from the build snapshot,
/// or taken from what builds beside this one compiled (`SharedObjects`).
fn compile_c(stage: &Path, sources: &[std::sync::Arc<super::super::files::PackageC>]) -> Result<Vec<PathBuf>, String> {
    let mut objects = Vec::new();
    let shared = SharedObjects::configured()?;
    // The confinement names real paths.
    let stage = &stage.canonicalize().map_err(|e| e.to_string())?;
    for (package_index, source) in sources.iter().enumerate() {
        let directory = stage.join(format!("c-{package_index}"));
        // The compiler writes here only, away from the program's own object.
        let outputs = PathBuf::from(format!("c-{package_index}-objects"));
        fs::create_dir(&directory).and_then(|()| fs::create_dir(stage.join(&outputs))).map_err(|e| e.to_string())?;
        for (name, bytes) in &source.files {
            let path = directory.join(name);
            if let Some(parent) = path.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
            fs::write(path, bytes).map_err(|e| e.to_string())?;
        }
        let flags: Vec<_> = match source.files.iter().find(|(name, _)| name == Path::new("flags")) {
            Some((_, bytes)) => std::str::from_utf8(bytes).map_err(|e| format!("{}: {e}", source.directory.join("flags").display()))?
                .lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).map(str::to_owned).collect(),
            None => Vec::new(),
        };
        if flags.iter().any(|flag| !allowed_c_flag(flag)) {
            return Err(format!("{}: package C flags may only define or undefine uppercase preprocessor names", source.directory.join("flags").display()));
        }
        for (relative, _) in source.files.iter().filter(|(file, _)| file.parent().is_none_or(|parent| parent.as_os_str().is_empty()) && file.extension().is_some_and(|e| e == "c")) {
            let source_path = directory.join(relative);
            let name = relative.file_stem().and_then(|stem| stem.to_str()).unwrap_or("c");
            let staged_name = outputs.join(format!("{name}.o"));
            let staged = stage.join(&staged_name);
            let entry = shared.as_ref().map(|shared| shared.entry(&source.files, relative)).transpose()?;
            if let Some(entry) = &entry && entry.take(&staged)? {
                validate_c_object(&staged, &source.directory.join(relative))?;
                objects.push(staged_name);
                continue;
            }
            let compiled = confine::compiler(&directory, &stage.join(&outputs))
                .map_err(|e| format!("confine the C compiler: {e}"))?
                .args(["-c", "-O2", "-fPIC", "-I"])
                .arg(&directory)
                .args(&flags)
                .arg(&source_path)
                .arg("-o")
                .arg(&staged)
                .output()
                .map_err(|e| format!("start the C compiler: {e}"))?;
            if !compiled.status.success() {
                return Err(format!("{}: the C compiler refused it: {}", source.directory.join(relative).display(), String::from_utf8_lossy(&compiled.stderr).trim()));
            }
            if !fs::symlink_metadata(&staged).is_ok_and(|made| made.is_file()) {
                return Err(format!("{}: the C compiler made no object file", source.directory.join(relative).display()));
            }
            validate_c_object(&staged, &source.directory.join(relative))?;
            if let Some(entry) = &entry { entry.keep(&staged)?; }
            objects.push(staged_name);
        }
    }
    Ok(objects)
}

/// Compiled C that several builds share, in the directory `WITCHY_C_OBJECTS` names. An installer
/// makes one for its own run and removes it. An object is known by the package's files, and
/// not by the C compiler or the system's headers, so a directory must not outlive a change of those.
struct SharedObjects(PathBuf);

/// One object, locked while this build looks for it or makes it: a build that needs the same
/// one waits, and does not compile it too.
struct SharedObject { path: PathBuf, _lock: fs::File }

impl SharedObjects {
    fn configured() -> Result<Option<Self>, String> {
        std::env::var_os("WITCHY_C_OBJECTS").filter(|path| !path.is_empty()).map(|path| Self::at(path.into())).transpose()
    }

    fn at(path: PathBuf) -> Result<Self, String> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: it reads no memory and cannot fail.
        let user = unsafe { libc::geteuid() };
        let private = path.is_absolute() && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && m.uid() == user && m.permissions().mode() & 0o077 == 0);
        if private { Ok(Self(path)) } else { Err(format!("{}: WITCHY_C_OBJECTS must be an absolute directory that only its owner can use", path.display())) }
    }

    fn entry(&self, files: &[(PathBuf, Vec<u8>)], compiled: &Path) -> Result<SharedObject, String> {
        let mut inputs = Vec::new();
        let mut add = |bytes: &[u8]| {
            inputs.extend((bytes.len() as u64).to_le_bytes());
            inputs.extend(bytes);
        };
        add(compiled.as_os_str().as_encoded_bytes());
        for (name, bytes) in files {
            add(name.as_os_str().as_encoded_bytes());
            add(bytes);
        }
        let path = self.0.join(super::super::proof_digest::bytes(&inputs).map_err(|e| e.to_string())?);
        let lock = fs::File::options().create(true).append(true).open(path.with_extension("lock"))
            .and_then(|lock| lock.lock().map(|()| lock)).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(SharedObject { path, _lock: lock })
    }
}

impl SharedObject {
    fn take(&self, to: &Path) -> Result<bool, String> {
        match fs::copy(&self.path, to) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }

    /// The object appears whole or not at all.
    fn keep(&self, from: &Path) -> Result<(), String> {
        let new = self.path.with_extension("new");
        fs::copy(from, &new).and_then(|_| fs::rename(&new, &self.path)).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

fn allowed_c_flag(flag: &str) -> bool {
    let (word, defined) = if let Some(word) = flag.strip_prefix("-D") { (word, true) }
        else if let Some(word) = flag.strip_prefix("-U") { (word, false) }
        else { return false };
    let (name, value) = word.split_once('=').map_or((word, None), |(name, value)| (name, Some(value)));
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else { return false };
    (first.is_ascii_uppercase() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        && value.is_none_or(|value| defined && !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
}

/// A C initializer runs before Rust's `main`, and therefore before launch grants and the
/// process sandbox are installed. The C ABI is call-only: refuse initializer/finalizer sections
/// in every freshly compiled object.
fn validate_c_object(object_path: &Path, source: &Path) -> Result<(), String> {
    use cranelift_object::object::{Object, ObjectSection, ObjectSymbol, SectionFlags, elf, macho};
    let bytes = fs::read(object_path).map_err(|e| e.to_string())?;
    let object = cranelift_object::object::File::parse(bytes.as_slice()).map_err(|e| format!("{}: inspect compiled C: {e}", source.display()))?;
    for symbol in object.symbols() {
        if symbol.is_definition() && matches!(symbol.name_bytes().unwrap_or(&[]), b"main" | b"_main") {
            return Err(format!("{}: package C may not replace the Witchy runtime entrypoint", source.display()));
        }
    }
    for section in object.sections() {
        let name = section.name_bytes().unwrap_or(&[]);
        let initializes = matches!(section.flags(), SectionFlags::Elf { sh_type, .. } if matches!(sh_type,
                elf::SHT_INIT_ARRAY | elf::SHT_FINI_ARRAY | elf::SHT_PREINIT_ARRAY))
            || matches!(section.flags(), SectionFlags::MachO { flags, .. } if matches!(flags.typ(),
                macho::S_MOD_INIT_FUNC_POINTERS | macho::S_MOD_TERM_FUNC_POINTERS | macho::S_INTERPOSING |
                macho::S_THREAD_LOCAL_INIT_FUNCTION_POINTERS | macho::S_INIT_FUNC_OFFSETS));
        if initializes || [b".init" as &[u8], b".fini", b".init_array", b".fini_array", b".preinit_array", b".ctors", b".dtors", b"__mod_init_func", b"__mod_term_func"].contains(&name)
            || [b".init_array." as &[u8], b".fini_array.", b".ctors.", b".dtors."].iter().any(|prefix| name.starts_with(prefix))
        {
            return Err(format!("{}: package C may not initialize or finalize outside a `trusted extern fn` call", source.display()));
        }
    }
    Ok(())
}
