//! Bounded input and atomic single-module publication. A refused compilation
//! never touches an existing output, including its permissions.
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, Ordering}},
};

use super::observed;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// One contiguous segment of the bundled compiler input.
#[derive(Clone, PartialEq)]
pub(super) struct Part {
    pub(super) start: usize, pub(super) path: PathBuf, pub(super) identity: PathBuf,
    /// The text as `include` read it (before imports were rewritten), and the identities of the
    /// files it imports: what the key law's gate checks, so it judges the compiled text, not a
    /// second read of the disk (review round 14: a file rewritten between reads passed).
    pub(super) raw: String, pub(super) imports: Vec<PathBuf>,
    /// The package this file belongs to, when it came in through `import "@name"`: what a policy
    /// names it by (`@name`, and `@name/PATH` for its own files), wherever it is on disk.
    pub(super) edges: Vec<(String, u32)>,
    /// The files its `embed NAME = "path"` lines read.
    pub(super) embeds: Vec<Embed>,
    package: Option<Package>,
}

/// A file a source embeds as text. Its contents are in the bundle, as a constant.
#[derive(Clone, PartialEq)]
pub(super) struct Embed {
    /// The path as the line writes it.
    written: String,
    identity: PathBuf,
    pin: String,
}

impl Part {
    /// Whether this file, or one it embeds, is the file at `path`.
    pub(super) fn reads(&self, path: &Path) -> bool {
        self.identity == path || self.embeds.iter().any(|embed| embed.identity == path)
    }
}

/// A package by name: its first file (what `import "@name"` resolved to) and the directory that
/// file is in, which holds every file of the package.
#[derive(Clone, PartialEq)]
struct Package { name: String, entry: PathBuf, root: PathBuf, requires: Option<Vec<String>>, c: Option<Arc<PackageC>> }

impl Package {
    fn c_digest(&self) -> Option<&str> {
        self.c.as_ref()?.digest.as_deref()
    }
}

/// The complete `c/` tree a package with a `trusted extern fn` supplied to this build.
/// It is attached to every part of that package, by `Arc`, so the build's ordinary snapshot
/// equality covers bytes that are compiled by the system C compiler too.
#[derive(PartialEq)]
pub(super) struct PackageC {
    pub(super) name: String,
    pub(super) directory: PathBuf,
    pub(super) files: Vec<(PathBuf, Vec<u8>)>,
    digest: Option<String>,
}

/// Bundled source. `import "relative.wy"` lines may open a file, before any
/// declaration. Each imported file is included once, before its importer, and
/// is checked exactly like text written in place: an import grants no trust.
/// A file without imports is passed through byte for byte.
pub(super) fn read_source(input: &Path) -> Result<String, String> { Ok(read_bundle(input)?.0) }

pub(super) fn read_bundle(input: &Path) -> Result<(String, Vec<Part>), String> {
    read_bundle_under(input, None)
}

#[derive(Clone, Copy)]
enum BundleScope<'a> {
    Test(&'a Path, Option<&'a CheckoutPackages>),
    Frozen(&'a Path),
}

fn read_bundle_under(input: &Path, scope: Option<BundleScope<'_>>) -> Result<(String, Vec<Part>), String> {
    let (mut text, mut parts, mut seen) = (String::new(), Vec::new(), Vec::new());
    include(input, input, None, scope, &mut text, &mut parts, &mut seen, 0)?;
    attach_c_sources(&mut parts)?;
    Ok((text, parts))
}

/// Disk-cache identity for a consumer of this compiler. Frame the actual import graph,
/// including renamed paths, raw imports, package authority and the adjacent policy.
/// The consumer also keys the compiler bytes, selected toolchain and request options.
pub(super) fn input_key(parts: &[Part], policy: Option<&str>, checker: Option<&str>) -> Result<String, String> {
    let mut data = Vec::new();
    let mut field = |v: &[u8]| {
        data.extend_from_slice(&(v.len() as u64).to_be_bytes());
        data.extend_from_slice(v);
    };
    field(b"witchy.input.v2");
    field(&(parts.len() as u64).to_be_bytes());
    for part in parts {
        field(part.path.as_os_str().as_encoded_bytes());
        field(part.identity.as_os_str().as_encoded_bytes());
        field(part.raw.as_bytes());
        field(&(part.imports.len() as u64).to_be_bytes());
        for path in &part.imports { field(path.as_os_str().as_encoded_bytes()); }
        field(&(part.embeds.len() as u64).to_be_bytes());
        for embed in &part.embeds {
            field(embed.written.as_bytes());
            field(embed.identity.as_os_str().as_encoded_bytes());
            field(embed.pin.as_bytes());
        }
        field(&[u8::from(part.package.is_some())]);
        if let Some(package) = &part.package {
            field(package.name.as_bytes());
            field(package.entry.as_os_str().as_encoded_bytes());
            field(package.root.as_os_str().as_encoded_bytes());
            field(&[u8::from(package.requires.is_some())]);
            if let Some(names) = &package.requires {
                field(&(names.len() as u64).to_be_bytes());
                for name in names { field(name.as_bytes()); }
            }
            field(package.c_digest().unwrap_or_default().as_bytes());
        }
    }
    field(checker.unwrap_or("").as_bytes());
    field(&[u8::from(policy.is_some())]);
    if let Some(policy) = policy { field(policy.as_bytes()); }
    super::proof_digest::bytes(&data).map_err(|e| e.to_string())
}

/// The standard library, shipped inside the compiler: `import console` is `wasm-console.wy`.
/// A bundled name always means this copy, wherever the program is.
pub(super) static STANDARD: &[(&str, &str)] = &[
    ("wasm-prop.wy", include_str!("../../library/wasm-prop.wy")),
    ("wasm-test-runner.wy", include_str!("../../library/wasm-test-runner.wy")),
    ("wasm-testing.wy", include_str!("../../library/wasm-testing.wy")),
    ("wasm-utf.wy", include_str!("../../library/wasm-utf.wy")),
    ("wasm-unicode.wy", include_str!("../../library/wasm-unicode.wy")),
    ("wasm-unicode-data.wy", include_str!("../../library/wasm-unicode-data.wy")),
    ("wasm-entries.wy", include_str!("../../library/wasm-entries.wy")),
    ("wasm-records.wy", include_str!("../../library/wasm-records.wy")),
    ("wasm-bufio.wy", include_str!("../../library/wasm-bufio.wy")),
    ("wasm-bufio-console.wy", include_str!("../../library/wasm-bufio-console.wy")),
    ("wasm-bufio-fs.wy", include_str!("../../library/wasm-bufio-fs.wy")),
    ("wasm-bufio-net.wy", include_str!("../../library/wasm-bufio-net.wy")),
    ("wasm-console.wy", include_str!("../../library/wasm-console.wy")),
    ("wasm-console-bytes.wy", include_str!("../../library/wasm-console-bytes.wy")),
    ("wasm-key-agreement.wy", include_str!("../../library/wasm-key-agreement.wy")),
    ("wasm-certificates.wy", include_str!("../../library/wasm-certificates.wy")),
    ("wasm-crypto.wy", include_str!("../../library/wasm-crypto.wy")),
    ("wasm-deque.wy", include_str!("../../library/wasm-deque.wy")),
    ("wasm-cleanup.wy", include_str!("../../library/wasm-cleanup.wy")),
    ("wasm-scheduler.wy", include_str!("../../library/wasm-scheduler.wy")),
    ("wasm-cores.wy", include_str!("../../library/wasm-cores.wy")),
    ("wasm-task-group.wy", include_str!("../../library/wasm-task-group.wy")),
    ("wasm-shared.wy", include_str!("../../library/wasm-shared.wy")),
    ("wasm-thread.wy", include_str!("../../library/wasm-thread.wy")),
    ("wasm-parallel.wy", include_str!("../../library/wasm-parallel.wy")),
    ("wasm-interior.wy", include_str!("../../library/wasm-interior.wy")),
    ("wasm-counted.wy", include_str!("../../library/wasm-counted.wy")),
    ("wasm-ghost.wy", include_str!("../../library/wasm-ghost.wy")),
    ("wasm-arena.wy", include_str!("../../library/wasm-arena.wy")),
    ("wasm-task-exchange.wy", include_str!("../../library/wasm-task-exchange.wy")),
    ("wasm-thread-channel.wy", include_str!("../../library/wasm-thread-channel.wy")),
    ("wasm-channel.wy", include_str!("../../library/wasm-channel.wy")),
    ("wasm-json-typed.wy", include_str!("../../library/wasm-json-typed.wy")),
    ("wasm-json-reader.wy", include_str!("../../library/wasm-json-reader.wy")),
    ("wasm-http-client.wy", include_str!("../../library/wasm-http-client.wy")),
    ("wasm-http-server.wy", include_str!("../../library/wasm-http-server.wy")),
    ("wasm-encoding.wy", include_str!("../../library/wasm-encoding.wy")),
    ("wasm-args.wy", include_str!("../../library/wasm-args.wy")),
    ("wasm-env.wy", include_str!("../../library/wasm-env.wy")),
    ("wasm-exec.wy", include_str!("../../library/wasm-exec.wy")),
    ("wasm-format.wy", include_str!("../../library/wasm-format.wy")),
    ("wasm-pointer-format.wy", include_str!("../../library/wasm-pointer-format.wy")),
    ("wasm-fs.wy", include_str!("../../library/wasm-fs.wy")),
    ("wasm-async-fs.wy", include_str!("../../library/wasm-async-fs.wy")),
    ("wasm-word.wy", include_str!("../../library/wasm-word.wy")),
    ("wasm-simd.wy", include_str!("../../library/wasm-simd.wy")),
    ("wasm-foldhash.wy", include_str!("../../library/wasm-foldhash.wy")),
    ("wasm-hash.wy", include_str!("../../library/wasm-hash.wy")),
    ("wasm-hashmap.wy", include_str!("../../library/wasm-hashmap.wy")),
    ("wasm-grouped-hashmap.wy", include_str!("../../library/wasm-grouped-hashmap.wy")),
    ("wasm-keymap.wy", include_str!("../../library/wasm-keymap.wy")),
    ("wasm-graph.wy", include_str!("../../library/wasm-graph.wy")),
    ("wasm-pool.wy", include_str!("../../library/wasm-pool.wy")),
    ("wasm-heap.wy", include_str!("../../library/wasm-heap.wy")),
    ("wasm-big.wy", include_str!("../../library/wasm-big.wy")),
    ("wasm-int.wy", include_str!("../../library/wasm-int.wy")),
    ("wasm-iter.wy", include_str!("../../library/wasm-iter.wy")),
    ("wasm-float.wy", include_str!("../../library/wasm-float.wy")),
    ("wasm-json-tree.wy", include_str!("../../library/wasm-json-tree.wy")),
    ("wasm-json-sorted.wy", include_str!("../../library/wasm-json-sorted.wy")),
    ("wasm-json-strings.wy", include_str!("../../library/wasm-json-strings.wy")),
    ("wasm-json.wy", include_str!("../../library/wasm-json.wy")),
    ("wasm-cell-list.wy", include_str!("../../library/wasm-cell-list.wy")),
    ("wasm-cell.wy", include_str!("../../library/wasm-cell.wy")),
    ("wasm-pointer-list.wy", include_str!("../../library/wasm-pointer-list.wy")),
    ("wasm-list.wy", include_str!("../../library/wasm-list.wy")),
    ("wasm-net.wy", include_str!("../../library/wasm-net.wy")),
    ("wasm-option.wy", include_str!("../../library/wasm-option.wy")),
    ("wasm-query.wy", include_str!("../../library/wasm-query.wy")),
    ("wasm-http-framing.wy", include_str!("../../library/wasm-http-framing.wy")),
    ("wasm-http-head.wy", include_str!("../../library/wasm-http-head.wy")),
    ("wasm-https.wy", include_str!("../../library/wasm-https.wy")),
    ("wasm-https-client.wy", include_str!("../../library/wasm-https-client.wy")),
    ("wasm-https-fs.wy", include_str!("../../library/wasm-https-fs.wy")),
    ("wasm-http.wy", include_str!("../../library/wasm-http.wy")),
    ("wasm-rand.wy", include_str!("../../library/wasm-rand.wy")),
    ("wasm-replace.wy", include_str!("../../library/wasm-replace.wy")),
    ("wasm-result.wy", include_str!("../../library/wasm-result.wy")),
    ("wasm-local-service.wy", include_str!("../../library/wasm-local-service.wy")),
    ("wasm-mldsa-signer.wy", include_str!("../../library/wasm-mldsa-signer.wy")),
    ("wasm-secret.wy", include_str!("../../library/wasm-secret.wy")),
    ("wasm-slots.wy", include_str!("../../library/wasm-slots.wy")),
    ("wasm-sort.wy", include_str!("../../library/wasm-sort.wy")),
    ("wasm-ops.wy", include_str!("../../library/wasm-ops.wy")),
    ("wasm-order.wy", include_str!("../../library/wasm-order.wy")),
    ("wasm-convert.wy", include_str!("../../library/wasm-convert.wy")),
    ("wasm-btree.wy", include_str!("../../library/wasm-btree.wy")),
    ("wasm-hashset.wy", include_str!("../../library/wasm-hashset.wy")),
    ("wasm-math.wy", include_str!("../../library/wasm-math.wy")),
    ("wasm-path.wy", include_str!("../../library/wasm-path.wy")),
    ("wasm-address.wy", include_str!("../../library/wasm-address.wy")),
    ("wasm-time.wy", include_str!("../../library/wasm-time.wy")),
    ("wasm-tls-certificates.wy", include_str!("../../library/tls/certificates.wy")),
    ("wasm-tls-client-auth.wy", include_str!("../../library/tls/client_auth.wy")),
    ("wasm-tls-client-exchange.wy", include_str!("../../library/tls/client_exchange.wy")),
    ("wasm-tls-client-flight.wy", include_str!("../../library/tls/client_flight.wy")),
    ("wasm-tls-client-hello.wy", include_str!("../../library/tls/client_hello.wy")),
    ("wasm-tls-extensions.wy", include_str!("../../library/tls/extensions.wy")),
    ("wasm-tls-hello.wy", include_str!("../../library/tls/hello.wy")),
    ("wasm-tls.wy", include_str!("../../library/tls/session.wy")),
    ("wasm-tls-transport.wy", include_str!("../../library/tls/transport.wy")),
    ("wasm-tls-trust-pem.wy", include_str!("../../library/tls/trust_pem.wy")),
    ("wasm-tls-server-auth.wy", include_str!("../../library/tls/server_auth.wy")),
    ("wasm-tls-server-socket.wy", include_str!("../../library/tls/server_socket.wy")),
    ("wasm-tls-p384.wy", include_str!("../../library/tls/p384.wy")),
    ("wasm-tls-kdf.wy", include_str!("../../library/tls/kdf.wy")),
    ("wasm-tls-key-schedule.wy", include_str!("../../library/tls/key_schedule.wy")),
    ("wasm-tls-record.wy", include_str!("../../library/tls/record.wy")),
    ("wasm-span.wy", include_str!("../../library/wasm-span.wy")),
    ("wasm-string.wy", include_str!("../../library/wasm-string.wy")),
    ("wasm-tasks.wy", include_str!("../../library/wasm-tasks.wy")),
    ("wasm-text.wy", include_str!("../../library/wasm-text.wy")),
    ("wasm-url.wy", include_str!("../../library/wasm-url.wy")),
    ("wasm-vec.wy", super::VECTOR_LIBRARY),
    ("wasm-vec-text.wy", include_str!("../../library/wasm-vec-text.wy")),
];
/// Where the standard modules appear to be, in diagnostics and file identities.
const STANDARD_ROOT: &str = "<standard>";

