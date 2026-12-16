//! Finish a plain ARM64 executable in process. The only reusable bytes are
//! compiler-owned, Apple-linked runtime images. A changed shape, unsupported
//! import or relocation, or any other mismatch takes the normal driver path.
mod application;
#[path = "slots.rs"]
mod slots;
mod tables;

use crate::compiler::proof_digest::sha256;
use cranelift_object::object::{
    self, LittleEndian, Object, ObjectSection, ObjectSegment, ObjectSymbol,
    read::macho::MachOFile64,
};
use std::{collections::BTreeMap, ops::Range, path::Path, sync::OnceLock};

const WINDOW: &str = "_witchy_output_window";

type File<'a> = MachOFile64<'a, LittleEndian>;

fn read32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn write32(bytes: &mut [u8], at: usize, value: u32) -> Option<()> {
    bytes
        .get_mut(at..at + 4)?
        .copy_from_slice(&value.to_le_bytes());
    Some(())
}

struct Runtime {
    image: &'static [u8],
    base: u64,
    section: u8,
    code: Range<usize>,
    constants: Range<usize>,
    zero: Range<usize>,
    exports: BTreeMap<&'static str, usize>,
    tables: tables::Tables,
}

impl Runtime {
    fn parse(image: &'static [u8], (text_size, data_size): (usize, usize)) -> Option<Self> {
        let file = File::parse(image).ok()?;
        if file.kind() != object::ObjectKind::Executable
            || file.architecture() != object::Architecture::Aarch64
        {
            return None;
        }
        let text = file.segments().find(|s| s.name() == Ok(Some("__TEXT")))?;
        if text.file_range().0 != 0 || text.address() % 16384 != 0 {
            return None;
        }
        let base = text.address();
        let code = file.section_by_name("__text")?;
        let constants = file.section_by_name("__const")?;
        if code.segment_name().ok()?? != "__TEXT" || constants.segment_name().ok()?? != "__TEXT" {
            return None;
        }
        let section = code.index().0.try_into().ok()?;
        let slot = |name: &str, size: usize, expected: object::SectionIndex| {
            let symbol = file.symbol_by_name(name)?;
            let section = file.section_by_index(expected).ok()?;
            let (offset, length) = section.file_range()?;
            let start = symbol.address().checked_sub(base)?;
            if symbol.section_index()? != expected
                || offset != section.address().checked_sub(base)?
                || start % 16 != 0
                || start < offset
                || start.checked_add(size as u64)? > offset + length
            {
                return None;
            }
            let range = start as usize..start as usize + size;
            image
                .get(range.clone())?
                .iter()
                .all(|&b| b == 0)
                .then_some(range)
        };
        let code_range = slot("_witchy_entry_status", text_size, code.index())?;
        let constants_range = slot("_witchy_entry_grants", data_size, constants.index())?;
        let launch = file.symbol_by_name("_witchy_launch_plan")?;
        if launch.section_index()? != constants.index()
            || launch.address() != base + constants_range.start as u64 + 8
        {
            return None;
        }
        let storage = file.symbol_by_name("_witchy_application_storage")?;
        let bss = file.section_by_index(storage.section_index()?).ok()?;
        let start = storage.address().checked_sub(base)? as usize;
        let zero = start..start.checked_add(slots::ZERO)?;
        if bss.kind() != object::SectionKind::UninitializedData
            || bss.segment_name().ok()?? != "__DATA"
            || start % 16 != 0
            || storage.address() < bss.address()
            || base + zero.end as u64 > bss.address() + bss.size()
        {
            return None;
        }
        let mut exports = BTreeMap::new();
        for sym in file.symbols() {
            if !sym.is_global() {
                continue;
            }
            let name = sym.name().ok()?;
            if !name.starts_with("_witchy_") || name == "_witchy_entry_status" {
                continue;
            }
            if name == WINDOW {
                let section = file.section_by_index(sym.section_index()?).ok()?;
                if section.kind() != object::SectionKind::UninitializedData
                    || section.segment_name().ok()?? != "__DATA"
                {
                    return None;
                }
            } else if sym.section_index() != Some(code.index()) {
                continue;
            }
            let addr = sym.address().checked_sub(base)? as usize;
            if code_range.contains(&addr)
                || zero.contains(&addr)
                || exports.insert(name, addr).is_some()
            {
                return None;
            }
        }
        Some(Self {
            image,
            base,
            section,
            code: code_range,
            constants: constants_range,
            exports,
            zero,
            tables: tables::Tables::parse(&file)?,
        })
    }
}

#[repr(align(8))]
struct Aligned<T>(T);

// The object reader needs aligned Mach-O load commands. Parse each
// compiler-owned image once, and only if a program needs that image.
macro_rules! runtime {
    ($name:ident, $size:expr) => {
        fn $name() -> Option<&'static Runtime> {
            const BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/", stringify!($name)));
            static IMAGE: Aligned<[u8; BYTES.len()]> = Aligned(*include_bytes!(concat!(
                env!("OUT_DIR"),
                "/",
                stringify!($name)
            )));
            static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
            RUNTIME
                .get_or_init(|| Runtime::parse(&IMAGE.0, $size))
                .as_ref()
        }
    };
}
runtime!(compact, slots::COMPACT);
runtime!(standard, slots::STANDARD);
runtime!(directory, slots::DIRECTORY);

pub(super) fn link(object: &[u8]) -> Option<Vec<u8>> {
    // Bound scratch space even if most of a very large object is dead.
    if object.len() > 1024 * 1024 {
        return None;
    }
    let sdk = Path::new(include_str!(concat!(env!("OUT_DIR"), "/prelink-sdk")));
    // The command-line tools also set SDKROOT and LIBRARY_PATH for programs
    // launched via xcrun, including the system Python.
    if std::env::var_os("WITCHY_NATIVE_PRELINK").as_deref() == Some(std::ffi::OsStr::new("0"))
        || std::env::var_os("SDKROOT").is_some_and(|p| Path::new(&p) != sdk)
        || std::env::var_os("LIBRARY_PATH").is_some_and(|p| {
            p != "/usr/local/lib"
                || ["libSystem.tbd", "libSystem.dylib", "libSystem.a"]
                    .iter()
                    .any(|name| Path::new(&p).join(name).try_exists().unwrap_or(true))
        })
        || slots::OVERRIDES
            .iter()
            .any(|key| std::env::var_os(key).is_some())
        || slots::host(sdk).ok()? != include_bytes!(concat!(env!("OUT_DIR"), "/prelink-host"))
    {
        return None;
    }
    let app = application::Application::parse(object)?;
    if app.needs_directory() {
        app.link(directory()?)
    } else {
        compact()
            .and_then(|rt| app.link(rt))
            .or_else(|| app.link(standard()?))
    }
}

#[cfg(test)]
mod tests;
