//! Module constants. Fold simple scalars early so they can also supply array
//! lengths. Preserve imperative functions and typed initializers for checking.
//!
//! A constant is its file's, as types are (adversarial review round 16: a program's `let K`
//! broke every library naming a parameter `K`). A name means the constant in the file that
//! declares it, and in a file that imports that file when it is `pub let`; anywhere else the
//! name is untouched. A use that means a constant becomes `NAME@file`, which no source spells.
use super::{Parser, Kind, Token};
use crate::{ast::{Expr, Expression}, diagnostic::Diagnostic};
use std::collections::BTreeMap;

mod initializer;

/// Types every program can name without declaring them.
pub(super) const BUILT_IN_TYPES: &[&str] = &["U8", "U16", "U32", "U64", "Usize", "I64", "Bool", "Console", "Allocator", "Allocation", "Dir", "File",
    "Clock", "Rand", "Env", "Args", "Net", "Socket", "Listener", "Group", "Task", "Exec", "Run", "Secret", "SecretStore", "Result"];

// Record positions during the type declaration walk. Disambiguating
// shared type names can append a suffix but cannot move tokens or add
// keywords. Check each candidate against the renamed tokens below.
#[derive(Default)]
pub(super) struct Sites {
    pub(super) declarations: Vec<usize>,
    pub(super) imports: Vec<usize>,
}

#[test]
fn constant_sites_survive_renaming_and_exclude_locals() {
    let library = "pub type Entry:\n    n: U64\npub let LIMIT = 10\n";
    let source = format!("{library}import limits 0 1\n\
        type Entry:\n    k: U64\n\
        pub const fn step(n: U64) -> U64:\n    return n + 2\n\
        const COUNT = step(limits.LIMIT)\n\
        fn read() -> U64:\n    let local = COUNT\n    return local\n\
        pub let NEXT = COUNT + 1\n");
    let modules = [0, library.len()];
    let tokens = crate::lexer::lex(&source).unwrap();
    let (tokens, shared, _, sites) = super::private_types::separate(tokens, &modules).unwrap();
    assert!(shared.contains_key("Entry"));
    let (tokens, constants) = lift(tokens, &modules, sites).unwrap();
    assert_eq!(constants.len(), 3);
    assert!(matches!(constants.get("COUNT@1"), Some(Expression::Integer(12))));
    assert!(matches!(constants.get("NEXT@1"), Some(Expression::Integer(13))));
    assert!(tokens.windows(3).any(|w| word(w.first(), "pub") && word(w.get(1), "const") && word(w.get(2), "fn")));
    assert!(tokens.windows(2).any(|w| word(w.first(), "let") && word(w.get(1), "local")));
}

