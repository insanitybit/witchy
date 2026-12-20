//! Small programs about loans, one for each seed, the same on every machine and every run.
//!
//! A program stays inside the part of the language `witchyc emit-core` writes in the core: numbers,
//! records and sums of numbers and references, `&`/`&mut` borrows and reborrows, field reads and
//! writes, assignment, `if`, `match`, `while` with `break` and `continue`, calls through signatures
//! with lifetime parameters (shared and invariant positions, outlives bounds), references returned,
//! a `Vec<U64>` read by `cell` and closed. The generator follows the loans it makes and writes a
//! program it expects both checkers to accept. Then, for most seeds, it makes one change near the
//! line between accepted and refused: a use after a conflicting access, a conflicting access before
//! a use, a lifetime swapped or a bound dropped in a signature, a write through a shared reference,
//! a borrow of a block's local kept past the block, a `Vec` closed before a read of its element.
//!
//! The order of the random draws is part of the result: `golden` pins it.
use crate::random::Random;
use regex::Regex;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

const HEADER: &str = "import console
import vec

type Pair:
    a: U64
    b: U64

type Ref1<'a>:
    r: &'a U64
    n: U64

type Two<'a, 'b>:
    x: &'a U64
    y: &'b U64

type Opt<'a>:
    Has(&'a U64)
    Nothing

type Res<'a>:
    Good(&'a U64)
    Bad(U64)
";

const REF: &str = "&U64";
const MREF: &str = "&mut U64";
const FIELDS: [&str; 2] = ["a", "b"];
const SIDES: [&str; 2] = ["x", "y"];

type Type = &'static str;
/// What a value borrows: each root, and whether by `&mut`.
type Loans = BTreeSet<(String, bool)>;

fn is_view(ty: Type) -> bool {
    matches!(ty, "Ref1" | "Two" | "Opt" | "Res")
}

fn is_number_or_pair(ty: Type) -> bool {
    matches!(ty, "U64" | "Pair")
}

fn loan(root: &str, unique: bool) -> Loans {
    Loans::from([(root.to_owned(), unique)])
}

#[derive(Clone, Copy, PartialEq)]
enum Mutation {
    UseDead,
    KillLive,
    Signature,
    WriteUnderReborrow,
    Escape,
    CloseEarly,
    Swap,
}

impl Mutation {
    const ALL: [Self; 7] = [Self::UseDead, Self::KillLive, Self::Signature, Self::WriteUnderReborrow, Self::Escape, Self::CloseEarly, Self::Swap];

    fn name(self) -> &'static str {
        match self {
            Self::UseDead => "use-dead",
            Self::KillLive => "kill-live",
            Self::Signature => "signature",
            Self::WriteUnderReborrow => "write-under-reborrow",
            Self::Escape => "escape",
            Self::CloseEarly => "close-early",
            Self::Swap => "swap",
        }
    }
}

/// A local of the program being written, with the loans the generator thinks it holds.
struct Value {
    name: String,
    ty: Type,
    mutable: bool,
    loans: Loans,
    /// A conflicting access was made since: a use now is refused.
    dead: bool,
    /// Its block ended, or it was moved or closed.
    gone: bool,
    depth: usize,
}

impl Value {
    fn new(name: &str, ty: Type, mutable: bool, loans: Loans, depth: usize) -> Self {
        Self { name: name.to_owned(), ty, mutable, loans, dead: false, gone: false, depth }
    }

    /// A reference, or a value that holds one.
    fn borrows(&self) -> bool {
        self.ty.starts_with('&') || is_view(self.ty)
    }
}

/// A function `main` may call: its source, and what a call does to loans.
#[derive(Clone)]
struct Helper {
    name: String,
    params: Vec<Type>,
    result: Option<Type>,
    /// The arguments the result borrows from.
    borrows: Vec<usize>,
    /// The place and the value written through its `&mut`.
    writes: Option<(usize, usize)>,
    source: String,
}

pub struct Program {
    pub text: String,
    /// The change made, or `none`.
    pub mutation: &'static str,
}

/// A function of its own over what holds references and what points at a holder: a reference read
/// out through one (`o.r`), a part lent through it (`&o.r`), a number read and written through two
/// layers (`**m`, `*m = n`), and a `&mut` lent on from its slot. The steps are drawn freely, with
/// conflicting writes between: whether a program is accepted is what the two checkers decide.
fn holders(seed: u64) -> String {
    const STEPS: &[(&str, Option<(&str, Type)>)] = &[
        ("let # = &h", Some(("o", "&Ref1"))), ("let # = &w", Some(("o", "&Ref1"))),
        ("let # = @o.r", Some(("q", REF))), ("let # = (*@o).r", Some(("q", REF))), ("let # = h.r", Some(("q", REF))),
        ("let # = &@o.n", Some(("q", REF))), ("let # = &@m", Some(("k", "& &mut"))),
        ("let # = &mut *u", Some(("e", MREF))), ("let # = &mut u", Some(("m", "&mut &mut"))),
        ("let # = &mut **@m", Some(("e", MREF))), ("let # = &**@m", Some(("q", REF))),
        ("let # = &@q", Some(("d", "& &"))), ("let # = *@d", Some(("q", REF))),
        ("a = a + 1", None), ("b = 4", None), ("c = 5", None), ("h.n = 7", None), ("w.n = h.n", None),
        ("**@m = 6", None), ("*@e = 8", None), ("*u = 9", None), ("t = t + *@q", None), ("t = t + **@d", None),
        ("t = t + *@o.r", None), ("t = t + @o.n", None), ("t = t + **@k", None), ("t = t + **@m", None), ("t = t + *u", None),
        ("if t > 3:\n        a = 2", None), ("if t > 3:\n        t = t + *@q", None), ("while t < 3:\n        t = t + 1 + *@q", None),
    ];
    let mut random = Random::new(seed);
    let mut made: Vec<(String, Type)> = Vec::new();
    let mut body = String::from("\nfn check_holders() -> U64:\n    let mut a: U64 = 1\n    let mut b: U64 = 2\n    let mut c: U64 = 3\n    let mut t: U64 = 0\n    let mut h = Ref1(&a, 1)\n    let mut w = Ref1(&b, 2)\n    let mut u = &mut c\n");
    let wanted = |hole: &str| match hole { "o" => "&Ref1", "q" => REF, "k" => "& &mut", "e" => MREF, "m" => "&mut &mut", _ => "& &" };
    let mut steps = 6 + random.below(9);
    for _ in 0..200 {
        if steps == 0 { break; }
        let (text, makes) = STEPS[random.below(STEPS.len())];
        // What every holder borrows is written less often, so that about half are accepted.
        if (text.starts_with("a =") || text.starts_with("b =") || text.starts_with("h.n") || text.starts_with("c =") || text.contains("a = 2") || text == "let # = &mut u") && random.below(4) > 0 { continue; }
        let mut line = text.to_owned();
        if let Some(at) = text.find('@') {
            let hole = &text[at + 1..at + 2];
            let held: Vec<&String> = made.iter().filter(|(_, ty)| *ty == wanted(hole)).map(|(name, _)| name).collect();
            if held.is_empty() { continue; }
            // The latest more often: a longer chain of loans, and fewer uses of what is long dead.
            let pick = if random.below(3) > 0 { held.len() - 1 } else { random.below(held.len()) };
            line = text.replace(&format!("@{hole}"), held[pick]);
        }
        if let Some((prefix, ty)) = makes {
            let name = format!("{prefix}{}", made.len());
            line = line.replace('#', &name);
            made.push((name, ty));
        }
        body.push_str(&format!("    {line}\n"));
        steps -= 1;
    }
    body.push_str("    return t + a\n");
    body
}

/// `count` of `steps`, in any order: `#` is a new name and `@` one made before, the latest more
/// often. A step `rare` picks out is taken one time in four: one that uses what is lent, kept rare
/// so that many programs are accepted.
fn draw(random: &mut Random, body: &mut String, steps: &[&str], count: usize, prefix: &str, rare: impl Fn(&str) -> bool) {
    let (mut made, mut left) = (0, count);
    while left > 0 {
        let text = steps[random.below(steps.len())];
        if rare(text) && random.below(4) > 0 { continue; }
        if text.contains('@') && made == 0 { continue; }
        let mut line = text.to_owned();
        if text.contains('@') { line = text.replace('@', &format!("{prefix}{}", if random.below(3) > 0 { made - 1 } else { random.below(made) })); }
        if text.contains("let # =") || text.contains("let mut # =") { line = line.replace('#', &format!("{prefix}{made}")); made += 1; }
        // A name a step uses for itself alone.
        line = line.replace('#', &left.to_string());
        body.push_str(&format!("    {line}\n"));
        left -= 1;
    }
}

/// An array of `&mut`: read, written and reborrowed through literal and variable indexes, and
/// what it borrows used beside it.
fn arrays(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "let # = &mut *a[0]", "let # = &mut *a[1]", "let # = &mut *a[i]", "let # = &*a[0]", "let # = &*a[i]",
        "*a[0] = 5", "*a[1] = t", "*a[i] = 6", "*a[i] = *a[0] + 1", "t = t + *a[0]", "t = t + *a[i]",
        "t = t + *@", "t = t + *@", "t = t + *@", "i = 1", "x = 7", "y = 8", "t = t + x", "t = t + y",
        "if t > 3:\n        *a[i] = 2", "if t > 3:\n        t = t + *@", "while t < 3:\n        t = t + 1 + *a[i]",
    ];
    let mut random = Random::new(seed);
    let mut body = String::from("\nfn check_arrays() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut t: U64 = 0\n    let mut i: U64 = 0\n    let mut a = [&mut x, &mut y]\n");
    let count = 4 + random.below(7);
    draw(&mut random, &mut body, STEPS, count, "r", |text| text.ends_with(" x") || text.ends_with(" y") || text.starts_with("x =") || text.starts_with("y ="));
    body.push_str("    return t\n");
    body
}

