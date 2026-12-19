//! How much of what the compiler judges the comparison reaches (`loans fixtures --coverage FILE`).
//!
//! This is a report and never a verdict: nothing here fails a run. It says which functions are
//! outside the model and why, how many of those take loans, which are inside only through an
//! operation `emit-core` declared without a body, and for how many refused fixtures the model
//! confirms the refusal.
use crate::compare::{AGREE_ACCEPT, AGREE_REFUSE, COMPILER_ACCEPTS, COMPILER_REFUSES, Counts, NOT_CHECKED, Row};
use std::{collections::BTreeMap, fmt::Write as _, path::Path};

/// Outside reasons about reading a callee or a signature: what a call promises about loans.
const CALLEES: [&str; 23] = [
    "operator on a record",
    "method",
    "trait method",
    "generic callee",
    "callee without a signature",
    "function type bound",
    "bound with type arguments",
    "bound naming a lifetime",
    "elided lifetime",
    "generic constructor",
    "brand",
    "argument coercion",
    "call of a function value",
    "call arguments",
    "receiver",
    "view receiver",
    "opaque return",
    "compiler operation",
    "permission token",
    "generator step",
    "closure",
    "type parameter",
    "field borrowing its own record",
];
/// Outside reasons about a place or about where a value is kept.
const PLACES: [&str; 26] = [
    "value changed through a shared reference",
    "move out of a field",
    "place inside a value given",
    "place behind a held reference",
    "index",
    "array",
    "for loop",
    "slice method",
    "container holding references",
    "place too deep",
    "a part lent beside another field",
    "field",
    "field of a value that is not a record",
    "assignment target",
    "destructuring let",
    "nested pattern",
    "match arms",
    "match on a value the core does not see into",
    "variant holding a record",
    "anonymous record or sum",
    "recursive type",
    "unique reborrow through a slot",
    "addressed reference projection",
    "disposal of an owner that holds references",
    "borrow of a value with no name",
    "reference to a reference",
];
const GROUPS: [&str; 4] = ["callees and signatures", "places and storage", "other lowering", "not about loans"];

fn group(reason: &str) -> usize {
    if reason.starts_with("compiler refusal not about loans") || matches!(reason, "program not read" | "emit-core timed out" | "declarations refused" | "body not checked") {
        3
    } else if CALLEES.contains(&reason) {
        0
    } else if PLACES.contains(&reason) {
        1
    } else {
        2
    }
}

/// What became of a refused fixture's refusal, best first.
const REFUSALS: [&str; 6] = ["confirmed by the model", "disagreement", "not about loans", "stopped before the body", "refusing function outside the model", "no refusal found"];

#[derive(Default)]
struct Reason {
    functions: usize,
    loans: usize,
    unique: usize,
    owners: usize,
    refused: usize,
}

#[derive(Default)]
pub struct Coverage {
    judged: usize,
    inside: usize,
    not_checked: usize,
    /// Whether any function came with the checker's loan counts.
    counted: bool,
    inside_loans: usize,
    /// Whether any function came with the checker's counts of owners moved and disposed of.
    owned: bool,
    inside_owners: usize,
    assumed: usize,
    assumed_kinds: Counts,
    reasons: BTreeMap<String, Reason>,
    /// Refused fixtures by directory: one count for each of `REFUSALS`.
    refused: BTreeMap<String, [usize; 6]>,
}

