use super::*;

impl Context<'_> {
    pub(super) fn push(&mut self, out: &mut String, text: &str) -> Result<()> {
        if text.len() > self.bytes { return Err(error("function contracts generated statement budget exceeded")); }
        self.bytes -= text.len();
        out.push_str(text);
        Ok(())
    }
    pub(super) fn symbol(&self, id: u32) -> String { format!("{}{id}", if (id as usize) < self.function.params.len() { "p" } else { "v" }) }
    /// `integer`: the comparison this value stands in is between integers, so its literals are too.
    pub(super) fn math(&mut self, out: &mut String, value: &Math, integer: bool) -> Result<()> {
        self.count()?;
        let (symbol, a, b) = match value {
            Math::Literal(n) if integer => {
                if *n > i64::MAX as u64 { return Err(error("function contracts integer literal exceeds the range of I64")); }
                return self.push(out, &format!("({n} : Int)"));
            }
            Math::Literal(n) => return self.push(out, &format!("({n} : Nat)")),
            Math::Int(n) => return self.push(out, &format!("({n} : Int)")),
            // Two's complement over 64 bits, in the forms `omega` reads: `emod` by a literal,
            // `Int.toNat` and the cast of a natural number.
            Math::Cast(to, inner) => {
                if *to != integer { return Err(error("function contracts compare an I64 with an I64, and an unsigned number with an unsigned number")); }
                if *to {
                    self.push(out, "((((")?; self.math(out, inner, false)?;
                    return self.push(out, " : Nat) : Int) + 9223372036854775808) % 18446744073709551616 - 9223372036854775808)");
                }
                self.push(out, "(Int.toNat (")?; self.math(out, inner, true)?;
                return self.push(out, " % 18446744073709551616))");
            }
            Math::Binding(id) | Math::OldBinding(id) => {
                if integer != self.signed.contains(id) { return Err(error("function contracts compare an I64 with an I64, and an unsigned number with an unsigned number")); }
                let name = self.symbol(*id); return self.push(out, &name);
            }
            // I64 division rounds toward zero: Lean's `Int.tdiv` and `Int.tmod`, not `/` and `%`.
            Math::Div(a, b) | Math::Mod(a, b) if integer => {
                self.push(out, if matches!(value, Math::Div(..)) { "(Int.tdiv " } else { "(Int.tmod " })?;
                self.math(out, a, integer)?; self.push(out, " ")?; self.math(out, b, integer)?; return self.push(out, ")");
            }
            Math::Const(_) => return Err(error("a scalar parameter was not substituted in a function contract")),
            Math::Result | Math::Observe { .. } | Math::Field { .. } => return Err(error("function contracts ghost result was not bound to actual return")),
            Math::Add(a, b) => (" + ", a, b), Math::Sub(a, b) => (" - ", a, b), Math::Mul(a, b) => (" * ", a, b),
            Math::Div(a, b) => (" / ", a, b), Math::Mod(a, b) => (" % ", a, b),
        };
        self.push(out, "(")?; self.math(out, a, integer)?; self.push(out, symbol)?; self.math(out, b, integer)?; self.push(out, ")")
    }
    fn prop(&mut self, out: &mut String, value: &Prop, compact: bool) -> Result<()> {
        self.count()?;
        match value {
            Prop::Bool(b) => self.push(out, if *b { "True" } else { "False" }),
            Prop::Truth(m) => { self.push(out, "(")?; self.math(out, m, false)?; self.push(out, if compact { " = 1)" } else { " = (1 : Nat))" }) }
            Prop::Compare(op, a, b) => {
                let integer = self.is_integer(a) || self.is_integer(b);
                self.push(out, "(")?; self.math(out, a, integer)?; self.push(out, " ")?; self.push(out, op)?; self.push(out, " ")?; self.math(out, b, integer)?; self.push(out, ")")
            }
            Prop::Not(inner) => { self.push(out, "(¬ ")?; self.prop(out, inner, compact)?; self.push(out, ")") }
            Prop::Binary(op, a, b) => { self.push(out, "(")?; self.prop(out, a, compact)?; self.push(out, " ")?; self.push(out, op)?; self.push(out, " ")?; self.prop(out, b, compact)?; self.push(out, ")") }
        }
    }
    // These proofs depend only on the operands. Render without context even
    // at a call site. The kernel still checks the complete conclusion.
    fn independent(&self, goal: &Prop) -> Option<&'static str> {
        match goal {
            Prop::Compare("≤", left, right @ Math::Add(base, _))
                if left == base.as_ref() && !self.is_integer(right) =>
                Some("Nat.le_add_right _ _"),
            Prop::Compare("≤", Math::Literal(0), right) if !self.is_integer(right) =>
                Some("Nat.zero_le _"),
            Prop::Bool(true) => Some("True.intro"),
            Prop::Compare("=", left, right) if left == right =>
                Some("Eq.refl _"),
            Prop::Compare("≤" | "≥", left, right) if left == right =>
                Some(if self.is_integer(left) {
                    "Int.le_refl _"
                } else {
                    "Nat.le_refl _"
                }),
            _ => None,
        }
    }

    // General path. Keep all branch conditions, even ones independent of the
    // conclusion, and their transitive dependencies. They can prove that the
    // current point is unreachable.
    fn related(names: &mut BTreeSet<u32>, hypotheses: &[(&Prop, bool)],
        total: impl Fn(u32, &Math) -> bool) -> Vec<bool> {
        let mut facts_by_variable = BTreeMap::<u32, Vec<usize>>::new();
        let mut selected = vec![false; hypotheses.len()];
        let mut variables = Vec::with_capacity(selected.len());
        for (index, &(fact, guard)) in hypotheses.iter().enumerate() {
            let mut used = Vec::new();
            fact.variables(&mut used);
            // Even a name absent from the goal may establish that the
            // point is unreachable. Reuse this walk of the guard, instead
            // of retaining a growing vector of names in every obligation.
            if guard {
                names.extend(used.iter().copied());
            }
            selected[index] = used.is_empty();
            for &name in &used {
                facts_by_variable.entry(name).or_default().push(index);
            }
            variables.push(Some(used));
        }
        let mut pending: Vec<_> = names.iter().copied().collect();
        while let Some(name) = pending.pop() {
            for &index in facts_by_variable.get(&name).into_iter().flatten() {
                let Some(used) = variables[index].take() else { continue };
                // A sole occurrence of x, defining x = e over Nat, can
                // always be satisfied by choosing e. Avoid pulling it back
                // into a proof about an operand of e. Count *occurrences*
                // to keep self-references. Never discard a guard or a goal
                // binder. Take the list once, even for a wide expression.
                if let (Prop::Compare("=", Math::Binding(id), rhs), false) = hypotheses[index]
                    && !names.contains(id) && facts_by_variable.get(id).is_some_and(|uses| uses.len() == 1)
                    && total(*id, rhs) {
                    continue;
                }
                selected[index] = true;
                for dependency in used {
                    if names.insert(dependency) {
                        pending.push(dependency);
                    }
                }
            }
        }
        selected
    }

    /// Keep only original hypotheses. Dropping one can only make the theorem
    /// harder to prove. Preserve the binders of every retained premise.
    pub(super) fn sequent(&mut self, obligation: &Obligation, premises: &[(&Prop, bool)]) -> Result<(String, Closing)> {
        let goal = &obligation.goal;
        let mut names = BTreeSet::new();
        let mut found = Vec::new();
        goal.variables(&mut found);
        names.extend(found.drain(..));
        let reduced;
        let trim = matches!(obligation.kind, Kind::Body | Kind::Call { .. });
        let direct = self.independent(goal);
        let subset = if !trim {
            None
        } else if direct.is_some() {
            Some(&[][..])
        } else if let Some(i) = premises.iter().position(|&(fact, _)| fact == goal) {
            Some(&premises[i..=i])
        } else if let Some(mask) = super::support::select(goal, premises, &self.signed) {
            reduced = premises.iter().enumerate()
                .filter_map(|(i, &pair)| (mask & (1 << i) != 0).then_some(pair))
                .collect::<Vec<_>>();
            Some(reduced.as_slice())
        } else {
            None
        };
        let (hypotheses, selected) = match subset {
            Some(facts) => {
                for &(fact, _) in facts { fact.variables(&mut found); }
                names.extend(found);
                (facts, None)
            }
            None => {
                let total = |id, rhs: &Math| trim && !self.signed.contains(&id) && !self.is_integer(rhs);
                (premises, Some(Self::related(&mut names, premises, total)))
            }
        };
        let mut discriminants = BTreeMap::new();
        zero_discriminants(&obligation.goal, &mut discriminants);
        let mut emitted = std::collections::HashSet::new();
        let mut facts = Vec::with_capacity(hypotheses.len());
        for (index, &(fact, _)) in hypotheses.iter().enumerate() {
            if selected.as_ref().is_none_or(|keep| keep[index]) && emitted.insert(fact) {
                zero_discriminants(fact, &mut discriminants);
                facts.push(fact);
            }
        }
        let joined = if trim && matches!(goal, Prop::Compare(..)) && names.is_disjoint(&self.signed) {
            joins::tactic(names.len(), &facts)
        } else { None };
        // Long branch chains repeat the same binders in every subsequent
        // overflow check. Group the Nat binders and let the guard type its 1.
        let compact = joined.is_some();
        let mut out = String::new();
        if compact {
            self.push(&mut out, "∀")?;
            for name in &names { self.push(&mut out, &format!(" {}", self.symbol(*name)))?; }
            self.push(&mut out, " : Nat, ")?;
        } else if !names.is_empty() {
            self.push(&mut out, "∀ ")?;
            for name in &names { let text = format!("({} : {}) ", self.symbol(*name), if self.signed.contains(name) { "Int" } else { "Nat" }); self.push(&mut out, &text)?; }
            self.push(&mut out, ", ")?;
        }
        for fact in facts {
            self.prop(&mut out, fact, compact)?;
            self.push(&mut out, " → ")?;
        }
        self.prop(&mut out, goal, compact)?;
        if let Some(term) = direct { return Ok((out, Closing::Direct(term))); }
        let split = discriminants.into_iter()
            .filter(|(id, count)| *count >= 2 && !self.signed.contains(id))
            .map(|(id, count)| (count, self.symbol(id)))
            .max()
            .map(|(_, tag)| {
                let binders = names.iter().map(|id| self.symbol(*id)).collect::<Vec<_>>().join(" ");
                (binders, format!("solve | by_cases h : {tag} = 0 <;> simp_all"))
            });
        let closing = match (joined, split) {
            (Some(proof), split) => {
                // A repeated test may correlate the arms. Preserve the tag
                // split and the ordinary closer if independent bounds fail.
                let cases = split.map_or_else(String::new, |(binders, cases)| format!(" | (intro {binders}; intros; {cases})"));
                Closing::Joined(format!("(first | {proof}{cases} | {CLOSE})"))
            }
            (None, Some((binders, cases))) => Closing::Split(format!("  intro {binders}\n  intros\n  first\n  | with_reducible assumption\n  | {cases}\n  | witchy_inline_omega\n")),
            (None, None) => Closing::Auto,
        };
        Ok((out, closing))
    }
}

