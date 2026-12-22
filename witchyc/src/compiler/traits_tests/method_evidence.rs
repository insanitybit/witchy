//! Offline trace of a closed required method, an inherited method and
//! an override. Read each edge from the checked and instantiated bodies.
use crate::compiler::{
    check, instances, parse,
    logical_body::{Function, Stmt, Ty, Value},
    logical_place::Projection,
};

fn returned(f: &Function) -> &Value {
    let [Stmt::Return(e, ..)] = f.body.as_slice() else { panic!("unexpected body of {}", f.name) };
    &e.kind
}

fn target<'a>(plan: &'a instances::Plan, f: &Function) -> &'a instances::Instance {
    called(plan, returned(f))
}

fn called<'a>(plan: &'a instances::Plan, expression: &Value) -> &'a instances::Instance {
    let Value::Call(edge) = expression else { panic!("missing call expression") };
    let selected = &plan.instances[edge.instance.unwrap() as usize];
    assert_eq!(edge.definition, selected.definition);
    assert_eq!(edge.substitutions, selected.arguments);
    selected
}

fn scalar(t: Ty) -> &'static str {
    match t { Ty::Bool => "Bool", Ty::U64 => "U64", _ => panic!("unexpected scalar {t:?}") }
}

fn slots(f: &Function) -> Vec<String> {
    let slot = |t| match t {
        Ty::Param { owner, index } if owner == f.definition => index,
        _ => panic!("output not scoped to {}", f.name),
    };
    f.outputs.as_ref().unwrap().iter().map(|p| {
        assert!(p.arguments.is_empty());
        format!("{}.{}.{}={}", slot(p.receiver), p.trait_name, p.name, slot(p.ty))
    }).collect()
}

