//! One bounded, parameterized transaction on an operator-selected SQLite file.

use std::time::{Duration, Instant};
use wasmtime::{Caller, Linker};
use witchy_sqlite_scope::{Grant, request_fits};
pub(super) use witchy_sqlite_scope::{MAX_REPLY_BYTES, Rights};

use super::{State, guest_range, reject};
const HANDLE: i64 = 7;

pub(super) struct Invocation {
    grant: Grant,
    authorized: bool,
    used: bool,
}

impl Invocation {
    pub(super) fn new(grant: Grant) -> Self {
        Self { grant, authorized: false, used: false }
    }
}

pub(super) fn register(linker: &mut Linker<State>, namespace: &str) -> wasmtime::Result<()> {
    linker.func_wrap(namespace, "sqlite_authorize", |mut caller: Caller<'_, State>, code: i64| -> wasmtime::Result<i64> {
        if !caller.data().active || code != 0 { return Err(reject("invalid SQLite capability")); }
        let grant = caller.data_mut().sqlite.as_mut().ok_or_else(|| reject("invalid SQLite capability"))?;
        if std::mem::replace(&mut grant.authorized, true) { return Err(reject("invalid SQLite capability")); }
        Ok(HANDLE)
    })?;
    linker.func_wrap(namespace, "sqlite_run", |mut caller: Caller<'_, State>, handle: i64, plan: i64, bindings: i64, blob: i64, reply: i64| -> wasmtime::Result<i64> {
        if !caller.data().active || handle != HANDLE { return Err(reject("invalid SQLite capability")); }
        let (memory, p, pl) = guest_range(&mut caller, plan)?;
        let (_, b, bl) = guest_range(&mut caller, bindings)?;
        let (_, v, vl) = guest_range(&mut caller, blob)?;
        let (_, _, capacity) = guest_range(&mut caller, reply)?;
        let grant = caller.data_mut().sqlite.as_mut().ok_or_else(|| reject("invalid SQLite capability"))?;
        if !grant.authorized || std::mem::replace(&mut grant.used, true) { return Err(reject("invalid SQLite capability")); }
        if !request_fits(pl, bl, vl, capacity) { return Ok(0); }
        let grant = caller.data().sqlite.as_ref().unwrap();
        let bytes = memory.data(&caller);
        let local = Instant::now() + Duration::from_secs(5);
        let until = super::DEADLINE_AT.get().map_or(local, |at| local.min(*at));
        let result = grant.grant.execute(&bytes[p..p + pl], &bytes[b..b + bl], &bytes[v..v + vl], capacity, until)
            .unwrap_or_else(|| vec![2]);
        super::write_guest(&mut caller, reply, &result)?;
        Ok(result.len() as i64)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use witchy_sqlite_scope::test_support;

    #[test]
    fn denial_and_an_oversized_reply_roll_back_before_any_success() {
        test_support::denial_and_an_oversized_reply_roll_back_before_any_success();
    }

    #[test]
    fn table_creation_is_scoped_and_atomic() {
        test_support::table_creation_is_scoped_and_atomic();
    }
}