/// Build the same bundle as an empty client importing one shipped file.
/// The only roots come from STANDARD. Never consult project files, manifests
/// or the working directory when preparing toolchain data.
pub(super) fn standard_client(file: &str) -> Result<(String, Vec<usize>), String> {
    let root = Path::new(STANDARD_ROOT).join(file);
    let name = module_name(&root).filter(|_| standard(&root).is_some())
        .ok_or_else(|| format!("unknown standard module {file}"))?;
    let mut source = String::new();
    let mut parts = Vec::new();
    let mut seen = vec![(root.clone(), None)];
    include(&root, &root, None, None, &mut source, &mut parts, &mut seen, 1)?;
    let mut starts = starts(&parts);
    starts.push(source.len());
    source.push_str(&format!("import {name} {} 1\n\nfn main():\n    return\n", parts.len() - 1));
    Ok((source, starts))
}
/// The standard module that declares a public type of this name, as `import` names it
/// (`HashMap` -> `hashmap`): for a refusal of an unknown type. Read only on that path.
pub(super) fn module_declaring_type(name: &str) -> Option<String> {
    STANDARD.iter().find_map(|(file, source)| {
        let declares = source.lines().any(|line| {
            let rest = line.strip_prefix("pub sealed type ").or_else(|| line.strip_prefix("pub type ")).or_else(|| line.strip_prefix("pub trait "));
            rest.is_some_and(|rest| rest.strip_prefix(name).is_some_and(|after| after.starts_with([':', '<', ' ', '='])))
        });
        declares.then(|| file.trim_start_matches("wasm-").trim_end_matches(".wy").replace('-', "_"))
    })
}

/// A declaration without the words that may stand before its `fn`.
fn unmarked(mut rest: &str) -> &str {
    for word in ["const ", "pure ", "nopanic ", "tailrec "] { rest = rest.strip_prefix(word).unwrap_or(rest); }
    rest
}

/// The standard module that declares a public free function of this name (`sort` -> `sort`).
pub(super) fn module_declaring_function(name: &str) -> Option<String> {
    STANDARD.iter().find_map(|(file, source)| {
        // `pub fn name(`, with `const`, `pure` and `nopanic` between where the function is one.
        let declares = source.lines().any(|line| line.strip_prefix("pub ")
            .map(unmarked)
            .and_then(|rest| rest.strip_prefix("fn "))
            .is_some_and(|rest| rest.strip_prefix(name).is_some_and(|after| after.starts_with(['(', '<']))));
        declares.then(|| file.trim_start_matches("wasm-").trim_end_matches(".wy").replace('-', "_"))
    })
}

/// The standard module whose `impl` of a type (its own, or a trait's for it) holds a method of
/// this name (`String`, `find_text` -> `text`; `U64`, `min` -> `int`).
/// Whether the standard library gives `method` to exactly the type `owner` (`Dir<Write>`), as
/// written after `impl`: what a refusal reads to say a value granted for reading cannot write.
pub(super) fn standard_impl_has(owner: &str, method: &str) -> bool {
    STANDARD.iter().any(|(_, source)| {
        let mut inside = false;
        source.lines().any(|line| {
            if let Some(rest) = line.strip_prefix("impl ") { inside = rest.trim_end_matches(':') == owner; return false; }
            if !line.starts_with(' ') && !line.is_empty() && !line.starts_with("//") { inside = false; }
            inside && line.strip_prefix("    pub ").map(unmarked).and_then(|rest| rest.strip_prefix("fn ")).is_some_and(|rest| rest.strip_prefix(method).is_some_and(|after| after.starts_with(['(', '<'])))
        })
    })
}
pub(super) fn module_declaring_method(owner: &str, method: &str) -> Option<String> {
    STANDARD.iter().find_map(|(file, source)| {
        let mut inside = false;
        let found = source.lines().any(|line| {
            if let Some(rest) = line.strip_prefix("impl") {
                // `impl T:`, `impl<A> T<A>:`, `impl Trait for T:`: the type after `for`, or after `impl`.
                let rest = rest.trim_end_matches(':');
                let rest = if rest.starts_with('<') { rest.split_once("> ").map(|(_, r)| r).unwrap_or("") } else { rest.trim_start() };
                let target = rest.rsplit(" for ").next().unwrap_or(rest);
                inside = target.split('<').next().is_some_and(|name| name.trim() == owner);
                return false;
            }
            if !line.starts_with(' ') && !line.is_empty() && !line.starts_with("//") { inside = false; }
            inside && line.trim_start().strip_prefix("pub ").map(unmarked)
                .and_then(|rest| rest.strip_prefix("fn ")).or_else(|| line.strip_prefix("    ").map(unmarked).and_then(|rest| rest.strip_prefix("fn ")))
                .is_some_and(|rest| rest.strip_prefix(method).is_some_and(|after| after.starts_with(['(', '<'])))
        });
        found.then(|| file.trim_start_matches("wasm-").trim_end_matches(".wy").replace('-', "_"))
    })
}

fn standard(path: &Path) -> Option<&'static str> {
    let name = path.strip_prefix(STANDARD_ROOT).ok()?.to_str()?;
    STANDARD.iter().find(|(file, _)| *file == name).map(|(_, text)| *text)
}

/// Whether a file's text in the bundle is a standard module's as `include` writes it: every line
/// the shipped file's, except the header's imports, which `include` rewrites to positions in
/// the bundle, and each of those names a standard module (`import NAME FILE 1`).
/// (proof_reach.rs: what may be left unproved when nothing emitted reaches it.)
pub(super) fn standard_text(bundled: &str) -> bool {
    let rewritten = |line: &str| line.strip_prefix("import ").is_some_and(|rest| {
        let words: Vec<&str> = rest.split_whitespace().collect();
        words.len() == 3 && words[1].bytes().all(|b| b.is_ascii_digit()) && words[2] == "1"
    });
    STANDARD.iter().any(|(_, text)| {
        let (mut ours, mut shipped) = (bundled.lines(), text.lines());
        loop {
            match (ours.next(), shipped.next()) {
                (None, None) => return true,
                (Some(a), Some(b)) if a == b || (b.starts_with("import ") && rewritten(a)) => continue,
                _ => return false,
            }
        }
    })
}

/// Whether a file's text in the bundle is a shipped file's, however it was imported: every line
/// the shipped file's, except its imports, which `include` rewrites to positions in the bundle
/// (`import NAME FILE KIND` for one imported by name, `import FILE` by path). A file imported by
/// path counts as well as one imported by name: the parser lets such a file state
/// `impl StableDeref` (OWNERSHIP-DESIGN §8).
pub(super) fn shipped_text(bundled: &str) -> bool {
    let number = |word: &&str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
    let rewritten = |line: &str| line.strip_prefix("import ").is_some_and(|rest| {
        let words: Vec<&str> = rest.split_whitespace().collect();
        (words.len() == 1 && number(&words[0])) || (words.len() == 3 && number(&words[1]) && number(&words[2]))
    });
    STANDARD.iter().any(|(_, text)| {
        let (mut ours, mut shipped) = (bundled.lines(), text.lines());
        loop {
            match (ours.next(), shipped.next()) {
                (None, None) => return true,
                (Some(a), Some(b)) if a == b || (b.starts_with("import ") && rewritten(a)) => continue,
                _ => return false,
            }
        }
    })
}

