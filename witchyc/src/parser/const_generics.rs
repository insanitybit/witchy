//! Const parameters (`fn sum<const N: U64>`, `type Grid<const W: U64, const H: U64>`).
//! Use typed witnesses for value-only functions. Where layouts still
//! depend on expansion, write one declaration per list of arguments.
//! Both paths validate the same scalar kinds and size constraints.
pub(crate) mod sizes;
mod scalar;

use super::{Diagnostic, Kind, Token};
use crate::ast::Expression;
use std::collections::BTreeMap;

/// Between a declaration's name and the numbers of one of its uses, in that use's own name.
pub(crate) const MARK: &str = "__witchy_n";

/// Compiler-only witness names. No source type can spell one.
pub(crate) fn length_slot(name: &str) -> crate::ast::Type {
    use crate::ast::Type;
    Type::Named(format!("Witchy#Linear#0#{}#0#1", u64::MAX), vec![Type::Named(name.into(), vec![])])
}

pub(crate) fn scalar_bound(bounds: &[String]) -> Option<&'static str> {
    bounds.iter().find_map(|b| match b.as_str() {
        "Witchy#ConstU64" => Some("U64"),
        "Witchy#ConstBool" => Some("Bool"),
        _ => None,
    })
}

fn refuse(at: &Token, message: impl Into<std::borrow::Cow<'static, str>>) -> Diagnostic { Diagnostic::new("W0100", at.span.clone(), message) }
fn word<'a>(token: Option<&'a Token>) -> Option<&'a str> { match token.map(|t| &t.kind) { Some(Kind::Name(name)) => Some(name), _ => None } }
fn symbol(token: Option<&Token>, wanted: &str) -> bool { matches!(token.map(|t| &t.kind), Some(Kind::Symbol(s)) if *s == wanted) }
/// `const` where a parameter list declares one: after `<` or `,`, before `N:`.
fn declares(tokens: &[Token], at: usize) -> bool {
    word(tokens.get(at)) == Some("const") && at > 0 && (symbol(tokens.get(at - 1), "<") || symbol(tokens.get(at - 1), ","))
        && word(tokens.get(at + 1)).is_some() && symbol(tokens.get(at + 2), ":")
}
/// The index of the `>` that closes the list opened at `open`, and where its top-level commas are.
fn list(tokens: &[Token], open: usize) -> Option<(usize, Vec<usize>)> {
    let (mut angle, mut other, mut commas) = (0usize, 0usize, Vec::new());
    for (at, token) in tokens.iter().enumerate().skip(open) {
        match &token.kind {
            Kind::Symbol("<") => angle += 1,
            Kind::Symbol(">") => { angle -= 1; if angle == 0 { return (other == 0).then_some((at, commas)); } }
            Kind::Symbol("(" | "[") => other += 1,
            Kind::Symbol(")" | "]") => { if other == 0 { return None; } other -= 1; }
            Kind::Symbol(",") if angle == 1 && other == 0 => commas.push(at),
            Kind::Newline | Kind::Indent | Kind::Dedent | Kind::End => return None,
            _ => {}
        }
    }
    None
}
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Value { U64(u64), Bool(bool) }

impl Value {
    fn kind(self) -> &'static str {
        match self { Self::U64(_) => "U64", Self::Bool(_) => "Bool" }
    }
    fn token(self) -> Kind {
        match self { Self::U64(n) => Kind::Integer(n), Self::Bool(b) => Kind::Name(b.to_string()) }
    }
    fn key(&self) -> String {
        match self { Self::U64(n) => n.to_string(), Self::Bool(true) => "T".into(), Self::Bool(false) => "F".into() }
    }
}

enum DefaultArg { Literal(Value), Earlier(usize) }

struct Parameter {
    name: String,
    kind: String,
    default: Option<DefaultArg>,
}