/// A record whose field is a sum that holds a `&mut`: matched through `&`, `&mut` and by value,
/// lent to functions, its part lent and kept, and what it borrows used beside it.
fn sums(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "match &mut h.item:\n        Full(r):\n            **r = 3\n        Empty:\n            t = 1",
        "match &mut h.item:\n        Full(r):\n            t = t + x\n            **r = 3\n        Empty:\n            t = 1",
        "match &mut h.item:\n        Full(r):\n            **r = 3\n            t = t + **r\n        Empty:\n            x = 4",
        "match &h.item:\n        Full(r):\n            t = t + **r\n        Empty:\n            t = 2",
        "let # = &h.item", "let # = &h.item", "let # = &mut h.item",
        "match @:\n        Full(r):\n            t = t + **r\n        Empty:\n            t = 5",
        "match @:\n        Full(r):\n            t = t + **r\n        Empty:\n            t = 5",
        "t = t + look_kept(&h)", "change_kept(&mut h)", "x = 7", "t = t + x",
        "h.item = Full(&mut y)", "h.item = Empty", "h = Kept(Full(&mut y))", "y = 6", "t = t + y",
        "if let Full(r) = &mut h.item:\n        **r = 5", "if let Full(r) = &h.item:\n        t = t + **r",
        "*only.at = 4", "t = t + *only.at", "let # = &mut *only.at\n    *# = 6\n    t = t + *only.at", "z = 3", "t = t + z",
    ];
    let mut random = Random::new(seed);
    let mut body = String::from("\ntype Filling<'a>:\n    Full(&'a mut U64)\n    Empty\n\ntype Kept<'a>:\n    item: Filling<'a>\n\ntype Only<'a>:\n    at: &'a mut U64\n\nfn look_kept(h: &Kept) -> U64:\n    match &h.item:\n        Full(r):\n            return **r\n        Empty:\n            return 0\n\nfn change_kept(h: &mut Kept):\n    match &mut h.item:\n        Full(r):\n            **r = 9\n        Empty:\n            return\n\nfn check_sums() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut z: U64 = 3\n    let mut t: U64 = 0\n    let only = Only(&mut z)\n    let mut h = Kept(Full(&mut x))\n");
    let count = 3 + random.below(6);
    draw(&mut random, &mut body, STEPS, count, "p", |text| text == "x = 7" || text.contains("t + x") || beside(text) || text.ends_with("+ y") || text.ends_with("+ z") || text.starts_with("z ="));
    if random.below(2) == 0 { body.push_str("    let Kept(last) = h\n    match last:\n        Full(r):\n            *r = 8\n        Empty:\n            return t\n"); }
    body.push_str("    return t\n");
    body
}

/// What a body drawn for a container starts with.
const CONTAINER: &str = "(allocator: &Allocator) -> U64:
    let mut x: U64 = 1
    let mut y: U64 = 2
    let mut t: U64 = 0
";
fn beside(text: &str) -> bool { text.contains("t + x") || text.contains("&mut y") || text.starts_with("x =") || text.starts_with("y =") }

/// A `Vec` of `&mut`: its elements written and read through by index, lent, walked, lent as a slice, put in and taken out, and what
/// they borrow used beside it.
fn vectors(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "match v.at(0):\n        Ok(r):\n            t = t + **r\n        Err(e):\n            t = e",
        "match v.at_mut(0):\n        Ok(r):\n            **r = 3\n        Err(e):\n            t = e",
        "match v.at_mut(0):\n        Ok(r):\n            t = t + x\n            **r = 3\n        Err(e):\n            t = e",
        "match v.at_mut(0):\n        Ok(r):\n            **r = 3\n            t = t + v.len()\n        Err(e):\n            t = e",
        "match v.take_last_mut():\n        Ok(r):\n            *r = 8\n        Err(e):\n            t = e",
        "match v.take_last_mut():\n        Ok(r):\n            *r = 8\n            v.put_back(r)\n        Err(e):\n            t = e",
        "for r in &mut v:\n        **r = 4", "for r in &v:\n        t = t + **r", "for r in &mut v:\n        t = t + x\n        **r = 4",
        "let # = v.elements()", "let # = v.elements_mut()", "t = t + read_each(@)", "t = t + read_each(@)", "bump_each(@)",
        "t = t + read_each(v.elements())", "bump_each(v.elements_mut())", "v.put_back(&mut y)", "x = 7", "t = t + x", "t = t + v.len()",
        "*v[0] = 5", "*v[0] = x", "t = t + *v[0]", "*v[t] = *v[0] + 1", "t = t + *v[0] + x",
        "if t < 99:\n        let p = &mut *v[0]\n        *p = 6", "if t < 99:\n        let p = &mut *v[0]\n        t = t + *v[0]\n        *p = 6",
        "if t < 99:\n        let p = &*v[0]\n        *v[0] = 6\n        t = t + *p", "if t < 99:\n        let p = &*v[0]\n        t = t + *p + *v[0]",
    ];
    let mut random = Random::new(seed);
    let mut body = format!("\nfn read_each(all: &[&mut U64]) -> U64:\n    let mut t: U64 = 0\n    for r in all:\n        t = t + **r\n    return t\n\nfn bump_each(all: &mut [&mut U64]):\n    for r in all:\n        **r = **r + 1\n\nfn check_vectors{CONTAINER}    let made: Result<Vec<&mut U64>, U64> = Vec.with_capacity(allocator, 9)\n    let mut v = match made:\n        Ok(v):\n            v\n        Err(e):\n            return e\n    v.put_back(&mut x)\n");
    let count = 3 + random.below(6);
    draw(&mut random, &mut body, STEPS, count, "s", beside);
    if random.below(2) == 0 { body.push_str("    v.discard()\n    x = 9\n    t = t + x\n"); }
    body.push_str("    return t\n");
    body
}

/// A map from numbers to `&mut`, and a box of one; and a trait implemented for references, called
/// through one and through a type parameter.
fn maps(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "match m.get(&7):\n        Ok(r):\n            t = t + **r\n        Err(e):\n            t = 1",
        "match m.get_mut(&7):\n        Ok(r):\n            **r = 3\n        Err(e):\n            t = 1",
        "match m.get_mut(&7):\n        Ok(r):\n            t = t + x\n            **r = 3\n        Err(e):\n            t = 1",
        "match m.remove(&7):\n        Ok(e):\n            let Entry(key, r) = e\n            *r = key\n        Err(e):\n            t = 1",
        "match m.insert(8, &mut y):\n        Ok:\n            t = 2\n        Err(e):\n            return 1",
        "let made#: Result<Box<&mut U64>, &mut U64> = memory.try_box(allocator, &mut y)\n    match made#:\n        Ok(b):\n            let r = memory.unbox(b)\n            *r = 6\n        Err(r):\n            *r = 5",
        "let # = &y", "let # = &y", "t = t + @.area()", "t = t + twice(&@)", "t = t + twice(&m.len())", "x = 7", "y = 8", "t = t + x", "t = t + m.len()",
    ];
    let mut random = Random::new(seed);
    let mut body = format!("\ntrait Area:\n    fn area(self: &Self) -> U64\n\nimpl Area for U64:\n    fn area(self: &U64) -> U64:\n        return *self + 1\n\nimpl<T: Any + Area> Area for &T:\n    fn area(self: &&T) -> U64:\n        let inner = *self\n        return inner.area()\n\nfn twice<T: Any + Area>(shape: &T) -> U64:\n    return shape.area() * 2\n\nfn check_maps{CONTAINER}    let made: Result<HashMap<U64, &mut U64>, U64> = HashMap.new(allocator, 8)\n    let mut m = match made:\n        Ok(m):\n            m\n        Err(e):\n            return e\n    match m.insert(7, &mut x):\n        Ok:\n            t = 1\n        Err(e):\n            return 1\n");
    let count = 3 + random.below(5);
    draw(&mut random, &mut body, STEPS, count, "q", beside);
    if random.below(2) == 0 { body.push_str("    m.discard()\n    x = 9\n    t = t + x\n"); }
    body.push_str("    return t\n");
    body
}

