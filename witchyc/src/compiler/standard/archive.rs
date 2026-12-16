//! The executable, including the index and every payload, is supplied by
//! the toolchain builder. Nothing here opens files named by an application.
use super::{Target, files, pack, proof_digest};
use crate::image::{Image, Reader, Section, Writer};
use std::{collections::BTreeMap, ops::Range, sync::OnceLock};

const STAMP: &str = witchy_library_image::compiler_stamp!();

#[derive(witchy_library_image::Image)]
struct Entry {
    target: Target,
    starts: Vec<usize>,
    digest: String,
    syntax: Range<usize>,
    guard: Range<usize>,
    checked: Range<usize>,
}

#[derive(Clone)]
pub(crate) struct Library {
    pub(crate) end: usize,
    data: &'static [u8],
    syntax: Range<usize>,
    guard: Range<usize>,
    checked: Range<usize>,
}

impl Library {
    pub(crate) fn has_syntax(&self) -> bool {
        !self.syntax.is_empty()
    }
    pub(crate) fn same_syntax(&self, other: &Self) -> bool {
        std::ptr::eq(self.data, other.data) && self.syntax == other.syntax
    }
    pub(crate) fn syntax(&self) -> Option<Section> {
        pack::unpack(self.data, self.syntax.clone())
    }
    pub(crate) fn guard(&self) -> Option<Reader<'static>> {
        Some(Reader::new(self.data.get(self.guard.clone())?))
    }
    pub(crate) fn checked(&self) -> Option<Section> {
        pack::unpack(self.data, self.checked.clone())
    }
}

struct Index {
    entries: Vec<Entry>,
    binding: Option<String>,
    evidence: &'static [u8],
    proofs: OnceLock<Option<BTreeMap<String, String>>>,
    data: &'static [u8],
}

static INSTALLED: OnceLock<&'static [u8]> = OnceLock::new();
fn index() -> Option<&'static Index> {
    static INDEX: OnceLock<Option<Index>> = OnceLock::new();
    let image = *INSTALLED.get()?;
    INDEX
        .get_or_init(|| {
            let index = Index::open(image);
            if index.is_none() {
                trace(|| "ignoring incompatible toolchain image".into());
            }
            index
        })
        .as_ref()
}
static REPORT: OnceLock<bool> = OnceLock::new();

pub(crate) fn trace(message: impl FnOnce() -> String) {
    if *REPORT.get_or_init(|| std::env::var_os("WITCHY_STDLIB_REPORT").is_some()) {
        eprintln!("stdlib {}", message());
    }
}

impl Index {
    fn open(data: &'static [u8]) -> Option<Self> {
        let mut data = Reader::new(data.get(..data.len().checked_sub(64)?)?);
        if data.text()? != STAMP {
            return None;
        }
        let entries = Vec::<Entry>::decode(&mut data)?;
        let binding = Option::<String>::decode(&mut data)?;
        let size = usize::decode(&mut data)?;
        let (evidence, data) = data.data.split_at_checked(size)?;
        Some(Self {
            entries,
            binding,
            evidence,
            proofs: OnceLock::new(),
            data,
        })
    }

    fn select(&self, source: &str, starts: &[usize], target: Target) -> Option<Library> {
        let mut digest = None;
        for entry in &self.entries {
            if entry.target != target || !starts.starts_with(&entry.starts) {
                continue;
            }
            let end = *entry.starts.last()?;
            let actual = digest.get_or_insert_with(|| (end, String::new()));
            if actual.0 != end || actual.1.is_empty() {
                *actual = (
                    end,
                    proof_digest::bytes(source.get(..end)?.as_bytes()).ok()?,
                );
            }
            if actual.1 == entry.digest {
                return Some(Library {
                    end,
                    data: self.data,
                    syntax: entry.syntax.clone(),
                    guard: entry.guard.clone(),
                    checked: entry.checked.clone(),
                });
            }
        }
        None
    }
}

impl Index {
    fn evidence(&self) -> Option<&BTreeMap<String, String>> {
        self.proofs
            .get_or_init(|| {
                let mut input = Reader::new(self.evidence);
                let map = BTreeMap::decode(&mut input)?;
                input.is_empty().then_some(map)
            })
            .as_ref()
    }
}

pub(in crate::compiler) fn proof(key: &str) -> Option<&'static str> {
    let entry = index()?.evidence()?.get(key)?;
    trace(|| "reused verified obligation".into());
    Some(entry)
}

