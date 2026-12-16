//! The only input is this compiler's in-memory Cranelift object. Accept just
//! text, read-only constants, zero-fill and the three relocations used by
//! our ARM64 PIC emitter. Unknown layouts go to Apple's ordinary linker.
use super::{File, Runtime, read32, write32};
use cranelift_object::object::{self, Object, ObjectSection, ObjectSymbol, SymbolSection, macho};

const ENTRY: &str = "_witchy_entry_status";
const GRANTS: &str = "_witchy_entry_grants";
const PLAN: &str = "_witchy_launch_plan";

enum Location {
    Import,
    Constant(usize),
    Zero(usize),
    Code(usize),
}

struct Atom<'a> {
    name: &'a str,
    location: Location,
    size: usize,
    references: Vec<macho::RelocationInfo>,
}

pub(super) struct Application<'a> {
    atoms: Vec<Atom<'a>>,
    text: &'a [u8],
    data: &'a [u8],
    live: Vec<usize>,
}

impl<'a> Application<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Option<Self> {
        let file = File::parse(bytes).ok()?;
        let endian = file.endian();
        let bss = file.section_by_name("__bss");
        if let Some(section) = &bss {
            if section.kind() != object::SectionKind::UninitializedData
                || section.align() > 16
                || !section.macho_relocations().ok()?.is_empty()
            {
                return None;
            }
        }
        if file.kind() != object::ObjectKind::Relocatable
            || file.architecture() != object::Architecture::Aarch64
            || !file
                .macho_header()
                .flags
                .get(endian)
                .contains(macho::MH_SUBSECTIONS_VIA_SYMBOLS)
            || file.sections().count() != 2 + usize::from(bss.is_some())
        {
            return None;
        }
        let code = file.section_by_name("__text")?;
        let constants = file.section_by_name("__const")?;
        if code.align() > 16
            || constants.align() > 16
            || !constants.macho_relocations().ok()?.is_empty()
        {
            return None;
        }
        let text = code.data().ok()?;
        let data = constants.data().ok()?;
        let mut atoms = Vec::new();
        let mut functions = Vec::new();
        let mut fields = Vec::new();
        let mut zero = Vec::new();
        let mut entry = None;
        for symbol in file.symbols() {
            let name = symbol.name().ok()?;
            let idx = symbol.index().0;
            if idx != atoms.len() || symbol.is_weak() {
                return None;
            }
            let location = match symbol.section() {
                SymbolSection::Undefined if name.starts_with("_witchy_") => Location::Import,
                SymbolSection::Section(s) if s == code.index() => {
                    let offset = symbol.address().checked_sub(code.address())? as usize;
                    if offset % 4 != 0 || text.len() % 4 != 0 {
                        return None;
                    }
                    if name == ENTRY {
                        if !symbol.is_global() || entry.replace(idx).is_some() {
                            return None;
                        }
                    } else if !symbol.is_local() {
                        return None;
                    }
                    functions.push((offset, idx));
                    Location::Code(offset)
                }
                SymbolSection::Section(s) if s == constants.index() => {
                    let offset = symbol.address().checked_sub(constants.address())? as usize;
                    if symbol.is_global() {
                        match name {
                            GRANTS | PLAN => (),
                            "_witchy_secret_slots"
                            | "_witchy_foreign_code"
                            | "_witchy_crypto_requirements"
                                if data.get(offset) == Some(&0) =>
                            {
                                ()
                            }
                            _ => return None,
                        }
                    }
                    fields.push((offset, idx));
                    Location::Constant(offset)
                }
                SymbolSection::Section(s) if bss.as_ref().is_some_and(|z| z.index() == s) => {
                    if !symbol.is_local() {
                        return None;
                    }
                    let offset = symbol.address().checked_sub(bss.as_ref()?.address())? as usize;
                    zero.push((offset, idx));
                    Location::Zero(offset)
                }
                _ => return None,
            };
            atoms.push(Atom {
                name,
                location,
                size: 0,
                references: Vec::new(),
            });
        }
        for (sorted, mut end) in [
            (&mut functions, text.len()),
            (&mut fields, data.len()),
            (&mut zero, bss.as_ref().map_or(0, |z| z.size() as usize)),
        ] {
            sorted.sort_unstable();
            for &(offset, i) in sorted.iter().rev() {
                if offset >= end {
                    return None;
                }
                atoms[i].size = end - offset;
                end = offset;
            }
            if end != 0 {
                return None;
            }
        }
        // Rust's external references bind these two atoms at these offsets
        // in each runtime image. Copy the checked plan, including its NUL.
        let &(0, grants) = fields.first()? else {
            return None;
        };
        let &(8, plan) = fields.get(1)? else {
            return None;
        };
        if atoms[grants].name != GRANTS
            || atoms[plan].name != PLAN
            || data.get(8 + atoms[plan].size - 1) != Some(&0)
        {
            return None;
        }
        // Each GOT address in our PIC output is a single adjacent ADRP/LDR
        // pair. Mach-O lists the LDR first, in descending address order.
        let mut pending = None;
        let mut previous = text.len();
        for raw in code.macho_relocations().ok()? {
            if raw.r_scattered(endian, macho::CPU_TYPE_ARM64) {
                return None;
            }
            let mut r = raw.info(endian);
            let offset = r.r_address as usize;
            if !r.r_extern
                || r.r_length != 2
                || offset % 4 != 0
                || offset + 4 > previous
                || r.r_symbolnum as usize >= atoms.len()
                || !matches!(
                    (r.r_type, r.r_pcrel),
                    (
                        macho::ARM64_RELOC_BRANCH26 | macho::ARM64_RELOC_GOT_LOAD_PAGE21,
                        true
                    ) | (macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12, false)
                )
            {
                return None;
            }
            previous = offset;
            let (start, owner) = functions[functions
                .partition_point(|&(at, _)| at <= offset)
                .checked_sub(1)?];
            let target = &atoms[r.r_symbolnum as usize];
            match r.r_type {
                macho::ARM64_RELOC_BRANCH26
                    if pending.is_none()
                        && matches!(target.location, Location::Code(_) | Location::Import)
                        && target.name != super::WINDOW =>
                {
                    ()
                }
                macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12 if pending.is_none() => {
                    pending = Some((
                        owner,
                        offset,
                        r.r_symbolnum,
                        (read32(text, offset)? >> 5) & 31,
                    ));
                }
                macho::ARM64_RELOC_GOT_LOAD_PAGE21
                    if pending.take()
                        == Some((owner, offset + 4, r.r_symbolnum, read32(text, offset)? & 31)) =>
                {
                    ()
                }
                _ => return None,
            }
            r.r_address -= start as u32;
            atoms[owner].references.push(r);
        }

        if pending.is_some() {
            return None;
        }

        // Keep references to functions taken as values as well as direct
        // calls. A self-edge or a recursive component is visited just once.
        let mut live = vec![entry?, grants, plan];
        let mut seen = vec![false; atoms.len()];
        for &i in &live {
            seen[i] = true;
        }
        let mut cursor = 0;
        while cursor < live.len() {
            for fix in &atoms[live[cursor]].references {
                let target = fix.r_symbolnum as usize;
                if !std::mem::replace(&mut seen[target], true) {
                    live.push(target);
                }
            }
            cursor += 1;
        }
        Some(Self {
            atoms,
            text,
            data,
            live,
        })
    }

    pub(super) fn needs_directory(&self) -> bool {
        self.live.iter().any(|&i| {
            let atom = &self.atoms[i];
            matches!(atom.location, Location::Import) && super::slots::directory(atom.name)
        })
    }

    pub(super) fn link(&self, runtime: &Runtime) -> Option<Vec<u8>> {
        let mut targets = vec![0; self.atoms.len()];
        let mut cursor = runtime.code.start;
        let mut names = Vec::new();
        // The entry goes first. Runtime calls to it have already been linked.
        for &i in &self.live {
            let atom = &self.atoms[i];
            targets[i] = match atom.location {
                Location::Import => *runtime.exports.get(atom.name)?,
                Location::Code(_) => {
                    let at = cursor.next_multiple_of(16);
                    cursor = at.checked_add(atom.size)?;
                    if cursor > runtime.code.end {
                        return None;
                    }
                    if atom.name != ENTRY {
                        names.push((at, atom.name));
                    }
                    at
                }
                Location::Zero(offset) => {
                    let at = runtime.zero.start.checked_add(offset)?;
                    if at.checked_add(atom.size)? > runtime.zero.end {
                        return None;
                    }
                    at
                }
                Location::Constant(offset) => {
                    let at = runtime.constants.start + offset;
                    if at.checked_add(atom.size)? > runtime.constants.end {
                        return None;
                    }
                    at
                }
            };
        }

        let mut image = runtime.image.to_vec();
        for &i in &self.live {
            let atom = &self.atoms[i];
            let start = targets[i];
            let bytes = match atom.location {
                Location::Import | Location::Zero(_) => continue,
                Location::Code(pos) => &self.text[pos..pos + atom.size],
                Location::Constant(pos) => &self.data[pos..pos + atom.size],
            };
            image[start..start + atom.size].copy_from_slice(bytes);
            for fix in &atom.references {
                let at = start + fix.r_address as usize;
                let target = targets[fix.r_symbolnum as usize];
                let inst = relocate(read32(&image, at)?, fix.r_type, at, target)?;
                write32(&mut image, at, inst)?;
            }
        }
        runtime
            .tables
            .finish(image, &names, runtime.base, runtime.section)
    }
}