/// Writes and calls through a `&mut` held by a local, which grow what its target borrows; and
/// records and variants whose type ties a `&mut` to a reference beside it, built, opened, matched
/// and handed over, with what they borrow used beside them.
fn ties(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "let # = &mut w", "let # = &mut w", "let # = &mut w", "(*@).f = &y", "(*@).f = &z", "(*@).n = 4", "keep(@, &y)", "keep(@, &z)",
        "if t > 3:\n        (*@).f = &y", "if t > 3:\n        keep(@, &z)\n    else:\n        t = t + 1", "while t < 3:\n        t = t + 1\n        (*@).f = &y",
        "let q# = &mut *@\n    (*q#).f = &z", "let q# = &mut (*@).n\n    (*@).f = &y\n    *q# = 5",
        "w.f = &y", "w.f = &z", "keep(&mut w, &z)", "t = t + *w.f", "t = t + *w.f", "t = t + w.n",
        "let mut k# = Tie(&mut w, &y)\n    (*k#.m).f = k#.u", "let k# = Tie(&mut w, &z)\n    t = t + *k#.u", "let k# = Tie(&mut w, &z)\n    give(k#)", "let k# = (&mut w, &z)\n    t = t + *k#.1",
        "let k# = Tie(&mut w, &y)\n    let Tie(m#, u#) = k#\n    (*m#).f = u#", "let k# = Tie(&mut w, &y)\n    y = 8\n    t = t + *k#.u",
        "let k#: Pick = Both(&mut w, &z)\n    match k#:\n        Both(m, u):\n            (*m).f = u\n        Neither:\n            t = 1",
        "let k#: Pick = Neither\n    t = t + look(k#, &y)", "t = t + look(Neither, &z)", "t = t + look(Both(&mut w, &z), &y)", "let k# = pick(&mut w, t)\n    t = t + look(k#, &y)",
        "x = 7", "y = 8", "z = 9", "t = t + y", "t = t + z",
    ];
    let mut random = Random::new(seed);
    let mut body = String::from("\ntype Peek<'a>:\n    n: U64\n    f: &'a U64\n\ntype Tie<'m, 'a>:\n    m: &'m mut Peek<'a>\n    u: &'a U64\n\ntype Pick<'m, 'a>:\n    Both(&'m mut Peek<'a>, &'a U64)\n    Neither\n\nfn keep<'a>(m: &mut Peek<'a>, u: &'a U64):\n    (*m).f = u\n\nfn give<'m, 'a>(h: Tie<'m, 'a>):\n    let Tie(m, u) = h\n    (*m).f = u\n\nfn look<'m, 'a>(p: Pick<'m, 'a>, u: &'a U64) -> U64:\n    match p:\n        Both(m, v):\n            (*m).f = u\n            return *v\n        Neither:\n            return *u\n\nfn pick<'m, 'a>(m: &'m mut Peek<'a>, n: U64) -> Pick<'m, 'a>:\n    if n > 3:\n        return Neither\n    let u = (*m).f\n    return Both(m, u)\n\nfn check_ties() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut z: U64 = 3\n    let mut t: U64 = 0\n    let mut w = Peek(1, &x)\n");
    let count = 3 + random.below(6);
    draw(&mut random, &mut body, STEPS, count, "r", |text| ["x =", "y =", "z ="].iter().any(|s| text.starts_with(s)) || text.contains("y = 8"));
    body.push_str("    t = t + *w.f\n    return t\n");
    body
}

/// Values with no name lent `&mut`: written by the call, given back for its result, or lent beside
/// what they come to hold; two places that hold references exchanged in place; and a trait for
/// two reference types.
fn unnamed(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "t = t + put(&mut Peek(1, &x), &y)", "t = t + put(&mut Peek(1, &z), &x)", "t = t + Peek(t, &y).bump(&z)", "t = t + raise(&mut 4)",
        "let # = swap(&mut Peek(1, &x), &y)", "let # = swap(&mut Peek(1, &y), &z)", "let # = swap(&mut v, &z)", "t = t + *same(&mut Peek(1, &x), &y).f", "t = t + put(same(&mut Peek(1, &y), &x), &z)",
        "let k# = same(&mut Peek(1, &x), &y)\n    t = t + *k#.f", "keep(&mut Peek(1, &x), &mut v)", "keep(&mut v, &mut Peek(1, &z))", "keep(&mut v, &mut w)",
        "memory.exchange(&mut v, &mut w)", "memory.exchange(&mut v, &mut w)", "memory.exchange(&mut v.f, &mut w.f)", "memory.exchange(&mut v.n, &mut w.n)", "memory.exchange(&mut p, &mut q)",
        "if t > 3:\n        memory.exchange(&mut v, &mut w)", "while t < 3:\n        t = t + 1\n        memory.exchange(&mut v, &mut w)", "let e# = &mut v\n    memory.exchange(e#, &mut w)",
        "if t > 2:\n        let c# = t\n        let mut d# = Peek(1, &c#)\n        memory.exchange(&mut v, &mut d#)", "if t > 2:\n        let c# = t\n        t = t + put(&mut Peek(1, &c#), &x)",
        "t = t + *@", "t = t + *@", "t = t + *v.f", "t = t + *w.f", "t = t + *p", "t = t + *q", "let i# = &y\n    t = t + twice(&i#)", "let i# = t == 2\n    let j# = &i#\n    t = t + twice(&j#)",
        "x = 7", "y = 8", "z = 9", "t = t + y", "t = t + z",
    ];
    let mut random = Random::new(seed);
    let mut body = String::from("\ntype Peek<'a>:\n    n: U64\n    f: &'a U64\n\nimpl<'a> Peek<'a>:\n    fn bump(self: &mut Peek<'a>, u: &'a U64) -> U64:\n        self.f = u\n        return *self.f\n\ntrait Area:\n    fn area(self: &Self) -> U64\n\nimpl Area for &U64:\n    fn area(self: &&U64) -> U64:\n        return **self\n\nimpl Area for &Bool:\n    fn area(self: &&Bool) -> U64:\n        return 1\n\nfn twice<T: Any + Area>(shape: &T) -> U64:\n    return shape.area() * 2\n\nfn raise(n: &mut U64) -> U64:\n    *n = *n + 1\n    return *n\n\nfn put<'a>(m: &mut Peek<'a>, u: &'a U64) -> U64:\n    (*m).f = u\n    return *(*m).f\n\nfn swap<'a>(m: &mut Peek<'a>, u: &'a U64) -> &'a U64:\n    let old = (*m).f\n    (*m).f = u\n    return old\n\nfn same<'m, 'a>(m: &'m mut Peek<'a>, u: &'a U64) -> &'m mut Peek<'a>:\n    (*m).f = u\n    return m\n\nfn keep<'a>(m: &mut Peek<'a>, o: &mut Peek<'a>):\n    (*m).f = (*o).f\n\nfn check_unnamed() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut z: U64 = 3\n    let mut g: U64 = 4\n    let mut h: U64 = 5\n    let mut t: U64 = 0\n    let mut v = Peek(1, &x)\n    let mut w = Peek(2, &y)\n    let mut p = &mut g\n    let mut q = &mut h\n");
    let count = 3 + random.below(6);
    draw(&mut random, &mut body, STEPS, count, "r", |text| ["x =", "y =", "z ="].iter().any(|s| text.starts_with(s)));
    body.push_str(random.choice(&["    return t\n", "    t = t + *v.f\n    return t\n", "    *p = 3\n    return t + h\n", "    return t + *w.f\n"]));
    body
}

/// A function whose parameter holds `&mut`s: its fields assigned, read, lent on and returned
/// through the parameter, through a second reference and by an index not known.
fn cursors(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "(*d).q = v", "(*d).q = w", "(*d).r = u", "(*d).r = &*(*d).q", "(*d).q = &mut *(*d).s", "(*d).s = &mut *(*d).q", "(*d).item = p",
        "let # = &mut *(*d).q", "let # = &mut *(*d).s", "let # = &mut d.item.n", "let # = &mut d.item.n", "let # = &mut d.item.m", "let # = &mut d.cells[i]", "let # = &mut d.cells[0]",
        "let # = f.cur\n    t = t + 1", "let # = &mut f.cur.item.n", "let # = &mut *f.cur.q",
        "*@ = 3", "*@ = *@ + 1", "t = t + *@", "t = t + *@",
        "d.item.n = 4", "d.item.m = 5", "*d.q = 6", "d.cells[i] = 2", "d.cells[1] = d.cells[i] + 1", "d.k = 1",
        "f.cur.item.n = 4", "f.cur.q = v", "f.cur.r = u", "*f.cur.s = 5", "f.cur.cells[i] = 3",
        "*lend(v) = 7", "*lend(&mut d.item.n) = t", "*lend(&mut *d.q) = 8", "t = t + *lend(&mut t)",
        "if t > 3:\n        (*d).q = v\n    else:\n        (*d).r = u", "while t < 3:\n        t = t + 1\n        d.item.n = t",
        "t = t + *d.q", "t = t + *d.r", "t = t + *d.s", "t = t + d.item.n", "t = t + d.cells[i]", "t = t + d.cells.len()", "t = t + f.cur.item.m", "t = t + *u",
    ];
    const ENDS: &[(&str, &str)] = &[
        ("U64", "t"), ("U64", "t"), ("U64", "t"), ("U64", "t"), ("&'m mut U64", "&mut d.item.n"), ("&'a mut U64", "&mut d.item.n"), ("&'m U64", "&d.item.m"), ("&'a U64", "&d.item.m"),
        ("&'m mut U64", "&mut d.cells[i]"), ("&'a mut U64", "&mut d.cells[i]"), ("&'a U64", "d.r"), ("&'m mut U64", "&mut *d.q"), ("&'a mut U64", "&mut *d.q"), ("&'m mut U64", "&mut f.cur.item.m"), ("&'a U64", "f.cur.r"),
    ];
    let mut random = Random::new(seed);
    let (result, end) = random.choice(ENDS);
    let mut body = format!("\ntype Parts:\n    n: U64\n    m: U64\n\ntype Cur<'a>:\n    q: &'a mut U64\n    r: &'a U64\n    s: &'a mut U64\n    item: &'a mut Parts\n    cells: &'a mut [U64; 3]\n    k: U64\n\ntype Far<'f, 'a>:\n    cur: &'f mut Cur<'a>\n\nfn lend(x: &mut U64) -> &mut U64:\n    return x\n\nfn check_cursors<'m, 'f, 'a>(d: &'m mut Cur<'a>, f: &'m mut Far<'f, 'a>, v: &'a mut U64, w: &'m mut U64, u: &'a U64, p: &'a mut Parts, i: U64) -> {result}:\n    let mut t: U64 = 0\n");
    let count = 2 + random.below(5);
    draw(&mut random, &mut body, STEPS, count, "r", |text| ["= w", "&*(*d)", "&mut *(*d).s\n", "= v", "= p"].iter().any(|s| text.contains(s)));
    body.push_str(&format!("    return {end}\n"));
    // The same from where the record is made: what the fields held before and hold after is used.
    const OUTER: &[&str] = &[
        "c.q = &mut z", "c.q = &mut y", "c.r = &z", "c.item = &mut o", "*c.q = 4", "c.item.n = 5", "c.cells[j] = 6", "t = t + *c.q", "t = t + *c.r", "t = t + c.item.n", "t = t + c.cells[j]",
        "x = 7", "y = 8", "t = t + y", "t = t + z", "h.n = 2", "t = t + a[0]",
        "let # = &mut c.item.n", "let # = &mut c.cells[j]", "let # = &mut *c.s", "*@ = 2", "t = t + *@", "let # = &mut Far(&mut c)\n    t = t + 1",
        "let k# = &mut c\n    (*k#).q = &mut z\n    *k#.q = 3",
    ];
    body.push_str("\nfn check_made() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut z: U64 = 3\n    let mut g: U64 = 4\n    let mut t: U64 = 0\n    let j: U64 = 2\n    let mut h = Parts(1, 2)\n    let mut o = Parts(3, 4)\n    let mut a: [U64; 3] = [1, 2, 3]\n    let mut c = Cur(&mut x, &y, &mut g, &mut h, &mut a, 0)\n");
    let count = 2 + random.below(5);
    draw(&mut random, &mut body, OUTER, count, "r", |text| ["x =", "y =", "h.n", "+ a[", "&mut y"].iter().any(|s| text.contains(s)));
    body.push_str("    return t + *c.q + *c.r\n");
    body
}