/// Whether a bundled part is the standard library's file: the bundled copy, or a file whose
/// resolved name (its identity: symlinks and case followed) is a standard file's and whose text,
/// as it was read for the build, is exactly that file's.
impl Part {
    pub(super) fn standard_module(&self, name: &str) -> bool {
        self.path == Path::new(STANDARD_ROOT).join(format!("wasm-{}.wy", name.replace('_', "-")))
            && standard(&self.path).is_some()
    }
    /// Whether this is the entry of a package with C code: files in `c/`, or a file of the
    /// package (`declaring`, by root) that declares a C function. A declaration with no file
    /// behind it still calls whatever the system's libraries have by that name.
    fn has_c(&self, declaring: &std::collections::BTreeSet<&Path>) -> bool {
        self.package.as_ref().is_some_and(|package| package.entry == self.identity
            && (package.c_digest().is_some() || declaring.contains(package.root.as_path())))
    }
    /// Whether this package file could make `has_c` true, asked before anything is parsed: the
    /// word is in every declaration of a C function, and in other text that costs only time.
    pub(super) fn may_have_c(&self) -> bool {
        self.package.as_ref().is_some_and(|package| package.c_digest().is_some() || self.raw.contains("extern"))
    }
    pub(super) fn package_name(&self) -> Option<&str> { self.package.as_ref().map(|p| p.name.as_str()) }
    pub(super) fn local(&self) -> bool { self.package.is_none() && standard(&self.path).is_none() }
}
/// `caps::file_uses` of a bundle, with the packages whose C code it takes.
pub(super) fn uses(logical: &super::logical_body::Program, main_parameters: usize, parts: &[Part], base: &Path) -> Vec<super::caps::FileUse> {
    let mut uses = super::caps::file_uses(logical, main_parameters, &names(parts, base));
    // Read from the checked bodies, so no spelling of the declaration is missed.
    let declaring = logical.functions.iter().filter(|f| super::logical_visit::calls_foreign(&f.body))
        .filter_map(|f| parts.get(f.module as usize)?.package.as_ref().map(|package| package.root.as_path())).collect();
    for (used, part) in uses.iter_mut().zip(parts) { used.c = part.has_c(&declaring); }
    uses
}
fn declares_c(part: &Part) -> bool {
    part.raw.lines().any(|line| {
        let line = line.trim_start();
        line.strip_prefix("pub ").unwrap_or(line).starts_with("trusted extern fn ")
    })
}

fn witchy_source_name(path: &Path) -> Option<&str> {
    path.to_str().filter(|name| name.ends_with(".wy") && !name.contains(['\n', '\r', '\0']))
}

/// A directory named c/ can just hold Witchy modules. Once it has other inputs,
/// pin the entire tree, including any Witchy files visible to the C compiler.
fn c_tree_digest(files: &mut [(PathBuf, Vec<u8>)]) -> Result<Option<String>, String> {
    if files.iter().all(|(name, _)| witchy_source_name(name).is_some()) { return Ok(None); }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut bytes = Vec::new();
    for (name, contents) in files.iter() {
        bytes.extend_from_slice(&(name.as_os_str().as_encoded_bytes().len() as u64).to_be_bytes());
        bytes.extend_from_slice(name.as_os_str().as_encoded_bytes());
        bytes.extend_from_slice(&(contents.len() as u64).to_be_bytes());
        bytes.extend_from_slice(contents);
    }
    super::proof_digest::pin(&bytes).map(Some).map_err(|e| e.to_string())
}

fn package_c_pin(source: &str, c: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"witchy.package-c.v1\0");
    bytes.extend_from_slice(&(source.len() as u64).to_be_bytes());
    bytes.extend_from_slice(source.as_bytes());
    bytes.extend_from_slice(&(c.len() as u64).to_be_bytes());
    bytes.extend_from_slice(c.as_bytes());
    super::proof_digest::pin(&bytes).map_err(|e| e.to_string())
}

/// `embed NAME = "path"`, without its line ending. None for any other line.
fn embed_line(line: &str) -> Option<Result<(&str, &str), &'static str>> {
    let rest = line.strip_prefix("embed ")?;
    let parsed = rest.split_once(" = \"").and_then(|(name, path)| Some((name, path.strip_suffix('"')?)));
    Some(match parsed {
        Some((name, path)) if name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !path.is_empty() && !path.contains(['"', '\\', '\0']) => Ok((name, path)),
        _ => Err("an embedded file is written `embed NAME = \"relative/path\"`"),
    })
}

/// A line that can come before a file's `embed` lines, or between them.
fn header_line(line: &str) -> bool {
    line.is_empty() || line.starts_with("//") || line.starts_with("from ") || line.starts_with("import ") || line.starts_with("embed ")
}

/// The paths a source embeds, as written.
fn embedded_paths(source: &str) -> impl Iterator<Item = &str> {
    source.lines().map(str::trim_end).take_while(|line| header_line(line))
        .filter_map(|line| embed_line(line)?.ok().map(|(_, path)| path))
}

/// The constant an `embed` line stands for, on one line. The name keeps its column: `embed `
/// and `const ` have the same width.
fn embedded_constant(name: &str, contents: &str) -> Result<String, &'static str> {
    let mut line = String::with_capacity(contents.len() + contents.len() / 16 + name.len() + 32);
    line.push_str(&format!("const {name}: &'static str = \""));
    for c in contents.chars() {
        match c {
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            '\0' => line.push_str("\\0"),
            '\\' => line.push_str("\\\\"),
            '"' => line.push_str("\\\""),
            '$' => line.push_str("\\$"),
            crate::lexer::ESCAPED_DOLLAR => return Err("it contains U+FDD0, which text in a program cannot hold"),
            c => line.push(c),
        }
    }
    line.push('"');
    Ok(line)
}

/// A source's pin together with what it embeds. A source with no embeds keeps its own.
fn embedding_pin<'a>(source: String, embeds: impl ExactSizeIterator<Item = (&'a str, &'a str)>) -> Result<String, String> {
    if embeds.len() == 0 { return Ok(source); }
    let mut bytes = b"witchy.embeds.v1\0".to_vec();
    let mut field = |text: &str| {
        bytes.extend_from_slice(&(text.len() as u64).to_be_bytes());
        bytes.extend_from_slice(text.as_bytes());
    };
    field(&source);
    for (written, pin) in embeds { field(written); field(pin); }
    super::proof_digest::pin(&bytes).map_err(|e| e.to_string())
}

/// Whether a path written in the file at `from` leaves `base`, goes through a symbolic link or
/// enters another project.
fn crosses(from: &Path, relative: &str, base: &Path) -> bool {
    // Imports above checked every step of the importer's own path, so its
    // `..` may be resolved by name: `tests/../review` is `review`.
    let mut walk = PathBuf::new();
    for component in from.parent().unwrap_or(Path::new("")).components() {
        if component == std::path::Component::ParentDir { walk.pop(); } else { walk.push(component); }
    }
    if Path::new(relative).is_absolute() { return true; }
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::Normal(name) => walk.push(name),
            std::path::Component::ParentDir if walk != base => { walk.pop(); }
            std::path::Component::CurDir => (),
            _ => return true,
        }
        if observed::kind(&walk).is_symlink() || (walk != base && observed::kind(&walk.join("witchy.toml")).exists()) { return true; }
    }
    false
}

/// Read the file an `embed` line of `path` names, held to the same owner as an import.
fn read_embed(path: &Path, written: &str, owner: Option<&Package>, scope: Option<BundleScope<'_>>) -> Result<(Embed, String), String> {
    if Path::new(written).is_absolute() { return Err("the path is relative to the file that embeds it".into()); }
    let target = path.parent().unwrap_or(Path::new(".")).join(written);
    let identity = observed::canonicalize(&target).map_err(|e| e.to_string())?;
    if let Some(owner) = owner && !identity.starts_with(&owner.root) {
        return Err(format!("package @{} may embed only files in its own directory", owner.name));
    }
    if let Some(BundleScope::Test(root, _) | BundleScope::Frozen(root)) = scope {
        let base = owner.map_or(root, |p| p.root.as_path());
        let foreign = matches!(scope, Some(BundleScope::Test(_, Some(packages))) if owner.is_none()
            && packages.0.values().any(|package| package.entry.parent().is_some_and(|dir| identity.starts_with(dir))));
        if foreign || crosses(path, written, base) || !identity.starts_with(base) {
            return Err("it crosses its resolved owner or a symbolic link".into());
        }
    }
    let bytes = super::read_control_bytes(&target, super::MAX_PROGRAM_BYTES, "an embedded file", true)?;
    let pin = super::proof_digest::pin(&bytes).map_err(|e| e.to_string())?;
    let contents = String::from_utf8(bytes).map_err(|_| "an embedded file is UTF-8 text")?;
    Ok((Embed { written: written.into(), identity, pin }, contents))
}

const MAX_PACKAGE_C_BYTES: usize = 32 << 20;

fn read_c_tree(root: &Path, name: &str) -> Result<Arc<PackageC>, String> {
    const ENTRIES: usize = 512;
    fn visit(directory: &Path, relative: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>, bytes: &mut usize, depth: usize) -> Result<(), String> {
        if depth > 8 { return Err("package C tree exceeds its depth limit".into()); }
        let here = directory.join(relative);
        let metadata = fs::symlink_metadata(&here).map_err(|e| format!("{}: the package's C code: {e}", here.display()))?;
        if !metadata.is_dir() { return Err(format!("{}: the package's C code is in a directory", here.display())); }
        let mut children = fs::read_dir(&here).map_err(|e| format!("{}: the package's C code: {e}", here.display()))?
            .map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<Vec<_>>>().map_err(|e| e.to_string())?;
        children.sort();
        for path in children {
            if files.len() >= ENTRIES { return Err("package C tree exceeds its file limit".into()); }
            let leaf = path.file_name().ok_or("invalid package C path")?;
            let next = relative.join(leaf);
            let kind = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if kind.is_dir() {
                visit(directory, &next, files, bytes, depth + 1)?;
                continue;
            }
            let left = MAX_PACKAGE_C_BYTES.checked_sub(*bytes).ok_or("package C tree exceeds 32768 KiB")?;
            let contents = super::read_control_bytes(&path, left, "a package C file", true)?;
            *bytes += contents.len();
            files.push((next, contents));
        }
        Ok(())
    }
    let directory = root.join("c");
    let mut files = Vec::new();
    let mut bytes = 0;
    visit(&directory, Path::new(""), &mut files, &mut bytes, 0)?;
    let digest = c_tree_digest(&mut files)?;
    Ok(Arc::new(PackageC { name: name.to_owned(), directory, files, digest }))
}

/// Attach the package C input before checking, so its policy digest and the build snapshot hold
/// the same bytes that the linker will compile. An imported but unreachable declaration is
/// still snapshotted, but it is not linked.
fn attach_c_sources(parts: &mut [Part]) -> Result<(), String> {
    let mut sources = Vec::<(PathBuf, Arc<PackageC>)>::new();
    for package in parts.iter().filter_map(|part| part.package.as_ref()) {
        if sources.iter().any(|(root, _)| root == &package.root) { continue; }
        let directory = package.root.join("c");
        let has_tree = fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.is_dir());
        let declares = parts.iter().any(|part| part.package.as_ref().is_some_and(|owner| owner.root == package.root) && declares_c(part));
        if has_tree || declares { sources.push((package.root.clone(), read_c_tree(&package.root, &package.name)?)); }
    }
    for part in parts {
        let Some(package) = &mut part.package else { continue };
        if let Some((_, c)) = sources.iter().find(|(root, _)| root == &package.root) {
            package.c = Some(c.clone());
        }
    }
    Ok(())
}

/// The snapshotted C trees which own the reached foreign declarations.
pub(super) fn c_sources(parts: &[Part], modules: &std::collections::BTreeSet<u32>) -> Result<Vec<Arc<PackageC>>, String> {
    let mut sources = Vec::new();
    for module in modules {
        let part = parts.get(*module as usize).ok_or("a reached C function has no source module")?;
        let package = part.package.as_ref().ok_or("a `trusted extern fn` is declared in a package, whose `c/` directory holds its C code")?;
        let c = package.c.as_ref().ok_or("a reached C function has no package C snapshot")?;
        if !sources.iter().any(|found: &Arc<PackageC>| found.name == c.name) { sources.push(c.clone()); }
    }
    Ok(sources)
}

fn library_part(part: &Part) -> bool {
    if standard(&part.path).is_some() { return true; }
    let Some(name) = part.identity.file_name().and_then(|n| n.to_str()) else { return false };
    STANDARD.iter().any(|(file, text)| *file == name && part.raw == *text)
}

/// The name a file is qualified by: its stem, and a standard module's name without `wasm-`.
fn module_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let name = if path.starts_with(STANDARD_ROOT) { stem.strip_prefix("wasm-")?.replace('-', "_") } else { stem.to_string() };
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    plain.then_some(name)
}

