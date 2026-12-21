//! Size relations are scoped to the declaration or a static arm. For
//! definedness, try the interval test first. If it cannot decide, exclude
//! a counterexample by integer-preserving elimination. Failure to derive
//! a contradiction is never evidence for an operation.
use super::{Domain, Form, Value, compare, number, refine};

#[derive(Clone, Default)]
pub(crate) struct Domains {
    pub(crate) ranges: Vec<Domain>,
    pub(super) facts: Vec<(Form, &'static str, Form)>,
}

fn opposite(op: &str) -> &'static str {
    match op {
        "==" => "!=", "!=" => "==", "<" => ">=", "<=" => ">", ">" => "<=", ">=" => "<",
        _ => unreachable!("size relation"),
    }
}

impl Domains {
    pub(crate) fn new(ranges: Vec<Domain>) -> Self { Self { ranges, facts: vec![] } }

    pub(crate) fn entails(&self, x: &Form, op: &'static str, y: &Form) -> Option<bool> {
        // Exclude each strict counterexample independently. A disequality
        // premise may be used directly even if its interval hull has a hole.
        if op == "==" { return Some(self.entails(x, "<=", y)? && self.entails(y, "<=", x)?); }
        if op == "!=" && self.facts.iter().any(|(a,test,b)| *test == "!=" &&
            ((a == x && b == y) || (a == y && b == x))) { return Some(true); }
        self.clone().assume(x, op, y, false).map(|possible| !possible)
    }

    // Diagnostic only. Failure to prove a relation does not guarantee a
    // counterexample. Check every recorded fact before showing values.
    pub(crate) fn counterexample(&self, x: &Form, op: &'static str, y: &Form) -> Option<(u64, u64)> {
        let mut allowed = self.clone();
        if !allowed.assume(x, op, y, false)? { return None; }
        let mut point: Vec<u64> = allowed.ranges.iter().map(|d| d.lo).collect();
        let check = |point: &[u64]| {
            let eval = |t: &Form| t.at(|i, _| point[i]);
            for (a, test, b) in &allowed.facts {
                if !compare(eval(a)?, test, eval(b)?) { return None; }
            }
            let (a,b) = (eval(x)?,eval(y)?);
            (!compare(a,op,b)).then_some((a,b))
        };
        if let Some(pair) = check(&point) { return Some(pair); }
        for (i,d) in allowed.ranges.iter().enumerate() {
            if d.lo == d.hi { continue; }
            for value in [d.lo + 1, d.hi] {
                point[i] = value;
                if let Some(pair) = check(&point) { return Some(pair); }
            }
            point[i] = d.lo;
        }
        None
    }

    pub(in crate::parser::const_generics) fn admits(&self, args: &[Value]) -> bool {
        let eval = |t: &Form| t.at(|slot, _| number(args[slot]));
        self.facts.iter().all(|(x, op, y)| {
            matches!((eval(x), eval(y)), (Some(a), Some(b)) if compare(a, op, b))
        })
    }

    pub(crate) fn assume(&mut self, x: &Form, op: &'static str, y: &Form, yes: bool) -> Option<bool> {
        let op = if yes { op } else { opposite(op) };
        // Relational premises may already exclude an endpoint where a
        // term is undefined. Only run the interval search on a full box.
        let mut slots = x.factors.keys().chain(y.factors.keys());
        let interval = !slots.next().is_some_and(|first| slots.any(|s| s != first))
            && [x, y].iter().all(|t| t.extreme(self, true).is_some() && t.extreme(self, false).is_some());
        if interval && !refine(x, op, y, true, &mut self.ranges) { return Some(false); }
        if op == "!=" || !interval {
            if self.ranges.len() > 64 || self.facts.len() == 128 { return None; }
            self.facts.push((x.clone(), op, y.clone()));
        }
        if self.facts.is_empty() { return Some(true); }
        if self.inconsistent(None)? { return Some(false); }
        // A new equality can close the last hole left by a disequality,
        // including at an interior point of its interval. To refute the
        // domain it suffices to rule out both strict orderings of one
        // disequal pair. Other holes may conservatively remain unknown.
        for (left, test, right) in &self.facts {
            if *test == "!=" && self.inconsistent(Some((left, right)))?
                && self.inconsistent(Some((right, left)))? { return Some(false); }
        }
        Some(true)
    }