/// Functions that copy references out from behind shared references, and closures that capture
/// what has no type written: numbers, references and records that a generic function, a `match`
/// or a tuple gives, while what they borrow is written.
fn captures(seed: u64) -> String {
    const STEPS: &[&str] = &[
        "let # = d.view.item", "let # = d.view.item", "let # = d.own", "let # = &d.view.k", "let # = &d.view.parts.n", "let # = e.shown.view.item",
        "let h# = d.view\n    let # = h#.item", "t = t + *@", "t = t + *@", "t = t + d.view.k", "t = t + d.view.parts.m", "t = t + *e.shown.own",
    ];
    const ENDS: &[(&str, &str)] = &[
        ("U64", "t"), ("&'a U64", "d.view.item"), ("&'a U64", "d.view.item"), ("&'a U64", "d.own"), ("&'m U64", "d.own"), ("&'a U64", "&d.view.k"), ("&'m U64", "&d.view.k"),
        ("&'a U64", "&d.view.parts.n"), ("&'a U64", "e.shown.view.item"), ("&'a U64", "e.shown.own"), ("&'s U64", "d.view.item"), ("&'a Parts", "d.view.parts"),
    ];
    let mut random = Random::new(seed);
    let (result, end) = random.choice(ENDS);
    let mut body = format!("\ntype Parts:\n    n: U64\n    m: U64\n\ntype View<'a>:\n    item: &'a U64\n    parts: &'a Parts\n    k: U64\n\ntype Shown<'m, 'a>:\n    view: &'m View<'a>\n    own: &'m U64\n\ntype Over<'x, 'm, 'a>:\n    shown: &'x Shown<'m, 'a>\n\nfn same<T>(x: T) -> T:\n    return x\n\nfn inner<'s, 'm, 'a>(d: &'s Shown<'m, 'a>) -> &'a U64:\n    return d.view.item\n\nfn check_copied<'s, 'x, 'm, 'a>(d: &'s Shown<'m, 'a>, e: &'s Over<'x, 'm, 'a>) -> {result}:\n    let mut t: U64 = 0\n");
    let count = 1 + random.below(4);
    draw(&mut random, &mut body, STEPS, count, "r", |_| false);
    body.push_str(&format!("    return {end}\n"));
    const MAKES: &[&str] = &[
        "let # = fn(n: U64) -> U64: n + a", "let # = fn(n: U64) -> U64: n + *r", "let # = fn(n: U64) -> U64: n * *q + a", "let # = fn(n: U64): n + a", "let # = fn(n: U64) -> U64: n + *inner(&s)",
        "t = t + @(2)", "t = t + @(t)", "t = t + @(2)", "x = 7", "y = 8", "a = 3", "t = t + *q", "t = t + *r", "t = t + x", "z = t",
        "let i# = same(&x)\n    let # = fn(n: U64) -> U64: n + *i#", "let i# = inner(&s)\n    let # = fn(n: U64) -> U64: n + *i#",
        "let (i#, j#) = (a, 4)\n    let # = fn(n: U64) -> U64: n * i# + j#", "let i# = same(a)\n    let # = fn(n: U64) -> U64:\n        let m = same(n)\n        let g = fn(k: U64) -> U64: k + m + i#\n        return g(2)",
        "if let Some(i#) = o:\n        let g = fn(n: U64) -> U64: n + i#\n        t = t + g(1)", "if let Some(i#) = w:\n        let g = fn(n: U64) -> U64: n + *i#\n        x = 9\n        t = t + g(1)",
    ];
    body.push_str("\nfn check_captured() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut z: U64 = 3\n    let mut t: U64 = 0\n    let mut a = same(x)\n    let p = Parts(4, 5)\n    let v = View(&y, &p, 6)\n    let s = Shown(&v, &z)\n    let r = same(&x)\n    let q = inner(&s)\n    let o: Option<U64> = Some(a)\n    let w: Option<&U64> = Some(&x)\n");
    let count = 2 + random.below(5);
    draw(&mut random, &mut body, MAKES, count, "c", |text| ["x =", "y =", "z ="].iter().any(|s| text.contains(s)));
    body.push_str("    return t + y\n");
    body
}

/// Records built of a reference to a reference beside what may be stored through it, by hand and
/// as a generator's, whose steps write one parameter's reference through another.
fn steps(seed: u64) -> String {
    const MAKES: &[&str] = &[
        "return Slot(slot, x)", "return Slot(slot, x)", "return Slot(slot, *slot)", "let made = Slot(slot, x)\n    return made", "*slot = x\n    return Slot(slot, x)",
        "let mut made = Slot(slot, x)\n    *made.at = made.x\n    return made", "return Slot(slot, &*x)",
    ];
    const READS: &[(&str, &str)] = &[
        ("&'a U64", "return made.x"), ("&'a U64", "return *made.at"), ("&'s U64", "return made.x"), ("&'s U64", "return &**made.at"), ("&'a U64", "return &**made.at"),
        ("&'s mut &'a U64", "return made.at"), ("U64", "return **made.at"), ("U64", "return *made.x"),
    ];
    const STEPS: &[&str] = &["*slot = x", "*slot = x", "yield **slot", "yield **slot + *x", "yield n", "if n > 2:\n        *slot = x", "*slot = &*x", "let # = *slot\n    *slot = x\n    yield *#"];
    const USES: &[&str] = &[
        "for g# in stepped(&mut s, &y, 3):\n        t = t + g#", "for g# in stepped(&mut s, q, 3):\n        t = t + g#", "let mut # = stepped(&mut s, &y, 3)", "let # = slot(&mut s, &y)",
        "let # = slot(&mut s, q)", "let mut # = slot(&mut s, q)\n    *#.at = #.x", "let mut # = Slot(&mut s, &y)\n    *#.at = #.x", "let # = Slot(&mut s, q)\n    t = t + *#.x",
        "let # = read(&mut s, q)", "s = &z", "x = 7", "y = 8", "z = 9", "t = t + *s", "t = t + *s", "t = t + *q",
        "if t > 3:\n        let mut w: U64 = 2\n        for g# in stepped(&mut s, &w, 3):\n            t = t + g#", "while t < 9:\n        t = t + 4\n        let mut # = slot(&mut s, &y)\n        *#.at = #.x",
    ];
    let mut random = Random::new(seed);
    let mut body = String::from("\ntype Slot<'a, 's>:\n    at: &'s mut &'a U64\n    x: &'a U64\n");
    body.push_str(&format!("\nfn slot<'a, 's>(slot: &'s mut &'a U64, x: &'a U64) -> Slot<'a, 's>:\n    {}\n", random.choice(MAKES)));
    let (result, end) = random.choice(READS);
    body.push_str(&format!("\nfn read<'a, 's>(slot: &'s mut &'a U64, x: &'a U64) -> {result}:\n    let made = Slot(slot, x)\n    {end}\n"));
    body.push_str("\ngen fn stepped<'a>(slot: &mut &'a U64, x: &'a U64, n: U64) -> U64:\n");
    let count = 1 + random.below(4);
    draw(&mut random, &mut body, STEPS, count, "i", |_| false);
    body.push_str("    yield n\n\nfn check_steps() -> U64:\n    let mut x: U64 = 1\n    let mut y: U64 = 2\n    let mut z: U64 = 3\n    let mut t: U64 = 0\n    let q = &x\n    let mut s = &z\n");
    let count = 2 + random.below(5);
    draw(&mut random, &mut body, USES, count, "c", |text| ["x =", "y =", "z ="].iter().any(|s| text.contains(s)));
    body.push_str("    return t + *s\n");
    body
}

