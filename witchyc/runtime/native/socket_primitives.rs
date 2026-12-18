//! Portable socket primitives for the native runtime.
use super::sys;
use core::ffi::{CStr, c_int};

pub(super) use super::sys::PollFd;
unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

#[cfg(target_os = "macos")]
const SOL_SOCKET: c_int = 0xffff;
#[cfg(target_os = "linux")]
const SOL_SOCKET: c_int = 1;
#[cfg(target_os = "macos")]
const SO_ERROR: c_int = 0x1007;
#[cfg(target_os = "linux")]
const SO_ERROR: c_int = 4;
#[cfg(target_os = "macos")]
const O_NONBLOCK: c_int = 4;
#[cfg(target_os = "linux")]
const O_NONBLOCK: c_int = 0o4000;
#[cfg(target_os = "macos")]
const AF_INET6: c_int = 30;
#[cfg(target_os = "linux")]
const AF_INET6: c_int = 10;

/// The address family, from the first two bytes of a socket address.
fn family(head: [u8; 2]) -> c_int {
    #[cfg(target_os = "macos")]
    {
        i32::from(head[1])
    }
    #[cfg(target_os = "linux")]
    {
        i32::from(u16::from_ne_bytes(head))
    }
}

/// Wait only for a synchronous operation on a single descriptor.
pub(super) fn ready(fd: c_int, write: bool, timeout: c_int) -> c_int {
    let mut poll = PollFd { fd, events: if write { 4 } else { 1 }, returned: 0 };
    sys::poll(core::slice::from_mut(&mut poll), timeout)
}

pub(super) fn monotonic_ms() -> u64 {
    #[cfg(target_os = "macos")]
    const MONOTONIC: c_int = 6;
    #[cfg(target_os = "linux")]
    const MONOTONIC: c_int = 1;
    let mut now = sys::Timespec { seconds: 0, nanos: 0 };
    assert_eq!(sys::clock_gettime(MONOTONIC, &mut now), 0);
    now.seconds as u64 * 1000 + now.nanos as u64 / 1_000_000
}

/// Keep sockets nonblocking for their whole lifetime. In particular a
/// Darwin send that fits only partly can sleep despite MSG_DONTWAIT on
/// a blocking socket. Synchronous callers explicitly wait on EAGAIN.
pub(super) fn witchy_io_accept_stream(
    listener: c_int,
    timeout: c_int,
    timed_out: &mut bool,
) -> c_int {
    #[cfg(target_os = "macos")]
    const EAGAIN: c_int = 35;
    #[cfg(target_os = "linux")]
    const EAGAIN: c_int = 11;
    *timed_out = false;
    if timeout != 0 {
        let result = ready(listener, false, timeout);
        *timed_out = result == 0;
        if result != 1 { return -1; }
    }
    let stream = sys::accept(listener);
    if stream < 0 {
        *timed_out = super::errno::get() == EAGAIN;
        return -1;
    }
    if sys::set_status_flags(stream, O_NONBLOCK) >= 0 && sys::set_descriptor_flags(stream, 1) == 0 {
        return stream;
    }
    close(stream);
    -1
}

/// Return a connected or connecting descriptor and whether it needs a
/// readiness check. The address is one launch-resolved numeric answer.
pub(super) fn start_dial(address: &[u8]) -> Option<(c_int, bool)> {
    unsafe extern "C" {
        safe fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
    }
    #[cfg(target_os = "macos")]
    const EINPROGRESS: c_int = 36;
    #[cfg(target_os = "linux")]
    const EINPROGRESS: c_int = 115;
    let &[first, second, ..] = address else { return None };
    let fd = witchy_io_private_descriptor(socket(family([first, second]), 1, 0));
    if fd < 0 { return None; }
    if sys::set_status_flags(fd, O_NONBLOCK) >= 0 {
        if sys::connect(fd, address) == 0 {
            return Some((fd, false));
        }
        if super::errno::get() == EINPROGRESS {
            return Some((fd, true));
        }
    }
    close(fd);
    None
}

/// A datagram socket connected to `address`, one launch-resolved numeric
/// answer: it sends there alone, and is handed only what comes from there.
/// Connecting one sends nothing and does not wait. The descriptor does not
/// block: its owner waits with `ready`.
pub(super) fn witchy_io_datagram(address: &[u8]) -> c_int {
    unsafe extern "C" {
        safe fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
    }
    const SOCK_DGRAM: c_int = 2;
    let &[first, second, ..] = address else { return -1 };
    let fd = witchy_io_private_descriptor(socket(family([first, second]), SOCK_DGRAM, 0));
    if fd < 0 { return -1; }
    if sys::set_status_flags(fd, O_NONBLOCK) >= 0 && sys::connect(fd, address) == 0 {
        return fd;
    }
    close(fd);
    -1
}

