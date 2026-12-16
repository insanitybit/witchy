//! How long each package test took the last times it ran.
//!
//! A time is what the image measured around the case itself: not the process, its sandbox or the
//! runner. Times are kept beside the passing results and apart from them, so that no time can
//! decide whether a case runs. Each has the key of the code and inputs it was measured with
//! (changes.rs). They are in the project's `target`, so they are this machine's.
use super::changes::{contents, replace};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
};

const HEADER: &str = "witchy-test-times 1";
/// Times kept for each case, the latest ones.
const KEPT: usize = 40;
/// Times kept for one version of a case, so that rerunning it leaves the others known.
const KEPT_FOR_KEY: usize = 5;
/// The key of a case that always runs.
const UNKEYED: &str = "-";

struct Sample { key: String, ns: u64 }

pub(super) struct Times {
    path: PathBuf,
    /// For each case, the latest first.
    samples: BTreeMap<String, Vec<Sample>>,
    dirty: bool,
}

impl Times {
    pub fn read(results: &Path) -> Self {
        let path = results.with_file_name("test-times");
        let samples = contents(&path).and_then(|text| parse(&text)).unwrap_or_default();
        Self { path, samples, dirty: false }
    }

    pub fn record(&mut self, case: &str, key: Option<&str>, ns: u64) {
        let key = key.unwrap_or(UNKEYED);
        let samples = self.samples.entry(case.to_owned()).or_default();
        samples.insert(0, Sample { key: key.to_owned(), ns });
        let mut same = 0;
        samples.retain(|sample| {
            if sample.key == key { same += 1; }
            sample.key != key || same <= KEPT_FOR_KEY
        });
        samples.truncate(KEPT);
        self.dirty = true;
    }

    /// The last time this version of the case took.
    pub fn last(&self, case: &str, key: Option<&str>) -> Option<u64> {
        let key = key.unwrap_or(UNKEYED);
        self.samples.get(case)?.iter().find(|sample| sample.key == key).map(|sample| sample.ns)
    }

    /// Times are only ever shown, so a file that cannot be written is not an error.
    pub fn write(&self) {
        if !self.dirty { return; }
        let mut text = format!("{HEADER}\n");
        for (case, samples) in &self.samples {
            for sample in samples { writeln!(text, "{case}\t{}\t{}", sample.key, sample.ns).unwrap(); }
        }
        if let Some(parent) = self.path.parent() { let _ = std::fs::create_dir(parent); }
        replace(&self.path, &text);
    }

    /// The `count` slowest of these cases, each given with its key and whether it was skipped.
    pub fn slowest<'c>(&self, count: usize, cases: impl Iterator<Item = (&'c str, Option<&'c str>, bool)>) -> String {
        let mut unknown = 0;
        let mut rows: Vec<_> = cases.filter_map(|(case, key, cached)| {
            let time = self.last(case, key);
            if time.is_none() { unknown += 1; }
            Some((time?, case, cached))
        }).collect();
        // Cases that took the same time stay in the suite's order.
        rows.sort_by_key(|row| std::cmp::Reverse(row.0));
        rows.truncate(count);
        let mut text = String::from("slowest tests:\n");
        for (ns, case, cached) in rows {
            writeln!(text, "{:>12}  {case}{}", milliseconds(ns), if cached { " (cached)" } else { "" }).unwrap();
        }
        if unknown != 0 { writeln!(text, "no time is kept for {unknown} skipped; --fresh runs every test").unwrap(); }
        text
    }
}

fn parse(text: &str) -> Option<BTreeMap<String, Vec<Sample>>> {
    let mut lines = text.lines();
    if lines.next()? != HEADER { return None; }
    let mut samples: BTreeMap<String, Vec<Sample>> = BTreeMap::new();
    for line in lines {
        let mut fields = line.split('\t');
        let (case, key, ns) = (fields.next()?, fields.next()?, fields.next()?.parse().ok()?);
        if fields.next().is_some() { return None; }
        samples.entry(case.to_owned()).or_default().push(Sample { key: key.to_owned(), ns });
    }
    Some(samples)
}

