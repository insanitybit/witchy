//! Bounded I/O and process lifetime for an Exec child.
use super::exec_pending::Buffer;
pub(super) use super::sys::SignalInfo;
use super::sys::{self, PollFd};
use core::ffi::c_int;

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
    safe fn kill(pid: c_int, signal: c_int) -> c_int;
}

/// How long a program has to stop the programs it started, in milliseconds.
const STOP_GRACE: u64 = 5000;

/// Whether `child` has exited. It stays unreaped, so its number stays its own.
fn has_exited(child: c_int) -> bool {
    let mut seen = SignalInfo::zeroed();
    #[cfg(target_os = "macos")]
    const WNOWAIT: c_int = 0x20;
    #[cfg(target_os = "linux")]
    const WNOWAIT: c_int = 0x01000000;
    sys::waitid(1, child as u32, &mut seen, 4 | 1 | WNOWAIT) == 0 && seen.pid == child
}

/// Stop the program, and its process group when it `leads` a session of its own. So may each
/// program it runs itself, which only it can stop: ask it first, then kill what is left.
fn stop_live(child: c_int, leads: bool) {
    kill(child, 15);
    let until = now().saturating_add(STOP_GRACE);
    while !has_exited(child) && now() < until {
        sys::poll(&mut [], 2);
    }
    if leads {
        kill(-child, 9);
    }
    kill(child, 9);
}