/// Lift module constants in declaration order.
pub(super) fn lift(tokens: Vec<Token>, modules: &[usize], sites: Sites) -> Result<(Vec<Token>, BTreeMap<String, Expression>), Diagnostic> {
    // Positions of the tokens that declare constants (`pub`, and each `let` line): left out of
    // what is kept, which is then moved, not copied (a copy per token was a profile's hot spot).
    let mut dropped = vec![false; tokens.len()];
    let mut constants: BTreeMap<String, Expression> = BTreeMap::new();
    // Each constant name: the files declaring one, and whether each is `pub let`.
    let mut homes: BTreeMap<String, Vec<(usize, bool)>> = BTreeMap::new();
    // The file a token is in: the last whose first byte is at or before it (files start in order).
    debug_assert!(modules.is_sorted(), "files start in bundle order");
    let file = |start: usize| modules.partition_point(|first| *first <= start).saturating_sub(1);
    // What each file imports (`import NAME FILE`, written by bundling).
    let mut imports: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    // And by the name each file qualifies with: `limits.LIMIT`.
    let mut named: BTreeMap<usize, BTreeMap<String, usize>> = BTreeMap::new();
    for at in sites.imports {
        if let (Kind::Name(word), Some(Kind::Name(module)), Some(Kind::Integer(target))) = (&tokens[at].kind, tokens.get(at + 1).map(|t| &t.kind), tokens.get(at + 2).map(|t| &t.kind))
            && word == "import" {
            let here = file(tokens[at].span.start);
            imports.entry(here).or_default().push(*target as usize);
            named.entry(here).or_default().insert(module.clone(), *target as usize);
        }
        // `import FILE`: a file that cannot be qualified, still imported (its `pub let` names).
        if let (Kind::Name(word), Some(Kind::Integer(target))) = (&tokens[at].kind, tokens.get(at + 1).map(|t| &t.kind))
            && word == "import" {
            imports.entry(file(tokens[at].span.start)).or_default().push(*target as usize);
        }
    }
    let mut functions = BTreeMap::new();
    let mut headers = Vec::new();
    let mut through = 0;
    for at in sites.declarations {
        let public = at > 0 && word(tokens.get(at - 1), "pub");
        let start = at - usize::from(public);
        if start < through || (start > 0 && !matches!(tokens[start - 1].kind, Kind::Newline | Kind::Dedent)) {
            continue;
        }
        if word(tokens.get(at), "const") && (word(tokens.get(at + 1), "fn") || (word(tokens.get(at + 1), "tailrec") && word(tokens.get(at + 2), "fn"))) {
            let here = file(tokens[at].span.start);
            let head = tokens[at..].iter().position(|t| t.kind == Kind::Newline).map(|i| i + at)
                .ok_or_else(|| Diagnostic::new("W0100", tokens[at].span.clone(), "expected a const function body"))?;
            let end = super::static_if::block(&tokens, head + 1, &tokens[at])? + 1;
            // Preserve literal substitution for the original scalar subset (including
            // array lengths). All bodies still go through the ordinary parser and checker.
            if word(tokens.get(at + 1), "fn") && word(tokens.get(head + 2), "return")
                && let Ok((name, function)) = scalar_function(&tokens, at, end, modules, here, &functions)
            {
                functions.insert((here, name), function);
            }
            through = end;
            continue;
        }
        if word(tokens.get(at), "let") || word(tokens.get(at), "const") {
            let end = tokens[at..].iter().position(|t| matches!(t.kind, Kind::Newline | Kind::End)).map_or(tokens.len(), |n| at + n);
            let line = &tokens[at..end];
            let span = tokens[at].span.clone();
            let refuse = |message: &'static str| Diagnostic::new("W0100", span.clone(), message);
            let Some(Kind::Name(name)) = line.get(1).map(|t| &t.kind) else { return Err(refuse("a module constant is `const NAME = value` or `let NAME = value`")); };
            // A built-in type's name would be read as the constant where the type is written.
            if BUILT_IN_TYPES.contains(&name.as_str()) {
                return Err(Diagnostic::new("W0100", line[1].span.clone(), "this name is a built-in type; give the constant another name"));
            }
            let here = file(span.start);
            if homes.get(name).is_some_and(|h| h.iter().any(|(f, _)| *f == here)) { return Err(refuse("this module constant is already declared")); }
            let eq = line.iter().position(|t| t.kind == Kind::Symbol("="))
                .filter(|&i| i == 2 || (i > 3 && line[2].kind == Kind::Symbol(":")))
                .ok_or_else(|| refuse("a module constant is written `const NAME: Type = value`"))?;
            let value = eq + 1;
            let declared = if eq == 2 { None } else { Some(&line[3..eq]) };
            let scalar_type = match declared {
                None => None,
                Some([Token { kind: Kind::Name(ty), .. }]) => Some(ty.as_str()),
                _ => Some(""),
            };
            let rhs = &line[value..];
            let mut typed = word(rhs.first(), "static") || !matches!(scalar_type, None | Some("U64" | "Bool"))
                || rhs.iter().enumerate().any(|(i,t)| match &t.kind {
                    Kind::Name(n) => rhs.get(i+1).is_some_and(|t| t.kind == Kind::Symbol("("))
                        && !functions.contains_key(&(here, n.clone())),
                    Kind::Symbol("-") if i == 0 => true,
                    Kind::Symbol(">" | ">>") if rhs.get(i+1).is_some_and(|t| t.kind == Kind::Symbol("(")) => true,
                    Kind::Text(_) | Kind::Symbol("[" | "{" | "&" | "|" | "^" | "~" | "<<" | ">>") => true,
                    _ => false,
                });
            let mut expression = Vec::new();
            if !typed {
                expression = qualify(rhs.to_vec(), &named, &homes, &file);
                for token in &mut expression {
                    match meant(token, here, &homes, &imports)? {
                        Some(key) => token.kind = Kind::Name(key),
                        // A constant's value names only constants, so a private one of an imported file is meant.
                        None => if let Kind::Name(n) = &token.kind && homes.get(n).is_some_and(|h| h.iter().any(|(f, public)| !public && imports.get(&here).is_some_and(|i| i.contains(f)))) {
                            return Err(Diagnostic::new("W0401", token.span.clone(), "this module constant is private to the file that declares it; that file offers it with `pub let`"));
                        },
                    }
                }
                // Check the resolved key. A private typed constant in a different
                // module cannot change which local expressions can name array lengths.
                typed = expression.iter().any(|token| matches!(&token.kind,
                    Kind::Name(n) if matches!(constants.get(n), Some(Expression::Call(..)))));
            }
            if typed {
                let header = initializer::lower(&tokens, at, end, here, name, declared, rhs)?;
                headers.push((at, header.tokens));
                dropped[at..header.next].fill(true);
                through = header.through;
                constants.insert(format!("{name}@{here}"), header.expression);
                homes.entry(name.clone()).or_default().push((here, public));
                continue;
            }
            let tail = tokens.get(end).map_or(span.clone(), |t| t.span.clone());
            expression.push(Token { kind: Kind::Newline, span: tail.clone() });
            expression.push(Token { kind: Kind::End, span: tail });
            let mut parser = Parser { row_kinds: Vec::new(), tokens: expression, cursor: 0, depth: 0, expression_depth: 0, texts: Vec::new(), modules: modules.to_vec(), constants: constants.clone(), private: Default::default(), declared: Default::default(), uses: Vec::new(), generic_scope: Vec::new(), lifetime_scope: Vec::new(), self_fields: false, immovable: Vec::new(), unmoved: Vec::new(), data_bounds: Vec::new(), view_uses: None, imports: Vec::new(), import_kinds: Vec::new(), variants: Default::default(), capabilities: Vec::new(), generator: false, extra: Vec::new(), shared_private: Default::default(), renamer: Default::default(), derived: Vec::new(), grantable: Vec::new(), generators: Vec::new(), inline_generators: Default::default(), ranges: None, fn_types: false, fn_locals: Vec::new(), scope_types: Vec::new(), call_arities: Default::default(), indent: 0, closure_shapes: Default::default(), closure_generics: Default::default(), generic_bounds: Vec::new(), generic_predicates: Vec::new(), view: Vec::new(), quiet: Vec::new(), token_reads: Default::default(), record_fields: Default::default(), impl_parameters: false, results: Default::default(), recipes: Default::default(), formats: 0, shapes: Default::default(), deferred: Vec::new() };
            let parsed = parser.expression(0)?;
            if !parser.at(&Kind::Newline) { return Err(refuse("a module constant's value ends at the end of its line")); }
            let folded = evaluate(&parsed.kind, None, here, &functions, &mut 4096, 0).map_err(|message| Diagnostic::new("W0401", parsed.span.clone(), message))?;
            match (scalar_type, &folded) {
                (None | Some("U64"), Expression::Integer(_)) | (None | Some("Bool"), Expression::Bool(_)) => {}
                _ => return Err(refuse("a module constant is a U64 or a Bool, and its value must have the type written")),
            }
            constants.insert(format!("{name}@{here}"), folded);
            homes.entry(name.clone()).or_default().push((here, public));
            let next = end + usize::from(end < tokens.len() && matches!(tokens[end].kind, Kind::Newline));
            dropped[start..next].fill(true);
            through = next;
        }
    }
    let kept = if headers.is_empty() {
        let mut kept = tokens;
        let mut dropped = dropped.into_iter();
        kept.retain(|_| !dropped.next().unwrap());
        kept
    } else {
        let mut headers = headers.into_iter().peekable();
        let mut kept = Vec::with_capacity(tokens.len());
        for (at, token) in tokens.into_iter().enumerate() {
            if headers.peek().is_some_and(|(index,_)| *index == at) {
                kept.extend(headers.next().unwrap().1);
            }
            if !dropped[at] { kept.push(token); }
        }
        kept
    };
    if homes.is_empty() { return Ok((kept, constants)); }
    // A name means one thing: the constant, wherever an expression uses it. Declaring
    // something else with it would be read as the constant at every use. So a use is a
    // use of the constant, and one in another file needs it to be `pub let`.
    let mut kept = qualify(kept, &named, &homes, &file);
    // A name this file declares itself (a parameter, local or field): never another file's constant.
    // Only a constant's name is asked about, so only those are collected.
    // All declarations must be known before resolving a private name. Index
    // matching tokens once, retaining the source order of resolution errors.
    let initial = |name: &str| name.as_bytes().first().copied().unwrap_or_default() as usize;
    let mut initials = [false; 256];
    for name in homes.keys() { initials[initial(name)] = true; }
    let mut declared_here = std::collections::BTreeSet::new();
    let mut uses = Vec::new();
    for (index, token) in kept.iter().enumerate() {
        let Kind::Name(name) = &token.kind else { continue };
        if !initials[initial(name)] || !homes.contains_key(name) { continue; }
        let declaration = declaring(&kept, index);
        if declaration { declared_here.insert((name.clone(), file(token.span.start))); }
        if index == 0 || !matches!(kept[index - 1].kind, Kind::Symbol(".")) {
            uses.push((index, declaration));
        }
    }
    for (index, declaration) in uses {
        let here = file(kept[index].span.start);
        let Some(key) = meant(&kept[index], here, &homes, &imports)? else {
            // An imported file's private constant, where this file has nothing of that name.
            if let Kind::Name(name) = &kept[index].kind && homes.get(name).is_some_and(|h| h.iter().any(|(f, public)| !public && imports.get(&here).is_some_and(|i| i.contains(f))))
                && !declared_here.contains(&(name.clone(), here)) {
                return Err(Diagnostic::new("W0401", kept[index].span.clone(), "this module constant is private to the file that declares it; that file offers it with `pub let`"));
            }
            continue;
        };
        let token = &kept[index];
        if declaration {
            return Err(Diagnostic::new("W0100", token.span.clone(), "this name is a module constant; give this another name"));
        }
        kept[index].kind = Kind::Name(key);
    }
    Ok((kept, constants))
}