pub(super) fn milliseconds(ns: u64) -> String { format!("{:.2} ms", ns as f64 / 1e6) }

/// What to say of a passing case that used more than half of the time it may take.
pub(super) fn slow(case: &str, ns: u64, deadline_ms: u32) -> Option<String> {
    (ns > u64::from(deadline_ms) * 1_000_000 / 2)
        .then(|| format!("note: test {case} took {} of its {deadline_ms} ms limit", milliseconds(ns)))
}

/// How many cases `--slowest` asks for, and the request without it: a run answers for which
/// cases pass, whatever is then shown of their times. None when the option is not well formed.
pub fn split_slowest(request: &[String]) -> Option<(Option<usize>, Vec<String>)> {
    let (mut slowest, mut rest) = (None, Vec::new());
    let mut words = request.iter();
    while let Some(word) = words.next() {
        if word == "--slowest" {
            if slowest.is_some() { return None; }
            slowest = Some(slowest_count(words.next()?)?);
            continue;
        }
        rest.push(word.clone());
        // Any other option's value is its own, whatever it spells.
        if !matches!(word.as_str(), "--list" | "--explain-changes" | "--fresh") && !word.contains('=') {
            rest.extend(words.next().cloned());
        }
    }
    Some((slowest, rest))
}

pub fn slowest_count(text: &str) -> Option<usize> {
    text.parse().ok().filter(|count| (1..=10_000).contains(count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> { text.split_whitespace().map(str::to_owned).collect() }

    #[test]
    fn the_latest_times_of_each_version_are_kept() {
        let mut times = Times { path: PathBuf::new(), samples: BTreeMap::new(), dirty: false };
        times.record("a", Some("old"), 7);
        for ns in 0..20 { times.record("a", Some("new"), ns); }
        times.record("b", None, 3);
        assert_eq!(times.samples["a"].len(), KEPT_FOR_KEY + 1);
        assert_eq!((times.last("a", Some("new")), times.last("a", Some("old"))), (Some(19), Some(7)));
        assert_eq!((times.last("a", None), times.last("b", None)), (None, Some(3)));
        for version in 0..KEPT + 1 { times.record("a", Some(&version.to_string()), 1); }
        assert_eq!((times.samples["a"].len(), times.last("a", Some("old"))), (KEPT, None));
    }

    #[test]
    fn the_slowest_cases_are_listed_first() {
        let mut times = Times { path: PathBuf::new(), samples: BTreeMap::new(), dirty: false };
        for (case, ns) in [("a", 1_000), ("b", 84_120_000), ("c", 2_000_000)] { times.record(case, Some("k"), ns); }
        let cases = [("a", Some("k"), false), ("b", Some("k"), false), ("c", Some("k"), true), ("d", Some("k"), true)];
        assert_eq!(times.slowest(2, cases.into_iter()),
            "slowest tests:\n    84.12 ms  b\n     2.00 ms  c (cached)\nno time is kept for 1 skipped; --fresh runs every test\n");
    }

    #[test]
    fn a_case_is_slow_past_half_its_limit() {
        assert_eq!(slow("a", 50_000_000, 100), None);
        assert_eq!(slow("a", 50_010_000, 100).unwrap(), "note: test a took 50.01 ms of its 100 ms limit");
    }

    #[test]
    fn a_request_is_the_same_with_and_without_slowest() {
        assert_eq!(split_slowest(&words("--filter a --slowest 3 --fresh")), Some((Some(3), words("--filter a --fresh"))));
        assert_eq!(split_slowest(&words("--fresh --filter --slowest")), Some((None, words("--fresh --filter --slowest"))));
        assert_eq!(split_slowest(&words("--case-deadline-ms=50 --slowest 1")), Some((Some(1), words("--case-deadline-ms=50"))));
        for bad in ["--slowest", "--slowest 0", "--slowest x", "--slowest 1 --slowest 1"] { assert!(split_slowest(&words(bad)).is_none(), "{bad}"); }
    }
}