/// The name of one use: `Grid` with 3 and 2 is `Grid__witchy_n3_2`, before the `@file` of a
/// name private to its file.
fn named(base: &str, values: &[Value]) -> String {
    let (head, file) = match base.find('@') { Some(at) => base.split_at(at), None => (base, "") };
    format!("{head}{MARK}{}{file}", values.iter().map(Value::key).collect::<Vec<_>>().join("_"))
}

struct Pattern {
    /// Its tokens, without its const parameters.
    tokens: Vec<Token>,
    consts: Vec<Parameter>,
    domains: sizes::Domains,
    sizes: Vec<sizes::Edit>,
    /// Where its name is among `tokens`; an impl has none.
    name: Option<usize>,
    /// An impl's: the declaration whose uses it is written out with, and for each of that
    /// one's const arguments the impl's parameter there, or the number it is for.
    of: Option<(String, Vec<Result<String, Value>>)>,
}

struct Expansion<'a> {
    constants: &'a BTreeMap<String, Expression>,
    named: BTreeMap<String, Pattern>,
    impls: Vec<Pattern>,
    made: std::collections::BTreeSet<(String, Vec<Value>)>,
    scalar: std::collections::BTreeSet<String>,
    methods: std::collections::BTreeSet<String>,
    kinds: [bool; 2],
    anchor: Option<Token>,
    /// The functions declared without const parameters.
    plain: std::collections::BTreeSet<String>,
    waiting: Vec<(String, Vec<Value>)>,
}

