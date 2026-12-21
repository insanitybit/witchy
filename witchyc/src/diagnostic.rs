use std::{borrow::Cow, ops::Range};

/// Public diagnostic identity and byte span, independent of wording and layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub span: Range<usize>,
    /// Static wording is borrowed. Source-dependent detail belongs to this diagnostic.
    pub message: Cow<'static, str>,
}

/// Whether rendered diagnostics also carry the byte range in the bundled program
/// (`W0401 167581..167586:`). An author reads the file, line and column; the range is kept
/// for the one command a tool reads by that shape (`package-test-consumer`, which Grimoire's
/// rejection tests match), and is off everywhere else (docs/decisions.md, 2026-11-22).
static OFFSETS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn show_offsets(shown: bool) { OFFSETS.store(shown, std::sync::atomic::Ordering::Relaxed); }
pub(crate) fn offsets_shown() -> bool { OFFSETS.load(std::sync::atomic::Ordering::Relaxed) }

/// A diagnostic that names no place in the source, as it is printed. Most are about the
/// program as a whole (a size limit, a missing `main`); a proof refusal with no place is about
/// the proof run. Either is said in words: `0..0` reads as a place and is none.
pub(crate) fn unplaced(code: &str, message: &str) -> String {
    if offsets_shown() { return format!("{code} 0..0: {message}"); }
    let about = if code == "W0402" { "proof check, no source line" } else { "whole program, no single line" };
    format!("{code} ({about}): {message}")
}

impl Diagnostic {
    pub(crate) fn new(code: &'static str, span: Range<usize>, message: impl Into<Cow<'static, str>>) -> Self {
        let message = message.into();
        let message = match source_spelling(&message) {
            Cow::Borrowed(_) => message,
            Cow::Owned(normalized) => Cow::Owned(normalized),
        };
        // A refusal of a contract's vocabulary says what to do next (`proof_advice::contract_next`).
        let message = if code == "W0401" { crate::compiler::proof_advice::advised(message) } else { message };
        Self {
            code,
            span,
            message,
        }
    }
}

/// What each method of an impl of a trait with type parameters is called in a message: its
/// function is `Type.method#n` inside the compiler, one for each of the type's impls of the
/// trait, and a reader is told which by the impl's own header. None: two programs compiled in
/// this process gave one such name to different impls, so the header is left out.
static IMPL_METHODS: std::sync::Mutex<std::collections::BTreeMap<String, Option<String>>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Records that the function `function` (`Limit.clamp#1`) is a method of the impl written
/// `header` (`impl Clamp<Bool> for Limit`).
pub(crate) fn name_impl_method(function: &str, header: &str) {
    let mut known = IMPL_METHODS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match known.get_mut(function) {
        Some(Some(earlier)) if earlier != header => { known.insert(function.to_string(), None); }
        Some(_) => {}
        None => { known.insert(function.to_string(), Some(header.to_string())); }
    }
}

/// A message with the compiler's own spellings of names taken back to the source's: a type
/// private to one of several files declaring the name is `Name@3` inside the compiler, and a
/// blanket impl's methods are `#Trait.method`; neither can be written, so a message naming them
/// read as noise (reviews of definition-site resolution: "`Unit@7.helper` is private"). A
/// method of one of a type's several impls of a trait is `Type.method#n`: shown as the method
/// and the impl, `Limit.clamp (impl Clamp<Bool> for Limit)`.
pub(crate) fn source_spelling(message: &str) -> Cow<'_, str> {
    // In a trait's default method `Self` is a type parameter of the function that holds its
    // body (`parser::DEFAULT_SELF`), and that function is `Trait#method`.
    if message.contains(crate::parser::DEFAULT_SELF) {
        return Cow::Owned(source_spelling(&message.replace(crate::parser::DEFAULT_SELF, "Self")).into_owned());
    }
    // A declaration with const parameters written out for the numbers of one use
    // (`parser::const_generics`) is `Grid__witchy_n3_2`: shown as `Grid<3, 2>`, after the
    // type arguments where there are some.
    if let Some(at) = message.find(crate::parser::const_generics::MARK) {
        let rest = &message[at + crate::parser::const_generics::MARK.len()..];
        let end = rest.find(|c: char| !(c.is_ascii_digit() || matches!(c, '_' | 'T' | 'F'))).unwrap_or(rest.len());
        let numbers = rest[..end].trim_end_matches('_');
        let after = &rest[numbers.len()..];
        // `@3` of a private name, which `written_names` takes away, stays with the name.
        let file = after.strip_prefix('@').map_or(0, |digits| 1 + digits.bytes().take_while(u8::is_ascii_digit).count());
        let (file, after) = after.split_at(file);
        let numbers = numbers.split('_').map(|n| match n { "T" => "true", "F" => "false", _ => n }).collect::<Vec<_>>().join(", ");
        let shown = match after.strip_prefix('<').and_then(|inner| { let mut depth = 1usize; inner.char_indices().find_map(|(i, c)| { match c { '<' => depth += 1, '>' => depth -= 1, _ => {} } (depth == 0).then_some(i) }) }) {
            Some(close) => format!("{}{file}<{}, {numbers}>{}", &message[..at], &after[1..close + 1], &after[close + 2..]),
            None => format!("{}{file}<{numbers}>{after}", &message[..at]),
        };
        return Cow::Owned(source_spelling(&shown).into_owned());
    }
    // A call trait is `WitchyFn<n>` or `WitchyOnce<n>` inside the compiler, and is written
    // `fn(A) -> R` or `once fn(A) -> R`.
    if message.contains("WitchyFn") || message.contains("WitchyOnce") {
        let spelled = call_spelling(message);
        return Cow::Owned(written_names(&spelled).into_owned());
    }
    written_names(message)
}