impl Coverage {
    /// One program's functions. `program` is its path below `witchyc`.
    pub fn add(&mut self, program: &str, rows: &[Row]) {
        let mut refusal = REFUSALS.len() - 1;
        for row in rows {
            let takes = row.loans.map(|[shared, unique, writes]| (shared + unique + writes != 0, unique != 0));
            self.counted |= takes.is_some();
            let (loans, unique) = takes.unwrap_or_default();
            self.owned |= row.owners.is_some();
            let owners = row.owners.is_some_and(|[moves, disposals]| moves + disposals != 0);
            let kind = match row.category.as_str() {
                NOT_CHECKED => {
                    self.not_checked += 1;
                    refusal = refusal.min(3);
                    continue;
                }
                AGREE_REFUSE => 0,
                COMPILER_ACCEPTS | COMPILER_REFUSES => 1,
                _ if row.refused && row.not_loans => 2,
                _ if row.refused => 4,
                _ => 5,
            };
            refusal = refusal.min(kind);
            self.judged += 1;
            match row.category.strip_prefix("outside: ") {
                Some(reason) => {
                    let reason = self.reasons.entry(reason.to_owned()).or_default();
                    reason.functions += 1;
                    reason.loans += usize::from(loans);
                    reason.unique += usize::from(unique);
                    reason.owners += usize::from(owners);
                    reason.refused += usize::from(row.refused && !row.not_loans);
                }
                None => {
                    self.inside += 1;
                    self.inside_loans += usize::from(loans);
                    self.inside_owners += usize::from(owners);
                    if !row.assumed.is_empty() && matches!(row.category.as_str(), AGREE_ACCEPT | AGREE_REFUSE) {
                        self.assumed += 1;
                        row.assumed.iter().for_each(|kind| self.assumed_kinds.add(kind));
                    }
                }
            }
        }
        if program.contains(".refused.") {
            let directory = Path::new(program).parent().and_then(|p| p.file_name()).map_or_else(String::new, |d| d.to_string_lossy().into_owned());
            self.refused.entry(directory).or_default()[refusal] += 1;
        }
    }

    fn refusals(&self) -> [usize; 6] {
        let mut all = [0; 6];
        for counts in self.refused.values() {
            (0..6).for_each(|i| all[i] += counts[i]);
        }
        all
    }

    /// The numbers kept from one run to the next, by name.
    fn metrics(&self) -> Vec<(String, usize)> {
        let refusals = self.refusals();
        let outside: usize = self.reasons.values().map(|r| r.functions).sum();
        let mut metrics = vec![
            ("functions the compiler judged".to_owned(), self.judged),
            ("inside the model".to_owned(), self.inside),
            ("inside only by an assumed operation".to_owned(), self.assumed),
            ("outside the model".to_owned(), outside),
            ("refused fixtures".to_owned(), refusals.iter().sum()),
            ("refused fixtures the model confirms".to_owned(), refusals[0]),
            ("refused fixtures whose refusing function is outside".to_owned(), refusals[4]),
        ];
        if self.counted {
            metrics.push(("loan-taking functions inside".to_owned(), self.inside_loans));
            metrics.push(("loan-taking functions outside".to_owned(), self.reasons.iter().filter(|(reason, _)| group(reason) != 3).map(|(_, r)| r.loans).sum()));
        }
        if self.owned {
            metrics.push(("functions moving or disposing of an owner, inside".to_owned(), self.inside_owners));
            metrics.push(("functions moving or disposing of an owner, outside".to_owned(), self.reasons.iter().filter(|(reason, _)| group(reason) != 3).map(|(_, r)| r.owners).sum()));
        }
        for (i, name) in GROUPS.iter().enumerate() {
            metrics.push((format!("outside, {name}"), self.reasons.iter().filter(|(reason, _)| group(reason) == i).map(|(_, r)| r.functions).sum()));
        }
        metrics
    }

    fn summary(&self) -> String {
        let percent = |part: usize, whole: usize| 100.0 * part as f64 / whole.max(1) as f64;
        let refusals = self.refusals();
        let files: usize = refusals.iter().sum();
        let mut text = String::new();
        let _ = writeln!(text, "coverage (a report, not a check):");
        let _ = writeln!(text, "  {} of {} functions the compiler judged are inside the model ({:.1}%); {} more it never reached", self.inside, self.judged, percent(self.inside, self.judged), self.not_checked);
        let _ = writeln!(text, "  {} of those inside call an operation that gives a value and that the emitter declared without a body ({:.1}%)", self.assumed, percent(self.assumed, self.inside));
        if self.counted {
            let outside: usize = self.reasons.iter().filter(|(reason, _)| group(reason) != 3).map(|(_, r)| r.loans).sum();
            let _ = writeln!(text, "  {} of {} loan-taking functions are inside ({:.1}%)", self.inside_loans, self.inside_loans + outside, percent(self.inside_loans, self.inside_loans + outside));
        } else {
            let _ = writeln!(text, "  loan-taking functions: missing (this compiler writes no `;; loans` lines)");
        }
        if self.owned {
            let outside: usize = self.reasons.iter().filter(|(reason, _)| group(reason) != 3).map(|(_, r)| r.owners).sum();
            let _ = writeln!(text, "  {} of {} functions that move or dispose of an owner are inside ({:.1}%)", self.inside_owners, self.inside_owners + outside, percent(self.inside_owners, self.inside_owners + outside));
        }
        let _ = writeln!(text, "  {} of {files} refused fixtures have their refusal confirmed by the model ({:.1}%); in {} the refusing function is outside it", refusals[0], percent(refusals[0], files), refusals[4]);
        text
    }