/// `module.NAME`, where the file imported as `module` offers `NAME` with `pub let`: that
/// constant, as one token holding its key (adversarial review round 19).
fn qualify(tokens: Vec<Token>, named: &BTreeMap<usize, BTreeMap<String, usize>>, homes: &BTreeMap<String, Vec<(usize, bool)>>, file: &dyn Fn(usize) -> usize) -> Vec<Token> {
    // Rewritten in place: `module.NAME` becomes one token, and the `.` and `NAME` after it go.
    let mut tokens = tokens;
    let mut gone: Vec<usize> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if let (Kind::Name(module), Some(Kind::Symbol(".")), Some(Kind::Name(name))) = (&tokens[index].kind, tokens.get(index + 1).map(|t| &t.kind), tokens.get(index + 2).map(|t| &t.kind))
            && !(index > 0 && matches!(tokens[index - 1].kind, Kind::Symbol(".")))
            && let Some(target) = named.get(&file(tokens[index].span.start)).and_then(|names| names.get(module.as_str()))
            && homes.get(name).is_some_and(|h| h.iter().any(|(f, public)| f == target && *public)) {
            let kind = Kind::Name(format!("{name}@{target}"));
            tokens[index].span = tokens[index].span.start..tokens[index + 2].span.end;
            tokens[index].kind = kind;
            gone.extend([index + 1, index + 2]);
            index += 3;
            continue;
        }
        index += 1;
    }
    if !gone.is_empty() {
        let mut at = 0;
        let mut next = gone.iter().peekable();
        tokens.retain(|_| { let keep = next.peek() != Some(&&at); if !keep { next.next(); } at += 1; keep });
    }
    tokens
}

