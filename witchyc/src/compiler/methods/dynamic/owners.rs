//! A receiver that carries authority or must stay in place may
//! implement a trait statically. It cannot supply a view payload.
//! Find such owners before generating the sum and its match arms.
//! An unclassified owner stays in the table. The conversion itself
//! still checks the fully instantiated type in check/places.rs.

use super::super::{Written, defaults};
use super::{Declaration, Diagnostic, Program, Type};
use crate::compiler::semantic_types::Types;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

// A transparent alias may return an argument unchanged. Only a
// direct receiver or such an alias inherits the !Move restriction.
// For example, a movable box can contain an immovable record.
#[derive(Clone, Copy, Default, PartialEq)]
enum Head {
    #[default]
    Other,
    Fixed,
    Input(usize),
}

#[derive(Default, PartialEq)]
struct Holds {
    head: Head,
    authority: bool,
    // Which formal arguments flow into stored fields. In particular
    // an alias may discard an argument, or return only that argument.
    inputs: BTreeSet<usize>,
}

pub(super) struct Owners<'a> {
    data: BTreeMap<&'a str, &'a Declaration>,
    facts: BTreeMap<&'a str, Holds>,
    fixed: BTreeSet<&'a str>,
    written: Written,
    primitives: Types,
}

impl<'a> Owners<'a> {
    pub(super) fn new(program: &'a Program) -> Result<Box<Self>, Diagnostic> {
        let mut written = Written::default();
        defaults::data_arguments(program, &mut written)?;
        let mut data = BTreeMap::new();
        for decl in &program.declarations {
            match decl {
                Declaration::Record { name, .. }
                | Declaration::Sum { name, .. }
                | Declaration::Alias { name, .. } => {
                    data.insert(name.as_str(), decl);
                }
                _ => {}
            }
        }
        let mut owners = Box::new(Self {
            data,
            written,
            fixed: program.immovable.iter().map(|(n, ..)| n.as_str()).collect(),
            facts: BTreeMap::new(),
            primitives: Types::default(),
        });
        for name in program.grantable.iter().chain(&program.capabilities) {
            owners.facts.entry(name).or_default().authority = true;
        }
        Ok(owners)
    }