/// Where package `name` is, from `PROGRAM.packages` beside the program: lines `name: path` or
/// `name VERSION: path` (the version is a label for readers; review is the policy's digests),
/// `#` comments, paths relative to the list. A line may end `; requires a b`: the packages this
/// one may import by name, none for `; requires` alone. Without it, any of the list's.
fn package(program: &Path, name: &str) -> Result<(PathBuf, Option<Vec<String>>), String> {
    let list = program.with_extension("packages");
    let text = fs::read_to_string(&list).map_err(|_| format!("no package list {} names packages", list.display()))?;
    observed::contents(&list, Some(text.as_bytes()));
    for (number, line) in text.lines().enumerate() {
        if let Some((listed, _, target)) = package_row(&list, number, line)? && listed == name {
            return package_target(&list, number, target);
        }
    }
    Err(format!("{} lists no package of that name", list.display()))
}

type PackageRow<'a> = (&'a str, Option<&'a str>, &'a str);

fn package_row<'a>(list: &Path, number: usize, line: &'a str) -> Result<Option<PackageRow<'a>>, String> {
    let line = line.split('#').next().unwrap_or("").trim();
    if line.is_empty() { return Ok(None); }
    let malformed = || format!("{} line {}: `name: path` or `name VERSION: path`", list.display(), number + 1);
    let (head, target) = line.split_once(':').ok_or_else(malformed)?;
    let mut words = head.split_whitespace();
    let name = words.next().ok_or_else(malformed)?;
    let version = words.next();
    if words.next().is_some() { return Err(malformed()); }
    Ok(Some((name, version, target)))
}

fn package_target(list: &Path, number: usize, target: &str) -> Result<(PathBuf, Option<Vec<String>>), String> {
    let (target, requires) = match target.split_once(';') {
        Some((target, clause)) => {
            let mut words = clause.split_whitespace();
            if words.next() != Some("requires") {
                return Err(format!("{} line {}: after the path, `; requires NAME...`", list.display(), number + 1));
            }
            (target, Some(words.map(str::to_string).collect()))
        }
        None => (target, None),
    };
    let target = target.trim();
    if target.is_empty() { return Err(format!("{} line {}: no path", list.display(), number + 1)); }
    Ok((super::beside(list).join(target), requires))
}

#[derive(Clone, PartialEq, Eq)]
struct CheckoutPackage {
    entry: PathBuf,
    version: Option<String>,
    requires: Vec<String>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct CheckoutPackages(BTreeMap<String, CheckoutPackage>);

impl CheckoutPackages {
    pub(super) fn merge(&mut self, additional: Self, root: &Path) -> Result<(), String> {
        for (name, package) in additional.0 {
            if let Some(previous) = self.0.get(&name) {
                if previous != &package {
                    return Err(format!("conflicting local dependency identity: {name}"));
                }
            } else {
                self.0.insert(name, package);
            }
        }
        if self.0.len() > 64 { return Err("too many local dependency roots".into()); }
        let mut owners: Vec<&Path> = Vec::new();
        for package in self.0.values() {
            let owner = package.entry.parent().ok_or("dependency entry needs a directory")?;
            if root.starts_with(owner) || owners.iter().any(|other| owner.starts_with(other) || other.starts_with(owner)) {
                return Err("overlapping local package owners".into());
            }
            owners.push(owner);
        }
        Ok(())
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

/// The operator reviews each listed checkout, including packages the source
/// does not use yet. Keep the listing and its policy bound through the build.
#[derive(PartialEq, Eq)]
pub(super) struct CheckoutReview {
    listing: Option<String>,
    policy: Option<String>,
}

impl CheckoutReview {
    pub(super) fn read(entry: &Path) -> Result<Self, String> {
        Self::read_with_inherited(entry, std::iter::empty())
    }

    pub(super) fn read_with_inherited<'a>(entry: &Path, inherited: impl Iterator<Item = &'a str>) -> Result<Self, String> {
        const LIMIT: usize = 32 << 20;
        let read = |path: &Path| {
            match fs::metadata(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    observed::contents(path, None);
                    Ok(None)
                }
                Err(error) => Err(format!("{}: {error}", path.display())),
                Ok(_) => {
                    let bytes = super::read_control_bytes(path, LIMIT, "a checkout control file", false)?;
                    String::from_utf8(bytes).map(Some).map_err(|error| format!("{}: {error}", path.display()))
                }
            }
        };
        let listing = read(&entry.with_extension("packages"))?;
        let mut inherited = inherited.peekable();
        if listing.is_none() && inherited.peek().is_none() {
            return Ok(Self { listing, policy: None });
        }
        let path = entry.with_extension("policy");
        let policy = read(&path)?.ok_or_else(|| format!(
            "{} is required to review local checkout dependencies", path.display(),
        ))?;
        let names = listing.as_deref().unwrap_or("").lines().filter_map(|line| {
            let (head, _) = line.split('#').next()?.split_once(':')?;
            head.split_whitespace().next()
        });
        super::caps::check_checkout_coverage(&policy, names, inherited).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self { listing, policy: Some(policy) })
    }

    pub(super) fn packages(&self, entry: &Path) -> Result<CheckoutPackages, String> {
        let list = entry.with_extension("packages");
        let mut packages = BTreeMap::new();
        for (number, line) in self.listing.as_deref().unwrap_or("").lines().enumerate() {
            let Some((name, version, target)) = package_row(&list, number, line)? else { continue; };
            if !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || name.len() > 64
                || !name.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            {
                return Err(format!("{} line {}: invalid checkout package name", list.display(), number + 1));
            }
            let (source, requires) = package_target(&list, number, target)?;
            if source.ancestors().any(|path| observed::kind(path).is_symlink()) {
                return Err(format!("{}: local package path contains a symbolic link", source.display()));
            }
            let entry = observed::canonicalize(&source).map_err(|error| format!("{}: {error}", source.display()))?;
            if package_test_member(&entry) {
                return Err("a local dependency entry cannot be a package test member".into());
            }
            let package = CheckoutPackage { entry, version: version.map(str::to_owned), requires: requires.unwrap_or_default() };
            if packages.insert(name.to_owned(), package).is_some() {
                return Err(format!("{} line {}: duplicate checkout package {name}", list.display(), number + 1));
            }
        }
        Ok(CheckoutPackages(packages))
    }

    pub(super) fn check_current(&self, entry: &Path) -> Result<(), String> {
        if Self::read(entry)? != *self {
            return Err("checkout package listing or policy changed during checking".into());
        }
        Ok(())
    }

    pub(super) fn check_policy_snapshot(&self, snapshot: &BuildInput) -> Result<(), String> {
        if self.policy.is_some() && self.policy != snapshot.policy {
            return Err("checkout policy changed during checking".into());
        }
        Ok(())
    }

    pub(super) fn check_release_inventory(&self, entry: &Path, digests: &[(String, String)]) -> Result<(), String> {
        let path = entry.with_extension("policy");
        let policy = self.policy.as_deref().ok_or_else(|| format!("{} must review the frozen releases", path.display()))?;
        let violations = super::caps::check_release_digests(digests, policy)?;
        if !violations.is_empty() {
            return Err(format!("{}: {}", path.display(), violations.join("; ")));
        }
        Ok(())
    }
}

fn package_test_member(entry: &Path) -> bool {
    entry.ancestors().skip(1).find(|path| observed::kind(&path.join("witchy.toml")).is_file())
        .is_some_and(|owner| observed::kind(&owner.join("test.wy")).is_file()
            && (entry == owner.join("test.wy") || entry.starts_with(owner.join("tests"))))
}

/// Walk the private tree populated by the frozen-release resolver. The generated
/// list identifies even the packages that never enter the consumer's import graph.
pub(super) fn frozen_release_digests(program: &Path) -> Result<Vec<(String, String)>, String> {
    // The maximum output accepted from the native resolver.
    const LIST_LIMIT: usize = 64 << 20;
    let listing = program.with_extension("packages");
    let read = |e: std::io::Error| format!("{}: {e}", listing.display());
    let mut text = String::new();
    File::open(&listing).and_then(|file| file.take(LIST_LIMIT as u64 + 1).read_to_string(&mut text)).map_err(read)?;
    if text.is_empty() || text.len() > LIST_LIMIT { return Err("invalid frozen package list size".into()); }
    let parent = listing.parent().unwrap_or_else(|| Path::new("."));
    let mut names = std::collections::BTreeSet::new();
    let mut digests = Vec::new();
    for line in text.lines() {
        let Some((head, tail)) = line.split_once(": ") else { return Err("invalid frozen package list row".into()); };
        let Some((name, version)) = head.split_once(' ') else { return Err("invalid frozen package coordinate".into()); };
        if name.len() > 64 || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || version.is_empty() || version.contains(char::is_whitespace) || !names.insert(name)
        {
            return Err("invalid or repeated frozen package coordinate".into());
        }
        let Some((path, _)) = tail.split_once(" ; requires") else { return Err("missing frozen package requirements".into()); };
        let (packages, path) = if path.starts_with(".grimoire-deps.") {
            let Some((dir, path)) = path.split_once('/') else { return Err("invalid frozen package directory".into()); };
            let suffix = &dir[".grimoire-deps.".len()..];
            if suffix.len() != 6 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err("invalid frozen package directory".into());
            }
            let parent = parent.join(dir);
            require_release_dir(&parent)?;
            (parent.join("packages"), path)
        } else {
            (parent.join("packages"), path)
        };
        require_release_dir(&packages)?;
        let Some(entry) = path.strip_prefix(&format!("packages/{name}/files/")) else { return Err("invalid frozen package entry".into()); };
        let entry = Path::new(entry);
        if entry.as_os_str().is_empty() || entry.components().any(|part| !matches!(part, std::path::Component::Normal(_))) {
            return Err("invalid frozen package entry path".into());
        }
        let location = packages.join(name);
        require_release_dir(&location)?;
        let root = location.join("files");
        require_release_dir(&root)?;
        let mut scan = ReleaseScan {
            root: &root, entry, name, found: false, entries: 0,
            source_left: 1 << 20, c_left: MAX_PACKAGE_C_BYTES as u64, c_files: Vec::new(),
            sources: Vec::new(), pins: BTreeMap::new(), data: Default::default(),
        };
        scan.visit(Path::new(""), 0)?;
        scan.finish(&mut digests)?;
        if !scan.found { return Err(format!("@{name} is missing its staged entry")); }
        if let Some(c) = c_tree_digest(&mut scan.c_files)? {
            let entry = digests.iter_mut().find(|(alias, _)| alias == &format!("@{name}"))
                .ok_or_else(|| format!("@{name} is missing its staged entry"))?;
            entry.1 = package_c_pin(&entry.1, &c)?;
        }
    }
    digests.sort_unstable();
    Ok(digests)
}

fn require_release_dir(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) { return Ok(()); }
    Err(format!("{} must be a staged directory", path.display()))
}

struct ReleaseScan<'a> {
    root: &'a Path, entry: &'a Path, name: &'a str, found: bool, entries: usize,
    source_left: u64, c_left: u64, c_files: Vec<(PathBuf, Vec<u8>)>,
    /// Each Witchy source: its name in a policy, its path and its text.
    sources: Vec<(String, PathBuf, String)>,
    /// Every file's pin.
    pins: BTreeMap<PathBuf, String>,
    /// Files that are neither Witchy nor C, so some source must embed them.
    data: std::collections::BTreeSet<PathBuf>,
}