/// Whether the name at `index` declares something: after `let`, `let mut`, `for`, `fn`, `type`,
/// `trait` or `using`; a parameter or field (`NAME:` first in a list or on a line; `if x <
/// NAME:` is a use); or a variant's binding (`Ok(NAME)`).
fn declaring(kept: &[Token], index: usize) -> bool {
    let before = index.checked_sub(1).map(|i| &kept[i].kind);
    matches!(before, Some(Kind::Name(word)) if matches!(word.as_str(), "let" | "mut" | "for" | "fn" | "type" | "trait" | "using"))
        || (matches!(kept.get(index + 1).map(|t| &t.kind), Some(Kind::Symbol(":")))
            && matches!(before, None | Some(Kind::Symbol("(" | ",") | Kind::Newline | Kind::Indent)))
        || in_pattern(kept, index)
}

/// Whether the name at `index` is bound by a pattern: an element of `Variant(a, b)` (or of a
/// pattern nested in one) whose outermost group begins a line or follows `let`, `let mut` or
/// `else`, and is followed by `:` (an arm, an annotated `let`) or `=`. `if x == Ok(NAME):`,
/// `return Err(NAME)` and `f(Ok(NAME), x)` are expressions.
fn in_pattern(kept: &[Token], index: usize) -> bool {
    let line_end = |kind: &Kind| matches!(kind, Kind::Newline | Kind::Indent | Kind::Dedent);
    let mut at = index;
    loop {
        // The `(` of the group `at` is an element of.
        let mut depth = 0usize;
        let mut open = None;
        for i in (0..at).rev() {
            match &kept[i].kind {
                Kind::Symbol(")") => depth += 1,
                Kind::Symbol("(") if depth == 0 => { open = Some(i); break; }
                Kind::Symbol("(") => depth -= 1,
                kind if line_end(kind) => return false,
                _ => {}
            }
        }
        let Some(open) = open else { return false };
        let Some(Kind::Name(head)) = open.checked_sub(1).map(|i| &kept[i].kind) else { return false };
        if !head.starts_with(|c: char| c.is_ascii_uppercase()) { return false; }
        // Its `)`, every element at this depth a name, a number or a nested group.
        let mut depth = 0usize;
        let mut close = None;
        for (i, token) in kept.iter().enumerate().skip(open + 1) {
            match &token.kind {
                Kind::Symbol("(") => depth += 1,
                Kind::Symbol(")") if depth == 0 => { close = Some(i); break; }
                Kind::Symbol(")") => depth -= 1,
                kind if line_end(kind) => return false,
                Kind::Name(_) | Kind::Symbol(",") => {}
                _ if depth > 0 => {}
                Kind::Integer(_) => {}
                _ => return false,
            }
        }
        let Some(close) = close else { return false };
        match kept.get(close + 1).map(|t| &t.kind) {
            Some(Kind::Symbol(":" | "=")) => {
                return match open.checked_sub(2).map(|i| &kept[i].kind) {
                    None => true,
                    Some(Kind::Name(word)) => matches!(word.as_str(), "let" | "mut" | "else"),
                    Some(kind) => line_end(kind),
                };
            }
            // Nested: the group it is an element of must be a pattern in turn.
            Some(Kind::Symbol("," | ")")) => at = open - 1,
            _ => return false,
        }
    }
}