// All addresses are offsets in the same page-aligned, position-independent
// executable. Reject nonzero embedded addends and unknown instructions.
fn relocate(insn: u32, kind: macho::RelocationType, pc: usize, target: usize) -> Option<u32> {
    match kind {
        macho::ARM64_RELOC_BRANCH26 if insn & 0x7fff_ffff == 0x1400_0000 => {
            let delta = target as i64 - pc as i64;
            if delta & 3 != 0 || !(-(1 << 27)..(1 << 27)).contains(&delta) {
                return None;
            }
            Some(insn | ((delta >> 2) as u32 & 0x03ff_ffff))
        }
        macho::ARM64_RELOC_GOT_LOAD_PAGE21 if insn & !31 == 0x9000_0000 && insn & 31 != 31 => {
            // ADRP uses architectural 4 KiB pages, including on 16 KiB hosts.
            let pages = (target >> 12) as i64 - (pc >> 12) as i64;
            if !(-(1 << 20)..(1 << 20)).contains(&pages) {
                return None;
            }
            Some(insn | ((pages as u32 & 3) << 29) | ((pages as u32 & 0x1f_fffc) << 3))
        }
        macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12
            if insn & !0x3ff == 0xf940_0000 && insn & 31 != 31 && (insn >> 5) & 31 != 31 =>
        {
            // A non-interposable definition in this image needs no GOT entry.
            // Replace LDR Xt,[Xn] with ADD Xt,Xn,#pageoff, preserving both registers.
            Some(0x9100_0000 | ((target as u32 & 4095) << 10) | (insn & 0x3ff))
        }
        _ => None,
    }
}