/// `source_spelling` for the names that carry `@` or `#`.
fn written_names(message: &str) -> Cow<'_, str> {
    // Numbered methods acquire their impl header while expanding names,
    // so convert internal scalar spellings after looking it up.
    let text = expand_names(message);
    if !text.contains("Witchy#") { return text; }
    Cow::Owned(text.replace("Witchy#U64#", "").replace("Witchy#Bool#T", "true").replace("Witchy#Bool#F", "false"))
}

fn expand_names(message: &str) -> Cow<'_, str> {
    let bytes = message.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    // `.method#n`: where the name of an impl's method starts, and where its number ends.
    let numbered = |i: usize| -> Option<(usize, usize)> {
        if bytes[i] != b'#' || i == 0 || !word(bytes[i - 1]) || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) { return None; }
        let mut start = i;
        while start > 0 && word(bytes[start - 1]) { start -= 1; }
        if start == 0 || bytes[start - 1] != b'.' { return None; }
        // The type before the dot, as the compiler spells it: `Pt@12`, `Closure#4`, `#Trait`.
        start -= 1;
        while start > 0 && (word(bytes[start - 1]) || matches!(bytes[start - 1], b'@' | b'#')) { start -= 1; }
        let mut end = i + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() { end += 1; }
        Some((start, end))
    };
    // `Trait#method`: the function that holds a default method's body, shown as the method.
    // (A trait's name before it, as written or as `Name@file`: `self#field` and `gen#3#stop`
    // are other things.)
    let default = |i: usize| {
        if bytes[i] != b'#' || i == 0 || !word(bytes[i - 1]) || !bytes.get(i + 1).is_some_and(|b| b.is_ascii_lowercase() || *b == b'_') { return false; }
        let mut start = i;
        while start > 0 && (word(bytes[start - 1]) || bytes[start - 1] == b'@') { start -= 1; }
        bytes[start].is_ascii_uppercase()
    };
    let marked = (0..bytes.len()).any(|i| default(i) || (bytes[i] == b'@' && i > 0 && word(bytes[i - 1]) && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        || (bytes[i] == b'#' && i > 0 && bytes[i - 1] == b'`' && bytes.get(i + 1).is_some_and(u8::is_ascii_uppercase))
        || numbered(i).is_some());
    if !marked { return Cow::Borrowed(message); }
    let mut out = String::with_capacity(message.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some((start, end)) = numbered(i) {
            let header = IMPL_METHODS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&message[start..end]).cloned().flatten();
            if let Some(header) = header { out.push_str(" ("); out.push_str(&header); out.push(')'); }
            i = end;
            continue;
        }
        if default(i) { out.push('.'); i += 1; continue; }
        if bytes[i] == b'@' && i > 0 && word(bytes[i - 1]) && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() { i += 1; }
            continue;
        }
        if bytes[i] == b'#' && i > 0 && bytes[i - 1] == b'`' && bytes.get(i + 1).is_some_and(u8::is_ascii_uppercase) { i += 1; continue; }
        let c = message[i..].chars().next().expect("in bounds");
        out.push(c);
        i += c.len_utf8();
    }
    Cow::Owned(out)
}