/// SO_ERROR is meaningful only after readiness. Reading it consumes the
/// error, so only the owner calls this, never a poll on an integer token.
pub(super) fn dial_succeeded(fd: c_int) -> bool {
    let mut error = 0;
    sys::getsockopt_int(fd, SOL_SOCKET, SO_ERROR, &mut error) == 0 && error == 0
}

pub(super) fn witchy_io_dial(address: &[u8]) -> c_int {
    let Some((fd, pending)) = start_dial(address) else { return -1 };
    if !pending || (ready(fd, true, 5000) == 1 && dial_succeeded(fd)) {
        return fd;
    }
    close(fd);
    -1
}

pub(super) fn witchy_io_private_descriptor(fd: c_int) -> c_int {
    const FD_CLOEXEC: c_int = 1;
    if fd < 0 || (fd > 2 && sys::set_descriptor_flags(fd, FD_CLOEXEC) == 0) {
        return fd;
    }
    let moved = sys::duplicate_close_on_exec(fd, 3);
    close(fd);
    moved
}

/// Binds the socket address in the first `len` bytes of `address`, replaces
/// it with the address bound, and writes the bound port on success.
pub(super) fn witchy_io_bind_listener(
    address: &mut [u8; 128],
    mut len: u32,
    port: &mut u16,
) -> c_int {
    unsafe extern "C" {
        safe fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
        safe fn listen(fd: c_int, backlog: c_int) -> c_int;
    }
    const AF_INET: c_int = 2;
    const IPPROTO_IPV6: c_int = 41;
    #[cfg(target_os = "macos")]
    const IPV6_V6ONLY: c_int = 27;
    #[cfg(target_os = "linux")]
    const IPV6_V6ONLY: c_int = 26;
    const SOCK_STREAM: c_int = 1;
    if !(4..=128).contains(&len) {
        return -1;
    }
    let family = family([address[0], address[1]]);
    if !matches!(family, AF_INET | AF_INET6) {
        return -1;
    }
    let fd = witchy_io_private_descriptor(socket(family, SOCK_STREAM, 0));
    if fd < 0 {
        return -1;
    }
    let on: c_int = 1;
    // The range check above keeps `len` within the storage.
    let bound = &mut address[..len as usize];
    // Let a loopback listener restart after its accepted connections enter TIME_WAIT.
    #[cfg(target_os = "macos")]
    const SO_REUSEADDR: c_int = 4;
    #[cfg(target_os = "linux")]
    const SO_REUSEADDR: c_int = 2;
    let loopback = family == AF_INET && bound.get(4..8) == Some(&[127, 0, 0, 1]);
    let reusable = !loopback || sys::setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on) == 0;
    let ok = reusable
        && (family != AF_INET6 || sys::setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &on) == 0)
        && sys::bind(fd, bound) == 0
        && listen(fd, 4096) == 0
        && sys::set_status_flags(fd, O_NONBLOCK) == 0
        && sys::getsockname(fd, bound, &mut len) == 0;
    if !ok || len < 4 {
        close(fd);
        return -1;
    }
    // Both Darwin sockaddr_in variants store the network-order port at byte 2.
    *port = u16::from_be_bytes([address[2], address[3]]);
    fd
}

