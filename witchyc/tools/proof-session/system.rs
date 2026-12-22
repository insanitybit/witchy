// Which system libraries this process runs with. The checker's packed imports hold addresses in
// them, so an image made with one set is refused with another. Used by the compiler, by the tool
// that builds the helper and, without the standard library, by the helper itself.

/// Room for any identity.
pub const LONGEST: usize = 128;

/// macOS has one cache of all system libraries, and an identity for it.
#[cfg(target_os = "macos")]
pub const FIELD: &str = "darwin_shared_cache_uuid=";
/// The build IDs of glibc's libraries: `libc.so.6`, the loader and `libm.so.6`.
#[cfg(not(target_os = "macos"))]
pub const FIELD: &str = "glibc_build_ids=";

/// Write the identity and give its length. A process that has not loaded `libm` leaves its ID out.
#[cfg(target_os = "macos")]
pub fn identity(out: &mut [u8; LONGEST]) -> Option<usize> {
    unsafe extern "C" {
        fn _dyld_get_shared_cache_uuid(uuid: *mut u8) -> bool;
    }
    let mut uuid = [0u8; 16];
    if !unsafe { _dyld_get_shared_cache_uuid(uuid.as_mut_ptr()) } {
        return None;
    }
    let mut end = 0;
    for (index, byte) in uuid.into_iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            out[end] = b'-';
            end += 1;
        }
        end = hex(byte, out, end);
    }
    Some(end)
}

#[cfg(target_os = "linux")]
pub fn identity(out: &mut [u8; LONGEST]) -> Option<usize> {
    let mut end = 0;
    for (index, library) in [b"libc.so.6".as_slice(), b"ld-linux", b"libm.so.6"].into_iter().enumerate() {
        let mut wanted = linux::Wanted { library, id: [0; 20], found: false };
        unsafe { linux::dl_iterate_phdr(linux::visit, &mut wanted) };
        if !wanted.found {
            if index == 2 { break; }
            return None;
        }
        if index != 0 {
            out[end] = b'-';
            end += 1;
        }
        for byte in wanted.id { end = hex(byte, out, end); }
    }
    Some(end)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn identity(_: &mut [u8; LONGEST]) -> Option<usize> { None }

/// Whether an image made with the libraries `made` names may be used with those of `now`, which
/// may lack the last.
pub fn same(made: &[u8], now: &[u8]) -> bool {
    !now.is_empty() && made.starts_with(now) && matches!(made.get(now.len()), None | Some(b'-'))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hex(byte: u8, out: &mut [u8; LONGEST], at: usize) -> usize {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    out[at] = DIGITS[usize::from(byte >> 4)];
    out[at + 1] = DIGITS[usize::from(byte & 15)];
    at + 2
}

#[cfg(target_os = "linux")]
mod linux {
    use core::ffi::{CStr, c_char, c_int};

    /// The start of `struct dl_phdr_info`, on 64-bit Linux.
    #[repr(C)]
    pub struct Object {
        address: usize,
        name: *const c_char,
        headers: *const Header,
        count: u16,
    }
    /// `Elf64_Phdr`
    #[repr(C)]
    pub struct Header {
        kind: u32,
        flags: u32,
        offset: u64,
        address: u64,
        physical: u64,
        file_size: u64,
        size: u64,
        align: u64,
    }
    pub struct Wanted<'a> {
        pub library: &'a [u8],
        pub id: [u8; 20],
        pub found: bool,
    }
    unsafe extern "C" {
        pub fn dl_iterate_phdr(visit: unsafe extern "C" fn(*const Object, usize, *mut Wanted) -> c_int, wanted: *mut Wanted) -> c_int;
    }

    const NOTES: u32 = 4;
    const BUILD_ID: u32 = 3;

    pub unsafe extern "C" fn visit(object: *const Object, _: usize, wanted: *mut Wanted) -> c_int {
        let (object, wanted) = unsafe { (&*object, &mut *wanted) };
        if object.name.is_null() { return 0; }
        let path = unsafe { CStr::from_ptr(object.name) }.to_bytes();
        let file = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
        if !file.starts_with(wanted.library) { return 0; }
        for index in 0..usize::from(object.count) {
            let header = unsafe { &*object.headers.add(index) };
            if header.kind != NOTES { continue; }
            let notes = unsafe { core::slice::from_raw_parts((object.address + header.address as usize) as *const u8, header.size as usize) };
            if let Some(id) = build_id(notes, if header.align == 8 { 8 } else { 4 }) {
                wanted.id = id;
                wanted.found = true;
                return 1;
            }
        }
        0
    }

    /// The build ID among notes, each a header of three words, a name and its content.
    fn build_id(mut notes: &[u8], align: usize) -> Option<[u8; 20]> {
        let word = |bytes: &[u8], at: usize| Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        loop {
            let (name, content, kind) = (word(notes, 0)? as usize, word(notes, 4)? as usize, word(notes, 8)?);
            let start = (12 + name).next_multiple_of(align);
            let found = notes.get(start..start.checked_add(content)?)?;
            if kind == BUILD_ID && notes.get(12..12 + name) == Some(b"GNU\0") { return found.try_into().ok(); }
            notes = notes.get((start + content).next_multiple_of(align)..)?;
        }
    }
}