pub fn generate(seed: u64) -> Program {
    let mut program = Generator::new(seed).program(seed);
    // Add a separate function without disturbing the seeded draw sequence
    // or the existing main. The first 2,000 seeds remain the pinned corpus.
    if seed >= 2000 && seed % 64 == 0 {
        let variant = seed / 64;
        let depth = 2 + variant as usize % 4;
        let mut body = String::from("\nfn check_slots(input: &U64) -> U64:\n    let mut p1 = input\n");
        for i in 2..=depth {
            body.push_str(&format!("    let p{i} = &p{}\n", i-1));
        }
        if variant & 4 != 0 { body.push_str("    p1 = input\n"); }
        if variant & 8 != 0 {
            body.push_str("    let mut i: U64 = 0\n    while i < 2:\n        i += 1\n");
            body.push_str(&format!("        let seen = {}p{depth}\n", "*".repeat(depth)));
        }
        body.push_str(&format!("    let copy = {}p{depth}\n", "*".repeat(depth - 1)));
        if variant & 16 != 0 {
            body.push_str("    let wrapped = Ref1(copy, 1)\n    let inner = wrapped.r\n    return *inner\n");
        } else {
            body.push_str("    return *copy\n");
        }
        program.text.push_str(&body);
    }
    if seed >= 2000 && seed % 8 == 0 { program.text.push_str(&captures(seed)); }
    if seed >= 2000 && seed % 8 == 4 { program.text.push_str(&holders(seed)); }
    if seed >= 2000 && seed % 8 == 2 { program.text.push_str(&arrays(seed)); }
    if seed >= 2000 && seed % 8 == 6 { program.text.push_str(&sums(seed)); }
    if seed >= 2000 && seed % 8 == 1 { program.text.push_str(&vectors(seed)); }
    if seed >= 2000 && seed % 8 == 5 { program.text.push_str(&ties(seed)); }
    if seed >= 2000 && seed % 8 == 7 { program.text.push_str(&cursors(seed)); }
    if seed >= 2000 && seed % 32 == 3 {
        program.text = program.text.replacen("import vec\n", "import vec\nimport hashmap\n", 1);
        program.text.push_str(&maps(seed));
    }
    if seed >= 2000 && seed % 32 == 19 { program.text.push_str(&unnamed(seed)); }
    if seed >= 2000 && seed % 16 == 11 {
        program.text = program.text.replacen("import vec\n", "import vec\nimport iter\n", 1);
        program.text.push_str(&steps(seed));
    }
    program
}

struct Generator {
    random: Random,
    lines: Vec<String>,
    counter: HashMap<&'static str, usize>,
    values: Vec<Value>,
    indent: usize,
    depth: usize,
    loops: usize,
    helpers: Vec<Helper>,
    mutation: Option<Mutation>,
    mutated: bool,
    vecs: Vec<usize>,
    console: bool,
    early: Vec<usize>,
    closed_read: String,
}

impl Generator {
    fn new(seed: u64) -> Self {
        let mut random = Random::new(seed);
        let mutation = if random.chance(0.25) { None } else { Some(random.choice(&Mutation::ALL)) };
        Self {
            random,
            lines: Vec::new(),
            counter: HashMap::new(),
            values: Vec::new(),
            indent: 1,
            depth: 0,
            loops: 0,
            helpers: Vec::new(),
            mutation,
            mutated: false,
            vecs: Vec::new(),
            console: true,
            early: Vec::new(),
            closed_read: String::new(),
        }
    }

    // Names and lines.

    fn fresh(&mut self, prefix: &'static str) -> String {
        let count = self.counter.entry(prefix).or_default();
        *count += 1;
        format!("{prefix}{}", *count - 1)
    }

    fn emit(&mut self, text: &str) {
        self.lines.push("    ".repeat(self.indent) + text);
    }

    fn live(&self, wanted: impl Fn(&Value) -> bool) -> Vec<usize> {
        (0..self.values.len()).filter(|&i| !self.values[i].gone && !self.values[i].dead && wanted(&self.values[i])).collect()
    }

    fn pick(&mut self, wanted: impl Fn(&Value) -> bool) -> Option<usize> {
        let live = self.live(wanted);
        (!live.is_empty()).then(|| self.random.choice(&live))
    }

    fn name(&self, value: usize) -> String {
        self.values[value].name.clone()
    }

    fn planned(&self, mutation: Mutation) -> bool {
        self.mutation == Some(mutation) && !self.mutated
    }

    fn digit(&mut self) -> usize {
        self.random.between(0, 9)
    }

    // Loans.

    /// An access to `root`: every other value holding a conflicting loan on it is dead.
    fn access(&mut self, root: &str, write: bool) {
        for value in &mut self.values {
            if value.name != root && !value.gone && value.loans.iter().any(|(r, unique)| r == root && (write || *unique)) {
                value.dead = true;
            }
        }
    }

    /// An access to a value itself, whose name it gives.
    fn reach(&mut self, value: usize, write: bool) -> String {
        let name = self.name(value);
        self.access(&name, write);
        name
    }

    /// What a reborrow through `value` holds.
    fn through(&self, value: usize, unique: bool) -> Loans {
        let mut loans = self.values[value].loans.clone();
        loans.insert((self.name(value), unique));
        loans
    }

    // Helpers.

    fn make_helpers(&mut self) {
        let mut kinds = ["pick", "put", "field", "bump", "first", "wrap", "inner", "mid", "fieldmut", "add", "body"];
        self.random.shuffle(&mut kinds);
        let count = self.random.between(2, 5);
        let target = (self.mutation == Some(Mutation::Signature)).then(|| self.random.below(count));
        for (i, kind) in kinds[..count].iter().enumerate() {
            let helper = self.helper(kind, format!("h{i}"), target == Some(i));
            self.helpers.push(helper);
        }
        self.mutated |= target.is_some();
    }

    fn helper(&mut self, kind: &str, name: String, bad: bool) -> Helper {
        let (params, result, borrows, writes, source): (Vec<Type>, Option<Type>, Vec<usize>, _, String) = match kind {
            "pick" => {
                let mut bound = self.random.chance(0.5);
                let mut second = bound && self.random.chance(0.5);
                if bad {
                    // The body returns `y` with no bound between the lifetimes.
                    self.random.below(3);
                    (bound, second) = (false, true);
                }
                let b = if bound { "'b: 'a" } else { "'b" };
                let given = if second { "y" } else { "x" };
                let body = if self.random.chance(0.6) {
                    format!("    if *x > *y:\n        return {given}\n    return x\n")
                } else {
                    format!("    return {given}\n")
                };
                let source = format!("fn {name}<'a, {b}>(x: &'a U64, y: &'b U64) -> &'a U64:\n{body}");
                (vec![REF, REF], Some(REF), if bound { vec![0, 1] } else { vec![0] }, None, source)
            }
            "put" => {
                let (bounds, lifetime) = if bad { (", 'b", "'b") } else { ("", "'a") };
                let source = format!("fn {name}<'a{bounds}>(s: &mut Ref1<'a>, y: &{lifetime} U64):\n    (*s).r = y\n");
                (vec!["&mut Ref1", REF], None, vec![], Some((0, 1)), source)
            }
            "field" => {
                let f = self.random.choice(&FIELDS);
                let body = if bad { format!("    let z: U64 = (*p).{f}\n    return &z\n") } else { format!("    return &(*p).{f}\n") };
                (vec!["&Pair"], Some(REF), vec![0], None, format!("fn {name}<'a>(p: &'a Pair) -> &'a U64:\n{body}"))
            }
            "bump" => {
                let body = if bad { "    let w = &mut *x\n    *x = *y\n    *w = 1\n" } else { "    *x = *x + *y\n" };
                (vec![MREF, REF], None, vec![], None, format!("fn {name}(x: &mut U64, y: &U64):\n{body}"))
            }
            "first" => {
                let which = if bad { "x" } else { "y" };
                let source = format!("fn {name}<'p, 'a, 'b>(t: &'p Two<'a, 'b>) -> &'b U64:\n    let q = (*t).{which}\n    return q\n");
                (vec!["&Two"], Some(REF), vec![0], None, source)
            }
            "wrap" => {
                let (read, given) = if bad { ("x", "y") } else { ("y", "x") };
                let source = format!("fn {name}<'a, 'b>(x: &'a U64, y: &'b U64) -> Opt<'a>:\n    if *{read} > 3:\n        return Has({given})\n    return Nothing\n");
                (vec![REF, REF], Some("Opt"), vec![0], None, source)
            }
            "inner" => {
                let body = if bad { "    return &(*s).n\n" } else { "    let q = (*s).r\n    return q\n" };
                (vec!["&Ref1"], Some(REF), vec![0], None, format!("fn {name}<'s, 'a>(s: &'s Ref1<'a>) -> &'a U64:\n{body}"))
            }
            "mid" => {
                let body = if bad { "    *m = *m + 1\n    return k\n" } else { "    *k = *m + 1\n    return m\n" };
                (vec![MREF, MREF], Some(MREF), vec![0], None, format!("fn {name}<'a, 'b>(m: &'a mut U64, k: &'b mut U64) -> &'a mut U64:\n{body}"))
            }
            "fieldmut" => {
                let f = self.random.choice(&FIELDS);
                let body = if bad {
                    format!("    let r = &mut (*p).{f}\n    (*p).{f} = 2\n    return r\n")
                } else {
                    format!("    (*p).a = (*p).b\n    return &mut (*p).{f}\n")
                };
                (vec!["&mut Pair"], Some(MREF), vec![0], None, format!("fn {name}<'a>(p: &'a mut Pair) -> &'a mut U64:\n{body}"))
            }
            "add" if bad => {
                let source = format!("fn {name}<'r, 'a, 'b: 'a>(s: &'r mut Ref1<'a>) -> &'r mut Ref1<'b>:\n    return s\n");
                (vec!["&mut Ref1"], None, vec![], None, source)
            }
            "add" => {
                let source = format!("fn {name}<'r, 'a>(s: &'r mut Ref1<'a>, y: &'a U64) -> &'r mut Ref1<'a>:\n    (*s).n = (*s).n + *y\n    return s\n");
                (vec!["&mut Ref1", REF], None, vec![], Some((0, 1)), source)
            }
            _ => self.helper_body(&name, bad),
        };
        Helper { name, params, result, borrows, writes, source }
    }

