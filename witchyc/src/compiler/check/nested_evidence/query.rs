//! Compare the method a call selects, the field actually returned,
//! and the origins promised to its caller.
use crate::compiler::{
    check::{self, Lifetime}, instances, parse,
    logical_body::{Function, InstanceCall, Stmt, Ty, Value},
    logical_place::Projection,
};

fn source(tied: bool, body: usize, depth: usize, alias: bool, change: usize, after: bool) -> String {
    let (params, key) = if tied { ("'a", "'a") } else { ("'a, 'b", "'b") };
    let result = ["q.value", "self.value", "&self.number", "&q.number"][body];
    let stored = if alias { "seed" } else { "x" };
    let mut text = format!("type Key<'a>:
    value: &'a U64
    number: U64
type Entry<'a>:
    value: &'a U64
    number: U64
trait Read<Q, V>:
    fn read<'m>(self: &'m Self, q: &Q) -> &'m V
impl<{params}> Read<Key<{key}>, U64> for Entry<'a>:
    fn read<'m>(self: &'m Entry<'a>, q: &Key<{key}>) -> &'m U64:
        return {result}
fn query<'m, Q, V, M: Read<Q, V>>(m: &'m M, q: &Q) -> &'m V:
    return m.read(q)
fn relay<'m, T, V, Z: Read<T, V>>(z: &'m Z, q: &T) -> &'m V:
    return query(z, q)
fn show(n: U64):
    return
fn main():
    let mut seed: U64 = 42
    let mut owner = Entry(&seed, 12)
    let mut x: U64 = 7
    let mut key = Key(&{stored}, 11)
    let spare: U64 = 22
    let mut y: U64 = 23
    let held: &U64 = {}
", ["owner.read(&key)", "query(&owner, &key)", "relay(&owner, &key)"][depth]);
    let read = "    show(*held)\n";
    let write = ["x = 8", "seed = 9", "owner = Entry(&spare, 13)", "key = Key(&spare, 10)", "y = 12"][change];
    if after { text.push_str(read); }
    text.push_str(&format!("    {write}\n"));
    if !after { text.push_str(read); }
    text.push_str("    show(y)\n");
    text
}

fn returned(f: &Function) -> &Value {
    let [Stmt::Return(e, ..)] = f.body.as_slice() else { panic!("missing return in {}", f.name) };
    &e.kind
}

fn observe(src: &str) -> Result<String, crate::diagnostic::Diagnostic> {
    let parsed = parse(src)?;
    let checked = check::program(&parsed)?;
    let [decl] = checked.impls.own("Read", "Entry") else { panic!("expected one Read impl") };
    let method = decl.method("read");
    let decl_entry = decl.this;
    let [decl_key, Ty::U64] = *decl.arguments.as_slice() else { panic!("Read<Key, U64>") };
    let reflected = check::reflect(&parsed).unwrap();
    let plan = instances::prepare(checked)?;
    let main = &plan.instances.iter().find(|i| i.function.name == "main").unwrap().function;
    let mut call = main.body.iter().find_map(|s| match s {
        Stmt::Set(i, e) if main.local_names[i] == "held" => match &e.kind {
            Value::Call(c) => Some(c),
            _ => panic!("expected a call"),
        },
        _ => None,
    }).expect("held");
    let target = |edge: &InstanceCall| {
        let actual = &plan.instances[edge.instance.unwrap() as usize];
        assert_eq!(edge.definition, actual.definition);
        assert_eq!(edge.substitutions, actual.arguments);
        &actual.function
    };
    // Read the initializers of the two actual arguments. The same
    // source can be stored in both, even for independent lifetimes.
    let address = |p| match main.local_names[&p].as_str() {
        "x" => 0, "seed" => 1, "owner" => 2, "key" => 3,
        name => panic!("unexpected argument {name}"),
    };
    let inner = |p| {
        let e = main.body.iter().find_map(|s| match s {
            Stmt::Set(i, e) if *i == p => Some(e),
            _ => None,
        }).expect("initializer");
        let Value::Aggregate(fields) = &e.kind else { panic!("record") };
        let Value::Address(r) = &fields[0].kind else { panic!("stored borrow") };
        assert!(!r.pointer && r.projections.is_empty());
        address(r.root)
    };
    let args = |edge: &InstanceCall, ptr: bool| {
        let [x, y] = edge.args.as_slice() else { panic!("two arguments") };
        let input = |e: &Value| {
            let Value::Address(p) = e else { panic!("reference") };
            assert!(p.pointer == ptr && p.projections.is_empty());
            p.root
        };
        [input(&x.kind), input(&y.kind)]
    };
    let [entry, key] = args(call, false);
    assert_eq!([address(entry), address(key)], [2,3]);
    let referents = [inner(entry), inner(key)];
    let mut route = vec![];
    loop {
        let f = target(call);
        let s = &reflected.signatures[&f.name];
        assert_eq!(s.definition, f.definition);
        if f.name == method {
            assert!(call.substitutions.is_empty());
        } else {
            assert_eq!(call.substitutions, [decl_key, Ty::U64, decl_entry]);
        }
        assert_eq!(f.result, call.result);
        assert!(matches!(f.result, Ty::Borrow { mutable: false, pointee } if pointee.ty() == Ty::U64));
        assert!(s.reading.statics.is_empty());
        let [position] = s.reading.positions.as_slice() else { panic!("one output") };
        let loans = position.iter().map(|l| match *l {
            Lifetime::Own(0) => address(entry),
            Lifetime::Own(1) => address(key),
            Lifetime::Inner(i) if i < 2 => referents[i],
            _ => panic!("unexpected origin {l:?}"),
        }).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        route.push(format!("{}({loans})", f.name));
        let (path, result) = match returned(f) {
            Value::Call(next) if route.len() < 3 => {
                assert_eq!(args(next, true), [0,1]);
                call = next;
                continue;
            }
            Value::ReadPlace(p) if p.pointer && matches!(p.projections.as_slice(),
                [Projection::Field { ordinal: 0 }]) =>
                (["self.value", "q.value"][p.root as usize], referents[p.root as usize]),
            Value::Address(p) if p.pointer && matches!(p.projections.as_slice(),
                [Projection::Field { ordinal: 1 }]) =>
                (["&self.number", "&q.number"][p.root as usize], address([entry,key][p.root as usize])),
            other => panic!("unexpected result {other:?}"),
        };
        assert_eq!(f.name, method);
        return Ok(format!("accept {} {path} -> {result}", route.join(" ")))
    }
}

#[test]
#[ignore = "offline comparison of borrowed query results"]
fn grid() {
    for tied in 0..2 {
        for body in 0..4 {
            for depth in 0..3 {
                for alias in 0..2 {
                    for change in 0..5 {
                        for after in 0..2 {
                            let src = source(tied != 0, body, depth, alias != 0, change, after != 0);
                            let verdict = match observe(&src) {
                                Ok(result) => result,
                                Err(d) if d.message.starts_with("lifetime may not live long enough") =>
                                    "refuse lifetime".to_string(),
                                Err(d) if d.message.starts_with("this value is lent") =>
                                    "refuse loan".to_string(),
                                Err(d) => panic!("{}\n{src}", d.message),
                            };
                            println!("query-loan-v1 {tied} {body} {depth} {alias} {change} {after} {verdict}");
                        }
                    }
                }
            }
        }
    }
}
