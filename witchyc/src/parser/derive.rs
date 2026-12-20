//! `type Point derive(Eq, Hash, Before):` written out as the impls a program would write, then
//! parsed as source, so the checker sees ordinary methods and adds no rule for them.
use crate::ast::Type;

/// Number types compared with the operators; every other field through its own trait's method,
/// so a field whose type lacks the trait is refused as a call to a missing method would be.
fn number(ty: &Type) -> bool {
    matches!(ty, Type::Named(name, arguments) if arguments.is_empty() && matches!(name.as_str(), "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64"))
}

/// `plain`: the type states no invariant (one that does holds no reference: no proof reads it).
pub(super) fn source(name: &str, generics: &[String], fields: &[(String, Type)], traits: &[String], plain: bool) -> String {
    let mut out = String::new();
    let head = applied(name, generics);
    for derived in traits {
        let whole = if plain { held_whole(generics, fields.iter().map(|(_, ty)| ty)) } else { vec![false; generics.len()] };
        let bounds = bounded(generics, derived, &whole);
        match derived.as_str() {
            // Equal when every field is: `==` on a value that is not a number is `eq`.
            "Eq" => {
                let test = if fields.is_empty() { "true".to_string() } else {
                    fields.iter().map(|(f, _)| format!("(*self).{f} == (*other).{f}")).collect::<Vec<_>>().join(" && ")
                };
                out += &format!("impl{bounds} Eq for {head}:\n    fn eq(self: &{head}, other: &{head}) -> Bool:\n        return {test}\n\n");
            }
            // Each field's hash folded in by `hash_fold` (library/wasm-hash.wy). Generated tokens all
            // carry the type's span, so the source here writes no two-token operator such as `<<`.
            "Hash" => {
                out += &format!("impl{bounds} Hash for {head}:\n    fn hash(self: &{head}) -> U64:\n        let mut folded: U64 = 0\n");
                for (f, _) in fields {
                    out += &format!("        folded = folded.fold_hash((*self).{f}.hash())\n");
                }
                out += "        return folded\n\n";
            }
            // In field order: the first field that differs decides.
            "Before" => {
                out += &format!("impl{bounds} Before for {head}:\n    fn before(self: &{head}, other: &{head}) -> Bool:\n");
                for (f, ty) in fields {
                    let (less, more) = if number(ty) {
                        (format!("(*self).{f} < (*other).{f}"), format!("(*other).{f} < (*self).{f}"))
                    } else {
                        (format!("(*self).{f}.before(&(*other).{f})"), format!("(*other).{f}.before(&(*self).{f})"))
                    };
                    out += &format!("        if {less}:\n            return true\n        if {more}:\n            return false\n");
                }
                out += "        return false\n\n";
            }
            // Opened, and each field discarded through its own impl: owners closed, numbers dropped.
            "Discard" => {
                let names: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
                // A field that borrows a sibling's heap contents (`'self.text`) is discarded
                // before the fields it borrows: its discard may read them.
                let borrows: Vec<(u32, u32)> = fields.iter().enumerate().flat_map(|(k, (_, t))| t.self_owners().into_iter().filter_map(move |o| Some((k as u32, fields.iter().position(|(n, _)| *n == o)? as u32)))).collect();
                // The first declared first, as ever, among those that may go.
                let last = fields.len() as u32;
                let turned: Vec<(u32, u32)> = borrows.iter().map(|(d, o)| (last - 1 - d, last - 1 - o)).collect();
                let owning: Vec<&str> = crate::ast::disposal_order(fields.len(), &turned).into_iter().map(|k| &fields[fields.len() - 1 - k]).filter(|(_, t)| !shared_only(t)).map(|(f, _)| f.as_str()).collect();
                // A type parameter named only behind shared references (a brand `G` in
                // `Option<&'a GhostCell<G, Node<'a, G>>>`) is never discarded: it needs no bound.
                let held = |g: &String| fields.iter().any(|(_, ty)| !shared_only(ty) && format!("{ty:?}").contains(&format!("Named({g:?}")));
                let bounds = if generics.iter().all(held) { bounds } else {
                    format!("<{}>", generics.iter().map(|g| if held(g) { format!("{g}: Any + Discard") } else { g.clone() }).collect::<Vec<_>>().join(", "))
                };
                out += &discard_some(&bounds, &head, &format!("{name}({})", names.join(", ")), &owning);
            }
            _ => unreachable!("checked by the parser"),
        }
    }
    out
}