#[test]
fn arm64_fixups_are_signed_bounded_and_keep_registers() {
    use macho::{
        ARM64_RELOC_BRANCH26 as branch, ARM64_RELOC_GOT_LOAD_PAGE21 as page,
        ARM64_RELOC_GOT_LOAD_PAGEOFF12 as low,
    };
    assert_eq!(relocate(0x9400_0000, branch, 4, 0), Some(0x97ff_ffff));
    assert_eq!(
        relocate(0x1400_0000, branch, 0, (1 << 27) - 4),
        Some(0x15ff_ffff)
    );
    assert_eq!(relocate(0x1400_0000, branch, 1 << 27, 0), Some(0x1600_0000));
    assert_eq!(relocate(0x1400_0000, branch, 0, 1 << 27), None);
    assert_eq!(relocate(0x1400_0000, branch, (1 << 27) + 4, 0), None);
    assert_eq!(relocate(0x1400_0000, branch, 0, 2), None);
    assert_eq!(relocate(0x1400_0001, branch, 0, 0), None);
    assert_eq!(
        relocate(0x9000_0010, page, 0xffc, 0x1003),
        Some(0xb000_0010)
    );
    assert_eq!(relocate(0x9000_0004, page, 0x1000, 8), Some(0xf0ff_ffe4));
    assert_eq!(relocate(0x9000_0000, page, 0, 1 << 32), None);
    assert_eq!(relocate(0xf940_0207, low, 0, 0x1fff), Some(0x913f_fe07));
    for invalid in [0x9100_0000, 0xf940_0400, 0xf940_001f, 0xf940_03e0] {
        assert_eq!(relocate(invalid, low, 0, 0), None);
    }
}
