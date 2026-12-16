//! Cutting a generated program down to what makes the two checkers disagree.
use crate::compare::{AGREE_ACCEPT, AGREE_REFUSE, COMPILER_ACCEPTS, COMPILER_REFUSES, Comparer, Row};
use regex::Regex;
use std::{path::Path, sync::LazyLock};

/// `    i0 = i0 + 1`: a loop's counter is never cut, so the program still ends when it runs.
fn steps_a_loop(line: &str) -> bool {
    let Some((counter, next)) = line.trim().split_once(" = ") else { return false };
    counter.strip_prefix('i').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) && next.strip_suffix(" + 1") == Some(counter)
}

/// A reason with the names and line numbers taken out.
fn normalised(detail: &str) -> String {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("`[^`]*`").unwrap());
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"line \d+").unwrap());
    LINE.replace_all(&NAME.replace_all(detail, "`X`"), "line N").into_owned()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

struct Trial<'a> {
    comparer: &'a Comparer,
    path: &'a Path,
    row: &'a Row,
    reason: String,
}

impl Trial<'_> {
    /// Whether the function keeps its category and its reason. The program stays one both
    /// checkers read whole: every function inside the model, none refused for a reason not about
    /// loans, and where the compiler accepts the function, every other one accepted too, so that
    /// the program still builds and runs.
    fn keeps(&self, lines: &[String]) -> Result<bool, String> {
        std::fs::write(self.path, lines.join("\n")).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let rows = self.comparer.compare(self.path)?;
        let fine = |row: &Row| {
            let category = row.category.as_str();
            matches!(category, AGREE_ACCEPT | COMPILER_ACCEPTS) || (self.row.category != COMPILER_ACCEPTS && matches!(category, AGREE_REFUSE | COMPILER_REFUSES))
        };
        Ok(rows.iter().all(fine) && rows.iter().any(|r| r.function == self.row.function && r.category == self.row.category && normalised(&r.detail) == self.reason))
    }
}

fn without(lines: &[String], start: usize, end: usize) -> Vec<String> {
    [&lines[..start], &lines[end.min(lines.len())..]].concat()
}

/// Delete lines, then whole compound statements, while `row` still holds. `path` is scratch.
pub fn minimise(comparer: &Comparer, text: &str, row: &Row, path: &Path) -> Result<String, String> {
    let trial = Trial { comparer, path, row, reason: normalised(&row.detail) };
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let mut header = lines.iter().position(|line| line.starts_with("fn ")).unwrap_or(0);

    let mut chunk = ((lines.len() - header) / 2).max(1);
    while chunk >= 1 {
        let (mut i, mut changed) = (header, false);
        while i < lines.len() {
            let candidate = without(&lines, i, i + chunk);
            if !lines[i..lines.len().min(i + chunk)].iter().any(|line| steps_a_loop(line)) && trial.keeps(&candidate)? {
                lines = candidate;
                changed = true;
            } else {
                i += chunk;
            }
        }
        if !changed {
            chunk /= 2;
        }
    }

    // A line ending in `:` with the lines indented under it, and a `while`'s counter before it.
    let mut progress = true;
    while progress {
        progress = false;
        let mut i = header;
        'statements: while i < lines.len() {
            let line = lines[i].clone();
            if line.trim_end().ends_with(':') {
                let under = lines[i + 1..].iter().take_while(|l| !l.trim().is_empty() && indent(l) > indent(&line)).count();
                let end = i + 1 + under;
                let counter = line.trim_start().strip_prefix("while ").and_then(|rest| rest.split_once(" <")).map(|(counter, _)| counter);
                let counted = i > 0 && counter.is_some_and(|c| lines[i - 1].trim_start().starts_with(&format!("let mut {c}:")));
                let print = format!("{}console.print_int(0)", "    ".repeat(indent(&line) / 4));
                let gone = without(&lines, if counted { i - 1 } else { i }, end);
                if trial.keeps(&gone)? {
                    lines = gone;
                    progress = true;
                    continue 'statements;
                }
                let replaced = [&lines[..i], &[print], &lines[end..]].concat();
                if trial.keeps(&replaced)? {
                    lines = replaced;
                    progress = true;
                    continue 'statements;
                }
            }
            i += 1;
        }
        // And single lines again, now that blocks are gone.
        let mut i = header;
        while i < lines.len() {
            let candidate = without(&lines, i, i + 1);
            if !steps_a_loop(&lines[i]) && trial.keeps(&candidate)? {
                lines = candidate;
                progress = true;
            } else {
                i += 1;
            }
        }
    }

    // Then the type declarations nothing names.
    let mut i = 0;
    while i < header && i < lines.len() {
        if lines[i].starts_with("type ") {
            let end = i + 1 + lines[i + 1..].iter().take_while(|l| l.starts_with("    ") || l.trim().is_empty()).count();
            let candidate = without(&lines, i, end);
            if trial.keeps(&candidate)? {
                lines = candidate;
                header -= end - i;
                continue;
            }
        }
        i += 1;
    }
    Ok(lines.join("\n"))
}
