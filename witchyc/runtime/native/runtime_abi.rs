#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

// This variant and its scoped SQLite engine share one Rust panic runtime.
#[cfg(feature = "sqlite")]
extern crate std;
#[cfg(feature = "sqlite")]
extern crate witchy_sqlite_scope;

mod broker_directory;
mod read_aliases;
mod broker_endpoint;
mod broker_loop;
mod broker_path;
mod broker_socket;
mod broker_transport;
mod budget;
mod clock_random;
mod connection_queue;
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
mod entry_budget;
mod errno;
mod global;
mod sys;
mod env_names;
mod exec_arguments;
mod exec_broker;
mod exec_capture;
mod exec_deadline;
#[path = "../../src/compiler/exec_env_policy.rs"]
mod exec_env_policy;
mod exec_environment;
mod exec_grant;
mod exec_guest;
#[cfg(target_os = "linux")]
mod exec_linux_children;
#[cfg(target_os = "linux")]
mod exec_linux_limits;
#[cfg(target_os = "linux")]
mod exec_linux_runner;
#[cfg(target_os = "linux")]
mod exec_linux_security;
#[cfg(target_os = "linux")]
mod exec_linux_transport;
mod exec_pending;
mod exec_programs;
#[cfg(target_os = "macos")]
mod exec_supervision;
mod exec_temp;
mod file_identity;
mod file_reader;
mod file_snapshot;
mod file_writer;
mod grant_policy;
mod heap;
mod input_stream;
mod io_budget;
mod launch_args;
mod launch_env;
mod launch_flags;
mod launch_lock;
mod launch_option;
mod launch_plan;
mod launch_plan_validate;
mod launch_walk;
mod limit_labels;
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
#[cfg(feature = "sqlite")]
pub mod sqlite_broker;
#[cfg(feature = "sqlite")]
mod sqlite_grant;
#[cfg(feature = "sqlite")]
mod sqlite_guest;
#[cfg(feature = "sqlite")]
mod sqlite_launch;
#[cfg(feature = "sqlite")]
mod sqlite_sandbox;
mod tasks;

#[cfg(not(feature = "sqlite"))]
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
#[cfg(all(not(feature = "sqlite"), any(witchy_native_ub_checks, target_os = "linux")))]
#[unsafe(no_mangle)]
unsafe extern "C" fn rust_eh_personality() -> ! {
    unsafe extern "C" {
        safe fn abort() -> !;
    }
    abort()
}

mod timers;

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

/// The launcher passes admitted grants, the broker channel (or -1), and its
/// streams. Enter the guest only after confinement succeeds.
fn witchy_run_guest(
    grants: u64,
    _channel: core::ffi::c_int,
    _deadline_ms: u64,
    stdout: sys::Stream,
    _stderr: sys::Stream,
) -> core::ffi::c_int {
    unsafe extern "C" {
        fn witchy_install_sandbox_with_relay(
            output: bool,
            allocator: bool,
            input: bool,
            channel: core::ffi::c_int,
        ) -> bool;
        safe fn witchy_allow_allocator();
        fn witchy_entry_status(grants: u64) -> u64;
    }
    if _deadline_ms != 0 && !deadline::witchy_arm_deadline(_deadline_ms) {
        _stderr.put(c"could not install native deadline\n");
        return 2;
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
    // SAFETY: the call takes numbers only, and checks the channel itself.
    let confined =
        unsafe { witchy_install_sandbox_with_relay(output, allocator, grants & 8 != 0, _channel) };
    if !confined {
        return 2;
    }
    if allocator {
        witchy_allow_allocator();
    }
    // SAFETY: the compiler emits the entry to take the grants its program
    // declares, and the launch admitted exactly those; the process is
    // confined, and the allocator is allowed when the entry may use it.
    let status = unsafe { witchy_entry_status(grants) } as core::ffi::c_int;
    let status = if output && stdout.flush() < 0 { 2 } else { status };
    heap::report_allocations();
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

/// Start the admitted native launch mode using live launcher strings and streams.
///
/// Each path and the listener is null or text that lasts for the life of the
/// process, and `identity` is null or readable for the call.
unsafe fn witchy_launch_native(
    grants: u64,
    per_connection: bool,
    ready_stdout: bool,
    listener: *const core::ffi::c_char,
    connections: u64,
    connection_ms: u64,
    deadline_ms: u64,
    waiting: u64,
    read_dir: *const core::ffi::c_char,
    write_dir: *const core::ffi::c_char,
    root_fd: core::ffi::c_int,
    write_root_fd: core::ffi::c_int,
    output: *const core::ffi::c_char,
    identity: *const file_identity::Identity,
    entries: u64,
    connection_entries: u64,
    data_only: bool,
    input_budget: u64,
    input_budget_set: bool,
    stdout: sys::Stream,
    stderr: sys::Stream,
) -> core::ffi::c_int {
    if per_connection {
        return unsafe {
            connection_queue::launch_connections(
                listener,
                grants,
                ready_stdout,
                connections,
                connection_ms,
                deadline_ms,
                waiting,
                read_dir,
                write_dir,
                root_fd,
                write_root_fd,
                identity,
                entries,
                connection_entries,
                data_only,
                input_budget,
                input_budget_set,
                stdout.as_ptr(),
                stderr.as_ptr(),
            )
        };
    }
    #[cfg(target_os = "macos")]
    const BROKER_GRANTS: u64 = 4 | 512 | 131072 | 1024 | 2048 | 4096 | 8192 | 262144;
    #[cfg(target_os = "linux")]
    const BROKER_GRANTS: u64 = 4 | 8 | 16 | 32 | 512 | 131072 | 1024 | 2048 | 4096 | 8192 | 262144;
    let channel = if grants & BROKER_GRANTS != 0 {
        let channel = unsafe {
            broker_socket::launch_broker(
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
    // The broker holds the local service from here: the program reaches it only through
    // the broker, once for each connection it accepts.
    if !broker_socket::local_service::start_worker() {
        return 2;
    }
    // The broker has bound the address: a program that accepts its own connections can be
    // reached.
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
    witchy_run_guest(grants, channel, deadline_ms, stdout, stderr)
}
