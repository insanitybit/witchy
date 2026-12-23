//! Const parameters (`fn sum<const N: U64>`, `type Grid<const W: U64, const H: U64>`).
//! Keep one declaration across uses with different inputs. Normalize
//! value arguments and size expressions before ordinary name binding.
pub(crate) mod sizes;
mod scalar;

use super::{Diagnostic, Kind, Token};
use crate::ast::Expression;
use std::collections::BTreeMap;

/// Witness for one open length. No source type can spell this name.
pub(crate) fn length_slot(name: &str) -> crate::ast::Type {
    use crate::ast::Type;
    length_of(Type::Named(name.into(), vec![]))
}

pub(super) fn length_of(slot: crate::ast::Type) -> crate::ast::Type {
    crate::ast::Type::Named(format!("Witchy#Linear#0#{}#0#1", u64::MAX), vec![slot])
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
pub(super) fn list(tokens: &[Token], open: usize) -> Option<(usize, Vec<usize>)> {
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

struct Pattern {
    /// Its tokens, without its const parameters.
    tokens: Vec<Token>,
    consts: Vec<Parameter>,
    domains: sizes::Domains,
    sizes: Vec<sizes::Edit>,
    /// The signature mentions a scalar and the call needs inference.
    infer: bool,
    /// Number of type inputs before the const suffix, when a
    /// positional default can omit both kinds in one application.
    mixed: Option<usize>,
    /// Where its name is among `tokens`; an impl has none.
    name: Option<usize>,
}

// The scalar parameters have already been removed. Only an equals
// sign on the final type parameter starts a mixed default suffix.
// In particular, an equation in a bound is not a parameter default.
fn mixed_prefix(ts: &[Token], open: usize) -> Option<usize> {
    if !symbol(ts.get(open), "<") { return None; }
    let (close, commas) = list(ts, open)?;
    let last = commas.last().copied().unwrap_or(open) + 1;
    let mut depth = 0;
    for t in &ts[last..close] {
        match t.kind {
            Kind::Symbol("<" | "(" | "[") => depth += 1,
            Kind::Symbol(">" | ")" | "]") => depth -= 1,
            Kind::Symbol("=") if depth == 0 => {
                let regions = std::iter::once(open).chain(commas.iter().copied())
                    .take_while(|i| matches!(ts[i+1].kind, Kind::Lifetime(_))).count();
                return Some(commas.len() + 1 - regions);
            }
            _ => {}
        }
    }
    None
}

struct Expansion<'a> {
    constants: &'a BTreeMap<String, Expression>,
    named: BTreeMap<String, Pattern>,
    impls: Vec<Pattern>,
    methods: std::collections::BTreeSet<String>,
    kinds: [bool; 2],
    anchor: Option<Token>,
    /// The functions declared without const parameters.
    plain: std::collections::BTreeSet<String>,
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
                // A same-named module constant cannot displace a
                // formal or turn a forward reference into a literal.
                let variable = match expr { [t] => word(Some(t)), _ => None };
                let (default, given) = if let Some(n) = variable
                    && let Some(slot) = consts.iter().position(|c| c.name == n) {
                    (DefaultArg::Earlier(slot), consts[slot].kind.as_str())
                } else if let Some(n) = variable && !matches!(n, "true" | "false")
                    && edges[index..].windows(2).any(|p| word(declaration.get(p[0] + 2)) == Some(n)) {
                    return Err(refuse(&parameter[0], "a const default may name only an earlier const parameter"));
                } else if let Some(value) = self.value(expr) {
                    (DefaultArg::Literal(value), value.kind())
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

    /// Turn the scalar arguments of a use into typed arguments. A
    /// declaration and each of its callers keep the same name.
    fn uses(&self, tokens: Vec<Token>) -> Result<Vec<Token>, Diagnostic> {
        if !tokens.iter().any(|t| matches!(&t.kind, Kind::Name(name) if self.named.contains_key(name))) { return Ok(tokens); }
        let mut out = Vec::with_capacity(tokens.len());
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
            // In a bound or a view, the key of an associated equation
            // may have the same spelling as a generic type. Only the
            // expression after the equals sign is a use.
            if typed
                && at > 0
                && symbol(tokens.get(at + 1), "=")
                && (symbol(tokens.get(at - 1), "<") || symbol(tokens.get(at - 1), ","))
            {
                out.push(token.clone());
                at += 1;
                continue;
            }
            // A pattern opens the value at its checked type. Spelling
            // the record name here does not form a new application.
            if typed && at > 0 && symbol(tokens.get(at + 1), "(")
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
            // Named associated equations follow all positional inputs.
            // Normalize nested uses in their values without counting
            // the equation as a positional constant.
            let mut equations = Vec::new();
            let end = if typed { args.iter().position(|a| symbol(a.get(1), "=")) } else { None };
            let args = &args[..end.unwrap_or(args.len())];
            let scalar = |arg: &[Token]| -> Result<Option<Value>, Diagnostic> {
                if arg.len() > 1 && arg.iter().all(|t| matches!(t.kind, Kind::Name(_) | Kind::Integer(_) | Kind::Symbol("(" | ")" | "+" | "-" | "*")))
                    && arg.iter().any(|t| matches!(t.kind, Kind::Symbol("+" | "-" | "*"))) {
                    return sizes::closed(arg, self.constants).map(|n| Some(Value::U64(n)));
                }
                Ok(self.value(arg))
            };
            let mut first = 0;
            while first < args.len() && !scalar::open(args[first]) && scalar(args[first])?.is_none() { first += 1; }
            // Filling the scalar tail in front of an omitted type
            // would bind its first value to a type slot. Leave that
            // entire suffix to the scoped default resolver instead.
            let short = pattern.mixed.is_some_and(|types| {
                args[..first].iter().filter(|a| !matches!(a.first().map(|t| &t.kind), Some(Kind::Lifetime(_)))).count() < types
            });
            if short && first < args.len() {
                return Err(refuse(token, "supply all type arguments before an explicit const argument"));
            }
            if !short && let Some(i) = end {
                equations = self.uses(tokens[edges[i]..close].to_vec())?;
                equations[0].kind = Kind::Symbol(",");
            }
            if args[first..].iter().any(|a| scalar::open(a)) {
                let tail = self.forwarded(pattern, token, &args[first..])?;
                out.extend_from_slice(&tokens[at..at+2]);
                if first > 0 {
                    out.extend(self.uses(tokens[at+2..edges[first]].to_vec())?);
                    out.push(tokens[edges[first]].clone());
                }
                out.extend(tail);
                out.extend(equations);
                out.push(tokens[close].clone());
                at = close + 1;
                continue;
            }
            if edges.is_empty() && !typed && pattern.infer {
                // A syntactic length can omit an inner dimension, a
                // later result constraint or another operand's shape.
                // Solve the complete system in the caller's scope.
                out.push(token.clone()); at += 1; continue;
            }
            let mut values = Vec::with_capacity(count);
            if args.len() - first > count { return Err(refuse(token, wanted())); }
            for (index, param) in pattern.consts.iter().enumerate() {
                let value = if let Some(arg) = args.get(first + index) {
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
            if short {
                // The default scalar values met the same size bounds
                // as an explicit list. Visit nested arguments normally.
                out.push(token.clone());
                at += 1;
                continue;
            }
            let types = if first == 0 { Vec::new() } else { self.uses(tokens[at + 2..edges[first]].to_vec())? };
            scalar::call(&mut out, token, &tokens[close], types, &values, equations);
            at = close + 1;
        }
        Ok(out)
    }

    // The receiver and the trait together must determine all scalar
    // inputs. A premise cannot supply a missing header argument.
    fn check_header(&self, pattern: &Pattern) -> Result<(), Diagnostic> {
        let end = pattern.tokens.iter().position(|t|
            t.kind == Kind::Newline || word(Some(t)) == Some("where")).unwrap_or(pattern.tokens.len());
        let ts = &pattern.tokens[..end];
        let mut bound = vec![false; pattern.consts.len()];
        for at in 0..end {
            let Some(head) = word(ts.get(at)).and_then(|name| self.named.get(name)) else { continue };
            if !symbol(ts.get(at + 1), "<") { continue; }
            let Some((close, commas)) = list(ts, at + 1) else { continue; };
            let mut edges = vec![at + 1];
            edges.extend(commas);
            edges.push(close);
            let Some(first) = (edges.len() - 1).checked_sub(head.consts.len()) else { continue; };
            for (pair, param) in edges[first..].windows(2).zip(&head.consts) {
                let argument = &ts[pair[0] + 1..pair[1]];
                let kind = if let [Token { kind: Kind::Name(name), .. }] = argument
                    && let Some(slot) = pattern.consts.iter().position(|p| p.name == *name) {
                    bound[slot] = true;
                    pattern.consts[slot].kind.as_str()
                } else if let Some(value) = self.value(argument) {
                    value.kind()
                } else { continue; };
                if kind != param.kind { return Err(refuse(&ts[at], "impl const parameter kind differs from its argument")); }
            }
        }
        if let Some(i) = bound.iter().position(|b| !b) {
            return Err(refuse(&pattern.tokens[0], format!(
                "an impl's const parameter is a const argument of its type or of its trait. The header leaves `{}` undetermined",
                pattern.consts[i].name)));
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

/// Report every name that can change the interpretation of a use
/// in cached source. Even a family with no such names can introduce
/// the program's single copy of the scalar kind declarations.
pub(super) fn expand(tokens: Vec<Token>, constants: &BTreeMap<String, Expression>) -> Result<(Vec<Token>, Option<Vec<String>>), Diagnostic> {
    if !(0..tokens.len()).any(|at| declares(&tokens, at)) { return Ok((tokens, None)); }
    let mut expansion = Expansion {
        constants, anchor: None, kinds: [false; 2], methods: Default::default(),
        named: BTreeMap::new(), impls: Vec::new(), plain: Default::default(),
    };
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
            expansion.impls.push(Pattern { tokens: body, consts, domains: Default::default(), sizes: vec![], infer: false, mixed: None, name: None });
            continue;
        }
        let Some(name) = word(declaration.get(head + 1)) else { return Err(refuse(&declaration[head], "a declaration with const parameters has a name")); };
        let mixed = if matches!(keyword, Some("type" | "trait")) && consts[0].default.is_some() {
            mixed_prefix(&body, open)
        } else { None };
        if expansion.named.insert(name.to_string(), Pattern { tokens: body, consts, domains: Default::default(), sizes: vec![], infer: false, mixed, name: Some(head + 1) }).is_some() {
            return Err(refuse(&declaration[head + 1], format!("two declarations with const parameters are named `{}`: a use names one by its name alone", name.split('@').next().unwrap_or(name))));
        }
    }
    let patterns = expansion.named.keys().cloned().collect();
    for pattern in expansion.named.values_mut().chain(&mut expansion.impls) {
        // The scalar binders have already been removed. Look for
        // occurrences in the remaining signature once per declaration.
        pattern.infer = pattern.name.is_some() && pattern.consts.iter().any(|p| p.default.is_none())
            && pattern.tokens.iter().take_while(|t| t.kind != Kind::Newline)
                .filter_map(|t| word(Some(t))).any(|n| pattern.consts.iter().any(|p| p.name == n));
        pattern.domains = sizes::domains(&mut pattern.tokens, &pattern.consts, constants)?;
        pattern.sizes = sizes::check(&pattern.tokens, &pattern.consts, &pattern.domains, constants, &patterns)?;
    }
    for p in &expansion.impls { expansion.check_header(p)?; }
    for p in expansion.named.values() {
        let at = p.name.expect("named declaration");
        let name = &p.tokens[at];
        if word(p.tokens.get(at - 1)) == Some("fn") && !p.has_parameters() {
            return Err(refuse(name, "expected the parameters of a function"));
        }
        expansion.anchor.get_or_insert_with(|| name.clone());
        for param in &p.consts { expansion.kinds[usize::from(param.kind == "Bool")] = true; }
        scalar::body(&mut kept, p, constants);
    }
    for p in &expansion.impls { scalar::body(&mut kept, p, constants); }
    let mut out = expansion.uses(kept)?;
    if let Some(at) = expansion.anchor.take() {
        if !expansion.methods.is_empty() { expansion.method_arguments(&mut out)?; }
        scalar::unmark(&mut out, &patterns)?;
        scalar::declarations(&mut out, &at, expansion.kinds);
    }
    out.extend(end_token);
    Ok((out, Some(expansion.named.into_keys().chain(expansion.methods).collect())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(source: &str) -> Option<Vec<String>> {
        let tokens = crate::lexer::lex(source).unwrap();
        expand(tokens, &BTreeMap::new()).unwrap().1
    }

    #[test]
    fn cache_checks_names_of_methods_and_kinds_of_families() {
        assert_eq!(changes("const N: U64 = 2\n"), None);
        assert_eq!(changes("trait Sized:\n    type Data<const N: U64>\n"), Some(Vec::new()));
        assert_eq!(changes("trait Adjust:\n    fn by<const N: U64>(self: &Self) -> U64\n"),
            Some(vec!["by".to_string()]));
    }
}