/// The constant a name in file `here` means, as its key `NAME@file`: this file's own, else the
/// one `pub let` of the files it imports; none, and the name is something else of this file's.
fn meant(token: &Token, here: usize, homes: &BTreeMap<String, Vec<(usize, bool)>>, imports: &BTreeMap<usize, Vec<usize>>) -> Result<Option<String>, Diagnostic> {
    let Kind::Name(name) = &token.kind else { return Ok(None) };
    let Some(declared) = homes.get(name) else { return Ok(None) };
    if declared.iter().any(|(f, _)| *f == here) { return Ok(Some(format!("{name}@{here}"))); }
    let imported = imports.get(&here).map(Vec::as_slice).unwrap_or(&[]);
    let offered: Vec<usize> = declared.iter().filter(|(f, public)| *public && imported.contains(f)).map(|(f, _)| *f).collect();
    match offered.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(format!("{name}@{only}"))),
        _ => Err(Diagnostic::new("W0401", token.span.clone(), "two imported modules offer a constant of this name: give one another name")),
    }
}

fn word(token: Option<&Token>, expected: &str) -> bool {
    matches!(token.map(|t| &t.kind), Some(Kind::Name(name)) if name == expected)
}

#[derive(Clone, Copy, PartialEq)]
enum Scalar { U64, Bool }

