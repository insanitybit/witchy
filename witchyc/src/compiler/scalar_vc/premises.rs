//! A proof obligation takes its premises at one precise point in the walk.
//! Keep one frozen copy per new fact, sharing only the still-live prefix.
//! No mutable slice escapes. Removing facts invalidates corresponding tips
//! even when a sibling branch later adds exactly as many facts.
//!
//! Links are indices in a function-local arena, so neither reconstruction
//! nor destruction recurses along a path.
use super::Prop;

#[derive(Clone, Copy, Default)]
pub(super) struct Snapshot(usize);

#[derive(Default)]
pub(super) struct Path {
    live: Vec<Prop>,
    prefix: Vec<Snapshot>,
    frozen: Vec<(Snapshot, Prop)>,
}

impl std::ops::Deref for Path {
    type Target = [Prop];
    fn deref(&self) -> &[Prop] {
        &self.live
    }
}

impl<'a> IntoIterator for &'a Path {
    type Item = &'a Prop;
    type IntoIter = std::slice::Iter<'a, Prop>;
    fn into_iter(self) -> Self::IntoIter {
        self.live.iter()
    }
}

impl Path {
    pub(super) fn push(&mut self, fact: Prop) {
        self.live.push(fact);
    }

    pub(super) fn extend(&mut self, facts: Vec<Prop>) {
        self.live.extend(facts);
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.prefix.truncate(len);
        self.live.truncate(len);
    }

    pub(super) fn pop(&mut self) {
        self.live.pop();
        self.prefix.truncate(self.live.len());
    }

    pub(super) fn split_off(&mut self, at: usize) -> Vec<Prop> {
        self.prefix.truncate(at);
        self.live.split_off(at)
    }

    pub(super) fn snapshot(&mut self) -> Snapshot {
        let mut tip = self.prefix.last().copied().unwrap_or_default();
        for fact in &self.live[self.prefix.len()..] {
            self.frozen.push((tip, fact.clone()));
            tip = Snapshot(self.frozen.len());
            self.prefix.push(tip);
        }
        tip
    }

    // Optional small lemmas have their own premises. No implicit parent.
    pub(super) fn isolated(&mut self, facts: Vec<Prop>) -> Snapshot {
        let mut tip = Snapshot::default();
        for fact in facts {
            self.frozen.push((tip, fact));
            tip = Snapshot(self.frozen.len());
        }
        tip
    }

    pub(super) fn restore<'a>(&'a self, mut tip: Snapshot, scratch: &mut Vec<&'a Prop>) {
        scratch.clear();
        while tip.0 != 0 {
            let (parent, fact) = &self.frozen[tip.0 - 1];
            scratch.push(fact);
            tip = *parent;
        }
        scratch.reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::super::Math;
    use super::*;

    fn prop(n: u64) -> Prop {
        Prop::Compare("<", Math::Binding(0), Math::Literal(n))
    }

    #[test]
    fn each_snapshot_sees_exactly_its_own_path() {
        let mut path = Path::default();
        let empty = path.snapshot();
        path.push(prop(1));
        let prefix = path.snapshot();
        path.extend(vec![prop(2), prop(3)]);
        let left = path.snapshot();
        let tail = path.split_off(2);
        path.pop();
        path.push(prop(4));
        path.extend(tail);
        let isolated = path.isolated(vec![prop(5)]);
        let right = path.snapshot();
        path.truncate(1);
        let back = path.snapshot();
        path.push(prop(6));
        let exit = path.snapshot();
        let mut scratch = Vec::new();
        for (snapshot, values) in [
            (exit, vec![1, 6]),
            (left, vec![1, 2, 3]),
            (back, vec![1]),
            (isolated, vec![5]),
            (empty, vec![]),
            (right, vec![1, 4, 3]),
            (prefix, vec![1]),
        ] {
            path.restore(snapshot, &mut scratch);
            assert_eq!(
                scratch.iter().copied().cloned().collect::<Vec<_>>(),
                values.into_iter().map(prop).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_long_chain_stores_just_one_copy_per_new_fact() {
        let mut path = Path::default();
        for i in 0..4096 {
            path.push(prop(i));
            path.snapshot();
            path.snapshot();
        }
        assert_eq!(path.frozen.len(), 4096);
        let tip = path.snapshot();
        let mut scratch = Vec::new();
        path.restore(tip, &mut scratch);
        assert_eq!(scratch.len(), 4096);
        assert_eq!(*scratch[4095], prop(4095));
    }
}
