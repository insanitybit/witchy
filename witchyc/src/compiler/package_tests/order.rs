//! Re-run one test image with fresh inputs for each one-worker ready order.
//! A path names one-based choices among distinct ready tasks. Unspecified
//! choices take the first task. Each run tells us how many choices there
//! actually were, including branches that depend on an earlier choice.

use std::process::Command;

const MAX_DEPTH: usize = 64;
const MAX_READY: u16 = 4096;
const BAD: &str = "--task-order takes a positive seed with optional :COUNT, all:LIMIT or path:CHOICES (1 to 10000 runs, up to 64 choices)";

#[derive(Clone)]
pub struct NativeTaskOrder(Mode);

#[derive(Clone)]
enum Mode {
    Seeds { first: u64, count: u32 },
    All(u32),
    Path(Vec<u16>),
}

pub(super) enum Trial<'a> {
    Seed(u64),
    Path(&'a [u16], &'a mut Vec<u16>),
}

fn digits(s: &str) -> Result<&str, &'static str> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { return Err(BAD); }
    Ok(s)
}

impl std::str::FromStr for NativeTaskOrder {
    type Err = &'static str;

    fn from_str(given: &str) -> Result<Self, Self::Err> {
        if let Some(path) = given.strip_prefix("path:") {
            let mut choices = Vec::new();
            for s in path.split('.') {
                if choices.len() == MAX_DEPTH { return Err(BAD); }
                choices.push(digits(s)?.parse::<u16>().ok().filter(|n| (1..=MAX_READY).contains(n)).ok_or(BAD)?);
            }
            return Ok(Self(Mode::Path(choices)));
        }
        let (first, count) = given.split_once(':').unwrap_or((given, "1"));
        let count = digits(count)?.parse::<u32>().ok().filter(|n| (1..=10000).contains(n)).ok_or(BAD)?;
        if first == "all" && given.contains(':') { return Ok(Self(Mode::All(count))); }
        let first = digits(first)?.parse::<u64>().ok().filter(|n| *n > 0).ok_or(BAD)?;
        first.checked_add(u64::from(count - 1)).ok_or(BAD)?;
        Ok(Self(Mode::Seeds { first, count }))
    }
}

fn encode(path: &[u16]) -> String {
    path.iter().map(u16::to_string).collect::<Vec<_>>().join(".")
}

impl Trial<'_> {
    pub(super) fn configure(&self, command: &mut Command) {
        match self {
            Self::Seed(seed) => command.env("WITCHY_TEST_TASK_SEED", seed.to_string()),
            Self::Path(path, _) => command.env("WITCHY_TEST_TASK_PATH", encode(path)),
        };
    }

    /// In path mode the answer ends with one u16 per branch and a u16 depth.
    pub(super) fn decode<'a>(&mut self, answer: &'a [u8]) -> Result<&'a [u8], &'static str> {
        let Self::Path(path, bounds) = self else { return Ok(answer); };
        const INVALID: &str = "invalid task order report";
        let (data, count) = answer.split_last_chunk::<2>().ok_or(INVALID)?;
        let depth = usize::from(u16::from_le_bytes(*count));
        if depth > MAX_DEPTH { return Err("task order search incomplete after 64 choices in one run"); }
        let (answer, report) = data.split_at(data.len().checked_sub(depth * 2).ok_or(INVALID)?);
        for bytes in report.chunks_exact(2) {
            let n = u16::from_le_bytes([bytes[0], bytes[1]]);
            if !(2..=MAX_READY).contains(&n) { return Err(INVALID); }
            bounds.push(n);
        }
        if path.len() > depth || path.iter().zip(bounds.iter()).any(|(pick, n)| pick > n) {
            return Err("task order path does not match the available choices");
        }
        Ok(answer)
    }
}

impl NativeTaskOrder {
    pub(super) fn run(&self, name: &str, mut trial: impl FnMut(Trial<'_>) -> Result<(), String>) -> Result<String, String> {
        match &self.0 {
            Mode::Seeds { first, count } => {
                for offset in 0..*count {
                    let seed = first + u64::from(offset);
                    trial(Trial::Seed(seed))
                        .map_err(|why| format!("{why}\nreplay this task order with --task-order {seed}"))?;
                }
                if *count == 1 { return Ok(format!("task order seed {first}")); }
                Ok(format!("{count} task orders from seed {first}"))
            }
            Mode::Path(path) => {
                let text = encode(path);
                trial(Trial::Path(path, &mut Vec::new()))
                    .map_err(|why| format!("{why}\nreplay this task order with --task-order path:{text}"))?;
                Ok(format!("task order path {text}"))
            }
            Mode::All(limit) => {
                let mut path = Vec::new();
                let mut prior = Vec::new();
                for runs in 1..=*limit {
                    let mut bounds = Vec::new();
                    trial(Trial::Path(&path, &mut bounds)).map_err(|why| {
                        let replay = if path.is_empty() { "all:1".into() } else { format!("path:{}", encode(&path)) };
                        format!("{why}\nreplay this task order with --task-order {replay}")
                    })?;
                    // Until the chosen prefix diverges, identical inputs must
                    // expose identical branch counts. Refuse a partial search.
                    if !bounds.starts_with(&prior) {
                        return Err(format!("{name}: task order search incomplete, the ready choices changed during replay"));
                    }
                    // Increment the deepest choice with an unexplored sibling.
                    // The next run discovers its own suffix, which may be empty.
                    let next = (0..bounds.len()).rev().find(|&i| path.get(i).copied().unwrap_or(1) < bounds[i]);
                    let Some(i) = next else {
                        let plural = if runs == 1 { "" } else { "s" };
                        return Ok(format!("{runs} task order{plural} checked"));
                    };
                    path.resize(i + 1, 1);
                    path[i] += 1;
                    bounds.truncate(i + 1);
                    prior = bounds;
                }
                Err(format!("{name}: task order search incomplete at the limit of {limit} runs"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_order_can_change_the_remaining_choices() {
        let mut tried = Vec::new();
        let order: NativeTaskOrder = "all:5".parse().unwrap();
        let report = order.run("case", |trial| {
            let Trial::Path(path, bounds) = trial else { unreachable!() };
            tried.push(encode(path));
            bounds.push(3);
            if path.first() == Some(&2) { bounds.push(3); }
            Ok(())
        }).unwrap();
        assert_eq!(report, "5 task orders checked");
        assert_eq!(tried, ["", "2", "2.2", "2.3", "3"]);
        let unstable = order.run("case", |trial| {
            let Trial::Path(path, bounds) = trial else { unreachable!() };
            bounds.push(if path.is_empty() { 2 } else { 3 });
            Ok(())
        }).unwrap_err();
        assert!(unstable.contains("changed during replay"));
    }

    #[test]
    fn reject_truncated_reports_and_invalid_paths() {
        for bad in ["all", "all:0", "all:10001", "path:", "path:1.", "path:0", "path:4097", "path:+1"] {
            assert!(bad.parse::<NativeTaskOrder>().is_err(), "{bad}");
        }
        assert!(format!("path:1{}", ".1".repeat(64)).parse::<NativeTaskOrder>().is_err());
        for bad in [&[][..], &[1, 0], &[1, 0, 1, 0], &[65, 0], &[0, 0], &[2, 0, 1, 0]] {
            assert!(Trial::Path(&[3], &mut Vec::new()).decode(bad).is_err(), "{bad:?}");
        }
    }
}