fn zero_discriminants(prop: &Prop, counts: &mut BTreeMap<u32, usize>) {
    match prop {
        Prop::Compare("=" | "≠", Math::Binding(id), Math::Literal(0)) => {
            *counts.entry(*id).or_default() += 1;
        }
        Prop::Binary(_, left, right) => {
            zero_discriminants(left, counts);
            zero_discriminants(right, counts);
        }
        Prop::Not(inner) => zero_discriminants(inner, counts),
        _ => {}
    }
}

#[cfg(test)]
#[test]
fn a_discarded_definition_must_be_a_leaf_and_have_a_solution_for_every_input() {
    use Math::{Add, Binding as V, Literal as N, Mod};
    use Prop::Compare as C;
    let leaf = C("=", V(1), Mod(V(0).into(), N(4).into()));
    let recurrence = C("=", V(2), Add(V(2).into(), V(0).into()));
    let bound = C("≤", V(1), N(2));
    let guarded = C("=", V(3), N(1));
    let mut names = BTreeSet::from([0]);
    let facts = [(&leaf, false), (&recurrence, false), (&guarded, true)];
    assert_eq!(Context::related(&mut names, &facts, |_, _| true), [false, true, true]);
    assert_eq!(names, BTreeSet::from([0, 2, 3]));
    // A coercion might not have a solution. A separate bound can
    // constrain the operands even when the target is absent from the goal.
    for (target, total, guard, restricted) in [
        (0, false, false, false), (0, true, true, false),
        (1, true, false, false), (0, true, false, true),
    ] {
        let mut names = BTreeSet::from([target]);
        let mut facts = vec![(&leaf, guard)];
        if restricted { facts.push((&bound, false)); }
        assert!(Context::related(&mut names, &facts, |_, _| total).iter().all(|v| *v));
        assert_eq!(names, BTreeSet::from([0, 1]));
    }
}