/// Reading and writing are independent. The default representation is an
/// object. An array carries each field once, in declaration order.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum JsonShape { Object, Array }

#[derive(Default)]
pub(super) struct Json {
    pub read: Option<JsonShape>,
    pub write: Option<JsonShape>,
}

impl Json {
    pub fn is_empty(&self) -> bool { self.read.is_none() && self.write.is_none() }

    pub fn append(&self, out: &mut String, name: &str, generics: &[String], fields: &[(String, Type)]) {
        let head = applied(name, generics);
        if let Some(shape) = self.read {
            let bounds = bounded(generics, "ReadJson + Discard", &[]);
            out.push_str(&format!("impl{bounds} ReadJson for {head}:\n    fn read_json(reader: &mut JsonReader, allocator: &Allocator) -> Result<{head}, JsonError>:\n"));
            match shape {
                JsonShape::Object => read_object(out, fields),
                JsonShape::Array => read_array(out, fields),
            }
            let values = (0..fields.len()).map(|i| format!("value{i}")).collect::<Vec<_>>();
            out.push_str(&format!("        return Ok({name}({}))\n\n", values.join(", ")));
        }
        if let Some(shape) = self.write {
            let bounds = bounded(generics, "ToJson", &[]);
            let container = if shape == JsonShape::Array { "array" } else { "object" };
            out.push_str(&format!("impl{bounds} ToJson for {head}:\n    fn to_json(self: &{head}, out: &mut JsonWriter):\n        out.begin_{container}()\n"));
            for (field, _) in fields {
                match shape {
                    JsonShape::Object => out.push_str(&format!("        out.field(\"{field}\")\n")),
                    JsonShape::Array => out.push_str("        out.element()\n"),
                }
                out.push_str(&format!("        out.value(&(*self).{field})\n"));
            }
            out.push_str(&format!("        out.end_{container}()\n\n"));
        }
    }
}

// Keep each decoded field in its own Option. Ordinary scope cleanup disposes
// of filled slots and already extracted owners on every error path. Numbered
// locals never depend on a user field also being a valid local name.
// Use explicitly typed guards for field reads. Generated expressions share
// the record's span, which would also give lifted tries the same name.
fn read_object(out: &mut String, fields: &[(String, Type)]) {
    out.push_str("        reader.begin_object()?\n");
    for (i, (_, ty)) in fields.iter().enumerate() {
        out.push_str(&format!("        let mut slot{i}: Option<{}> = None\n", ty.render()));
    }
    out.push_str("        while reader.next_field()?:\n");
    for (i, (field, ty)) in fields.iter().enumerate() {
        // Json.field selects the first occurrence. Validate remaining values
        // with skip_value, including repeated keys spelled with escapes.
        let branch = if i == 0 { "if" } else { "else if" };
        out.push_str(&format!("            {branch} slot{i}.is_none() && reader.field_is(\"{field}\"):\n"));
        out.push_str(&format!("                let Ok(decoded): {} = ReadJson.read_json(reader, allocator) else Err(error):\n                    return Err(error)\n", ty.render()));
        out.push_str(&format!("                slot{i}.replace(Some(decoded)).discard()\n"));
    }
    if fields.is_empty() {
        out.push_str("            reader.skip_value()?\n");
    } else {
        out.push_str("            else:\n                reader.skip_value()?\n");
    }
    for (i, (field, _)) in fields.iter().enumerate() {
        out.push_str(&format!("        let Some(value{i}) = slot{i} else None:\n            return Err(Missing(\"{field}\"))\n"));
    }
}

// There is no field lookup or temporary slot in the positional form.
fn read_array(out: &mut String, fields: &[(String, Type)]) {
    out.push_str("        reader.begin_array()?\n");
    for (i, (field, ty)) in fields.iter().enumerate() {
        out.push_str(&format!("        let more{i} = reader.next_element()?\n        if !more{i}:\n            return Err(Missing(\"{field}\"))\n"));
        out.push_str(&format!("        let Ok(value{i}): {} = ReadJson.read_json(reader, allocator) else Err(error):\n            return Err(error)\n", ty.render()));
    }
    out.push_str(&format!("        if reader.next_element()?:\n            return Err(WrongKind(\"an array with {} elements\"))\n", fields.len()));
}