impl Scalar {
    fn accepts(self, value: &Expression) -> bool {
        matches!((self, value), (Self::U64, Expression::Integer(_)) | (Self::Bool, Expression::Bool(_)))
    }
}

fn scalar(parser: &mut Parser) -> Result<Scalar, Diagnostic> {
    match &parser.token().kind {
        Kind::Name(name) if name == "U64" => { parser.take(); Ok(Scalar::U64) }
        Kind::Name(name) if name == "Bool" => { parser.take(); Ok(Scalar::Bool) }
        _ => Err(parser.error("const functions accept and return U64 or Bool")),
    }
}

struct ConstFunction {
    parameters: Vec<(String, Scalar)>,
    result: Scalar,
    body: Expr,
}

type ConstFunctions = BTreeMap<(usize, String), ConstFunction>;

fn scalar_function(tokens: &[Token], at: usize, end: usize, modules: &[usize], here: usize, functions: &ConstFunctions) -> Result<(String,ConstFunction),Diagnostic> {
    let mut body_tokens = tokens[at + 2..end].to_vec();
    body_tokens.push(Token { kind: Kind::End, span: tokens[at].span.clone() });
    let mut parser = Parser::written(body_tokens, modules);
    let name = parser.name()?;
    parser.expect(Kind::Symbol("("))?;
    let parameters = parser.parameters(")", |p| {
        let param = p.name()?;
        p.expect(Kind::Symbol(":"))?;
        Ok((param, scalar(p)?))
    })?;
    parser.expect(Kind::Symbol("->"))?;
    let result = scalar(&mut parser)?;
    parser.open_block()?;
    if !parser.keyword("return") {
        return Err(parser.error("a const function body must be one return expression"));
    }
    let body = parser.expression(0)?;
    parser.expect(Kind::Newline)?;
    parser.expect(Kind::Dedent)?;
    validate(&body, &parameters, here, functions)
        .map_err(|message| Diagnostic::new("W0401", body.span.clone(), message))?;
    Ok((name, ConstFunction { parameters, result, body }))
}