#[test]
#[ignore = "offline method projection comparison"]
fn body_outputs() {
    for seed in 0..288 {
        let [key, spare] = [seed, seed / 2].map(|i| ["U64", "Bool"][i % 2]);
        let order = ["Key\n    type Spare", "Spare\n    type Key"][seed / 4 % 2];
        let wanted = seed / 8 % 2;
        let mode = seed / 16 % 3;
        let change = seed / 48 % 3;
        let both = seed >= 144;
        let output = ["Key", "Spare"][wanted];
        let observed = ["Key", "Spare"][wanted ^ usize::from(change == 2)];
        let operation = |wrong: bool| ["key", "spare"][wanted ^ usize::from(wrong)];
        // With an extra operand, reading a Key uses the Spare (or
        // conversely). Preserve the argument call, not only the result.
        let body = |wrong: bool| {
            let input = if both && !wrong { format!("x.{}()", operation(true)) } else { String::new() };
            format!("x.{}({input})", operation(wrong))
        };
        let default = if mode == 0 { String::new() }
            else { format!(":\n        return {}", body(mode == 1 && change == 1)) };
        let supplied = if mode == 1 { String::new() } else {
            format!(":\n    fn choose<T: Side>(self: &Picker, x: T) -> T.{output}:\n        return {}", body(change == 1))
        };
        let operand = |op, ty| if both && wanted == op { format!(", other: {ty}") } else { String::new() };
        let (key_in, spare_in) = (operand(0, "Self.Spare"), operand(1, "Self.Key"));
        let (key_arg, spare_arg) = (operand(0, "H"), operand(1, "K"));
        let literal = |kind| if kind == "Bool" { "true" } else { "42" };
        let source = format!("trait Side:
    type {order}
    fn key(self: Self{key_in}) -> Self.Key
    fn spare(self: Self{spare_in}) -> Self.Spare
type Pair<K, H>:
    first: K
    second: H
impl<K, H> Side for Pair<K, H>:
    type Key = K
    type Spare = H
    fn key(self: Pair<K, H>{key_arg}) -> K:
        return self.first
    fn spare(self: Pair<K, H>{spare_arg}) -> H:
        return self.second
trait Pick:
    fn choose<D: Side>(self: &Self, x: D) -> D.{output}{default}
type Picker:
    n: U64
impl Pick for Picker{supplied}
fn relay<R: Pick, D: Side>(r: &R, x: D) -> D.{observed}:
    return r.choose(x)
fn main():
    let p: Pair<{key}, {spare}> = Pair({}, {})
    let picker = Picker(9)
    let result = relay(&picker, p)
", literal(key), literal(spare));
        let parsed = parse(&source).unwrap();
        let program = match check::program(&parsed) {
            Err(e) => {
                assert!(e.message.contains("associated type mismatch"), "{seed}: {}\n{source}", e.message);
                println!("method-v2 {seed} reject");
                continue;
            }
            Ok(program) => program,
        };
        let relay = program.functions.iter().find(|f| f.name == "relay").unwrap();
        let Value::Call(edge) = returned(relay) else { panic!("missing trait call") };
        let required = &program.functions[edge.definition.0 as usize];
        assert!(required.required);
        let signature = slots(required).join(",");
        let interface = required.name.clone();
        let equations: Vec<_> = program.functions.iter().map(|f| {
            if f.name == "Picker.choose" || f.name == "Pick#choose" { slots(f) } else { Vec::new() }
        }).collect();
        let plan = instances::prepare(program).unwrap_or_else(|e| panic!("{seed}: {}\n{source}", e.message));
        let relay = plan.instances.iter().find(|i| i.function.name == "relay").unwrap();
        let method = target(&plan, &relay.function);
        let mut caller = &method.function;
        let mut actual = target(&plan, caller);
        let read = |i: &instances::Instance| {
            let mut values = Vec::new();
            for &ty in &i.arguments {
                let rendered = match plan.types.nominal(ty) {
                    Some("Pair") => {
                        let args = plan.types.arguments(ty);
                        let [a, b] = args.as_slice() else { panic!("unexpected pair") };
                        format!("Pair<{},{}>", scalar(*a), scalar(*b))
                    }
                    Some("Picker") if plan.types.arguments(ty).is_empty() => "Picker".to_owned(),
                    Some("Bool" | "U64") | None => scalar(ty).to_owned(),
                    Some(n) => panic!("unexpected argument {n}"),
                };
                values.push(rendered);
            }
            format!("{}:{}:{}", i.function.name, equations[i.definition.0 as usize].join(","), values.join(","))
        };
        let wrapper = read(method);
        let mut inherited = "-".to_owned();
        if actual.function.name == "Pick#choose" {
            inherited = read(actual);
            caller = &actual.function;
            actual = target(&plan, caller);
        }
        assert_eq!(plan.instances.iter().filter(|i| i.function.name == "Pick#choose").count(), usize::from(inherited != "-"));
        let reader = |actual: &instances::Instance| {
            let field = match returned(&actual.function) {
                Value::ReadPlace(place) if place.root == 0 && !place.pointer => match place.projections.as_slice() {
                    [Projection::Field { ordinal }] => *ordinal,
                    _ => panic!("missing field"),
                },
                other => panic!("unexpected operation {other:?}"),
            };
            let [a, b] = actual.arguments.as_slice() else { panic!("missing receiver arguments") };
            let ty = scalar(actual.function.result);
            format!("{}:{},{}:{field}:{ty}", actual.function.name, scalar(*a), scalar(*b))
        };
        let Value::Call(edge) = returned(caller) else { panic!("missing reader") };
        let aux = match &edge.args[..] {
            [_] => "-".to_owned(),
            [_, argument] => {
                let inner = called(&plan, &argument.kind);
                assert_eq!(inner.function.result, actual.function.params[1]);
                reader(inner)
            }
            _ => panic!("unexpected reader arity"),
        };
        let field = reader(actual);
        assert_eq!(plan.instances.iter().filter(|i| i.function.name.starts_with("Pair.")).count(), 1 + usize::from(both));
        for f in [relay, method, actual] { assert_eq!(f.function.result, actual.function.result); }
        println!("method-v2 {seed} call {interface}:{signature} {wrapper}");
        println!("method-v2 {seed} body {inherited} {aux} {field}");
    }
}