    // The general default pass runs after this one. Complete only
    // types reached from a potential payload, using the same binders,
    // substitution, cycle check and expansion limit.
    fn complete<'t>(
        &self,
        ty: &'t Type,
        at: &Range<usize>,
    ) -> Result<std::borrow::Cow<'t, Type>, Diagnostic> {
        let mut result = std::borrow::Cow::Borrowed(ty);
        if !self.written.defaults.is_empty() {
            self.written.read(result.to_mut(), at)?;
        }
        Ok(result)
    }

    pub(super) fn excluded(&mut self, ty: &Type, at: &Range<usize>) -> Result<bool, Diagnostic> {
        let target = self.complete(ty, at)?;
        // A newly stored argument can itself name an unseen type.
        // A recursive field can read a summary before it is complete.
        // Each new path to an input or to authority wakes its readers.
        let mut readers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut todo = BTreeSet::new();
        loop {
            let mut found = Holds::default();
            let head = self.scan(&target, &[], &mut found, &mut |name| {
                if !self.facts.contains_key(name) {
                    todo.insert(name);
                }
            });
            if found.authority || head == Head::Fixed || todo.is_empty() {
                return Ok(found.authority || head == Head::Fixed);
            }
            while let Some(name) = todo.pop_first() {
                if self.facts.entry(name).or_default().authority {
                    continue;
                }
                let mut next = Holds::default();
                let mut visit =
                    |ty, params: &[String], span: &Range<usize>| -> Result<Head, Diagnostic> {
                        Ok(self.scan(
                            self.complete(ty, span)?.as_ref(),
                            params,
                            &mut next,
                            &mut |input| {
                                readers.entry(input).or_default().insert(name);
                                if !self.facts.contains_key(input) {
                                    todo.insert(input);
                                }
                            },
                        ))
                    };
                match self.data[name] {
                    Declaration::Record {
                        generics,
                        fields,
                        span,
                        ..
                    } => {
                        for (_, field) in fields {
                            visit(field, generics, span)?;
                        }
                        if self.fixed.contains(name) {
                            next.head = Head::Fixed;
                        }
                    }
                    Declaration::Sum {
                        generics,
                        variants,
                        span,
                        ..
                    } => {
                        for (_, field) in variants {
                            if let Some(field) = field {
                                visit(field, generics, span)?;
                            }
                        }
                    }
                    Declaration::Alias { generics, ty, .. } => {
                        next.head = visit(ty, generics, &(0..0))?
                    }
                    _ => unreachable!(),
                }
                if self.facts[name] != next {
                    self.facts.insert(name, next);
                    if let Some(users) = readers.get(name) {
                        todo.extend(users.iter().copied());
                    }
                }
            }
        }
    }

    fn scan(
        &self,
        ty: &Type,
        params: &[String],
        found: &mut Holds,
        read: &mut impl FnMut(&'a str),
    ) -> Head {
        if found.authority {
            return Head::Other;
        }
        match ty {
            Type::Unit | Type::Lifetime(_) => {}
            Type::Named(name, args) => {
                if let Some(at) = params.iter().position(|p| p == name) {
                    found.inputs.insert(at);
                    return Head::Input(at);
                } else if let Some((&owner, _)) = self.data.get_key_value(name.as_str()) {
                    read(owner);
                    let Some(held) = self.facts.get(owner) else {
                        return Head::Other;
                    };
                    found.authority |= held.authority;
                    let mut head = if held.head == Head::Fixed {
                        Head::Fixed
                    } else {
                        Head::Other
                    };
                    for (at, arg) in args
                        .iter()
                        .filter(|t| !matches!(t, Type::Lifetime(_)))
                        .enumerate()
                    {
                        if held.inputs.contains(&at) {
                            let input = self.scan(arg, params, found, read);
                            if held.head == Head::Input(at) {
                                head = input;
                            }
                        }
                    }
                    return head;
                } else if matches!(name.as_str(), "Allocation" | "Box" | "Result") {
                    for arg in args {
                        self.scan(arg, params, found, read);
                    }
                } else {
                    found.authority |= self.primitives.intrinsic_authority(ty);
                }
            }
            Type::Borrow { inner, .. }
            | Type::Slice(inner)
            | Type::Array { element: inner, .. } => {
                self.scan(inner, params, found, read);
            }
            Type::Record(fields) => {
                for (_, field) in fields {
                    self.scan(field, params, found, read);
                }
            }
            Type::Union(arms) => {
                for (_, field) in arms {
                    if let Some(field) = field {
                        self.scan(field, params, found, read);
                    }
                }
            }
        }
        Head::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::parse;

    fn answer(owners: &mut Owners<'_>, name: &str) -> bool {
        owners
            .excluded(&Type::Named(name.into(), vec![]), &(0..0))
            .unwrap_or_else(|e| panic!("{name}: {}", e.message))
    }

    #[test]
    fn only_reached_fields_and_used_arguments_contribute() {
        let ast = parse(
            "type Extra:\n    key: Console<Write>\n\n\
             type Choose<X,Y = X> = Y\n\n\
             type Safe = Choose<Extra,U64>\n\n\
             type Unsafe = Choose<Extra>\n\n\
             type Node:\n    n: U64\n\n\
             impl !Move for Node\n\n\
             type Same = Choose<Node>\n\n\
             type Held = Choose<U64,Box<Node>>\n",
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let mut owners = Owners::new(&ast).unwrap_or_else(|e| panic!("{}", e.message));
        assert!(!answer(&mut owners, "Safe"));
        assert!(!owners.facts.contains_key("Extra"));
        assert!(answer(&mut owners, "Unsafe"));
        assert!(answer(&mut owners, "Same"));
        assert!(!answer(&mut owners, "Held"));
        assert!(!answer(&mut owners, "Safe"));
    }

    #[test]
    fn cyclic_storage_revisits_readers_in_either_order() {
        // Exercise the summary directly, before the ordinary representation
        // checks. Only one branch at B stores its input.
        let ast = parse(
            "type A<T>:\n    next: Box<B<T>>\n\n\
             type B<U>:\n    End(U)\n    More(Box<A<U>>)\n\n\
             type Clean = A<U64>\n\n\
             type Dirty = B<Console<Write>>\n\n\
             type AlsoDirty = A<Console<Write>>\n\n\
             type AlsoClean = B<U64>\n",
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        for first in ["Dirty", "Clean"] {
            let mut owners = Owners::new(&ast).unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(answer(&mut owners, first), first == "Dirty");
            assert!(answer(&mut owners, "Dirty"));
            assert!(answer(&mut owners, "AlsoDirty"));
            assert!(!answer(&mut owners, "Clean"));
            assert!(!answer(&mut owners, "AlsoClean"));
        }
    }
}
