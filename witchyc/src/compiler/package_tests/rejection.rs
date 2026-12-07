//! Admit a negative consumer example under the package's reviewed inputs.

use super::{check_native_production, files, origin, quoted, source_identity};
use std::{fmt, path::{Component, Path}};

pub struct NativeTestRejection<'a> {
    pub entry: &'a str,
    pub expect: &'a str,
    pub lemma: Option<&'a str>,
}

pub(super) struct RefusalReport<'a> {
    request: &'a NativeTestRejection<'a>,
    pub(super) matched: bool,
    diagnostics: Vec<String>,
}

impl fmt::Display for RefusalReport<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { request, matched, diagnostics } = self;
        let status = if *matched { "expected_refusal" } else { "mismatch" };
        let lemma = request.lemma.map_or_else(|| "null".into(), quoted);
        let diagnostics = diagnostics.iter().map(|line| quoted(line)).collect::<Vec<_>>().join(",");
        write!(out, "{{\"status\":\"{status}\",\"entry\":{},\"expected\":{},\"lemma\":{lemma},\"guest_invocations\":0,\"published\":false,\"diagnostics\":[{diagnostics}]}}",
            quoted(request.entry), quoted(request.expect))
    }
}

impl NativeTestRejection<'_> {
    pub(super) fn check<'a>(
        &'a self,
        suite: &Path,
        checkouts: &super::LocalTestCheckouts,
        releases: Option<&[(String, String)]>,
    ) -> Result<RefusalReport<'a>, String> {
        let (code, line, column) = expected_site(self.expect, self.lemma)
            .ok_or("supply an exact --expect CODE@LINE:COLUMN; --lemma requires W0402")?;
        let relative = Path::new(self.entry);
        if !relative.starts_with("tests/reject")
            || relative.extension().is_none_or(|ext| ext != "wy")
            || relative.components().any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err("reject selects a source below tests/reject".into());
        }

        let suite = source_identity(suite)?;
        let root = suite.parent().ok_or("package tests need a project directory")?;
        let read = || origin::read_rejection(root, relative);
        let bytes = read()?;
        let entry = root.join(relative);
        let read_bundle = || files::BuildInput::read_test_consumer(&entry, &suite, root, &checkouts.combined);
        let snapshot = read_bundle()?;
        checkouts.tests.check_policy_snapshot(&snapshot)?;
        if !snapshot.parts.iter().any(|part| part.identity == entry && part.raw.as_bytes() == bytes) {
            return Err("rejection input changed during reading".into());
        }
        if snapshot.parts.iter().any(|part| {
            part.identity != entry && part.local()
                && (part.identity == suite || part.identity.starts_with(root.join("tests")))
        }) {
            return Err("a consumer rejection cannot import package test members".into());
        }

        let (result, notes) = super::super::compiler_session::capture_diagnostics(|| {
            check_native_production(&suite, &snapshot, false, None, releases, None)
        });
        if bytes != read()? || snapshot != read_bundle()? {
            return Err("rejection input changed during checking".into());
        }

        let failures = result.as_ref().err().map(String::as_str).unwrap_or_default();
        let diagnostics: Vec<_> = failures.lines().filter(|line| primary_diagnostic(line)).collect();
        let expected_prefix = format!("{}:{line}:{column}: {code}", entry.display());
        let at_site = matches!(&diagnostics[..], [one] if one.strip_prefix(&expected_prefix)
            .and_then(|after| after.split_once(": "))
            .is_some_and(|(suffix, _)| suffix.is_empty() || suffix.strip_prefix(' ').is_some_and(byte_range)));
        let mut proof = notes.lines().filter(|line| line.starts_with("proof failed:"));
        let named_lemma = self.lemma.map(|name| format!("proof failed: lemma `{name}`"));
        let matched = result.is_err() && at_site && proof.next() == named_lemma.as_deref() && proof.next().is_none();
        let prefix = format!("{}/", root.display());
        let diagnostics = diagnostics.into_iter().map(|line| line.replace(&prefix, "")).collect();
        Ok(RefusalReport { request: self, matched, diagnostics })
    }
}

fn diagnostic_code(bytes: &[u8]) -> bool {
    matches!(bytes, [b'W', rest @ ..] if rest.len() == 4 && rest.iter().all(u8::is_ascii_digit))
}

fn byte_range(value: &str) -> bool {
    value.split_once("..").is_some_and(|(start, end)| [start, end].into_iter()
        .all(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())))
}

fn primary_diagnostic(line: &str) -> bool {
    line.split(": ").any(|field| {
        let (code, offset) = field.split_once(' ').map_or((field, None), |(code, offset)| (code, Some(offset)));
        diagnostic_code(code.as_bytes()) && offset.is_none_or(byte_range)
    })
}

fn expected_site<'a>(expected: &'a str, lemma: Option<&str>) -> Option<(&'a str, &'a str, &'a str)> {
    let (code, position) = expected.split_once('@')?;
    let (line, column) = position.split_once(':')?;
    let coordinate = |value: &str| {
        matches!(value.as_bytes(), [first, rest @ ..] if matches!(first, b'1'..=b'9') && rest.iter().all(u8::is_ascii_digit))
    };
    (diagnostic_code(code.as_bytes()) && coordinate(line) && coordinate(column)
        && (lemma.is_none() || code == "W0402")).then_some((code, line, column))
}