    /// The whole report: the summary, then every outside reason by group and the refused
    /// fixtures by directory.
    fn report(&self) -> String {
        let mut text = self.summary();
        let loans = |count: usize| if self.counted { count.to_string() } else { "-".to_owned() };
        let owners = |count: usize| if self.owned { count.to_string() } else { "-".to_owned() };
        for (i, name) in GROUPS.iter().enumerate() {
            let mut reasons: Vec<_> = self.reasons.iter().filter(|(reason, _)| group(reason) == i).collect();
            reasons.sort_by_key(|(_, r)| std::cmp::Reverse((r.loans, r.refused, r.functions)));
            let total = |count: fn(&Reason) -> usize| reasons.iter().map(|(_, r)| count(r)).sum::<usize>();
            let _ = writeln!(text, "\noutside, {name} (functions / taking a loan / taking a unique loan / moving or disposing of an owner / refused for loans):");
            let _ = writeln!(text, "  all: {} / {} / {} / {} / {}", total(|r| r.functions), loans(total(|r| r.loans)), loans(total(|r| r.unique)), owners(total(|r| r.owners)), total(|r| r.refused));
            for (reason, r) in reasons {
                let _ = writeln!(text, "  {reason}: {} / {} / {} / {} / {}", r.functions, loans(r.loans), loans(r.unique), owners(r.owners), r.refused);
            }
        }
        let _ = writeln!(text, "\ninside only by an assumed operation, by operation:");
        for (kind, count) in self.assumed_kinds.most_common() {
            let _ = writeln!(text, "  {kind}: {count}");
        }
        let _ = writeln!(text, "\nrefused fixtures by directory ({}):", REFUSALS.join(" / "));
        let mut directories: Vec<_> = self.refused.iter().collect();
        directories.sort_by_key(|(_, counts)| std::cmp::Reverse(counts[4]));
        for (directory, counts) in directories {
            let _ = writeln!(text, "  {directory}: {}", counts.map(|count| count.to_string()).join(" / "));
        }
        text
    }