impl Expansion<'_> {
    fn value(&self, tokens: &[Token]) -> Option<Value> {
        match tokens {
            [Token { kind: Kind::Integer(n), .. }] => Some(Value::U64(*n)),
            [Token { kind: Kind::Name(name), .. }] => match name.as_str() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => match self.constants.get(name) {
                    Some(Expression::Integer(n)) => Some(Value::U64(*n)),
                    Some(Expression::Bool(b)) => Some(Value::Bool(*b)),
                    _ => None,
                },
            },
            _ => None,
        }
    }
    fn parameters(&self, declaration: &[Token], open: usize, no_defaults: bool) -> Result<(Vec<Token>, Vec<Parameter>), Diagnostic> {
        let (close, commas) = list(declaration, open).expect("found above");
        if let Some(stray) = (close..declaration.len()).find(|i| declares(declaration, *i)) {
            return Err(refuse(&declaration[stray], "a const parameter belongs to a named declaration or method"));
        }
        let mut edges = vec![open];
        edges.extend(commas);
        edges.push(close);
        let mut consts: Vec<Parameter> = Vec::new();
        let mut first = None;
        for (index, pair) in edges.windows(2).enumerate() {
            let parameter = &declaration[pair[0] + 1..pair[1]];
            if parameter.is_empty() { return Err(refuse(&declaration[pair[0]], "expected a parameter after this separator")); }
            if word(parameter.first()) != Some("const") {
                if first.is_some() { return Err(refuse(&parameter[0], "const parameters are written after the type parameters: `<T, const N: U64>`")); }
                continue;
            }
            let Some(name) = word(parameter.get(1)).filter(|_| symbol(parameter.get(2), ":")) else {
                return Err(refuse(&parameter[0], "a const parameter needs a name and kind"));
            };
            let Some(kind @ ("U64" | "Bool")) = word(parameter.get(3)) else {
                return Err(refuse(&parameter[0], "a const parameter needs U64 or Bool"));
            };
            if consts.iter().any(|c| c.name == name) {
                return Err(refuse(&parameter[1], format!("the const parameter `{name}` is declared twice")));
            }
            let default = if parameter.len() == 4 {
                if consts.last().is_some_and(|p| p.default.is_some()) {
                    return Err(refuse(&parameter[0], "a required const parameter cannot follow a default"));
                }
                None
            } else {
                if !symbol(parameter.get(4), "=") || no_defaults {
                    return Err(refuse(&parameter[0], "a const parameter on an impl or method cannot have a default"));
                }
                let expr = &parameter[5..];
                let (default, given) = if let Some(value) = self.value(expr) {
                    (DefaultArg::Literal(value), value.kind())
                } else if expr.len() == 1 && let Some(slot) = consts.iter().position(|c| word(expr.first()) == Some(&c.name)) {
                    (DefaultArg::Earlier(slot), consts[slot].kind.as_str())
                } else {
                    return Err(refuse(&parameter[0], "a const default needs a scalar constant or an earlier const parameter"));
                };
                if given != kind { return Err(refuse(&parameter[0], format!("const default for `{name}` expects `{kind}`, got `{given}`"))); }
                Some(default)
            };
            consts.push(Parameter { name: name.to_owned(), kind: kind.to_owned(), default });
            first.get_or_insert(index);
        }
        let first = first.expect("a const parameter was found");
        // Without them: the type parameters before, or no list at all.
        let cut = if first == 0 { open..close + 1 } else { edges[first]..close };
        let mut body: Vec<Token> = declaration[..cut.start].to_vec();
        body.extend_from_slice(&declaration[cut.end..]);
        Ok((body, consts))
    }

    /// `tokens` with each use of a pattern (`Grid<3, 2>`, `sum<4>(...)`) as the name of what
    /// is written out for it.
    fn uses(&mut self, tokens: Vec<Token>) -> Result<Vec<Token>, Diagnostic> {
        if !tokens.iter().any(|t| matches!(&t.kind, Kind::Name(name) if self.named.contains_key(name))) { return Ok(tokens); }
        let mut out = Vec::with_capacity(tokens.len());
        let results = sizes::infer::Results::default();
        let mut at = 0;
        while at < tokens.len() {
            let token = &tokens[at];
            let Some(pattern) = word(Some(token)).and_then(|name| self.named.get(name)) else { out.push(token.clone()); at += 1; continue };
            let Kind::Name(name) = &token.kind else { unreachable!() };
            let count = pattern.consts.len();
            if at > 0 && (matches!(word(tokens.get(at - 1)), Some("fn" | "type" | "trait")) ||
                (symbol(tokens.get(at - 1), ".") && self.methods.contains(name))) {
                out.push(token.clone()); at += 1; continue;
            }
            let typed = name.starts_with(|c: char| c.is_ascii_uppercase());
            // A pattern opens the value at its checked type. Spelling
            // the record name here does not form a new application.
            if typed && at > 0 && self.scalar.contains(name) && symbol(tokens.get(at + 1), "(")
                && matches!(word(tokens.get(at - 1)), Some("let" | "var")) {
                out.push(token.clone()); at += 1; continue;
            }
            // Built-in permission names occur in a separate namespace.
            if matches!(name.as_str(), "Read" | "Write") && at >= 2 && symbol(tokens.get(at - 1), "<")
                && matches!(word(tokens.get(at - 2)), Some("Console" | "File" | "Dir" | "Secret")) {
                out.push(token.clone()); at += 1; continue;
            }
            // An anonymous variant can share a spelling with a type.
            // Its name never takes the type's arguments.
            if typed && at > 0 && (symbol(tokens.get(at-1), "|") ||
                (at >= 2 && symbol(tokens.get(at-1), "[") && symbol(tokens.get(at-2), "."))) {
                out.push(token.clone()); at += 1; continue;
            }
            let wanted = || format!("`{}` has const parameters, and a use gives each a whole number, a constant or a const parameter of its own: `{}<{}>`", name.split('@').next().unwrap_or(name), name.split('@').next().unwrap_or(name), vec!["4"; count].join(", "));
            let found = if symbol(tokens.get(at + 1), "<") { list(&tokens, at + 1) } else { None };
            let mut edges = Vec::new();
            let close = if let Some((close, commas)) = found {
                // A local may share a free function's name. In particular
                // the two comparisons in `x < lo || x > hi` are no call.
                if !typed && !symbol(tokens.get(close + 1), "(") {
                    out.push(token.clone()); at += 1; continue;
                }
                edges.push(at + 1);
                edges.extend(commas);
                edges.push(close);
                close
            } else {
                let called = symbol(tokens.get(at + 1), "(") && !self.plain.contains(name)
                    && !(at > 0 && word(tokens.get(at - 1)) == Some("fn"));
                if !(typed || called) || (at > 0 && symbol(tokens.get(at - 1), ".")) {
                    out.push(token.clone()); at += 1; continue;
                }
                at
            };
            let args: Vec<_> = edges.windows(2).map(|pair| &tokens[pair[0] + 1..pair[1]]).collect();
            let scalar = |arg: &[Token]| -> Result<Option<Value>, Diagnostic> {
                if arg.len() > 1 && arg.iter().all(|t| matches!(t.kind, Kind::Name(_) | Kind::Integer(_) | Kind::Symbol("(" | ")" | "+" | "-" | "*")))
                    && arg.iter().any(|t| matches!(t.kind, Kind::Symbol("+" | "-" | "*"))) {
                    return sizes::closed(arg, self.constants).map(|n| Some(Value::U64(n)));
                }
                Ok(self.value(arg))
            };
            let mut first = 0;
            while first < args.len() && !scalar::open(args[first]) && scalar(args[first])?.is_none() { first += 1; }
            if args[first..].iter().any(|a| scalar::open(a)) {
                if !self.scalar.contains(name) { return Err(refuse(token, "a size-dependent layout needs closed const arguments")); }
                let tail = self.forwarded(pattern, token, &args[first..])?;
                out.extend_from_slice(&tokens[at..at+2]);
                if first > 0 {
                    out.extend(self.uses(tokens[at+2..edges[first]].to_vec())?);
                    out.push(tokens[edges[first]].clone());
                }
                out.extend(tail);
                out.push(tokens[close].clone());
                at = close + 1;
                continue;
            }
            let inferred = if edges.is_empty() && !typed && pattern.consts.iter().any(|p| p.default.is_none()) {
                sizes::infer::arguments(&results, pattern, &tokens, at, self.constants)?
            } else { None };
            if edges.is_empty() && !typed && inferred.is_none() && self.scalar.contains(name)
                && pattern.consts.iter().any(|p| p.default.is_none())
                && pattern.tokens.iter().any(|t| symbol(Some(t), ";")
                    || word(Some(t)).is_some_and(|n| n != name && self.scalar.contains(n) && n.starts_with(|c: char| c.is_ascii_uppercase()))) {
                // Only typed operands can reveal an open caller's lengths.
                // Leave the arguments absent for ordinary call inference.
                out.push(token.clone()); at += 1; continue;
            }
            let mut values = Vec::with_capacity(count);
            if args.len() - first > count { return Err(refuse(token, wanted())); }
            for (index, param) in pattern.consts.iter().enumerate() {
                let value = if let Some(solved) = &inferred {
                    solved[index]
                } else if let Some(arg) = args.get(first + index) {
                    scalar(arg)?.ok_or_else(|| refuse(token, wanted()))?
                } else {
                    match param.default {
                        Some(DefaultArg::Earlier(slot)) => values[slot],
                        Some(DefaultArg::Literal(v)) => v,
                        None => return Err(refuse(token, wanted())),
                    }
                };
                if value.kind() != param.kind {
                    return Err(refuse(token, format!("const parameter `{}` expects `{}`, got `{}`", param.name, param.kind, value.kind())));
                }
                if let Value::U64(n) = value && !pattern.domains.ranges[index].contains(n) {
                    return Err(refuse(token, format!("const argument `{n}` does not meet the size bounds on `{}`", param.name)));
                }
                values.push(value);
            }
            if !pattern.domains.admits(&values) {
                return Err(refuse(token, format!("const arguments do not meet the size bounds on `{name}`")));
            }
            if self.scalar.contains(name) {
                let types = if first == 0 { Vec::new() } else { self.uses(tokens[at + 2..edges[first]].to_vec())? };
                scalar::call(&mut out, token, &tokens[close], types, &values);
                at = close + 1;
                continue;
            }
            let instance = named(name, &values);
            out.push(Token { kind: Kind::Name(instance.clone()), span: token.span.start..tokens[close].span.end });
            // The type arguments written before the numbers stay, as a list of their own.
            if first > 0 {
                let last = edges[first];
                out.push(tokens[at + 1].clone());
                out.extend(self.uses(tokens[at + 2..last].to_vec())?);
                out.push(tokens[close].clone());
            }
            if self.made.insert((name.clone(), values.clone())) { self.waiting.push((name.clone(), values)); }
            at = close + 1;
        }
        Ok(out)
    }
    /// What a pattern is with these numbers for its const parameters.
    fn written(&self, pattern: &Pattern, values: &BTreeMap<&str, Value>, name: Option<String>) -> Result<Vec<Token>, Diagnostic> {
        let mut tokens = pattern.tokens.clone();
        for at in 0..tokens.len() {
            let Kind::Name(word) = &tokens[at].kind else { continue };
            let Some(value) = values.get(word.as_str()) else { continue };
            if at > 0 && symbol(tokens.get(at - 1), ".") { continue; }
            tokens[at].kind = value.token();
        }
        if let (Some(at), Some(name)) = (pattern.name, name) { tokens[at].kind = Kind::Name(name); }
        if !pattern.sizes.is_empty() || pattern.name.is_none() {
            let given = pattern.consts.iter().map(|p| values[p.name.as_str()]).collect::<Vec<_>>();
            for (&d, value) in pattern.domains.ranges.iter().zip(&given) {
                if let Value::U64(n) = value && !d.contains(*n) { return Err(refuse(&tokens[0], "impl size bound is not met")); }
            }
            if !pattern.domains.admits(&given) { return Err(refuse(&tokens[0], "impl size bound is not met")); }
            sizes::apply(&mut tokens, &pattern.sizes, &given)?;
        }
        Ok(tokens)
    }
    fn expand(&mut self, out: &mut Vec<Token>) -> Result<(), Diagnostic> {
        let mut rounds = 0usize;
        while let Some((name, values)) = self.waiting.pop() {
            rounds += 1;
            if rounds > 4096 { return Err(Diagnostic::new("W0100", 0..0, "a program writes a declaration with const parameters out at most 4096 times")); }
            let pattern = &self.named[&name];
            let bound: BTreeMap<&str, Value> = pattern.consts.iter().map(|c| c.name.as_str()).zip(values.iter().copied()).collect();
            let mut written = vec![self.written(pattern, &bound, Some(named(&name, &values)))?];
            for pattern in &self.impls {
                let Some((of, places)) = &pattern.of else { continue };
                if *of != name { continue; }
                let mut bound: BTreeMap<&str, Value> = BTreeMap::new();
                let fits = places.iter().zip(&values).all(|(place, value)| match place {
                    Ok(parameter) => *bound.entry(parameter.as_str()).or_insert(*value) == *value,
                    Err(number) => number == value,
                });
                if fits { written.push(self.written(pattern, &bound, None)?); }
            }
            for tokens in written { let tokens = self.uses(tokens)?; out.extend(tokens); }
        }
        Ok(())
    }
}

