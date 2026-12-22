// Source-only native entry. This helper does not confer an admission capability.
#![no_std]

#[cfg(not(all(any(target_os = "macos", target_os = "linux"), target_arch = "aarch64", target_pointer_width = "64", target_endian = "little")))]
compile_error!("the pinned Lean helper ABI requires macOS or Linux on ARM64");

use core::ffi::{c_char, c_int};
use core::panic::PanicInfo;

// Lean 4.37's 64-bit object header and single-field constructor layout.
// This boundary is pinned to the selected SDK by the helper builder.
#[repr(C)]
struct LeanObject {
    rc: i32,
    size: u16,
    fields: u8,
    tag: u8,
}

unsafe extern "C" {
    fn lean_dec_ref_cold(object: *mut LeanObject);
    fn lean_mk_string(value: *const c_char) -> *mut LeanObject;
    fn lean_setup_args(argc: c_int, argv: *mut *mut c_char) -> *mut *mut c_char;
    fn initialize_Resident(builtin: u8) -> *mut LeanObject;
    fn witchy_resident_main(root: *mut LeanObject, binding: *mut LeanObject, nonce: *mut LeanObject) -> *mut LeanObject;
    fn lean_io_mark_end_initialization();
    fn lean_io_result_show_error(result: *mut LeanObject);
    fn lean_init_task_manager_using(workers: u32);
    fn lean_finalize_task_manager();
    fn lean_run_main(main: unsafe extern "C" fn(c_int, *mut *mut c_char) -> *mut LeanObject, argc: c_int, argv: *mut *mut c_char) -> *mut LeanObject;
    fn alarm(seconds: u32) -> u32;
    fn write(fd: c_int, bytes: *const u8, length: usize) -> isize;
    fn abort() -> !;
}

#[cfg(witchy_body)]
unsafe extern "C" {
    fn lean_alloc_small_object_core(size: u32) -> *mut LeanObject;
    fn witchy_save_header(root: *mut LeanObject, path: *mut LeanObject, reuse_modules: u8) -> *mut LeanObject;
    fn lean_mk_io_user_error(value: *mut LeanObject) -> *mut LeanObject;
}

#[cfg(witchy_body)]
mod system;

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    unsafe { abort() }
}

// Lean's constructors own their field. The allocator initializes the size field.
#[cfg(witchy_body)]
unsafe fn result(tag: u8, value: *mut LeanObject) -> *mut LeanObject {
    let object = unsafe { lean_alloc_small_object_core(16) };
    unsafe {
        (*object).rc = 1;
        (*object).fields = 1;
        (*object).tag = tag;
        object.cast::<u8>().add(8).cast::<*mut LeanObject>().write(value);
    }
    object
}

unsafe fn release(object: *mut LeanObject) {
    unsafe {
        if (*object).rc > 1 {
            (*object).rc -= 1;
        } else if (*object).rc != 0 {
            lean_dec_ref_cold(object);
        }
    }
}

fn boxed(value: usize) -> *mut LeanObject {
    ((value << 1) | 1) as *mut LeanObject
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_resident_deadline(seconds: u32) -> *mut LeanObject {
    unsafe { alarm(seconds) };
    boxed(0)
}

#[cfg(witchy_body)]
#[unsafe(no_mangle)]
extern "C" fn witchy_use_fixed_header() -> u8 {
    u8::from(option_env!("WITCHY_FIXED_HEADER").is_some())
}

#[cfg(witchy_body)]
unsafe fn fixed_header_error(message: &'static [u8]) -> *mut LeanObject {
    unsafe { result(1, lean_mk_io_user_error(lean_mk_string(message.as_ptr().cast()))) }
}

#[cfg(witchy_body)]
fn same_libraries(expected: &str) -> Option<bool> {
    let mut text = [0u8; system::LONGEST];
    let end = system::identity(&mut text)?;
    Some(expected.as_bytes() == &text[..end])
}

unsafe extern "C" fn run_resident(_: c_int, argv: *mut *mut c_char) -> *mut LeanObject {
    #[cfg(witchy_body)]
    if let Some(expected) = option_env!("WITCHY_FIXED_HEADER") {
        match same_libraries(expected) {
            None => return unsafe { fixed_header_error(b"the system libraries have no identity\0") },
            Some(false) => return unsafe { fixed_header_error(b"the system libraries changed; reinstall the proof helper\0") },
            Some(true) => {}
        }
        let first = unsafe { core::ffi::CStr::from_ptr(*argv.add(1)) };
        let reuse_modules = match first.to_bytes() {
            b"--install-fixed-header" => Some(0),
            b"--reuse-fixed-modules" => Some(1),
            _ => None,
        };
        if let Some(reuse_modules) = reuse_modules {
            return unsafe { witchy_save_header(lean_mk_string(*argv.add(2)), lean_mk_string(*argv.add(3)), reuse_modules) };
        }
    }
    unsafe { witchy_resident_main(lean_mk_string(*argv.add(1)), lean_mk_string(*argv.add(2)), lean_mk_string(*argv.add(3))) }
}

fn diagnostic(message: &[u8]) {
    unsafe { write(2, message.as_ptr(), message.len()); }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: c_int, argv: *mut *mut c_char) -> c_int {
    if argc != 4 {
        diagnostic(b"UNSEALED_DIAGNOSTIC: expected private root, binding, nonce\n");
        return 2;
    }
    let argv = unsafe { lean_setup_args(argc, argv) };
    let initial = unsafe { initialize_Resident(1) };
    unsafe { lean_io_mark_end_initialization() };
    if unsafe { (*initial).tag != 0 } {
        diagnostic(b"UNSEALED_DIAGNOSTIC: native initialization error\n");
        unsafe { lean_io_result_show_error(initial); release(initial) };
        return 1;
    }
    unsafe { release(initial) };
    let workers = if cfg!(witchy_body) { 8 } else { 1 };
    unsafe { lean_init_task_manager_using(workers) };
    let outcome = unsafe { lean_run_main(run_resident, argc, argv) };
    unsafe { alarm(0); lean_finalize_task_manager() };
    if unsafe { (*outcome).tag != 0 } {
        diagnostic(b"UNSEALED_DIAGNOSTIC: native request error\n");
        unsafe { lean_io_result_show_error(outcome); release(outcome) };
        return 1;
    }
    let value = unsafe { outcome.cast::<u8>().add(8).cast::<*mut LeanObject>().read() };
    let status = ((value as usize) >> 1) as u32 as c_int;
    unsafe { release(outcome) };
    status
}