#[doc(hidden)]
pub fn standard_library_info() -> String {
    let (roots, proofs) = index().map_or((0, 0), |index| {
        (
            index.entries.len(),
            index.evidence().map_or(0, BTreeMap::len),
        )
    });
    let current = index()
        .and_then(|index| index.binding.as_ref())
        .is_some_and(|identity| {
            crate::compiler::ready::Binding::configured()
                .ok()
                .flatten()
                .is_some_and(|selected| selected.identity == *identity)
        });
    format!("stamp={STAMP} roots={roots} proofs={proofs} current={current}")
}

pub(crate) fn select(source: &str, starts: &[usize], target: Target) -> Option<Library> {
    if starts.len() < 2 || crate::parser::debug_build() {
        return None;
    }
    index()?.select(source, starts, target)
}

/// Used only by the companion CLI, with bytes linked into this executable.
#[doc(hidden)]
pub fn install_standard_library(data: &'static [u8]) {
    if data.is_empty() || std::env::var_os("WITCHY_STDLIB").is_some_and(|v| v == "off") {
        return;
    }
    let _ = INSTALLED.set(data);
}

#[derive(Default)]
struct Builder {
    entries: Vec<Entry>,
    pack: pack::Pack,
    binding: Option<String>,
    proofs: BTreeMap<String, String>,
}

impl Builder {
    fn build(mut self) -> Result<Vec<u8>, String> {
        self.entries
            .sort_by_key(|e| std::cmp::Reverse(e.starts.len()));
        let mut bytes = Writer::default();
        STAMP.encode(&mut bytes);
        self.entries.encode(&mut bytes);
        self.binding.encode(&mut bytes);
        let mut records = Writer::default();
        self.proofs.encode(&mut records);
        records.len().encode(&mut bytes);
        bytes.extend(records.bytes());
        bytes.extend(self.pack.data);
        let checksum = proof_digest::bytes(&bytes).map_err(|error| error.to_string())?;
        bytes.extend_from_slice(checksum.as_bytes());
        Ok(bytes.bytes())
    }
}

/// Read and check built-in source only. A proof-enabled installation
/// exports successful records from the operator-selected checker.
pub fn standard_library_image(proofs: bool) -> Result<Vec<u8>, String> {
    build(files::STANDARD, proofs)
}

fn build(roots: &[(&str, &str)], proofs: bool) -> Result<Vec<u8>, String> {
    use crate::compiler::{check::BodyCache, compiler_session};
    let mut image = Builder::default();
    let mut session = proofs.then(super::checker).transpose()?;
    image.binding = session
        .as_ref()
        .and_then(|s| s.cache_identity())
        .map(str::to_owned);
    let mut requests = 0;
    for &(file, _) in roots {
        let (source, starts) = files::standard_client(file)?;
        let end = *starts.last().unwrap();
        for target in [Some(Target::Wasm), Target::native_host()]
            .into_iter()
            .flatten()
        {
            let mut parser = crate::parser::Prefix::default();
            let mut bodies = BodyCache::preparing();
            let display = |e| format!("{file}: {}", files::display(&e));
            let (result, reads) = crate::parser::library::preparing(|| {
                crate::compiler::analyze_gated(&source, session.as_mut(), None, || {
                    compiler_session::analyze_with_bodies(
                        &source,
                        &starts,
                        target,
                        Some((&mut bodies, &mut parser)),
                    )
                })
            });
            let (checked, _) = result.map_err(display)?;
            if let Some(session) = session.as_mut() {
                requests += super::verify(&checked, &source, session, &mut image.proofs)
                    .map_err(display)?;
            }
            let syntax = parser.image(reads).unwrap_or_default();
            let (header, checked) = bodies.image().unwrap_or_default();
            trace(|| {
                format!(
                    "{file} {end} syntax={} checked={}",
                    syntax.data.len(),
                    checked.data.len()
                )
            });
            if syntax.data.is_empty() && checked.data.is_empty() {
                continue;
            }
            let syntax = if syntax.data.is_empty() {
                0..0
            } else {
                image.pack.add(syntax)?
            };
            let at = image.pack.data.len();
            image.pack.data.extend(header);
            let guard = at..image.pack.data.len();
            let checked = if checked.data.is_empty() {
                0..0
            } else {
                image.pack.add(checked)?
            };
            image.entries.push(Entry {
                target,
                starts: starts.clone(),
                digest: proof_digest::bytes(source[..end].as_bytes()).map_err(|e| e.to_string())?,
                syntax,
                guard,
                checked,
            });
        }
    }
    eprintln!(
        "Checked {} standard modules, {} proof records, {requests} fresh Lean requests",
        roots.len(),
        image.proofs.len()
    );
    image.build()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
