//! Plain console rendering. The launcher charges the original input bytes.

fn hex(nibble: u8) -> u8 {
    if nibble < 10 {
        b'0' + nibble
    } else {
        b'a' + (nibble - 10)
    }
}

fn render(bytes: &[u8], line_start: &mut bool, mut write: impl FnMut(&[u8]) -> bool) -> bool {
    for &byte in bytes {
        if *line_start && !write(b"| ") {
            return false;
        }
        *line_start = byte == b'\n';
        if byte == b'\n' || byte == b'\t' || (0x20..=0x7e).contains(&byte) {
            if !write(core::slice::from_ref(&byte)) {
                return false;
            }
        } else if !write(&[b'\\', b'x', hex(byte >> 4), hex(byte & 15)]) {
            return false;
        }
    }
    true
}

#[cfg(not(test))]
unsafe extern "C" {
    safe fn isatty(fd: core::ffi::c_int) -> core::ffi::c_int;
    fn fputc(byte: core::ffi::c_int, stream: *mut core::ffi::c_void) -> core::ffi::c_int;
    fn putc_unlocked(byte: core::ffi::c_int, stream: *mut core::ffi::c_void) -> core::ffi::c_int;
    fn fwrite(bytes: *const u8, size: usize, count: usize, stream: *mut core::ffi::c_void)
    -> usize;
    safe fn exit(status: core::ffi::c_int) -> !;
}

// Set by the launcher before entry. Console writes cannot suspend or reenter.
#[cfg(not(test))]
static mut STREAM: *mut core::ffi::c_void = core::ptr::null_mut();
#[cfg(not(test))]
static mut PLAIN: bool = false;
#[cfg(not(test))]
static mut COALESCE: bool = false;
#[cfg(not(test))]
#[path = "console/buffer.rs"]
mod buffer;
#[cfg(not(test))]
#[path = "console/window.rs"]
mod window;
#[cfg(not(test))]
pub(super) fn finish() -> bool {
    buffer::finish()
}
/// Write out what the program has printed so far, before another program prints to the same
/// place.
#[cfg(not(test))]
pub(super) fn flush() -> bool {
    buffer::flush() && (unsafe { STREAM }.is_null() || super::sys::Stream::stdout().flush() >= 0)
}
#[cfg(test)]
pub(super) fn flush() -> bool {
    true
}
/// The unit tests have no console buffer to flush.
#[cfg(test)]
#[allow(dead_code)]
pub(super) fn finish() -> bool {
    true
}
#[cfg(not(test))]
static mut LINE_START: bool = true;

#[cfg(not(test))]
unsafe extern "C" {
    fn setvbuf(
        stream: *mut core::ffi::c_void,
        buffer: *mut core::ffi::c_char,
        mode: core::ffi::c_int,
        size: usize,
    ) -> core::ffi::c_int;
    fn fputs(text: *const core::ffi::c_char, stream: *mut core::ffi::c_void) -> core::ffi::c_int;
}

// BUFSIZ from Darwin stdio.h and Linux glibc stdio.h, respectively.
#[cfg(all(not(test), target_os = "macos"))]
const BUFFER_SIZE: usize = 1024;
#[cfg(all(not(test), target_os = "linux"))]
const BUFFER_SIZE: usize = 8192;

#[cfg(not(test))]
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_launch_console(
    stream: *mut core::ffi::c_void,
    stderr: *mut core::ffi::c_void,
    output: bool,
    streaming: bool,
    plain: bool,
) -> bool {
    const LINE_BUFFERED: core::ffi::c_int = 1;
    if plain && !streaming {
        unsafe {
            fputs(
                c"--plain-output requires --stream-output\n".as_ptr(),
                stderr,
            )
        };
        return false;
    }
    // Establish buffering exactly once before confinement. Keep tty and
    // line mode unchanged. A coalesced drain should not become a series
    // of small libc writes when stdout is redirected on Darwin.
    const FULLY_BUFFERED: core::ffi::c_int = 0;
    let redirected = output && !stream.is_null() && !streaming && isatty(1) == 0;
    if streaming || redirected || (output && cfg!(target_os = "linux")) {
        let mode = if streaming { LINE_BUFFERED } else { FULLY_BUFFERED };
        #[cfg(target_os = "linux")]
        static mut BUFFER: [u8; BUFFER_SIZE] = [0; BUFFER_SIZE];
        #[cfg(target_os = "linux")]
        let (buffer, size) = ((&raw mut BUFFER).cast(), BUFFER_SIZE);
        #[cfg(target_os = "macos")]
        static mut BUFFER: [u8; window::CAPACITY] = [0; window::CAPACITY];
        #[cfg(target_os = "macos")]
        let (buffer, size) = if streaming {
            (core::ptr::null_mut(), BUFFER_SIZE)
        } else {
            ((&raw mut BUFFER).cast(), window::CAPACITY)
        };
        if !output || stream.is_null() || unsafe { setvbuf(stream, buffer, mode, size) } != 0 {
            let message = if streaming {
                c"--stream-output requires a working --output grant\n"
            } else {
                c"native sandbox could not initialize stdout\n"
            };
            unsafe { fputs(message.as_ptr(), stderr) };
            return false;
        }
    }
    unsafe {
        STREAM = stream;
        PLAIN = plain;
        COALESCE = redirected && super::sys::atexit(buffer::on_exit) == 0;
        if COALESCE {
            buffer::enable();
        }
        LINE_START = true;
    }
    true
}

pub(super) fn decimal(mut value: u64, buffer: &mut [u8; 21]) -> &[u8] {
    let mut digits = 1;
    if let Some((newline, positions)) = buffer.split_last_mut() {
        *newline = b'\n';
        for position in positions.iter_mut().rev() {
            *position = b'0' + (value % 10) as u8;
            digits += 1;
            value /= 10;
            if value == 0 {
                break;
            }
        }
    }
    buffer
        .get(buffer.len().saturating_sub(digits)..)
        .unwrap_or(&[])
}