// One declaration or method. Include the block under its header.
fn declaration_end(tokens: &[Token], at: usize) -> usize {
    let mut end = at;
    while end < tokens.len() && !matches!(tokens[end].kind, Kind::Newline | Kind::End) { end += 1; }
    if matches!(tokens.get(end).map(|t|&t.kind), Some(Kind::Newline)) {
        end += 1;
        if matches!(tokens.get(end).map(|t| &t.kind), Some(Kind::Indent)) {
            let mut depth = 0usize;
            while end < tokens.len() {
                match tokens[end].kind { Kind::Indent => depth += 1, Kind::Dedent => depth -= 1, Kind::End => break, _ => {} }
                end += 1;
                if depth == 0 { break; }
            }
        }
    }
    end
}

/// The program's tokens with each declaration that has const parameters written out for the
/// numbers it is used with, after the rest. Return even unused pattern names so
/// a cached library can check whether the expansion could have changed its tokens.
pub(super) fn expand(tokens: Vec<Token>, constants: &BTreeMap<String, Expression>) -> Result<(Vec<Token>, Vec<String>), Diagnostic> {
    if !(0..tokens.len()).any(|at| declares(&tokens, at)) { return Ok((tokens, Vec::new())); }
    let mut expansion = Expansion { constants, anchor: None, kinds: [false; 2], methods: Default::default(), scalar: Default::default(), named: BTreeMap::new(), impls: Vec::new(), made: Default::default(), plain: Default::default(), waiting: Vec::new() };
    let mut kept: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut end_token = None;
    let mut at = 0;
    while at < tokens.len() {
        if matches!(tokens[at].kind, Kind::End) { end_token = Some(tokens[at].clone()); break; }
        let end = declaration_end(&tokens, at);
        let declaration = &tokens[at..end];
        at = end;
        let mut head = 0;
        while head < 4 && word(declaration.get(head)).is_some_and(|w| !matches!(w, "fn" | "type" | "trait" | "impl")) { head += 1; }
        let keyword = word(declaration.get(head)).filter(|w| matches!(*w, "fn" | "type" | "trait" | "impl"));
        let open = match keyword { Some("impl") => head + 1, Some(_) => head + 2, None => 0 };
        let listed = keyword.is_some() && symbol(declaration.get(open), "<") && (open + 1..declaration.len()).take_while(|i| !matches!(declaration[*i].kind, Kind::Newline)).any(|i| declares(declaration, i))
            && list(declaration, open).is_some_and(|(close, _)| (open + 1..close).any(|i| declares(declaration, i)));
        let rewritten;
        let declaration = if matches!(keyword, Some("trait" | "impl")) && let Some(methods) = expansion.methods(declaration)? {
            rewritten = methods;
            &rewritten[..]
        } else { declaration };
        let elsewhere = |from: usize| (from..declaration.len()).find(|i| declares(declaration, *i));
        if !listed {
            // Only a free function competes for an unqualified call.
            // A method with the same name is selected through its receiver.
            if keyword == Some("fn") && let Some(name) = word(declaration.get(head + 1)) {
                expansion.plain.insert(name.to_owned());
            }
            // An associated equation is scoped to its trait. Its length
            // binder survives parsing and never enters the top-level map.
            if let Some(stray) = elsewhere(0) && !(matches!(keyword, Some("trait" | "impl"))
                && declaration[..stray].iter().rev().take_while(|t| !matches!(t.kind, Kind::Newline))
                    .any(|t| word(Some(t)) == Some("type"))) {
                return Err(refuse(&declaration[stray], "a const parameter belongs to a named declaration or method"));
            }
            kept.extend_from_slice(declaration);
            continue;
        }
        let (body, consts) = expansion.parameters(declaration, open, keyword == Some("impl"))?;
        if keyword == Some("impl") {
            expansion.impls.push(Pattern { tokens: body, consts, domains: Default::default(), sizes: vec![], name: None, of: None });
            continue;
        }
        let Some(name) = word(declaration.get(head + 1)) else { return Err(refuse(&declaration[head], "a declaration with const parameters has a name")); };
        if expansion.named.insert(name.to_string(), Pattern { tokens: body, consts, domains: Default::default(), sizes: vec![], name: Some(head + 1), of: None }).is_some() {
            return Err(refuse(&declaration[head + 1], format!("two declarations with const parameters are named `{}`: a use names one by its name alone", name.split('@').next().unwrap_or(name))));
        }
    }
    let patterns = expansion.named.keys().cloned().collect();
    for pattern in expansion.named.values_mut().chain(&mut expansion.impls) {
        pattern.domains = sizes::domains(&mut pattern.tokens, &pattern.consts, constants)?;
        pattern.sizes = sizes::check(&pattern.tokens, &pattern.consts, &pattern.domains, constants, &patterns)?;
    }
    // An impl is written out with the type or the trait whose const arguments are its parameters.
    for index in 0..expansion.impls.len() {
        let pattern = &expansion.impls[index];
        let header = pattern.tokens.iter().position(|t| matches!(t.kind, Kind::Newline)).unwrap_or(pattern.tokens.len());
        let mut references: Vec<(String, Vec<Result<String, Value>>)> = Vec::new();
        for at in 0..header {
            let Some(other) = word(pattern.tokens.get(at)).and_then(|name| expansion.named.get_key_value(name)) else { continue };
            if !symbol(pattern.tokens.get(at + 1), "<") { continue; }
            let Some((close, commas)) = list(&pattern.tokens[..header], at + 1) else { continue };
            let mut edges = vec![at + 1];
            edges.extend(commas);
            edges.push(close);
            let arguments: Vec<&[Token]> = edges.windows(2).map(|pair| &pattern.tokens[pair[0] + 1..pair[1]]).collect();
            let count = other.1.consts.len();
            if arguments.len() < count { continue; }
            let places: Option<Vec<Result<String, Value>>> = arguments[arguments.len() - count..].iter().map(|argument| match argument {
                [Token { kind: Kind::Name(name), .. }] if pattern.consts.iter().any(|p| p.name == *name) => Some(Ok(name.clone())),
                other => expansion.value(other).map(Err),
            }).collect();
            if let Some(places) = places {
                for (place, param) in places.iter().zip(&other.1.consts) {
                    let given = match place {
                        Ok(s) => pattern.consts.iter().find(|p| p.name == *s).unwrap().kind.as_str(),
                        Err(v) => v.kind(),
                    };
                    if given != param.kind { return Err(refuse(&pattern.tokens[at], "impl const parameter kind differs from its argument")); }
                }
                references.push((other.0.clone(), places));
            }
        }
        // The type an impl is for comes last in its header; the trait before it.
        let binds = |places: &[Result<String, Value>]| pattern.consts.iter().all(|c| places.iter().any(|p| p.as_ref().ok() == Some(&c.name)));
        let jointly = pattern.consts.iter().all(|c| references.iter().any(|(_, places)|
            places.iter().any(|p| p.as_ref().ok() == Some(&c.name))));
        let Some(of) = references.iter().rev().find(|(_, places)| binds(places))
            .or_else(|| if jointly { references.last() } else { None }).cloned() else {
            let at = pattern.tokens.first().expect("an impl has tokens");
            return Err(refuse(at, format!("an impl's const parameter is a const argument of its type or of its trait, which says the numbers the impl is for: `impl<const N: U64> Trait for Type<N>`; `{}` is not one", pattern.consts.iter().find(|c| !references.iter().any(|(_, places)| places.iter().any(|p| p.as_ref().ok() == Some(&c.name)))).unwrap_or(&pattern.consts[0]).name)));
        };
        expansion.impls[index].of = Some(of);
    }
    expansion.shared_functions();
    for name in &expansion.scalar { scalar::body(&mut kept, &expansion.named[name], constants); }
    for p in &expansion.impls {
        let (owner, slots) = p.of.as_ref().expect("checked impl header");
        if expansion.scalar.contains(owner) {
            scalar::body(&mut kept, p, constants);
        } else if p.consts.iter().any(|c| !slots.iter().any(|s| s.as_ref().ok() == Some(&c.name))) {
            return Err(refuse(&p.tokens[0], "this layout-dependent impl cannot bind its sizes from separate receiver and trait arguments"));
        }
    }
    let mut out = expansion.uses(kept)?;
    expansion.expand(&mut out)?;
    if let Some(at) = expansion.anchor.take() {
        if !expansion.methods.is_empty() { expansion.method_arguments(&mut out)?; }
        scalar::unmark(&mut out, &expansion.scalar)?;
        scalar::declarations(&mut out, &at, expansion.kinds);
    }
    out.extend(end_token);
    Ok((out, expansion.named.into_keys().collect()))
}
