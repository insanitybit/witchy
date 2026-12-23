//! Offline comparison of impl intersection, method selection and the
//! instantiated associated result. The two declarations bind X and Y
//! independently, even when their printed patterns use the same names.
use crate::compiler::{check, instances, parse};

const PRELUDE: &str = "trait Observe<A, B>:
    type Out
    fn choose(self: &Self, x: A, y: B) -> Self.Out
type Tag<X>:
    item: X
type Duo<A, B>:
    left: A
    right: B
";

const HEADS: [(&str, &str); 12] = [
    ("X", "Y"), ("Y", "X"), ("X", "X"), ("Tag<X>", "X"),
    ("Tag<Y>", "X"), ("X", "Tag<Y>"), ("Tag<Tag<X>>", "Tag<X>"),
    ("Y", "Tag<X>"), ("U64", "Bool"), ("Bool", "X"),
    ("Tag<U64>", "Bool"), ("Bool", "Tag<Tag<Y>>"),
];

fn header(i: usize) -> String {
    let (a, b) = HEADS[i];
    let (ty, value) = [
        ("X", "self.left"), ("Y", "self.right"),
        ("Tag<X>", "Tag(self.left)"), ("Tag<Y>", "Tag(self.right)"),
    ][i % 4];
    format!("impl<X, Y> Observe<{a}, {b}> for Duo<X, Y>:
    type Out = {ty}
    fn choose(self: &Duo<X, Y>, x: {a}, y: {b}) -> {ty}:
        return {value}
")
}

fn literal(t: &str) -> String {
    match t {
        "U64" => "42".into(),
        "Bool" => "true".into(),
        _ => format!("Tag({})", literal(t.strip_prefix("Tag<").unwrap().strip_suffix('>').unwrap())),
    }
}

fn request(which: usize, x: &str, y: &str) -> String {
    let (a, b) = HEADS[which];
    let argument = |name: &str| name.replace('X', x).replace('Y', y);
    let (a, b) = (argument(a), argument(b));
    format!("fn read<A, B, W: Observe<A, B>>(v: &W, x: A, y: B) -> (W as Observe<A, B>).Out:
    return v.choose(x, y)
fn main():
    let p: Duo<{x}, {y}> = Duo({}, {})
    let a: {a} = {}
    let b: {b} = {}
    let _ = read(&p, a, b)
", literal(x), literal(y), literal(&a), literal(&b))
}

fn selected(source: &str, ids: [usize; 2]) -> Result<String, crate::diagnostic::Diagnostic> {
    let program = check::program(&parse(source)?)?;
    let declarations = program.impls.own("Observe", "Duo");
    assert_eq!(declarations.len(), 2);
    let mut methods = declarations.iter().map(|h| (h.at, h.method("choose"))).collect::<Vec<_>>();
    methods.sort_by_key(|m| m.0);
    let plan = instances::prepare(program)?;
    let mut called = plan.instances.iter().filter(|f| f.function.name.starts_with("Duo.choose#"));
    let body = called.next().expect("missing selected method");
    assert!(called.next().is_none());
    let pos = methods.iter().position(|(_, m)| m == &body.function.name).unwrap();
    let ty = body.function.result;
    let mut readers = plan.instances.iter().filter(|f| f.function.name == "read");
    assert_eq!(readers.next().unwrap().function.result, ty);
    assert!(readers.next().is_none());
    let name = |t| plan.types.type_name(t).unwrap();
    let [x, y] = body.arguments.as_slice() else { panic!("expected two receiver arguments") };
    Ok(format!("body {} {} {} {}", ids[pos], name(*x), name(*y), name(ty)))
}

#[test]
#[ignore = "offline nested impl selection comparison"]
fn grid() {
    for i in 0..HEADS.len() {
        for j in 0..HEADS.len() {
            let base = format!("{PRELUDE}{}{}", header(i), header(j));
            let source = format!("{base}fn main():\n    return\n");
            let pair = classify(&source);
            println!("selection-v1 {i} {j} {pair}");
            if pair == "overlap" { continue; }
            for (k, (x, y)) in [("U64","Bool"), ("Bool","U64"), ("Tag<Bool>","Bool"), ("U64","U64")].iter().enumerate() {
                for (q, which) in [i, j, 0, 10].into_iter().enumerate() {
                    let source = format!("{base}{}", request(which, x, y));
                    let answer = match selected(&source, [i,j]) {
                        Ok(r) => r,
                        Err(e) if e.message.contains("does not implement `Observe<") => "missing".into(),
                        Err(e) => panic!("{i} {j} {k} {q}: {}\n{source}", e.message),
                    };
                    println!("selection-v1 {i} {j} {k} {q} {answer}");
                }
            }
        }
    }
    scoped_headers();
}

// The blanket receiver X can be a Duo<X,Y> from the other header.
// Reusing a single scope would report an infinite type instead.
fn scoped_headers() {
    let base = "trait Agreement<A, B>:
    const ID: U64
type Tag<X>:
    item: X
type Duo<A, B>:
    left: A
    right: B
";
    let patterns = [
        "X, Tag<X>", "Tag<X>, X", "U64, X", "X, Bool",
        "Duo<X, Y>, Tag<Duo<X, Y>>", "Tag<Duo<X, Y>>, Duo<X, Y>", "X, Tag<X>", "U64, X",
    ];
    let decl = |i: usize| {
        let (vars, receiver) = if i < 4 { ("X", "X") } else { ("X, Y", "Duo<X, Y>") };
        format!("impl<{vars}> Agreement<{}> for {receiver}:\n    const ID: U64 = {i}\n", patterns[i])
    };
    for i in 0..patterns.len() {
        for j in 0..patterns.len() {
            let source = format!("{base}{}{}fn main():\n    return\n", decl(i), decl(j));
            let verdict = classify(&source);
            println!("selection-v1 scopes {i} {j} {verdict}");
        }
    }
}

fn classify(source: &str) -> &'static str {
    match parse(source).and_then(|p| check::program(&p)) {
        Ok(_) => "apart",
        Err(e) if e.message.contains("overlaps another") => "overlap",
        Err(e) => panic!("{}\n{source}", e.message),
    }
}