#[cfg(not(test))]
#[unsafe(no_mangle)]
// For mode 3 the caller lends `count` initialized bytes at `value` for the
// duration of the call. The runtime never keeps the pointer or writes through it.
unsafe extern "C" fn witchy_print(console: u64, value: u64, mode: u64, count: usize) {
    let stderr = console == super::stderr_grant::GRANT;
    // SAFETY: the loan is live through the synchronous, serialized write.
    super::threads::output(stderr, || unsafe { print_locked(console, value, mode, count, stderr, false) });
}

// Check the slice representation before either output path borrows it.
// The empty representation need not carry a non-null address.
#[cfg(not(test))]
#[inline]
fn output_slice(value: u64, count: usize) -> *const [u8] {
    if count == 0 {
        return &[];
    }
    if value == 0 || count > isize::MAX as usize {
        exit(2)
    }
    core::ptr::slice_from_raw_parts(value as *const u8, count)
}

/// SAFETY: the emitter proves that no worker reaches a print operation.
/// The same grant, byte-slice lifetime and rendering rules apply.
#[cfg(not(test))]
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_print_local(console: u64, value: u64, mode: u64, count: usize) {
    if console == 1 && unsafe { COALESCE } && matches!(mode, 0 | 3) {
        // SAFETY: coalescing requires a live non-streaming stdout.
        // Only the launching thread appends. Each guest slice is lent
        // through this call and consumed before the loan ends.
        let ok = match mode {
            0 if value <= 255 => unsafe { buffer::append(&[value as u8]) },
            3 => unsafe { buffer::append(&*output_slice(value, count)) },
            _ => false,
        };
        if !ok {
            exit(2)
        }
        return;
    }
    if console == 1 && mode == 0 && value <= 255 && !unsafe { PLAIN } {
        let stream = unsafe { STREAM };
        if stream.is_null() {
            exit(2)
        }
        let byte = value as core::ffi::c_int;
        // SAFETY: the launcher installed this stream before guest entry.
        // After the first spawn even a worker with no console could exit
        // and flush stdio, so keep libc's lock in that case.
        let result = if super::threads::threaded() {
            unsafe { fputc(byte, stream) }
        } else {
            unsafe { putc_unlocked(byte, stream) }
        };
        if result < 0 {
            exit(2)
        }
        return;
    }
    let stderr = console == super::stderr_grant::GRANT;
    unsafe { print_locked(console, value, mode, count, stderr, true) }
}

/// SAFETY: the same proof of a single producer as witchy_print_local,
/// with two consecutive writes to the same grant and a live byte slice.
#[cfg(not(test))]
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_print_local_slice_byte(console: u64, value: u64, byte: u64, count: usize) {
    if console == 1 && byte <= 255 && unsafe { COALESCE }
        && unsafe { buffer::try_pair(&*output_slice(value, count), byte as u8) }
    {
        return;
    }
    // Preserve the original failure, flushing and rendering boundaries.
    unsafe {
        witchy_print_local(console, value, 3, count);
        witchy_print_local(console, byte, 0, 0);
    }
}

#[cfg(not(test))]
unsafe fn print_locked(console: u64, value: u64, mode: u64, count: usize, stderr: bool, local: bool) {
    if console != 1 && !(stderr && super::sys::stderr_enabled()) {
        exit(2)
    }
    let mut line = [0; 21];
    let word = value.to_le_bytes();
    let byte = [value as u8];
    let bytes = match mode {
        0 if value <= 255 => byte.as_slice(),
        0 => exit(2),
        1 => word.as_slice(),
        2 => decimal(value, &mut line),
        // SAFETY: native lowering passes only a live immutable byte slice.
        3 => unsafe { &*output_slice(value, count) },
        _ => exit(2),
    };
    if stderr {
        let mut rest = bytes;
        while !rest.is_empty() {
            let count = super::sys::write(2, rest);
            if count > 0 {
                rest = &rest[count as usize..];
            } else if count == 0 || super::errno::get() != 4 {
                exit(2)
            }
        }
        return;
    }
    let stream = unsafe { STREAM };
    if stream.is_null() {
        exit(2)
    }
    let write =
        |chunk: &[u8]| (unsafe { fwrite(chunk.as_ptr(), 1, chunk.len(), stream) }) == chunk.len();
    let ok = if local && unsafe { COALESCE } {
        // SAFETY: only witchy_print_local requests this path.
        unsafe { buffer::append(bytes) }
    } else if unsafe { PLAIN } {
        render(bytes, unsafe { &mut *(&raw mut LINE_START) }, write)
    } else {
        write(bytes)
    };
    if !ok {
        exit(2)
    }
}

#[cfg(test)]
#[test]
fn decimal_covers_full_word() {
    let mut buffer = [0; 21];
    assert_eq!(decimal(u64::MAX, &mut buffer), b"18446744073709551615\n");
    assert_eq!(decimal(0, &mut buffer), b"0\n");
}

#[cfg(test)]
#[test]
fn rendering_is_independent_of_write_boundaries() {
    fn run(bytes: &[u8], split: usize) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        let mut start = true;
        for chunk in [&bytes[..split], &bytes[split..]] {
            assert!(render(chunk, &mut start, |part| {
                out.extend_from_slice(part);
                true
            }));
        }
        (out, start)
    }
    let bytes = b"A\x1b\n\n\xff\t";
    let expected = (b"| A\\x1b\n| \n| \\xff\t".to_vec(), false);
    for split in 0..=bytes.len() {
        assert_eq!(run(bytes, split), expected);
    }
}