    /// A body written by the statement generator, returning a reference by the signature.
    #[allow(clippy::type_complexity)]
    fn helper_body(&mut self, name: &str, mut bad: bool) -> (Vec<Type>, Option<Type>, Vec<usize>, Option<(usize, usize)>, String) {
        let mut sub = Self::new(self.random.below(1 << 30) as u64);
        sub.mutation = None;
        sub.console = false;
        let bound = self.random.chance(0.4);
        sub.values = vec![
            Value::new("x", "&mut Pair", false, loan("'a", true), 0),
            Value::new("y", REF, false, loan("'b", false), 0),
            Value::new("s", "&mut Ref1", false, Loans::from([("'a".to_owned(), true), ("'b".to_owned(), false)]), 0),
        ];
        for _ in 0..self.random.between(1, 5) {
            sub.statement(0);
            if self.random.chance(0.15) && let Some(early) = sub.pick(|v| v.ty == REF) {
                let (number, limit) = (sub.number(0), self.digit());
                sub.emit(&format!("if {number} > {limit}:"));
                let given = sub.name(early);
                sub.emit(&format!("    return {given}"));
                sub.reach(early, false);
                sub.early.push(early);
            }
        }
        let allowed = |v: &Value| v.loans.iter().all(|(r, _)| matches!(r.as_str(), "'a" | "x" | "s") || (bound && r == "'b"));
        let ok = sub.live(|v| v.ty == REF && allowed(v));
        let refused: Vec<usize> = (0..sub.values.len()).filter(|&i| !sub.values[i].gone && sub.values[i].ty == REF && !ok.contains(&i)).collect();
        if sub.early.iter().any(|&i| !allowed(&sub.values[i]) || sub.values[i].dead) {
            bad = false; // an early return is refused already
        }
        let given = if bad && !refused.is_empty() {
            sub.name(self.random.choice(&refused))
        } else if !ok.is_empty() {
            sub.name(self.random.choice(&ok))
        } else {
            sub.emit("let q = &(*x).a");
            "q".to_owned()
        };
        sub.emit(&format!("return {given}"));
        let b = if bound { "'b: 'a" } else { "'b" };
        let source = format!("fn {name}<'a, {b}>(x: &'a mut Pair, y: &'b U64, s: &'a mut Ref1<'b>) -> &'a U64:\n{}\n", sub.lines.join("\n"));
        (vec!["&mut Pair", REF, "&mut Ref1"], Some(REF), if bound { vec![0, 2, 1] } else { vec![0, 2] }, None, source)
    }

    // Expressions.

    /// A number expression, which reads what it names.
    fn number(&mut self, depth: usize) -> String {
        let nums = self.live(|v| v.ty == "U64");
        let refs = self.live(|v| v.ty == REF || v.ty == MREF);
        let pairs = self.live(|v| v.ty == "Pair");
        let pair_refs = self.live(|v| v.ty == "&Pair" || v.ty == "&mut Pair");
        let records = self.live(|v| v.ty == "Ref1");
        let vecs = self.live(|v| v.ty == "Vec");
        let mut choices = vec!["lit"];
        if !nums.is_empty() { choices.extend(["num"; 3]); }
        if !refs.is_empty() { choices.extend(["deref"; 3]); }
        if !pairs.is_empty() { choices.push("field"); }
        if !pair_refs.is_empty() { choices.push("pfield"); }
        if !records.is_empty() { choices.push("recn"); }
        if !vecs.is_empty() { choices.push("len"); }
        if depth == 0 { choices.push("sum"); }
        match self.random.choice(&choices) {
            "lit" => self.digit().to_string(),
            "num" => {
                let v = self.random.choice(&nums);
                self.reach(v, false)
            }
            "deref" => {
                let v = self.random.choice(&refs);
                format!("*{}", self.reach(v, false))
            }
            "field" => {
                let v = self.random.choice(&pairs);
                format!("{}.{}", self.reach(v, false), self.random.choice(&FIELDS))
            }
            "pfield" => {
                let v = self.random.choice(&pair_refs);
                let name = self.reach(v, false);
                let starred = self.random.chance(0.5);
                let f = self.random.choice(&FIELDS);
                if starred { format!("(*{name}).{f}") } else { format!("{name}.{f}") }
            }
            "len" => {
                let v = self.random.choice(&vecs);
                format!("{}.len()", self.reach(v, false))
            }
            "recn" => {
                let v = self.random.choice(&records);
                format!("{}.n", self.reach(v, false))
            }
            _ => {
                let left = self.number(1);
                format!("{left} + {}", self.number(1))
            }
        }
    }

    /// An expression of type `&U64` and the loans it carries.
    fn shared_ref(&mut self) -> Option<(String, Loans)> {
        let owners = self.live(|v| is_number_or_pair(v.ty));
        let refs = self.live(|v| v.ty == REF || v.ty == MREF);
        let pair_refs = self.live(|v| v.ty == "&Pair" || v.ty == "&mut Pair");
        let records = self.live(|v| v.ty == "Ref1");
        let vecs = self.live(|v| v.ty == "Vec");
        let mut choices = Vec::new();
        if !owners.is_empty() { choices.extend(["borrow"; 4]); }
        if !refs.is_empty() { choices.extend(["reref"; 2]); }
        if !pair_refs.is_empty() { choices.push("pfield"); }
        if !records.is_empty() { choices.push("recfield"); }
        if !vecs.is_empty() { choices.push("cell"); }
        if choices.is_empty() {
            return None;
        }
        Some(match self.random.choice(&choices) {
            "borrow" => {
                let v = self.random.choice(&owners);
                let name = self.reach(v, false);
                let place = if self.values[v].ty == "Pair" { format!("&{name}.{}", self.random.choice(&FIELDS)) } else { format!("&{name}") };
                (place, loan(&name, false))
            }
            "reref" => {
                let v = self.random.choice(&refs);
                let name = self.reach(v, false);
                if self.values[v].ty == REF { (name, self.values[v].loans.clone()) } else { (format!("&*{name}"), self.through(v, false)) }
            }
            "pfield" => {
                let v = self.random.choice(&pair_refs);
                let name = self.reach(v, false);
                (format!("&(*{name}).{}", self.random.choice(&FIELDS)), self.through(v, false))
            }
            "recfield" => {
                let v = self.random.choice(&records);
                (format!("{}.r", self.reach(v, false)), self.values[v].loans.clone())
            }
            _ => {
                let v = self.random.choice(&vecs);
                let name = self.reach(v, false);
                (format!("{name}.cell({})", self.random.between(0, 1)), loan(&name, false))
            }
        })
    }

    /// An expression of type `&mut U64`, and its loans.
    fn unique_ref(&mut self) -> Option<(String, Loans)> {
        let owners = self.live(|v| is_number_or_pair(v.ty) && v.mutable);
        let refs = self.live(|v| v.ty == MREF);
        let pair_refs = self.live(|v| v.ty == "&mut Pair");
        let vecs = self.live(|v| v.ty == "Vec");
        let mut choices = Vec::new();
        if !owners.is_empty() { choices.extend(["borrow"; 3]); }
        if !refs.is_empty() { choices.push("reborrow"); }
        if !pair_refs.is_empty() { choices.push("pfield"); }
        if !vecs.is_empty() { choices.push("cell"); }
        if choices.is_empty() {
            return None;
        }
        Some(match self.random.choice(&choices) {
            "cell" => {
                let v = self.random.choice(&vecs);
                let name = self.reach(v, true);
                (format!("{name}.cell_mut({})", self.random.between(0, 1)), loan(&name, true))
            }
            "borrow" => {
                let v = self.random.choice(&owners);
                let name = self.reach(v, true);
                let place = if self.values[v].ty == "Pair" { format!("&mut {name}.{}", self.random.choice(&FIELDS)) } else { format!("&mut {name}") };
                (place, loan(&name, true))
            }
            "reborrow" => {
                let v = self.random.choice(&refs);
                (format!("&mut *{}", self.reach(v, true)), self.through(v, true))
            }
            _ => {
                let v = self.random.choice(&pair_refs);
                let name = self.reach(v, true);
                (format!("&mut (*{name}).{}", self.random.choice(&FIELDS)), self.through(v, true))
            }
        })
    }

    /// An argument of a helper's parameter type, and its loans.
    fn argument(&mut self, wanted: Type) -> Option<(String, Loans)> {
        if wanted == REF {
            return self.shared_ref();
        }
        if wanted == MREF {
            return self.unique_ref();
        }
        let (unique, owned) = match wanted.strip_prefix("&mut ") {
            Some(owned) => (true, owned),
            None => (false, &wanted[1..]),
        };
        let refs = if unique { Vec::new() } else { self.live(|v| v.ty == wanted) };
        let owners = self.live(|v| v.ty == owned && (v.mutable || !unique));
        if !refs.is_empty() && self.random.chance(0.3) {
            let v = self.random.choice(&refs);
            return Some((self.reach(v, false), self.values[v].loans.clone()));
        }
        if owners.is_empty() {
            return None;
        }
        let v = self.random.choice(&owners);
        let name = self.reach(v, unique);
        Some((format!("&{}{name}", if unique { "mut " } else { "" }), self.through(v, unique)))
    }

    // Statements.

