//! Closures (book: tour-functions.md, "Closures"), first version: desugared here, so the
//! checker, proofs and code generator see only records, traits and generics.
//!
//! - `fn(n: U64) -> U64: n + by` is a value of a sealed record `Closure#<at>` (a name no source can write; not `#...`, which marks a blanket impl) holding what
//!   it captures (`by`, copied), with `impl WitchyFn1<U64, U64>`: `call(self: &Self, n: U64)`
//!   copies each capture into a local and returns the body.
//! - A parameter `f: fn(U64) -> U64` makes the function generic: `f: #F0` with the bound
//!   `#F0: WitchyFn1<U64, U64>`, so any closure of that shape may be passed.
//! - `f(x)` where `f` is such a parameter, or a local bound to a closure, is `f.call(x)`.
//! - The call traits are the compiler's: `WitchyFn<n>` and `WitchyOnce<n>` are names no source
//!   writes (`refuse_generated`). A source spells them `fn(A) -> R` and `once fn(A) -> R`, as a
//!   parameter's type, as a bound and as the trait of an impl (`call_spelling`), and a message
//!   shows them so (diagnostic.rs).
//! - A closure written in a generic function is generic over the type parameters of that
//!   function it names: `sealed type Closure#<at><T>` with `impl<T: Bounds> WitchyOnce0<R> for
//!   Closure#<at><T>` (`closure_generics_of`). Where it is made, the checker gives the record
//!   the function's own parameters of those names (check/resolution.rs, `closure_type`).
//!
//! In this first version arguments, results and captures are numbers or Bools, as in
//! generators: a closure holds no owner, reference or capability, so nothing can escape a
//! loan through one. A captured variable is a parameter or a `let`/`let mut` with a type.
use super::{generator::scalar, Kind, Parser};
use std::collections::BTreeMap;
use crate::{ast::{Declaration, Expr, Expression, Statement, Type}, diagnostic::Diagnostic};

/// The type `fn(A) -> R` as parsed, before a parameter of it is made generic.
pub(super) const FN_TYPE: &str = "#Fn";

/// After the result of a function type written as a parameter's type: `nosuspend` followed it.
const QUIET: &str = "#nosuspend";

/// Whether a written type has an elided reference lifetime (`&T`, `&'_ T`).
fn elides(t: &Type) -> bool {
    match t {
        Type::Borrow { inner, lifetime, .. } => lifetime.as_deref().is_none_or(|l| l == "'_") || elides(inner),
        Type::Named(_, arguments) => arguments.iter().any(|a| matches!(a, Type::Lifetime(l) if l == "'_") || elides(a)),
        Type::Array { element: inner, .. } | Type::Slice(inner) => elides(inner),
        Type::Record(fields) => fields.iter().any(|(_, t)| elides(t)),
        Type::Union(variants) => variants.iter().any(|(_, t)| t.as_ref().is_some_and(elides)),
        Type::Unit | Type::Lifetime(_) => false,
    }
}
/// Whether an elided lifetime in a result has several among the parameters to choose from.
fn result_elided_among_several(parameters: &[(String, Type)], result: &Type) -> bool {
    if !elides(result) { return false; }
    let (mut among, mut elided) = (Vec::new(), 0);
    for (_, t) in parameters { lifetimes_of(t, &mut among, &mut elided); }
    among.len() + elided > 1
}
/// The lifetimes a written type names (each once) and how many it elides.
fn lifetimes_of(t: &Type, named: &mut Vec<String>, elided: &mut usize) {
    fn one(l: &Option<String>, named: &mut Vec<String>, elided: &mut usize) { match l.as_deref() { Some(l) if l != "'_" => { if l != "'static" && !named.iter().any(|n| n == l) { named.push(l.to_string()); } } _ => *elided += 1 } }
    match t {
        Type::Borrow { inner, lifetime, .. } => { one(lifetime, named, elided); lifetimes_of(inner, named, elided); }
        Type::Named(_, arguments) => for a in arguments { match a { Type::Lifetime(l) => one(&Some(l.clone()), named, elided), a => lifetimes_of(a, named, elided) } },
        Type::Array { element: inner, .. } | Type::Slice(inner) => lifetimes_of(inner, named, elided),
        Type::Record(fields) => for (_, t) in fields { lifetimes_of(t, named, elided); },
        Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { lifetimes_of(t, named, elided); },
        Type::Unit | Type::Lifetime(_) => {}
    }
}
/// The type with each elided reference lifetime named `lifetime`, for a suggestion.
fn name_elided(t: &Type, lifetime: &str) -> Type {
    match t {
        Type::Borrow { mutable, inner, lifetime: written } => Type::Borrow { mutable: *mutable, inner: Box::new(name_elided(inner, lifetime)), lifetime: Some(match written { Some(l) if l != "'_" => l.clone(), _ => lifetime.to_string() }) },
        Type::Named(name, arguments) => Type::Named(name.clone(), arguments.iter().map(|a| name_elided(a, lifetime)).collect()),
        other => other.clone(),
    }
}

/// The types closures ask the checker for. A closure is written out where it is parsed, which
/// takes the type of each variable it captures. Where that is not evident, the closure leaves the
/// variable out and asks; the checker reads the function the closure is made in
/// (check/generators.rs, `captures`), and the program is parsed again, told each type
/// (compiler/mod.rs, `parsed`). Only a program with such a closure is read twice.
#[derive(Default)]
struct Asking { told: BTreeMap<(usize, String), Type>, parameters: Vec<Parameter>, asked: Vec<Asked> }
/// A type parameter that stands for a captured type no source can write (a brand, the type an
/// `impl` result hides): its name, whether it may hold a reference, and its bounds. A closure
/// that names one is generic over it, and where the closure is made the value captured settles it.
pub(crate) type Parameter = (String, bool, Vec<String>);
/// A closure, by where it starts, and a variable it captures, by its name and where it is bound.
#[derive(Clone)]
pub(crate) struct Asked {
    pub(crate) closure: usize,
    pub(crate) name: String,
    pub(crate) bound: usize,
    pub(crate) open_result: bool,
}
thread_local! { static ASKING: std::cell::RefCell<Option<Asking>> = const { std::cell::RefCell::new(None) }; }
/// Closures may ask while this is held.
pub(crate) struct Answering(());
impl Answering {
    pub(crate) fn begin() -> Answering { ASKING.with(|a| *a.borrow_mut() = Some(Asking::default())); Answering(()) }
    /// What was asked since this was last read.
    pub(crate) fn asked(&self) -> Vec<Asked> { ASKING.with(|a| a.borrow_mut().as_mut().map(|a| std::mem::take(&mut a.asked)).unwrap_or_default()) }
    /// Tells each variable's type, in place of what was told before. The one refused: another
    /// type was told for what is bound there (code written out more than once from one place).
    pub(crate) fn tell(&self, types: &[(Asked, Type)], parameters: Vec<Parameter>) -> Result<(), Asked> {
        let mut told = BTreeMap::new();
        for (asked, ty) in types {
            if *told.entry((asked.bound, asked.name.clone())).or_insert_with(|| ty.clone()) != *ty { return Err(asked.clone()); }
        }
        ASKING.with(|a| if let Some(a) = a.borrow_mut().as_mut() { a.told = told; a.parameters = parameters; });
        Ok(())
    }
}
impl Drop for Answering { fn drop(&mut self) { ASKING.with(|a| *a.borrow_mut() = None); } }
fn ask(closure: usize, name: &str, bound: usize, open_result: bool) -> bool {
    ASKING.with(|a| a.borrow_mut().as_mut().is_some_and(|a| { a.asked.push(Asked { closure, name: name.to_string(), bound, open_result }); true }))
}
/// The names asked for, from the `from`th on.
fn asked_from(from: usize) -> Vec<String> { ASKING.with(|a| a.borrow().as_ref().map(|a| a.asked[from..].iter().map(|a| a.name.clone()).collect()).unwrap_or_default()) }
/// Whether a closure read since the last answers asked for a type.
pub(super) fn asking() -> bool { ASKING.with(|a| a.borrow().as_ref().is_some_and(|a| !a.asked.is_empty())) }
pub(super) fn told(bound: usize, name: &str) -> Option<Type> {
    ASKING.with(|a| a.borrow().as_ref().filter(|a| !a.told.is_empty()).and_then(|a| a.told.get(&(bound, name.to_string())).cloned()))
}

