//! Offline observations of the actual substitutions in a generic caller.
use super::logical_body::{Stmt, Ty, Value};

mod headers;
mod receivers;

fn sample(shape: usize, key: usize, tag: usize, via: bool, reverse: bool, spare: bool) -> String {
    let mut terms = vec!["K: First<V>", "V"];
    if via { terms.extend(["G: Data<Item = K>", "T: Link<G>"]); }
    else { terms.push("T: Link<K>"); }
    if spare { terms.push("Missing"); }
    if reverse { terms.reverse(); }
    let formals = terms.join(", ");
    let need = ["Link<Key>", "Link<Alt>", "Link<Key> + Link<Alt>", "Link<Key> + Link<Key>"][shape];
    let (parameter, prefix, arg) = match tag {
        0 => ("", "", ""),
        1 => (", hint: V", "let tag: U64 = 5\n    ", ", tag"),
        2 => (", hint: V", "let tag = true\n    ", ", tag"),
        _ => unreachable!(),
    };
    let mut implementations = String::new();
    for ty in [&["U64"][..], &["Bool"][..], &["U64", "Bool"][..]][key] {
        implementations.push_str(&format!("impl First<{ty}> for Key:
    fn value(self: &Key) -> U64:
        return self.n
"));
    }
    format!("trait First<A>:
    fn value(self: &Self) -> U64
trait Data:
    type Item
trait Link<X>:
    fn child(self: &Self) -> X
type Key:
    n: U64
type Alt:
    n: U64
type Packet:
    n: U64
{implementations}impl First<Bool> for Alt:
    fn value(self: &Alt) -> U64:
        return self.n
impl Data for Key:
    type Item = Key
impl Data for Alt:
    type Item = Alt
impl Link<Key> for Packet:
    fn child(self: &Packet) -> Key:
        return Key(self.n)
impl Link<Alt> for Packet:
    fn child(self: &Packet) -> Alt:
        return Alt(self.n)
fn emit<{formals}>(p: &T{parameter}) -> U64:
    return 42
fn relay<T: {need}>(p: &T) -> U64:
    {prefix}let choice = emit(p{arg})
    return choice
fn main():
    let packet = Packet(42)
    let result = relay(&packet)
")
}

fn observe(source: &str, via: bool, reverse: bool) -> String {
    let parsed = super::parse(source).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let program = match super::check::program(&parsed) {
        Ok(program) => program,
        Err(e) if e.message.starts_with("generic call has ambiguous type arguments") ||
            e.message.contains("does not implement `First<") => return "refuse".into(),
        Err(e) => panic!("{}\n{source}", e.message),
    };
    let relay = program.functions.iter().find(|f| f.name == "relay").unwrap();
    let call = relay.body.iter().find_map(|s| match s {
        Stmt::Set(i, e) if relay.local_names.get(i).is_some_and(|n| n == "choice") => {
            let Value::Call(call) = &e.kind else { panic!("expected a call") };
            Some(call)
        }
        _ => None,
    }).unwrap();
    assert_eq!(program.functions[call.definition.0 as usize].name, "emit");
    let mut args = call.substitutions.clone();
    if reverse { args.reverse(); }
    assert_eq!(args.len(), if via { 4 } else { 3 });
    assert_eq!(args.pop(), Some(Ty::Param { owner: relay.definition, index: 0 }));
    let names: Vec<_> = args.into_iter().map(|t| program.types.display_type(t, relay.definition, &[]).unwrap()).collect();
    super::instances::prepare(program).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    format!("accept p0 {}", names.join(" "))
}

#[test]
#[ignore = "offline comparison with the independent call input model"]
fn input_grid() {
    for shape in 0..4 {
        for key in 0..3 {
            for tag in 0..3 {
                for via in [false, true] {
                    for reverse in [false, true] {
                        for spare in [false, true] {
                            let source = sample(shape, key, tag, via, reverse, spare);
                            let result = observe(&source, via, reverse);
                            println!("inputs-v1 {shape} {key} {tag} {via} {reverse} {spare} {result}");
                        }
                    }
                }
            }
        }
    }
}