/// A field type that is a shared reference, or a sum of them (`Option<&'a Node<'a>>`): it owns
/// nothing, and derived disposal leaves it as it is, never following the reference.
fn shared_only(ty: &Type) -> bool {
    match ty {
        Type::Borrow { mutable: false, .. } => true,
        Type::Named(name, arguments) if matches!(name.as_str(), "Option" | "Result") => {
            let held: Vec<&Type> = arguments.iter().filter(|a| !matches!(a, Type::Lifetime(_))).collect();
            !held.is_empty() && held.iter().all(|a| shared_only(a) || number(a))
        }
        _ => false,
    }
}

/// `impl Discard for {head}`: the value opened as `opening` writes, and each of `owning`, of the
/// names it binds, discarded through its own impl (the others hold shared references alone).
fn discard_some(bounds: &str, head: &str, opening: &str, owning: &[&str]) -> String {
    let mut out = format!("impl{bounds} Discard for {head}:\n    fn discard(self: {head}):\n");
    if owning.is_empty() { return out + "        return\n\n"; }
    out += &format!("        let {opening} = self\n");
    for name in owning { out += &format!("        {name}.discard()\n"); }
    out + "\n"
}

/// `Discard` for an anonymous record of this shape (its labels, in the order a type keeps them;
/// a tuple's are its positions), as `derive(Discard)` writes it for a declared record: one impl
/// for every such record whose fields each have the trait. None: a shape no source writes.
pub(super) fn shape_discard(labels: &[String]) -> Option<String> {
    // Each field's type is a parameter, numbered as the type keeps its fields.
    let generics: Vec<String> = (0..labels.len()).map(|index| format!("Held{index}")).collect();
    let binders: Vec<String> = (0..labels.len()).map(|index| format!("held{index}")).collect();
    let names: Vec<&str> = binders.iter().map(String::as_str).collect();
    let positional = labels.iter().all(|label| label.bytes().all(|b| b.is_ascii_digit()));
    let (head, opening) = if positional {
        // `(A, B)`: written by position, which is not the order kept past nine.
        if labels.len() < 2 { return None; }
        let kept = (0..labels.len()).map(|position| labels.iter().position(|label| *label == position.to_string())).collect::<Option<Vec<usize>>>()?;
        (format!("({})", kept.iter().map(|k| generics[*k].as_str()).collect::<Vec<_>>().join(", ")), format!("({})", kept.iter().map(|k| names[*k]).collect::<Vec<_>>().join(", ")))
    } else {
        if labels.iter().any(|label| label.starts_with(|c: char| c.is_ascii_digit())) { return None; }
        (format!(".{{{}}}", labels.iter().zip(&generics).map(|(label, g)| format!("{label}: {g}")).collect::<Vec<_>>().join(", ")),
         format!(".{{{}}}", labels.iter().zip(&names).map(|(label, n)| format!("{label}: {n}")).collect::<Vec<_>>().join(", ")))
    };
    Some(discard_some(&bounded(&generics, "Discard", &vec![true; generics.len()]), &head, &opening, &names))
}