/// The type `once fn(A) -> R` as parsed, before a parameter of it is made generic.
pub(super) const ONCE_TYPE: &str = "#Once";

/// A name, since bounds are read again as text; no source writes it (`refuse_generated`).
fn trait_name(arity: usize) -> String { format!("WitchyFn{arity}") }
fn once_trait_name(arity: usize) -> String { format!("WitchyOnce{arity}") }

/// The compiler's own names, which a source file does not write: every name that begins
/// `Witchy` and a capital letter (the call traits, a closure's record before it is named, the
/// types grants and formats are written with).
pub(super) fn refuse_generated(tokens: &[super::Token], base: usize) -> Result<(), Diagnostic> {
    for token in tokens {
        let Kind::Name(name) = &token.kind else { continue };
        let Some(rest) = name.strip_prefix("Witchy") else { continue };
        if !rest.starts_with(|c: char| c.is_ascii_uppercase()) { continue; }
        let span = token.span.start + base..token.span.end + base;
        let numbered = |prefix: &str| rest.strip_prefix(prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        return Err(refuse(&span, if numbered("Fn") { "this is the compiler's own name for a call trait: write the trait as `fn(A) -> R`, in a bound (`F: fn(U64) -> U64`) and in an impl (`impl fn(U64) -> U64 for Type:`)".into() }
            else if numbered("Once") { "this is the compiler's own name for a call trait: write the trait as `once fn(A) -> R`, in a bound (`W: Any + once fn() -> R`) and in an impl (`impl once fn() -> R for Type:`)".into() }
            else { "a name that begins `Witchy` and a capital letter is the compiler's own: choose another".into() }));
    }
    Ok(())
}

/// In `call_arities`, the call-once trait of closures that take over owners: `WitchyOnce0<R>`,
/// with `call_once(self: Self) -> R`, run once and consumed (docs/wasm-closures.md).
pub(super) const ONCE: usize = usize::MAX;

fn refuse(span: &std::ops::Range<usize>, message: String) -> Diagnostic {
    Diagnostic::new("W0401", span.clone(), message)
}

/// Whether a body (its debug text) names `name` by value somewhere: not only lent (`&name`,
/// `&mut name`), read through (`*name`), or as the value a field or method is taken of.
fn by_value(text: &str, name: &str) -> bool {
    let named = format!("Expr {{ kind: Name({name:?})");
    let all = text.matches(&named).count();
    let lent: usize = ["Unary(\"&\", ", "Unary(\"&mut\", ", "Unary(\"*\", ", "Field(", "Index("].iter().map(|before| text.matches(&format!("{before}{named}")).count()).sum();
    all > lent
}

/// Whether a body (its debug text) names `name` among a call's written type arguments, which
/// are kept in the name called (`zero<T>`, expression.rs).
fn in_type_arguments(text: &str, name: &str) -> bool {
    text.split('"').skip(1).step_by(2).filter(|written| written.ends_with('>') && written.contains('<'))
        .any(|written| written.split_once('<').is_some_and(|(_, list)| list.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '#' || c == '@')).any(|word| word == name)))
}

/// Type arguments of the generated record and the premises for its impls.
/// Copy the parsed terms directly. In particular a projection equality,
/// a bound lifetime and a const parameter are not ordinary trait names.
struct Generic {
    applied: String,
    names: Vec<String>,
    any: Vec<bool>,
    bounds: Vec<Vec<String>>,
    predicates: Vec<(Type, Vec<String>)>,
}

impl Generic {
    fn attach(&self, implementation: &mut Declaration) {
        if let Declaration::Impl { generics, any, bounds, predicates, .. } = implementation {
            debug_assert_eq!(generics, &self.names);
            any.clone_from(&self.any);
            bounds.clone_from(&self.bounds);
            predicates.clone_from(&self.predicates);
        }
    }
}

