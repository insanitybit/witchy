#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

mod dir_access;
mod read_aliases;
mod endpoint_resolve;
mod io_state;
mod grant_path;
mod net_access;
mod io_calls;
mod plan_number;
mod case_time;
mod test_status;
mod clock_random;
mod console;
mod stderr_grant;
mod deadline;
mod digest;
#[cfg(witchy_native_aws_lc)]
mod crypto_flags;
mod tls_grant;
#[cfg(witchy_native_aws_lc)]
#[path = "../../src/compiler/tls_signature.rs"]
mod tls_signature;
#[cfg(witchy_native_aws_lc)]
mod tls_signer;
#[cfg(witchy_native_aws_lc)]
#[path = "../../src/compiler/pkix.rs"]
mod pkix;
#[cfg(witchy_native_aws_lc)]
mod pkix_abi;
#[cfg(witchy_native_aws_lc)]
mod public_signature;
#[cfg(witchy_native_aws_lc)]
mod p384;
#[cfg(witchy_native_aws_lc)]
mod p384_slots;
#[cfg(witchy_native_aws_lc)]
mod tls_record;
mod directory;
mod errno;
mod global;
mod sys;
mod env_names;
mod exec_spawn;
mod exec_capture;
mod exec_deadline;
mod exec_handles;
mod exec_pending;
mod exec_programs;
mod file_identity;
mod file_reader;
mod file_grant;
mod file_writer;
mod grant_policy;
mod heap;
mod input_stream;
mod launch_args;
mod launch_env;
mod launch_flags;
mod launch_lock;
mod launch_option;
mod launch_plan;
mod launch_plan_validate;
mod launch_walk;
mod net_guest;
#[cfg(target_os = "linux")]
mod linux_sandbox;
#[cfg(target_os = "linux")]
mod linux_stat;
mod policy_grants;
mod policy_grants_abi;
#[cfg(target_os = "macos")]
mod seatbelt;
#[cfg(target_os = "macos")]
mod seatbelt_fds;
mod secret_guard;
#[cfg(witchy_native_aws_lc)]
mod signer_binding;
#[cfg(witchy_native_aws_lc)]
mod signer_crypto;
mod socket_primitives;
mod tasks;
mod threads;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    unsafe extern "C" {
        safe fn abort() -> !;
    }
    // A panic is a runtime defect and must never unwind into C.
    abort()
}

// The diagnostic static archive includes core's unwind metadata, but guest
// execution is compiled with panic=abort and never unwinds across this ABI.
// Test binaries link the standard library, which supplies its own symbol.
#[cfg(all(not(test), any(witchy_native_ub_checks, target_os = "linux")))]
#[unsafe(no_mangle)]
unsafe extern "C" fn rust_eh_personality() -> ! {
    unsafe extern "C" {
        safe fn abort() -> !;
    }
    abort()
}

mod timers;

/// Whether the program links a package's C code (docs/c-bindings.md). The Linux sandbox
/// allows it the system calls of a C library such as SQLite, and macOS installs a Seatbelt
/// profile for it, since no capability binds C code.
fn foreign_code() -> bool {
    unsafe extern "C" {
        // Read-only data emitted with the entry.
        safe static witchy_foreign_code: u8;
    }
    witchy_foreign_code != 0
}

#[cfg(witchy_native_aws_lc)]
fn crypto_requirements() -> u8 {
    unsafe extern "C" {
        // Read-only data emitted with the entry, independently of its grants.
        safe static witchy_crypto_requirements: u8;
    }
    witchy_crypto_requirements
}

#[cfg(all(target_os = "linux", witchy_native_aws_lc))]
fn configure_linux_crypto() {
    use crypto_flags::{ML_DSA_VERIFY, PUBLIC_VERIFY, TLS_AEAD};
    let requirements = crypto_requirements();
    if requirements & TLS_AEAD != 0 {
        tls_record::prepare();
    }
    if requirements & ML_DSA_VERIFY != 0 {
        digest::prepare_mldsa();
        linux_sandbox::allow_drbg_cleanup();
    }
    if requirements & PUBLIC_VERIFY != 0 {
        linux_sandbox::allow_crypto_private_wake();
    }
}

