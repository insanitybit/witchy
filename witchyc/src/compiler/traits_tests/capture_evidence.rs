//! Offline closure environment comparison. Read the generated record,
//! the call and disposal impls, then check the lifted program.
use crate::ast::{Declaration, Type};
use crate::parser::const_generics::{length_slot, scalar_bound};
use super::super::{check, parse};

fn terms(predicates: &[(Type, Vec<String>)]) -> String {
    let mut labels = Vec::new();
    for (receiver, bounds) in predicates {
        let [head] = bounds.as_slice() else { panic!("extra premise {bounds:?}") };
        let label = match receiver {
            Type::Borrow { mutable: false, inner, lifetime: Some(life) } if life == "'#bound" => {
                format!("every({}:{head})", inner.render())
            }
            Type::Named(n, args) if n == "Witchy#Operands" && head == "Witchy#Compare#ge" => {
                assert_eq!(args, &[length_slot("N"), length_slot("M")]);
                "N>=M".into()
            }
            _ => panic!("unexpected premise {receiver:?} {head}"),
        };
        labels.push(label);
    }
    labels.join(",")
}

#[test]
#[ignore = "offline comparison of generated closure declarations"]
fn environments() {
    for seed in 0..512 {
        let mut body = String::new();
        for (i, name) in ["a", "b", "c", "x", "y", "F"].iter().enumerate() {
            if seed & (1 << i) != 0 { body.push_str(&format!("        let _ = {name}\n")); }
        }
        let mut conditions = Vec::new();
        for (i, bound) in ["for<'s> &'s A: Tag<B>", "for<'s> &'s B: Tag<C>", "N >= M"].iter().enumerate() {
            if seed & (64 << i) != 0 { conditions.push(*bound); }
        }
        let clause = if conditions.is_empty() { String::new() } else { format!(" where {}", conditions.join(", ")) };
        // Naming Discard keeps the disposal impl even for a closure
        // that only captures shared references.
        let source = format!("trait Tag<U>:
    fn valid(self: &Self) -> Bool
type Pack<const K: U64>:
    value: Bool
fn use<A, B, C, const N: U64, const M: U64, const F: Bool>(a: &A, b: &B, c: &C, x: &Pack<N>, y: &Pack<M>) -> U64{clause}:
    let f = fn() -> U64:
{body}        return 42
    let answer = f()
    f.discard()
    return answer
fn main():
    return
");
        let written = crate::parser::parse(&source).unwrap();
        let records: Vec<_> = written.declarations.iter().filter_map(|d| match d {
            Declaration::Record { name, generics, .. } if name.starts_with("Closure#") => Some((name, generics)),
            _ => None,
        }).collect();
        let &[(record, names)] = records.as_slice() else { panic!("expected one closure") };
        let mut roles = Vec::new();
        let mut environment = None;
        for d in &written.declarations {
            let Declaration::Impl { target: Type::Named(n, args), generics, bounds, predicates,
                implements: Some(head), .. } = d else { continue };
            if n != record { continue; }
            roles.push(head.as_str());
            assert_eq!(generics, names);
            assert_eq!(args, &names.iter().map(|n| Type::Named(n.clone(), vec![])).collect::<Vec<_>>());
            assert_eq!(bounds.len(), names.len());
            let kinds = names.iter().zip(bounds).map(|(n, b)| {
                let kind = scalar_bound(b).unwrap_or("type");
                assert_eq!(b.len(), usize::from(kind != "type"));
                format!("{n}:{kind}")
            }).collect::<Vec<_>>();
            let row = format!("[{}] [{}]", kinds.join(","), terms(predicates));
            if let Some(prior) = environment.replace(row.clone()) { assert_eq!(row, prior); }
            let data = written.data_bounds.iter().find(|d| d.name == *record);
            if predicates.is_empty() && bounds.iter().all(Vec::is_empty) { assert!(data.is_none()); }
            else {
                let data = data.unwrap();
                assert_eq!(names, &data.parameters);
                assert_eq!(bounds, &data.bounds);
                assert_eq!(predicates, &data.predicates);
            }
        }
        roles.sort();
        assert_eq!(roles, ["Discard", "WitchyFn0"]);
        let lifted = parse(&source).unwrap();
        let checked = check::program(&lifted).unwrap();
        let calls: Vec<_> = checked.functions.iter().filter(|f| f.name.starts_with(record)
            && f.name.contains(".call") && !f.unchecked).collect();
        let [call] = calls.as_slice() else { panic!("missing checked call at {seed}") };
        assert!(call.type_parameters.iter().map(|p| &p.name).eq(names));
        println!("capture-v1 {seed} {}", environment.unwrap());
    }
}
