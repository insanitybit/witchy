//! A native ABI contract violation must stop without a syscall or unwinding.

#[inline(always)]
pub(crate) fn trap() -> ! {
    // Neither instruction returns or accesses memory.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("brk #0", options(noreturn, nostack))
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("ud2", options(noreturn, nostack))
    }
}