/// The launcher passes admitted grants, the in-process I/O channel (or -1), and its
/// streams. Enter the guest only after confinement succeeds.
fn witchy_run_guest(
    grants: u64,
    _channel: core::ffi::c_int,
    measure_sandbox: bool,
    stdout: sys::Stream,
    _stderr: sys::Stream,
) -> core::ffi::c_int {
    unsafe extern "C" {
        fn witchy_confine(
            output: bool,
            allocator: bool,
            input: bool,
            channel: core::ffi::c_int,
        ) -> bool;
        safe fn witchy_allow_allocator();
        fn witchy_entry_status(grants: u64) -> u64;
    }
    let output = grants & 1 != 0;
    let allocator = grants & 2 != 0;
    #[cfg(all(target_os = "linux", witchy_native_aws_lc))]
    if grants & 32 != 0 {
        if !clock_random::prepare_random() {
            _stderr.put(c"could not initialize native randomness\n");
            return 2;
        }
        linux_sandbox::allow_crypto_private_wake();
        linux_sandbox::allow_drbg_cleanup();
    }
    #[cfg(target_os = "linux")]
    if grants & (32768 | 65536 | tls_grant::TLS_SIGNER) != 0 {
        unsafe extern "C" {
            safe fn witchy_sandbox_allow_signing();
        }
        witchy_sandbox_allow_signing();
    }
    // Time only confinement. Grant binding precedes it and guest work follows it.
    let start = if measure_sandbox { deadline::monotonic_ns() } else { None };
    // SAFETY: the call takes numbers only, and checks the channel itself.
    let confined =
        unsafe { witchy_confine(output, allocator, grants & 8 != 0, _channel) };
    if !confined {
        return 2;
    }
    let sandbox_ns = start.and_then(|t| deadline::monotonic_ns()?.checked_sub(t));
    if measure_sandbox && sandbox_ns.is_none() {
        return 2;
    }
    if allocator {
        witchy_allow_allocator();
    }
    let entered = case_time::start();
    // SAFETY: the compiler emits the entry to take the grants its program
    // declares, and the launch admitted exactly those; the process is
    // confined, and the allocator is allowed when the entry may use it.
    let status = unsafe { witchy_entry_status(grants) } as core::ffi::c_int;
    let case_ns = entered.and_then(|t| deadline::monotonic_ns()?.checked_sub(t));
    let status = if output && (!console::finish() || stdout.flush() < 0) { 2 } else { status };
    heap::report_allocations();
    if case_ns.is_some() && case_time::unused_fault() {
        return test_status::UNUSED_FAULT;
    }
    if case_ns.is_some_and(|ns| !case_time::report(ns)) {
        return 2;
    }
    // Only the explicit benchmark option requests this trailer. Stderr may
    // be closed, so use the granted stdout after all program bytes.
    if let Some(ns) = sandbox_ns {
        let mut buffer = [0; 21];
        let digits = console::decimal(ns, &mut buffer);
        let label = b"witchy sandbox ns ";
        if sys::write(1, label) != label.len() as isize || sys::write(1, digits) != digits.len() as isize {
            return 2;
        }
    }
    status
}

/// Check the ordinary launch grants in diagnostic order. The caller supplies
/// its error stream. File and listener grants are checked during binding.
fn witchy_validate_grants(
    required: u64,
    supplied: u64,
    _max_words: u32,
    _max_bytes: u32,
    stderr: sys::Stream,
) -> bool {
    unsafe extern "C" {
        safe fn witchy_args_fit(words: u32, bytes: u32) -> bool;
    }

    let args_fit = required & 64 == 0
        || supplied & 64 == 0
        || witchy_args_fit(_max_words, _max_bytes);
    if let Some(message) = grant_policy::refusal(required, supplied, args_fit) {
        stderr.put(message);
        return false;
    }
    true
}

/// Start the admitted native launch using live launcher strings and streams.
///
/// Each path and the listener is null or text that lasts for the life of the
/// process, and `identity` is null or readable for the call.
unsafe fn witchy_launch_native(
    grants: u64,
    ready_stdout: bool,
    listener: *const core::ffi::c_char,
    measure_sandbox: bool,
    read_dir: *const core::ffi::c_char,
    write_dir: *const core::ffi::c_char,
    root_fd: core::ffi::c_int,
    write_root_fd: core::ffi::c_int,
    output: *const core::ffi::c_char,
    identity: *const file_identity::Identity,
    entries: u64,
    data_only: bool,
    stdout: sys::Stream,
    stderr: sys::Stream,
) -> core::ffi::c_int {
    // The grants whose I/O the program does itself: they hold descriptors
    // through confinement.
    #[cfg(target_os = "macos")]
    const OPENED_GRANTS: u64 = 4 | 256 | 512 | 1024 | 2048 | 4096 | 8192 | 262144;
    #[cfg(target_os = "linux")]
    const OPENED_GRANTS: u64 = 4 | 8 | 16 | 32 | 256 | 512 | 1024 | 2048 | 4096 | 8192 | 262144;
    let channel = if grants & OPENED_GRANTS != 0 {
        let channel = unsafe {
            net_access::open_launch_grants(
                listener,
                read_dir,
                write_dir,
                root_fd,
                write_root_fd,
                output,
                identity,
                entries,
                data_only,
                stderr.as_ptr(),
            )
        };
        if channel < 0 {
            return 2;
        }
        channel
    } else {
        -1
    };
    // The program reaches the local service once for each connection it accepts.
    if !net_access::local_service::start_worker() {
        return 2;
    }
    // The listener is bound: a program that accepts its own connections can be reached.
    if ready_stdout {
        let written = sys::write(1, b"READY\n");
        unsafe extern "C" {
            safe fn close(fd: core::ffi::c_int) -> core::ffi::c_int;
        }
        close(1);
        if written != 6 {
            return 2;
        }
    }
    witchy_run_guest(grants, channel, measure_sandbox, stdout, stderr)
}

/// What the compiler emits beside a program's entry, for the unit tests to link. One of them
/// runs a program, so this entry holds `Exec`.
#[cfg(test)]
mod entry {
    #[unsafe(no_mangle)]
    static witchy_entry_grants: u64 = 262_144;
    #[unsafe(no_mangle)]
    static witchy_launch_plan: u8 = 0;
    #[unsafe(no_mangle)]
    static witchy_foreign_code: u8 = 0;
}
