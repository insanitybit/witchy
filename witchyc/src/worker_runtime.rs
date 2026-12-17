//! Compile the pool with its real guarded-stack and OS dependencies for unit tests.
#![allow(dead_code)]

#[path = "../runtime/native/global.rs"]
mod global;
// Include the allocator here so this test root also builds on its own
// in the Linux qualification environment.
#[path = "../runtime/native/heap.rs"]
mod heap;
#[path = "../runtime/native/sys.rs"]
#[allow(suspicious_runtime_symbol_definitions)] // The freestanding runtime binds libc directly.
mod sys;
#[path = "../runtime/native/tasks.rs"]
mod tasks;
#[path = "../runtime/native/threads.rs"]
mod threads;
