//! How long one Lean request may run. The limit is on the checker's CPU time: on a busy machine
//! a sound proof spends most of its elapsed time waiting for a core, and must not be refused for
//! that. The elapsed ceiling stops a checker that hangs without computing.
use std::time::{Duration, Instant};

const CPU: Duration = Duration::from_secs(10);
const ELAPSED: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Expired { Cpu, Elapsed }

/// One request's limits, from the moment it starts. A resident helper outlives its requests, so
/// the CPU time it had already used is not counted.
pub(super) struct Deadline { pid: u32, started: Instant, used: Option<Duration>, share: u32 }

impl Deadline {
    /// `pid` must be a child the caller has not reaped.
    pub(super) fn start(pid: u32) -> Self { Self::sharing(pid, 1) }
    /// For a request that carries up to `share` ordinary requests' proofs: as many times the limits.
    pub(super) fn sharing(pid: u32, share: u32) -> Self {
        Self { pid, started: Instant::now(), used: cpu_time(pid), share }
    }
    /// Call only while the child is unreaped. Before `CPU` has elapsed this asks the system nothing.
    pub(super) fn expired(&self) -> Option<Expired> {
        let elapsed = self.started.elapsed();
        if elapsed <= CPU * self.share { return None; }
        expired(self.share, elapsed, self.used.zip(cpu_time(self.pid)).map(|(before, now)| now.saturating_sub(before)))
    }
}

/// Where CPU time cannot be read, elapsed time stands in for it. A helper checking several
/// requests at once uses CPU time faster than one clock second a second, so the CPU limit
/// applies only after as much time has passed: no request gets less than it would by the clock.
fn expired(share: u32, elapsed: Duration, cpu: Option<Duration>) -> Option<Expired> {
    if elapsed > ELAPSED * share { return Some(Expired::Elapsed); }
    let limit = CPU * share;
    (elapsed > limit && cpu.unwrap_or(elapsed) > limit).then_some(Expired::Cpu)
}

/// User and system time a running child has used, over all its threads.
#[cfg(target_os = "macos")]
fn cpu_time(pid: u32) -> Option<Duration> {
    use std::mem::MaybeUninit;
    #[repr(C)]
    struct Timebase { numer: u32, denom: u32 }
    unsafe extern "C" { fn mach_timebase_info(info: *mut Timebase) -> i32; }
    let mut usage = MaybeUninit::<libc::rusage_info_v0>::uninit();
    // SAFETY: the call fills a `rusage_info_v0` for this flavor when it returns 0.
    let usage = unsafe {
        if libc::proc_pid_rusage(pid as _, libc::RUSAGE_INFO_V0, usage.as_mut_ptr().cast()) != 0 { return None; }
        usage.assume_init()
    };
    let mut base = Timebase { numer: 0, denom: 0 };
    // SAFETY: `base` is a writable `mach_timebase_info_data_t`.
    if unsafe { mach_timebase_info(&mut base) } != 0 || base.denom == 0 { return None; }
    // The times are in Mach ticks, which are not nanoseconds on Apple Silicon.
    let ticks = u128::from(usage.ri_user_time) + u128::from(usage.ri_system_time);
    u64::try_from(ticks * u128::from(base.numer) / u128::from(base.denom)).ok().map(Duration::from_nanos)
}
#[cfg(target_os = "linux")]
fn cpu_time(pid: u32) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // SAFETY: takes no pointers.
    let rate = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|rate| *rate != 0)?;
    Some(Duration::from_millis(ticks(&stat)?.checked_mul(1000)? / rate))
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn cpu_time(_: u32) -> Option<Duration> { None }

/// `utime` and `stime` of a `/proc/PID/stat` line. The command name before them is in
/// parentheses and may itself hold spaces and parentheses.
#[cfg(any(target_os = "linux", test))]
fn ticks(stat: &str) -> Option<u64> {
    let mut fields = stat.rsplit_once(')')?.1.split_ascii_whitespace().skip(11);
    let (user, system) = (fields.next()?.parse::<u64>().ok()?, fields.next()?.parse::<u64>().ok()?);
    user.checked_add(system)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    const fn s(seconds: u64) -> Duration { Duration::from_secs(seconds) }
    struct Running(Child);
    impl Drop for Running { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    fn run(script: &str) -> Running {
        Running(Command::new("/bin/sh").args(["-c", script]).stdin(Stdio::null()).spawn().unwrap())
    }

    #[test]
    fn a_proof_waiting_for_a_core_is_not_expired() {
        assert_eq!(expired(1, s(45), Some(s(3))), None);
        assert_eq!(expired(1, s(45), Some(s(11))), Some(Expired::Cpu));
        assert_eq!(expired(1, s(61), Some(s(0))), Some(Expired::Elapsed));
        // Several threads' CPU time never shortens a request.
        assert_eq!(expired(1, s(5), Some(s(20))), None);
        // Without a CPU reading the clock decides, as it did.
        assert_eq!(expired(1, s(9), None), None);
        assert_eq!(expired(1, s(11), None), Some(Expired::Cpu));
        // A request with three requests' work has three times as long.
        assert_eq!(expired(3, s(29), Some(s(29))), None);
        assert_eq!(expired(3, s(31), Some(s(31))), Some(Expired::Cpu));
        assert_eq!(expired(3, s(181), Some(s(0))), Some(Expired::Elapsed));
    }

    #[test]
    fn stat_fields_follow_the_last_parenthesis() {
        let line = "41 (lean) R 9) S 1 41 41 0 -1 4194560 100 0 0 0 250 30 7 7 20 0 1 0 5 6 7";
        assert_eq!(ticks(line), Some(280));
        assert_eq!(ticks("41 (lean) S 1"), None);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn cpu_time_counts_work_and_not_waiting() {
        let (busy, idle) = (run("while :; do :; done"), run("exec sleep 60"));
        let started = Instant::now();
        // Wait for work done, not for time passed: the machine may be busy.
        let used = loop {
            let used = cpu_time(busy.0.id()).unwrap();
            if used >= Duration::from_millis(200) || started.elapsed() > s(30) { break used; }
            std::thread::sleep(Duration::from_millis(5));
        };
        // A unit mistake (ticks read as nanoseconds) is a factor of 41 either way.
        assert!(used >= Duration::from_millis(200), "{used:?}");
        assert!(used <= started.elapsed() + Duration::from_millis(100), "{used:?} in {:?}", started.elapsed());
        assert!(cpu_time(idle.0.id()).unwrap() < Duration::from_millis(100));
    }
}
