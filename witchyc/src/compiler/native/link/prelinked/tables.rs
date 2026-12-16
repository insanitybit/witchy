//! The system linker has resolved all dynamic fixups and exports. Keep those
//! tables in place. Rebuild only the trailing function starts, local symbols,
//! indirect indices, strings and ad hoc signature for the new executable.
use super::{File, sha256};
use cranelift_object::object::{
    self, LittleEndian as LE,
    macho::*,
    pod,
    write::macho::{CodeDirectory, CodeSignatureEncoder},
};

type Data = LinkeditDataCommand<LE>;
type Segment = SegmentCommand64<LE>;
type Symbols = SymtabCommand<LE>;
type Dynamic = DysymtabCommand<LE>;

pub(super) struct Tables {
    image: &'static [u8],
    segment: usize,
    uuid: usize,
    starts: usize,
    data_in_code: usize,
    symbols: usize,
    dynamic: usize,
    signature: usize,
    functions: Vec<usize>,
    directory: CodeDirectory,
}

fn get<T: pod::Pod>(bytes: &[u8], offset: usize) -> Option<T> {
    Some(*pod::from_bytes::<T>(bytes.get(offset..)?).ok()?.0)
}

fn put<T: pod::Pod>(bytes: &mut [u8], offset: usize, command: &T) -> Option<()> {
    bytes
        .get_mut(offset..offset + size_of::<T>())?
        .copy_from_slice(pod::bytes_of(command));
    Some(())
}

impl Tables {
    pub(super) fn parse(file: &File<'static>) -> Option<Self> {
        let image = file.data();
        let (mut segment, mut uuid, mut starts, mut data_in_code) = (None, None, None, None);
        let (mut symbols, mut dynamic, mut signature) = (None, None, None);
        let mut commands = file.macho_load_commands().ok()?;
        let mut fixed_end = 0;
        while let Some(cmd) = commands.next().ok()? {
            let at = cmd.offset() as usize;
            let slot = match cmd.cmd() {
                LC_SEGMENT_64 => {
                    let seg: &Segment = cmd.data().ok()?;
                    if !seg.segname.starts_with(b"__LINKEDIT\0") {
                        continue;
                    }
                    &mut segment
                }
                LC_UUID => &mut uuid,
                LC_FUNCTION_STARTS => &mut starts,
                LC_DATA_IN_CODE => &mut data_in_code,
                LC_SYMTAB => &mut symbols,
                LC_DYSYMTAB => &mut dynamic,
                LC_CODE_SIGNATURE => &mut signature,
                LC_DYLD_CHAINED_FIXUPS | LC_DYLD_EXPORTS_TRIE => {
                    let data: &Data = cmd.data().ok()?;
                    fixed_end =
                        fixed_end.max(data.dataoff.get(LE).checked_add(data.datasize.get(LE))?);
                    continue;
                }
                LC_LOAD_DYLINKER | LC_LOAD_DYLIB | LC_BUILD_VERSION | LC_SOURCE_VERSION
                | LC_MAIN => continue,
                _ => return None,
            };
            if slot.replace(at).is_some() {
                return None;
            }
        }

        let seg: Segment = get(image, segment?)?;
        let syms: Symbols = get(image, symbols?)?;
        let dyns: Dynamic = get(image, dynamic?)?;
        let fun: Data = get(image, starts?)?;
        let dic: Data = get(image, data_in_code?)?;
        let sign: Data = get(image, signature?)?;
        // Only accept this layout. In particular, no unaccounted index table
        // or relocation may need adjusting when we insert local symbols.
        if seg.fileoff.get(LE) + seg.filesize.get(LE) != image.len() as u64
            || fixed_end > fun.dataoff.get(LE)
            || dic.datasize.get(LE) != 0
            || fun.dataoff.get(LE) + fun.datasize.get(LE) != syms.symoff.get(LE)
            || dyns.ilocalsym.get(LE) != 0
            || dyns.nlocalsym.get(LE) != dyns.iextdefsym.get(LE)
            || dyns.iextdefsym.get(LE) + dyns.nextdefsym.get(LE) != dyns.iundefsym.get(LE)
            || dyns.iundefsym.get(LE) + dyns.nundefsym.get(LE) != syms.nsyms.get(LE)
            || dyns.ntoc.get(LE)
                | dyns.nmodtab.get(LE)
                | dyns.nextrefsyms.get(LE)
                | dyns.nextrel.get(LE)
                | dyns.nlocrel.get(LE)
                != 0
            || syms.symoff.get(LE) + syms.nsyms.get(LE) * 16 != dyns.indirectsymoff.get(LE)
            || (dyns.indirectsymoff.get(LE) + dyns.nindirectsyms.get(LE) * 4).next_multiple_of(8)
                != syms.stroff.get(LE)
            || syms.stroff.get(LE) + syms.strsize.get(LE) > sign.dataoff.get(LE)
            || sign.dataoff.get(LE) + sign.datasize.get(LE) != image.len() as u32
        {
            return None;
        }
        let functions = fun
            .function_starts(LE, image, 0)
            .ok()?
            .map(|v| v.ok().map(|addr| addr as usize))
            .collect::<Option<_>>()?;
        let sig = sign.code_signature(LE, image).ok()?;
        if sig.index().len() != 1 {
            return None;
        }
        let blob = sig.blobs().next().ok()??;
        if blob.slot() != CSSLOT_CODEDIRECTORY {
            return None;
        }
        let cd = blob.code_directory().ok()??;
        let directory = CodeDirectory::from_raw(&cd);
        if directory.version != CS_SUPPORTSEXECSEG
            || directory.flags != (CS_LINKER_SIGNED | CS_ADHOC)
            || directory.exec_seg_flags != CS_EXECSEG_MAIN_BINARY
            || directory.platform != 0
            || directory.scatter_offset != 0
            || directory.team_offset != 0
            || directory.hash_type != CS_HASHTYPE_SHA256
            || directory.hash_size != 32
            || directory.page_size != 12
            || directory.n_special_slots != 0
            || directory.code_limit != u64::from(sign.dataoff.get(LE))
            || cd.ident().ok()? != b"image"
        {
            return None;
        }
        Some(Self {
            image,
            segment: segment?,
            uuid: uuid?,
            starts: starts?,
            data_in_code: data_in_code?,
            symbols: symbols?,
            dynamic: dynamic?,
            signature: signature?,
            functions,
            directory,
        })
    }

