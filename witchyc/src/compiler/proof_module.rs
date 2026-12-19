//! One emitter for current proofs and a single separately audited body theorem.
use super::{proof::{Goal, AUDIT, IMPORTS, REQUEST_BYTES}, proof_body::BodyKey};
use crate::diagnostic::Diagnostic;
type Result<T> = std::result::Result<T, Diagnostic>;
fn error() -> Diagnostic { Diagnostic::new("W0402", 0..0, "invalid private proof module plan") }
#[derive(Clone, Copy)]
pub(super) enum Namespace<'a> { Current, Body(&'a BodyKey) }
impl Namespace<'_> {
    pub(super) fn name(&self) -> String {
        match self { Self::Current => "WitchyScalar".into(), Self::Body(key) => format!("WitchyBody_{}", key.as_str()) }
    }
}
pub(super) struct Emitted { pub text: String, entries: Vec<String>, namespace: String }

pub(super) const RING_START: &str = "/- witchy-ring-start -/";
pub(super) const RING_END: &str = "/- witchy-ring-end -/";

// This is the only source classification that changes the emitted
// standalone request. The key memo must agree with this selection.
pub(super) fn memory_body(goal: &Goal) -> bool {
    goal.source.as_ref().is_some_and(|s| s.memory && s.kind == "function_body")
}

pub(super) fn sizing_marker() -> String { "M".repeat(112) }

#[derive(Clone, Copy)]
enum RingSupport { Unused, Include, Install, Staged { deferred: bool }, Omit }

fn utf8_support(goals: &[&Goal]) -> Result<Option<&'static str>> {
    const UTF8: &str = include_str!("../../proof/Witchy/Utf8.lean");
    const PREDICATES_END: &str = "-- Proof requests that only name the predicates use the declarations above.\n";
    let mut needs_predicates = false;
    for source in goals.iter().flat_map(|goal| [Some(goal.statement.as_str()), goal.prover.as_deref()]).flatten() {
        for (at, prefix) in source.match_indices("Witchy.Utf8.") {
            let reference = &source[at + prefix.len()..];
            let identifier = reference.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '\'' | '.'))).next();
            match identifier {
                Some("Continuation" | "ValidCells") => needs_predicates = true,
                _ => {
                    let all = UTF8.strip_prefix("import Init\n").and_then(|source| source.strip_suffix("end Witchy.Utf8\n")).ok_or_else(error)?;
                    return Ok(Some(all));
                }
            }
        }
    }
    if !needs_predicates { return Ok(None); }
    let (predicates, _) = UTF8.strip_prefix("import Init\n").and_then(|source| source.split_once(PREDICATES_END)).ok_or_else(error)?;
    Ok(Some(predicates))
}
impl Emitted {
    fn audit(&self, marker: &str) -> Result<String> {
        if marker.is_empty() || marker.len() > 512 || !marker.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':') { return Err(error()); }
        let audit = if self.namespace == "WitchyScalar" { AUDIT.into() }
            else { AUDIT.replace("`WitchyScalar", &format!("`{}", self.namespace)) };
        Ok(audit.replace("__GOALS__", &self.entries.join(", ")).replace("__MARKER__", marker))
    }

    pub(super) fn audited(mut self, marker: &str) -> Result<String> {
        let audit = self.audit(marker)?;
        self.text.push_str(&audit);
        Ok(self.text)
    }
}
pub(super) fn emit(namespace: Namespace<'_>, goals: &[&Goal], application: Option<(usize, &BodyKey)>) -> Result<Emitted> {
    emit_within(REQUEST_BYTES, namespace, goals, application)
}
/// `emit` for a request that may be `limit` bytes.
pub(super) fn emit_within(limit: usize, namespace: Namespace<'_>, goals: &[&Goal], application: Option<(usize, &BodyKey)>) -> Result<Emitted> {
    if !goals.iter().any(|goal| goal.prover.as_deref().is_some_and(|tactic| tactic.contains(RING_START))) {
        return emit_with_support(namespace, goals, application, RingSupport::Unused);
    }
    let module = emit_with_support(namespace, goals, application, RingSupport::Include)?;
    // The fast tactic is optional. Keep the former proof when its support
    // would make a request too large, including a single unsplittable goal.
    if module.text.len() + module.audit(&sizing_marker())?.len() > limit {
        return emit_with_support(namespace, goals, application, RingSupport::Omit);
    }
    Ok(module)
}