    pub(super) fn excludes_overflow(&self, term: &Form, upper: bool) -> Option<bool> {
        if self.facts.is_empty() { return Some(false); }
        let zero = Form::default();
        let max = Form::literal(u64::MAX);
        self.inconsistent(Some(if upper { (&max, term) } else { (term, &zero) }))
    }

    pub(super) fn equalities(&self, rows: &mut Vec<Vec<i128>>) -> Option<()> {
        for (l, op, r) in &self.facts {
            if *op == "==" { rows.push(row(self.ranges.len(), l, r, false)?); }
        }
        Some(())
    }

    // A row stores sum(a[i] * x[i]) <= b, with b in the last column.
    // Add the strict negation of the requested bound. Ignoring a disequality
    // here only enlarges the domain. The concrete check retains it.
    fn inconsistent(&self, counterexample: Option<(&Form, &Form)>) -> Option<bool> {
        let n = self.ranges.len();
        let mut rows = Vec::new();
        for (i, d) in self.ranges.iter().enumerate() {
            let mut lo = vec![0; n + 1];
            lo[i] = -1;
            lo[n] = -i128::from(d.lo);
            let mut hi = vec![0; n + 1];
            hi[i] = 1;
            hi[n] = i128::from(d.hi);
            rows.push(lo);
            rows.push(hi);
        }
        for (x, op, y) in &self.facts {
            if matches!(*op, "<" | "<=" | "==") { rows.push(row(n, x, y, *op == "<")?); }
            if matches!(*op, ">" | ">=" | "==") { rows.push(row(n, y, x, *op == ">")?); }
        }
        if let Some((x, y)) = counterexample { rows.push(row(n, x, y, true)?); }
        eliminate(rows, n)
    }
}

fn row(n: usize, x: &Form, y: &Form, strict: bool) -> Option<Vec<i128>> {
    let mut row = vec![0; n + 1];
    row[n] = y.base.checked_sub(x.base)?.checked_sub(i128::from(strict))?;
    for (&i, &k) in &x.factors { row[i] = k; }
    for (&i, &k) in &y.factors { row[i] = row[i].checked_sub(k)?; }
    Some(row)
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 { (a, b) = (b, a % b); }
    a
}