fn validate(expr: &Expr, params: &[(String, Scalar)], file: usize, functions: &ConstFunctions) -> Result<Scalar, &'static str> {
    let check = |e: &Expr| validate(e, params, file, functions);
    use Scalar::{U64, Bool};
    match &expr.kind {
        Expression::Integer(_) => Ok(U64),
        Expression::Bool(_) => Ok(Bool),
        Expression::Name(name) => params.iter().find_map(|(param, ty)| (param == name).then_some(*ty))
            .ok_or("a module constant may name only constants declared above it"),
        Expression::Unary("!", value) if check(value)? == Bool => Ok(Bool),
        Expression::Binary(op, a, b) => match (*op, check(a)?, check(b)?) {
            ("+" | "-" | "*" | "/" | "%", U64, U64) => Ok(U64),
            ("<" | "<=" | ">" | ">=" | "==" | "!=", U64, U64)
            | ("==" | "!=" | "&&" | "||", Bool, Bool) => Ok(Bool),
            _ => Err("wrong operand types in a scalar constant"),
        },
        Expression::Call(callee, args) => {
            let Expression::Name(name) = &callee.kind else { return Err("expected a scalar constant function"); };
            let function = functions.get(&(file, name.clone())).ok_or("expected an earlier scalar constant function")?;
            if args.len() != function.parameters.len() { return Err("wrong number of const function arguments"); }
            for (arg, (_, ty)) in args.iter().zip(&function.parameters) {
                if check(arg)? != *ty { return Err("const function argument has the wrong type"); }
            }
            Ok(function.result)
        }
        _ => Err("expected a scalar constant expression"),
    }
}

fn evaluate(e: &Expression, locals: Option<&[(String, Expression)]>, file: usize, functions: &ConstFunctions, fuel: &mut usize, depth: usize) -> Result<Expression, &'static str> {
    if depth >= 64 || *fuel == 0 { return Err("constant evaluation exceeds its work limit"); }
    *fuel -= 1;
    let mut eval = |expr: &Expression| evaluate(expr, locals, file, functions, fuel, depth + 1);
    use Expression::{Bool, Integer};
    match e {
        Expression::Name(name) => locals.unwrap_or_default().iter().find(|(n, _)| n == name).map(|(_, value)| value.clone())
            .ok_or("a module constant may name only constants declared above it"),
        Expression::Call(callee, args) => {
            let Expression::Name(name) = &callee.kind else { return Err("a constant call needs a const function name"); };
            let function = functions.get(&(file, name.clone())).ok_or("a constant call needs an earlier const function in the same file")?;
            if args.len() != function.parameters.len() { return Err("wrong number of const function arguments"); }
            let mut bindings = Vec::with_capacity(args.len());
            for ((param, ty), arg) in function.parameters.iter().zip(args) {
                let value = eval(&arg.kind)?;
                if !ty.accepts(&value) { return Err("const function argument has the wrong type"); }
                bindings.push((param.clone(), value));
            }
            let value = evaluate(&function.body.kind, Some(&bindings), file, functions, fuel, depth + 1)?;
            if !function.result.accepts(&value) { return Err("const function result has the wrong type"); }
            Ok(value)
        }
        Expression::Unary("!", arg) => match eval(&arg.kind)? {
            Bool(value) => Ok(Bool(!value)),
            _ => Err("`!` needs a Bool"),
        },
        Expression::Binary(op, a, b) => {
            let left = eval(&a.kind)?;
            if matches!((op, &left), (&"&&", Bool(false)) | (&"||", Bool(true))) {
                // A function's body was already validated. At module level,
                // still type-check the skipped operand, without executing it.
                if locals.is_none() && validate(b, &[], file, functions)? != Scalar::Bool {
                    return Err("a logical operator needs two Bools");
                }
                return Ok(left);
            }
            let right = eval(&b.kind)?;
            fold_binary(op, left, right)
        }
        Integer(_) | Bool(_) => Ok(e.clone()),
        _ => Err("a module constant is made of numbers, Bools, operators and earlier constants"),
    }
}