impl ReleaseScan<'_> {
    /// Each source's pin, with what it embeds.
    fn finish(&mut self, digests: &mut Vec<(String, String)>) -> Result<(), String> {
        for (alias, path, text) in &self.sources {
            let mut embeds = Vec::new();
            for written in embedded_paths(text) {
                let mut target = path.parent().unwrap_or(Path::new("")).to_path_buf();
                for component in Path::new(written).components() {
                    let inside = match component {
                        std::path::Component::Normal(name) => { target.push(name); true }
                        std::path::Component::ParentDir => target.pop(),
                        std::path::Component::CurDir => true,
                        _ => false,
                    };
                    if !inside { return Err(format!("{alias} embeds a file outside its release")); }
                }
                let pin = self.pins.get(&target).ok_or_else(|| format!("{alias} embeds {written}, which is not in its release"))?;
                self.data.remove(&target);
                embeds.push((written, pin.as_str()));
            }
            digests.push((alias.clone(), embedding_pin(self.pins[path].clone(), embeds.into_iter())?));
        }
        if let Some(path) = self.data.first() {
            return Err(format!("@{}: no source embeds the staged file {}", self.name, path.display()));
        }
        Ok(())
    }

    fn visit(&mut self, relative: &Path, depth: usize) -> Result<(), String> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let directory = self.root.join(relative);
        let fail = |e: std::io::Error| format!("{}: {e}", directory.display());
        for child in fs::read_dir(&directory).map_err(fail)? {
            let child = child.map_err(fail)?;
            let path = relative.join(child.file_name());
            self.entries += 1;
            if self.entries > 512 || depth >= 8 { return Err("staged release exceeds its path limits".into()); }
            let kind = child.file_type().map_err(fail)?;
            if kind.is_dir() {
                self.visit(&path, depth + 1)?;
                continue;
            }
            let c_name = path.strip_prefix("c").ok().filter(|name| !name.as_os_str().is_empty());
            let name = witchy_source_name(&path);
            // A Witchy module under c/ has its own release pin and can also
            // contribute to the C snapshot. Read it once within both limits.
            let left = match (name, c_name) {
                (Some(_), Some(_)) => self.source_left.min(self.c_left),
                (_, None) => self.source_left,
                (None, Some(_)) => self.c_left,
            };
            if !kind.is_file() { return Err(format!("{} must be a regular file", child.path().display())); }
            let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(child.path()).map_err(fail)?;
            let meta = file.metadata().map_err(fail)?;
            if !meta.is_file() || meta.nlink() != 1 { return Err(format!("{} must be a singly linked release file", child.path().display())); }
            let mut bytes = Vec::new();
            file.take(left + 1).read_to_end(&mut bytes).map_err(fail)?;
            if bytes.len() as u64 > left { return Err(format!("@{} exceeds the release size limit", self.name)); }
            self.pins.insert(path.clone(), super::proof_digest::pin(&bytes).map_err(fail)?);
            if name.is_some() || c_name.is_none() { self.source_left -= bytes.len() as u64; }
            if name.is_none() && c_name.is_none() { self.data.insert(path.clone()); }
            if let Some(name) = name {
                let alias = if path == self.entry {
                    self.found = true;
                    format!("@{}", self.name)
                } else {
                    format!("@{}/{name}", self.name)
                };
                let text = String::from_utf8(bytes.clone()).map_err(|_| format!("{alias} is not UTF-8"))?;
                self.sources.push((alias, path.clone(), text));
            }
            if let Some(c_name) = c_name {
                self.c_left -= bytes.len() as u64;
                self.c_files.push((c_name.to_path_buf(), bytes));
            }
        }
        Ok(())
    }
}

/// `seen` holds each file's identity with the package it was included for: a file is one
/// owner's, so one reached both as a package's and as another owner's is refused.
/// Where an import is refused: its line of the importing file (or, for the tool that reads
/// byte ranges, the old form with none).
fn import_at(line: usize) -> String {
    if crate::diagnostic::offsets_shown() { ": W0100 0..0: ".into() } else { format!(":{line}:1: W0100: ") }
}
fn include(path: &Path, identity: &Path, owner: Option<&Package>, scope: Option<BundleScope<'_>>, text: &mut String, parts: &mut Vec<Part>, seen: &mut Vec<(PathBuf, Option<String>)>, depth: usize) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let limit = super::MAX_PROGRAM_BYTES as u64 + 1;
    let mut source = String::new();
    match standard(path) {
        Some(shipped) => source.push_str(shipped),
        None => {
            use std::os::unix::fs::MetadataExt;
            if scope.is_some() {
                let m=fs::symlink_metadata(observed::kind(path)).map_err(fail)?;
                if !m.is_file() || m.nlink()!=1 {
                    let kind = if matches!(scope, Some(BundleScope::Test(..))) { "test" } else { "frozen build" };
                    return Err(format!("{kind} source needs a singly linked regular file"));
                }
            }
            File::open(path).map_err(fail)?.take(limit).read_to_string(&mut source).map_err(fail)?;
            observed::contents(path, Some(source.as_bytes()));
        }
    }
    let mut body = String::with_capacity(source.len());
    let mut offset = 0;
    let mut edges = Vec::new();
    let mut embeds = Vec::new();
    let mut imported: Vec<PathBuf> = Vec::new();
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        // An import is refused at its own line of the importing file.
        let number = index + 1;
        let trimmed = line.trim_end();
        let import = trimmed.strip_prefix("import \"").and_then(|rest| rest.strip_suffix('"')).map(|r| (r.to_string(), false))
            // `import console`: a module of the standard library, by name.
            .or_else(|| trimmed.strip_prefix("import ").filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '-')).map(|n| (format!("wasm-{}.wy", n.replace('_', "-")), true)));
        // `import json-tree`: a module is named with `_` (its file's `-` reads as a minus).
        if let Some(name) = trimmed.strip_prefix("import ") && name.contains('-') && !name.starts_with('"') {
            return Err(format!("{}{}import {name}: a module is named with `_`, as `import {}`", path.display(), import_at(number), name.replace('-', "_")));
        }
        if let Some(embed) = embed_line(trimmed).filter(|_| standard(path).is_none()) {
            let refuse = |message: &str| format!("{}{}{trimmed}: {message}", path.display(), import_at(number));
            let (name, written) = embed.map_err(refuse)?;
            // The embedding file's own identity bounds nothing else, so no import is needed first.
            let (embed, contents) = read_embed(path, written, owner, scope).map_err(|e| refuse(&e))?;
            if (text.len() + body.len() + contents.len()) as u64 > limit {
                return Err(refuse(&format!("bundled source exceeds {} bytes", super::MAX_PROGRAM_BYTES)));
            }
            body.push_str(&embedded_constant(name, &contents).map_err(refuse)?);
            body.push_str(&line[trimmed.len()..]);
            embeds.push(embed);
            continue;
        }
        if import.is_some() && !embeds.is_empty() {
            return Err(format!("{}{}{trimmed}: imports come before every `embed` line", path.display(), import_at(number)));
        }
        match import {
            Some((relative, named)) => {
                let inside = standard(path).is_some();
                // First import: only now is file identity needed, so plain sources stay path independent.
                if seen.is_empty() { seen.push((if inside { path.to_path_buf() } else { observed::canonicalize(path).map_err(fail)? }, None)); }
                // A standard module's own imports, and every import by name, are standard modules.
                let (target, identity, package) = if named || inside {
                    let target = Path::new(STANDARD_ROOT).join(&relative);
                    if standard(&target).is_none() { return Err(format!("{}{}import {}: no standard module of that name; the standard modules are {}", path.display(), import_at(number), relative.trim_start_matches("wasm-").trim_end_matches(".wy").replace('-', "_"), STANDARD.iter().map(|(f, _)| f.trim_start_matches("wasm-").trim_end_matches(".wy").replace('-', "_")).collect::<Vec<_>>().join(", "))); }
                    (target.clone(), target, None)
                } else if let Some(name) = relative.strip_prefix('@') {
                    // `import "@httpd"`: a package by name, from the program's `PROGRAM.packages`
                    // (`httpd 1.0: vendor/httpd/httpd.wy`), one list for the whole program, as a
                    // lock file is. Its path is relative to that list.
                    // A package that declares its requirements imports only those (the lock's
                    // edges are then the build's): the program, and a package without a
                    // declaration, may import any of the list.
                    if let Some(Package { name: importer, requires: Some(requires), .. }) = owner && !requires.iter().any(|r| r == name) {
                        return Err(format!("{}{}import \"@{name}\": package @{importer} does not require {name} (its package list line requires {})", path.display(), import_at(number), if requires.is_empty() { "nothing".to_string() } else { requires.join(", ") }));
                    }
                    let resolved = if let Some(BundleScope::Test(_, Some(packages))) = scope {
                        packages.0.get(name).map(|dependency| (dependency.entry.clone(), Some(dependency.requires.clone())))
                            .ok_or_else(|| format!("root package does not directly require @{name}"))
                    } else {
                        package(&seen[0].0, name)
                    };
                    let (target, requires) = resolved.map_err(|e| format!("{}{}import \"@{name}\": {e}", path.display(), import_at(number)))?;
                    let identity = observed::canonicalize(&target).map_err(|e| format!("{}{}import \"@{name}\" ({}): {e}", path.display(), import_at(number), target.display()))?;
                    match scope {
                        Some(BundleScope::Test(root, None)) if identity.starts_with(root) =>
                            return Err("a test dependency needs a separate resolved package root".into()),
                        Some(BundleScope::Frozen(root)) if !identity.starts_with(root) =>
                            return Err("frozen package path crosses the prepared project directory".into()),
                        _ => {}
                    }
                    let root = identity.parent().map(Path::to_path_buf).unwrap_or_default();
                    let package = Package { name: name.to_string(), entry: identity.clone(), root, requires, c: None };
                    (target, identity, Some(package))
                } else {
                    let target = path.parent().unwrap_or_else(|| Path::new(".")).join(&relative);
                    // The import as written, not the path it resolved to: a build tool compiles a copy,
                    // and the copy's directory means nothing to the author.
                    let identity = observed::canonicalize(&target).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound {
                        format!("{}{}import \"{relative}\": no such file beside the file that imports it (a path in quotes is read from the importing file's directory; a standard module is `import name`, a package `import \"@name\"`)", path.display(), import_at(number))
                    } else { format!("{}{}import \"{relative}\": {e}", path.display(), import_at(number)) })?;
                    // A package is the files under its directory: one of them may not reach
                    // outside it by path (another package is imported by name), so a build reads
                    // only what was locked and reviewed for it, and nothing of the host's.
                    if let Some(owner) = owner && !identity.starts_with(&owner.root) {
                        return Err(format!("{}{}import {relative}: package @{} may import only files in its own directory, or packages by name", path.display(), import_at(number), owner.name));
                    }
                    if let Some(BundleScope::Test(root, _) | BundleScope::Frozen(root)) = scope {
                        let base = owner.map_or(root, |p| p.root.as_path());
                        let mut escaped = crosses(path, &relative, base);
                        if let Some(BundleScope::Test(_, Some(packages))) = scope {
                            if owner.is_some() && package_test_member(&identity) {
                                return Err("a local dependency cannot import a package test member".into());
                            }
                            if owner.is_none() {
                                escaped |= packages.0.values().any(|package| package.entry.parent().is_some_and(|dir| identity.starts_with(dir)));
                            }
                        }
                        if escaped || !identity.starts_with(base) {
                            let kind = if matches!(scope, Some(BundleScope::Test(..))) { "test" } else { "frozen build" };
                            return Err(format!("{kind} import {relative} crosses its resolved owner or a symbolic link"));
                        }
                    }
                    (target, identity, owner.cloned())
                };
                let package_name = package.as_ref().map(|p| p.name.clone());
                imported.push(identity.clone());
                match seen.iter().find(|(file, _)| *file == identity) {
                    Some((_, first)) if *first != package_name => {
                        let who = |p: &Option<String>| p.as_ref().map_or_else(|| "the program".to_string(), |n| format!("package @{n}"));
                        return Err(format!("{}{}import {relative}: {} is {}'s file, and here it would be {}'s: a file belongs to one owner", path.display(), import_at(number), target.display(), who(first), who(&package_name)));
                    }
                    Some(_) => {}
                    None => {
                        if depth >= 16 || seen.len() >= 64 { return Err(format!("{}: import nesting or file count limit exceeded", path.display())); }
                        seen.push((identity.clone(), package_name));
                        include(&target, &identity, package.as_ref(), scope, text, parts, seen, depth + 1)?;
                    }
                }
                // The parser learns which file this name means here (`import NAME FILE`), on
                // the same line, so the importer keeps its line numbers. A file whose name is
                // not a plain lowercase name cannot be qualified, and is still imported.
                // A package's first file is qualified by the package's name (`config_reader` for
                // `@config-reader`), not its file's, so it reads the same from any copy of it.
                let module = match relative.strip_prefix('@') { Some(name) if !named && !inside => module_name(Path::new(&format!("{}.wy", name.replace('-', "_")))), _ => module_name(&target) };
                // `memory.` and `provider.` name the compiler's own operations, in every file and
                // in the library's: no module takes either name (it would stand between a library
                // file and the operation it calls).
                if let Some(name) = module.as_deref().filter(|name| matches!(*name, "memory" | "provider")) {
                    return Err(format!("{}{}import {relative}: a module cannot be named `{name}`, which names the compiler's own operations (`{name}.…`) in every file; rename the file or package", path.display(), import_at(number)));
                }
                // Every import is written, named or not: what a file may name bare is what the
                // files it imports offer, so the parser must see each edge (`import FILE` for a
                // file that cannot be qualified). A third number says whose the imported file is:
                // 1 a standard module, 2 another package's first file; without it, the importer's
                // own (the same package: a relative import stays in its owner's directory).
                let kind = if named || inside { " 1" } else if relative.starts_with('@') { " 2" } else { "" };
                match (parts.iter().position(|part| part.identity == identity), module) {
                    (Some(file), Some(name)) => {
                        edges.push((name.clone(), file as u32));
                        body.push_str(&format!("import {name} {file}{kind}"));
                    }
                    (Some(file), None) => {
                        edges.push((String::new(), file as u32));
                        body.push_str(&format!("import {file}{kind}"));
                    }
                    // A file that is still being read imports this one, at some depth: an import
                    // cycle. Its place in the bundle is not known yet, and a name would have to
                    // mean a file read after its user. Refused, as a file that is not there is.
                    (None, _) => return Err(format!("{}{}import {}: {} imports this file in turn (an import cycle): move what both need into a third file that each imports", path.display(), import_at(number), relative, target.display())),
                }
                body.push_str(&line[trimmed.len()..]);
            }
            None => {
                // `from m import T` lines belong to the header too.
                if !trimmed.is_empty() && !trimmed.starts_with("//") && !trimmed.starts_with("from ") {
                    body.push_str(&source[line_start..]);
                    break;
                }
                body.push_str(line);
            }
        }
    }
    if depth > 0 && !body.ends_with('\n') { body.push('\n'); }
    if text.len() as u64 + body.len() as u64 > limit { return Err(format!("{}: bundled source exceeds {} bytes", path.display(), super::MAX_PROGRAM_BYTES)); }
    parts.push(Part { start: text.len(), path: path.to_path_buf(), identity: identity.to_path_buf(), raw: source, imports: imported, edges, embeds, package: owner.cloned() });
    text.push_str(&body);
    Ok(())
}

