//! Confined guest side of the one-shot SQLite channel.

use super::{
    broker_transport::{witchy_broker_receive, witchy_broker_send},
    global::Global,
    sqlite_grant::GRANT,
};
use core::ffi::c_int;
use witchy_sqlite_scope::{MAX_REPLY_BYTES, request_fits};

static CHANNEL: Global<c_int> = Global::new(-1);

pub(super) fn bind(channel: c_int) {
    CHANNEL.set(channel);
}

unsafe extern "C" {
    safe fn _exit(status: c_int) -> !;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_sqlite_run(
    handle: u64,
    plan: *const u8,
    plan_len: usize,
    bindings: *const u8,
    bindings_len: usize,
    blob: *const u8,
    blob_len: usize,
    reply: *mut u8,
    capacity: usize,
) -> u64 {
    let channel = CHANNEL.get();
    if handle != GRANT || channel < 0 {
        _exit(2);
    }
    CHANNEL.set(-1);
    if !request_fits(plan_len, bindings_len, blob_len, capacity) {
        return 0;
    }
    let capacity = capacity.min(MAX_REPLY_BYTES);
    let lengths = [plan_len, bindings_len, blob_len, capacity].map(|n| (n as u32).to_be_bytes());
    if !witchy_broker_send(channel, lengths.as_flattened()) {
        _exit(2);
    }
    for (data, length) in [(plan, plan_len), (bindings, bindings_len), (blob, blob_len)] {
        // The emitter supplies live readable slices. Empty slices need no pointer.
        if length != 0
            && !witchy_broker_send(channel, unsafe {
                core::slice::from_raw_parts(data, length)
            })
        {
            _exit(2);
        }
    }
    let mut prefix = [0; 4];
    if !witchy_broker_receive(channel, &mut prefix) {
        _exit(2);
    }
    let size = u32::from_be_bytes(prefix) as usize;
    // The emitter supplies a writable reply. All input borrows have ended.
    if size == 0
        || size > capacity
        || !witchy_broker_receive(channel, unsafe {
            core::slice::from_raw_parts_mut(reply, size)
        })
    {
        _exit(2);
    }
    size as u64
}
