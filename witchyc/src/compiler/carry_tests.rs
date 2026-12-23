//! Offline evidence for the receiver, trait application and output of
//! each equation along a generic path. Check a real call to the body.
use crate::ast::Declaration;

fn source(head: usize, key: usize, shape: usize, claim: usize, reverse: bool) -> String {
    let types = ["U64", "Bool"];
    let mut clauses = vec!["D.Table = T".to_owned(), format!("T.Row = Entry<{}>", types[key])];
    if claim != 0 {
        let value = if claim == 1 { key } else { 1-key };
        clauses.push(format!("D.Table.Row.Key = {}", types[value]));
    }
    if reverse { clauses.reverse(); }
    let clauses = clauses.join(", ");
    let literal = ["42", "true"][key];
    let guard = ["U64", "Bool", "Missing", "U64"];
    let form = shape.saturating_sub(1);
    let result = if shape == 0 {
        "D.Table.Row.Key".to_owned()
    } else {
        format!("(Alias<{}> as Row<Arg<{}>>).Key", guard[form / 4], guard[form % 4])
    };
    let input = types[if form % 4 == 3 { 1-head } else { head }];
    let (head,key) = (types[head], types[key]);
    format!("trait Permit:
    fn code(self: &Self) -> U64
impl Permit for U64:
    fn code(self: &U64) -> U64:
        return *self
trait Mark:
    fn tag(self: &Self) -> U64
impl Mark for U64:
    fn tag(self: &U64) -> U64:
        return *self
impl Mark for Bool:
    fn tag(self: &Bool) -> U64:
        return 42
trait Row<H>:
    type Key: Mark
    fn key(self: &Self) -> Self.Key
trait Table<H>:
    type Row: Row<H>
    fn row(self: &Self) -> Self.Row
trait Database<H>:
    type Table: Table<H>
    fn table(self: &Self) -> Self.Table
type Entry<V>:
    data: V
type Sheet<R>:
    entry: R
type Store<T>:
    sheet: T
impl<V: Mark> Row<{head}> for Entry<V>:
    type Key = V
    fn key(self: &Entry<V>) -> V:
        return self.data
impl<R: Row<{head}>> Table<{head}> for Sheet<R>:
    type Row = R
    fn row(self: &Sheet<R>) -> R:
        return self.entry
impl<T: Table<{head}>> Database<{head}> for Store<T>:
    type Table = T
    fn table(self: &Store<T>) -> T:
        return self.sheet
type Alias<A: Permit> = Entry<{key}>
type Arg<A: Permit> = {input}
fn read<D: Database<{head}>, T: Table<{head}>>(d: &D) -> {result} where {clauses}:
    let tab: D.Table = d.table()
    let e: D.Table.Row = tab.row()
    let out: D.Table.Row.Key = e.key()
    let seen = out.tag()
    return out
fn main():
    let store: Store<Sheet<Entry<{key}>>> = Store(Sheet(Entry({literal})))
    let key: {key} = read(&store)
")
}

fn observe(source: &str, missing: Option<&str>) -> String {
    let parsed = super::parse(source).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let program = match super::check::program(&parsed) {
        Ok(p) => p,
        Err(e) if e.message.contains("does not implement `Permit`") ||
            e.message.contains("unknown type `Missing`") ||
            e.message.contains("as its `Key`") ||
            missing == Some(e.message.as_ref()) => return "refuse".into(),
        Err(e) => panic!("{}\n{source}", e.message),
    };
    let names = parsed.declarations.iter().find_map(|d| match d {
        Declaration::Function(f) if f.name == "read" => Some(&f.generics),
        _ => None,
    }).unwrap();
    let read = program.functions.iter().find(|f| f.name == "read").unwrap();
    let main = program.functions.iter().find(|f| f.definition == program.main).unwrap();
    let call = main.calls.iter().find(|e| e.definition == read.definition).unwrap();
    let show = |ty| program.types.display_type(ty, read.definition, names).unwrap();
    let mut entries = Vec::new();
    for item in read.outputs.iter().flat_map(|v| v.iter()) {
        let [input] = item.arguments.as_slice() else { panic!("missing trait input\n{source}") };
        let value = match item.ty {
            super::logical_body::Ty::Param { owner, index } if index >= 2 => {
                assert_eq!(owner, read.definition);
                format!("p{index}:{}", show(call.substitutions[index as usize]))
            }
            ty => show(ty),
        };
        entries.push(format!("{}.{}<{}>.{}={value}", show(item.receiver), item.trait_name, show(*input), item.name));
    }
    entries.sort();
    let args = call.substitutions.iter().copied().map(show).collect::<Vec<_>>();
    format!("accept {} [{}] [{}]", show(read.result), entries.join("|"), args.join("|"))
}

#[test]
#[ignore = "offline comparison with the Lean projection path model"]
fn carry_grid() {
    for head in 0..2 {
        for key in 0..2 {
            for shape in 0..13 {
                for claim in 0..3 {
                    for reverse in [false, true] {
                        let source = source(head, key, shape, claim, reverse);
                        // A closed qualified read checks the actual trait
                        // application, including the normalized alias input.
                        // Only the deliberately different head can be missing.
                        let missing = (shape != 0 && (shape - 1) % 4 == 3).then(|| {
                            let entry = ["U64", "Bool"][key];
                            let other = ["U64", "Bool"][1 - head];
                            format!("`Entry<{entry}>` does not implement `Row<{other}>`")
                        });
                        let observed = observe(&source, missing.as_deref());
                        println!("carry-v1 {head} {key} {shape} {claim} {reverse} {observed}");
                    }
                }
            }
        }
    }
}