    pub(super) fn finish(
        &self,
        mut bytes: Vec<u8>,
        names: &[(usize, &str)],
        base: u64,
        section: u8,
    ) -> Option<Vec<u8>> {
        let mut fun: Data = get(self.image, self.starts)?;
        let mut dic: Data = get(self.image, self.data_in_code)?;
        let mut syms: Symbols = get(self.image, self.symbols)?;
        let mut dyns: Dynamic = get(self.image, self.dynamic)?;
        let mut seg: Segment = get(self.image, self.segment)?;
        let mut sign: Data = get(self.image, self.signature)?;
        let old_sym = syms.symoff.get(LE) as usize;
        let old_indirect = dyns.indirectsymoff.get(LE) as usize;
        let old_strings = syms.stroff.get(LE) as usize;
        let strings = &self.image[old_strings..old_strings + syms.strsize.get(LE) as usize];
        let count = names.len() as u32;
        let local = dyns.nlocalsym.get(LE);

        bytes.truncate(fun.dataoff.get(LE) as usize);
        let mut functions = self.functions.clone();
        functions.extend(names.iter().map(|&(addr, _)| addr));
        functions.sort_unstable();
        let mut prev = 0;
        for addr in functions {
            let mut delta = addr.checked_sub(prev)?;
            if delta == 0 {
                return None;
            }
            while delta >= 128 {
                bytes.push(delta as u8 | 128);
                delta >>= 7;
            }
            bytes.push(delta as u8);
            prev = addr;
        }
        bytes.push(0);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        fun.datasize
            .set(LE, bytes.len() as u32 - fun.dataoff.get(LE));
        dic.dataoff.set(LE, bytes.len() as u32);
        syms.symoff.set(LE, bytes.len() as u32);
        syms.nsyms.set(LE, syms.nsyms.get(LE) + count);
        dyns.nlocalsym.set(LE, local + count);
        dyns.iextdefsym.set(LE, local + count);
        dyns.iundefsym.set(LE, dyns.iundefsym.get(LE) + count);
        let insert = old_sym + local as usize * size_of::<Nlist64<LE>>();
        bytes.extend_from_slice(&self.image[old_sym..insert]);
        let mut extra = Vec::new();
        for &(addr, name) in names {
            let label = Nlist64 {
                n_strx: object::U32::new(LE, (strings.len() + extra.len()) as u32),
                n_type: SymbolFlags(N_SECT.0),
                n_sect: section,
                n_desc: object::U16::new(LE, SymbolDesc(0)),
                n_value: object::U64::new(LE, base + addr as u64),
            };
            bytes.extend_from_slice(pod::bytes_of(&label));
            extra.extend_from_slice(name.as_bytes());
            extra.push(0);
        }
        bytes.extend_from_slice(&self.image[insert..old_indirect]);
        dyns.indirectsymoff.set(LE, bytes.len() as u32);
        for entry in self.image[old_indirect..old_strings]
            .chunks_exact(4)
            .take(dyns.nindirectsyms.get(LE) as usize)
        {
            let index = u32::from_le_bytes(entry.try_into().ok()?);
            let new = match IndirectSymbol(index).index() {
                Some(i) if i >= local => i.checked_add(count)?,
                _ => index,
            };
            bytes.extend_from_slice(&new.to_le_bytes());
        }
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        syms.stroff.set(LE, bytes.len() as u32);
        bytes.extend_from_slice(strings);
        bytes.extend_from_slice(&extra);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        syms.strsize
            .set(LE, bytes.len() as u32 - syms.stroff.get(LE));
        bytes.resize(bytes.len().next_multiple_of(16), 0);

        // The linker signed the runtime ad hoc. Preserve its flags, page
        // size and execution range, and seal every page of the new file.
        let encoder = CodeSignatureEncoder;
        let mut cd = self.directory.clone();
        let id = b"image\0";
        cd.ident_offset = encoder.code_directory_size(cd.version);
        cd.hash_offset = cd.ident_offset + id.len() as u32;
        cd.code_limit = bytes.len() as u64;
        cd.n_code_slots = bytes.len().div_ceil(4096) as u32;
        cd.length = cd.hash_offset + 32 * cd.n_code_slots;
        let offset = encoder.super_blob_size() + encoder.blob_index_size();
        let length = offset + cd.length;
        let padded = length.next_multiple_of(8);
        sign.dataoff.set(LE, bytes.len() as u32);
        sign.datasize.set(LE, padded);
        let size = cd.code_limit + u64::from(padded) - seg.fileoff.get(LE);
        seg.filesize.set(LE, size);
        seg.vmsize.set(LE, size.next_multiple_of(16384));
        put(&mut bytes, self.segment, &seg)?;
        put(&mut bytes, self.starts, &fun)?;
        put(&mut bytes, self.data_in_code, &dic)?;
        put(&mut bytes, self.symbols, &syms)?;
        put(&mut bytes, self.dynamic, &dyns)?;
        put(&mut bytes, self.signature, &sign)?;
        let mut uuid: UuidCommand<LE> = get(&bytes, self.uuid)?;
        uuid.uuid.copy_from_slice(&sha256(&bytes).ok()?[..16]);
        uuid.uuid[6] = (uuid.uuid[6] & 15) | 0x80;
        uuid.uuid[8] = (uuid.uuid[8] & 63) | 0x80;
        put(&mut bytes, self.uuid, &uuid)?;

        let mut signature = Vec::with_capacity(padded as usize);
        encoder.signature_super_blob(&mut signature, length, 1);
        encoder.blob_index(&mut signature, CSSLOT_CODEDIRECTORY, offset);
        encoder.code_directory(&mut signature, &cd);
        signature.extend_from_slice(id);
        for page in bytes.chunks(4096) {
            signature.extend_from_slice(&sha256(page).ok()?);
        }
        if signature.len() != length as usize {
            return None;
        }
        signature.resize(padded as usize, 0);
        bytes.extend_from_slice(&signature);
        Some(bytes)
    }
}