    fn bind(&mut self, ty: Type, expression: &str, loans: Loans, mutable: bool, annotation: Option<&str>) -> usize {
        let name = self.fresh(match ty {
            "U64" => "n",
            "Pair" => "p",
            REF => "r",
            MREF => "m",
            "Ref1" => "s",
            "Two" => "t",
            "Opt" => "o",
            "Res" => "e",
            "&Pair" | "&mut Pair" => "q",
            "&Ref1" | "&mut Ref1" => "w",
            _ => "x",
        });
        let annotation = annotation.map(|a| format!(": {a}")).unwrap_or_default();
        self.emit(&format!("let {}{name}{annotation} = {expression}", if mutable { "mut " } else { "" }));
        self.values.push(Value::new(&name, ty, mutable, loans, self.depth));
        self.values.len() - 1
    }

    fn statement(&mut self, nest: usize) {
        let mut kinds = vec![
            "let-num", "let-ref", "let-mref", "let-pair", "assign", "write-through", "print", "print", "let-rec", "rec-write", "call", "call",
            "let-two", "let-sum", "reassign", "pref", "push",
        ];
        if nest < 2 {
            kinds.extend(["if", "while", "match"]);
        }
        if self.loops != 0 {
            kinds.push("exit");
        }
        match self.random.choice(&kinds) {
            "let-num" => self.let_number(),
            "let-ref" => self.let_ref(),
            "let-mref" => {
                if let Some((e, loans)) = self.unique_ref() {
                    self.bind(MREF, &e, loans, false, None);
                }
            }
            "let-pair" => {
                let a = self.number(0);
                let b = self.number(0);
                let mutable = self.random.chance(0.7);
                self.bind("Pair", &format!("Pair({a}, {b})"), Loans::new(), mutable, None);
            }
            "assign" => self.assign(),
            "write-through" => self.write_through(),
            "print" => {
                if !self.console {
                    return self.let_number();
                }
                let number = self.number(0);
                self.emit(&format!("console.print_int({number})"));
            }
            "let-rec" => self.let_record(),
            "rec-write" => self.write_record(),
            "call" => self.call(),
            "let-two" => self.let_two(),
            "let-sum" => self.let_sum(),
            "reassign" => self.reassign(nest),
            "pref" => self.let_whole_ref(),
            "push" => self.push(),
            "if" => {
                let (number, limit) = (self.number(0), self.digit());
                self.emit(&format!("if {number} > {limit}:"));
                let count = self.random.between(1, 3);
                self.block(nest, count);
                if self.random.chance(0.6) {
                    self.emit("else:");
                    let count = self.random.between(1, 3);
                    self.block(nest, count);
                }
            }
            "while" => {
                let i = self.fresh("i");
                self.emit(&format!("let mut {i}: U64 = 0"));
                let limit = self.random.between(1, 4);
                self.emit(&format!("while {i} < {limit}:"));
                self.emit(&format!("    {i} = {i} + 1"));
                self.loops += 1;
                let count = self.random.between(1, 4);
                self.block(nest, count);
                self.loops -= 1;
            }
            "match" => self.match_sum(nest),
            _ => {
                let (number, limit) = (self.number(0), self.digit());
                self.emit(&format!("if {number} > {limit}:"));
                let exit = self.random.choice(&["break", "continue"]);
                self.emit(&format!("    {exit}"));
            }
        }
    }

    fn let_number(&mut self) {
        let number = self.number(0);
        let mutable = self.random.chance(0.7);
        self.bind("U64", &number, Loans::new(), mutable, Some("U64"));
    }

    fn let_ref(&mut self) {
        if let Some((e, loans)) = self.shared_ref() {
            let mutable = self.random.chance(0.3);
            self.bind(REF, &e, loans, mutable, None);
        }
    }

    /// A reference to a whole record. A reference given as it is makes no new local.
    fn let_whole_ref(&mut self) {
        let wanted = self.random.choice(&["&Pair", "&mut Pair", "&Ref1", "&mut Ref1"]);
        if let Some((e, loans)) = self.argument(wanted) && e.starts_with('&') {
            self.bind(wanted, &e, loans, false, None);
        }
    }

    fn assign(&mut self) {
        let Some(v) = self.pick(|v| is_number_or_pair(v.ty) && v.mutable) else { return self.let_number() };
        let number = self.number(0);
        let name = self.reach(v, true);
        let field = if self.values[v].ty == "Pair" { format!(".{}", self.random.choice(&FIELDS)) } else { String::new() };
        self.emit(&format!("{name}{field} = {number}"));
    }

    fn write_through(&mut self) {
        let Some(v) = self.pick(|v| matches!(v.ty, MREF | "&mut Pair" | "&mut Ref1")) else { return self.assign() };
        let number = self.number(0);
        let name = self.reach(v, true);
        let line = match self.values[v].ty {
            MREF => format!("*{name} = {number}"),
            "&mut Ref1" => format!("(*{name}).n = {number}"),
            _ => {
                let f = self.random.choice(&FIELDS);
                if self.random.chance(0.5) { format!("(*{name}).{f} = {number}") } else { format!("{name}.{f} = {number}") }
            }
        };
        self.emit(&line);
    }

    fn push(&mut self) {
        let Some(v) = self.pick(|v| v.ty == "Vec") else { return self.let_number() };
        let number = self.number(0);
        let name = self.reach(v, true);
        self.emit(&format!("let _ = {name}.push_mut(&allocator, {number})"));
    }

    fn let_record(&mut self) {
        let Some((e, loans)) = self.shared_ref() else { return };
        let number = self.number(0);
        let mutable = self.random.chance(0.6);
        self.bind("Ref1", &format!("Ref1({e}, {number})"), loans, mutable, None);
    }

    fn write_record(&mut self) {
        let Some(v) = self.pick(|v| v.ty == "Ref1" && v.mutable) else { return self.let_record() };
        if self.random.chance(0.5) {
            let Some((e, loans)) = self.shared_ref() else { return };
            let name = self.reach(v, true);
            self.values[v].loans.extend(loans);
            self.emit(&format!("{name}.r = {e}"));
        } else {
            let number = self.number(0);
            let name = self.reach(v, true);
            self.emit(&format!("{name}.n = {number}"));
        }
    }

    fn let_two(&mut self) {
        let (first, second) = (self.shared_ref(), self.shared_ref());
        let (Some((a, mut loans)), Some((b, more))) = (first, second) else { return };
        loans.extend(more);
        let t = self.bind("Two", &format!("Two({a}, {b})"), loans, false, None);
        if self.random.chance(0.5) {
            let name = self.reach(t, false);
            let side = self.random.choice(&SIDES);
            let loans = self.values[t].loans.clone();
            self.bind(REF, &format!("{name}.{side}"), loans, false, None);
        }
    }

    fn let_sum(&mut self) {
        if self.random.chance(0.5) {
            let Some((e, loans)) = self.shared_ref() else { return };
            let (ty, variant) = if self.random.chance(0.5) { ("Opt", "Has") } else { ("Res", "Good") };
            self.bind(ty, &format!("{variant}({e})"), loans, false, Some(ty));
        } else if self.random.chance(0.5) {
            self.bind("Opt", "Nothing", Loans::new(), false, Some("Opt"));
        } else {
            let number = self.number(0);
            self.bind("Res", &format!("Bad({number})"), Loans::new(), false, Some("Res"));
        }
    }

    fn reassign(&mut self, nest: usize) {
        let picked = self.pick(|v| v.ty == REF && v.mutable);
        if self.planned(Mutation::Escape) && nest == 0 && self.loops == 0 && let Some(v) = picked {
            // A borrow of a block's own local kept past the block.
            self.mutated = true;
            let (number, limit) = (self.number(0), self.random.between(0, 5));
            self.emit(&format!("if {number} > {limit}:"));
            self.indent += 1;
            let k = self.fresh("k");
            let number = self.number(0);
            self.emit(&format!("let {k}: U64 = {number}"));
            let name = self.reach(v, true);
            self.emit(&format!("{name} = &{k}"));
            self.indent -= 1;
            self.values[v].loans.insert((k, false));
            self.values[v].dead = false;
            self.emit(&format!("console.print_int(*{name})"));
            return;
        }
        let Some(v) = picked else { return self.let_ref() };
        let Some((e, mut loans)) = self.shared_ref() else { return };
        if e == self.values[v].name {
            return;
        }
        let name = self.reach(v, true);
        let value = &mut self.values[v];
        if value.depth != self.depth {
            loans.extend(std::mem::take(&mut value.loans));
        }
        value.loans = loans;
        value.dead = false;
        self.emit(&format!("{name} = {e}"));
    }

    fn call(&mut self) {
        if self.helpers.is_empty() {
            return;
        }
        let at = self.random.below(self.helpers.len());
        let helper = self.helpers[at].clone();
        let (mut arguments, mut loans) = (Vec::new(), Vec::new());
        for wanted in helper.params {
            let Some((e, l)) = self.argument(wanted) else { return };
            arguments.push(e);
            loans.push(l);
        }
        let call = format!("{}({})", helper.name, arguments.join(", "));
        if let Some((place, value)) = helper.writes {
            let place = arguments[place].rsplit(' ').next().unwrap_or_default();
            for v in self.values.iter_mut().filter(|v| v.name == place) {
                v.loans.extend(loans[value].iter().cloned());
            }
        }
        let Some(result) = helper.result else { return self.emit(&call) };
        let got = helper.borrows.iter().flat_map(|&i| loans[i].iter().cloned()).collect();
        self.bind(result, &call, got, false, (result == "Opt").then_some("Opt"));
    }

