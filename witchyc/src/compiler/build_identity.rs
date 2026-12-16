//! Which build of the compiler this is, without reading its executable.
//!
//! The linker writes an identifier it derives from what it linked: `LC_UUID` in a Mach-O image,
//! the GNU build ID in an ELF one. An image without either is read and hashed.
use std::sync::OnceLock;

pub(super) fn build_identity() -> std::io::Result<&'static str> {
    static IDENTITY: OnceLock<String> = OnceLock::new();
    if let Some(known) = IDENTITY.get() { return Ok(known); }
    let identity = match linked() {
        Some(bytes) => format!("linked {}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        None => format!("sha256 {}", super::proof_digest::file(&std::env::current_exe()?)?),
    };
    Ok(IDENTITY.get_or_init(|| identity))
}

#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
fn linked() -> Option<Vec<u8>> {
    const LC_UUID: u32 = 0x1b;
    unsafe extern "C" { static _mh_execute_header: u8; }
    // The loader maps the header and its load commands, which the header counts and sizes, at
    // the start of the running image for as long as it runs.
    let header = &raw const _mh_execute_header;
    let word = |at: usize| unsafe { header.add(at).cast::<u32>().read_unaligned() };
    let (count, size) = (word(16), word(20) as usize);
    let mut at = 32;
    for _ in 0..count {
        let length = word(at + 4) as usize;
        if length < 8 || at + length > 32 + size { return None; }
        if word(at) == LC_UUID && length >= 24 {
            let uuid: [u8; 16] = unsafe { header.add(at + 8).cast::<[u8; 16]>().read_unaligned() };
            return (uuid != [0; 16]).then(|| uuid.to_vec());
        }
        at += length;
    }
    None
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
fn linked() -> Option<Vec<u8>> {
    const NT_GNU_BUILD_ID: u32 = 3;
    unsafe extern "C" fn first(info: *mut libc::dl_phdr_info, _: libc::size_t, out: *mut libc::c_void) -> libc::c_int {
        // The first object listed is the program. Its headers and notes stay mapped while it runs.
        let (info, out) = unsafe { (&*info, &mut *out.cast::<Option<Vec<u8>>>()) };
        if info.dlpi_phdr.is_null() { return 1; }
        let headers = unsafe { std::slice::from_raw_parts(info.dlpi_phdr, info.dlpi_phnum as usize) };
        for note in headers.iter().filter(|header| header.p_type == libc::PT_NOTE) {
            let start = (info.dlpi_addr + note.p_vaddr) as *const u8;
            let mut rest = unsafe { std::slice::from_raw_parts(start, note.p_memsz as usize) };
            while rest.len() >= 12 {
                let word = |at: usize| u32::from_ne_bytes(rest[at..at + 4].try_into().unwrap());
                let (name, text, kind) = (word(0) as usize, word(4) as usize, word(8));
                let body = 12 + name.next_multiple_of(4);
                let (Some(named), Some(found)) = (rest.get(12..12 + name), rest.get(body..body + text)) else { break };
                if kind == NT_GNU_BUILD_ID && named == b"GNU\0" && text >= 16 {
                    *out = Some(found.to_vec());
                    return 1;
                }
                rest = rest.get(body + text.next_multiple_of(4)..).unwrap_or_default();
            }
        }
        1
    }
    let mut found: Option<Vec<u8>> = None;
    unsafe { libc::dl_iterate_phdr(Some(first), (&raw mut found).cast()); }
    found
}

#[cfg(not(all(any(target_os = "macos", target_os = "linux"), target_pointer_width = "64")))]
fn linked() -> Option<Vec<u8>> { None }

#[cfg(test)]
mod tests {
    #[test]
    fn this_build_has_an_identity_of_its_own() {
        let identity = super::build_identity().unwrap();
        assert!(identity.len() >= 32 + "linked ".len(), "{identity}");
        #[cfg(target_os = "macos")]
        {
            let shown = std::process::Command::new("/usr/bin/dwarfdump").arg("--uuid").arg(std::env::current_exe().unwrap()).output();
            if let Ok(shown) = shown && shown.status.success() {
                let text = String::from_utf8_lossy(&shown.stdout).replace('-', "").to_lowercase();
                assert!(text.contains(identity.strip_prefix("linked ").unwrap()), "{text} {identity}");
            }
        }
    }
}