/// The same traits for a sum type: a `match` on the variant, then each value it holds through its
/// own trait, as a record's fields are. Variants compare in the order written, so `Before` is that
/// order, then the values in order.
pub(super) fn sum_source(name: &str, generics: &[String], variants: &[(String, Option<Type>)], traits: &[String]) -> String {
    let head = applied(name, generics);
    // What each variant holds, in order: nothing, one value, or several (an anonymous record).
    let held: Vec<(String, Vec<Type>)> = variants.iter().map(|(v, ty)| (v.clone(), match ty {
        None => Vec::new(),
        Some(Type::Record(fields)) => fields.iter().map(|(_, t)| t.clone()).collect(),
        Some(t) => vec![t.clone()],
    })).collect();
    // `V(mine0, mine1):`, `V(mine0):` or `V:`.
    let arm = |v: &str, count: usize, binding: &str| if count == 0 { format!("{v}:") } else {
        format!("{v}({}):", (0..count).map(|k| format!("{binding}{k}")).collect::<Vec<_>>().join(", "))
    };
    let mut out = String::new();
    for derived in traits {
        let bounds = bounded(generics, derived, &held_whole(generics, held.iter().flat_map(|(_, values)| values)));
        match derived.as_str() {
            "Eq" => {
                out += &format!("impl{bounds} Eq for {head}:\n    fn eq(self: &{head}, other: &{head}) -> Bool:\n        match self:\n");
                for (v, values) in &held {
                    out += &format!("            {}\n                match other:\n                    {}\n", arm(v, values.len(), "mine"), arm(v, values.len(), "theirs"));
                    let test = if values.is_empty() { "true".to_string() } else { (0..values.len()).map(|k| format!("*mine{k} == *theirs{k}")).collect::<Vec<_>>().join(" && ") };
                    out += &format!("                        return {test}\n                    _:\n                        return false\n");
                }
                out += "\n";
            }
            "Hash" => {
                out += &format!("impl{bounds} Hash for {head}:\n    fn hash(self: &{head}) -> U64:\n        match self:\n");
                for (index, (v, values)) in held.iter().enumerate() {
                    out += &format!("            {}\n                let mut folded: U64 = {index}\n                folded = folded.fold_hash(0)\n", arm(v, values.len(), "mine"));
                    for k in 0..values.len() { out += &format!("                folded = folded.fold_hash((*mine{k}).hash())\n"); }
                    out += "                return folded\n";
                }
                out += "\n";
            }
            "Before" => {
                out += &format!("impl{bounds} Before for {head}:\n    fn before(self: &{head}, other: &{head}) -> Bool:\n        match self:\n");
                for (i, (v, values)) in held.iter().enumerate() {
                    out += &format!("            {}\n                match other:\n", arm(v, values.len(), "mine"));
                    for (j, (w, others)) in held.iter().enumerate() {
                        out += &format!("                    {}\n", arm(w, others.len(), "theirs"));
                        if i != j { out += &format!("                        return {}\n", i < j); continue; }
                        for (k, ty) in values.iter().enumerate() {
                            let (less, more) = if number(ty) { (format!("*mine{k} < *theirs{k}"), format!("*theirs{k} < *mine{k}")) }
                                else { (format!("(*mine{k}).before(theirs{k})"), format!("(*theirs{k}).before(mine{k})")) };
                            out += &format!("                        if {less}:\n                            return true\n                        if {more}:\n                            return false\n");
                        }
                        out += "                        return false\n";
                    }
                }
                out += "\n";
            }
            "Discard" => {
                out += &format!("impl{bounds} Discard for {head}:\n    fn discard(self: {head}):\n        match self:\n");
                for (v, values) in &held {
                    out += &format!("            {}\n", arm(v, values.len(), "mine"));
                    let owning: Vec<usize> = (0..values.len()).filter(|k| !shared_only(&values[*k])).collect();
                    if owning.is_empty() { out += "                return\n"; }
                    for k in owning { out += &format!("                mine{k}.discard()\n"); }
                }
                out += "\n";
            }
            _ => unreachable!("checked by the parser"),
        }
    }
    out
}

/// `Pair<T, U>`, or the name alone.
fn applied(name: &str, generics: &[String]) -> String {
    if generics.is_empty() { name.to_owned() } else { format!("{name}<{}>", generics.join(", ")) }
}
/// `<T: Any + Eq, U: Any + Eq>`: each type parameter has the trait derived, as each field must,
/// and may be an owner (`Pair<String>`): the derived bodies reach a `T` only through a reference,
/// or move it out once (`Discard`), so nothing copies one.
/// Any type parameter may be given a value that holds a reference: a `Wrap<T>` so derived holds
/// a value that owns and borrows, and its derived `discard` opens the value and discards each
/// part.
fn bounded(generics: &[String], derived: &str, _whole: &[bool]) -> String {
    if generics.is_empty() { return String::new(); }
    format!("<{}>", generics.iter().map(|g| format!("{g}: Any + {derived}")).collect::<Vec<_>>().join(", "))
}
/// For each type parameter, whether every field that names it is of that type exactly.
fn held_whole<'a>(generics: &[String], fields: impl Iterator<Item = &'a Type> + Clone) -> Vec<bool> {
    fn names(ty: &Type, parameter: &str) -> bool { format!("{ty:?}").contains(&format!("Named({parameter:?}")) }
    generics.iter().map(|g| fields.clone().all(|ty| matches!(ty, Type::Named(name, arguments) if name == g && arguments.is_empty()) || !names(ty, g))).collect()
}