impl Parser {
    /// The type parameters of the function a closure is written in that the closure names: in
    /// the types of what it captures, takes and gives, in its body (a type written there, a
    /// closure made there that names one), and in the bounds of those. The closure's record is
    /// generic over them, under their own names and with their bounds, so each instance of the
    /// function has its own instance of the closure (docs/wasm-closures.md).
    fn closure_generics_of(&self, types: &[&Type], body: &str) -> Generic {
        let shown = format!("{types:?}");
        let variable = |name: &str| self.scope_types.iter().any(|local| local.name == *name);
        let inner: Vec<&Vec<String>> = self.closure_generics.iter().filter(|(record, _)| body.contains(&format!("Name({record:?})"))).map(|(_, names)| names).collect();
        let hidden: Vec<Parameter> = if shown.contains("\"#Captured") || inner.iter().any(|names| names.iter().any(|n| n.starts_with("#Captured"))) { ASKING.with(|a| a.borrow().as_ref().map(|a| a.parameters.clone()).unwrap_or_default()) } else { Vec::new() };
        let in_scope: Vec<&String> = self.generic_scope.iter().chain(hidden.iter().map(|(name, ..)| name)).fold(Vec::new(), |mut seen, name| { if !seen.contains(&name) { seen.push(name); } seen });
        let bounds = |name: &str| self.generic_bounds.iter().chain(&hidden).rev().find(|(n, _, _)| n == name).map(|(_, any, traits)| (*any, traits.as_slice())).unwrap_or((false, &[]));
        let mut named: Vec<bool> = in_scope.iter().map(|name| {
            let as_type = format!("Named({name:?}, [])");
            let path = format!("Named(\"{name}.");
            shown.contains(&as_type) || body.contains(&as_type) || shown.contains(&path) || body.contains(&path)
                || in_type_arguments(body, name) || (body.contains(&format!("Name({name:?})")) && !variable(name)) || inner.iter().any(|names| names.contains(name))
        }).collect();
        // A bound of one it names may name another (`X: Extract<C>`).
        // A premise can also relate several slots (`&T: Mark<U>`,
        // `K >= M`). Include the whole premise and all its dependencies.
        let mentions = |text: &str| -> Vec<usize> {
            let mut slots = Vec::new();
            for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '#' || c == '@')) {
                if let Some(i) = in_scope.iter().position(|name| name.as_str() == word) { slots.push(i); }
            }
            slots
        };
        let links: Vec<_> = self.generic_predicates.iter().map(|(ty, bs)| {
            let mut slots = mentions(&ty.render());
            for b in bs { slots.extend(mentions(b)); }
            slots
        }).collect();
        loop {
            let mut grown = false;
            for at in 0..in_scope.len() {
                if !named[at] { continue; }
                for bound in bounds(in_scope[at]).1 {
                    for i in mentions(bound) {
                        if !named[i] { named[i] = true; grown = true; }
                    }
                }
            }
            for slots in &links {
                if slots.iter().any(|&i| named[i]) {
                    for &i in slots {
                        if !named[i] { named[i] = true; grown = true; }
                    }
                }
            }
            if !grown { break; }
        }
        let predicates = self.generic_predicates.iter().zip(links).filter_map(|(term, slots)|
            slots.iter().any(|&i| named[i]).then(|| term.clone())).collect();
        let names: Vec<String> = in_scope.iter().zip(&named).filter(|(_, named)| **named).map(|(name, _)| (*name).clone()).collect();
        let applied = if names.is_empty() { String::new() } else { format!("<{}>", names.join(", ")) };
        let (any, bounds) = names.iter().map(|name| {
            let (any, traits) = bounds(name);
            // A brand new at the function's opening is, inside it, a brand like any other.
            let traits = traits.iter().map(|t| if t == "Fresh" { "Brand".into() } else { t.clone() }).collect();
            (any, traits)
        }).unzip();
        Generic { applied, names, any, bounds, predicates }
    }

    /// `fn(A, B) -> R` in a type, after the `fn`; `once`: after `once fn`.
    pub(super) fn function_type(&mut self, once: bool) -> Result<Type, Diagnostic> {
        let at = self.token().span.clone();
        self.expect(Kind::Symbol("("))?;
        let mut parts = self.parameters(")", Self::ty)?;
        if !self.symbol("->") { return Err(self.error(if once { "work run once states its result: `once fn() -> U64`" } else { "a function type states its result: `fn(U64) -> U64`" })); }
        parts.push(self.ty()?);
        // A function type's lifetimes are kept: one in scope is the function's, and an elided
        // one, or one of `for<'a>`, is the call's own (`fn(&T) -> &U` is `for<'a> fn(&'a T) ->
        // &'a U`, LIFETIMES-DESIGN.md §4.5). An elided lifetime in the result is the one lifetime
        // among the arguments, or, where they have none, what the function value holds (a
        // closure's captures); with several it is refused, as Rust refuses it.
        if let Some((result, arguments)) = parts.split_last() && elides(result) {
            let mut among: Vec<String> = Vec::new();
            let mut elided = 0;
            for argument in arguments { lifetimes_of(argument, &mut among, &mut elided); }
            if among.len() + elided > 1 {
                return Err(refuse(&at, format!("missing lifetime specifier: this function type's result holds a reference, but the type does not say which argument it is borrowed from: name one lifetime on that argument and the result (`for<'a> fn({}) -> {}`)", arguments.iter().map(|t| name_elided(t, "'a").render()).collect::<Vec<_>>().join(", "), name_elided(result, "'a").render())));
            }
        }
        let mut parts = parts;
        if once && parts.len() > 9 { return Err(refuse(&at, "a closure takes at most 8 arguments".into())); }
        // A callable may always pause its task, and its caller's effect follows it: `suspends`
        // is said of a function. What never pauses is said of the type parameter.
        if matches!(&self.token().kind, Kind::Name(n) if n == "suspends") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("," | ")" | "+" | ">")) | Some(Kind::Name(_))) {
            return Err(self.error("`suspends` is said of a function, after its result: what is called through a function type may always pause, and `nosuspend` after it says this one never does"));
        }
        // `f: fn(U64) -> U64 nosuspend`: as `F: fn(U64) -> U64 nosuspend` bounds a type
        // parameter, for the one a parameter of this type is given (`function_parameters`).
        if self.impl_parameters {
            let quiet = self.keyword("nosuspend");
            let flags = self.execution_promises()?;
            if flags != 0 { parts.push(Type::Named(format!("#effects{flags}"), Vec::new())); }
            if quiet { parts.push(Type::Named(QUIET.into(), Vec::new())); }
        }
        Ok(Type::Named(if once { ONCE_TYPE } else { FN_TYPE }.into(), parts))
    }

    /// A call trait where a trait is named, in a bound or at the head of an impl: `fn(A) -> R`
    /// is `WitchyFn<n><A, R>` and `once fn(A) -> R` is `WitchyOnce<n><A, R>`, the trait the
    /// program is then given (`call_arities`). None: what is written here is no call trait.
    pub(super) fn call_spelling(&mut self) -> Result<Option<Type>, Diagnostic> {
        let named = |parser: &Self, at: usize, word: &str| matches!(parser.peek_token(at).map(|t| &t.kind), Some(Kind::Name(n)) if n == word);
        // `for<'a> fn(&'a T) -> &'a U`: lifetimes of the call alone.
        if named(self, self.cursor, "for") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("<"))) {
            let outer = self.lifetime_scope.len();
            self.for_lifetimes()?;
            if !(named(self, self.cursor, "fn") || (named(self, self.cursor, "once") && named(self, self.cursor + 1, "fn"))) { return Err(self.error("`for<'a>` goes before a function type: `F: for<'a> fn(&'a T) -> &'a U`")); }
            let found = self.call_spelling();
            self.lifetime_scope.truncate(outer);
            return found;
        }
        let once = named(self, self.cursor, "once") && named(self, self.cursor + 1, "fn");
        let start = self.cursor + usize::from(once);
        if !named(self, start, "fn") || !matches!(self.peek_token(start + 1).map(|t| &t.kind), Some(Kind::Symbol("("))) { return Ok(None); }
        if once { self.take(); }
        self.take();
        let Type::Named(_, parts) = self.function_type(once)? else { unreachable!("a function type is named") };
        let arity = parts.len() - 1;
        self.call_arities.insert(if once { ONCE - arity } else { arity });
        Ok(Some(Type::Named(if once { once_trait_name(arity) } else { trait_name(arity) }, parts)))
    }

    /// `for<'a, 'b>`: lifetimes in scope for the function type after it.
    pub(super) fn for_lifetimes(&mut self) -> Result<(), Diagnostic> {
        self.take();
        self.take();
        let mut listed = Vec::new();
        let names = self.parameters(">", |parser| {
            let at = parser.token().span.clone();
            let Kind::Lifetime(name) = parser.token().kind.clone() else { return Err(parser.error("`for<...>` lists lifetimes: `for<'a>`")); };
            parser.take();
            parser.declare_lifetime(&name, &listed, &at)?;
            listed.push(name.clone());
            Ok(name)
        })?;
        self.lifetime_scope.extend(names);
        Ok(())
    }

    pub(super) fn execution_promises(&mut self) -> Result<u8, Diagnostic> {
        let mut flags = 0;
        loop {
            let bit = if self.keyword("noalloc") { 1 }
                else if self.keyword("noblock") { 2 }
                else if self.keyword("noreentry") { 4 }
                else { return Ok(flags) };
            if flags & bit != 0 { return Err(self.error("duplicate execution promise")); }
            flags |= bit;
        }
    }

    /// Each parameter of a function type becomes a type parameter bounded by the call trait
    /// of its shape. Returns the names of those parameters, which calls rewrite.
    pub(super) fn function_parameters(&mut self, generics: &mut Vec<String>, any: &mut Vec<bool>, bounds: &mut Vec<Vec<String>>, nosuspend: &mut Vec<bool>, callbacks: &mut Vec<(String, u8)>, parameters: &mut [(String, Type)]) -> Result<Vec<String>, Diagnostic> {
        let span = self.token().span.clone();
        let mut names = Vec::new();
        // `nosuspend` after a function type, taken off its parts: the flag of its type parameter.
        fn quiet(ty: &mut Type, index: usize, callbacks: &mut Vec<(String, u8)>) -> bool {
            let parts = match ty { Type::Named(_, parts) => parts, Type::Borrow { inner, .. } => match inner.as_mut() { Type::Named(_, parts) => parts, _ => return false }, _ => return false };
            let marked = matches!(parts.last(), Some(Type::Named(n, _)) if n == QUIET);
            if marked { parts.pop(); }
            if let Some(Type::Named(n, _)) = parts.last() && let Some(flags) = n.strip_prefix("#effects") {
                callbacks.push((format!("#F{index}"), flags.parse().expect("parser effect flags")));
                parts.pop();
            }
            marked
        }
        // A function type may also name the type parameters in scope (`fn(T) -> Bool` in a
        // method of `Vec<T>`): a closure literal's own types are still numbers and Bools, and
        // ownership through a call trait is checked like any generic call.
        let in_scope: Vec<String> = self.generic_scope.iter().cloned().chain(generics.iter().cloned()).collect();
        // And their associated types: `fn(I.Item) -> R`.
        let named = |t: &Type| scalar(t) || matches!(t, Type::Named(n, a) if a.is_empty() && (in_scope.contains(n) || n.split_once('.').is_some_and(|(parameter, _)| in_scope.iter().any(|g| g == parameter))));
        // An argument may also be a shared reference to anything: `fn(&String) -> Bool`.
        let allowed = |t: &Type| named(t) || matches!(t, Type::Borrow { .. });
        // A result may also be nothing: `fn(U64) -> ()`, a callback run for what it does, and a
        // shared reference, borrowed from an argument or from what the function value holds.
        let given = |t: &Type| named(t) || *t == Type::Unit || matches!(t, Type::Borrow { mutable: false, .. });
        let shape = |parts: &[Type]| parts.split_last().is_some_and(|(result, arguments)| given(result) && arguments.iter().all(allowed));
        for (index, (name, ty)) in parameters.iter_mut().enumerate() {
            let function = |t: &Type| matches!(t, Type::Named(n, _) if n == FN_TYPE || n == ONCE_TYPE);
            if function(ty) || matches!(&*ty, Type::Borrow { inner, .. } if function(inner)) {
                nosuspend.resize(generics.len(), false);
                nosuspend.push(quiet(ty, index, callbacks));
            }
            match ty {
                Type::Named(n, parts) if n == FN_TYPE => {
                    if !shape(parts) { return Err(refuse(&span, format!("`{name}`: a function type takes and gives numbers, Bools, type parameters or shared references in this first version"))); }
                    let generic = format!("#F{index}");
                    generics.push(generic.clone());
                    any.push(false);
                    bounds.push(vec![Type::Named(trait_name(parts.len() - 1), parts.clone()).render()]);
                    // In scope in the body: a closure written there that captures this parameter is generic over it.
                    self.generic_scope.push(generic.clone());
                    self.generic_bounds.push((generic.clone(), *any.last().expect("just pushed"), bounds.last().expect("just pushed").clone()));
                    self.call_arities.insert(parts.len() - 1);
                    *ty = Type::Named(generic, Vec::new());
                    names.push(name.clone());
                }
                // `f: &fn(U64) -> U64`: a callback lent, not handed over. It may hold what is not
                // copied (a capability: docs/design-closure-authority.md), so its type
                // parameter is `Any`: the callee calls it and neither copies nor drops it.
                Type::Borrow { mutable: false, inner, .. } if matches!(inner.as_ref(), Type::Named(n, _) if n == FN_TYPE) => {
                    let Type::Named(_, parts) = inner.as_ref() else { unreachable!() };
                    if !shape(parts) { return Err(refuse(&span, format!("`{name}`: a function type takes and gives numbers, Bools, type parameters or shared references in this first version"))); }
                    let generic = format!("#F{index}");
                    generics.push(generic.clone());
                    any.push(true);
                    bounds.push(vec![Type::Named(trait_name(parts.len() - 1), parts.clone()).render()]);
                    // In scope in the body: a closure written there that captures this parameter is generic over it.
                    self.generic_scope.push(generic.clone());
                    self.generic_bounds.push((generic.clone(), *any.last().expect("just pushed"), bounds.last().expect("just pushed").clone()));
                    self.call_arities.insert(parts.len() - 1);
                    *ty = Type::borrow(false, Type::Named(generic, Vec::new()));
                    names.push(name.clone());
                }
                // `work: once fn() -> R`: work handed over, to run once or give up. It may hold
                // what it took over, so its type parameter is `Any`, as `W: Any + once fn() -> R`
                // with `work: W` is: without `Any` it could be copied and run twice. Called as
                // `work()` (check/methods.rs), which consumes it.
                Type::Named(n, parts) if n == ONCE_TYPE => {
                    if !parts.split_last().is_some_and(|(result, arguments)| !format!("{result:?}").contains("mutable: true") && arguments.iter().all(allowed)) {
                        return Err(refuse(&span, format!("`{name}`: work run once takes numbers, Bools, type parameters or shared references, and gives a value or a shared reference")));
                    }
                    let generic = format!("#F{index}");
                    generics.push(generic.clone());
                    any.push(true);
                    bounds.push(vec![Type::Named(once_trait_name(parts.len() - 1), parts.clone()).render()]);
                    // In scope in the body: a closure written there that captures this parameter is generic over it.
                    self.generic_scope.push(generic.clone());
                    self.generic_bounds.push((generic.clone(), *any.last().expect("just pushed"), bounds.last().expect("just pushed").clone()));
                    self.call_arities.insert(ONCE - (parts.len() - 1));
                    *ty = Type::Named(generic, Vec::new());
                }
                Type::Borrow { inner, .. } if matches!(inner.as_ref(), Type::Named(n, _) if n == ONCE_TYPE) => {
                    return Err(refuse(&span, format!("`{name}`: work run once is handed over, not lent, since running it consumes it: `{name}: once fn() -> R`")));
                }
                other if format!("{other:?}").contains(&format!("{FN_TYPE:?}")) || format!("{other:?}").contains(&format!("{ONCE_TYPE:?}")) => {
                    return Err(refuse(&span, format!("`{name}`: a function type is a parameter's own type in this first version, not inside `&` or another type")));
                }
                _ => {}
            }
        }
        Ok(names)
    }

    /// A closure's `impl Discard`: the record taken apart, and each owner it took over given up,
    /// as its call trait's own `discard` does (`once_closure`). With it a closure is a
    /// `T: Discard` like any other value, so what holds one (an adapter over an owning
    /// sequence) is discarded whole.
    fn closure_discard(&mut self, record: &str, generic: &Generic, at: &std::ops::Range<usize>, fields: &[&str], owned: &[(String, Type)]) -> Result<Declaration, Diagnostic> {
        let this = format!("WitchyClosure{}", generic.applied);
        let mut text = format!("impl{} Discard for {this}:\n    fn discard(self: {this}):\n", generic.applied);
        if fields.is_empty() { text.push_str("        return\n"); } else { text.push_str(&format!("        let WitchyClosure({}) = self\n", fields.join(", "))); }
        let module = self.module();
        let mut tokens = super::lex_written(&text)?;
        for token in &mut tokens {
            token.span = at.clone();
            if let Kind::Name(name) = &mut token.kind && name == "WitchyClosure" { *name = record.to_string(); }
        }
        let mut implementation = Parser::written(tokens, &self.modules).declaration()?;
        generic.attach(&mut implementation);
        if let Declaration::Impl { methods, .. } = &mut implementation {
            for (method, _) in methods.iter_mut() {
                method.module = module;
                for (name, ty) in owned {
                    if capability(ty) || matches!(ty, Type::Borrow { .. }) { continue; }
                    let receiver = Expr { kind: Expression::Name(name.clone()), span: at.clone() };
                    let callee = Expr { kind: Expression::Field(Box::new(receiver), crate::ast::GIVE_UP.into()), span: at.clone() };
                    method.body.push(Statement::Dispose { name: name.clone(), call: Expr { kind: Expression::Call(Box::new(callee), Vec::new()), span: at.clone() } });
                }
            }
        }
        Ok(implementation)
    }
    /// A closure, after the `fn` that starts it.
    pub(super) fn closure(&mut self, at: std::ops::Range<usize>, once: bool) -> Result<Expression, Diagnostic> {
        let before = asked_from(0).len();
        self.expect(Kind::Symbol("("))?;
        let parameters = self.parameters(")", Self::typed_name)?;
        // `-> T`, or left out: then read from the body below (`inferred`).
        let stated = if self.symbol("->") { Some(self.ty()?) } else { None };
        self.expect(Kind::Symbol(":"))?;
        // `fn(n: U64) -> U64: n * n`, or a block whose statements end in `return`.
        let block = if self.eat(&Kind::Newline) {
            self.expect(Kind::Indent)?;
            // A closure is not its maker's generator: a `yield` in it is refused as outside one
            // (found by an adversarial review: it crashed the checker).
            let generator = std::mem::replace(&mut self.generator, false);
            let mut statements = Vec::new();
            let mut parsed = Ok(());
            while !self.at(&Kind::Dedent) { parsed = self.statement_into(&mut statements); if parsed.is_err() { break; } }
            self.generator = generator;
            parsed?;
            self.expect(Kind::Dedent)?;
            Some(statements)
        } else { None };
        let body = match block { Some(_) => Expr { kind: Expression::Unit, span: at.clone() }, None => self.expression(0)? };
        let mut open_result = false;
        let result = match stated {
            Some(result) => result,
            None => match &block {
                // A block that returns no value gives `()`.
                Some(statements) if !returns_value(statements) => Type::Unit,
                Some(_) => return Err(refuse(&at, "a closure whose block returns a value states its result type: `fn(n: U64) -> U64:`".into())),
                None => match self.inferred(&body, &parameters) {
                    Some(result) => result,
                    // Shown once the types it asks for are told.
                    None if self.asks(&body, &parameters) => {
                        open_result = true;
                        Type::Unit
                    }
                    None => return Err(refuse(&at, "this closure's result type is not evident from its body (a parameter, a captured variable, a comparison or a decimal number): state it, `fn(n: U64) -> U64: ...`".into())),
                },
            },
        };
        // A closure may give a reference, or a value that holds one: borrowed from an argument
        // (an elided lifetime in the result is the one lifetime among its parameters) or, where
        // its parameters have none, from what it captured (check/lifetimes.rs, `Made::Call`).
        if result_elided_among_several(&parameters, &result) {
            return Err(refuse(&at, format!("missing lifetime specifier: this closure's result holds a reference, but its parameters have several lifetimes and it does not say which one it is borrowed from: name one lifetime on that parameter and the result (`fn({}) -> {}`, with `'a` declared by the function the closure is written in)", parameters.iter().map(|(n, t)| format!("{n}: {}", name_elided(t, "'a").render())).collect::<Vec<_>>().join(", "), name_elided(&result, "'a").render())));
        }
        // What the body names of the enclosing function's variables, latest binding first.
        let mut text = match &block { Some(statements) => format!("{statements:?}"), None => format!("{body:?}") };
        // A closure inside it names what it left out to ask for.
        for name in asked_from(before) { text.push_str(&format!("Name({name:?})")); }
        let mut captures: Vec<(String, Type)> = Vec::new();
        // Capabilities the closure takes over (moved in; read through `self` in `call`).
        let mut held: Vec<(String, Type)> = Vec::new();
        // Owners the closure takes over (moved in); a closure holding one is called once.
        let mut owned: Vec<(String, Type)> = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        let direct = match &body.kind { Expression::Name(name) if block.is_none() => Some(name), _ => None };
        for local in self.scope_types.iter().rev() {
            let name = &local.name;
            if direct.is_some_and(|only| only != name) || seen.contains(&name.as_str()) { continue; }
            seen.push(name);
            if parameters.iter().any(|(p, _)| p == name) { continue; }
            if direct.is_none() && !text.contains(&format!("Name({name:?})")) { continue; }
            // An integer literal captured as the entire result has a
            // direct width requirement. The generated record field
            // carries it to the same equations as a written use.
            if local.integer && direct.is_some() && matches!(&result, Type::Named(n, args)
                if args.is_empty() && matches!(n.as_str(), "U8" | "U16" | "U32" | "U64" | "Usize" | "I64"))
            {
                captures.push((name.clone(), result.clone()));
                break;
            }
            match &local.ty {
                Some(t) if scalar(t) => captures.push((name.clone(), t.clone())),
                // A shared reference or slice is copied in too: the closure is then a view, and
                // keeps what it borrows lent while it is in use (docs/design-references-to-views.md,
                // step 3).
                Some(t @ Type::Borrow { mutable: false, .. }) => captures.push((name.clone(), t.clone())),
                // A record of numbers, Bools and shared references (a view such as a cursor)
                // is copied in as they are, used by value or not. Read from the record's
                // declaration; `call` copies it out of `&self`, which the checker allows only
                // of a value that is copied.
                Some(t) if self.copied_record(t, 0) => captures.push((name.clone(), t.clone())),
                // What the body moves, it takes over: the closure is then called once.
                Some(t) if !scalar(t) && !matches!(t, Type::Borrow { .. }) && by_value(&text, name) => owned.push((name.clone(), t.clone())),
                // A `&mut` is taken over too, however the body uses it: one called more than
                // once would lend it from `&self`, which gives no `&mut`.
                Some(t @ Type::Borrow { mutable: true, .. }) if once => owned.push((name.clone(), t.clone())),
                Some(t) if capability(t) => held.push((name.clone(), t.clone())),
                Some(_) => return Err(refuse(&at, format!("`{name}` is captured by a closure, which holds numbers, Bools, shared references and capabilities that need no finishing in this first version"))),
                None if ask(at.start, name, local.at, open_result) => {}
                None => return Err(refuse(&at, format!("`{name}` is captured by a closure: give it a type where it is declared (`let {name}: Type = ...`)"))),
            }
        }
        let record = format!("Closure#{}", at.start);
        let generic = {
            let types: Vec<&Type> = captures.iter().chain(&held).chain(&owned).chain(&parameters).map(|(_, t)| t).chain([&result]).collect();
            self.closure_generics_of(&types, &text)
        };
        if !generic.names.is_empty() { self.closure_generics.insert(record.clone(), generic.names.clone()); }
        // Captures are also fields of the generated record. Type-check
        // `&Holder<T>`, `&T.Key` and open lengths there under the same
        // premises as in `call`, `call_once` and `discard`.
        self.state_parameters(&record, &generic.names, &generic.any, &generic.bounds, &generic.predicates, &at);
        if !owned.is_empty() || once { return self.once_closure(at, record, parameters, result, block, body, captures, held, owned, generic); }
        self.closure_shapes.insert(record.clone(), parameters.iter().map(|(_, t)| t.erased()).chain([result.erased()]).collect());
        // One of numbers and shared references is copied, so another closure may hold it.
        if generic.names.is_empty() && held.is_empty() {
            self.record_fields.insert(record.clone(), if captures.is_empty() { vec![Type::Named("Bool".into(), Vec::new())] } else { captures.iter().map(|(_, t)| t.clone()).collect() });
        }
        let arity = parameters.len();
        self.call_arities.insert(arity);
        let applied = &generic.applied;
        // The record is the compiler's: what it captured has the record's one lifetime, so a
        // lifetime the enclosing function names (`by: &'a U64`) is not written in it.
        let mut text = format!("sealed type WitchyClosure{applied}:\n");
        if captures.is_empty() && held.is_empty() { text.push_str("    witchy_nothing: Bool\n"); }
        for (name, ty) in captures.iter().chain(&held) { text.push_str(&format!("    {name}: {}\n", ty.erased().render())); }
        let shape: Vec<String> = parameters.iter().map(|(_, t)| t.erased().render()).chain([result.erased().render()]).collect();
        // A lifetime of the enclosing function its parameters or result name is the call's own
        // in its `call`: the call is checked for every one, so its result borrows only what its
        // arguments at that lifetime do, and never what it captured there.
        let mut named: Vec<String> = Vec::new();
        for t in parameters.iter().map(|(_, t)| t).chain([&result]) { let mut elided = 0; lifetimes_of(t, &mut named, &mut elided); }
        let declared = if named.is_empty() { String::new() } else { format!("<{}>", named.join(", ")) };
        text.push_str(&format!("impl{} WitchyCall<{}> for WitchyClosure{applied}:\n", generic.applied, shape.join(", ")));
        let arguments: Vec<String> = parameters.iter().map(|(n, t)| format!("{n}: {}", t.render())).collect();
        text.push_str(&format!("    fn call{declared}(self: &WitchyClosure{applied}{}{}) -> {}:\n", if arguments.is_empty() { "" } else { ", " }, arguments.join(", "), result.render()));
        for (name, ty) in &captures { text.push_str(&format!("        let {name}: {} = (*self).{name}\n", ty.erased().render())); }
        // A placeholder the body replaces (a block's statements take its place).
        text.push_str("        return witchy_body\n");
        let mut tokens = super::lex_written(&text)?;
        for token in &mut tokens {
            // An error in what is written here is reported at the closure, in its own file.
            token.span = at.clone();
            if let Kind::Name(name) = &mut token.kind {
                if name == "WitchyClosure" { *name = record.clone(); } else if name == "WitchyCall" { *name = trait_name(arity); }
            }
        }
        let module = self.module();
        let mut written = Parser::written(tokens, &self.modules);
        let mut declaration = written.declaration()?;
        if let Declaration::Record { module: m, .. } = &mut declaration { *m = module; }
        let mut implementation = written.declaration()?;
        generic.attach(&mut implementation);
        if let Declaration::Impl { methods, .. } = &mut implementation {
            for (method, _) in methods.iter_mut() {
                method.module = module;
                let names: Vec<String> = held.iter().map(|(n, _)| n.clone()).collect();
                if let Some(statements) = &block {
                    let mut statements = statements.clone();
                    for statement in &mut statements { through_self_in(statement, &names); }
                    method.body.pop();
                    method.body.extend(statements);
                } else if let Some(Statement::Return(Some(value), _)) = method.body.last_mut() {
                    let mut body = body.clone();
                    through_self(&mut body, &names);
                    *value = body;
                }
            }
        }
        self.extra.push(declaration);
        self.extra.push(implementation);
        // It holds nothing that needs ending: its `Discard` does nothing.
        let discard = self.closure_discard(&record, &generic, &at, &[], &[])?;
        self.extra.push(discard);
        let name = |n: &String| Expr { kind: Expression::Name(n.clone()), span: at.clone() };
        let values = if captures.is_empty() && held.is_empty() { vec![Expr { kind: Expression::Bool(false), span: at.clone() }] }
            else { captures.iter().map(|(n, _)| name(n))
                .chain(held.iter().map(|(n, _)| Expr { kind: Expression::Unary("move", Box::new(name(n))), span: at.clone() })).collect() };
        Ok(Expression::Call(Box::new(Expr { kind: Expression::Name(record), span: at.clone() }), values))
    }
}