    fn match_sum(&mut self, nest: usize) {
        let Some(v) = self.pick(|v| matches!(v.ty, "Opt" | "Res")) else { return self.let_sum() };
        let name = self.reach(v, false);
        let (ty, loans) = (self.values[v].ty, self.values[v].loans.clone());
        self.emit(&format!("match {name}:"));
        self.indent += 1;
        let q = self.fresh("b");
        let number = format!("{q}k");
        let arms = if ty == "Opt" { [format!("Has({q})"), "Nothing".to_owned()] } else { [format!("Good({q})"), format!("Bad({number})")] };
        for (i, pattern) in arms.iter().enumerate() {
            self.emit(&format!("{pattern}:"));
            self.depth += 1;
            if i == 0 {
                self.values.push(Value::new(&q, REF, false, loans.clone(), self.depth));
            } else if ty == "Res" {
                self.values.push(Value::new(&number, "U64", false, Loans::new(), self.depth));
            }
            let count = self.random.between(1, 2);
            self.block(nest, count);
            self.depth -= 1;
            for w in self.values.iter_mut().filter(|w| w.name == q || w.name == number) {
                w.gone = true;
            }
        }
        self.indent -= 1;
    }

    fn block(&mut self, nest: usize, count: usize) {
        self.indent += 1;
        self.depth += 1;
        let before = self.values.len();
        for _ in 0..count {
            self.statement(nest + 1);
        }
        if self.lines.last().is_some_and(|line| line.ends_with(':')) {
            let z = self.fresh("z");
            self.emit(&format!("let {z}: U64 = 0"));
        }
        // The block's own locals end here: what borrows them is dead.
        let names: Vec<String> = self.values[before..].iter().map(|v| v.name.clone()).collect();
        for (i, v) in self.values.iter_mut().enumerate() {
            v.gone |= i >= before;
            v.dead |= v.loans.iter().any(|(r, _)| names.contains(r));
        }
        self.depth -= 1;
        self.indent -= 1;
    }

    // The program.

    fn program(mut self, seed: u64) -> Program {
        self.make_helpers();
        for _ in 0..self.random.between(2, 4) {
            let digit = self.digit();
            self.bind("U64", &digit.to_string(), Loans::new(), true, Some("U64"));
        }
        if self.random.chance(0.6) {
            let (a, b) = (self.digit(), self.digit());
            self.bind("Pair", &format!("Pair({a}, {b})"), Loans::new(), true, None);
        }
        if self.random.chance(0.35) {
            let v = self.bind("Vec", "Vec.new()", Loans::new(), true, Some("Vec<U64>"));
            for _ in 0..2 {
                let digit = self.digit();
                let line = format!("let _ = {}.push_mut(&allocator, {digit})", self.values[v].name);
                self.emit(&line);
            }
            self.vecs.push(v);
        }
        for _ in 0..self.random.between(4, 14) {
            self.statement(0);
            if self.planned(Mutation::KillLive) && self.random.chance(0.15) {
                self.kill_live();
            }
            if self.planned(Mutation::CloseEarly) && !self.vecs.is_empty() && self.random.chance(0.2) {
                self.close_early();
            }
        }
        if self.planned(Mutation::KillLive) {
            self.kill_live();
        }
        if self.planned(Mutation::CloseEarly) && !self.vecs.is_empty() {
            self.close_early();
        }
        // Uses at the end: the live references, and for `use-dead` one that is not.
        for v in self.live(Value::borrows) {
            if self.random.chance(0.4) {
                self.final_use(v);
            }
        }
        if self.planned(Mutation::UseDead) {
            let dead: Vec<usize> = (0..self.values.len()).filter(|&i| self.values[i].dead && !self.values[i].gone && self.values[i].borrows()).collect();
            if dead.is_empty() {
                self.kill_live();
            } else {
                let v = self.random.choice(&dead);
                self.final_use(v);
                self.mutated = true;
            }
        }
        if self.planned(Mutation::WriteUnderReborrow) {
            // A write through a `&mut` while a reference taken through it is still to be used.
            let m = match self.pick(|v| v.ty == MREF) {
                Some(m) => Some(m),
                None => self.unique_ref().map(|(e, loans)| self.bind(MREF, &e, loans, false, None)),
            };
            if let Some(m) = m {
                let (name, loans) = (self.name(m), self.through(m, false));
                let r = self.bind(REF, &format!("&*{name}"), loans, false, None);
                let number = self.number(0);
                self.emit(&format!("*{name} = {number}"));
                self.access(&name, true);
                self.final_use(r);
                self.mutated = true;
            }
        }
        if self.planned(Mutation::Escape) {
            self.depth = 0;
            let v = self.pick(|v| v.ty == "U64").expect("the first numbers stay live");
            let name = self.name(v);
            self.bind(REF, &format!("&{name}"), Loans::new(), true, None);
            self.reassign(0);
        }
        for v in self.vecs.clone() {
            if !self.values[v].gone {
                let line = format!("{}.close()", self.values[v].name);
                self.emit(&line);
            }
        }
        if self.mutation == Some(Mutation::CloseEarly) && self.mutated {
            let line = format!("console.print_int(*{})", self.closed_read);
            self.emit(&line);
        }
        let mut main = self.lines.join("\n");
        if self.planned(Mutation::Swap) {
            main = self.swap(main);
        }
        let helpers = self.helpers.iter().map(|h| h.source.as_str()).collect::<Vec<_>>().join("\n");
        let mutation = self.mutation.filter(|_| self.mutated).map_or("none", Mutation::name);
        let text = format!("// gen-loans seed {seed} mutation {mutation}\n{HEADER}\n{helpers}\nfn main(console: Console<Write>, allocator: Allocator):\n{main}\n");
        Program { text, mutation }
    }

    fn final_use(&mut self, v: usize) {
        let name = self.name(v);
        match self.values[v].ty {
            REF | MREF => self.emit(&format!("console.print_int(*{name})")),
            "&Pair" | "&mut Pair" => self.emit(&format!("console.print_int((*{name}).a)")),
            "&Ref1" | "&mut Ref1" => self.emit(&format!("console.print_int((*{name}).n)")),
            ty => {
                let q = self.fresh("u");
                if ty == "Ref1" || ty == "Two" {
                    let field = if ty == "Two" { self.random.choice(&SIDES) } else { "r" };
                    self.emit(&format!("let {q} = {name}.{field}"));
                    self.emit(&format!("console.print_int(*{q})"));
                } else {
                    self.emit(&format!("match {name}:"));
                    let (some, none, number) = if ty == "Opt" { ("Has", "Nothing".to_owned(), "0".to_owned()) } else { ("Good", format!("Bad({q}c)"), format!("{q}c")) };
                    self.emit(&format!("    {some}({q}):\n            console.print_int(*{q})\n        {none}:\n            console.print_int({number})"));
                }
            }
        }
        self.access(&name, false);
    }

    /// A conflicting access to what a live reference borrows, and a use of the reference after.
    fn kill_live(&mut self) {
        let candidates = self.live(|v| v.borrows() && v.loans.iter().any(|(r, _)| !r.starts_with('\'')));
        if candidates.is_empty() {
            return;
        }
        let v = self.random.choice(&candidates);
        let roots: Vec<String> = self.values[v].loans.iter().map(|(r, _)| r.clone()).collect();
        let root = roots[self.random.below(roots.len())].clone();
        let Some(owner) = self.values.iter().find(|w| w.name == root && !w.gone) else { return };
        let line = match (owner.ty, owner.mutable) {
            ("U64", true) => format!("{root} = {}", self.digit()),
            ("Pair", true) => {
                let f = self.random.choice(&FIELDS);
                format!("{root}.{f} = {}", self.digit())
            }
            (MREF, _) => format!("*{root} = {}", self.digit()),
            ("U64" | "Pair", false) => return,
            (REF, _) => format!("console.print_int(*{root})"),
            ("Ref1", _) => format!("console.print_int({root}.n)"),
            _ => format!("let {} = &{root}", self.fresh("z")),
        };
        self.emit(&line);
        self.access(&root, true);
        self.final_use(v);
        self.mutated = true;
    }

    fn close_early(&mut self) {
        let v = self.random.choice(&self.vecs);
        let (r, name) = (self.fresh("c"), self.name(v));
        let at = self.random.between(0, 1);
        self.emit(&format!("let {r} = {name}.cell({at})"));
        self.emit(&format!("{name}.close()"));
        self.values[v].gone = true;
        self.closed_read = r;
        self.mutated = true;
    }

    /// Two neighbouring statements in the other order.
    fn swap(&mut self, main: String) -> String {
        static LET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*let (?:mut )?(\w+)").unwrap());
        let mut lines: Vec<&str> = main.split('\n').collect();
        let simple = |line: &str| line.starts_with("    ") && !line.starts_with("     ") && !line.ends_with(':');
        let places: Vec<usize> = (0..lines.len() - 1).filter(|&i| simple(lines[i]) && simple(lines[i + 1])).collect();
        if places.is_empty() {
            return main;
        }
        let i = self.random.choice(&places);
        // Never put a use before the `let` of what it uses.
        if let Some(m) = LET.captures(lines[i]) && lines[i + 1].split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == &m[1]) {
            return main;
        }
        lines.swap(i, i + 1);
        self.mutated = true;
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    /// The programs of seeds 0 to 1999, as they have been since the seeds in
    /// compare-gen-allowlist.txt and borrowck/README.md were written down.
    #[test]
    fn golden() {
        let mut all = Sha256::new();
        for seed in 0..2000 {
            all.update(super::generate(seed).text);
        }
        assert_eq!(format!("{:x}", all.finalize()), "95ad2f88c57bfe72a59727794c49b837fc0d90a618ddd5ff2ec016fefb48ba28");
    }
}