/// Each bundled file's name (as `names`) and the pin (`sha384:HEX`) of its text as the build read it (not
/// the file read again: automated review). That is the file's own bytes, before its imports were
/// rewritten to positions in the bundle: a rewritten line names a file by where it landed, so
/// two files could swap what they import and keep their digests, and a package's digest moved
/// with what the program imported before it (review of 9c8ac74b). Which file an import means
/// follows from the importer's text and its name, which the policy line pins too.
pub(super) fn digests(parts: &[Part], base: &Path) -> Result<Vec<(String, String)>, String> {
    names(parts, base).into_iter().zip(parts).map(|(name, part)| {
        let source = super::proof_digest::pin(part.raw.as_bytes()).map_err(|e| format!("{}: {e}", part.path.display()))?;
        let source = embedding_pin(source, part.embeds.iter().map(|e| (e.written.as_str(), e.pin.as_str())))?;
        let digest = if let Some(c) = part.package.as_ref().filter(|package| package.entry == part.identity).and_then(Package::c_digest) {
            package_c_pin(&source, c)
        } else {
            Ok(source)
        }.map_err(|e| format!("{}: {e}", part.path.display()))?;
        Ok((name, digest))
    }).collect()
}

pub(super) fn merge_release_digests(
    mut bundled: Vec<(String, String)>,
    releases: Option<&[(String, String)]>,
) -> Result<Vec<(String, String)>, String> {
    let Some(releases) = releases else { return Ok(bundled); };
    for (name, digest) in bundled.iter().filter(|(name, _)| name.starts_with('@')) {
        let index = releases.binary_search_by(|(listed, _)| listed.cmp(name))
            .map_err(|_| format!("{name} is outside the frozen release inventory"))?;
        if &releases[index].1 != digest {
            return Err(format!("{name} changed after the frozen release inventory was checked"));
        }
    }
    bundled.retain(|(name, _)| !name.starts_with('@'));
    bundled.extend_from_slice(releases);
    Ok(bundled)
}

/// `digests` as they were before the witchy-2 profile: each file's SHA-256, bare hex. Only for
/// checking an old pin before `--repin` replaces it (caps.rs `repin`).
pub(super) fn legacy_digests(parts: &[Part], base: &Path) -> Result<Vec<(String, String)>, String> {
    names(parts, base).into_iter().zip(parts).map(|(name, part)| {
        let digest = super::proof_digest::bytes(part.raw.as_bytes()).map_err(|e| format!("{}: {e}", part.path.display()))?;
        Ok((name, digest))
    }).collect()
}

/// Where each bundled file begins.
pub(super) fn starts(parts: &[Part]) -> Vec<usize> { parts.iter().map(|part| part.start).collect() }
/// Per file of the bundle, in module order: whether it is one of the compiler's own modules,
/// by `import vec` or by its path in a checkout (`import "../library/wasm-vec.wy"`, as the
/// fixtures do) with the shipped text.
pub(super) fn standard_files(parts: &[Part]) -> Vec<bool> {
    parts.iter().map(|part| standard(&part.path).is_some()
        || STANDARD.iter().any(|(file, text)| part.path.file_name().is_some_and(|n| n == *file) && part.raw == *text)).collect()
}
/// Each file of the bundle by the path a policy names it with, in module order: where it is on
/// disk (its canonical identity), relative to the working directory when under it, so
/// `app/../deps/c.wy` is `deps/c.wy` (review: it took `app/`'s line) and a path through a symlink
/// is named where it leads (automated review: resolving `..` by text disagreed with the disk).
/// Only the compiler's own modules are under `<standard>/`; a name that would start with `<`
/// otherwise is `./<...`.
pub(super) fn names(parts: &[Part], base: &Path) -> Vec<String> {
    let here = base.canonicalize().ok();
    parts.iter().map(|part| {
        if standard(&part.path).is_some() { return part.path.display().to_string(); }
        // A package's files by the package's name: the same in a build from a checkout and one
        // from a registry copy, so one policy line holds both.
        if let Some(package) = &part.package {
            if part.identity == package.entry { return format!("@{}", package.name); }
            if let Ok(inside) = part.identity.strip_prefix(&package.root) { return format!("@{}/{}", package.name, inside.display()); }
        }
        // The program's own file may be named as given; every import is canonical already.
        let identity = part.identity.canonicalize().unwrap_or_else(|_| part.identity.clone());
        let name = match &here { Some(here) => identity.strip_prefix(here).unwrap_or(&identity), None => &identity }.display().to_string();
        if name.starts_with('<') { format!("./{name}") } else { name }
    }).collect()
}