impl Parser {
    /// A closure that takes over an owner (`fn() -> (): serve(socket)`): its record holds
    /// what it captured, owners included, and `call_once(self)` takes the record apart into
    /// locals of the same names and runs the body, once. Nothing is reached through `self`.
    #[allow(clippy::too_many_arguments)]
    fn once_closure(&mut self, at: std::ops::Range<usize>, record: String, parameters: Vec<(String, Type)>, result: Type, block: Option<Vec<Statement>>, body: Expr,
        captures: Vec<(String, Type)>, held: Vec<(String, Type)>, owned: Vec<(String, Type)>, generic: Generic) -> Result<Expression, Diagnostic> {
        let arity = parameters.len();
        if arity > 8 { return Err(refuse(&at, "a closure takes at most 8 arguments".into())); }
        self.call_arities.insert(ONCE - arity);
        // `once fn` that captures nothing: a record has a field.
        let nothing = ("witchy_nothing".to_string(), Type::Named("Bool".into(), Vec::new()));
        let empty = captures.is_empty() && held.is_empty() && owned.is_empty();
        let captures: Vec<(String, Type)> = if empty { vec![nothing] } else { captures };
        let fields: Vec<&(String, Type)> = captures.iter().chain(&held).chain(&owned).collect();
        let this = format!("WitchyClosure{}", generic.applied);
        let mut text = format!("sealed type {this}:\n");
        for (name, ty) in &fields { text.push_str(&format!("    {name}: {}\n", ty.erased().render())); }
        let shape: Vec<String> = parameters.iter().map(|(_, t)| t.erased().render()).chain([result.erased().render()]).collect();
        text.push_str(&format!("impl{} WitchyOnce{arity}<{}> for {this}:\n", generic.applied, shape.join(", ")));
        let arguments: String = parameters.iter().map(|(n, t)| format!(", {n}: {}", t.render())).collect();
        // As for `call`: a lifetime of the enclosing function is the call's own.
        let mut named: Vec<String> = Vec::new();
        for t in parameters.iter().map(|(_, t)| t).chain([&result]) { let mut elided = 0; lifetimes_of(t, &mut named, &mut elided); }
        let declared = if named.is_empty() { String::new() } else { format!("<{}>", named.join(", ")) };
        text.push_str(&format!("    fn call_once{declared}(self: {this}{arguments}) -> {}:\n", result.render()));

        text.push_str(&format!("        let WitchyClosure({}) = self\n", fields.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")));
        text.push_str("        return witchy_body\n");
        // As a task's function (`Task.spawn`): told to stop before it began (a race given up, a
        // shutdown), it runs nothing and gives up what it took over. Only here, at the task's
        // start: called anywhere else, `call_once` runs (an automated review: a cleanup closure
        // called in a task already told to stop was skipped).
        if arity > 0 {
        } else if result == Type::Unit {
            text.push_str(&format!("    fn start_task(self: {this}):\n        if memory.first_word() == 9223372036854775808:\n            self.discard()\n            return\n        self.call_once()\n"));
        } else {
            // Work that gives something back is not a task's (`Task.spawn` refuses it).
            text.push_str(&format!("    fn start_task(self: {this}):\n        self.discard()\n        unreachable\n"));
        }
        // Given up unstarted (a task that could not be made): the record is taken apart, and each
        // thing it took over is given up (`GIVE_UP`, added below): as the end of a scope disposes
        // of a value (check/statements.rs, `drop_way`: a number or a record of numbers needs
        // nothing, an owner has its `Discard`, a record that names none goes field by field), and
        // where that has no way, by the type's own `discard` (a method of that name, as `Socket`
        // has). One with neither is refused (`once-no-discard.refused.wy`).
        text.push_str(&format!("    fn discard(self: {this}):\n"));
        text.push_str(&format!("        let WitchyClosure({}) = self\n", fields.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")));
        let mut tokens = super::lex_written(&text)?;
        for token in &mut tokens {
            token.span = at.clone();
            if let Kind::Name(name) = &mut token.kind && name == "WitchyClosure" { *name = record.clone(); }
        }
        let module = self.module();
        let mut written = Parser::written(tokens, &self.modules);
        let mut declaration = written.declaration()?;
        if let Declaration::Record { module: m, .. } = &mut declaration { *m = module; }
        let mut implementation = written.declaration()?;
        generic.attach(&mut implementation);
        if let Declaration::Impl { methods, .. } = &mut implementation {
            for (method, _) in methods.iter_mut() {
                method.module = module;
                if method.name == "discard" {
                    // A capability or a reference needs no finishing; anything else is given up.
                    for (name, ty) in &owned {
                        if capability(ty) || matches!(ty, Type::Borrow { .. }) { continue; }
                        let receiver = Expr { kind: Expression::Name(name.clone()), span: at.clone() };
                        let callee = Expr { kind: Expression::Field(Box::new(receiver), crate::ast::GIVE_UP.into()), span: at.clone() };
                        method.body.push(Statement::Dispose { name: name.clone(), call: Expr { kind: Expression::Call(Box::new(callee), Vec::new()), span: at.clone() } });
                    }
                }
                if method.name != "call_once" { continue; }
                match &block {
                    Some(statements) => { method.body.pop(); method.body.extend(statements.iter().cloned()); }
                    None => if let Some(Statement::Return(Some(value), _)) = method.body.last_mut() { *value = body.clone(); },
                }
            }
        }
        self.extra.push(declaration);
        self.extra.push(implementation);
        let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
        let discard = self.closure_discard(&record, &generic, &at, &names, &owned)?;
        self.extra.push(discard);
        let name = |n: &String| Expr { kind: Expression::Name(n.clone()), span: at.clone() };
        let values = if empty { vec![Expr { kind: Expression::Bool(false), span: at.clone() }] } else { captures.iter().map(|(n, _)| name(n))
            .chain(held.iter().chain(&owned).map(|(n, t)| if matches!(t, Type::Borrow { .. }) { name(n) } else { Expr { kind: Expression::Unary("move", Box::new(name(n))), span: at.clone() } })).collect() };
        Ok(Expression::Call(Box::new(Expr { kind: Expression::Name(record), span: at.clone() }), values))
    }
}

/// The call traits of the arities used: `WitchyFn1<A0, R>` with `call(self: &Self, a0: A0) -> R`.
pub(super) fn call_traits(arities: &std::collections::BTreeSet<usize>, modules: &[usize]) -> Result<Vec<Declaration>, Diagnostic> {
    let mut out = Vec::new();
    for &arity in arities {
        if arity > ONCE - 16 {
            // `discard`: what an unstarted closure holds is given up, owners each discarded.
            // `start_task` (no arguments only): the same as `call_once`, as a task's function
            // (closures give nothing back there), unless the task was told to stop before it began.
            let count = ONCE - arity;
            // Type parameter names a program does not choose: a program's own type `R` or `A0`
            // conflicted with these (integration review).
            let names: Vec<String> = (0..count).map(|i| format!("WitchyArgument{i}")).collect();
            let generics = names.iter().cloned().chain(["WitchyResult".to_string()]).collect::<Vec<_>>().join(", ");
            let arguments: String = names.iter().enumerate().map(|(i, t)| format!(", a{i}: {t}")).collect();
            let start = if count == 0 { "    fn start_task(self: Self) suspends\n" } else { "" };
            let text = format!("pub trait WitchyOnce{count}<{generics}>:\n    fn call_once(self: Self{arguments}) -> WitchyResult suspends\n    fn discard(self: Self)\n{start}");
            out.push(Parser::written(super::lex_written(&text)?, modules).declaration()?);
            continue;
        }
        let names: Vec<String> = (0..arity).map(|i| format!("WitchyArgument{i}")).collect();
        let generics = names.iter().cloned().chain(["WitchyResult".to_string()]).collect::<Vec<_>>().join(", ");
        let arguments: Vec<String> = names.iter().enumerate().map(|(i, t)| format!(", a{i}: {t}")).collect();
        // `suspends`: a closure may pause its task; a caller's effect follows the closure it is
        // given (docs/design-async.md).
        let text = format!("pub trait WitchyCall<{generics}>:\n    fn call(self: &Self{}) -> WitchyResult suspends\n", arguments.concat());
        let mut tokens = super::lex_written(&text)?;
        for token in &mut tokens { if let Kind::Name(name) = &mut token.kind && name == "WitchyCall" { *name = trait_name(arity); } }
        out.push(Parser::written(tokens, modules).declaration()?);
    }
    Ok(out)
}

/// A function whose result is a function type returns one closure: its result is that
/// closure's record (the caller calls it through `call`; nothing else can be written of it).
/// Every `return` gives the same closure literal, so the type is that one record.
pub(super) fn returned(result: Type, body: &[Statement], at: &std::ops::Range<usize>, shapes: &std::collections::BTreeMap<String, Vec<Type>>, generics: &std::collections::BTreeMap<String, Vec<String>>) -> Result<Type, Diagnostic> {
    let own = matches!(&result, Type::Named(name, _) if name == FN_TYPE);
    if !own {
        // `-> &fn(...)` would hand back a callback lent to the function, which outlives it.
        if format!("{result:?}").contains(&format!("{FN_TYPE:?}")) { return Err(refuse(at, "a function returns a closure as `fn(...)`, not inside `&` or another type, in this first version".into())); }
        if format!("{result:?}").contains(&format!("{ONCE_TYPE:?}")) { return Err(refuse(at, "`once fn(...)` is a parameter's type, a bound or the trait of an impl: a function does not return work to run once in this first version. It may return a record that holds work it was given (`-> Job<W>` with `W: Any + once fn() -> U64`)".into())); }
        return Ok(result);
    }
    let Type::Named(_, parts) = &result else { unreachable!() };
    let shared = |t: &Type| matches!(t, Type::Borrow { mutable: false, .. });
    if !parts.split_last().is_some_and(|(r, a)| (scalar(r) || *r == Type::Unit || shared(r)) && a.iter().all(|t| scalar(t) || shared(t))) { return Err(refuse(at, "a function type takes and gives numbers, Bools or shared references in this first version".into())); }
    let parts: &Vec<Type> = &parts.iter().map(Type::erased).collect();
    let mut records = Vec::new();
    let mut other = false;
    fn walk(statements: &[Statement], records: &mut Vec<String>, other: &mut bool) {
        for statement in statements {
            match statement {
                Statement::Return(Some(value), _) => match &value.kind {
                    Expression::Call(callee, _) if matches!(&callee.kind, Expression::Name(n) if n.starts_with("Closure#")) => {
                        let Expression::Name(n) = &callee.kind else { unreachable!() };
                        if !records.contains(n) { records.push(n.clone()); }
                    }
                    _ => *other = true,
                },
                Statement::If { yes, no, .. } => { walk(yes, records, other); walk(no, records, other); }
                Statement::While { body, .. } | Statement::For { body, .. } | Statement::Block(body) | Statement::Using { body, .. } => walk(body, records, other),
                Statement::Match { arms, .. } => for arm in arms { walk(&arm.body, records, other); },
                Statement::Guard { failure, .. } => walk(&failure.body, records, other),
                _ => {}
            }
        }
    }
    walk(body, &mut records, &mut other);
    match records.as_slice() {
        // The closure's own shape is the declared one (found by an adversarial review: a
        // `-> fn(U64) -> U64` returned a closure of Bools, and the signature was false).
        // A closure that names the function's type parameters is its record applied to them.
        [record] if !other && shapes.get(record) == Some(parts) => Ok(Type::Named(record.clone(), generics.get(record).into_iter().flatten().map(|name| Type::Named(name.clone(), Vec::new())).collect())),
        [record] if !other => Err(refuse(at, format!("this function says it returns a `fn({}`, and the closure it returns is a `fn({}`",
            describe(parts), shapes.get(record).map(|s| describe(s)).unwrap_or_default()))),
        _ => Err(refuse(at, "a function returning a function type returns one closure, written once, in this first version".into())),
    }
}

/// `U64) -> U64` for the parts of a function type, as written after `fn(`.
fn describe(parts: &[Type]) -> String {
    let (result, arguments) = parts.split_last().expect("a function type has a result");
    format!("{}) -> {}", arguments.iter().map(Type::render).collect::<Vec<_>>().join(", "), result.render())
}

/// A capability a closure may take over: one that is used, not finished or closed (a
/// `File<Write>` must be finished, so it stays with its owner).
impl Parser {
    /// A binding's type when its value says it plainly, for what closures capture: another
    /// handle from `share()` on an allocator, clock or random source (or a reference to one),
    /// and a variable moved or copied whole. Anything else needs `let name: Type = ...`.
    /// A closure body's type when it shows: a comparison or Bool is a Bool; arithmetic and bit
    /// operations have the type of an operand that shows one (a parameter, a captured variable,
    /// a decimal number). A bare integer literal or a call does not show its type.
    fn inferred(&self, body: &Expr, parameters: &[(String, Type)]) -> Option<Type> {
        match &body.kind {
            Expression::Bool(_) => Some(Type::Named("Bool".into(), Vec::new())),
            Expression::Binary("==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||", _, _) | Expression::Unary("!", _) => Some(Type::Named("Bool".into(), Vec::new())),
            Expression::Binary("+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>", left, right) => {
                let shift = matches!(&body.kind, Expression::Binary("<<" | ">>", _, _));
                self.inferred(left, parameters).or_else(|| if shift { None } else { self.inferred(right, parameters) })
            }
            Expression::Unary("-" | "~", inner) => self.inferred(inner, parameters),
            // `if c: a else: b`: what either value shows.
            Expression::Conditional(_, yes, no) => self.inferred(yes, parameters).or_else(|| self.inferred(no, parameters)),
            Expression::Name(name) => parameters.iter().rev().find(|(n, _)| n == name).map(|(_, t)| t.clone())
                .filter(|t| scalar(t)).or_else(|| self.evident(body).filter(scalar)),
            Expression::Float(_) => self.evident(body),
            _ => None,
        }
    }
    /// Whether a one-line body names a variable whose type closures may ask for and none has told.
    fn asks(&self, body: &Expr, parameters: &[(String, Type)]) -> bool {
        if !ASKING.with(|a| a.borrow().is_some()) { return false; }
        let text = format!("{body:?}");
        let mut seen: Vec<&str> = parameters.iter().map(|(n, _)| n.as_str()).collect();
        self.scope_types.iter().rev().any(|local| {
            let name = &local.name;
            if seen.contains(&name.as_str()) { return false; }
            seen.push(name);
            local.ty.is_none() && text.contains(&format!("Name({name:?})"))
        })
    }
    pub(super) fn evident(&self, value: &Expr) -> Option<Type> {
        let known = |name: &str| self.scope_types.iter().rev().find(|local| local.name == name).and_then(|local| local.ty.clone());
        match &value.kind {
            Expression::Name(name) => known(name),
            // A float literal is an F64, whatever it is used with (an integer literal is not
            // evident: it may be any integer type).
            Expression::Float(_) => Some(Type::Named("F64".into(), Vec::new())),
            Expression::Unary("-", inner) if matches!(inner.kind, Expression::Float(_)) => Some(Type::Named("F64".into(), Vec::new())),
            Expression::Unary("move", inner) => match &inner.kind { Expression::Name(name) => known(name), _ => None },
            // The enclosing function or closure may still determine the
            // width of an unannotated integer. Ask where it is bound.
            Expression::Integer(_) if ASKING.with(|a| a.borrow().is_some()) => None,
            Expression::Integer(_) => Some(Type::Named("U64".into(), Vec::new())),
            Expression::Bool(_) | Expression::Unary("!", _) | Expression::Binary("==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||", _, _) => Some(Type::Named("Bool".into(), Vec::new())),
            Expression::Binary("<<" | ">>", left, _) => self.evident(left),
            Expression::Binary(_, left, right) => {
                let shown = |e: &Expr| if matches!(e.kind, Expression::Integer(_)) { None } else { self.evident(e) };
                shown(left).or_else(|| shown(right)).or_else(|| self.evident(left))
            }
            Expression::Unary("-" | "~", inner) => self.evident(inner),
            // A call of a plain function whose result type its signature names (`results`).
            Expression::Call(callee, _) if matches!(callee.kind, Expression::Name(_)) => match &callee.kind {
                Expression::Name(name) if known(name).is_none() && !self.scope_types.iter().any(|local| local.name == *name) => super::library::get(&self.results, name).cloned().flatten()
                    // A non-generic record built by its name (`Box(3, 4)`) is a `Box`.
                    .or_else(|| self.record_fields.contains_key(name).then(|| Type::Named(name.clone(), Vec::new()))),
                _ => None,
            },
            // `x.method(...)` where `x`'s type is a plain named one and the method's result a
            // number or Bool (`results`, as `Owner.method`).
            Expression::Call(callee, _) if matches!(&callee.kind, Expression::Field(receiver, method)
                if matches!(&receiver.kind, Expression::Name(name) if known(name).is_some()) && method != "share") => {
                let Expression::Field(receiver, method) = &callee.kind else { return None };
                let Expression::Name(name) = &receiver.kind else { return None };
                let owner = match known(name)? { Type::Borrow { inner, .. } => *inner, other => other };
                let Type::Named(owner, arguments) = owner else { return None };
                if !arguments.is_empty() { return None; }
                super::library::get(&self.results, &format!("{owner}.{method}")).cloned().flatten()
            }
            Expression::Call(callee, arguments) if arguments.is_empty() => {
                let Expression::Field(receiver, method) = &callee.kind else { return None };
                let Expression::Name(name) = &receiver.kind else { return None };
                if method != "share" { return None; }
                let ty = known(name)?;
                let owner = match ty { Type::Borrow { inner, .. } => *inner, other => other };
                matches!(&owner, Type::Named(n, arguments) if arguments.is_empty() && matches!(n.as_str(), "Allocator" | "Clock" | "Rand")).then_some(owner)
            }
            _ => None,
        }
    }
}

impl Parser {
    /// Whether `ty` is a record declared so far, with no type parameters, whose fields are
    /// numbers, Bools, shared references or such records.
    fn copied_record(&self, ty: &Type, depth: usize) -> bool {
        let Type::Named(name, arguments) = ty else { return false };
        if !arguments.is_empty() || depth > 8 { return false; }
        // One with a `discard` of its own may be an owner (semantic_types.rs, `properties`):
        // taken over where the body uses it by value, as an owner is.
        if super::library::contains(&self.results, &format!("{}{name}", super::expression::DISCARDS)) { return false; }
        self.record_fields.get(name).is_some_and(|fields| !fields.is_empty() && fields.iter().all(|field|
            scalar(field) || matches!(field, Type::Borrow { mutable: false, .. }) || self.copied_record(field, depth + 1)))
    }
}
fn capability(ty: &Type) -> bool {
    match ty {
        Type::Named(name, arguments) => match name.as_str() {
            "Console" | "Dir" | "Clock" | "Rand" | "Env" | "Args" | "Net" | "Listener" | "Exec" | "SecretStore" | "Allocator" => true,
            "File" => matches!(arguments.as_slice(), [Type::Named(right, _)] if right == "Read"),
            _ => false,
        },
        _ => false,
    }
}

/// In `call`'s body, a captured capability is `(*self).name`: it is reached where it is
/// held, never copied out.
fn through_self(e: &mut Expr, names: &[String]) {
    if let Expression::Name(n) = &e.kind && names.contains(n) {
        let span = e.span.clone();
        let this = Expr { kind: Expression::Name("self".into()), span: span.clone() };
        let held = Expr { kind: Expression::Unary("*", Box::new(this)), span: span.clone() };
        e.kind = Expression::Field(Box::new(held), n.clone());
        return;
    }
    match &mut e.kind {
        Expression::Forall { lower, upper, body, .. } => { through_self(lower, names); through_self(upper, names); through_self(body, names); }
        Expression::Array(items) => for item in items { through_self(item, names); },
        Expression::Repeat(inner, _) | Expression::Unary(_, inner) | Expression::Field(inner, _) | Expression::Try(inner) => through_self(inner, names),
        Expression::Binary(_, a, b) | Expression::Index(a, b) => { through_self(a, names); through_self(b, names); }
        Expression::Call(callee, arguments) => { through_self(callee, names); for a in arguments { through_self(a, names); } }
        Expression::Conditional(c, a, b) => { through_self(c, names); through_self(a, names); through_self(b, names); }
        Expression::Record(fields) => for (_, value) in fields { through_self(value, names); },
        Expression::Inject(_, Some(inner)) => through_self(inner, names),
        _ => {}
    }
}

/// `through_self` in each expression of a statement, at any depth.
fn through_self_in(statement: &mut Statement, names: &[String]) {
    let all = |statements: &mut Vec<Statement>| for s in statements { through_self_in(s, names); };
    match statement {
        Statement::Expr(e) | Statement::Assert(e) | Statement::Return(Some(e), _) => through_self(e, names),
        Statement::Bind { value, .. } | Statement::Open { value, .. } | Statement::OpenFields { value, .. } => through_self(value, names),
        Statement::Assign { target, value, .. } => { through_self(target, names); through_self(value, names); }
        Statement::Guard { value, failure, .. } => { through_self(value, names); all(&mut failure.body); }
        Statement::If { condition, yes, no } => { through_self(condition, names); all(yes); all(no); }
        Statement::While { condition, body, .. } => { through_self(condition, names); all(body); }
        Statement::For { start, end, body, .. } => { through_self(start, names); if let Some(end) = end { through_self(end, names); } all(body); }
        Statement::Match { value, arms } => { through_self(value, names); for arm in arms { all(&mut arm.body); } }
        Statement::Using { value, body, .. } => { through_self(value, names); all(body); }
        Statement::Block(body) => all(body),
        Statement::Choose { inner, .. } => through_self_in(inner, names),
        Statement::Yield { value, .. } => through_self(value, names),
        _ => {}
    }
}

/// Whether a closure's block returns a value anywhere (a `return` inside a nested closure is that
/// closure's, but closures are already lifted out of the block by now).
fn returns_value(statements: &[Statement]) -> bool {
    // A block ending in a value other than a call's (`n + 1`) means to give it back.
    let ends_in_value = matches!(statements.last(), Some(Statement::Expr(e)) if !matches!(e.kind, Expression::Call(..) | Expression::Unit));
    ends_in_value || format!("{statements:?}").contains("Return(Some(")
}
