//! Cooperative stack switching between 16-byte-aligned context records.
use super::{Context, Task, witchy_task_bootstrap};

const TASK: usize = 0;
const SP: usize = 20;
#[cfg(target_arch = "aarch64")]
const LR: usize = 11;
#[cfg(target_arch = "x86_64")]
const FLOAT_CONTROL: usize = 6;

/// The caller supplies the top of the new task's writable, aligned stack.
pub(super) unsafe fn initial(task: *mut Task, top: *mut u8) -> Context {
    let mut context = [0; 22];
    context[TASK] = task.expose_provenance();
    let bootstrap = (witchy_task_bootstrap as *const ()).expose_provenance();
    #[cfg(target_arch = "aarch64")]
    {
        context[LR] = bootstrap;
        context[SP] = top.expose_provenance();
    }
    #[cfg(target_arch = "x86_64")]
    {
        // The switch returns into the bootstrap with an aligned stack. The
        // bootstrap's call then supplies the SysV return-address slot.
        let stack = unsafe { top.cast::<usize>().sub(1) };
        unsafe { stack.write(bootstrap) };
        context[SP] = stack.expose_provenance();
        let mut mxcsr = 0u32;
        let mut x87 = 0u16;
        // Both instructions write into live locals with their specified widths.
        unsafe {
            core::arch::asm!(
                "stmxcsr [{mxcsr}]",
                "fnstcw [{x87}]",
                mxcsr = in(reg) &raw mut mxcsr,
                x87 = in(reg) &raw mut x87,
                options(nostack, preserves_flags),
            );
        }
        context[FLOAT_CONTROL] = mxcsr as usize | ((x87 as usize) << 32);
    }
    Context(context)
}

// A fresh context's stack, saved link register, and x19 are initialized
// to its stack top, bootstrap address and task pointer respectively.
#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    r#"
.text
.p2align 2
.globl {switch}
{switch}:
stp x19, x20, [x0, #{x19}]
stp x21, x22, [x0, #16]
stp x23, x24, [x0, #32]
stp x25, x26, [x0, #48]
stp x27, x28, [x0, #64]
stp x29, x30, [x0, #{fp}]
stp d8, d9, [x0, #96]
stp d10, d11, [x0, #112]
stp d12, d13, [x0, #128]
stp d14, d15, [x0, #144]
mov x2, sp
str x2, [x0, #{sp}]
ldp x19, x20, [x1, #{x19}]
ldp x21, x22, [x1, #16]
ldp x23, x24, [x1, #32]
ldp x25, x26, [x1, #48]
ldp x27, x28, [x1, #64]
ldp x29, x30, [x1, #{fp}]
ldp d8, d9, [x1, #96]
ldp d10, d11, [x1, #112]
ldp d12, d13, [x1, #128]
ldp d14, d15, [x1, #144]
ldr x2, [x1, #{sp}]
mov sp, x2
ret
.p2align 2
.globl {bootstrap}
{bootstrap}:
mov x0, x19
bl {enter}
brk #0
"#,
    x19 = const TASK * size_of::<usize>(),
    fp = const (LR - 1) * size_of::<usize>(),
    sp = const SP * size_of::<usize>(),
    switch = sym super::witchy_task_switch,
    bootstrap = sym super::witchy_task_bootstrap,
    enter = sym super::witchy_task_enter,
);

// SysV uses rdi/rsi for arguments and has no nonvolatile vector registers.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    r#"
.text
.p2align 4
.globl {switch}
{switch}:
mov [rdi + {task}], r12
mov [rdi + 8], rbx
mov [rdi + 16], rbp
mov [rdi + 24], r13
mov [rdi + 32], r14
mov [rdi + 40], r15
stmxcsr [rdi + {mxcsr}]
fnstcw [rdi + {x87}]
mov [rdi + {sp}], rsp
mov r12, [rsi + {task}]
mov rbx, [rsi + 8]
mov rbp, [rsi + 16]
mov r13, [rsi + 24]
mov r14, [rsi + 32]
mov r15, [rsi + 40]
ldmxcsr [rsi + {mxcsr}]
fldcw [rsi + {x87}]
mov rsp, [rsi + {sp}]
ret
.p2align 4
.globl {bootstrap}
{bootstrap}:
mov rdi, r12
call {enter}
ud2
"#,
    task = const TASK * size_of::<usize>(),
    mxcsr = const FLOAT_CONTROL * size_of::<usize>(),
    x87 = const FLOAT_CONTROL * size_of::<usize>() + size_of::<u32>(),
    sp = const SP * size_of::<usize>(),
    switch = sym super::witchy_task_switch,
    bootstrap = sym super::witchy_task_bootstrap,
    enter = sym super::witchy_task_enter,
);