/// Diagnostics name the file, line and column of the bundled offset.
/// Where byte `at` of the bundle is, as `file:line` (the file as given to the compiler).
pub(super) fn line_of(text: &str, parts: &[Part], at: usize) -> Option<String> {
    let part = parts.iter().rev().find(|part| part.start <= at)?;
    if at > text.len() || !text.is_char_boundary(at) { return None; }
    let line = text[part.start..at].matches('\n').count() + 1;
    let name = part.path.file_name().map_or_else(|| part.path.display().to_string(), |n| n.to_string_lossy().into_owned());
    Some(format!("{name}:{line}"))
}
/// A message may name a second place as `⟪at N⟫` (N a byte offset of the bundle, as the
/// diagnostic's own span is): written out as `file:line`, or `earlier` where it cannot be.
fn places<'a>(message: &'a str, text: Option<(&str, &[Part])>) -> Cow<'a, str> {
    if !message.contains("⟪at ") {
        return Cow::Borrowed(message);
    }
    let mut out = String::new();
    let mut rest = message;
    while let Some(open) = rest.find("⟪at ") {
        out.push_str(&rest[..open]);
        let after = &rest[open + "⟪at ".len()..];
        let Some(close) = after.find('⟫') else { out.push_str(&rest[open..]); return Cow::Owned(out); };
        let place = after[..close].parse::<usize>().ok().and_then(|at| text.and_then(|(text, parts)| line_of(text, parts, at)));
        out.push_str(place.as_deref().unwrap_or("earlier"));
        rest = &after[close + '⟫'.len_utf8()..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}
pub(super) fn render(text: &str, parts: &[Part], e: &crate::diagnostic::Diagnostic) -> String {
    let message = places(&e.message, Some((text, parts)));
    let at = e.span.start;
    let part = parts.iter().rev().find(|part| part.start <= at);
    match part {
        Some(part) if e.span != (0..0) && at <= text.len() && text.is_char_boundary(at) => {
            let before = &text[part.start..at];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            let begin = part.start + before.rfind('\n').map_or(0, |i| i + 1);
            let shown = text[begin..].lines().next().unwrap_or("");
            // An `embed` line holds the whole file in the bundle: show it as written.
            let shown = part.raw.lines().nth(line - 1).filter(|raw| raw.starts_with("embed ")).unwrap_or(shown);
            if crate::diagnostic::offsets_shown() { format!("{}:{line}:{column}: {} {:?}: {message}\n  {}", part.path.display(), e.code, e.span, shown.trim_end()) }
            else { format!("{}:{line}:{column}: {}: {message}\n  {}", part.path.display(), e.code, shown.trim_end()) }
        }
        _ => display_message(e, &message),
    }
}

pub(super) fn display(e: &crate::diagnostic::Diagnostic) -> String {
    display_message(e, &e.message)
}
fn display_message(e: &crate::diagnostic::Diagnostic, message: &str) -> String {
    let message = places(message, None);
    if e.span == (0..0) { return crate::diagnostic::unplaced(e.code, &message); }
    format!("{} {:?}: {message}", e.code, e.span)
}
#[derive(PartialEq)]
pub(super) struct BuildInput {
    pub source: String,
    pub parts: Vec<Part>,
    pub policy: Option<String>,
}
impl BuildInput {
    pub fn read(input: &Path) -> Result<Self, String> { Self::read_under(input, None) }
    pub fn read_under(input: &Path, root: Option<&Path>) -> Result<Self, String> {
        Self::read_scoped(input, root.map(|root| BundleScope::Test(root, None)))
    }
    pub(super) fn read_test_checkouts(input: &Path, root: &Path, packages: &CheckoutPackages) -> Result<Self, String> {
        Self::read_scoped(input, Some(BundleScope::Test(root, Some(packages))))
    }
    pub(super) fn read_test_consumer(input: &Path, suite: &Path, root: &Path, packages: &CheckoutPackages) -> Result<Self, String> {
        let (source, parts) = read_bundle_under(input, Some(BundleScope::Test(root, Some(packages))))?;
        let policy = super::compiler_session::optional_text(&suite.with_extension("policy"))?;
        Ok(Self { source, parts, policy })
    }

    pub fn read_frozen(input: &Path) -> Result<Self, String> {
        let root = std::env::current_dir().and_then(fs::canonicalize).map_err(|e| e.to_string())?;
        let entry = input.canonicalize().map_err(|e| format!("{}: {e}", input.display()))?;
        if !entry.starts_with(&root) || (root.join(input) != entry) {
            return Err("frozen build entry needs a plain path in the prepared project directory".into());
        }
        Self::read_scoped(&entry, Some(BundleScope::Frozen(&root)))
    }
    fn read_scoped(input: &Path, scope: Option<BundleScope<'_>>) -> Result<Self, String> {
        let (source, parts) = read_bundle_under(input, scope)?;
        if scope.is_none() {
            for part in parts.iter().filter(|p| standard(&p.path).is_none()) {
                let identity=part.path.canonicalize().map_err(|e|e.to_string())?;
                if let Some(owner)=identity.ancestors().skip(1).find(|p|p.join("witchy.toml").is_file())
                    && owner.join("test.wy").is_file() {
                    if identity==owner.join("test.wy") || identity.starts_with(owner.join("tests")) {
                        return Err("production builds cannot include package test members".into());
                    }
                    use std::os::unix::fs::MetadataExt;
                    if identity.metadata().map_err(|e|e.to_string())?.nlink()!=1 {
                        return Err("a production source has multiple filesystem links".into());
                    }
                }
            }
        }
        let policy = super::compiler_session::optional_text(&input.with_extension("policy"))?;
        Ok(Self {source,parts,policy})
    }
}

pub(super) fn render_build_refusal(source: &str, parts: &[Part], error: &crate::diagnostic::Diagnostic) -> String {
    let mut all = vec![render(source, parts, error)];
    all.extend(super::check::later_refusals().iter().map(|later| render(source, parts, later)));
    all.join("\n")
}

/// The client always checks the compiler's actual imports and key-law
/// dependencies against the files it read, including on worker builds.
pub(super) fn check_modules(
    parts: &[Part], imports: &[(u32, String, u32)], key_roots: &[(String, u32)],
) -> Result<(), String> {
    let edges = parts.iter().enumerate().flat_map(|(from,p)| p.edges.iter().map(move |(alias,to)| (from as u32,alias,*to)));
    if !edges.eq(imports.iter().filter(|(from,_,_)| (*from as usize)<parts.len()).map(|(from,name,to)| (*from,name,*to))) {
        return Err("module imports must come from the resolved source graph".into());
    }
    // The key law trusts String and Span as the library's (`key_law.rs`): each it relied on
    // must be declared in the library's own file, not a program's own type of that name
    // (review). And what that file reaches must be the library's too (review round 2: a copy
    // of wasm-string.wy with the library's exact text imported an edited wasm-vec.wy beside
    // it): the library's files import one another by their own names, so every bundled file
    // with a library file's name must hold exactly that file's text.
    if !key_roots.is_empty() {
        // Each part compared with the library's text once, not once per root that names it.
        let library: Vec<bool> = parts.iter().map(library_part).collect();
        if let Some((name, _)) = key_roots.iter().find(|(_, m)| !library.get(*m as usize).copied().unwrap_or(false)) {
            if name.starts_with("impl ") {
                return Err(format!("`{name}` is trusted as the library's by the key law, and this one is written in a file of the program: only the library implements these traits for its own key types"));
            }
            return Err(format!("`{name}` is trusted as the library's by the key law, and this `{name}` is declared in a file of the program, not the library: give the program's own another name, or import the library's"));
        }
        if let Some((part, _)) = parts.iter().zip(&library).find(|(part, library)| STANDARD.iter().any(|(file, _)| part.path.file_name().and_then(|n| n.to_str()) == Some(*file) || part.identity.file_name().and_then(|n| n.to_str()) == Some(*file)) && !**library) {
            return Err(format!("{} has the name of a standard library file and other text, and the key law trusts the library's String and Span: the program may not stand in its own copy", part.path.display()));
        }
        // By identity, not name (review round 13: an edited vec imported first as
        // `WASM-VEC.WY`, or through a symlink, was the file a byte-exact copy of wasm-string.wy
        // then got for `import "wasm-vec.wy"`, since a file enters the bundle once): every file
        // an on-disk library copy imports must itself hold the library's text.
        for (part, _) in parts.iter().zip(&library).filter(|(_, library)| **library) {
            if standard(&part.path).is_some() { continue; }
            for identity in &part.imports {
                let Some(target) = parts.iter().position(|p| p.identity == *identity) else {
                    return Err(format!("{} imports {}, which is not in the build", part.path.display(), identity.display()));
                };
                let (target, library) = (&parts[target], library[target]);
                if !library {
                    return Err(format!("{} imports {}, which is not the library's text, and the key law trusts the library's files: the program may not stand in its own copy", part.path.display(), target.path.display()));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn policy_gate(input: &Path, snapshot: &BuildInput)
    -> impl Fn(&crate::ast::Program, &super::logical_body::Program) -> Result<(), String>
{
    policy_gate_with_releases(input, snapshot, None)
}

pub(super) fn policy_gate_with_releases(input: &Path, snapshot: &BuildInput, releases: Option<&[(String, String)]>)
    -> impl Fn(&crate::ast::Program, &super::logical_body::Program) -> Result<(), String>
{
    let BuildInput {parts, policy:rules, ..} = snapshot;
    // A policy kept beside the program (`app.policy` for `app.wy`) holds every build to it,
    // before anything is proved: a package that reaches further, or changed since its line was
    // reviewed, is refused (docs/wasm-capabilities.md). It is checked on the very program the
    // build parsed and typed (once: a second parse and check cost about 40% of a build).
    let policy = input.with_extension("policy");

    let base = policy.parent().filter(|dir| !dir.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    move |syntax: &crate::ast::Program, logical: &super::logical_body::Program| -> Result<(), String> {
        check_modules(parts, &syntax.imports, &syntax.key_roots)?;
        let Some(rules) = rules else { return Ok(()) };
        let uses = uses(logical, super::caps::main_grant(syntax), parts, &base);
        let mut violations = super::caps::check_policy(&uses, rules)?;
        let pins = merge_release_digests(digests(&parts, &base)?, releases)?;
        violations.extend(super::caps::check_digests(&pins, rules)?);
        if violations.is_empty() { return Ok(()); }
        Err(format!("{}: the program does not fit its policy: {}", policy.display(), violations.join("; ")))
    }
}

pub(super) fn publish(output: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // create_new prevents following a pre-existing temporary symlink. The
    // temporary is in the destination directory, so rename is atomic and never
    // crosses filesystems. Failed writes and rename leave the old output intact.
    // The file is not synced to disk: that took 5 to 8 ms of a 20 ms build, and a
    // build output lost to a power failure is rebuilt from its source. A reader sees
    // either complete version of the output.
    let temporary = parent.join(format!(
        ".witchy-output-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        drop(file);
        fs::rename(&temporary, output)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_bundle_each_file_once_before_its_importer_and_locate_diagnostics() {
        let root = std::env::temp_dir().join(format!("witchy-imports-{}", std::process::id()));
        fs::create_dir_all(root.join("lib")).unwrap();
        let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
        write("lib/base.wy", "fn base():\n    return");
        write("lib/mid.wy", "// header comment\nimport \"base.wy\"\nfn mid():\n    return\n");
        write("lib/own.wy", "import \"own.wy\"\nfn own():\n    return\n");
        write("selfish.wy", "import \"lib/own.wy\"\nfn main():\n    return\n");
        write("main.wy", "import \"lib/mid.wy\"\nimport \"lib/base.wy\"\nfn main():\n    return\n");
        write("plain.wy", "fn main():\n    return");
        write("late.wy", "fn main():\n    return\nimport \"lib/base.wy\"\n");
        write("missing.wy", "import \"absent.wy\"\n");

        let (text, parts) = read_bundle(&root.join("main.wy")).unwrap();
        // Each import line becomes `import NAME FILE` for the parser.
        assert_eq!(text, "fn base():\n    return\n// header comment\nimport base 0\nfn mid():\n    return\nimport mid 1\nimport base 0\nfn main():\n    return\n");
        // A file importing itself (or one importing it, at any depth) is a cycle, refused: the
        // edge would name a file not yet read, and an edge dropped would hide what it reaches.
        assert!(read_bundle(&root.join("selfish.wy")).err().is_some_and(|e| e.contains("import cycle")));
        assert_eq!(parts.len(), 3);
        // Line three of the importer stays line three although both imports were bundled.
        let at = text.find("fn main").unwrap();
        let shown = render(&text, &parts, &crate::diagnostic::Diagnostic::new("W0401", at..at + 2, "example"));
        assert!(shown.contains("main.wy:3:1: W0401: example") && shown.ends_with("fn main():"), "{shown}");
        // No place at all is said in words, never as `0..0`.
        let whole = render(&text, &parts, &crate::diagnostic::Diagnostic::new("W0403", 0..0, "example"));
        assert_eq!(whole, "W0403 (whole program, no single line): example");
        assert_eq!(crate::diagnostic::unplaced("W0402", "deadline"), "W0402 (proof check, no source line): deadline");
        let at = text.find("return\n// header").unwrap();
        let shown = render(&text, &parts, &crate::diagnostic::Diagnostic::new("W0401", at..at + 6, "example"));
        assert!(shown.contains("base.wy:2:5: W0401"), "{shown}");

        // No import: exact bytes, with no added newline. A late import is ordinary (refused) source.
        assert_eq!(read_source(&root.join("plain.wy")).unwrap(), "fn main():\n    return");
        assert!(read_source(&root.join("late.wy")).unwrap().contains("import \"lib/base.wy\""));
        assert!(read_source(&root.join("missing.wy")).unwrap_err().contains("absent.wy"));
        fs::remove_dir_all(root).unwrap();
    }

    /// A file's digest is of its own bytes (review of 9c8ac74b): two files of a package that swap
    /// what they import change their digests, and what the program imports before the package
    /// does not change the package's.
    #[test]
    fn a_files_digest_is_of_its_own_text() {
        let root = std::env::temp_dir().join(format!("witchy-digests-{}", std::process::id()));
        for dir in ["cfg/x", "cfg/y"] { fs::create_dir_all(root.join(dir)).unwrap(); }
        let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
        write("cfg/x/util.wy", "pub fn one() -> U64:\n    return 1\n");
        write("cfg/y/util.wy", "pub fn two() -> U64:\n    return 2\n");
        write("other.wy", "pub fn three() -> U64:\n    return 3\n");
        write("main.packages", "cfg: cfg/cfg.wy\n");
        let digests_of = |cfg: &str, a: &str, main: &str| {
            write("cfg/cfg.wy", cfg);
            write("cfg/a.wy", a);
            write("main.wy", main);
            let (_, parts) = read_bundle(&root.join("main.wy")).unwrap();
            digests(&parts, &root).unwrap().into_iter().filter(|(name, _)| name.starts_with("@cfg")).collect::<Vec<_>>()
        };
        let main = "import \"@cfg\"\nfn main():\n    return\n";
        let before = digests_of("import \"a.wy\"\nimport \"y/util.wy\"\n", "import \"x/util.wy\"\n", main);
        let swapped = digests_of("import \"a.wy\"\nimport \"x/util.wy\"\n", "import \"y/util.wy\"\n", main);
        assert_ne!(before.iter().find(|(n, _)| n == "@cfg"), swapped.iter().find(|(n, _)| n == "@cfg"));
        assert_ne!(before.iter().find(|(n, _)| n == "@cfg/a.wy"), swapped.iter().find(|(n, _)| n == "@cfg/a.wy"));
        let later = digests_of("import \"a.wy\"\nimport \"y/util.wy\"\n", "import \"x/util.wy\"\n", &format!("import \"other.wy\"\n{main}"));
        assert_eq!(before, later);
        let bytes = fs::read(root.join("cfg/cfg.wy")).unwrap();
        assert_eq!(later.iter().find(|(n, _)| n == "@cfg").unwrap().1, super::super::proof_digest::pin(&bytes).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checkout_and_frozen_release_agree_on_witchy_sources_under_c() {
        let root = std::env::temp_dir().join(format!("witchy-c-inventory-{}", std::process::id()));
        let files = root.join("packages/calc/files");
        let input = root.join("main.wy");
        fs::create_dir_all(files.join("c")).unwrap();
        fs::write(&input, "import \"@calc\"\nfn main():\n    return\n").unwrap();
        fs::write(input.with_extension("packages"), "calc 1.0.0: packages/calc/files/calc.wy ; requires\n").unwrap();
        let inventory = || {
            let (_, parts) = read_bundle(&input).unwrap();
            let mut checkout = digests(&parts, &root).unwrap();
            checkout.retain(|(name, _)| name.starts_with('@'));
            checkout.sort_unstable();
            let frozen = frozen_release_digests(&input).unwrap();
            assert_eq!(checkout, frozen);
            frozen.into_iter().collect::<BTreeMap<_, _>>()
        };
        let pin = |text: &str| super::super::proof_digest::pin(text.as_bytes()).unwrap();
        // An empty tree remains available to the linker without changing the entry pin.
        let declaration = "pub trusted extern fn value() -> U64\n";
        fs::write(files.join("calc.wy"), declaration).unwrap();
        assert_eq!(inventory()["@calc"], pin(declaration));
        let (_, parts) = read_bundle(&input).unwrap();
        let module = parts.iter().position(|part| part.package_name() == Some("calc")).unwrap() as u32;
        assert!(c_sources(&parts, &[module].into()).unwrap()[0].files.is_empty());

        let helper = "pub fn one() -> U64:\n    return 1\n";
        let entry = "import \"c/helper.wy\"\npub fn value() -> U64:\n    return helper.one()\n";
        fs::write(files.join("calc.wy"), entry).unwrap();
        fs::write(files.join("c/helper.wy"), helper).unwrap();
        let pure = inventory();
        assert_eq!(pure["@calc"], pin(entry));
        assert_eq!(pure["@calc/c/helper.wy"], pin(helper));

        // Frozen review also pins modules outside the import graph.
        let unused = files.join("c/unused.wy");
        fs::write(&unused, helper).unwrap();
        let frozen: BTreeMap<_, _> = frozen_release_digests(&input).unwrap().into_iter().collect();
        assert_eq!(frozen["@calc"], pure["@calc"]);
        assert_eq!(frozen["@calc/c/unused.wy"], pin(helper));
        fs::remove_file(unused).unwrap();

        fs::write(files.join("c/bindings.c"), "void init_value(void) {}\n").unwrap();
        let mixed = inventory();
        assert_ne!(mixed["@calc"], pure["@calc"]);
        assert_eq!(mixed["@calc/c/helper.wy"], pin(helper));
        fs::write(files.join("c/helper.wy"), format!("{helper}\n")).unwrap();
        let edited = inventory();
        assert_ne!(edited["@calc/c/helper.wy"], mixed["@calc/c/helper.wy"]);
        assert_ne!(edited["@calc"], mixed["@calc"]);
        fs::write(files.join("c/flags"), "-DVALUE=1\n").unwrap();
        assert_ne!(inventory()["@calc"], edited["@calc"]);
        fs::remove_dir_all(root).unwrap();
    }

    // A refusal's import advice names the standard module that declares a type, a free function
    // or a method; each named module is one `import` reaches. Nothing for a name none declares.
    #[test]
    fn import_advice_names_the_declaring_standard_module() {
        assert_eq!(module_declaring_type("HashMap").as_deref(), Some("hashmap"));
        assert_eq!(module_declaring_type("Json").as_deref(), Some("json_tree"));
        assert_eq!(module_declaring_type("Span").as_deref(), Some("span"));
        assert_eq!(module_declaring_type("NoSuchType"), None);
        // A prefix of a declared name is not that name.
        assert_eq!(module_declaring_type("HashMa"), None);
        // A trait is found too.
        assert_eq!(module_declaring_type("Hash").as_deref(), Some("hash"));
        assert_eq!(module_declaring_function("sort").as_deref(), Some("sort"));
        assert_eq!(module_declaring_function("push_base64").as_deref(), Some("encoding"));
        assert_eq!(module_declaring_function("push_base"), None);
        // A `pub nopanic fn` is found as a plain `pub fn` is.
        assert_eq!(module_declaring_function("replace").as_deref(), Some("replace"));
        assert_eq!(module_declaring_method("String", "find_text").as_deref(), Some("text"));
        assert_eq!(module_declaring_method("U64", "min").as_deref(), Some("int"));
        assert_eq!(module_declaring_method("Vec", "reverse").as_deref(), Some("vec"));
        // A trait's method in `impl Trait for T`.
        assert_eq!(module_declaring_method("F64", "show_on").as_deref(), Some("float"));
        assert_eq!(module_declaring_method("String", "no_such_method"), None);
        for module in ["hashmap", "json_tree", "span", "sort", "encoding", "text", "int", "iter", "vec", "float"] {
            assert!(standard(Path::new(STANDARD_ROOT).join(format!("wasm-{}.wy", module.replace('_', "-"))).as_path()).is_some(), "{module}");
        }
    }

    // A second place in a message: `⟪at N⟫` becomes `file:line` from the source, `earlier`
    // without it; text that only looks like a marker is kept as it is.
    #[test]
    fn a_second_place_in_a_message_is_written_out() {
        assert_eq!(places("first at ⟪at 3⟫", None), "first at earlier");
        assert_eq!(places("no marker", None), "no marker");
        assert!(matches!(places("no marker", None), Cow::Borrowed(_)));
        assert_eq!(places("open ⟪at 3 never closed", None), "open ⟪at 3 never closed");
        assert_eq!(places("⟪at x⟫ and ⟪at 1⟫", None), "earlier and earlier");
        let text = "fn a():\n    ()\nfn a():\n";
        let parts = vec![Part { start: 0, path: std::path::PathBuf::from("dir/prog.wy"), identity: std::path::PathBuf::from("dir/prog.wy"), raw: String::new(), imports: Vec::new(), edges: Vec::new(), embeds: Vec::new(), package: None }];
        let second = text.rfind("fn a").unwrap();
        assert_eq!(places(&format!("again; first at ⟪at 0⟫, this at ⟪at {second}⟫"), Some((text, &parts))), "again; first at prog.wy:1, this at prog.wy:3");
        let error = crate::diagnostic::Diagnostic::new("W0403", 0..0, "first at ⟪at 0⟫");
        assert_eq!(render(text, &parts, &error), "W0403 (whole program, no single line): first at prog.wy:1");
        assert_eq!(display(&error), "W0403 (whole program, no single line): first at earlier");
    }

    struct Tree(PathBuf);
    impl Tree {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("witchy-embed-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }
        fn write(&self, name: &str, text: impl AsRef<[u8]>) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn read(&self) -> Result<(String, Vec<Part>), String> { read_bundle(&self.0.join("main.wy")) }
        fn refused(&self, part: &str) {
            let said = self.read().err().unwrap_or_else(|| panic!("refused: {part}"));
            assert!(said.contains(part), "{said}");
        }
        fn key(&self) -> String { input_key(&self.read().unwrap().1, None, None).unwrap() }
    }
    impl Drop for Tree { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    #[test]
    fn an_embedded_file_is_a_constant_on_its_own_line() {
        let tree = Tree::new("text");
        let contents = "a \"b\" \\ ${n} \\${n} $\r\n\t\0\u{1}\u{2028}\u{e9}\n";
        tree.write("data/words.txt", contents);
        tree.write("main.wy", "import console\n// words\nembed WORDS = \"data/words.txt\"\n\nfn main():\n    return\n\nfn words() -> &'static str:\n    return WORDS\n");
        let (text, parts) = tree.read().unwrap();
        let main = &text[parts.last().unwrap().start..];
        assert_eq!(main.lines().count(), 9);
        assert!(main.lines().nth(2).unwrap().starts_with("const WORDS: &'static str = \"a "));
        let program = crate::parser::parse(&main.replace("import console", "// import").replace(|c: char| c == '\u{0}', "")).unwrap();
        assert!(format!("{program:?}").contains(&format!("{contents:?}")), "{program:?}");
        // A diagnostic on the line shows it as written.
        let at = text.find("WORDS").unwrap();
        let shown = render(&text, &parts, &crate::diagnostic::Diagnostic::new("W0100", at..at + 5, "bad"));
        assert!(shown.ends_with(":3:7: W0100: bad\n  embed WORDS = \"data/words.txt\""), "{shown}");
        let before = tree.key();
        tree.write("data/words.txt", "other");
        assert_ne!(tree.key(), before);
    }

    #[test]
    fn an_embedded_file_is_refused_when_it_is_not_plain_text_beside_the_source() {
        let tree = Tree::new("refused");
        tree.write("data.txt", "x");
        tree.write("raw.bin", [0xff, 0xfe]);
        std::os::unix::fs::symlink(tree.0.join("data.txt"), tree.0.join("link.txt")).unwrap();
        let embed = |line: &str| tree.write("main.wy", format!("{line}\nfn main():\n    return\n"));
        embed("embed A = \"none.txt\""); tree.refused("main.wy:1:1: W0100: embed A");
        embed(&format!("embed A = \"{}\"", tree.0.join("data.txt").display())); tree.refused("the path is relative");
        embed("embed A = \"raw.bin\""); tree.refused("UTF-8");
        embed("embed A = \"link.txt\""); tree.refused("link.txt");
        embed("embed A = \".\""); tree.refused("regular file");
        embed("embed A data.txt"); tree.refused("an embedded file is written");
        embed("embed A = \"data.txt\"\nimport console"); tree.refused("imports come before");
        tree.write("data.txt", "\u{FDD0}");
        embed("embed A = \"data.txt\""); tree.refused("U+FDD0");
        tree.write("data.txt", vec![b'x'; 1 << 20]);
        embed("embed A = \"data.txt\""); tree.refused("bundled source exceeds");
    }

    #[test]
    fn a_package_embeds_only_its_own_files_and_its_digest_covers_them() {
        let tree = Tree::new("package");
        tree.write("main.packages", "words: deps/words/words.wy\n");
        tree.write("main.wy", "import \"@words\"\n\nfn main():\n    return\n");
        tree.write("deps/words/list.txt", "one");
        let package = "embed LIST = \"list.txt\"\npub const WORDS: &'static str = LIST\n";
        tree.write("deps/words/words.wy", package);
        let digest = || digests(&tree.read().unwrap().1, &tree.0).unwrap()[0].clone();
        let first = digest();
        assert_eq!(first.0, "@words");
        tree.write("deps/words/list.txt", "two");
        assert_ne!(first, digest());
        tree.write("deps/words/words.wy", package.replace("list.txt", "../../secret.txt"));
        tree.write("secret.txt", "x");
        tree.refused("may embed only files in its own directory");
        // With nothing embedded, a digest is of the source alone.
        tree.write("deps/words/words.wy", "pub const N = 1\n");
        assert_eq!(digest().1, crate::compiler::proof_digest::pin(b"pub const N = 1\n").unwrap());
    }

    #[test]
    fn a_staged_release_holds_the_files_it_embeds_and_no_others() {
        let tree = Tree::new("release");
        tree.write("main.packages", "words 1.0.0: packages/words/files/words.wy ; requires\n");
        tree.write("main.wy", "import \"@words\"\n\nfn main():\n    return\n");
        tree.write("packages/words/files/words.wy", "import \"in/more.wy\"\nembed LIST = \"list.txt\"\npub const WORDS: &'static str = LIST\n");
        tree.write("packages/words/files/in/more.wy", "embed MORE = \"../in/more.txt\"\npub const M: &'static str = MORE\n");
        tree.write("packages/words/files/list.txt", "one");
        tree.write("packages/words/files/in/more.txt", "two");
        let main = tree.0.join("main.wy");
        let staged = frozen_release_digests(&main).unwrap();
        let bundled = digests(&read_bundle_under(&main, Some(BundleScope::Frozen(&tree.0))).unwrap().1, &tree.0).unwrap();
        // What the inventory pins is what the build reads.
        assert!(merge_release_digests(bundled, Some(&staged)).is_ok());
        tree.write("packages/words/files/extra.txt", "x");
        assert!(frozen_release_digests(&main).unwrap_err().contains("no source embeds the staged file extra.txt"));
    }
}