/// The value of a constant expression: numbers in U64, checked like any arithmetic, and Bools.
pub(super) fn fold(e: &Expression) -> Result<Expression, &'static str> {
    use Expression::{Bool, Integer};
    Ok(match e {
        Integer(n) => Integer(*n),
        Bool(b) => Bool(*b),
        Expression::Unary("!", inner) => match fold(&inner.kind)? { Bool(b) => Bool(!b), _ => return Err("`!` needs a Bool") },
        Expression::Binary(op, a, b) => return fold_binary(op, fold(&a.kind)?, fold(&b.kind)?),
        Expression::Name(_) => return Err("a module constant may name only constants declared above it"),
        _ => return Err("a module constant is made of numbers, Bools, operators and earlier constants"),
    })
}

fn fold_binary(op: &str, a: Expression, b: Expression) -> Result<Expression, &'static str> {
    use Expression::{Bool, Integer};
    Ok(match (a, b) {
            (Integer(x), Integer(y)) => match op {
                "+" => Integer(x.checked_add(y).ok_or("a module constant overflows U64")?),
                "-" => Integer(x.checked_sub(y).ok_or("a module constant goes below zero")?),
                "*" => Integer(x.checked_mul(y).ok_or("a module constant overflows U64")?),
                "/" => Integer(x.checked_div(y).ok_or("a module constant divides by zero")?),
                "%" => Integer(x.checked_rem(y).ok_or("a module constant divides by zero")?),
                "<" => Bool(x < y), "<=" => Bool(x <= y), ">" => Bool(x > y), ">=" => Bool(x >= y),
                "==" => Bool(x == y), "!=" => Bool(x != y),
                _ => return Err("this operator is not available in a module constant"),
            },
            (Bool(x), Bool(y)) => match op {
                "&&" => Bool(x && y), "||" => Bool(x || y), "==" => Bool(x == y), "!=" => Bool(x != y),
                _ => return Err("this operator is not available on Bools"),
            },
            _ => return Err("both sides of an operator in a module constant have one type"),
    })
}

#[cfg(test)]
mod tests {
    use crate::{ast::{Declaration, Expression, Statement}, parser::parse};
    fn first_return(source: &str) -> Expression {
        let program = parse(source).expect("parses");
        let Some(Declaration::Function(f)) = program.declarations.first() else { panic!("a function") };
        let Some(Statement::Return(Some(e), _)) = f.body.first() else { panic!("a return") };
        e.kind.clone()
    }
    #[test]
    fn a_constant_is_its_value_wherever_it_is_used_and_may_use_earlier_ones() {
        let source = "let WIDTH = 16\nlet CELLS: U64 = WIDTH * WIDTH + 1\nlet BIG = CELLS > 200\nfn f() -> U64:\n    return CELLS\n";
        assert_eq!(first_return(source), Expression::Integer(257));
        assert_eq!(first_return(&source.replace("return CELLS", "return BIG")), Expression::Bool(true));
    }
    #[test]
    fn constants_are_checked_and_refused_when_they_could_mislead() {
        let refused = |source: &str, part: &str| {
            let error = parse(source).err().unwrap_or_else(|| panic!("refused: {source}"));
            assert!(error.message.contains(part), "{source}: {}", error.message);
        };
        refused("let A = 18446744073709551615 + 1\nfn f():\n    return\n", "overflows");
        refused("let A = 1 - 2\nfn f():\n    return\n", "below zero");
        refused("let A = B\nlet B = 1\nfn f():\n    return\n", "declared above");
        refused("let A: Bool = 1\nfn f():\n    return\n", "type written");
        refused("let A = 1\nlet A = 2\nfn f():\n    return\n", "already declared");
        refused("let A = 1\nfn f():\n    let A = 2\n    return\n", "module constant");
        refused("let A = 1\nfn f(A: U64):\n    return\n", "module constant");
        // A use followed by a block's `:` is a use, not a declaration.
        assert!(parse("let A = 1\nfn f(x: U64):\n    if x < A:\n        return\n    return\n").is_ok());
    }
}
