//! Measuring the loan check (`WITCHY_LOAN_TIMES=1`, docs/benchmarks.md).
//!
//! The loan check is interleaved with type checking: one pass per function does both. What is
//! counted as loan work is the time spent inside the loan-specific functions (`check/loans.rs`,
//! `check/loan_flow.rs`, the liveness scans of `lending.rs`, the loan-shape walks of
//! `semantic_types.rs`, `Signature::freed`, and the result-loan accounting of a named call),
//! each timed with a `Span`. Spans nest: only the outermost is counted, so time is never
//! counted twice. Bookkeeping written inline in the type checker (a `holds` entry made by a
//! `let`, an argument's loan taken as it is checked) is not counted, and nor is move checking
//! (`flow.rs`): the figure is a floor on the loan check's cost, not a ceiling.
//!
//! Off unless the variable is set, at the cost of one relaxed load per span. Nothing is
//! printed and no behaviour changes when it is off.
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 0: not read yet; 1: off; 2: on.
static STATE: AtomicU8 = AtomicU8::new(0);
thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}
/// Loan work counted so far, in nanoseconds, on every thread.
static SPENT: AtomicU64 = AtomicU64::new(0);
/// Outermost spans timed: each read the clock twice, which the figure includes.
static SPANS: AtomicU64 = AtomicU64::new(0);
/// Per function checked: its name, nanoseconds of loan work, spans counted in it, and
/// nanoseconds of checking in all.
static FUNCTIONS: Mutex<Vec<(String, u64, u64, u64)>> = Mutex::new(Vec::new());
/// Loops checked, by how many passes each took to reach its fixpoint (index 0: one pass).
static LOOP_PASSES: Mutex<[u64; 8]> = Mutex::new([0; 8]);
/// Whole-program checks (`check::program`): how many, and their nanoseconds in all.
static CHECKS: Mutex<(u32, u64)> = Mutex::new((0, 0));

#[inline(always)]
pub(crate) fn on() -> bool {
    match STATE.load(Ordering::Relaxed) {
        2 => true,
        1 => false,
        _ => read(),
    }
}
#[cold]
#[inline(never)]
fn read() -> bool {
    let on = std::env::var_os("WITCHY_LOAN_TIMES").is_some_and(|v| !v.is_empty() && v != "0");
    STATE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
    on
}

/// A stretch of loan work, counted when dropped unless it is inside another.
pub(crate) struct Span(Option<Option<Instant>>);
#[inline(always)]
pub(crate) fn span() -> Span {
    if !on() { return Span(None); }
    begin()
}
#[cold]
#[inline(never)]
fn begin() -> Span {
    let depth = DEPTH.with(|d| { let v = d.get(); d.set(v + 1); v });
    Span(Some((depth == 0).then(Instant::now)))
}
impl Drop for Span {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some(start) = self.0 { end(start); }
    }
}
#[cold]
#[inline(never)]
fn end(start: Option<Instant>) {
    DEPTH.with(|d| d.set(d.get() - 1));
    if let Some(start) = start {
        SPENT.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        SPANS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Loan work counted so far: nanoseconds, and outermost spans.
pub(crate) fn spent() -> (u64, u64) { (SPENT.load(Ordering::Relaxed), SPANS.load(Ordering::Relaxed)) }

/// One function's body checked: `loan` nanoseconds of loan work in `spans` spans, out of `all`.
pub(crate) fn function(name: &str, (loan, spans): (u64, u64), all: u64) {
    FUNCTIONS.lock().unwrap().push((name.to_string(), loan, spans, all));
}
/// One loop's body reached its fixpoint in `passes` passes (OWNERSHIP-DESIGN §4).
pub(crate) fn loop_passes(passes: u32) {
    if !on() { return; }
    let mut counts = LOOP_PASSES.lock().unwrap();
    counts[(passes.clamp(1, 8) - 1) as usize] += 1;
}
/// One whole-program check took `all`.
pub(crate) fn check(all: Duration) {
    let mut checks = CHECKS.lock().unwrap();
    checks.0 += 1;
    checks.1 += all.as_nanos() as u64;
}

/// Writes the report to standard error: a line per function checked, then the totals beside
/// whole-check and whole-compile time (`compile`, the process's own run).
pub fn report(compile: Duration) {
    if !on() { return; }
    let functions = FUNCTIONS.lock().unwrap();
    let (checks, check_ns) = *CHECKS.lock().unwrap();
    let us = |ns: u64| ns as f64 / 1000.0;
    // Each counted span includes about one clock read of its own timing (the end of the first
    // read and the start of the second): measured here, as half a read-and-elapsed pair, and
    // taken off for the adjusted figures.
    let pairs = 200_000u32;
    let calibration = Instant::now();
    let mut sink = 0u128;
    for _ in 0..pairs { sink = sink.wrapping_add(Instant::now().elapsed().as_nanos()); }
    std::hint::black_box(sink);
    let per_span = calibration.elapsed().as_nanos() as f64 / pairs as f64 / 2.0;
    let adjust = |loan: u64, spans: u64| (loan as f64 - per_span * spans as f64).max(0.0) as u64;
    let mut out = String::new();
    for (name, loan, spans, all) in functions.iter() {
        out.push_str(&format!("loan-time function {name} loan_us={:.1} adjusted_us={:.1} spans={spans} check_us={:.1}\n", us(*loan), us(adjust(*loan, *spans)), us(*all)));
    }
    let loan: u64 = functions.iter().map(|f| f.1).sum();
    let spans: u64 = functions.iter().map(|f| f.2).sum();
    let adjusted = adjust(loan, spans);
    // Loan-shape questions asked outside any body (declarations, code generation).
    let outside = spent().0.saturating_sub(loan);
    let bodies: u64 = functions.iter().map(|f| f.3).sum();
    let share = |part: u64, whole: u64| if whole == 0 { 0.0 } else { 100.0 * part as f64 / whole as f64 };
    out.push_str(&format!(
        "loan-time total functions={} spans={} span_clock_ns={:.1} loan_us={:.1} loan_adjusted_us={:.1} outside_bodies_loan_us={:.1} bodies_us={:.1} check_us={:.1} checks={} compile_us={:.1} loan_of_check={:.2}% adjusted_of_check={:.2}% loan_of_compile={:.2}%\n",
        functions.len(), spans, per_span, us(loan), us(adjusted), us(outside), us(bodies), us(check_ns), checks, compile.as_nanos() as f64 / 1000.0,
        share(loan, check_ns), share(adjusted, check_ns), share(loan, compile.as_nanos() as u64)));
    let passes = *LOOP_PASSES.lock().unwrap();
    let most = passes.iter().rposition(|n| *n > 0).map_or(0, |at| at + 1);
    out.push_str(&format!("loan-time loops passes={} max_passes={most}\n", passes.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",")));
    eprint!("{out}");
}