fn emit_with_support(
    namespace: Namespace<'_>, goals: &[&Goal], application: Option<(usize, &BodyKey)>,
    ring_support: RingSupport,
) -> Result<Emitted> {
    let name = namespace.name();
    if let Some((index, _)) = application {
        if !matches!(namespace, Namespace::Current) || !goals.get(index).is_some_and(|goal| goal.source.as_ref().is_some_and(|s| s.record && s.kind == "function_body")) { return Err(error()); }
    }
    let prelude = include_str!("proof_prelude.lean.in");
    if prelude.matches("namespace WitchyScalar\n").count() != 1 || AUDIT.matches("`WitchyScalar").count() != 1 { return Err(error()); }
    let mut text = String::from(IMPORTS);
    if matches!(ring_support, RingSupport::Staged { .. }) {
        let (required, _) = prelude.split_once("-- Whether a hypothesis").ok_or_else(error)?;
        text.push_str(required);
        text.push_str("set_option linter.unusedVariables false\n");
    } else if matches!(namespace, Namespace::Current) {
        text.push_str(prelude);
    } else {
        text.push_str(&prelude.replace("namespace WitchyScalar\n", &format!("namespace {name}\n")));
    }
    if let Some(utf8) = utf8_support(goals)? {
        text.push_str(&format!("end {name}\n"));
        text.push_str(utf8);
        text.push_str("end Witchy.Utf8\n");
        text.push_str(&format!("namespace {name}\n"));
    }

    if matches!(ring_support, RingSupport::Include | RingSupport::Install) {
        let ring = include_str!("../../proof/Witchy/Ring.lean");
        text.push_str(&format!("end {name}\n"));
        text.push_str(ring.strip_prefix("import Lean\n").ok_or_else(error)?);
        if matches!(ring_support, RingSupport::Install) {
            text.push_str(include_str!("proof_ring_parametric.lean.in"));
        }
        text.push_str(&format!("namespace {name}\n"));
    }

    let mut entries = Vec::new();
    for (index, goal) in goals.iter().enumerate() {
        text.push_str(&format!("def expected_{index} : Prop := {}\ntheorem goal_{index} : expected_{index} := by\n  unfold expected_{index}\n", goal.statement));
        if let Some((_, key)) = application.filter(|(slot, _)| *slot == index) {
            text.push_str(&format!("  exact WitchyBody_{}.goal_0\n", key.as_str()));
        } else if let Some(prover) = &goal.prover {
            let mut rest = prover.as_str();
            if matches!(ring_support, RingSupport::Omit) {
                while let Some((before, optional)) = rest.split_once(RING_START) {
                    text.push_str(before);
                    rest = optional.split_once(RING_END).ok_or_else(error)?.1;
                }
            }
            if matches!(ring_support, RingSupport::Include | RingSupport::Staged { .. })
                && rest.contains(RING_START)
                && memory_body(goal)
            {
                // The candidate must close the whole current goal. Shape
                // mismatches fall through to the generated proof script.
                text.push_str("  first\n");
                let parametric = matches!(ring_support, RingSupport::Staged { .. })
                    .then_some((include_str!("proof_ring_apply.lean.in"), true));
                let fallbacks = [(include_str!("proof_ring_direct.lean.in"), true), (rest, false)];
                let deferred = matches!(ring_support, RingSupport::Staged { deferred: true })
                    && rest.chars().all(|c| c == '\n' || !c.is_control());
                let mut deferred_text = String::new();
                for (index, (script, complete)) in parametric.into_iter().chain(fallbacks).enumerate() {
                    let text = if deferred && index > 0 { &mut deferred_text } else { &mut text };
                    text.push_str("  |\n");
                    for line in script.lines() {
                        text.push_str("  ");
                        text.push_str(line);
                        text.push('\n');
                    }
                    if complete { text.push_str("    done\n"); }
                }
                if deferred {
                    // Keep the fallback within this theorem's diagnostic range.
                    let encoded = deferred_text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
                    text.push_str(&format!("  | run_tac do\n    let source := \"first\\n{encoded}\"\n    match Lean.Parser.runParserCategory (← Lean.getEnv) `tactic source with\n    | .ok syntaxTree => Lean.Elab.Tactic.evalTactic syntaxTree\n    | .error message => Lean.throwError message\n"));
                }
            } else {
                text.push_str(rest);
            }
        }
        else if goal.statement=="True" { text.push_str("  exact True.intro\n"); }
        else { text.push_str("  intros\n  first | with_reducible assumption | witchy_inline_omega | assumption | simp_all\n"); }
        entries.push(format!("(`{name}.goal_{index}, `{name}.expected_{index})"));
    }
    text.push_str(&format!("end {name}\n"));
    Ok(Emitted { text, entries, namespace: name })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_ring_tactic_does_not_expand_an_already_full_request() {
        let marker = sizing_marker();
        let mut goal = Goal {
            source_name: "ordinary".into(), statement: "True".into(), nodes: 1,
            source: None, prover: Some("  exact True.intro\n".into()),
        };
        let initial = emit(Namespace::Current, &[&goal], None).unwrap().audited(&marker).unwrap();
        goal.prover.as_mut().unwrap().push_str(&format!("/-{}-/\n", " ".repeat(REQUEST_BYTES - initial.len() - 6)));
        let mut proposed = goal.clone();
        proposed.prover.as_mut().unwrap().insert_str(0, &format!("{RING_START}  skip\n{RING_END}"));
        let former = emit(Namespace::Current, &[&goal], None).unwrap().audited(&marker).unwrap();
        let selected = emit(Namespace::Current, &[&proposed], None).unwrap().audited(&marker).unwrap();
        assert!(former.len() <= REQUEST_BYTES);
        assert_eq!(selected, former);
    }
    #[test]
    fn default_bytes_and_scoped_auditor_are_preserved() {
        let goal = Goal { source_name:"unused".into(), statement:"True".into(), nodes:1, source:None, prover:None };
        let module = emit(Namespace::Current, &[&goal], None).unwrap();
        let expected = format!("{}{}def expected_0 : Prop := True\ntheorem goal_0 : expected_0 := by\n  unfold expected_0\n  exact True.intro\nend WitchyScalar\n", IMPORTS, include_str!("proof_prelude.lean.in"));
        assert_eq!(module.text, expected);
        assert_eq!(module.audited("TEST:1").unwrap(), expected + &AUDIT.replace("__GOALS__", "(`WitchyScalar.goal_0, `WitchyScalar.expected_0)").replace("__MARKER__", "TEST:1"));
        let key = BodyKey::parse(&"1".repeat(64)).unwrap();
        let body = emit(Namespace::Body(&key), &[&goal], None).unwrap().audited("BODY:1").unwrap();
        assert!(!body.contains("WitchyScalar")); assert!(body.contains(&format!("(`WitchyBody_{}.goal_0", key.as_str())));
        assert!(emit(Namespace::Current, &[&goal], Some((0,&key))).is_err());
    }

    #[test]
    fn utf8_predicate_only_requests_omit_unused_proofs() {
        let mut goal = Goal { source_name: "valid".into(),
            statement: "∀ cells, Witchy.Utf8.ValidCells cells 0 0".into(),
            nodes: 1, source: None, prover: None };
        let text = emit(Namespace::Current, &[&goal], None).unwrap().text;
        assert!(text.contains("@[simp] theorem validCells_empty"));
        assert!(!text.contains("theorem ValidCells.asciiRange"));
        goal.prover = Some("  exact Witchy.Utf8.ValidCells.asciiRange\n".into());
        let text = emit(Namespace::Current, &[&goal], None).unwrap().text;
        assert!(text.contains("theorem ValidCells.asciiRange"));
    }
}

pub(super) fn stage_ring_support(key: &BodyKey, marker: &str) -> Result<String> {
    let witness = Goal { source_name: "ring_support".into(), statement: "True".into(), nodes: 1, source: None, prover: None };
    emit_with_support(Namespace::Body(key), &[&witness], None, RingSupport::Install)?.audited(marker)
}

pub(super) fn emit_staged_ring(goals: &[&Goal]) -> Result<Option<Emitted>> {
    if !goals.iter().any(|goal| goal.prover.as_deref().is_some_and(|proof| proof.contains(RING_START)))
        || utf8_support(goals)?.is_some() {
        return Ok(None);
    }
    for deferred in [true, false] {
        let module = emit_with_support(Namespace::Current, goals, None, RingSupport::Staged { deferred })?;
        if module.text.len() + module.audit(&sizing_marker())?.len() <= REQUEST_BYTES {
            return Ok(Some(module));
        }
    }
    Ok(None)
}