/// `message` with each call trait as a source writes it: `WitchyFn1<&T, Bool>` is `fn(&T) ->
/// Bool`, `WitchyOnce0<R>` is `once fn() -> R`, one named without its arguments is `fn(..)`
/// or `once fn(..)`, and a method of one is the method (`call`, `call_once`).
fn call_spelling(message: &str) -> String {
    let bytes = message.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut out = String::with_capacity(message.len());
    let mut i = 0;
    while i < bytes.len() {
        let once = message[i..].starts_with("WitchyOnce");
        let prefix = if once { "WitchyOnce".len() } else if message[i..].starts_with("WitchyFn") { "WitchyFn".len() } else { 0 };
        let mut end = i + prefix;
        while end < bytes.len() && bytes[end].is_ascii_digit() { end += 1; }
        if prefix == 0 || end == i + prefix || (i > 0 && word(bytes[i - 1])) || bytes.get(end).is_some_and(|b| word(*b)) {
            let c = message[i..].chars().next().expect("in bounds");
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // Its method (`WitchyOnce0.call_once`): the method's name says which trait.
        if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(|b| word(*b)) { i = end + 1; continue; }
        if once { out.push_str("once "); }
        // Its arguments, the result last: split where no bracket is open.
        let mut parts: Vec<&str> = Vec::new();
        let mut close = None;
        if bytes.get(end) == Some(&b'<') {
            let (mut depth, mut start) = (0usize, end + 1);
            for at in end..bytes.len() {
                match bytes[at] {
                    b'<' | b'(' | b'[' | b'{' => depth += 1,
                    // `->` in a function type closes nothing.
                    b'>' if at > 0 && bytes[at - 1] == b'-' => {}
                    b'>' | b')' | b']' | b'}' => { depth -= 1; if depth == 0 { parts.push(message[start..at].trim()); close = Some(at + 1); break; } }
                    b',' if depth == 1 => { parts.push(message[start..at].trim()); start = at + 1; }
                    _ => {}
                }
            }
        }
        match (close, parts.split_last()) {
            (Some(close), Some((result, arguments))) => { out.push_str(&format!("fn({}) -> {result}", arguments.join(", "))); i = close; }
            _ => { out.push_str("fn(..)"); i = end; }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn call_traits_are_shown_as_written() {
        assert_eq!(super::source_spelling("`Same<U64>` does not implement `WitchyFn1<&Bool, Bool>`; it implements `WitchyFn1<&U64, Bool>`"),
            "`Same<U64>` does not implement `fn(&Bool) -> Bool`; it implements `fn(&U64) -> Bool`");
        assert_eq!(super::source_spelling("`W: Any + WitchyOnce0<Result<Vec<U64>, (U64, Bool)>>` and `WitchyOnce2<&T@3, U64, ()>`, `WitchyOnce0.call_once`, `WitchyFn2`"),
            "`W: Any + once fn() -> Result<Vec<U64>, (U64, Bool)>` and `once fn(&T, U64) -> ()`, `call_once`, `fn(..)`");
        assert_eq!(super::source_spelling("MyWitchyFn1 and WitchyFnord"), "MyWitchyFn1 and WitchyFnord");
    }
    #[test]
    fn compiler_spellings_of_names_are_shown_as_written() {
        assert_eq!(super::source_spelling("`Unit@7.helper` is private; `#Z.z` too; `Pt@12`"), "`Unit.helper` is private; `Z.z` too; `Pt`");
        assert_eq!(super::source_spelling("user@example 3 # x `#a` a@b"), "user@example 3 # x `#a` a@b");
        // A method of one of a type's impls of a trait: with the impl where it is known.
        super::name_impl_method("Spelt.cap#2", "impl Cap<Witchy#U64#42, Witchy#Bool#T> for Spelt");
        assert_eq!(super::source_spelling("function `Spelt.cap#2`"), "function `Spelt.cap (impl Cap<42, true> for Spelt)`");
        super::name_impl_method("Spelt.clamp#1", "impl Clamp<Bool> for Spelt");
        assert_eq!(super::source_spelling("function `Spelt.clamp#1` and `Spelt@3.other#0`; `Closure#4.call#0`, issue #12, `x.y #3`"),
            "function `Spelt.clamp (impl Clamp<Bool> for Spelt)` and `Spelt.other`; `Closure#4.call`, issue #12, `x.y #3`");
    }
}
