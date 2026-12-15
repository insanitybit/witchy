//! Fuse the guarded part of two adjacent counting loops. A reduction
//! consumes a published lane. A second map replaces its store.
//! Outside the fast path the original loops keep their order.
use super::*;

#[derive(PartialEq)]
enum Limit {
    Length(u32),
    Scalar(u32),
    Literal(u64),
}

fn limit(b: &Body<'_, '_>, e: &Expr) -> Option<Limit> {
    match &e.kind {
        Logical::U64(n) => Some(Limit::Literal(*n)),
        Logical::SliceLen(s) if matches!(b.locals[root(s)? as usize], Local::Words(..)) => {
            Some(Limit::Length(root(s)?))
        }
        _ if matches!(b.locals[root(e)? as usize], Local::Scalar(_, _)) => {
            Some(Limit::Scalar(root(e)?))
        }
        _ => None,
    }
}

impl Plan {
    fn writes(&self, id: u32) -> bool {
        id == self.visible
            || id == self.counter
            || self.output.is_some_and(|(_, cell)| id == cell)
            || self.reduce.is_some_and(|(to, _)| id == to)
            || self.locals.iter().any(|&(local, _)| id == local)
    }

    fn reads(&self, id: u32) -> bool {
        self.nodes.contains(&Node::Scalar(id))
    }

    // Validate the counter seed and cached end. Some ranges have one
    // additional scalar scratch between the end and the header.
    fn extent(&self, b: &Body<'_, '_>, before: &[Stmt], test: &Expr) -> Option<(u32, Limit)> {
        let (_, end) = ascending(test, b.loops.canonical)?;
        let stop = root(end)?;
        let before = match before {
            [
                rest @ ..,
                Stmt::Set(
                    other,
                    Expr {
                        kind: Logical::U64(0),
                        ..
                    },
                ),
            ] if *other != stop && *other != self.counter => rest,
            other => other,
        };
        let [.., Stmt::Set(i, zero), Stmt::Set(n, size)] = before else {
            return None;
        };
        if *i != self.counter
            || *n != stop
            || self.counter == self.visible
            || !b.steps.contains(i)
            || !matches!(zero.kind, Logical::U64(0))
        {
            return None;
        }
        Some((stop, limit(b, size)?))
    }

    fn compatible(
        &self,
        b: &Body<'_, '_>,
        second: &Plan,
        init: &[Stmt],
        first: u32,
        last: u32,
        end: Limit,
    ) -> bool {
        let Some((dst, _)) = self.output else {
            return false;
        };
        // A speculative full-width sum can replay only a read-only
        // loop. Bounded terms are checked before either loop starts.
        if self.ty != second.ty || second.needs_carry() {
            return false;
        }
        let changed = match (second.output, second.reduce) {
            (Some((root, cell)), None) if b.loops.overwrite_maps && root == dst => cell,
            (None, Some((acc, _))) if second.sources == [dst] => acc,
            _ => return false,
        };
        // Only total scalar setup can move before the producer. The
        // original range expressions must read exactly the same value.
        let mut seen = Vec::new();
        for stmt in init {
            let Stmt::Set(id, e) = stmt else { return false };
            if *id == first
                || seen.contains(id)
                || self.writes(*id)
                || self.reads(*id)
                || !matches!(b.locals[*id as usize], Local::Scalar(_, _))
                || *id != last && !matches!(e.kind, Logical::U64(_))
            {
                return false;
            }
            seen.push(*id);
        }
        if let Limit::Scalar(id) = end
            && (self.writes(id) || seen.contains(&id))
        {
            return false;
        }
        // Do not expose the final scalar value of one loop to an
        // earlier iteration of the other. Descriptors cannot be rebound.
        if [second.visible, second.counter, changed]
            .into_iter()
            .chain(second.locals.iter().map(|p| p.0))
            .any(|id| self.writes(id) || self.reads(id) || id == first)
        {
            return false;
        }
        !second
            .nodes
            .iter()
            .any(|n| matches!(n, Node::Scalar(id) if self.writes(*id)))
    }
}

impl Body<'_, '_> {
    pub(in crate::compiler::native::body) fn fuse_numeric(
        &mut self,
        list: &[Stmt],
        at: usize,
    ) -> Result<Option<usize>> {
        if self.loops.visits + 2 > self.loops.visit_limit || at < 2 || list.len() <= at + 3 {
            return Ok(None);
        }
        let Stmt::While(outer, lhs, _) = &list[at] else {
            return Ok(None);
        };
        let after = &list[at + 1..];
        let Some(n @ 2..=4) = after
            .iter()
            .take(5)
            .position(|s| matches!(s, Stmt::While(..)))
        else {
            return Ok(None);
        };
        let Stmt::While(inner, rhs, _) = &after[n] else {
            return Ok(None);
        };
        let setup = &after[..n];
        let start = self.loops.measure.then(std::time::Instant::now);
        let Some(map) = self.recognize_numeric(outer, lhs) else {
            return Ok(None);
        };
        let Some((first, end)) = map.extent(self, &list[..at], outer) else {
            return Ok(None);
        };
        let Some(second) = self.recognize_numeric(inner, rhs) else {
            return Ok(None);
        };
        let Some((last, stop)) = second.extent(self, setup, inner) else {
            return Ok(None);
        };
        let cost = map.cost() + second.cost() - 40;
        if end != stop
            || !map.compatible(self, &second, setup, first, last, end)
            || self.loops.growth + cost > self.loops.available
        {
            return Ok(None);
        }

        self.block(setup, None)?;
        let end = self.fb.use_var(var(self, first));
        map.prefix(self, end, Some(&second));
        self.loops.visits += 2;
        self.loops.scan_visits += 2;
        self.loops.growth += cost;
        self.loops.map_extra += cost - 40;
        self.loops.scans += 1;
        let kind = if second.output.is_none() {
            "numeric-fusion"
        } else if map
            .output
            .is_some_and(|(dst, _)| second.sources.contains(&dst))
        {
            "numeric-compose"
        } else {
            "numeric-overwrite"
        };
        self.record_scan(outer, kind);
        if let Some(t) = start {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
        // Both counters advance together only on complete chunks. If
        // the guard failed, both are still zero and run in full.
        self.scalar_loop(outer, lhs)?;
        self.scalar_loop(inner, rhs)?;
        Ok(Some(at + n + 2))
    }
}