/// Writes the socket address `text` names to the start of `address` and
/// returns its length, or 0. An IPv6 address needs 28 bytes of `address`.
pub(super) fn witchy_io_endpoint_address(
    text: &CStr,
    address: &mut [u8],
    allow_zero: bool,
) -> u32 {
    let bytes = text.to_bytes();
    let Some(colon) = bytes.iter().rposition(|&byte| byte == b':') else {
        return 0;
    };
    let Some((host, tail)) = bytes.split_at_checked(colon) else {
        return 0;
    };
    let Some(digits) = tail.get(1..) else {
        return 0;
    };
    let bracketed = host.starts_with(b"[");
    let host = if bracketed {
        let Some(inner) = host
            .strip_prefix(b"[")
            .and_then(|value| value.strip_suffix(b"]"))
        else {
            return 0;
        };
        inner
    } else {
        host
    };
    if host.is_empty() || host.len() >= 46 || digits.is_empty() {
        return 0;
    }
    let Some(port) = digits.iter().try_fold(0u16, |port, &byte| {
        if !byte.is_ascii_digit() {
            return None;
        }
        port.checked_mul(10)?.checked_add(u16::from(byte - b'0'))
    }) else {
        return 0;
    };
    if port == 0 && !allow_zero {
        return 0;
    }
    let mut name = [0u8; 46];
    for (dest, &byte) in name.iter_mut().zip(host) {
        *dest = byte;
    }
    // The host is shorter than `name` and holds no NUL, so this is the host.
    let Ok(name) = CStr::from_bytes_until_nul(&name) else {
        return 0;
    };
    let [hi, lo] = port.to_be_bytes();
    let mut ipv4 = [0u8; 16];
    #[cfg(target_os = "macos")]
    {
        ipv4[0] = 16;
        ipv4[1] = 2;
    }
    #[cfg(target_os = "linux")]
    {
        ipv4[..2].copy_from_slice(&2u16.to_ne_bytes());
    }
    ipv4[2] = hi;
    ipv4[3] = lo;
    let mut host4 = [0u8; 4];
    if !bracketed && sys::inet_pton_v4(name, &mut host4) == 1 {
        ipv4[4..8].copy_from_slice(&host4);
        let Some(out) = address.get_mut(..16) else {
            return 0;
        };
        out.copy_from_slice(&ipv4);
        return 16;
    }
    let mut ipv6 = [0u8; 28];
    #[cfg(target_os = "macos")]
    {
        ipv6[0] = 28;
        ipv6[1] = 30;
    }
    #[cfg(target_os = "linux")]
    {
        ipv6[..2].copy_from_slice(&(AF_INET6 as u16).to_ne_bytes());
    }
    ipv6[2] = hi;
    ipv6[3] = lo;
    let mut host6 = [0u8; 16];
    if sys::inet_pton_v6(name, &mut host6) == 1 {
        ipv6[8..24].copy_from_slice(&host6);
        let Some(out) = address.get_mut(..28) else {
            return 0;
        };
        out.copy_from_slice(&ipv6);
        return 28;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_listener_and_dial_use_native_sockaddr_layout() {
        let mut address = [0u8; 128];
        let size = witchy_io_endpoint_address(c"127.0.0.1:0", &mut address, true);
        assert_eq!(size, 16);
        let mut port = 0;
        let listener = witchy_io_bind_listener(&mut address, size, &mut port);
        assert!(listener >= 0);
        assert_ne!(port, 0);
        let dial = witchy_io_dial(&address[..size as usize]);
        assert!(dial >= 0);
        let mut timed_out = false;
        let accepted = witchy_io_accept_stream(listener, 1000, &mut timed_out);
        assert!(accepted >= 0 && !timed_out);
        for fd in [listener, dial, accepted] {
            let flags = sys::status_flags(fd);
            assert!(flags >= 0 && flags & O_NONBLOCK != 0);
            assert_eq!(sys::descriptor_flags(fd), 1); // FD_CLOEXEC
        }
        assert_eq!(ready(accepted, false, 0), 0);
        assert_eq!(ready(accepted, true, 0), 1);
        close(dial);
        close(accepted);
        close(listener);
    }

    #[test]
    fn loopback_listener_rebinds_after_an_accepted_connection_closes() {
        let mut address = [0u8; 128];
        let size = witchy_io_endpoint_address(c"127.0.0.1:0", &mut address, true);
        let mut port = 0;
        let listener = witchy_io_bind_listener(&mut address, size, &mut port);
        assert!(listener >= 0);
        let mut same_address = address;
        assert_eq!(witchy_io_bind_listener(&mut same_address, size, &mut port), -1);

        let dial = witchy_io_dial(&address[..size as usize]);
        assert!(dial >= 0);
        let accepted = witchy_io_accept_stream(listener, 1000, &mut false);
        assert!(accepted >= 0);
        close(accepted);
        close(dial);
        close(listener);

        let rebound = witchy_io_bind_listener(&mut address, size, &mut port);
        assert!(rebound >= 0);
        close(rebound);
    }

    #[test]
    fn endpoint_parser_checks_ipv6_and_port() {
        let mut address = [0u8; 128];
        assert_eq!(witchy_io_endpoint_address(c"[::1]:443", &mut address, false), 28);
        assert_eq!(family([address[0], address[1]]), AF_INET6);
        assert_eq!(&address[2..4], &443u16.to_be_bytes());
        assert_eq!(witchy_io_endpoint_address(c"127.0.0.1:0", &mut address, false), 0);
    }
}