    /// Print the summary. With a file, say what changed since the report there was written, and
    /// write this one in its place. A file that cannot be read or written is said so, and the
    /// run goes on.
    pub fn publish(&self, file: Option<&Path>) {
        print!("{}", self.summary());
        let Some(file) = file else { return };
        let metrics = self.metrics();
        match std::fs::read_to_string(file) {
            Ok(earlier) => {
                let earlier = recorded(&earlier);
                let changes: Vec<String> = metrics
                    .iter()
                    .filter_map(|(name, now)| match earlier.get(name.as_str()) {
                        Some(before) if before != now => Some(format!("{name} {before} -> {now}")),
                        Some(_) => None,
                        None => Some(format!("{name} (not recorded) -> {now}")),
                    })
                    .collect();
                if changes.is_empty() {
                    println!("  no change since the report in {}", file.display());
                } else {
                    println!("  since the report in {}:", file.display());
                    changes.iter().for_each(|change| println!("    {change}"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!("  no earlier report in {}", file.display()),
            Err(e) => println!("  the earlier report is missing: {}: {e}", file.display()),
        }
        let mut text: String = metrics.iter().map(|(name, count)| format!("{name}\t{count}\n")).collect();
        text.push('\n');
        text.push_str(&self.report());
        if let Err(e) = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(file, text)) {
            println!("  the report was not written: {}: {e}", file.display());
        }
    }
}

/// The numbers at the head of a written report, up to its first empty line.
fn recorded(text: &str) -> BTreeMap<&str, usize> {
    text.lines().take_while(|line| !line.is_empty()).filter_map(|line| line.split_once('\t')).filter_map(|(name, count)| Some((name, count.parse().ok()?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(function: &str, category: &str, refused: Option<bool>, loans: Option<[u32; 3]>, assumed: &[&str]) -> Row {
        Row {
            function: function.to_owned(),
            category: category.to_owned(),
            detail: String::new(),
            refused: refused.is_some(),
            not_loans: refused == Some(false),
            loans,
            owners: None,
            assumed: assumed.iter().map(|kind| (*kind).to_owned()).collect(),
        }
    }

    #[test]
    fn a_refused_fixture_is_counted_by_the_best_thing_known_of_its_refusal() {
        let mut coverage = Coverage::default();
        coverage.add("tests/fixtures/a/one.refused.wy", &[row("f", AGREE_ACCEPT, None, None, &[]), row("main", AGREE_REFUSE, Some(true), None, &[])]);
        coverage.add("tests/fixtures/a/two.refused.wy", &[row("f", AGREE_ACCEPT, None, None, &[]), row("main", "outside: method", Some(true), None, &[])]);
        coverage.add("tests/fixtures/a/three.refused.wy", &[row("main", "outside: method", Some(false), None, &[])]);
        coverage.add("tests/fixtures/b/four.refused.wy", &[row("main", NOT_CHECKED, None, None, &[])]);
        coverage.add("tests/fixtures/b/five.refused.wy", &[row("main", AGREE_ACCEPT, None, None, &[])]);
        coverage.add("tests/fixtures/b/six.wy", &[row("main", "outside: index", Some(true), None, &[])]);
        assert_eq!(coverage.refused["a"], [1, 0, 1, 0, 1, 0]);
        assert_eq!(coverage.refused["b"], [0, 0, 0, 1, 0, 1]);
        assert_eq!((coverage.judged, coverage.inside, coverage.not_checked), (7, 4, 1));
        assert_eq!(coverage.reasons["method"].refused, 1);
    }

    #[test]
    fn loans_are_missing_until_the_compiler_reports_them() {
        let mut coverage = Coverage::default();
        coverage.add("p.wy", &[row("f", AGREE_ACCEPT, None, None, &["part"]), row("g", "outside: index", None, None, &[])]);
        assert!(coverage.summary().contains("loan-taking functions: missing"));
        assert!(!coverage.metrics().iter().any(|(name, _)| name.starts_with("loan-taking")));
        assert_eq!((coverage.assumed, coverage.assumed_kinds.get("part")), (1, 1));
        coverage.add("q.wy", &[row("f", AGREE_ACCEPT, None, Some([1, 0, 0]), &[]), row("g", "outside: index", None, Some([0, 2, 0]), &[]), row("h", "outside: brand", None, Some([0, 0, 0]), &[])]);
        assert!(coverage.summary().contains("1 of 2 loan-taking functions are inside (50.0%)"));
        assert_eq!((coverage.reasons["index"].loans, coverage.reasons["index"].unique, coverage.reasons["brand"].loans), (1, 1, 0));
    }

    #[test]
    fn owners_moved_or_disposed_of_are_counted_where_the_compiler_reports_them() {
        let owning = |function: &str, category: &str, owners: [u32; 2]| Row { owners: Some(owners), ..row(function, category, None, Some([0, 0, 0]), &[]) };
        let mut coverage = Coverage::default();
        coverage.add("p.wy", &[row("f", AGREE_ACCEPT, None, Some([1, 0, 0]), &[])]);
        assert!(!coverage.summary().contains("owner"));
        coverage.add("q.wy", &[owning("f", AGREE_ACCEPT, [1, 0]), owning("g", "outside: index", [0, 2]), owning("h", "outside: brand", [0, 0])]);
        assert!(coverage.summary().contains("1 of 2 functions that move or dispose of an owner are inside (50.0%)"));
        assert_eq!((coverage.reasons["index"].owners, coverage.reasons["brand"].owners), (1, 0));
    }

    #[test]
    fn a_written_report_begins_with_its_numbers() {
        let mut coverage = Coverage::default();
        coverage.add("p.wy", &[row("f", AGREE_ACCEPT, None, None, &[]), row("g", "outside: an unknown reason", None, None, &[])]);
        let text: String = coverage.metrics().iter().map(|(name, count)| format!("{name}\t{count}\n")).collect::<String>() + "\n" + &coverage.report();
        let read = recorded(&text);
        assert_eq!((read["inside the model"], read["outside the model"], read["outside, other lowering"]), (1, 1, 1));
        assert_eq!(read.len(), coverage.metrics().len());
    }
}