/// Stop what is left in the program's group once it has exited.
fn stop_session(child: c_int) {
    kill(-child, 9);
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Status {
    Success,
    TooLarge,
    TimedOut,
    Failed,
    Stopped,
}

pub(super) struct Capture {
    pub(super) status: Status,
    pub(super) code: i64,
    pub(super) output: Buffer,
    pub(super) errors: Buffer,
}

fn now() -> u64 {
    super::deadline::monotonic_ms().unwrap_or(u64::MAX)
}

fn reap(child: c_int, status: &mut c_int) {
    loop {
        if sys::waitpid(child, Some(&mut *status), 0) >= 0 || super::errno::get() != 4 {
            return;
        }
    }
}

/// The caller owns the stdout and stderr FDs, each -1 when the child has the caller's own, and
/// provides a mutable stdin FD; this routine closes stdin when it is finished. The child is
/// always reaped. It `leads` a session of its own unless it shares the caller's terminal.
pub(super) fn collect(
    child: c_int,
    leads: bool,
    stdout: c_int,
    stderr: c_int,
    stdin: &mut c_int,
    input: &[u8],
    allowed: u64,
    timeout_ms: u32,
    stopped: fn() -> bool,
) -> Capture {
    let mut result = Capture {
        status: Status::Success,
        code: 0,
        output: Buffer::EMPTY,
        errors: Buffer::EMPTY,
    };
    let captured = stdout >= 0 || stderr >= 0;
    let mut input_at = 0usize;
    let mut ended = [stdout < 0, stderr < 0];
    let mut exited = false;
    let mut wait_status = 0;
    let deadline = now().saturating_add(u64::from(timeout_ms));
    let mut after_exit = 0;
    while !ended[0] || !ended[1] || !exited {
        if !exited {
            if has_exited(child) {
                exited = true;
                if leads {
                    stop_session(child);
                }
                reap(child, &mut wait_status);
                after_exit = now().saturating_add(200);
                if *stdin >= 0 {
                    close(*stdin);
                    *stdin = -1;
                }
            }
        }
        let time = now();
        if stopped() {
            result.status = Status::Stopped;
            break;
        }
        if !exited && time >= deadline {
            result.status = Status::TimedOut;
            break;
        }
        if exited && (!ended[0] || !ended[1]) && time >= after_exit {
            result.status = Status::Failed;
            break;
        }
        let mut ready = [
            PollFd {
                fd: if ended[0] { -1 } else { stdout },
                events: 1,
                returned: 0,
            },
            PollFd {
                fd: if ended[1] { -1 } else { stderr },
                events: 1,
                returned: 0,
            },
            PollFd {
                fd: *stdin,
                events: 4,
                returned: 0,
            },
        ];
        let limit = if exited { after_exit } else { deadline };
        let wait = if ended[0] && ended[1] && exited {
            // Check once without waiting after reaping a fully drained child.
            0
        } else if ended[0] && ended[1] {
            if captured { 2 } else { 10 }
        } else {
            limit.saturating_sub(time).min(50) as c_int
        };
        let polled = sys::poll(&mut ready, wait);
        if polled < 0 && super::errno::get() != 4 {
            result.status = Status::Failed;
            break;
        }
        if polled > 0 && *stdin >= 0 && ready[2].returned != 0 {
            let writable = ready[2].returned & 4 != 0;
            let count = if writable {
                sys::write(*stdin, &input[input_at..])
            } else {
                -1
            };
            if count > 0 {
                input_at += count as usize;
            }
            let error = if count < 0 { super::errno::get() } else { 0 };
            if !writable || (count < 0 && error != 35 && error != 4) || input_at == input.len() {
                close(*stdin);
                *stdin = -1;
            }
        }
        let mut scratch = [0u8; 16384];
        for stream in 0..2 {
            if polled <= 0 || ready[stream].returned == 0 || ready[stream].fd < 0 {
                continue;
            }
            let count = sys::read(ready[stream].fd, &mut scratch);
            if count > 0 {
                let total = result
                    .output
                    .bytes()
                    .len()
                    .saturating_add(result.errors.bytes().len())
                    .saturating_add(count as usize);
                if total as u64 > allowed {
                    result.status = Status::TooLarge;
                    break;
                }
                let buffer = if stream == 0 {
                    &mut result.output
                } else {
                    &mut result.errors
                };
                if !buffer.append(&scratch[..count as usize]) {
                    result.status = Status::Failed;
                    break;
                }
            } else if count == 0 {
                ended[stream] = true;
            } else if super::errno::get() != if cfg!(target_os = "linux") { 11 } else { 35 }
                && super::errno::get() != 4
            {
                result.status = Status::Failed;
                break;
            }
        }
        if result.status != Status::Success {
            break;
        }
    }
    if !exited {
        stop_live(child, leads);
        reap(child, &mut wait_status);
    }
    result.code = if wait_status & 0x7f == 0 {
        i64::from((wait_status >> 8) & 0xff)
    } else {
        256
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    unsafe extern "C" {
        fn fork() -> c_int;
        safe fn setsid() -> c_int;
        safe fn _exit(code: c_int) -> !;
        safe fn pause() -> c_int;
    }

    fn run(hang: bool, limit: u64) -> Capture {
        let mut output = [-1; 2];
        let mut errors = [-1; 2];
        assert_eq!(sys::pipe(&mut output), 0);
        assert_eq!(sys::pipe(&mut errors), 0);
        let child = unsafe { fork() };
        assert!(child >= 0);
        if child == 0 {
            setsid();
            close(output[0]);
            close(errors[0]);
            if hang {
                pause();
            }
            sys::write(output[1], b"hello");
            sys::write(errors[1], b"bad");
            _exit(7);
        }
        close(output[1]);
        close(errors[1]);
        let mut stdin = -1;
        let result = collect(
            child,
            true,
            output[0],
            errors[0],
            &mut stdin,
            b"",
            limit,
            500,
            || false,
        );
        close(output[0]);
        close(errors[0]);
        result
    }

    #[test]
    fn collects_both_streams_and_exit_status() {
        let result = run(false, 32);
        assert_eq!(result.status, Status::Success);
        assert_eq!(result.code, 7);
        assert_eq!(result.output.bytes(), b"hello");
        assert_eq!(result.errors.bytes(), b"bad");
    }

    #[test]
    fn asks_a_program_to_stop_before_killing_it() {
        extern "C" fn stop(_: c_int) {
            _exit(9);
        }
        unsafe extern "C" {
            fn signal(signal: c_int, handler: usize) -> usize;
        }
        let mut ready = [-1; 2];
        assert_eq!(sys::pipe(&mut ready), 0);
        let child = unsafe { fork() };
        assert!(child >= 0);
        if child == 0 {
            setsid();
            unsafe { signal(15, stop as *const () as usize) };
            sys::write(ready[1], b"r");
            loop {
                pause();
            }
        }
        assert_eq!(sys::read(ready[0], &mut [0; 1]), 1);
        stop_live(child, true);
        let mut status = 0;
        reap(child, &mut status);
        assert_eq!((status & 0x7f, (status >> 8) & 0xff), (0, 9));
        close(ready[0]);
        close(ready[1]);
    }

    #[test]
    fn enforces_output_and_time_limits() {
        assert_eq!(run(false, 3).status, Status::TooLarge);
        assert_eq!(run(true, 32).status, Status::TimedOut);
    }
}
