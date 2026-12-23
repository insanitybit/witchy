//! Narrow a large group of impls using one rigid input. A head can
//! rule a candidate out only if both sides have a known, different
//! constructor. Keep source order, including the open entries.
use super::{BTreeMap, Impl, Impls, Ty, Types};

#[cfg(test)]
mod evidence;

#[derive(Clone, Debug, Default, PartialEq, witchy_library_image::Image)]
pub(super) struct Group {
    pub(super) entries: Vec<Impl>,
    index: Option<Box<Index>>,
}

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
struct Index {
    input: Input,
    by_head: BTreeMap<Head, Vec<usize>>,
    open: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, witchy_library_image::Image)]
enum Position {
    Argument(usize),
    Receiver(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, witchy_library_image::Image)]
struct Input {
    position: Position,
    child: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, witchy_library_image::Image)]
enum Head {
    Record(usize),
    Sum(usize),
    Constant(u32),
    Unsigned(u8),
    Bool,
    I64,
    F64,
    Unit,
}

// Use declaration identities, never layout IDs for generic records
// or sums. Structural and opaque types stay open. Closed scalar
// constants are interned and substitution preserves their identity.
fn head(types: &Types, ty: Ty) -> Option<Head> {
    Some(match ty {
        Ty::Aggregate(_) if types.opaque_return_parts(ty).is_none() =>
            Head::Record(types.get(ty)?.origin.as_ref()?.0),
        Ty::Sum(_) => Head::Sum(types.sum(ty)?.origin.as_ref()?.0),
        Ty::Const(i) if types.concrete(ty) => Head::Constant(i),
        Ty::Unsigned(s) => Head::Unsigned(s as u8),
        Ty::Bool => Head::Bool,
        Ty::I64 => Head::I64,
        Ty::F64 => Head::F64,
        Ty::Unit => Head::Unit,
        _ => return None,
    })
}

fn parameters(types: &Types, ty: Ty) -> &[Ty] {
    match ty {
        Ty::Aggregate(_) if types.opaque_return_parts(ty).is_none() =>
            types.get(ty).and_then(|a| a.origin.as_ref()),
        Ty::Sum(_) => types.sum(ty).and_then(|s| s.origin.as_ref()),
        _ => None,
    }.map_or(&[], |(_, args)| args.as_slice())
}

impl Position {
    fn read(self, types: &Types, ty: Ty, args: &[Ty]) -> Option<Ty> {
        match self {
            Self::Argument(i) => args.get(i),
            Self::Receiver(i) => parameters(types, ty).get(i),
        }.copied()
    }
}

impl Input {
    fn key(self, types: &Types, ty: Ty, args: &[Ty]) -> Option<Head> {
        let outer = self.position.read(types, ty, args)?;
        let t = match self.child {
            None => outer,
            Some(i) => *parameters(types, outer).get(i)?,
        };
        head(types, t)
    }
}

impl Index {
    fn build(types: &Types, entries: &[Impl]) -> Option<Box<Self>> {
        let first = entries.first()?;
        let arguments = (0..first.arguments.len()).map(Position::Argument);
        let owner = (0..parameters(types, first.this).len()).map(Position::Receiver);
        let positions = arguments.chain(owner);
        let direct = positions.clone().map(|position| Input { position, child: None });
        // Only when every direct input leaves one group, try one
        // level inside a nominal constructor. Never expand the tree.
        let nested = positions.flat_map(|position| {
            let count = position.read(types, first.this, &first.arguments)
                .map_or(0, |ty| parameters(types, ty).len());
            (0..count).map(move |i| Input { position, child: Some(i) })
        });
        let mut best = None;
        let mut limit = entries.len();
        for input in direct.chain(nested) {
            if input.child.is_some() && best.is_some() { break; }
            let mut current = Index { input, by_head: BTreeMap::new(), open: Vec::new() };
            let mut largest = 0;
            for (index, header) in entries.iter().enumerate() {
                if let Some(key) = input.key(types, header.this, &header.arguments) {
                    let group = current.by_head.entry(key).or_default();
                    group.push(index);
                    largest = largest.max(group.len());
                } else {
                    current.open.push(index);
                }
                if largest + current.open.len() >= limit { break; }
            }
            // Bound the work for a known head, including all the
            // entries that may match any head. Ties keep the first.
            let count = largest + current.open.len();
            if count < limit {
                best = Some(current);
                limit = count;
                if limit == 1 { break; }
            }
        }
        best.map(Box::new)
    }

    fn find(&self, types: &Types, ty: Ty, arguments: &[Ty]) -> Option<&[usize]> {
        let key = self.input.key(types, ty, arguments)?;
        Some(self.by_head.get(&key).map_or(&[], Vec::as_slice))
    }
}

impl Group {
    pub(super) fn extend(&mut self, more: impl IntoIterator<Item = Impl>) {
        self.index = None;
        self.entries.extend(more);
    }

    pub(super) fn matching(&self, types: &Types, ty: Ty, arguments: &[Ty]) -> Candidates<'_> {
        self.prefix(types, ty, arguments, self.entries.len())
    }

    fn prefix(&self, types: &Types, ty: Ty, arguments: &[Ty], end: usize) -> Candidates<'_> {
        let entries = &self.entries[..end];
        if let Some(index) = &self.index && let Some(same) = index.find(types, ty, arguments) {
            return Candidates::Indexed { entries, same, open: &index.open };
        }
        Candidates::All(entries.iter())
    }
}

pub(super) enum Candidates<'a> {
    All(std::slice::Iter<'a, Impl>),
    Indexed { entries: &'a [Impl], same: &'a [usize], open: &'a [usize] },
}

impl<'a> Iterator for Candidates<'a> {
    type Item = &'a Impl;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::All(all) => all.next(),
            Self::Indexed { entries, same, open } => {
                let list = match (same.first(), open.first()) {
                    (Some(a), Some(b)) if b < a => open,
                    (None, _) => open,
                    _ => same,
                };
                let (&i, rest) = list.split_first()?;
                *list = rest;
                // Both lists increase. Once the smaller index is
                // past the prefix, no earlier candidate remains.
                entries.get(i)
            }
        }
    }
}

impl Impls {
    pub(in crate::compiler) fn index(&mut self, types: &Types) {
        for groups in self.by_trait.values_mut() {
            for group in groups.values_mut() {
                if group.entries.len() >= 8 {
                    group.index = Index::build(types, &group.entries);
                }
            }
        }
    }

    pub(in crate::compiler) fn overlap(&self, types: &Types, name: &str) -> Option<(&Impl, &Impl)> {
        let groups = self.by_trait.get(name)?;
        let blankets = groups.get("#");
        for (owner, group) in groups {
            for (i, later) in group.entries.iter().enumerate() {
                let earlier = group.prefix(types, later.this, &later.arguments, i);
                let general = blankets.filter(|_| owner != "#").into_iter()
                    .flat_map(|b| b.matching(types, later.this, &later.arguments));
                for candidate in earlier.chain(general) {
                    if types.headers_intersect(candidate, later) {
                        return Some(if candidate.at <= later.at { (candidate, later) } else { (later, candidate) });
                    }
                }
            }
        }
        None
    }
}