fn eliminate(rows: Vec<Vec<i128>>, n: usize) -> Option<bool> {
    reduce(rows, n, #[cfg(test)] None)
}

fn reduce(mut rows: Vec<Vec<i128>>, n: usize, #[cfg(test)] mut trace: Option<&mut evidence::Trace>) -> Option<bool> {
    let mut work = 8192usize;
    for i in 0..=n {
        let mut pos = Vec::new();
        let mut neg = Vec::new();
        let mut rest = Vec::new();
        for mut r in rows {
            let mut divisor = 0;
            for &a in &r[i..n] { divisor = gcd(divisor, a.checked_abs()?); }
            if divisor == 0 {
                if r[n] < 0 {
                    #[cfg(test)]
                    if let Some(log) = &mut trace { log.finish(&r); }
                    return Some(true);
                }
                continue;
            }
            // Coefficients have this common divisor and variables are
            // integral. Rounding the right side down preserves the row.
            if divisor > 1 {
                #[cfg(test)]
                if let Some(log) = &mut trace { log.divide(&r, divisor); }
                for v in &mut r[i..] { *v = v.div_euclid(divisor); }
            }
            if r[i] > 0 { pos.push(r); }
            else if r[i] < 0 { neg.push(r); }
            else { rest.push(r); }
        }
        let pairs = pos.len().checked_mul(neg.len())?;
        work = work.checked_sub(pairs)?;
        if rest.len() + pairs > 1024 { return None; }
        for upper in &pos {
            for lower in &neg {
                let g = gcd(upper[i], -lower[i]);
                let (a, b) = (-lower[i] / g, upper[i] / g);
                let mut result = vec![0; n + 1];
                for j in i + 1..=n {
                    result[j] = a.checked_mul(upper[j])?.checked_add(b.checked_mul(lower[j])?)?;
                }
                #[cfg(test)]
                if let Some(log) = &mut trace { log.add(upper, lower, a, b, &result); }
                rest.push(result);
            }
        }
        rows = rest;
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_feasible_integer_point_is_eliminated() {
        let mut inequalities = Vec::new();
        for a in -2..=2 {
            for b in -2..=2 {
                for c in [-3, 0, 4] {
                    inequalities.push(vec![a, b, c]);
                }
            }
        }
        for one in &inequalities {
            for two in &inequalities {
                let feasible = (0..=4).any(|x| (0..=4).any(|y| {
                    [one, two].iter().all(|r| r[0] * x + r[1] * y <= r[2])
                }));
                let rows = vec![one.clone(), two.clone(), vec![-1,0,0], vec![1,0,4], vec![0,-1,0], vec![0,1,4]];
                if eliminate(rows, 2).unwrap() {
                    assert!(!feasible, "{one:?} and {two:?}");
                }
            }
        }
    }

    #[test]
    fn reported_size_operands_obey_the_premises_and_violate_the_obligation() {
        let slot = |i| Form { base: 0, factors: std::collections::BTreeMap::from([(i,1)]) };
        let (a,b) = (slot(0),slot(1));
        let ops = ["<", "<=", "==", "!=", ">=", ">"];
        for premise in ops {
            let mut env = Domains::new(vec![super::super::Domain { lo: 1, hi: 4 }; 2]);
            assert_eq!(env.assume(&a, premise, &b, true), Some(true));
            for required in ops {
                if let Some((x,y)) = env.counterexample(&a,required,&b) {
                    assert!((1..=4).contains(&x) && (1..=4).contains(&y));
                    assert!(compare(x,premise,y) && !compare(x,required,y));
                }
            }
            assert!(env.counterexample(&a, premise, &b).is_none());
        }
    }

    #[test]
    fn proof_budget_exhaustion_does_not_establish_a_bound() {
        let rows = (0..80).map(|i| vec![if i % 2 == 0 {1} else {-1}, 0]).collect();
        assert_eq!(eliminate(rows, 1), None);
        assert_eq!(eliminate(vec![vec![i128::MIN, 0]], 1), None);
    }
}


#[cfg(test)]
mod evidence {
    // The offline grid alone requests this trace. Do not instantiate a
    // second solver or ask the ordinary compiler to store derivations.
    pub(super) struct Trace {
        steps: Vec<(Vec<i128>, String)>,
        contradiction: Option<String>,
    }

    impl Trace {
        fn step(&self, row: &[i128]) -> &str {
            &self.steps.iter().rev().find(|(r, _)| r == row).unwrap().1
        }

        pub(super) fn divide(&mut self, row: &[i128], d: i128) {
            let out: Vec<_> = row.iter().map(|x| x.div_euclid(d)).collect();
            let coefficients = out[..out.len()-1].iter().map(i128::to_string).collect::<Vec<_>>().join(",");
            let step = format!("{} d{d}:{coefficients}", self.step(row));
            self.steps.push((out, step));
        }

        pub(super) fn add(&mut self, x: &[i128], y: &[i128], a: i128, b: i128, out: &[i128]) {
            let step = format!("{} {} a{a},{b}", self.step(x), self.step(y));
            self.steps.push((out.to_vec(), step));
        }

        pub(super) fn finish(&mut self, row: &[i128]) {
            self.contradiction = Some(self.step(row).to_string());
        }
    }

    #[test]
    #[ignore = "offline comparison with the independent arithmetic model"]
    fn linear_grid() {
        // a(x-y) <= b and y <= z. Is x-z <= t?
        for a in 1..=5 {
            for b in -4..=3 {
                for t in -2..=2 {
                    let rows = vec![vec![-1,0,1,-t-1], vec![a,-a,0,b], vec![0,1,-1,0]];
                    let mut trace = Trace {
                        steps: rows.iter().enumerate().map(|(i, r)| (r.clone(),format!("f{i}"))).collect(),
                        contradiction: None,
                    };
                    let proved = super::reduce(rows, 3, Some(&mut trace)).unwrap();
                    let answer = if proved { trace.contradiction.unwrap() } else {
                        let y = 0.max(-t-1);
                        format!("counter {} {y} {y}", y+t+1)
                    };
                    println!("linear-v1 {a} {b} {t} {answer}");
                }
            }
        }
    }
}
