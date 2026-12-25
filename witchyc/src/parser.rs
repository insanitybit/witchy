use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::lex;
use crate::token::{Kind, Token};

/// The marked call an opening's `brand` is read as; no source name can spell it.
pub const OPENING: &str = "#open";
/// What a range written as a value is: `a..b` and `a..=b` (`Parser::ranged`, parser/range.wy).
const RANGE: &str = "Range";
const RANGE_INCLUSIVE: &str = "RangeInclusive";
const OPTION: &str = "Option";
/// Temporary implementation names for type restrictions, split out after parsing.
const IMMOVABLE: &str = "#!Move";
const LOCAL: &str = "#!Send";
const EXCLUSIVE: &str = "#!Sync";
const NO_COPY: &str = "#!Copy";

mod constant;
pub(crate) mod generator;
mod private_types;
mod grants;
pub(crate) mod closure;
mod interpolation;
mod expression;
mod associated_sizes;
mod postcondition;
mod text_literal;
mod derive;
mod recipe;
mod static_if;
pub(crate) mod const_generics;
pub(crate) use static_if::{Target, debug_build};

/// Select the profile for a direct compiler CLI request on this thread.
#[doc(hidden)]
pub fn configure_debug_build(enabled: bool) {
    static_if::set_debug_build(enabled);
}

/// A view mentions only closed arguments. Share the work for an
/// exact repetition in the same source file. The parser still checks
/// each generic scope and records each source occurrence for privacy.
#[derive(Clone, Default, witchy_library_image::Image)]
struct Views {
    entries: Vec<ViewUse>,
    recent: std::collections::BTreeMap<String, usize>,
}

impl Views {
    fn record(&mut self, tag: &str, view: ViewUse, modules: &[usize]) {
        // A tag sorts named outputs and fields. Compare the written
        // applications as well, retaining their order for diagnostics.
        let file = |v: &ViewUse| modules.partition_point(|&at| at <= v.span.start);
        if let Some(last) = self.recent.get(tag).and_then(|&i| self.entries.get(i))
            && last.arguments == view.arguments && file(last) == file(&view) {
            return;
        }
        self.recent.insert(tag.to_owned(), self.entries.len());
        self.entries.push(view);
    }
}

pub fn parse(source: &str) -> Result<Program, Diagnostic> { parse_modules(source, &[]) }

/// A type written as text, as a bound with a trait argument is kept (`Equivalent<K>`).
pub fn parse_type(text: &str) -> Result<Type, Diagnostic> { written_type(text)?.ty() }
fn mark_derived(mut declaration: Declaration) -> Declaration {
    if let Declaration::Impl { methods, .. } = &mut declaration {
        for (method, _) in methods { method.derived = true; }
    }
    declaration
}
fn written_type(text: &str) -> Result<Parser, Diagnostic> {
    // The text is the compiler's own (a bound it wrote): its names may carry the characters no
    // source can spell, `Name@file` (private_types.rs) and `#...` (generated). They are read
    // as part of the name here, and only here (found by an adversarial review).
    let mut tokens = lex(&text.replace('@', "__witchy_at__").replace('#', "__witchy_hash__"))?;
    for token in &mut tokens {
        if let Kind::Name(name) = &mut token.kind && name.contains("__witchy_") { *name = name.replace("__witchy_at__", "@").replace("__witchy_hash__", "#"); }
    }
    // Its lifetimes were declared where the source wrote it (a bound naming the function's
    // `'a`, review of stage 3 `l1`).
    let lifetime_scope: Vec<String> = tokens.iter().filter_map(|t| match &t.kind { Kind::Lifetime(l) => Some(l.clone()), _ => None }).collect();
    Ok(Parser { row_kinds: Vec::new(), tokens, cursor: 0, depth: 0, expression_depth: 0, texts: Vec::new(), modules: Vec::new(), constants: Default::default(), private: Default::default(), declared: Default::default(), uses: Vec::new(), generic_scope: Vec::new(), lifetime_scope, self_fields: false, immovable: Vec::new(), unmoved: Vec::new(), data_bounds: Vec::new(), view_uses: None, imports: Vec::new(), import_kinds: Vec::new(), variants: Default::default(), capabilities: Vec::new(), generator: false, extra: Vec::new(), shared_private: Default::default(), renamer: Default::default(), derived: Vec::new(), grantable: Vec::new(), generators: Vec::new(), inline_generators: Default::default(), ranges: None, fn_types: false, fn_locals: Vec::new(), scope_types: Vec::new(), call_arities: Default::default(), indent: 0, closure_shapes: Default::default(), closure_generics: Default::default(), generic_bounds: Vec::new(), generic_predicates: Vec::new(), view: Vec::new(), quiet: Vec::new(), token_reads: Default::default(), record_fields: Default::default(), impl_parameters: false, results: Default::default(), recipes: Default::default(), formats: 0, shapes: Default::default(), deferred: Vec::new() })
}

/// What `Self` is in a trait's default method: a type parameter of the function that holds its
/// body, under a name the compiler keeps for itself.
pub(crate) const DEFAULT_SELF: &str = "__witchy_Self";
// In a blanket impl, a projection on Self belongs to the implemented
// trait. A projection on the parameter belongs to its declared bounds.
const IMPL_SELF: &str = "#implSelf#";
/// The start of the name given to a value with no name that a `let` lends (`Parser::outlives`).
/// Its scope disposes of it as of a binding the program wrote.
pub(crate) const OUTLIVES: &str = "?outlives";
/// The function that exchanges two values that hold references, under a name no source spells.
pub(crate) const EXCHANGED: &str = "#exchanged";
const EXCHANGED_WRITTEN: &str = "__witchy_exchanged";
/// Between the traits of a `where` clause on an associated type, as it is kept among its
/// parameter's bounds (`.Item: Show` and one more): no bound's text holds it.
pub(crate) const WHERE_BETWEEN: &str = "\u{1f}";
/// The function that holds the body of a trait's default method: `Trait#method`.
pub(crate) fn default_function(trait_name: &str, method: &str) -> String { format!("{trait_name}#{method}") }

/// A bound written as text: its trait, the trait's arguments, and the associated types it binds
/// (`Seq<Item = U64>`), by name.
pub fn parse_bound(text: &str) -> Result<(String, Vec<Type>, Vec<(String, Type)>), Diagnostic> {
    let mut parser = written_type(text)?;
    let name = parser.name()?;
    let written = if parser.symbol("<") { parser.parameters(">", Parser::bound_argument)? } else { Vec::new() };
    let (mut arguments, mut bindings) = (Vec::new(), Vec::new());
    for argument in written {
        match argument {
            Type::Named(bound, mut given) if bound.starts_with('=') && given.len() == 1 => bindings.push((bound[1..].to_string(), given.remove(0))),
            _ if !bindings.is_empty() => return Err(Diagnostic::new("W0401", 0..0, "a bound gives its trait's type arguments first, then its associated types by name: `Trait<Argument, Name = Type>`")),
            other => arguments.push(other),
        }
    }
    Ok((name, arguments, bindings))
}

/// Source the compiler wrote, lexed: its names may carry `@` (a private type, `Name@file`) and
/// `#`, which no source spells, so they are escaped around the lexer (as `parse_type` does).
/// Two files each declaring a private `type Key` with a derive made the derived source fail to
/// lex, reported as `unexpected character` inside another file (review round 4).
fn lex_written(text: &str) -> Result<Vec<Token>, Diagnostic> {
    let mut tokens = lex(&text.replace('@', "__witchy_at__").replace('#', "__witchy_hash__"))?;
    for token in &mut tokens {
        if let Kind::Name(name) = &mut token.kind && name.contains("__witchy_") { *name = name.replace("__witchy_at__", "@").replace("__witchy_hash__", "#"); }
        // And in a literal's text (review: a recipe's `"a@b #x"` printed the escapes).
        if let Kind::Text(text) = &mut token.kind && text.contains("__witchy_") { *text = text.replace("__witchy_at__", "@").replace("__witchy_hash__", "#"); }
    }
    Ok(tokens)
}

/// Give compiler-written tokens the spans `place` chooses, keeping what the lexer saw of `<<` and
/// `>>`: the expression parser reads two `<` (or `>`) as a shift only when the second starts where
/// the first ends, and written tokens all share a span, so a recipe's or an interpolation's
/// `a << 8` read as `a < < 8` (found by the four-U32 grouping experiment, 2026-11-19).
fn respan(tokens: &mut [Token], mut place: impl FnMut(&Token) -> std::ops::Range<usize>) {
    let joined: Vec<bool> = (0..tokens.len()).map(|i| matches!(tokens[i].kind, Kind::Symbol("<" | ">"))
        && tokens.get(i + 1).is_some_and(|next| next.kind == tokens[i].kind && next.span.start == tokens[i].span.end)).collect();
    for token in tokens.iter_mut() { token.span = place(token); }
    for i in 0..tokens.len() {
        if joined[i] { let end = tokens[i].span.end; tokens[i + 1].span = end..end; }
    }
}

/// A short associated length acquires its trait name after parsing.
/// Check it at the same source site as an explicit qualification.
pub(crate) fn type_visibility(private: &std::collections::BTreeMap<String, u32>, modules: &[usize],
    name: &str, span: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    let Some(&home) = private.get(name) else { return Ok(()) };
    let here = modules.partition_point(|start| *start <= span.start).saturating_sub(1) as u32;
    if here != home {
        return Err(Diagnostic::new("W0401", span.clone(), "this type or trait is private to the module that declares it; that module marks what it offers with `pub`"));
    }
    Ok(())
}

/// `modules` holds the offset at which each bundled source file starts.
pub fn parse_modules(source: &str, modules: &[usize]) -> Result<Program, Diagnostic> {
    parse_target(source, modules, &Default::default(), None, None, Target::Wasm)
}

pub(crate) fn parse_target(source: &str, modules: &[usize], members: &std::collections::BTreeSet<u32>, test_entry: Option<u32>, production_entry: Option<u32>, target: Target) -> Result<Program, Diagnostic> {
    let mut cache = (cfg!(test) || crate::compiler::resident_analysis_active()).then(|| PARSER_CHECKPOINT.take());
    let parsed = parse_target_inner(source, modules, members, test_entry, production_entry, target, cache.as_mut(), None);
    if let Some(cache) = cache { PARSER_CHECKPOINT.set(cache); }
    parsed
}

fn prepare(source: &str, modules: &[usize], target: Target, recipes: std::collections::BTreeMap<(u32, String), recipe::Recipe>, resident: bool) -> Result<Parser, Diagnostic> {
    let split = if resident || crate::compiler::resident_analysis_active() { modules.last().copied().unwrap_or(0) } else { 0 };
    let tokens = crate::lexer::lex_with_prefix(source, split)?;
    if source.contains("Witchy") { closure::refuse_generated(&tokens, 0)?; }
    let tokens = if source.contains("static") { static_if::select(tokens, target)? } else { tokens };
    // The program's own literals: what their `${...}` values may spell (interpolation.rs).
    interpolation::written_names(&tokens)?;
    let (separated, shared_private, renamer, module_constants) = private_types::separate(tokens, modules)?;
    let (tokens, constants) = if !module_constants.declarations.is_empty() {
        constant::lift(separated, modules, module_constants)?
    } else {
        (separated, Default::default())
    };
    let tokens = if source.contains("const") {
        let (tokens, scalar_names) = const_generics::expand(tokens, &constants)?;
        if scalar_names.is_some() { library::omit_syntax(); }
        tokens
    } else { tokens };
    let mut parser = Parser {
        quiet: Vec::new(), token_reads: Default::default(),
        tokens,
        cursor: 0,
        depth: 0,
        expression_depth: 0,
        texts: Vec::new(),
        modules: modules.to_vec(),
        constants,
        private: Default::default(),
        declared: Default::default(),
        uses: Vec::new(),
        generic_scope: Vec::new(),
        row_kinds: Vec::new(),
        lifetime_scope: Vec::new(),
        self_fields: false, immovable: Vec::new(), unmoved: Vec::new(), data_bounds: Vec::new(), view_uses: None,
        imports: Vec::new(), import_kinds: Vec::new(),
        variants: Default::default(),
        capabilities: Vec::new(),
        generator: false,
        extra: Vec::new(),
        shared_private,
        renamer,
        derived: Vec::new(),
        grantable: Vec::new(),
        generators: Vec::new(), inline_generators: Default::default(), ranges: None,
        fn_types: false,
        fn_locals: Vec::new(),
        scope_types: Vec::new(),
        call_arities: Default::default(),
        record_fields: Default::default(),
        impl_parameters: false,
        results: Default::default(),
        recipes: Default::default(),
        formats: 0,
        shapes: Default::default(),
        deferred: Vec::new(),
        indent: 0,
        closure_shapes: Default::default(), closure_generics: Default::default(), generic_bounds: Vec::new(), generic_predicates: Vec::new(),
        view: Vec::new(),
    };
    parser.results = results(&parser.tokens, &parser.modules);
    expression::note_variants(&parser.tokens, &mut parser.results);
    parser.recipes = recipes;
    Ok(parser)
}

fn parse_target_inner(source: &str, modules: &[usize], members: &std::collections::BTreeSet<u32>, test_entry: Option<u32>, production_entry: Option<u32>, target: Target, mut cache: Option<&mut Prefix>, library: Option<&crate::compiler::standard::Library>) -> Result<Program, Diagnostic> {
    #[cfg(test)]
    let original_source = source;
    let mut marked_declarations = Vec::new();
    // Derive recipes are templates, not declarations: taken out before anything reads tokens.
    let (source, recipes) = recipe::lift(source, modules)?;
    let source = source.as_ref();
    let resumed = library.filter(|_| recipes.is_empty() && cache.as_ref().is_none_or(|c|c.source.is_none()))
        .and_then(|library| library::resume(library, source, modules, target, cache.as_deref_mut()));
    let from_library = resumed.is_some();
    let (mut parser,mut declarations,prior_names) = match resumed {
        Some(loaded) => loaded,
        None => (prepare(source, modules, target, recipes, cache.is_some())?, Vec::new(), Default::default()),
    };
    let prefix_end = (!from_library && cache.is_some() && modules.len() > 1 && members.is_empty()
        && test_entry.is_none() && production_entry.is_none()).then(|| library::boundary(&parser.tokens,*modules.last().unwrap()));
    let mut pending = None;
    let reused = prefix_end.is_some_and(|end| {
        let Some(saved) = cache.as_mut().and_then(|cache| cache.source.as_deref_mut()).filter(|saved| {
            saved.end == end && saved.target == target
                && saved.state.modules == parser.modules && saved.state.constants == parser.constants
                && saved.state.recipes == parser.recipes && saved.state.results == parser.results
                && saved.state.renamer == parser.renamer && saved.state.shared_private == parser.shared_private
                && saved.prefix.matches(&parser.tokens)
                && parser.peek_token(saved.state.cursor).is_some_and(|token| token.span.start >= end)
        }) else { return false };
        let tokens = std::mem::take(&mut parser.tokens);
        (parser, declarations) = saved.copy.take().unwrap_or_else(|| (saved.state.clone(), saved.declarations.clone()));
        parser.tokens = tokens;
        true
    });
    let mut before_prefix = prefix_end.is_some() && !reused;
    if before_prefix { parser.token_reads.set(Some(0)); }
    while !parser.at(&Kind::End) {
        if !declarations.is_empty()
            && let Some(end) = prefix_end.filter(|end| parser.token().span.start >= *end)
            && std::mem::take(&mut before_prefix) {
            let observed = parser.token_reads.take().unwrap_or_default().max(parser.cursor);
            // Not kept: a closure read so far left out a variable whose type it asks for.
            if closure::asking() { continue; }
            if observed > parser.tokens.len() { continue; }
            let Some(prefix) = checkpoint::Tokens::new(&parser.tokens[..observed]) else { continue };
            library::capture(&parser, observed);
            let tokens = std::mem::take(&mut parser.tokens);
            let state = parser.clone();
            parser.tokens = tokens;
            pending = Some(Box::new(ParserCheckpoint { target, end, prefix, state, declarations: declarations.clone(), copy: None }));
        }
        // `import NAME FILE`, written by bundling (wasm/files.rs) where the source said `import`.
        if matches!(&parser.token().kind, Kind::Name(n) if n == "import") {
            let importer = parser.module();
            parser.take();
            // A file that cannot be qualified is imported with no name (`import FILE`): the edge
            // counts for what this file may name bare, and no written name means it.
            let name = if matches!(parser.token().kind, Kind::Integer(_)) { String::new() } else { parser.name()? };
            // Bundling rewrites the imports at the head of a file to `import NAME FILE`; one written
            // anywhere else reaches here as written.
            let Kind::Integer(file) = parser.token().kind else { return Err(parser.error("an `import` goes at the top of the file, before every declaration")) };
            parser.take();
            // Whose the imported file is (wasm/files.rs): 1 the standard library's, 2 another
            // package's first file, and with nothing written the importer's own package's.
            let kind = if let Kind::Integer(kind) = parser.token().kind { parser.take(); kind as u8 } else { 0 };
            while parser.eat(&Kind::Newline) {}
            parser.imports.push((importer, name, file as u32));
            parser.import_kinds.push(kind);
            continue;
        }
        // `from shapes import Box, Corner`: the types are named bare in this file anyway, since
        // a type is one name per program; the line checks that the module offers them.
        if matches!(&parser.token().kind, Kind::Name(n) if n == "from") {
            parser.take();
            let at = parser.token().span.clone();
            let module = parser.name()?;
            let Some(file) = parser.qualifier(&module) else { return Err(Diagnostic::new("W0401", at, "`from` names a module this file imports")) };
            if !parser.keyword("import") { return Err(parser.error("expected `import` after the module's name")); }
            loop {
                let at = parser.token().span.clone();
                let name = parser.name()?;
                parser.offered(&module, file, &name, at)?;
                if !parser.symbol(",") { break; }
            }
            while parser.eat(&Kind::Newline) {}
            continue;
        }
        let provider = if parser.keyword("using") {
            let first = parser.name()?;
            let provider = if parser.symbol(".") {
                let module = parser.qualifier(&first).ok_or_else(|| parser.error("a qualified fixture provider names an imported module"))?;
                (module, parser.name()?)
            } else { (parser.module(), first) };
            parser.expect(Kind::Newline)?;
            Some(provider)
        } else { None };
        let always = parser.keyword("always");
        let marked = parser.keyword("test");
        if always && !marked {
            return Err(parser.error("`always` precedes a test function: `always test fn`"));
        }
        if provider.is_some() && !marked {
            return Err(parser.error("a fixture provider precedes a test function"));
        }
        if marked && (!members.contains(&parser.module()) || !matches!(&parser.token().kind, Kind::Name(n) if n == "fn")) {
            return Err(parser.error("`test fn` belongs in a test module of the selected package"));
        }
        let entry = test_entry == Some(parser.module());
        let original = production_entry == Some(parser.module());
        let declaration = parser.declaration_in(entry,original)?;
        if matches!(&declaration,Declaration::Function(f) if f.name=="#production_main") { continue; }
        if marked {
            let Declaration::Function(f) = &declaration else { return Err(parser.error("expected a test function")) };
            if matches!(f.name.as_str(),"main" | "#package_schedule") || !f.generics.is_empty() || f.defaults.iter().any(Option::is_some) {
                return Err(Diagnostic::new("W0401", f.span.clone(), "a test case is a nongeneric free function with no default arguments"));
            }
            marked_declarations.push((declarations.len(), TestCase { provider, always }));
        }
        declarations.push(declaration);
        // A `gen fn` is several declarations (parser/generator.rs).
        declarations.append(&mut parser.extra);
    }
    // A built-in type's name is the language's, private or not: refused where it is declared
    // (review: a private `type U16` turned the library's uses of U16 into uses of a private type,
    // reported inside wasm-hash.wy).
    // Only with several files, where the privacy check below would otherwise report it inside
    // another file; one file keeps the checker's reserved-name messages.
    for (name, (_, span, function)) in parser.declared.iter().filter(|_| parser.modules.len() > 1) {
        if !function && constant::BUILT_IN_TYPES.contains(&name.as_str()) {
            return Err(Diagnostic::new("W0403", span.clone(), format!("`{name}` is a built-in type: give this type another name")));
        }
    }
    // `memory.` and `provider.` are the compiler's own operations in every file, the library's
    // included: nothing a program declares takes either name (the checker refuses it again).
    for (name, (_, span, _)) in parser.declared.iter() {
        if matches!(name.as_str(), "memory" | "provider") {
            return Err(Diagnostic::new("W0401", span.clone(), format!("`{name}` cannot be declared: it names the compiler's own operations (`{name}.…`) in every file of the program; choose another name")));
        }
    }
    // A type or trait declared without `pub` is used only in its own file. Here: every place
    // the syntax says a type or trait goes. Constructors and `Type.function` calls are
    // checked where the checker resolves them (`Program::private`).
    for (name, span) in &parser.uses {
        type_visibility(&parser.private, &parser.modules, name, span)?;
    }
    // Functions of one name in several files: each becomes `name@file`, and a call from a file
    // finds its own first, or names the file (wasm/check.rs). Names no other file shares keep
    // their spelling.
    let mut homes: std::collections::BTreeMap<String, std::collections::BTreeSet<u32>> = Default::default();
    for declaration in &declarations {
        if let Declaration::Function(f) = declaration && f.name != "main" && !f.name.contains(['.', '#']) { homes.entry(f.name.clone()).or_default().insert(f.module); }
    }
    for declaration in &mut declarations {
        if let Declaration::Function(f) = declaration && homes.get(&f.name).is_some_and(|files| files.len() > 1) {
            f.name = format!("{}@{}", f.name, f.module);
        }
    }
    let test_cases = marked_declarations.into_iter().map(|(index, test)| {
        let Declaration::Function(case) = &declarations[index] else { unreachable!() };
        (case.name.clone(), test)
    }).collect();
    // What the compiler itself declares (the `Text` methods, the call traits): in every file's
    // reach, as the built-in types are. Collected where each is written, never by its name.
    let mut language: std::collections::BTreeSet<String> = Default::default();
    // `Text` exists in a program that writes a literal or names the type.
    let names = |wanted: &str| prior_names.contains(wanted) || parser.tokens.iter().any(|token| matches!(&token.kind, Kind::Name(name) if name == wanted));
    let named = names(text_literal::TYPE) || names("str");
    // The name is the language's: a program's own type of that name would be a second `Text`.
    let taken = declarations.iter().any(|declaration| matches!(declaration,
        Declaration::Record { name, .. } | Declaration::Sum { name, .. } | Declaration::Alias { name, .. } | Declaration::Trait { name, .. } if name == text_literal::TYPE));
    if taken { return Err(Diagnostic::new("W0401", 0..0, "`Text` is the built-in type of text literals: give this type another name")); }
    let checked_text = names("str_from_bytes") || names("from_utf8_bytes");
    if named || !parser.texts.is_empty() || checked_text {
        let mut definitions = if named || !parser.texts.is_empty() {
            text_literal::definitions(&parser.texts)
        } else {
            String::new()
        };
        if checked_text {
            definitions.push_str(include_str!("parser/str_from_bytes.wy"));
        }
        let mut tokens = lex(&definitions)?;
        // The functions that hold a literal's bytes get names no source can spell.
        for token in &mut tokens {
            if let Kind::Name(name) = &mut token.kind { if matches!(name.as_str(), "validated_utf8_view" | "static_utf8_literal" | "str_from_bytes" | "str_from_bytes_step") { name.insert(0, '#'); } }
        }
        let mut written = Parser { row_kinds: Vec::new(), tokens, cursor: 0, depth: 0, expression_depth: 0, texts: Vec::new(), modules: modules.to_vec(), constants: Default::default(), private: Default::default(), declared: Default::default(), uses: Vec::new(), generic_scope: Vec::new(), lifetime_scope: Vec::new(), self_fields: false, immovable: Vec::new(), unmoved: Vec::new(), data_bounds: Vec::new(), view_uses: None, imports: Vec::new(), import_kinds: Vec::new(), variants: Default::default(), capabilities: Vec::new(), generator: false, extra: Vec::new(), shared_private: Default::default(), renamer: Default::default(), derived: Vec::new(), grantable: Vec::new(), generators: Vec::new(), inline_generators: Default::default(), ranges: None, fn_types: false, fn_locals: Vec::new(), scope_types: Vec::new(), call_arities: Default::default(), indent: 0, closure_shapes: Default::default(), closure_generics: Default::default(), generic_bounds: Vec::new(), generic_predicates: Vec::new(), view: Vec::new(), quiet: Vec::new(), token_reads: Default::default(), record_fields: Default::default(), impl_parameters: false, results: Default::default(), recipes: Default::default(), formats: 0, shapes: Default::default(), deferred: Vec::new() };
        while !written.at(&Kind::End) {
            // The language's own `Text` methods are for every module.
            let mut declaration = written.declaration()?;
            match &mut declaration {
                Declaration::Function(f) => { f.public = true; f.derived = true; language.insert(f.name.clone()); }
                Declaration::Impl { methods, target, .. } => for (m, _) in methods {
                    m.public = true;
                    m.derived = true;
                    if let Type::Named(owner, _) = &*target { language.insert(format!("{owner}.{}", m.name)); }
                },
                Declaration::Record { name, .. } => { language.insert(name.clone()); }
                _ => {}
            }
            declarations.push(declaration);
        }
    }
    // `Discard` is the language's: it is what the end of a scope calls, so it is in every
    // file's reach and needs no import. Each type's way of it is in the type's own file.
    {
        let declares = declarations.iter().any(|d| matches!(d, Declaration::Trait { name, .. } if name == "Discard"));
        // Only a program that names it carries it.
        let wanted = names("Discard") || names("discard");
        let mut text = String::new();
        // What `for` walks by (docs/wasm-iteration.md): `Iterator`, `Walk` and `WalkMut` are the
        // language's, with `Range` for a range written as a value. Each is in a program that
        // names it, makes a generator or writes such a range.
        {
            for declaration in &declarations {
                let (Declaration::Trait { name, .. } | Declaration::Record { name, .. } | Declaration::Sum { name, .. } | Declaration::Alias { name, .. }) = declaration else { continue };
                let bare = name.split('@').next().unwrap_or(name);
                let at = || parser.declared.get(name).map_or(0..0, |(_, at, _)| at.clone());
                if matches!(bare, "Iterator" | "LendingIterator" | "IntoIterator" | "Walk" | "WalkMut" | "StableDeref") {
                    return Err(Diagnostic::new("W0401", at(), format!("`{bare}` is the language's trait, which `for` walks by: give this declaration another name")));
                }
                if bare == OPTION {
                    return Err(Diagnostic::new("W0401", at(), "`Option` is the language's type, `Some(T)` or `None`, in every file with no import (`import option` gives its methods): remove this declaration, or give it another name"));
                }
                if matches!(bare, RANGE | RANGE_INCLUSIVE) && let Some(at) = &parser.ranges {
                    return Err(Diagnostic::new("W0401", at.clone(), format!("a range written as a value is the language's `{bare}`, and this program declares a `{bare}` of its own: rename that type, or count with `for i in a..b`")));
                }
            }
            let iterator = !parser.generators.is_empty() || parser.ranges.is_some() || names("Iterator") || names("LendingIterator") || names("IntoIterator");
            // `Option` is what `Iterator.next` answers, so it is the language's too: the type
            // here, its methods in `library/wasm-option.wy`.
            if iterator || names(OPTION) {
                // Its type parameter has a name no source spells: a program's own `T`, type or
                // variant, takes nothing from it.
                let item = "#T".to_string();
                declarations.push(Declaration::Sum { name: OPTION.into(), lifetimes: Vec::new(), generics: vec![item.clone()],
                    variants: vec![("Some".into(), Some(Type::Named(item, Vec::new()))), ("None".into(), None)], span: 0..0, module: 0 });
                language.insert(OPTION.into());
            }
            if iterator {
                text.push_str("pub trait Iterator:\n    type Item: Any\n    fn next(self: &mut Self) -> Option<Self.Item>\n\n");
                language.extend(["Iterator", "Iterator.next"].map(String::from));
                // A sequence whose items borrow from the sequence itself: a generator that holds
                // an owner and yields references into it (docs/wasm-iteration.md).
                text.push_str("pub trait LendingIterator:\n    type Item<'a>: Any where Self: 'a\n    fn next<'a>(self: &'a mut Self) -> Option<Self.Item<'a>>\n\n");
                language.extend(["LendingIterator", "LendingIterator.next"].map(String::from));
            }
            // What a container is taken as by `for item in move c`: the sequence of its items.
            if names("IntoIterator") {
                text.push_str("pub trait IntoIterator:\n    type Iter: Any\n    fn into_iter(self: Self) -> Self.Iter\n\n");
                language.extend(["IntoIterator", "IntoIterator.into_iter"].map(String::from));
            }
            // `StableDeref`: an owner whose heap contents stay where they are when it moves
            // (OWNERSHIP-DESIGN §8); the library implements it for `String` and `Vec`.
            if names("StableDeref") {
                text.push_str("pub trait StableDeref\n\n");
                language.insert("StableDeref".to_string());
            }
            if names("Walk") {
                text.push_str("pub trait Walk:\n    type Item: Any\n    fn at(self: &Self, index: U64) -> Result<&Self.Item, U64>\n\n");
                language.extend(["Walk", "Walk.at"].map(String::from));
            }
            if names("WalkMut") {
                text.push_str("pub trait WalkMut:\n    type Item: Any\n    fn at_mut(self: &mut Self, index: U64) -> Result<&mut Self.Item, U64>\n\n");
                language.extend(["WalkMut", "WalkMut.at_mut"].map(String::from));
            }
            if parser.ranges.is_some() {
                text.push_str(include_str!("parser/range.wy"));
                language.extend([RANGE, RANGE_INCLUSIVE].map(String::from));
                for ty in [RANGE, RANGE_INCLUSIVE] { language.insert(format!("{ty}.next")); }
            }
        }
        // A generator's own `Discard` (generator.rs) and a closure's (closure.rs) are the
        // language's trait's, in a program that carries it.
        if declares || !wanted {
            declarations.retain(|d| !matches!(d, Declaration::Impl { implements: Some(implements), target: Type::Named(target, _), .. } if implements == "Discard" && (target.starts_with("Closure#") || parser.generators.iter().any(|(name, _)| name == target))));
        }
        if !declares && wanted {
            text.push_str("pub trait Discard:\n    fn discard(self: Self)\n\n");
            // A value that owns nothing is discarded by doing nothing, so it can sit beside owners.
            let text_type = declarations.iter().any(|d| matches!(d, Declaration::Record { name, .. } if name == text_literal::TYPE));
            for plain in ["U64", "Bool", "U8", "U16", "U32", "F64"].into_iter().chain(text_type.then_some(text_literal::TYPE)) {
                text.push_str(&format!("impl Discard for {plain}:\n    const fn discard(self: {plain}):\n        return\n\n"));
            }
            // So is a range, which is two numbers: a sequence that must say how it ends
            // (`I: Any + Iterator + Discard`) may be one.
            if parser.ranges.is_some() {
                for plain in [RANGE, RANGE_INCLUSIVE] { text.push_str(&format!("impl Discard for {plain}:\n    fn discard(self: {plain}):\n        return\n\n")); }
            }
            // So is the unit value: `Result<(), E>` is then discarded as any other `Result` is.
            // So is a reference: what it points at is its owner's to discard.
            for (parameters, reference) in [("<T: Any>", "&T"), ("<T: Any>", "&mut T"), ("", "&str")] { text.push_str(&format!("impl{parameters} Discard for {reference}:\n    const fn discard(self: {reference}):\n        return\n\n")); }
            text.push_str("impl Discard for ():\n    const fn discard(self: ()):\n        return\n\n");
            text.push_str("impl<T: Any + Discard, E: Any + Discard> Discard for Result<T, E>:\n    fn discard(self: Result<T, E>):\n        match self:\n            Ok(item):\n                item.discard()\n            Err(error):\n                error.discard()\n\n");
        }
        // An anonymous record is discarded as a declared one that derives it is: field by field.
        if !declares && wanted {
            for shape in &parser.shapes {
                let Some(source) = derive::shape_discard(shape) else { continue };
                text.push_str(&source);
                language.insert(format!("{}.discard", crate::ast::shape_name(shape.iter().map(String::as_str))));
            }
        }
        // `From<E>` is the language's too: `?` makes the function's error of the one it met
        // through `impl From<E> for F`. Only a program that names it carries it.
        let converts = names("From");
        let from_declared = parser.declared.contains_key("From") || declarations.iter().any(|d| matches!(d, Declaration::Trait { name, .. } if name == "From"));
        if converts && !from_declared {
            text.push_str("pub trait From<E>:\n    fn from(value: E) -> Self\n\n");
            language.insert("From".into());
            language.insert("From.from".into());
        }
        // `memory.exchange` of two values that hold references is a call of this function, whose
        // signature ties what each may hold (check/calls.rs). Asked of the library's names too, as
        // the rest here is: a program then has the declarations its packaged library was checked with.
        if names("exchange") {
            text.push_str(&format!("fn {EXCHANGED_WRITTEN}<T: Any>(left: &mut T, right: &mut T):\n    memory.exchange(left, right)\n\n"));
            language.insert(EXCHANGED.into());
        }
        if !text.is_empty() {
            let mut written = Parser::written(lex(&text)?, modules);
            while !written.at(&Kind::End) {
                let mut declaration = written.declaration()?;
                if let Declaration::Function(f) = &mut declaration && f.name == EXCHANGED_WRITTEN { f.name = EXCHANGED.into(); f.public = true; }
                if let Declaration::Impl { methods, .. } = &mut declaration { for (m, _) in methods { m.public = true; } }
                declarations.push(declaration);
            }
        }
        language.insert("Discard".into());
        language.insert("Discard.discard".into());
        language.insert("Vec.discard".into());
    }
    grants::desugar(&mut declarations, &parser.grantable, modules)?;
    // The call-once trait is always there: the tasks library takes work as `W: once fn() -> ()`.
    let mut arities = parser.call_arities.clone();
    arities.insert(closure::ONCE);

    let call_traits = closure::call_traits(&arities, modules)?;
    for declaration in &call_traits {
        if let Declaration::Trait { name, methods, .. } = declaration {
            language.insert(name.clone());
            for (method, _) in methods { language.insert(format!("{name}.{}", method.name)); }
        }
    }
    declarations.extend(call_traits);
    // The file each type, trait and capability is declared in (`pub` or not): what a bare name
    // may mean is decided by the files, never by the name being the only one of its spelling.
    let mut type_homes: std::collections::BTreeMap<String, (u32, usize)> = Default::default();
    for declaration in &declarations {
        match declaration {
            Declaration::Record { name, module, span, .. } => { type_homes.insert(name.clone(), (*module, span.start)); }
            Declaration::Alias { name, .. } | Declaration::Trait { name, .. } | Declaration::Sum { name, .. } => {
                if let Some((home, at, _)) = parser.declared.get(name) { type_homes.entry(name.clone()).or_insert((*home, at.start)); }
            }
            _ => {}
        }
    }
    // Each file's package, as a number files of one package share (bundling says whose each
    // imported file is): files joined by relative imports are one package, the standard
    // library's files are one, and a package's first file starts its own.
    let count = modules.len().max(1);
    let mut package: Vec<u32> = (0..=count as u32).collect();
    fn root(package: &mut [u32], mut at: u32) -> u32 { while package[at as usize] != at { package[at as usize] = package[package[at as usize] as usize]; at = package[at as usize]; } at }
    for ((from, _, to), kind) in parser.imports.iter().zip(&parser.import_kinds) {
        if *from as usize >= count || *to as usize >= count { continue; }
        let (a, b) = match kind { 0 => (*from, *to), 1 => (count as u32, *to), _ => continue };
        let (a, b) = (root(&mut package, a), root(&mut package, b));
        if a != b { package[a.max(b) as usize] = a.min(b); }
    }
    let standard = root(&mut package, count as u32);
    let packages: Vec<(u32, bool)> = (0..count as u32).map(|file| { let r = root(&mut package, file); (r, r == standard) }).collect();
    // `StableDeref` says an owner's heap contents stay where they are when it moves, which a
    // record's `'self.field` borrows rest on: only the standard library says it, of `String` and
    // `Vec` (`Box` is the language's own). A file imported by path counts when its text is, line
    // for line, a file the compiler ships. A text read with no bundle (the compiler's own tests of
    // the library's text) has no files to tell apart, as `Reach::near` has none.
    for declaration in declarations.iter().filter(|_| !modules.is_empty()) {
        let Declaration::Impl { implements: Some(name), span, .. } = declaration else { continue };
        if name != "StableDeref" { continue; }
        let file = modules.partition_point(|first| *first <= span.start).saturating_sub(1);
        if packages.get(file).is_some_and(|p| p.1) { continue; }
        let (start, end) = (modules.get(file).copied().unwrap_or(0), modules.get(file + 1).copied().unwrap_or(source.len()));
        if source.get(start..end).is_some_and(crate::compiler::shipped_text) { continue; }
        return Err(Diagnostic::new("W0401", span.clone(), "`StableDeref` is implemented only in the standard library: a borrow of a record's own field rests on it, and it is a fact about where a type keeps its contents that no program states for itself (docs/library-stable-deref.md)"));
    }
    if let (Some(saved), Some(cache)) = (pending, cache) {
        cache.library = None;
        cache.source = Some(saved);
    }
    // Keep the markers in the parser checkpoint. Extract their renamed
    // targets here so fresh and resumed parses use the same type restrictions.
    let mut type_limits = Vec::new();
    declarations.retain(|d| {
        if let Declaration::Impl { implements: Some(name), target: Type::Named(target, _), span, .. } = d {
            let limit = match name.as_str() {
                IMMOVABLE => return false,
                LOCAL => TypeLimit::Local,
                EXCLUSIVE => TypeLimit::Exclusive,
                NO_COPY => TypeLimit::NoCopy,
                _ => return true,
            };
            type_limits.push((target.clone(), limit, span.clone()));
            return false;
        }
        true
    });
    let program = Program { default_scopes: Vec::new(), signature_equations: Default::default(), declared_traits: Vec::new(), data_bounds: std::mem::take(&mut parser.data_bounds), view_uses: parser.view_uses.take().map(|v| v.entries).unwrap_or_default(), type_limits, immovable: std::mem::take(&mut parser.immovable), unmoved: std::mem::take(&mut parser.unmoved), pointer_width: target.pointer_width(), text_literals: parser.texts, type_uses: std::mem::take(&mut parser.uses), type_homes, packages, language, starts: modules.to_vec(), test_cases, test_reporter: None, test_members: members.clone(), test_edges: Default::default(), test_adapter: None, coverage_modules: Default::default(), proof_views:Default::default(), declarations, derived: parser.derived, implements: Vec::new(), private: parser.private, imports: parser.imports, capabilities: parser.capabilities, grantable: parser.grantable, generators: parser.generators, inline_generators: parser.inline_generators, key_roots: Vec::new(), deferred_generators: parser.deferred };
    #[cfg(test)]
    if reused || from_library {
        let fresh = parse_target_inner(original_source, modules, members, test_entry, production_entry, target, None, None)?;
        assert_eq!(program, fresh, "parser checkpoint changed the AST");
    }
    Ok(program)
}

#[derive(Default)]
pub(crate) struct Prefix {
    source: Option<Box<ParserCheckpoint>>,
    library: Option<Box<library::Resident>>,
}

pub(crate) fn parse_imports(source: &str, modules: &[usize], target: Target, checkpoint: Option<&mut Prefix>,
    library: Option<&crate::compiler::standard::Library>) -> Result<Program, Diagnostic> {
    if checkpoint.is_some() {
        return parse_target_inner(source,modules,&Default::default(),None,None,target,checkpoint,library);
    }
    let mut cache = (cfg!(test) || crate::compiler::resident_analysis_active()).then(|| PARSER_CHECKPOINT.take());
    let parsed = parse_target_inner(source,modules,&Default::default(),None,None,target,cache.as_mut(),library);
    if let Some(cache) = cache { PARSER_CHECKPOINT.set(cache); }
    parsed
}

impl Prefix {

    /// Copy what is saved now, while nothing waits, for the next `parse` to take.
    pub(crate) fn copy(&mut self) {
        if let Some(resident) = &mut self.library { resident.prepare(); }
        if let Some(saved) = &mut self.source && saved.copy.is_none() {
            saved.copy = Some((saved.state.clone(), saved.declarations.clone()));
        }
    }
}

mod checkpoint;
pub(crate) mod library;

struct ParserCheckpoint {
    target: Target,
    end: usize,
    prefix: checkpoint::Tokens,
    state: Parser,
    declarations: Vec<Declaration>,
    /// A copy of both made between requests (`Prefix::copy`), for the next one to take.
    copy: Option<(Parser, Vec<Declaration>)>,
}

thread_local! {
    static PARSER_CHECKPOINT: std::cell::Cell<Prefix> = const { std::cell::Cell::new(Prefix{source:None, library:None}) };
}

#[derive(Clone)]
#[derive(witchy_library_image::Image)]
struct Parser {
    /// The `nosuspend:` blocks of the function being parsed, as source ranges.
    quiet: Vec<(usize, usize)>,
    token_reads: std::cell::Cell<Option<usize>>,
    tokens: Vec<Token>,
    cursor: usize,
    depth: usize,
    /// An upper bound on how deep the expression being read is as a tree: what `expression`
    /// has read below the one it is in, and that one's own operators so far (expression.rs).
    expression_depth: usize,
    /// The different text literals met so far, in source order.
    texts: Vec<String>,
    modules: Vec<usize>,
    /// Module constants by name, each already its value.
    constants: std::collections::BTreeMap<String, Expression>,
    /// Types, traits and variants declared without `pub`, with the file of each.
    private: std::collections::BTreeMap<String, u32>,
    /// Every top-level name declared so far, with its file and position, and whether it is a
    /// private function: those may share a name across files.
    declared: std::collections::BTreeMap<String, (u32, std::ops::Range<usize>, bool)>,
    /// Each name written where a type or trait goes, and where: checked against `private`
    /// once every file is read. Type parameters in scope are not recorded.
    uses: Vec<(String, std::ops::Range<usize>)>,
    /// The type parameters of the declaration being read.
    generic_scope: Vec<String>,
    // Indexed by binder position, true for sums and false for records.
    row_kinds: Vec<Option<bool>>,
    /// The lifetime parameters in scope where a type is read: the declaration's, its impl's,
    /// and a `for<'a>`'s.
    lifetime_scope: Vec<String>,
    /// Parsing a record's field types: `'self.field` may be written (OWNERSHIP-DESIGN §8).
    self_fields: bool,
    /// `impl !Move for Name`: the records declared immovable, with where (OWNERSHIP-DESIGN §8,
    /// case 3).
    immovable: Vec<(String, std::ops::Range<usize>, usize)>,
    /// `type Links<T: ?Move>`: each record's type parameters that may be given a `!Move` type.
    unmoved: Vec<(String, usize)>,
    data_bounds: Vec<DataBounds>,
    view_uses: Option<Box<Views>>,
    /// What each file imports so far: (importing file, the name it qualifies by, imported file).
    imports: Vec<(u32, String, u32)>,
    /// For each of `imports`, whose the imported file is: 0 the importer's package's, 1 the
    /// standard library's, 2 another package's first file.
    import_kinds: Vec<u8>,
    /// Each variant of a sum, with the file declaring the sum and whether it is `pub`.
    variants: std::collections::BTreeMap<String, (u32, bool)>,
    /// The types declared with `capability X from U`.
    capabilities: Vec<String>,
    /// Inside a `gen fn`, where `yield` is a statement.
    generator: bool,
    /// Declarations a declaration brought with it (a `gen fn`'s record and methods).
    extra: Vec<Declaration>,
    /// Reading a function's parameter's type, where `impl Trait` may be written.
    impl_parameters: bool,
    /// Each plain function's result type when it is a number, a Bool or an F64, found before
    /// parsing (`results`): what `let x = f(...)` shows a closure or a generator. A name
    /// declared twice maps to None.
    results: std::collections::BTreeMap<String, Option<Type>>,
    /// Private type names several files declare: each file's is `Name@file` (private_types.rs).
    shared_private: private_types::Shared,
    /// Renames the code a derive recipe writes as its own file's code is renamed.
    renamer: private_types::Renamer,
    /// Each derive's expansion, for the checker's authority rules (`ast::Derived`).
    derived: Vec<Derived>,
    /// `grantable capability` names (grants.rs).
    grantable: Vec<String>,
    /// The records `gen fn`s became, and where (generator.rs).
    generators: Vec<(String, std::ops::Range<usize>)>,
    /// `gen fn`s as written, that a `for` may run in place (`Program::inline_generators`).
    inline_generators: std::collections::BTreeMap<String, Vec<Function>>,
    /// Where a range is first written as a value (`sum(0..n)`): the language's `Range` is then
    /// in the program (`ranges`).
    ranges: Option<std::ops::Range<usize>>,
    /// Closures (closure.rs): whether a function type may be parsed here (a parameter's type),
    /// the current function's parameters and locals that are called as functions, its
    /// bindings with their types (what a closure may capture), and the call traits used.
    fn_types: bool,
    /// Each with the indentation level it was bound at: a dedent past it drops it (`take`).
    fn_locals: Vec<(String, usize)>,
    /// The fields a method's view receiver lends (`self: Self { &mut count }`), with whether
    /// each is mutable, while its body is parsed: `self.count` is that field's parameter.
    pub(super) view: Vec<(String, bool)>,
    scope_types: Vec<LocalType>,
    indent: usize,
    /// Each closure's record, with its parameter types and result type (`returned` checks a
    /// declared `-> fn(...) -> R` against it).
    closure_shapes: std::collections::BTreeMap<String, Vec<Type>>,
    /// Each closure's record that has type parameters, with them: the type parameters of the
    /// function it is written in that it names (closure.rs).
    closure_generics: std::collections::BTreeMap<String, Vec<String>>,
    /// Each type parameter declared with bounds so far, latest last: whether it is `Any`, and
    /// the traits it must implement. Read for the names in `generic_scope` by a closure, which
    /// is generic over those it names.
    generic_bounds: Vec<(String, bool, Vec<String>)>,
    /// Premises in scope for a closure in the current impl and function.
    generic_predicates: Vec<(Type, Vec<String>)>,
    call_arities: std::collections::BTreeSet<usize>,
    /// Each record without type parameters parsed so far, with its fields' types: names bound by
    /// taking one apart (`let Reader(socket, buffer) = reader`) have those types, so a
    /// closure may capture them.
    record_fields: std::collections::BTreeMap<String, Vec<Type>>,
    /// The derive recipes the bundled files declare, by (file, name) (parser/recipe.rs).
    recipes: std::collections::BTreeMap<(u32, String), recipe::Recipe>,
    /// Interpolations written so far, so two at one span (a recipe's expansion carries its
    /// type's span on every token) get different record names.
    formats: usize,
    /// The anonymous record shapes written (a tuple's positions, a `.{...}`'s labels, in the
    /// order a type keeps them): each takes `Discard` from an impl the compiler writes.
    shapes: std::collections::BTreeSet<Vec<String>>,
    /// The `gen fn`s lowered after their bodies are checked (`Program::deferred_generators`).
    deferred: Vec<DeferredGenerator>,
}

/// A binding visible to a closure. The position also identifies which
/// binding to ask for across shadowing and the two parsing passes.
#[derive(Clone, witchy_library_image::Image)]
struct LocalType {
    name: String,
    ty: Option<Type>,
    level: usize,
    at: usize,
    integer: bool,
}

impl Parser {
    /// A name bound here, in scope at `level`, with its type if that is written or evident. A
    /// closure that captures one without asks the checker for it (closure.rs, `Asking`).
    fn bound(&mut self, name: &str, ty: Option<Type>, level: usize) {
        self.remember(name, ty, level, false);
    }

    fn initializer_type(&mut self, name: &str, ty: Option<&Type>, value: &Expr, level: usize) {
        let integer = ty.is_none() && matches!(value.kind, Expression::Integer(_));
        let known = ty.cloned().or_else(|| self.evident(value));
        self.remember(name, known, level, integer);
    }

    fn remember(&mut self, name: &str, ty: Option<Type>, level: usize, integer: bool) {
        let at = self.tokens.get(self.cursor).map_or(0, |t| t.span.start);
        let ty = ty.or_else(|| closure::told(at, name));
        self.scope_types.push(LocalType { name: name.to_owned(), ty, level, at, integer });
    }
    /// What a pattern binds, for the block after it.
    fn opened(&mut self, pattern: &Pattern) {
        for name in pattern.binding.iter().chain(&pattern.open) { self.bound(name.strip_prefix("mut ").unwrap_or(name), None, self.indent + 1); }
        if let Some(inner) = &pattern.nested { self.opened(inner); }
    }
    /// Notes an anonymous record's shape: its labels, in the order a type keeps them.
    fn shape(&mut self, labels: impl Iterator<Item = String>) {
        let mut labels: Vec<String> = labels.collect();
        labels.sort();
        if !self.shapes.contains(&labels) { self.shapes.insert(labels); }
    }
    /// A parser over tokens the compiler wrote itself (text literals, grants.rs).
    fn written(tokens: Vec<Token>, modules: &[usize]) -> Parser {
        Parser { row_kinds: Vec::new(), tokens, cursor: 0, depth: 0, expression_depth: 0, texts: Vec::new(), modules: modules.to_vec(), constants: Default::default(), private: Default::default(), declared: Default::default(), uses: Vec::new(), generic_scope: Vec::new(), lifetime_scope: Vec::new(), self_fields: false, immovable: Vec::new(), unmoved: Vec::new(), data_bounds: Vec::new(), view_uses: None, imports: Vec::new(), import_kinds: Vec::new(), variants: Default::default(), capabilities: Vec::new(), generator: false, extra: Vec::new(), shared_private: Default::default(), renamer: Default::default(), derived: Vec::new(), grantable: Vec::new(), generators: Vec::new(), inline_generators: Default::default(), ranges: None, fn_types: false, fn_locals: Vec::new(), scope_types: Vec::new(), call_arities: Default::default(), indent: 0, closure_shapes: Default::default(), closure_generics: Default::default(), generic_bounds: Vec::new(), generic_predicates: Vec::new(), view: Vec::new(), quiet: Vec::new(), token_reads: Default::default(), record_fields: Default::default(), impl_parameters: false, results: Default::default(), recipes: Default::default(), formats: 0, shapes: Default::default(), deferred: Vec::new() }
    }
}

impl Parser {
    fn nested<T>(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<T, Diagnostic>,
    ) -> Result<T, Diagnostic> {
        if self.depth >= 128 {
            return Err(Diagnostic::new(
                "W0102",
                self.token().span.clone(),
                "syntax nesting limit exceeded",
            ));
        }
        self.depth += 1;
        let result = work(self);
        self.depth -= 1;
        result
    }
    fn token(&self) -> &Token {
        &self.read_token(self.cursor)
    }
    fn note_token_read(&self, end: usize) {
        if let Some(previous) = self.token_reads.get() {
            self.token_reads.set(Some(previous.max(end)));
        }
    }
    // An in-place token rewrite makes the original lookup key unavailable.
    fn invalidate_checkpoint(&self) {
        self.note_token_read(usize::MAX);
    }
    fn read_token(&self, index: usize) -> &Token {
        self.note_token_read(index + 1);
        &self.tokens[index]
    }
    fn peek_token(&self, index: usize) -> Option<&Token> {
        self.note_token_read(index + 1);
        self.tokens.get(index)
    }
    fn at(&self, kind: &Kind) -> bool {
        self.token().kind == *kind
    }
    /// Moves past the current token and returns it (not a copy: most callers only move on).
    fn take(&mut self) -> &Token {
        let at = self.cursor;
        // What a block bound is out of a closure's reach once the block ends, whatever kind
        // of block it was (found by an adversarial review: a sibling block's name was captured).
        match self.read_token(at).kind {
            Kind::End => {}
            Kind::Indent => { self.cursor += 1; self.indent += 1 }
            Kind::Dedent => {
                self.cursor += 1;
                self.indent = self.indent.saturating_sub(1);
                let level = self.indent;
                self.scope_types.retain(|local| local.level <= level);
                self.fn_locals.retain(|(_, at)| *at <= level);
            }
            _ => self.cursor += 1,
        }
        &self.read_token(at)
    }
    fn error(&self, message: impl Into<std::borrow::Cow<'static, str>>) -> Diagnostic {
        Diagnostic::new("W0100", self.token().span.clone(), message)
    }
    fn eat(&mut self, kind: &Kind) -> bool {
        if self.at(kind) {
            self.take();
            true
        } else {
            false
        }
    }
    fn symbol(&mut self, s: &'static str) -> bool {
        // One to three bytes: compared here, with no call.
        let here = matches!(self.token().kind, Kind::Symbol(at) if at.len() == s.len() && at.bytes().eq(s.bytes()));
        if here { self.take(); }
        here
    }
    fn expect(&mut self, kind: Kind) -> Result<(), Diagnostic> {
        if self.eat(&kind) {
            Ok(())
        } else {
            // Say what was wanted: the rule's words, then the token.
            let wanted = match &kind {
                Kind::Symbol(":") => "unexpected token: expected `:` here; a line that opens a block (`if`, `for`, `while`, `match`, `fn`, `type`) ends with `:`".to_string(),
                Kind::Symbol(s) => format!("unexpected token: expected `{s}` here"),
                // What follows a complete expression (the third most common refusal of mutated programs).
                Kind::Newline => {
                    let found = match &self.token().kind {
                        Kind::Name(name) => format!("`{name}`"),
                        Kind::Integer(n) => format!("the number `{n}`"),
                        Kind::Float(_) | Kind::Duration(_) => "a number".to_string(),
                        Kind::Text(_) => "a text literal".to_string(),
                        Kind::Symbol(symbol) => format!("`{symbol}`"),
                        _ => String::new(),
                    };
                    if found.is_empty() { "unexpected token: expected the end of the line here".to_string() }
                    else { format!("unexpected token: expected the end of the line here, and found {found} after a complete expression: two values need an operator between them, and each statement is a line of its own") }
                }
                Kind::Indent => "unexpected token: expected an indented block on the next line: the line above ends with `:`, so what it opens is written under it, four spaces further in (a block with nothing to do holds `()`)".to_string(),
                _ => "unexpected token".to_string(),
            };
            Err(self.error(wanted))
        }
    }
    /// A name a pattern binds: `mut name` makes it a variable (`Ok(mut items)`), which is
    /// written out as a `let mut` of what the pattern held (compiler/using.rs).
    fn binder(&mut self) -> Result<String, Diagnostic> {
        if matches!(&self.token().kind, Kind::Name(word) if word == "mut") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(_))) {
            self.take();
            return Ok(format!("mut {}", self.name()?));
        }
        self.name()
    }
    fn name(&mut self) -> Result<String, Diagnostic> {
        if let Kind::Name(name) = &self.token().kind {
            let name = name.clone();
            self.take();
            Ok(name)
        } else {
            let found = match &self.token().kind {
                Kind::Symbol(s) => format!("`{s}`"),
                Kind::Integer(_) | Kind::Float(_) | Kind::Duration(_) => "a number".to_string(),
                Kind::Text(_) => "a text literal".to_string(),
                Kind::Lifetime(name) => format!("the lifetime `{name}`"),
                Kind::Newline | Kind::End => "the end of the line".to_string(),
                Kind::Indent | Kind::Dedent => "a change of indentation".to_string(),
                Kind::Reserved(word) => format!("the reserved keyword `{word}`"),
                Kind::Brand => "`brand`".to_string(),
                Kind::Name(_) => unreachable!("a name is taken above"),
            };
            Err(self.error(format!("expected a name, found {found}")))
        }
    }
    fn keyword(&mut self, name: &str) -> bool {
        if matches!(&self.token().kind, Kind::Name(n) if n == name) {
            self.take();
            true
        } else {
            false
        }
    }
    fn parameters<T>(
        &mut self,
        end: &'static str,
        mut item: impl FnMut(&mut Self) -> Result<T, Diagnostic>,
    ) -> Result<Vec<T>, Diagnostic> {
        let mut items = Vec::new();
        if !self.symbol(end) {
            loop {
                items.push(item(self)?);
                if self.symbol(end) {
                    break;
                }
                self.expect(Kind::Symbol(","))?;
                if self.symbol(end) {
                    break;
                }
            }
        }
        Ok(items)
    }
    /// `<'a, T>` after a type's or a trait's name: its lifetime parameters, then its type
    /// parameters.
    fn generics(&mut self) -> Result<(Vec<String>, Vec<String>), Diagnostic> {
        if self.symbol("<") {
            let mut lifetimes = Vec::new();
            let mut names = Vec::new();
            let items = self.parameters(">", |parser| {
                if let Kind::Lifetime(lifetime) = parser.token().kind.clone() {
                    let at = parser.take().span.clone();
                    if !names.is_empty() { return Err(Diagnostic::new("W0100", at, "lifetime parameters come before type parameters: `<'a, T>`")); }
                    parser.declare_lifetime(&lifetime, &lifetimes, &at)?;
                    if matches!(parser.token().kind, Kind::Symbol(":")) {
                        return Err(Diagnostic::new("W0100", parser.token().span.clone(), format!("a type's lifetime parameters are names (`<{lifetime}>`): bounds go on the functions that use it")));
                    }
                    lifetimes.push(lifetime);
                    return Ok(());
                }
                let name = parser.name()?;
                if matches!(parser.token().kind, Kind::Symbol(":")) {
                    return Err(parser.error("this declaration takes parameter names without bounds"));
                }
                names.push(name);
                Ok(())
            })?;
            drop(items);
            self.generic_scope.extend(names.iter().cloned());
            self.lifetime_scope.extend(lifetimes.iter().cloned());
            Ok((lifetimes, names))
        } else {
            Ok((Vec::new(), Vec::new()))
        }
    }
    fn associated_parameters(&mut self, at: &std::ops::Range<usize>) -> Result<(Vec<String>, Vec<(String, FamilyKind)>), Diagnostic> {
        if !self.symbol("<") { return Ok(Default::default()); }
        let mut regions = Vec::new();
        let mut params = Vec::new();
        self.parameters(">", |parser| {
            if let Kind::Lifetime(l) = parser.token().kind.clone() {
                if !params.is_empty() { return Err(parser.error("lifetime parameters come first")); }
                parser.declare_lifetime(&l, &regions, at)?;
                parser.take();
                regions.push(l);
                return Ok(());
            }
            let constant = parser.keyword("Witchy#FamilyConst");
            let name = parser.name()?;
            if parser.generic_scope.contains(&name) || params.iter().any(|(n,_)| n == &name) || name == "Self" {
                return Err(parser.error("a family parameter must have a fresh name"));
            }
            let kind = if constant {
                parser.expect(Kind::Symbol(":"))?;
                if parser.keyword("U64") { FamilyKind::Length }
                else if parser.keyword("Bool") { FamilyKind::Flag }
                else { return Err(parser.error("a family constant has kind U64 or Bool")); }
            } else if parser.symbol(":") {
                if !parser.keyword("Any") { return Err(parser.error("a family parameter takes a kind, without extra impl requirements")); }
                FamilyKind::Any
            } else { FamilyKind::Copy };
            params.push((name,kind));
            Ok(())
        })?;
        Ok((regions,params))
    }
    /// A lifetime parameter declared here: not `'_` or `'static`, and not twice in one list or
    /// over one already in scope (an impl's, in its method).
    fn declare_lifetime(&self, name: &str, listed: &[String], at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
        if name == "'_" || name == "'static" || name == "'self" || name.starts_with("'self.") { return Err(Diagnostic::new("W0100", at.clone(), format!("invalid lifetime parameter name: `{name}` is the language's own lifetime: name the parameter another way (`'a`)"))); }
        if listed.iter().any(|l| l == name) { return Err(Diagnostic::new("W0100", at.clone(), format!("the lifetime name `{name}` is declared twice in the same list"))); }
        if self.lifetime_scope.iter().any(|l| l == name) { return Err(Diagnostic::new("W0100", at.clone(), format!("the lifetime name `{name}` shadows a lifetime name that is already in scope (the impl's): give this one another name"))); }
        Ok(())
    }
    /// A lifetime used in a type: `'_`, `'static`, or one in scope.
    fn used_lifetime(&self, name: &str, at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
        if name == "'_" || name == "'static" || self.lifetime_scope.iter().any(|l| l == name) { return Ok(()); }
        // `'self.text` is the record's own: a field's type names it, nothing else does.
        if let Some(field) = name.strip_prefix("'self.") {
            if self.self_fields { return Ok(()); }
            return Err(Diagnostic::new("W0100", at.clone(), format!("`{name}` is the lifetime of what the field `{field}` of the record being declared owns on the heap: it is written only in the type of another field of that record (`words: Vec<&'self.{field} str>`)")));
        }
        if name == "'self" { return Err(Diagnostic::new("W0100", at.clone(), "`'self` alone names nothing: `'self.field` is the lifetime of what a sibling field owns on the heap, written in a record field's type (`words: Vec<&'self.text str>`)")); }
        Err(Diagnostic::new("W0100", at.clone(), format!("use of undeclared lifetime name `{name}`: declare it first among the function's, the impl's or the type's parameters (`<{name}>`)")))
    }
    /// `type Any`: the names the language reads in a bound are not declared.
    fn language_name(name: &str, what: &str, span: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
        let means = match name {
            "Any" => "for a kind of type parameter (`T: Any`)",
            "Brand" | "Fresh" => "for a bound of a branded type parameter",
            "Self" => "for the implementing type",
            _ => return Ok(()),
        };
        Err(Diagnostic::new("W0401", span.clone(), format!("`{name}` is the language's name {means}: give this {what} another name")))
    }
    /// A name in a place only a type or trait can be: remembered for the privacy check.
    fn type_use(&mut self, name: &str, span: std::ops::Range<usize>) {
        if name != "Self" && !self.generic_scope.iter().any(|g| g == name) { self.uses.push((name.to_string(), span)); }
    }
    /// `<T, U: Any>`: names, and which are declared `Any`.
    /// `<T, U: Any + Eq>`: names, which are `Any`, and the traits each must implement.
    /// And `<'a, 'b: 'a, T: 'a + Eq>`: lifetime parameters first, with what each outlives, and
    /// the lifetimes a type parameter outlives (`lifetimes`).
    fn bounded_generics(&mut self, lifetimes: &mut Lifetimes) -> Result<(Vec<String>, Vec<bool>, Vec<Vec<String>>, Vec<bool>), Diagnostic> {
        self.generic_list(lifetimes, None)
    }
    fn generic_list(&mut self, lifetimes: &mut Lifetimes, mut defaults: Option<&mut Vec<Type>>) -> Result<(Vec<String>, Vec<bool>, Vec<Vec<String>>, Vec<bool>), Diagnostic> {
        if !self.symbol("<") { return Ok(Default::default()); }
        let mut typed = false;
        let parsed = self.parameters(">", |parser| {
            if let Kind::Lifetime(lifetime) = parser.token().kind.clone() {
                let at = parser.take().span.clone();
                if typed { return Err(Diagnostic::new("W0100", at, "lifetime parameters come before type parameters: `<'a, T>`")); }
                parser.declare_lifetime(&lifetime, &lifetimes.names[lifetimes.inherited..], &at)?;
                lifetimes.names.push(lifetime.clone());
                parser.lifetime_scope.push(lifetime.clone());
                // `'a: 'b + 'c`: `'a` outlives each.
                if parser.symbol(":") {
                    loop {
                        let at = parser.token().span.clone();
                        let Kind::Lifetime(shorter) = parser.token().kind.clone() else { return Err(parser.error(format!("a lifetime parameter is bounded by lifetimes: `{lifetime}: 'b`"))); };
                        parser.take();
                        if shorter == "'_" { return Err(Diagnostic::new("W0100", at, "`'_` names no lifetime a bound can speak of")); }
                        lifetimes.outlives.push((lifetime.clone(), shorter));
                        if !parser.symbol("+") { break; }
                    }
                }
                return Ok(None);
            }
            typed = true;
            if matches!(&parser.token().kind, Kind::Name(n) if n == "row")
                && matches!(parser.peek_token(parser.cursor+1).map(|t|&t.kind), Some(Kind::Name(_))) {
                parser.take();
                let variable = parser.name()?;
                let name = format!("Row#{variable}");
                if parser.generic_scope.contains(&variable) || parser.generic_scope.contains(&name) {
                    return Err(parser.error(format!("duplicate parameter `{variable}`")));
                }
                if defaults.as_ref().is_some_and(|list| !list.is_empty()) {
                    return Err(parser.error("only trailing parameters may have defaults"));
                }
                parser.row_kinds.resize(parser.generic_scope.len(), None);
                parser.row_kinds.push(None);
                parser.generic_scope.push(name.clone());
                return Ok(Some((name,true,Vec::new(),false)));
            }
            let name = parser.name()?;
            if !parser.row_kinds.is_empty() && parser.generic_scope.contains(&format!("Row#{name}")) {
                return Err(parser.error(format!("duplicate parameter `{name}`")));
            }
            parser.generic_scope.push(name.clone());
            let (mut any, mut traits) = (false, Vec::new());
            if parser.symbol(":") { parser.bound_list(&name, lifetimes, &mut any, &mut traits)?; }
            // `R: Read nosuspend`: no method of `R` called here may pause (docs/design-async.md).
            let quiet = parser.keyword("nosuspend");
            if let Some(list) = defaults.as_mut() {
                if parser.symbol("=") { list.push(parser.ty()?); }
                else if !list.is_empty() { return Err(parser.error("only trailing parameters may have defaults")); }
            }
            Ok(Some((name, any, traits, quiet)))
        })?;
        // A bound names lifetimes declared in the list, wherever in it.
        for (_, shorter) in lifetimes.outlives.iter().chain(&lifetimes.types) {
            if shorter != "'static" && !lifetimes.names.contains(shorter) && !self.lifetime_scope.contains(shorter) {
                return Err(self.error(format!("use of undeclared lifetime name `{shorter}`: declare it first among the parameters (`<{shorter}>`)")));
            }
        }
        let mut out: (Vec<String>, Vec<bool>, Vec<Vec<String>>, Vec<bool>) = Default::default();
        for (name, any, traits, quiet) in parsed.into_iter().flatten() { self.generic_bounds.push((name.clone(), any, traits.clone())); out.0.push(name); out.1.push(any); out.2.push(traits); out.3.push(quiet); }
        Ok(out)
    }
    /// What follows a type parameter's `:`, in its list or in a `where` clause: `Any`, traits,
    /// call traits, `?Move` and lifetimes, with `+` between.
    fn bound_list(&mut self, name: &str, lifetimes: &mut Lifetimes, any: &mut bool, traits: &mut Vec<String>) -> Result<(), Diagnostic> {
        loop {
            // `T: 'a`, `T: 'static`: what a value of `T` borrows outlives that lifetime.
            if let Kind::Lifetime(lifetime) = self.token().kind.clone() {
                let at = self.take().span.clone();
                if lifetime == "'_" { return Err(Diagnostic::new("W0100", at, "`'_` names no lifetime a bound can speak of")); }
                // `T: 'static`: a value of `T` borrows nothing, so generic code may keep it
                // past the call (a task's input): read as a kind of the parameter too.
                if lifetime == "'static" && !traits.iter().any(|t: &String| t == "'static") { traits.push(lifetime.clone()); }
                lifetimes.types.push((name.to_string(), lifetime));
                if !self.symbol("+") { break; }
                continue;
            }
            // A call trait: `W: Any + once fn(&T) -> R` (a scope's `spawn`), `F: fn(&mut T)
            // -> R nosuspend` (`Shared.update`). Kept as the text of the trait it is.
            if let Some(call) = self.call_spelling()? {
                let bound = call.render();
                if !traits.contains(&bound) { traits.push(bound); }
                if !self.symbol("+") { break; }
                continue;
            }
            // `T: ?Move`: `T` may be a `!Move` type (OWNERSHIP-DESIGN §8, case 3), kept as
            // the bound `?Move`, which no trait is named.
            if self.symbol("?") {
                let at = self.token().span.clone();
                if self.name()? != "Move" { return Err(Diagnostic::new("W0100", at, "`?` in a bound is written only as `?Move`: the parameter may be given a type that is `!Move`")); }
                if !traits.iter().any(|t: &String| t == "?Move") { traits.push("?Move".to_string()); }
                if !self.symbol("+") { break; }
                continue;
            }
            let at = self.token().span.clone();
            let bound = self.name()?;
            self.type_use(&bound, at);
            // `Equivalent<K>`: a trait with type arguments, kept as its text.
            // `Seq<Item = U64>`: after the trait's arguments, its associated types by name.
            let bound = if self.symbol("<") { Type::Named(bound, self.parameters(">", Self::bound_argument)?).render() } else { bound };
            if bound == "Any" { *any = true; } else if !traits.contains(&bound) { traits.push(bound); }
            if !self.symbol("+") { break; }
        }
        Ok(())
    }
    fn constant_test(&mut self, path: &str) -> Result<Option<String>, Diagnostic> {
        if let Kind::Symbol(op @ ("=" | "==" | "<" | ">" | "<=" | ">=")) = self.token().kind
            && match self.peek_token(self.cursor + 1).map(|t| &t.kind) {
                Some(Kind::Integer(_)) => true,
                Some(Kind::Name(n)) => n == "true" || n == "false",
                _ => false,
            } {
            self.take();
            let (kind,n) = match &self.take().kind {
                Kind::Integer(n) => ("U64",*n),
                Kind::Name(n) if (n=="true"||n=="false") && matches!(op,"="|"==") => ("Bool",u64::from(n=="true")),
                _ => return Err(self.error("an associated comparison needs a literal of the same kind")),
            };
            let range = match op {
                "="|"==" => Some((n,n)),
                "<=" => Some((0,n)),
                ">=" => Some((n,u64::MAX)),
                "<" => n.checked_sub(1).map(|end|(0,end)),
                ">" => n.checked_add(1).map(|start|(start,u64::MAX)),
                _ => None,
            };
            let Some((lo,hi))=range else {return Err(self.error("contradictory associated constant bound"))};
            return Ok(Some(format!("#test:{path}:{kind}:{lo}:{hi}")));
        }
        Ok(None)
    }
    /// `where T: Eq + Show, I.Item: Show, 'a: 'b`, after a function's result or an impl's
    /// type: more bounds for the type parameters declared there, each added to that
    /// parameter's own, so a clause is the bound written in the list. `I.Item: Show` bounds
    /// an associated type the parameter's bounds give, which the list cannot say: it is kept
    /// among the parameter's bounds as `.Item: Show` until its type parameter is made
    /// (methods.rs `project`).
    fn where_clauses(&mut self, generics: &[String], any: &mut [bool], bounds: &mut [Vec<String>], lifetimes: &mut Lifetimes, mut predicates: Option<&mut Vec<(Type, Vec<String>)>>) -> Result<usize, Diagnostic> {
        // Return the first parameter slot with a direct requirement.
        // Only the leading trait slots can narrow a provided receiver.
        let mut first = generics.len();
        loop {
            let at = self.token().span.clone();
            if matches!(&self.token().kind, Kind::Name(name) if name == "for") && matches!(self.peek_token(self.cursor+1).map(|t| &t.kind), Some(Kind::Symbol("<"))) {
                let outer = self.lifetime_scope.len();
                self.for_lifetimes()?;
                let receiver = self.ty()?;
                let mut used = Vec::new();
                receiver.lifetimes_written(&mut used);
                let fresh = &self.lifetime_scope[outer..];
                if fresh.is_empty() || used != fresh {
                    return Err(self.error("a higher-ranked receiver must use each fresh lifetime once in binder order"));
                }
                // The binder ends at the receiver. A trait input cannot
                // capture the rigid lifetime or infer an outer argument from it.
                self.lifetime_scope.truncate(outer);
                self.expect(Kind::Symbol(":"))?;
                let (mut any, mut more) = (false, Vec::new());
                let mut local = Lifetimes::default();
                self.bound_list(&receiver.render(), &mut local, &mut any, &mut more)?;
                if any || !local.types.is_empty() || more.is_empty() || more.iter().any(|b| b == "?Move" || b.contains('\'')) {
                    return Err(self.error("a higher-ranked predicate needs trait bounds independent of its fresh lifetimes"));
                }
                match receiver {
                    Type::Named(name, args) if name.contains('.') && args.iter().all(|t| matches!(t, Type::Lifetime(_))) => {
                        let (root, path) = name.split_once('.').unwrap();
                        let Some(i) = generics.iter().position(|g| g == root) else { return Err(self.error("a higher-ranked output needs a type parameter receiver")); };
                        first = first.min(i);
                        bounds[i].push(format!(".{path}<{}>: {}", used.join(","), more.join(WHERE_BETWEEN)));
                    }
                    Type::Named(name, mut args) if predicates.is_some() && (name.contains('.') || name.starts_with("#as:")) => {
                        // Alpha-normalize only the fresh prefix. The trait head and
                        // the remaining inputs stay in the enclosing scope.
                        let (root, terms) = if name.starts_with("#as:") {
                            let [Type::Named(root, empty), _, terms @ ..] = args.as_mut_slice() else {
                                return Err(self.error("a higher-ranked output needs a type parameter receiver"));
                            };
                            if !empty.is_empty() { return Err(self.error("a higher-ranked output needs a type parameter receiver")); }
                            (root.as_str(), terms)
                        } else {
                            (name.split_once('.').unwrap().0, args.as_mut_slice())
                        };
                        let Some(i) = generics.iter().position(|g| g == root) else { return Err(self.error("a higher-ranked output needs a type parameter receiver")); };
                        first = first.min(i);
                        if terms.len() < used.len() || !terms.iter().zip(&used).all(|(a,l)| matches!(a, Type::Lifetime(k) if k == l)) {
                            return Err(self.error("a higher-ranked family uses its fresh lifetimes before its type and constant arguments"));
                        }
                        for (i, arg) in terms[..used.len()].iter_mut().enumerate() {
                            *arg = Type::Lifetime(format!("'#bound#{i}"));
                        }
                        predicates.as_deref_mut().unwrap().push((Type::Named(name, args), more));
                    }
                    Type::Borrow { mutable, inner, lifetime: Some(_) } if used.len() == 1 && predicates.is_some() => {
                        // A bound reference is always arbitrary in this
                        // slot. Its lifetime is never a substitution variable.
                        let receiver = Type::Borrow { mutable, inner, lifetime: Some("'#bound".into()) };
                        predicates.as_deref_mut().unwrap().push((receiver, more));
                    }
                    _ => return Err(self.error("expected a lending associated type or a borrowed receiver after the lifetime binder")),
                }
            } else if let Kind::Lifetime(lifetime) = self.token().kind.clone() {
                self.take();
                if !lifetimes.names.contains(&lifetime) { return Err(Diagnostic::new("W0100", at, format!("a `where` clause bounds a lifetime declared here: `{lifetime}` is not one"))); }
                self.expect(Kind::Symbol(":"))?;
                loop {
                    let at = self.token().span.clone();
                    let Kind::Lifetime(shorter) = self.token().kind.clone() else { return Err(self.error(format!("a lifetime parameter is bounded by lifetimes: `{lifetime}: 'b`"))); };
                    self.take();
                    if shorter == "'_" { return Err(Diagnostic::new("W0100", at, "`'_` names no lifetime a bound can speak of")); }
                    self.used_lifetime(&shorter, &at)?;
                    lifetimes.outlives.push((lifetime.clone(), shorter));
                    if !self.symbol("+") { break; }
                }
            } else if let Some(terms) = predicates.as_deref_mut()
                && associated_sizes::relation(&self.tokens[self.cursor..], true).is_some() {
                self.size_relation(generics, &mut first, terms)?;
            } else if let Some(terms) = predicates.as_deref_mut()
                && (matches!(self.token().kind, Kind::Symbol("&" | "[" | "("))
                    || matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("<")))) {
                let receiver = self.ty()?;
                if let Type::Named(path, parts) = &receiver
                    && let Some(item) = path.strip_prefix("#as:")
                    && let [root, head] = parts.as_slice()
                    && let Some(test) = self.constant_test(item)? {
                    if let Type::Named(name, args) = root && args.is_empty()
                        && let Some(i) = generics.iter().position(|n| n == name) { first = first.min(i); }
                    terms.push((root.clone(), vec![format!("{test}:{}", head.render())]));
                    if !self.symbol(",") || matches!(self.token().kind, Kind::Symbol(":") | Kind::Newline) { break; }
                    continue;
                }
                self.expect(Kind::Symbol(":"))?;
                let (mut any, mut required) = (false, Vec::new());
                let before = lifetimes.types.len();
                self.bound_list(&receiver.render(), lifetimes, &mut any, &mut required)?;
                if any || lifetimes.types.len() != before || required.is_empty() || required.iter().any(|b| b == "?Move" || b == "'static") {
                    return Err(Diagnostic::new("W0100", at, "a constructed type in a where clause needs trait bounds"));
                }
                terms.push((receiver, required));
            } else {
                let name = self.name()?;
                let Some(index) = generics.iter().position(|g| *g == name) else {
                    return Err(Diagnostic::new("W0100", at, format!("a `where` clause bounds a type parameter declared here, or an associated type of one (`T: Eq`, `I.Item: Show`): `{name}` is not one")));
                };
                first = first.min(index);
                let output = if self.symbol(".") {
                    let mut path = self.name()?;
                    while self.symbol(".") { path.push('.'); path.push_str(&self.name()?); }
                    Some(path)
                } else { None };
                if let Some(path) = &output
                    && let Some(terms) = predicates.as_deref_mut()
                    && let Some(test) = self.constant_test(path)? {
                    terms.push((Type::Named(name.clone(),vec![]),vec![test]));
                } else if self.symbol("=") {
                    let Some(path) = output else { return Err(self.error("an equality assumption needs an associated type on the left")); };
                    let value = self.ty()?;
                    bounds[index].push(format!(".{path} = {}", value.render()));
                } else {
                    self.expect(Kind::Symbol(":"))?;
                    let (mut more_any, mut more) = (false, Vec::new());
                    let outlived = lifetimes.types.len();
                    self.bound_list(&name, lifetimes, &mut more_any, &mut more)?;
                    for (_, shorter) in &lifetimes.types[outlived..] {
                        if shorter != "'static" { self.used_lifetime(shorter, &at)?; }
                    }
                    match output {
                        None => {
                            any[index] |= more_any;
                            for bound in more { if !bounds[index].contains(&bound) { bounds[index].push(bound); } }
                        }
                        Some(output) => {
                            if more_any || lifetimes.types.len() != outlived || more.iter().any(|bound| bound == "?Move") {
                                return Err(Diagnostic::new("W0100", at, format!("a `where` clause gives an associated type traits (`{name}.{output}: Show`): its kind is its trait's (`type {output}: Any`), and what it borrows is the parameter's")));
                            }
                            if more.is_empty() { return Err(Diagnostic::new("W0100", at, "a `where` clause names at least one trait")); }
                            bounds[index].push(format!(".{output}: {}", more.join(WHERE_BETWEEN)));
                        }
                    }
                }
                self.generic_bounds.push((name, any[index], bounds[index].clone()));
            }
            if !self.symbol(",") { break; }
            // `where T: Eq,` then the `:` of the block.
            if matches!(self.token().kind, Kind::Symbol(":") | Kind::Newline) { break; }
        }
        Ok(first)
    }
    fn scalar_argument(&mut self) -> Option<Type> {
        let marker = match &self.token().kind {
            Kind::Integer(value) => format!("Witchy#U64#{value}"),
            Kind::Name(n) if n == "true" => "Witchy#Bool#T".into(),
            Kind::Name(n) if n == "false" => "Witchy#Bool#F".into(),
            _ => return None,
        };
        self.take();
        Some(Type::Named(marker, vec![]))
    }
    /// One argument of a bound's trait: a type, or `Name = Type`, an associated type bound to
    /// one (kept as the argument `=Name<Type>`, which no source spells; methods.rs takes it out).
    fn bound_argument(&mut self) -> Result<Type, Diagnostic> {
        self.trait_argument(false)
    }
    fn view_argument(&mut self) -> Result<Type, Diagnostic> {
        self.trait_argument(true)
    }
    fn trait_argument(&mut self, view: bool) -> Result<Type, Diagnostic> {
        if matches!(self.token().kind, Kind::Name(_))
            && self
                .peek_token(self.cursor + 1)
                .is_some_and(|t| t.kind == Kind::Symbol("="))
        {
            let name = self.name()?;
            self.take();
            let value = if view && let Some(v) = self.scalar_argument() {
                v
            } else {
                self.ty()?
            };
            return Ok(Type::Named(format!("={name}"), vec![value]));
        }
        self.ty()
    }
    fn row_tail(&mut self, sum: bool) -> Result<Type, Diagnostic> {
        let variable = self.name()?;
        let name = format!("Row#{variable}");
        let Some(i) = self.generic_scope.iter().position(|g| g == &name) else {
            return Err(self.error(format!("declare the residual row as `row {variable}`")));
        };
        if self.row_kinds.len() <= i { self.row_kinds.resize(i+1, None); }
        if self.row_kinds[i].replace(sum).is_some_and(|previous|previous != sum) {
            return Err(self.error(format!("row `{variable}` cannot stand for both fields and tags")));
        }
        Ok(Type::Named(name,vec![]))
    }
    fn typed_name(&mut self) -> Result<(String, Type), Diagnostic> {
        let name = self.name()?;
        self.expect(Kind::Symbol(":"))?;
        // `self: Self { &name, &mut count }`: a receiver that borrows only these fields.
        if name == "self" && matches!(&self.token().kind, Kind::Name(n) if n == "Self") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("{"))) {
            self.take();
            self.take();
            let fields = self.parameters("}", |parser| {
                if !parser.symbol("&") { return Err(parser.error("a view receiver lists fields it borrows: `&name` or `&mut name`")); }
                let mutable = parser.keyword("mut");
                let field = parser.name()?;
                Ok(Type::Named(field, if mutable { vec![Type::Unit] } else { Vec::new() }))
            })?;
            if fields.is_empty() { return Err(self.error("a view receiver lists at least one field")); }
            return Ok((name, Type::Named("#View".into(), fields)));
        }
        Ok((name, self.ty()?))
    }
    fn ty(&mut self) -> Result<Type, Diagnostic> {
        self.nested(Self::type_inner)
    }
    fn type_inner(&mut self) -> Result<Type, Diagnostic> {
        // `for<'a> fn(&'a T) -> &'a U`: a function type with lifetimes of its own.
        if matches!(&self.token().kind, Kind::Name(n) if n == "for") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("<"))) {
            let outer = self.lifetime_scope.len();
            self.for_lifetimes()?;
            if !matches!(&self.token().kind, Kind::Name(n) if n == "fn" || n == "once") { return Err(self.error("`for<'a>` goes before a function type: `for<'a> fn(&'a T) -> &'a U`")); }
            let found = self.type_inner();
            self.lifetime_scope.truncate(outer);
            return found;
        }
        if matches!(&self.token().kind, Kind::Name(n) if n == "fn") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("("))) {
            if !self.fn_types { return Err(self.error("a function type is a parameter's type in this first version: `f: fn(U64) -> U64`")); }
            self.take();
            return self.function_type(false);
        }
        // `once fn() -> R`: work handed over to run once (closure.rs).
        if matches!(&self.token().kind, Kind::Name(n) if n == "once") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "fn")
            && matches!(self.peek_token(self.cursor + 2).map(|t| &t.kind), Some(Kind::Symbol("("))) {
            if !self.fn_types { return Err(self.error("`once fn(...)` is a parameter's type (`work: once fn() -> U64`), a bound or the trait of an impl: anywhere else, a record's field among them, work is held as a value of a type parameter bounded by it (`type Job<W>:` with `work: W`, and `W: Any + once fn() -> U64` where it is run)")); }
            self.take();
            self.take();
            return self.function_type(true);
        }
        if self.symbol("*") {
            let name = if self.keyword("const") { "*const" }
                else if self.keyword("mut") { "*mut" }
                else { return Err(self.error("a raw pointer type starts with `*const` or `*mut`")); };
            return Ok(Type::Named(name.to_string(), vec![self.ty()?]));
        }
        // In type position the lexer token for conjunction opens two borrows.
        let pair = self.symbol("&&");
        if pair || self.symbol("&") {
            let lifetime = match self.token().kind.clone() {
                Kind::Lifetime(name) => { let at = self.take().span.clone(); self.used_lifetime(&name, &at)?; Some(name) }
                _ => None,
            };
            let mutable = self.keyword("mut");
            let inner = if self.keyword("dyn") {
                let at = self.token().span.clone();
                let name = self.name()?;
                self.type_use(&name, at.clone());
                let arguments = if self.symbol("<") {
                    self.parameters(">", Self::view_argument)?
                } else { Vec::new() };
                let spelling = view_suffix(&arguments, &self.generic_scope).map_err(|msg| self.error(msg))?;
                let tag = format!("Dyn#{mutable}#{name}{spelling}");
                let view = ViewUse { name, mutable, spelling, arguments, span: at };
                self.view_uses.get_or_insert_default().record(&tag, view, &self.modules);
                Type::Named(tag, Vec::new())
            } else { self.ty()? };
            let loan = Type::Borrow { mutable, inner: Box::new(inner), lifetime };
            return Ok(if pair {
                Type::Borrow { mutable: false, inner: Box::new(loan), lifetime: None }
            } else { loan });
        }
        if let Kind::Lifetime(name) = &self.token().kind {
            return Err(self.error(format!("`{name}` is a lifetime, not a type: it is written after `&` (`&{name} T`) or among a type's arguments (`Span<{name}>`)")));
        }
        // `impl Show`: a parameter of any type with that trait (made a type parameter below).
        if self.keyword("impl") {
            let at = self.token().span.clone();
            if !self.impl_parameters { return Err(Diagnostic::new("W0100", at, "`impl Trait` is the type of a function's parameter: elsewhere write the type, or a type parameter `<T: Trait>`")); }
            let name = self.name()?;
            self.type_use(&name, at);
            return Ok(Type::Named(format!("impl#{name}"), Vec::new()));
        }
        if self.symbol("(") {
            if self.symbol(")") { return Ok(Type::Unit); }
            // `(U64, Bool)`: a tuple's type, the anonymous record `.{0: U64, 1: Bool}`.
            let at = self.token().span.clone();
            let mut types = vec![self.ty()?];
            if self.keyword("as") {
                self.uses.push(("#qualified".into(), at.clone()));
                // Keep the trait and its inputs as syntax until names have been resolved.
                types.push(self.ty()?);
                self.expect(Kind::Symbol(")"))?;
                self.expect(Kind::Symbol("."))?;
                let item = self.name()?;
                // A qualified scalar can be the left operand of <.
                // A family application has a closing angle of its own.
                if self.at(&Kind::Symbol("<")) && const_generics::list(&self.tokens, self.cursor).is_some() {
                    self.take();
                    types.extend(self.type_arguments(true)?);
                }
                return Ok(Type::Named(format!("#as:{item}"), types));
            }
            if !self.at(&Kind::Symbol(",")) { self.expect(Kind::Symbol(")"))?; return Ok(types.pop().expect("one")); }
            while self.symbol(",") { if self.at(&Kind::Symbol(")")) { break; } types.push(self.ty()?); }
            self.expect(Kind::Symbol(")"))?;
            if types.len() > 8 { return Err(Diagnostic::new("W0100", at, "a tuple holds at most 8 values: name them in a record")); }
            self.shape((0..types.len()).map(|index| index.to_string()));
            return Ok(Type::Record(types.into_iter().enumerate().map(|(index, ty)| (index.to_string(), ty)).collect()));
        }
        if self.symbol("[") {
            let element = Box::new(self.ty()?);
            if self.symbol(";") {
                if self.open_length() {
                    let length = self.ty()?;
                    self.expect(Kind::Symbol("]"))?;
                    return Ok(Type::Named("Witchy#Array".into(), vec![*element, length]));
                }
                if let Kind::Name(n) = &self.token().kind
                    && self.generic_scope.iter().any(|g| g.strip_prefix("#length#") == Some(n)) {
                    let array = Type::Named("Witchy#Array".into(), vec![*element, const_generics::length_slot(n)]);
                    self.take();
                    self.expect(Kind::Symbol("]"))?;
                    return Ok(array);
                }
                if let Some(length) = self.associated_size()? {
                    self.expect(Kind::Symbol("]"))?;
                    return Ok(Type::Named("Witchy#Array".into(), vec![*element, length]));
                }
                let length = self.integer()?;
                self.expect(Kind::Symbol("]"))?;
                return Ok(Type::Array { element, length });
            }
            self.expect(Kind::Symbol("]"))?;
            return Ok(Type::Slice(element));
        }
        if self.symbol(".") {
            if self.symbol("[") {
                let mut variants = Vec::new();
                loop {
                    if self.symbol("..") {
                        variants.push(("#row".into(),Some(self.row_tail(true)?)));
                        break;
                    }
                    let tag = self.name()?;
                    let payload = self.held()?;
                    variants.push((tag, payload));
                    if !self.symbol("|") { break; }
                }
                self.expect(Kind::Symbol("]"))?;
                return Ok(Type::Union(variants));
            }
            self.expect(Kind::Symbol("{"))?;
            let fields = self.parameters("}", |p| {
                if p.symbol("..") {return Ok(("#row".into(),p.row_tail(false)?))}
                p.typed_name()
            })?;
            if fields.iter().position(|(n,_)|n=="#row").is_some_and(|i| i+1 != fields.len()) {
                return Err(self.error("a record has one residual row, written last"));
            }
            // Derive field-by-field disposal only for a closed shape.
            if !fields.last().is_some_and(|(label,_)|label=="#row") {
                self.shape(fields.iter().map(|(label, _)| label.clone()));
            }
            return Ok(Type::Record(fields));
        }
        let mut at = self.token().span.clone();
        let mut name = self.name()?;
        if name.starts_with(IMPL_SELF) { name = "Self".into(); }
        // `shapes.Box`: a type the imported module `shapes` offers.
        if let Some(file) = self.qualifier(&name) && matches!(self.token().kind, Kind::Symbol(".")) {
            self.take();
            let module = std::mem::replace(&mut name, String::new());
            at = self.token().span.clone();
            name = self.name()?;
            self.offered(&module, file, &name, at.clone())?;
        }
        let before = self.uses.len();
        self.type_use(&name, at.clone());
        // `T.Item`, `Self.Item`: the associated type a trait's impl for that type gives.
        if matches!(self.token().kind, Kind::Symbol(".")) && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(_))) {
            self.take();
            let mut associated = self.name()?;
            while matches!(self.token().kind, Kind::Symbol(".")) && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(_))) {
                self.take();
                associated.push('.');
                associated.push_str(&self.name()?);
            }
            name = format!("{name}.{associated}");
            if self.uses.len() > before {
                // A named receiver can select an impl without a local bound.
                // Retain this site to check visibility of the implicit trait.
                self.uses.push((format!("#item#{name}"), at));
            }
        }
        let recorded = self.uses.len();
        let args = if self.symbol("<") { self.type_arguments(name.contains('.'))? } else { Vec::new() };
        // `Console<Read>`, `Dir<Write>`: a capability's right, whatever a program calls its own types.
        if matches!(name.as_str(), "Console" | "Dir" | "File") { self.uses.truncate(recorded); }
        Ok(Type::Named(name, args))
    }
    fn type_arguments(&mut self, family: bool) -> Result<Vec<Type>, Diagnostic> {
        // `Span<'a>`, `Pair<'a, T>`: lifetimes first, then types.
        let mut typed = false;
        self.parameters(">", |parser| {
            if let Kind::Lifetime(lifetime) = parser.token().kind.clone() {
                let at = parser.take().span.clone();
                if typed { return Err(Diagnostic::new("W0100", at, "lifetime arguments come before type arguments: `Pair<'a, T>`")); }
                parser.used_lifetime(&lifetime, &at)?;
                return Ok(Type::Lifetime(lifetime));
            }
            typed = true;
            if family && let Some(marker) = parser.scalar_argument() {
                return Ok(marker);
            }
            parser.ty()
        })
    }
    fn open_length(&self) -> bool {
        matches!(&self.token().kind, Kind::Name(n) if n.starts_with("Witchy#Linear#"))
    }
    // Only closed array lengths and repetition counts use this path.
    fn integer(&mut self) -> Result<u64, Diagnostic> {
        if matches!(self.token().kind, Kind::Symbol("("))
            || matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("+" | "-" | "*"))) {
            let start = self.cursor;
            while !matches!(self.token().kind, Kind::Symbol("]") | Kind::Newline | Kind::End) { self.take(); }
            if start == self.cursor { return Err(self.error("expected an integer")); }
            return const_generics::sizes::closed(&self.tokens[start..self.cursor], &self.constants);
        }
        let n = match &self.token().kind {
            Kind::Integer(n) => *n,
            Kind::Name(name) if self.constants.contains_key(name) => {
                let Expression::Integer(n) = &self.constants[name] else {
                    return Err(self.error("an array length needs an integer literal or a scalar constant known before body checking"));
                };
                *n
            }
            _ => return Err(self.error("expected an integer")),
        };
        self.take();
        Ok(n)
    }
    // A generated record has to justify its field types under the
    // constructor's premises, just like a source record. Brand and
    // lifetime conditions belong to the operations that create or use
    // the value. Keep them on those functions, not as record traits.
    fn state_parameters(&mut self, name: &str, parameters: &[String], any: &[bool],
        bounds: &[Vec<String>], predicates: &[(Type, Vec<String>)], span: &std::ops::Range<usize>) {
        if predicates.is_empty() && bounds.iter().all(Vec::is_empty) { return; }
        let mut bounds = bounds.to_vec();
        for (index, traits) in bounds.iter_mut().enumerate() {
            if traits.iter().any(|b| b == "?Move") { self.unmoved.push((name.to_owned(), index)); }
            traits.retain(|b| !matches!(b.as_str(), "?Move" | "Brand" | "Fresh" | "'static"));
        }
        if predicates.is_empty() && bounds.iter().all(Vec::is_empty) { return; }
        self.data_bounds.push(DataBounds {
            name: name.to_owned(), arity: parameters.len(), parameters: parameters.to_vec(),
            any: any.to_vec(), bounds, predicates: predicates.to_vec(),
            type_defaults: Vec::new(), projections: Vec::new(), span: span.clone(),
        });
    }

    fn generator_parameters(&mut self, name: &str, f: &Function, span: &std::ops::Range<usize>) {
        if f.bounds.iter().any(|list| const_generics::scalar_bound(list).is_some()) {
            self.state_parameters(name, &f.generics, &f.any, &f.bounds, &f.predicates, span);
        }
    }

    fn declaration(&mut self) -> Result<Declaration, Diagnostic> { self.declaration_in(false,false) }
    fn declaration_in(&mut self, test_entry: bool, original: bool) -> Result<Declaration, Diagnostic> {
        self.generic_scope.clear();
        self.generic_bounds.clear();
        self.lifetime_scope.clear();
        // `pub`: visible to other modules. Only functions and methods are private without it yet.
        let module = self.module();
        let start = self.token().span.clone();
        let public = self.keyword("pub");
        let mut declaration = self.declaration_after(public)?;
        if (test_entry || original) && let Declaration::Function(f) = &mut declaration && f.name == "main" {
            f.name = if original { "#production_main" } else { "#package_schedule" }.into();
        }
        // One program has one of each top-level name, whichever files declare them.
        let declared = match &declaration {
            Declaration::Function(f) => Some(f.name.clone()),
            Declaration::Record { name, .. } | Declaration::Alias { name, .. } | Declaration::Trait { name, .. } | Declaration::Sum { name, .. } => Some(name.clone()),
            _ => None,
        };
        // A function is its file's: another file may have one of the same name. A call says
        // which with the file's name (`shapes.area`) or, unqualified, means its own file's.
        let private_function = matches!(&declaration, Declaration::Function(f) if f.name != "main" && !f.name.starts_with('#') && !f.name.contains('.'));
        if let Some(name) = declared {
            if let Some((first, earlier, earlier_private)) = self.declared.get(&name).cloned() {
                if !(first != module && private_function && earlier_private) {
                    if let Some((base, key)) = name.split_once("$case$") {
                        return Err(Diagnostic::new("W0401", start, format!("duplicate specialization for `{base}<{key}>` (first at ⟪at {}⟫)", earlier.start)));
                    }
                    let message = if first == module { format!("duplicate declaration: `{name}` is declared twice in this file (first at ⟪at {}⟫)", earlier.start) }
                        else { format!("duplicate declaration: `{name}` is also declared by another file of the program; a type or trait offered with `pub` is declared once per program") };
                    return Err(Diagnostic::new("W0401", start, message));
                }
            } else {
                self.declared.insert(name, (module, start, private_function));
            }
        }
        if let Declaration::Function(f) = &mut declaration { f.public = public || f.name.starts_with('#'); }
        if let Declaration::Sum { variants, .. } = &declaration {
            for (variant, _) in variants { self.variants.entry(variant.clone()).or_insert((module, public)); }
        }
        // A private type or trait is a name only its file may use.
        if !public {
            match &declaration {
                // Variant names are not checked: anonymous unions in other files may use the same tags.
                Declaration::Record { name, .. } | Declaration::Alias { name, .. } | Declaration::Trait { name, .. } | Declaration::Sum { name, .. } => { self.private.insert(name.clone(), module); }
                _ => {}
            }
        }
        Ok(declaration)
    }
    fn associated_constant(&mut self, implementation: bool) -> Result<Function, Diagnostic> {
        let at = self.take().span.clone();
        let name = self.name()?;
        self.expect(Kind::Symbol(":"))?;
        let kind = self.name()?;
        if !matches!(kind.as_str(), "U64" | "Bool") {
            return Err(Diagnostic::new("W0100", at, "an associated constant has kind U64 or Bool"));
        }
        let body = if self.symbol("=") {
            vec![Statement::Return(Some(self.expression(0)?), at.clone())]
        } else if implementation {
            return Err(self.error("an implementation gives its associated constant a value"));
        } else { Vec::new() };
        self.expect(Kind::Newline)?;
        let mut f = Function::generated(format!("#const#{name}"), self.module(), &at, body);
        f.result = Type::Named(kind, vec![]);
        f.pure = true;
        f.required = !implementation;
        Ok(f)
    }

    fn declaration_after(&mut self, public: bool) -> Result<Declaration, Diagnostic> {
        if public && !matches!(&self.token().kind, Kind::Name(n) if matches!(n.as_str(), "fn" | "const" | "pure" | "nopanic" | "tailrec" | "gen" | "type" | "sealed" | "dyn" | "trait" | "capability" | "grantable" | "predicate" | "trusted")) {
            return Err(self.error("`pub` goes before `fn`, `type`, `trait` or `capability`"));
        }
        // `grantable capability UiRoot:`: policy data `main` may take, granted by the run.
        let grantable = matches!(&self.token().kind, Kind::Name(n) if n == "grantable")
            && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "capability");
        if grantable {
            self.take();
            if matches!(self.peek_token(self.cursor + 2).map(|t| &t.kind), Some(Kind::Name(n)) if n == "from") {
                return Err(self.error("a grantable capability carries policy data and no host authority: declare its fields, not `from`"));
            }
        }
        // `capability ConfigDir from Dir<Read>` (book: capabilities-narrowing.md): a sealed
        // record holding the capability, which only this file may build or open.
        if matches!(&self.token().kind, Kind::Name(n) if n == "capability")
            && matches!(self.peek_token(self.cursor + 2).map(|t| &t.kind), Some(Kind::Name(n)) if n == "from") {
            let module = self.module();
            self.take();
            let span = self.token().span.clone();
            let name = self.name()?;
            self.take();
            let ty = self.ty()?;
            self.expect(Kind::Newline)?;
            self.capabilities.push(name.clone());
            return Ok(Declaration::Record { name, lifetimes: Vec::new(), generics: Vec::new(), fields: vec![("authority".into(), ty)], invariants: Vec::new(), conditions: Vec::new(), sealed: true, module, span });
        }
        if self.keyword("lemma") {
            let name = self.name()?;
            self.expect(Kind::Symbol("("))?;
            let parameters = self.parameters(")", Self::typed_name)?;
            self.open_block()?;
            let mut requires = Vec::new();
            while self.keyword("requires") {
                requires.push(self.expression(0)?);
                self.expect(Kind::Newline)?;
            }
            if !self.keyword("ensures") { return Err(self.error("lemma needs an ensures proposition")); }
            let ensures = self.expression(0)?;
            self.expect(Kind::Newline)?;
            if !self.keyword("proof") { return Err(self.error("lemma needs a checked proof block")); }
            let proof = self.proof_steps()?;
            self.expect(Kind::Dedent)?;
            return Ok(Declaration::Lemma(Lemma { name, parameters, requires, ensures, proof }));
        }
        if self.keyword("predicate") {
            let module = self.module();
            let name = self.name()?;
            let at = self.token().span.clone();
            let (lifetimes, generics) = self.generics()?;
            if !lifetimes.is_empty() { return Err(Diagnostic::new("W0100", at, "a predicate takes no lifetime parameters: its references' lifetimes are left out")); }
            self.expect(Kind::Symbol("("))?;
            let parameters = self.parameters(")", Self::typed_name)?;
            self.open_block()?;
            let body = self.spec_clause()?;
            self.expect(Kind::Dedent)?;
            return Ok(Declaration::Predicate { module, public, name, generics, parameters, body });
        }
        // `gen fn`: a generator (docs/design-generators.md).
        if matches!(&self.token().kind, Kind::Name(n) if n == "gen") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "fn") {
            let at = self.token().span.clone();
            self.take();
            self.take();
            self.generator = true;
            let function = self.function();
            self.generator = false;
            let mut function = function?;
            function.public = public;
            // The generator's type is named after it; a name already taken is the clearest refusal here.
            let mut made = generator::type_name(&function.name);
            let file = self.modules.iter().filter(|first| **first <= at.start).count().saturating_sub(1);
            if self.shared_private.get(&made).is_some_and(|files| files.contains(&file)) { made = format!("{made}@{file}"); }
            if self.declared.contains_key(&made) || self.variants.contains_key(&made) || generator::built_in(&made) {
                return Err(Diagnostic::new("W0401", at, format!("the generator `{}` makes a type named `{made}`, and that name is already declared: rename the generator", function.name)));
            }
            let home = function.module;
            if generator::inlinable(&function) { self.inline_generators.entry(function.name.clone()).or_default().push(function.clone()); }
            // One that adapts another sequence (`map`, `filter`): its loop is written around
            // the source's (`Program::inline_generators`, under `name#adapter`).
            if crate::compiler::inline_generator::adapter(&function).is_some() { self.inline_generators.entry(format!("{}{}", function.name, crate::compiler::inline_generator::ADAPTER)).or_default().push(function.clone()); }
            let written = function.clone();
            self.generator_parameters(&made, &function, &at);
            let generator::Desugared { record, constructor, impls: methods, deferred, .. } = generator::desugar(function, at.clone(), made.clone(), &self.results, generator::Lowering::Plan)?;
            if deferred { self.deferred.push(DeferredGenerator { function: written, at: at.clone(), record: made.clone(), results: self.results.clone(), method: None, first_mark: 0 }); }
            self.generators.push((made.clone(), at.clone()));
            self.declared.insert(made, (home, at, false));
            if !public { if let Declaration::Record { name, module, .. } = &record { self.private.insert(name.clone(), *module); } }
            self.extra.push(record);
            self.extra.extend(methods);
            return Ok(Declaration::Function(constructor));
        }
        // `trusted extern fn f(a: U64, b: &[U8]) -> U64`, with no body: a C function its
        // package's `c/` directory defines (docs/c-bindings.md). `trusted` marks where the
        // compiler's checks stop. Its body passes its parameters to the symbol of its name.
        if matches!(&self.token().kind, Kind::Name(n) if n == "trusted")
            && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "extern")
        {
            self.take();
            self.take();
            if !self.keyword("fn") { return Err(self.error("`trusted extern` goes before `fn`")); }
            let at = self.token().span.clone();
            let mut function = self.function()?;
            if !function.required || !function.generics.is_empty() || function.suspends {
                return Err(Diagnostic::new("W0100", at, "a `trusted extern fn` has no body, no type parameters and does not pause: its C code is in its package's `c/` directory"));
            }
            let span = function.span.clone();
            let expr = |kind| Expr { kind, span: span.clone() };
            let callee = expr(Expression::Field(Box::new(expr(Expression::Name("memory".into()))), format!("extern {}", function.name)));
            let args = function.parameters.iter().map(|(name, _)| expr(Expression::Name(name.clone()))).collect();
            function.body = vec![Statement::Return(Some(expr(Expression::Call(Box::new(callee), args))), span.clone())];
            function.required = false;
            return Ok(Declaration::Function(function));
        }
        // `pub sealed fn`: offered to the files of its own package only (the standard library's
        // own interface between its files: docs/wasm-modules.md).
        let sealed_function = matches!(&self.token().kind, Kind::Name(n) if n == "sealed")
            && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "fn");
        if sealed_function {
            if !public { return Err(self.error("`sealed fn` is written `pub sealed fn`: it offers a function to the other files of its package, and a function without `pub` is its own file's already")); }
            self.take();
        }
        let case = self.specialization()?;
        let const_fn = self.keyword("const");
        if const_fn && !matches!(&self.token().kind, Kind::Name(n) if matches!(n.as_str(), "fn" | "tailrec")) {
            return Err(self.error("expected a function after `const`"));
        }
        let pure = self.keyword("pure");
        let at = self.token().span.clone();
        let nopanic = self.keyword("nopanic").then_some(at);
        let tailrec_at = self.token().span.clone();
        let tailrec = self.keyword("tailrec").then_some(tailrec_at);
        if (pure || nopanic.is_some() || tailrec.is_some()) && !matches!(&self.token().kind, Kind::Name(n) if n == "fn") {
            return Err(self.error("`pure`, `nopanic` and `tailrec` go before `fn`, in that order"));
        }
        if self.keyword("fn") {
            let at = self.token().span.clone();
            let mut function = self.function()?;
            if let Some(suffix) = case { Self::mark_case(&mut function, &suffix)?; }
            function.const_fn = const_fn;
            function.pure = pure;
            function.nopanic = nopanic;
            function.tailrec = tailrec;
            function.sealed = sealed_function;
            if function.required { return Err(Diagnostic::new("W0100", at, "a function needs a body")); }
            if !function.tail_invariants.is_empty() && function.tailrec.is_none() {
                return Err(Diagnostic::new("W0100", function.tail_invariants[0].span.clone(), "`invariant` in a function header requires `tailrec fn`"));
            }
            return Ok(Declaration::Function(function));
        }
        let dynamic = self.keyword("dyn");
        if dynamic && !matches!(&self.token().kind, Kind::Name(n) if n == "trait") {
            return Err(self.error("declare a borrowed interface with `dyn trait Name`"));
        }
        if matches!(&self.token().kind, Kind::Name(n) if n == "trait") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(_))) {
            let span = self.token().span.clone();
            self.take();
            let name = self.name()?;
            Self::language_name(&name, "trait", &span)?;
            // In scope as type parameters, so a program's own type of the same name (`type K`) is
            // not taken for a use of it (red-team review: `Equivalent<K>` met a private `K`).
            let at = self.token().span.clone();
            let mut lifetimes = Lifetimes::default();
            let mut type_defaults = Vec::new();
            let (generics, any, bounds, quiet) = self.generic_list(&mut lifetimes, Some(&mut type_defaults))?;
            if !lifetimes.names.is_empty() { return Err(Diagnostic::new("W0100", at, "a trait takes no lifetime parameters: its methods declare their own (`fn find<'m>(self: &'m Self) -> &'m Self.Item`)")); }
            let alias = self.symbol("=");
            if bounds.iter().zip(&any).any(|(list, any)|
                (!list.is_empty() || (!alias && *any)) && !(list.len() == 1 && const_generics::scalar_bound(list).is_some()))
                || quiet.contains(&true) || !lifetimes.types.is_empty() {
                return Err(Diagnostic::new("W0100", at, "this declaration takes parameter names without bounds"));
            }
            // `trait Ordered: Eq + Before:`: its supertraits, before the `:` that opens its block
            // (or the end of the line, for one with no methods of its own).
            let mut supers = Vec::new();
            if alias || (matches!(self.token().kind, Kind::Symbol(":")) && !matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Newline))) {
                if !alias { self.take(); }
                loop {
                    let at = self.token().span.clone();
                    if matches!(self.token().kind, Kind::Lifetime(_)) || self.call_spelling()?.is_some() { return Err(Diagnostic::new("W0100", at, "a supertrait is a trait, `trait Ordered: Eq + Before:`; a lifetime or a function type is a bound of a type parameter")); }
                    let bound = self.name()?;
                    if bound == "Any" { return Err(Diagnostic::new("W0100", at, "`Any` is a kind of type parameter, not a trait: a supertrait is a trait, `trait Ordered: Eq + Before:`")); }
                    self.type_use(&bound, at.clone());
                    let bound = if self.symbol("<") { Type::Named(bound, self.parameters(">", Self::bound_argument)?).render() } else { bound };
                    if supers.contains(&bound) { return Err(Diagnostic::new("W0100", at, "a trait lists each supertrait once")); }
                    supers.push(bound);
                    if !self.symbol("+") { break; }
                }
            }
            let mut constraints = Vec::new();
            if alias && self.keyword("where") {
                let mut terms = Vec::new();
                let mut supplied = [Vec::new()];
                self.where_clauses(&["Self".to_owned()], &mut [false], &mut supplied,
                    &mut lifetimes, Some(&mut terms))?;
                for (receiver, predicates) in terms {
                    let interval = matches!(&receiver, Type::Named(n, args) if n == "Self" && args.is_empty())
                        && predicates.iter().all(|p| p.starts_with("#test:"));
                    let relation = matches!(&receiver, Type::Named(n, args) if n == "Witchy#Operands" && args.len() == 2)
                        && matches!(predicates.as_slice(), [name] if name.starts_with("Witchy#Compare#"));
                    if !interval && !relation {
                        return Err(self.error("an alias condition compares an associated constant of Self"));
                    }
                    constraints.push((receiver, predicates));
                }
                if constraints.is_empty() || !supplied[0].is_empty() {
                    return Err(self.error("an alias condition compares an associated constant of Self"));
                }
            }
            // `trait StableDeref`: a marker, with no methods (Rust's `trait StableDeref {}`).
            if matches!(self.token().kind, Kind::Newline) {
                self.take();
                return Ok(Declaration::Trait { dynamic, constraints, alias, name, input_bounds: bounds, type_defaults, generics, supers, outputs: Vec::new(), methods: Vec::new(), defaults: Vec::new(), span });
            }
            if alias { return Err(self.error("a trait alias lists bounds and has no body")); }
            self.open_block()?;
            let mut methods = Vec::new();
            let mut defaults = Vec::new();
            let mut outputs = Vec::new();
            while !self.at(&Kind::Dedent) {
                let method_span = self.token().span.clone();
                // `type Item`, `type Item: Any`: a type each impl gives, written `Self.Item`.
                if self.keyword("type") {
                    let name = self.name()?;
                    let (lifetimes, parameters) = self.associated_parameters(&method_span)?;
                    let outer = self.generic_scope.len();
                    self.generic_scope.extend(parameters.iter().map(|(n, kind)| if *kind == FamilyKind::Length { format!("#length#{n}") } else { n.clone() }));
                    // Its kind, as a type parameter's: `Any` where an impl may give an owner.
                    let mut any = false;
                    let mut bounds = Vec::new();
                    if self.symbol(":") {
                        loop {
                            let at = self.token().span.clone();
                            let bound = self.name()?;
                            if bound == "Any" {
                                if any { return Err(Diagnostic::new("W0100", at, "an associated type is declared `type Name`, for a copied value, or `type Name: Any`, for an owner too. Write `Any` once")); }
                                any = true;
                            } else {
                                self.type_use(&bound, at);
                                let bound = if self.symbol("<") {
                                    Type::Named(bound, self.parameters(">", Self::bound_argument)?).render()
                                } else { bound };
                                if !bounds.contains(&bound) { bounds.push(bound); }
                            }
                            if !self.symbol("+") { break; }
                        }
                    }
                    // `where Self: 'a`, as Rust asks of a lending iterator's item: a value of the
                    // item's type lives no longer than the `Self` it was lent from.
                    if self.keyword("where") {
                        if !self.keyword("Self") || !self.symbol(":") { return Err(Diagnostic::new("W0100", method_span, "a generic associated type's `where` clause is `where Self: 'a`")); }
                        let Kind::Lifetime(bound) = self.token().kind.clone() else { return Err(Diagnostic::new("W0100", method_span, "a generic associated type's `where` clause is `where Self: 'a`")); };
                        if !lifetimes.contains(&bound) { return Err(Diagnostic::new("W0100", method_span, format!("use of undeclared lifetime name `{bound}`: the `where` clause names the associated type's own lifetime parameter"))); }
                        self.take();
                    }
                    let default = if self.symbol("=") {
                        let scope = self.lifetime_scope.len();
                        self.lifetime_scope.extend(lifetimes.iter().cloned());
                        let value = self.ty();
                        self.lifetime_scope.truncate(scope);
                        Some(value?)
                    } else { None };
                    self.expect(Kind::Newline)?;
                    self.generic_scope.truncate(outer);
                    outputs.push(AssociatedType { name, parameters, default, any, bounds, lifetimes, span: method_span });
                    continue;
                }
                if matches!(&self.token().kind, Kind::Name(n) if n == "let" || n == "const") {
                    methods.push((self.associated_constant(false)?, method_span));
                    continue;
                }
                // `pure fn len(self: &Self) -> U64`: every implementation is pure, so a contract
                // may read it (`requires index < self.len()`).
                let pure = self.keyword("pure");
                if self.keyword("tailrec") {
                    return Err(Diagnostic::new("W0100", method_span, "`tailrec` belongs on a function or method implementation, not a trait method signature"));
                }
                if !self.keyword("fn") { return Err(self.error("a trait lists method signatures: `fn name(self: &Self) -> Type`")); }
                // A method with a body is a default: an impl that leaves it out has it.
                let provided = self.default_method_ahead();
                if provided { self.default_method_tokens(&name, &generics, &bounds); }
                let mut method = self.function_with_trait(if provided { 1 + generics.len() } else { 0 })?;
                method.pure = pure;
                // A signature, or one with a contract its implementations prove and its callers
                // rely on: clauses and no body.
                if !method.required && method.body.is_empty() && !(method.requires.is_empty() && method.ensures.is_empty()) { method.required = true; }
                if provided {
                    if let Some(signature) = self.default_method(&name, &generics, method, &method_span)? {
                        defaults.push(signature.name.clone());
                        methods.push((signature, method_span));
                    }
                    continue;
                }
                if !method.required { return Err(Diagnostic::new("W0100", method_span, "a trait method is a signature without a body")); }
                methods.push((method, method_span));
            }
            self.expect(Kind::Dedent)?;
            return Ok(Declaration::Trait { dynamic, constraints, alias, name, input_bounds: bounds, type_defaults, generics, supers, outputs, methods, defaults, span });
        }
        if self.keyword("impl") {
            let span = self.read_token(self.cursor - 1).span.clone();
            let mut lifetimes = Lifetimes::default();
            let (generics, mut any, mut bounds, nosuspend) = self.bounded_generics(&mut lifetimes)?;
            // `impl !Move for Waiter`: a value of the record is made in its final place and never
            // moved (OWNERSHIP-DESIGN §8, case 3). Kept as the program's list, not an impl.
            if self.symbol("!") {
                let at = self.token().span.clone();
                let property = self.name()?;
                if matches!(property.as_str(), "Send" | "Sync" | "Copy") {
                    // Negative declarations cover all instances of one family.
                    if !generics.is_empty() || !lifetimes.names.is_empty() || !self.keyword("for") {
                        return Err(self.error(format!("write `impl !{property} for Type` without parameters")));
                    }
                    let at = self.token().span.clone();
                    let target = self.ty()?;
                    if !matches!(&target, Type::Named(_, args) if args.is_empty()) {
                        let what = if property == "Copy" { "record" } else { "record or sum" };
                        return Err(Diagnostic::new("W0100", at, format!("name the {what} itself, without arguments")));
                    }
                    self.expect(Kind::Newline)?;
                    let marker = match property.as_str() {
                        "Copy" => NO_COPY,
                        "Send" => LOCAL,
                        _ => EXCLUSIVE,
                    };
                    return Ok(Declaration::Impl { predicates: Vec::new(), generics, lifetimes, any, bounds, nosuspend, implements: Some(marker.into()), trait_arguments: Vec::new(), target, output_lifetimes: Vec::new(), outputs: Vec::new(), methods: Vec::new(), span: at });
                }
                if property != "Move" { return Err(Diagnostic::new("W0100", at, "expected `impl !Copy`, `impl !Move`, `impl !Send` or `impl !Sync`")); }
                if !self.keyword("for") { return Err(self.error("`impl !Move` names its type: `impl !Move for Waiter`")); }
                let at = self.token().span.clone();
                let Type::Named(target, arguments) = self.ty()? else { return Err(Diagnostic::new("W0100", at, "`impl !Move` is for a record declared in this file: `impl !Move for Waiter`")); };
                // It is said of the record, so of every instance: its arguments are the impl's
                // own parameters, each once (`impl<'a, T: Any> !Move for Waiter<'a, T>`).
                let given: Vec<String> = arguments.iter().filter_map(|t| match t { Type::Lifetime(l) => Some(l.clone()), Type::Named(n, inner) if inner.is_empty() => Some(n.clone()), _ => None }).collect();
                let own: Vec<&String> = lifetimes.names.iter().chain(&generics).collect();
                if given.len() != arguments.len() || given.len() != own.len() || !own.iter().all(|name| given.contains(name)) {
                    return Err(Diagnostic::new("W0100", at, "`impl !Move` is said of a record, for every instance of it: give it the impl's own parameters, each once (`impl !Move for Waiter`, `impl<T: Any> !Move for Waiter<T>`)"));
                }
                self.expect(Kind::Newline)?;
                self.immovable.push((target.clone(), at.clone(), arguments.len()));
                return Ok(Declaration::Impl { predicates: Vec::new(), generics, lifetimes, any, bounds, nosuspend, implements: Some(IMMOVABLE.into()), trait_arguments: Vec::new(), target: Type::Named(target, arguments), output_lifetimes: Vec::new(), outputs: Vec::new(), methods: Vec::new(), span: at });
            }
            let mut head_at = self.cursor;
            // `impl fn(U64) -> U64 for Type:`, `impl once fn() -> U64 for Type:` a call trait.
            let called = self.call_spelling()?;
            if called.is_some() && matches!(&self.token().kind, Kind::Name(n) if n == "nosuspend") { return Err(self.error("`nosuspend` bounds a type parameter, not the trait of an impl: an impl's methods say what they do themselves")); }
            if called.is_some() && !matches!(&self.token().kind, Kind::Name(n) if n == "for") { return Err(self.error("a call trait is implemented for a type: `impl fn(U64) -> U64 for Type:`")); }
            let first = match called { Some(call) => call, None => self.ty()? };
            let mut head_end = self.cursor;
            let (implements, trait_arguments, target) = if self.keyword("for") {
                let Type::Named(name, arguments) = first else { return Err(self.error("`impl Trait for Type` names a trait")); };
                head_at = self.cursor;
                let target = self.ty()?;
                head_end = self.cursor;
                (Some(name), arguments, target)
            } else { (None, Vec::new(), first) };
            let mut predicates = Vec::new();
            if self.keyword("where") {
                self.where_clauses(&generics, &mut any, &mut bounds, &mut lifetimes, Some(&mut predicates))?;
            }
            // `impl StableDeref for String`: a marker trait's impl, with nothing in it.
            if implements.is_some() && matches!(self.token().kind, Kind::Newline) {
                self.take();
                return Ok(Declaration::Impl { predicates, generics, lifetimes, any, bounds, nosuspend, implements, trait_arguments, target, output_lifetimes: Vec::new(), outputs: Vec::new(), methods: Vec::new(), span });
            }
            self.open_block()?;
            let outer = self.generic_predicates.len();
            self.generic_predicates.extend_from_slice(&predicates);
            let blanket = implements.is_some() && matches!(&target, Type::Named(n, a)
                if a.is_empty() && generics.contains(n));
            self.self_is(head_at..head_end, blanket);
            let mut methods = Vec::new();
            let mut outputs = Vec::new();
            let mut output_lifetimes = Vec::new();
            while !self.at(&Kind::Dedent) {
                let method_span = self.token().span.clone();
                if implements.is_some() && matches!(&self.token().kind, Kind::Name(n) if n == "let" || n == "const")
                    && !matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "fn") {
                    methods.push((self.associated_constant(true)?, method_span));
                    continue;
                }
                // `type Item = U64`: what the trait's associated type is for this type.
                if matches!(&self.token().kind, Kind::Name(n) if n == "type") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(_))) {
                    self.take();
                    let name = self.name()?;
                    let (lifetimes, parameters) = self.associated_parameters(&method_span)?;
                    let outer = self.generic_scope.len();
                    self.generic_scope.extend(parameters.iter().map(|(n, kind)| if *kind == FamilyKind::Length { format!("#length#{n}") } else { n.clone() }));
                    if !self.symbol("=") { return Err(Diagnostic::new("W0100", method_span, "an impl gives each associated type of its trait: `type Name = Type`")); }
                    let scope = self.lifetime_scope.len();
                    self.lifetime_scope.extend(lifetimes.iter().cloned());
                    let given = if self.keyword("impl") { self.opaque_result() } else { self.ty() };
                    self.lifetime_scope.truncate(scope);
                    self.generic_scope.truncate(outer);
                    if parameters.is_empty() && !lifetimes.is_empty() {
                        output_lifetimes.push((name.clone(), lifetimes.clone()));
                    }
                    let given = family_equation(given?, &lifetimes, parameters);
                    self.expect(Kind::Newline)?;
                    outputs.push((name, given, method_span));
                    continue;
                }
                let public = self.keyword("pub");
                let case = self.specialization()?;
                if case.is_some() && implements.is_some() {
                    return Err(self.error("specialize a method inside its inherent impl"));
                }
                let const_fn = self.keyword("const");
                let pure = self.keyword("pure");
                let at = self.token().span.clone();
                let nopanic = self.keyword("nopanic").then_some(at);
                let tailrec_at = self.token().span.clone();
                let tailrec = self.keyword("tailrec").then_some(tailrec_at);
                // `gen fn` in an impl: a generator method. Its state type and `next` go beside
                // the program's other declarations; the method itself makes the state.
                if implements.is_none() && matches!(&self.token().kind, Kind::Name(n) if n == "gen") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "fn") {
                    if const_fn || pure || nopanic.is_some() || tailrec.is_some() { return Err(Diagnostic::new("W0100", method_span, "a generator method cannot be `const`, `pure`, `nopanic` or `tailrec`")); }
                    let Type::Named(owner, _) = &target else { return Err(Diagnostic::new("W0100", method_span, "a generator method belongs to a named type")); };
                    let at = self.token().span.clone();
                    self.take();
                    self.take();
                    self.generator = true;
                    let function = self.function();
                    self.generator = false;
                    let mut function = function?;
                    function.public = public;
                    let made = generator::type_name(&format!("{owner}_{}", function.name));
                    if self.declared.contains_key(&made) || self.variants.contains_key(&made) || generator::built_in(&made) {
                        return Err(Diagnostic::new("W0401", at, format!("the generator method `{}` makes a type named `{made}`, and that name is already declared", function.name)));
                    }
                    let home = function.module;
                    // The state type's `next` has its own `self`: the method's is held under a
                    // name no source writes, and is `self` again in the method that makes the state.
                    const HELD: &str = "self#held";
                    let rename = |expr: &mut Expr, from: &str, to: &str| expr.visit_mut(&mut |e| { if let Expression::Name(n) = &mut e.kind && n == from { *n = to.to_string(); } false });
                    for (name, _) in function.parameters.iter_mut() { if name == "self" { *name = HELD.into(); } }
                    for statement in function.body.iter_mut() { statement.visit_exprs_mut(&mut |e| { rename(e, "self", HELD); true }); }
                    // The state type is generic over the impl's type parameters too
                    // (`impl<G: Brand> Nodes<G>` gives `NodesNeighbors<G>`); the method that makes
                    // it keeps its own, beside the impl's.
                    let own = (function.generics.clone(), function.any.clone(), function.bounds.clone());
                    let mut function = function;
                    function.generics = generics.iter().cloned().chain(own.0.iter().cloned()).collect();
                    function.any = any.iter().cloned().chain(own.1.iter().cloned()).collect();
                    function.bounds = bounds.iter().cloned().chain(own.2.iter().cloned()).collect();
                    // And so are the lifetimes its parameters may name (`self: &Self` of `Pick<'a>`).
                    let its = function.lifetimes.clone();
                    function.lifetimes.names = lifetimes.names.iter().chain(&its.names).cloned().collect();
                    function.lifetimes.outlives = lifetimes.outlives.iter().chain(&its.outlives).cloned().collect();
                    function.lifetimes.types = lifetimes.types.iter().chain(&its.types).cloned().collect();
                    if own.0.is_empty() && generics.is_empty() && generator::inlinable(&function) { self.inline_generators.entry(format!("{owner}.{}", function.name)).or_default().push(function.clone()); }
                    let written = function.clone();
                    self.generator_parameters(&made, &function, &at);
                    let generator::Desugared { record, mut constructor, impls: state_methods, deferred, .. } = generator::desugar(function, at.clone(), made.clone(), &self.results, generator::Lowering::Plan)?;
                    if deferred { self.deferred.push(DeferredGenerator { function: written, at: at.clone(), record: made.clone(), results: self.results.clone(), method: Some(own.clone()), first_mark: 0 }); }
                    (constructor.generics, constructor.any, constructor.bounds) = own;
                    constructor.lifetimes = Lifetimes { names: constructor.lifetimes.names.split_off(lifetimes.names.len()), ..its };
                    for (name, _) in constructor.parameters.iter_mut() { if name == HELD { *name = "self".into(); } }
                    for statement in constructor.body.iter_mut() { statement.visit_exprs_mut(&mut |e| { rename(e, HELD, "self"); true }); }
                    self.generators.push((made.clone(), at.clone()));
                    self.declared.insert(made, (home, at, false));
                    if !public { if let Declaration::Record { name, module, .. } = &record { self.private.insert(name.clone(), *module); } }
                    self.extra.push(record);
                    self.extra.extend(state_methods);
                    methods.push((constructor, method_span));
                    continue;
                }
                if !self.keyword("fn") {
                    let found = match &self.token().kind { Kind::Name(n) => format!("`{n}`"), Kind::Symbol(t) => format!("`{t}`"), _ => "something else".to_string() };
                    return Err(self.error(format!("expected method declaration: an `impl` holds methods, each starting with `fn`; found {found}")));
                }
                let mut method = self.function()?;
                if let Some(suffix) = case { Self::mark_case(&mut method, &suffix)?; }
                method.const_fn = const_fn;
                method.pure = pure;
                method.nopanic = nopanic;
                method.tailrec = tailrec;
                // A trait's methods are as visible as the trait.
                method.public = public || implements.is_some();
                if method.required { return Err(Diagnostic::new("W0100", method_span, "a method needs a body")); }
                if !method.tail_invariants.is_empty() && method.tailrec.is_none() {
                    return Err(Diagnostic::new("W0100", method.tail_invariants[0].span.clone(), "`invariant` in a function header requires `tailrec fn`"));
                }
                let call_trait = implements.as_deref().is_some_and(|t| ["WitchyFn", "WitchyOnce"].iter().any(|family| t.strip_prefix(family).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))));
                if call_trait && matches!(method.name.as_str(), "call" | "call_once") { method.made = Some(crate::ast::Made::Call); }
                methods.push((method, method_span));
            }
            self.expect(Kind::Dedent)?;
            self.generic_predicates.truncate(outer);
            return Ok(Declaration::Impl { predicates, generics, lifetimes, any, bounds, nosuspend, implements, trait_arguments, target, outputs, output_lifetimes, methods, span });
        }
        let module = self.module();
        // `capability Table:` and its fields: a sealed type that holds authority and the
        // policy data beside it (book: "Capabilities that carry policy").
        let capability = matches!(&self.token().kind, Kind::Name(n) if n == "capability");
        let sealed = capability || (matches!(&self.token().kind, Kind::Name(n) if n == "sealed")
            && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "type"));
        if sealed { self.take(); }
        if capability || self.keyword("type") {
            let span = self.token().span.clone();
            let name = self.name()?;
            Self::language_name(&name, "type", &span)?;
            if capability && grantable { self.grantable.push(name.clone()); } else if capability { self.capabilities.push(name.clone()); }
            let mut lifetime_params = Lifetimes::default();
            let mut type_defaults = Vec::new();
            let (generics, mut any, mut bounds, quiet) = self.generic_list(&mut lifetime_params, Some(&mut type_defaults))?;
            let mut predicates = Vec::new();
            if self.keyword("where") {
                self.where_clauses(&generics, &mut any, &mut bounds, &mut lifetime_params, Some(&mut predicates))?;
            }
            if !lifetime_params.outlives.is_empty() || !lifetime_params.types.is_empty() || quiet.contains(&true) {
                return Err(Diagnostic::new("W0100", span, "a data declaration takes trait bounds on its type parameters"));
            }
            let lifetimes = lifetime_params.names;
            let mut unmoved = Vec::new();
            for (index, list) in bounds.iter_mut().enumerate() {
                if list.iter().any(|bound| bound == "?Move") {
                    unmoved.push(index);
                    list.retain(|bound| bound != "?Move");
                }
            }
            if !type_defaults.is_empty() || !predicates.is_empty() || bounds.iter().any(|list| !list.is_empty()) {
                self.data_bounds.push(DataBounds {
                    predicates, type_defaults,
                    name: name.clone(), arity: generics.len(), parameters: generics.clone(),
                    any, bounds, projections: Vec::new(), span: span.clone(),
                });
            }
            // `type Score derive(Eq, Hash, Before):` (book: appendix-operators.md).
            // A recipe from a library (`keys.Key`, `keys.Key(by: id)`, parser/recipe.rs): the
            // recipe, its selection of fields (empty: all), and where it was named.
            let mut recipes: Vec<(recipe::Recipe, Vec<String>, Option<String>, std::ops::Range<usize>)> = Vec::new();
            let mut json = derive::Json::default();
            let derived = if self.keyword("derive") {
                self.expect(Kind::Symbol("("))?;
                let mut names = Vec::new();
                loop {
                    let at = self.token().span.clone();
                    let first = self.name()?;
                    let found = if matches!(self.token().kind, Kind::Symbol(".")) {
                        let Some(file) = self.qualifier(&first) else {
                            return Err(Diagnostic::new("W0401", at, format!("`{first}` is not a module this file imports")));
                        };
                        self.take();
                        let inner = self.name()?;
                        let Some(recipe) = self.recipes.get(&(file, inner.clone())).cloned() else {
                            return Err(Diagnostic::new("W0401", at, format!("the module `{first}` declares no derive recipe `{inner}`")));
                        };
                        if !recipe.public {
                            return Err(Diagnostic::new("W0401", at, format!("the derive recipe `{inner}` is private to the module `{first}`; that module marks what it offers with `pub`")));
                        }
                        Some(recipe)
                    } else if matches!(first.as_str(), "Eq" | "Hash" | "Before" | "Discard") { None } else { self.recipes.get(&(self.module(), first.clone())).cloned() };
                    match found {
                        Some(recipe) => {
                            let mut selection = Vec::new();
                            // `for: Type` (the recipe's `For`, as `Query(for: NameKey)`), then
                            // `by: fields`, each optional.
                            let mut for_type = None;
                            if self.symbol("(") {
                                if self.keyword("for") {
                                    if !self.symbol(":") { return Err(self.error("a derive recipe takes the type it is for as `for: Type`")); }
                                    for_type = Some(self.ty()?.render());
                                    if !self.symbol(",") { self.expect(Kind::Symbol(")"))?; recipes.push((recipe, selection, for_type, at)); if !self.symbol(",") { break; } continue; }
                                }
                                if !self.keyword("by") || !self.symbol(":") { return Err(self.error("a derive recipe takes the fields it is by: `Key(by: id)`, after any `for: Type`")); }
                                loop {
                                    selection.push(self.name()?);
                                    if !self.symbol(",") { break; }
                                }
                                self.expect(Kind::Symbol(")"))?;
                            }
                            recipes.push((recipe, selection, for_type, at));
                        }
                        // Resolve existing module recipes first, including ones named like a codec.
                        None if matches!(first.as_str(), "ReadJson" | "ToJson") => {
                            let style = if self.symbol("(") {
                                if !self.keyword("array") {
                                    return Err(self.error("a JSON derive takes only the optional argument 'array'"));
                                }
                                self.expect(Kind::Symbol(")"))?;
                                derive::JsonShape::Array
                            } else { derive::JsonShape::Object };
                            let slot = if first == "ReadJson" { &mut json.read } else { &mut json.write };
                            if slot.replace(style).is_some() {
                                return Err(Diagnostic::new("W0100", at, format!("{first} was already derived for this record")));
                            }
                        }
                        None if matches!(first.as_str(), "Eq" | "Hash" | "Before" | "Discard") => names.push(first),
                        None => return Err(Diagnostic::new("W0100", at, format!("`derive` makes `Eq`, `Hash`, `Before`, `Discard`, `ReadJson` and `ToJson`, or a recipe a module declares (`keys.Key`), not `{first}`"))),
                    }
                    if !self.symbol(",") { break; }
                }
                self.expect(Kind::Symbol(")"))?;
                names
            } else { Vec::new() };
            if !unmoved.is_empty() && (capability || matches!(self.token().kind, Kind::Symbol("="))) {
                return Err(Diagnostic::new("W0100", span, "`?Move` is said of a record's type parameter: a record holding no value of it inline (a reference, a `Box`, or a marker) may be given a `!Move` type"));
            }
            self.unmoved.extend(unmoved.iter().map(|index| (name.clone(), *index)));
            if !json.is_empty() {
                if !lifetimes.is_empty() || matches!(self.token().kind, Kind::Symbol("=")) {
                    return Err(Diagnostic::new("W0100", span, "a JSON derive requires a record without lifetime parameters"));
                }
                if let Some(g) = generics.iter().find(|g| matches!(g.as_str(),
                    "JsonReader" | "JsonWriter" | "ReadJson" | "ToJson" | "Discard" | "Option" | "Result" | "Allocator" | "JsonError"))
                {
                    return Err(Diagnostic::new("W0100", span, format!("a JSON derive uses {g} as a type name. Rename this type parameter")));
                }
            }
            if !sealed && self.symbol("=") {
                let ty = if self.keyword("impl") { self.opaque_result()? } else { self.ty()? };
                if self.keyword("where") {
                    if !generics.is_empty() || !lifetimes.is_empty()
                        || !matches!(&ty, Type::Named(n,args) if matches!(n.as_str(),
                            "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "Bool") && args.is_empty()) {
                        return Err(self.error("a refinement needs an integer or Bool base supported by scalar contracts"));
                    }
                    let mut condition = self.spec_clause()?;
                    condition.visit_mut(&mut |e| {
                        if matches!(&e.kind, Expression::Name(n) if n=="self") {
                            e.kind = Expression::Name("#scalar".into());
                        }
                        false
                    });
                    return Ok(Declaration::Record { name, lifetimes, generics, module, span,
                        sealed:true, fields:vec![("#scalar".into(),ty)], conditions:vec![condition],
                        invariants:vec![] });
                }
                self.expect(Kind::Newline)?;
                return Ok(Declaration::Alias { name, lifetimes, generics, ty });
            }
            self.open_block()?;
            let mut fields = Vec::new();
            let mut invariants = Vec::new();
            let mut conditions = Vec::new();
            let mut variants = Vec::new();
            while !self.at(&Kind::Dedent) {
                // A member with no `:` after its name is a variant, not a field.
                let variant = matches!(&self.token().kind, Kind::Name(n) if n != "invariant")
                    && !matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol(":")));
                if variant {
                    let name = self.name()?;
                    let payload = self.held()?;
                    variants.push((name, payload));
                } else if self.keyword("invariant") {
                    let condition = self.spec_clause()?;
                    // The older `invariant predicate(field, ...)` form is still recorded for the previous lowering.
                    if let Expression::Call(callee, arguments) = &condition.kind {
                        let fields = arguments.iter().filter_map(|a| if let Expression::Name(n) = &a.kind { Some(n.clone()) } else { None }).collect::<Vec<_>>();
                        if let (Expression::Name(predicate), true) = (&callee.kind, fields.len() == arguments.len()) {
                            invariants.push(Invariant { predicate: predicate.clone(), fields });
                        }
                    }
                    conditions.push(condition);
                    continue;
                } else {
                    // A field's type may name `'self.field`, a sibling's heap contents (§8).
                    self.self_fields = true;
                    let field = self.typed_name();
                    self.self_fields = false;
                    fields.push(field?);
                }
                self.expect(Kind::Newline)?;
            }
            self.expect(Kind::Dedent)?;
            if !variants.is_empty() {
                if !json.is_empty() {
                    return Err(Diagnostic::new("W0100", span, "a JSON derive requires a record with named fields"));
                }
                if sealed || !fields.is_empty() || !conditions.is_empty() {
                    return Err(self.error("a type lists either fields or variants; variants cannot be sealed or carry an invariant yet"));
                }
                if let Some((_, _, _, at)) = recipes.iter().find(|(_, selection, _, _)| !selection.is_empty()) {
                    return Err(Diagnostic::new("W0100", at.clone(), "a sum type has variants, not fields: a recipe over it takes no `by:`"));
                }
                if !derived.is_empty() {
                    // The impls name the variants; a constant of the same name would stand in for one
                    // (review: the generated source then failed to lex, reported inside the library).
                    if let Some((variant, _)) = variants.iter().find(|(v, _)| self.constants.contains_key(v)) {
                        let variant = variant.split('@').next().unwrap_or(variant);
                        return Err(Diagnostic::new("W0100", span.clone(), format!("the variant `{variant}` has a constant's name, so it cannot be named in the derived impls: rename one")));
                    }
                    let source = derive::sum_source(&name, &generics, &variants, &derived);
                    let mut tokens = lex_written(&source)?;
                    respan(&mut tokens, |_| span.clone());
                    let mut written = Parser::written(tokens, &self.modules);
                    loop {
                        while matches!(written.token().kind, Kind::Newline) { written.take(); }
                        if matches!(written.token().kind, Kind::End) { break; }
                        let declaration = mark_derived(written.declaration()?);
                        self.extra.push(declaration);
                    }
                    self.extra.append(&mut written.extra);
                }
                // Recipes over the variants (2026-11-19, the user's call): each variant with how many
                // values it holds, which the recipe binds only in that variant's arm.
                let shape: Vec<(String, usize)> = variants.iter().map(|(v, ty)| (v.clone(), match ty {
                    None => 0,
                    Some(Type::Record(fields)) => fields.len(),
                    Some(_) => 1,
                })).collect();
                for (recipe, _, for_type, at) in &recipes {
                    if let Some(parameter) = generics.iter().find(|g| recipe::writes_word(&recipe.body, g)) {
                        return Err(Diagnostic::new("W0100", at.clone(), format!("`{name}`'s type parameter `{parameter}` is a name the derive recipe writes: rename the parameter")));
                    }
                    self.apply_recipe(recipe, &name, &generics, for_type.as_deref(), at, &span, recipe::Shape::Variants(&shape))?;
                }
                return Ok(Declaration::Sum { name, lifetimes, generics, variants, span: span.clone(), module });
            }
            if generics.is_empty() { self.record_fields.insert(name.clone(), fields.iter().map(|(_, t)| t.clone()).collect()); }
            for (recipe, selection, for_type, at) in &recipes {
                // The fields it is by, each one of the type's and named once; all of them otherwise.
                let declared: std::collections::BTreeMap<_, _> = fields.iter().map(|(f, t)| (f.as_str(), t)).collect();
                let mut chosen = Vec::new();
                if selection.is_empty() {
                    chosen.extend(fields.iter().map(|(f, t)| (f.as_str(), t)));
                } else {
                    for (index, field) in selection.iter().enumerate() {
                        let Some(&ty) = declared.get(field.as_str()) else {
                            return Err(Diagnostic::new("W0100", at.clone(), format!("`{name}` has no field `{field}` to derive by")));
                        };
                        if selection[..index].contains(field) {
                            return Err(Diagnostic::new("W0100", at.clone(), format!("the field `{field}` is named twice")));
                        }
                        chosen.push((field.as_str(), ty));
                    }
                }
                // A type parameter named like a word the recipe writes would take that word's
                // place in the recipe's code (seventh review: `Pair<Unit>` turned the recipe's
                // private `Unit` into the parameter, and another type's impl ran).
                if let Some(parameter) = generics.iter().find(|g| recipe::writes_word(&recipe.body, g)) {
                    return Err(Diagnostic::new("W0100", at.clone(), format!("`{name}`'s type parameter `{parameter}` is a name the derive recipe writes: rename the parameter")));
                }
                self.apply_recipe(recipe, &name, &generics, for_type.as_deref(), at, &span, recipe::Shape::Fields(&chosen))?;
            }
            if !derived.is_empty() {
                let source = derive::source(&name, &generics, &fields, &derived, invariants.is_empty() && conditions.is_empty());
                let mut tokens = lex_written(&source)?;
                respan(&mut tokens, |_| span.clone());
                let mut written = Parser::written(tokens, &self.modules);
                loop {
                    while matches!(written.token().kind, Kind::Newline) { written.take(); }
                    if matches!(written.token().kind, Kind::End) { break; }
                    let declaration = mark_derived(written.declaration()?);
                    self.extra.push(declaration);
                }
                self.extra.append(&mut written.extra);
            }
            if !json.is_empty() {
                let mut source = String::new();
                json.append(&mut source, &name, &generics, &fields);
                let mut tokens = lex_written(&source)?;
                respan(&mut tokens, |_| span.clone());
                self.written_impls(tokens, &name, None)?;
            }
            return Ok(Declaration::Record {
                lifetimes,
                name,
                generics,
                fields,
                invariants,
                conditions,
                sealed,
                module,
                span,
            });
        }
        // Say what was found, and for a word other languages declare with, what to write instead.
        let found = match &self.token().kind {
            Kind::Name(n) => format!("`{n}`"),
            Kind::Symbol(s) => format!("`{s}`"),
            Kind::Integer(_) | Kind::Float(_) | Kind::Duration(_) => "a number".to_string(),
            Kind::Text(_) => "a text literal".to_string(),
            // A line indented under nothing: the block it belongs to ended above it.
            Kind::Indent => "an indented line: the line above it does not open a block (it does not end with `:`), or the block it belongs to ended earlier".to_string(),
            _ => "something else".to_string(),
        };
        let hint = match &self.token().kind {
            Kind::Name(n) if matches!(n.as_str(), "const" | "static") => ": declare a constant with `const NAME = value` or `const NAME = static(allocator):`",
            Kind::Name(n) if n == "var" => ": a module has no variables; a constant is written `let NAME = value`",
            Kind::Name(n) if matches!(n.as_str(), "struct" | "enum" | "class" | "record") => ": records and sums are both declared with `type`",
            Kind::Name(n) if matches!(n.as_str(), "def" | "func" | "function" | "fun") => ": functions are declared with `fn`",
            // A statement at the top level (the most common way here: a line that lost its indent).
            Kind::Name(n) if matches!(n.as_str(), "return" | "if" | "for" | "while" | "match" | "break" | "continue") || self.statement_follows() =>
                ": this line reads as a statement, and a statement belongs inside a function: indent it under the one it is part of",
            _ => "",
        };
        Err(self.error(format!("expected a declaration (`fn`, `type`, `impl`, `trait`, `lemma` or `capability`), found {found}{hint}")))
    }
    /// Whether the name at the cursor is followed by what starts a statement's rest: a call, a
    /// field or method, or an assignment (`console.line(...)`, `total += 1`, `main()`).
    fn statement_follows(&self) -> bool {
        matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind),
            Some(Kind::Symbol("." | "(" | "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "[")))
    }
    /// The file the current token was written in.
    /// `shapes.Square` where `name` is `shapes`, an imported module: the variant or type it
    /// offers, checked. Any other name is itself.
    fn unqualified(&mut self, name: String) -> Result<String, Diagnostic> {
        let Some(file) = self.qualifier(&name) else { return Ok(name) };
        if !matches!(self.token().kind, Kind::Symbol(".")) { return Ok(name); }
        self.take();
        let at = self.token().span.clone();
        let inner = self.name()?;
        self.offered(&name, file, &inner, at)?;
        Ok(inner)
    }
    /// The file this one imports under `name`, if it does.
    fn qualifier(&self, name: &str) -> Option<u32> {
        let here = self.module();
        self.imports.iter().find(|(from, imported, _)| *from == here && imported == name).map(|(_, _, file)| *file)
    }
    /// Whether the module `module` (file `file`) offers the type or variant `name`.
    fn offered(&self, module: &str, file: u32, name: &str, at: std::ops::Range<usize>) -> Result<(), Diagnostic> {
        let declared = self.declared.get(name).filter(|(home, _, function)| *home == file && !function).map(|_| !self.private.contains_key(name))
            .or_else(|| self.variants.get(name).filter(|(home, _)| *home == file).map(|(_, public)| *public));
        match declared {
            Some(true) => Ok(()),
            Some(false) => Err(Diagnostic::new("W0401", at, format!("`{name}` is private to the module `{module}`; that module marks what it offers with `pub`"))),
            None => Err(Diagnostic::new("W0401", at, format!("the module `{module}` offers no type or constructor `{name}`"))),
        }
    }
    /// The impls a derive recipe writes for the type `name`, over its fields or its variants
    /// (`recipe::Shape`), read with definition-site resolution and pushed beside the program's.
    fn apply_recipe(&mut self, recipe: &recipe::Recipe, name: &str, generics: &[String], for_type: Option<&str>, at: &std::ops::Range<usize>, span: &std::ops::Range<usize>, shape: recipe::Shape) -> Result<(), Diagnostic> {
        let recipe::Expanded { text: source, replaced, lines } = recipe::expand(recipe, name, generics, for_type, shape)
            .map_err(|why| Diagnostic::new("W0100", recipe.at..recipe.at, why))?;
        // The body line each written offset came from (review: lexer spans were offsets into
        // the written text, so they named another file).
        let line_of = |at: usize| lines[lines.partition_point(|(start, _)| *start <= at).saturating_sub(1)].1.clone();
        let mut tokens = lex_written(&source).map_err(|error| {
            // The lexer's offsets are into the escaped text: `@` and `#` grew.
            let (mut left, mut plain) = (error.span.start, source.len().saturating_sub(1));
            for (at, byte) in source.bytes().enumerate() {
                let grown = match byte { b'@' => "__witchy_at__".len(), b'#' => "__witchy_hash__".len(), _ => 1 };
                if left < grown { plain = at; break; }
                left -= grown;
            }
            Diagnostic::new("W0100", line_of(plain), format!("the recipe writes code that does not read: {}", error.message))
        })?;
        // Definition-site resolution (2026-11-19, the user's call): a token the recipe wrote
        // is read in the recipe's file, so its helpers, imports and types are the ones its
        // author meant wherever the recipe is applied, and the methods it writes belong to
        // that file; the words the derive put in (the type, `For`, the fields) keep the type's
        // span and are read in the type's file. The lexer read the text with `@` and `#`
        // escaped (longer), so the replaced ranges are moved to its offsets first.
        let mut escaped = Vec::with_capacity(source.len() + 1);
        let mut grown = 0;
        for (at, byte) in source.bytes().enumerate() {
            escaped.push(at + grown);
            grown += match byte { b'@' => "__witchy_at__".len() - 1, b'#' => "__witchy_hash__".len() - 1, _ => 0 };
        }
        escaped.push(source.len() + grown);
        let derive_words: Vec<std::ops::Range<usize>> = replaced.iter().map(|r| escaped[r.start]..escaped[r.end]).collect();
        // Every other token carries the span of the body line it was written from, so an error in
        // it is reported there (it was reported at the recipe's header).
        let plain_lines: Vec<(usize, std::ops::Range<usize>)> = lines.iter().map(|(start, from)| (escaped[*start], from.clone())).collect();
        let written_from = |at: usize| plain_lines[plain_lines.partition_point(|(start, _)| *start <= at).saturating_sub(1)].1.clone();
        respan(&mut tokens, |token| if derive_words.iter().any(|r| r.contains(&token.span.start)) { span.clone() } else { written_from(token.span.start) });
        // Names private to a file and shared with another are spelled `Name@file` by then,
        // as in the recipe's own file's code (parser/private_types.rs).
        self.renamer.rename(&mut tokens)?;
        let file_index = |at: usize| self.modules.iter().filter(|first| **first <= at).count().saturating_sub(1) as u32;
        // The type `For` stands for, read as a type in the deriving file (its words renamed as
        // that file's are); the checker resolves it, through aliases and references, to decide
        // what the recipe may not reach (review round 4: an alias and a `&mut` slipped past a
        // check of the written name).
        let mut for_parsed = None;
        if let Some(given) = for_type {
            let refuse = |why: String| Diagnostic::new("W0100", at.clone(), format!("`for: {given}` names a type: {why}"));
            let mut words = lex_written(given).map_err(|error| refuse(error.message.to_string()))?;
            for token in &mut words { token.span = span.clone(); }
            self.renamer.rename(&mut words)?;
            let end = words.last().map(|t| t.span.clone()).unwrap_or_else(|| span.clone());
            words.push(Token { kind: Kind::End, span: end });
            let mut reading = Parser::written(words, &self.modules);
            let parsed = reading.ty().map_err(|error| refuse(error.message.to_string()))?;
            while matches!(reading.token().kind, Kind::Newline) { reading.take(); }
            if !matches!(reading.token().kind, Kind::End) { return Err(refuse("more follows the type".to_string())); }
            for_parsed = Some(parsed);
        }
        self.derived.push(Derived { recipe: recipe.at..recipe.end, recipe_module: file_index(recipe.at), site: span.clone(), module: file_index(span.start), target: name.to_string(), for_type: for_parsed });
        self.written_impls(tokens, name, Some(at))
    }

    // Built-in derives can also introduce literals, such as JSON keys. Give
    // both kinds of expansion the enclosing module's visibility and indexes.
    fn written_impls(&mut self, tokens: Vec<Token>, name: &str, recipe: Option<&std::ops::Range<usize>>) -> Result<(), Diagnostic> {
        let mut written = Parser::written(tokens, &self.modules);
        // The program's own literal table, so a recipe's text literal gets the program's
        // index for its text (review of slice 1: with a table of its own, thrown away
        // after, a literal compiled to another literal's text).
        written.texts = std::mem::take(&mut self.texts);
        written.formats = self.formats;
        loop {
            while matches!(written.token().kind, Kind::Newline) { written.take(); }
            if matches!(written.token().kind, Kind::End) { break; }
            // An error in what the recipe wrote names the recipe (it was reported at the type with no
            // word of where the code came from).
            let declaration = written.declaration().map_err(|error| {
                if recipe.is_none() { return error; }
                Diagnostic::new(error.code, error.span.clone(), format!("{} (in the code the derive recipe writes for `{name}`)", error.message))
            })?;
            // Impls only (review: a recipe's `fn` or `type` landed in the type's module,
            // and a second type using it collided).
            if let Some(at) = recipe && !matches!(declaration, Declaration::Impl { .. }) {
                self.texts = std::mem::take(&mut written.texts);
                return Err(Diagnostic::new("W0100", at.clone(), "a derive recipe writes impls (`impl Trait for Self:`), nothing else"));
            }
            self.extra.push(declaration);
        }
        self.texts = std::mem::take(&mut written.texts);
        self.formats = written.formats;
        self.extra.append(&mut written.extra);
        // The types it names are checked for privacy as the type's own code is (review:
        // a recipe reached another module's private type).
        self.uses.append(&mut written.uses);
        if let Some(mut derived) = written.view_uses {
            self.view_uses.get_or_insert_default().entries.append(&mut derived.entries);
        }
        Ok(())
    }
    /// Whether the trait method at the cursor (its name) has a body: a block with a statement
    /// after its `requires`, `ensures` and `keeps` clauses. A block of clauses alone is a
    /// signature with a contract.
    fn default_method_ahead(&self) -> bool {
        let mut at = self.cursor;
        while !matches!(self.read_token(at).kind, Kind::Newline | Kind::End) { at += 1; }
        if at == self.cursor || !matches!(self.read_token(at - 1).kind, Kind::Symbol(":")) || !matches!(self.read_token(at + 1).kind, Kind::Indent) { return false; }
        at += 2;
        let (mut depth, mut line) = (0usize, true);
        loop {
            match &self.read_token(at).kind {
                Kind::End => return false,
                Kind::Indent => depth += 1,
                Kind::Dedent => { if depth == 0 { return false; } depth -= 1; line = depth == 0; at += 1; continue; }
                Kind::Newline => { line = depth == 0; at += 1; continue; }
                Kind::Name(word) if line && depth == 0 => {
                    let clause = match word.as_str() {
                        "requires" | "ensures" => true,
                        "keeps" => matches!(&self.read_token(at + 1).kind, Kind::Name(_)),
                        _ => false,
                    };
                    if !clause { return true; }
                }
                _ if line && depth == 0 => return true,
                _ => {}
            }
            line = false;
            at += 1;
        }
    }
    /// A trait's default method, from the cursor (its name) to the end of its block, rewritten
    /// as the generic function it is: `Self` becomes a type parameter no source spells
    /// ([`DEFAULT_SELF`]), bounded by the trait, and the trait's own type parameters follow it:
    /// `fn name<Self: Any + Trait<K>, K: Any>(...)`. So its body is checked once, against the
    /// trait alone, as any generic function's is (docs/wasm-traits.md, "Default methods").
    fn default_method_tokens(&mut self, trait_name: &str, generics: &[String], bounds: &[Vec<String>]) {
        self.invalidate_checkpoint();
        let span = self.tokens[self.cursor].span.clone();
        let mut end = self.cursor;
        let mut depth = 0usize;
        loop {
            match &self.tokens[end].kind {
                Kind::End => break,
                Kind::Indent => depth += 1,
                Kind::Dedent => { depth -= 1; if depth == 0 { break; } }
                Kind::Name(word) if word == "Self" => self.tokens[end].kind = Kind::Name(DEFAULT_SELF.to_string()),
                _ => {}
            }
            end += 1;
        }
        let token = |kind: Kind| Token { kind, span: span.clone() };
        let word = |name: &str| token(Kind::Name(name.to_string()));
        let mut written = vec![word(DEFAULT_SELF), token(Kind::Symbol(":")), word("Any"), token(Kind::Symbol("+")), word(trait_name)];
        if !generics.is_empty() {
            written.push(token(Kind::Symbol("<")));
            for (index, generic) in generics.iter().enumerate() {
                if index > 0 { written.push(token(Kind::Symbol(","))); }
                written.push(word(generic));
            }
            written.push(token(Kind::Symbol(">")));
        }
        for (generic, slot) in generics.iter().zip(bounds) {
            written.extend([token(Kind::Symbol(",")), word(generic), token(Kind::Symbol(":")), word("Any")]);
            for bound in slot { written.extend([token(Kind::Symbol("+")), word(bound)]); }
        }
        // The method's own type parameters, where it has them, come after these.
        let own = matches!(self.tokens[self.cursor + 1].kind, Kind::Symbol("<"));
        if own {
            // Method lifetimes precede every type parameter, including
            // the receiver and trait inputs inserted here. Keep each
            // outlives clause with its binder.
            let mut at = self.cursor + 2;
            while matches!(self.tokens.get(at).map(|t| &t.kind), Some(Kind::Lifetime(_))) {
                at += 1;
                while matches!(self.tokens.get(at).map(|t| &t.kind),
                    Some(Kind::Symbol(":" | "+") | Kind::Lifetime(_))) { at += 1; }
                if !matches!(self.tokens.get(at).map(|t| &t.kind), Some(Kind::Symbol(","))) {
                    // On malformed input keep the missing separator for
                    // generic_list to diagnose.
                    if matches!(self.tokens.get(at).map(|t| &t.kind), Some(Kind::Symbol(">"))) {
                        written.insert(0, token(Kind::Symbol(",")));
                    }
                    break;
                }
                at += 1;
            }
            if !matches!(self.tokens.get(at).map(|t| &t.kind), Some(Kind::Symbol(">"))) {
                written.push(token(Kind::Symbol(",")));
            }
            self.tokens.splice(at..at, written);
        }
        else { written.insert(0, token(Kind::Symbol("<"))); written.push(token(Kind::Symbol(">"))); self.tokens.splice(self.cursor + 1..self.cursor + 1, written); }
    }
    /// What a default method parsed so (`default_method_tokens`) is: the function that holds
    /// its body ([`default_function`]), among the program's functions, and the signature the
    /// trait lists, with `Self` as its implementations write it.
    fn default_method(&mut self, trait_name: &str, generics: &[String], mut function: Function, at: &std::ops::Range<usize>) -> Result<Option<Function>, Diagnostic> {
        if function.required || function.body.is_empty() { return Err(Diagnostic::new("W0100", at.clone(), "a trait's default method has a body: statements after its clauses")); }
        let inherited = 1 + generics.len();
        // A narrowed helper is available only where its extra premises hold.
        // A call reaches the helper directly (check/methods.rs `provided`).
        if function.inherited > 0 {
            function.name = default_function(trait_name, &function.name);
            function.public = true;
            self.extra.push(Declaration::Function(function));
            return Ok(None);
        }
        fn written(ty: &Type) -> Type {
            match ty {
                Type::Named(name, arguments) => {
                    let name = match name.strip_prefix(DEFAULT_SELF) { Some(rest) if rest.is_empty() || rest.starts_with('.') => format!("Self{rest}"), _ => name.clone() };
                    Type::Named(name, arguments.iter().map(written).collect())
                }
                Type::Borrow { mutable, inner, lifetime } => Type::Borrow { mutable: *mutable, inner: Box::new(written(inner)), lifetime: lifetime.clone() },
                Type::Array { element, length } => Type::Array { element: Box::new(written(element)), length: *length },
                Type::Slice(inner) => Type::Slice(Box::new(written(inner))),
                Type::Record(fields) => Type::Record(fields.iter().map(|(n, t)| (n.clone(), written(t))).collect()),
                Type::Union(variants) => Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(written))).collect()),
                Type::Unit | Type::Lifetime(_) => ty.clone(),
            }
        }
        let mut signature = function.clone();
        signature.body = Vec::new();
        signature.quiet = Vec::new();
        signature.required = true;
        signature.public = true;
        signature.generics.drain(..inherited);
        signature.any.drain(..inherited);
        signature.bounds.drain(..inherited);
        signature.nosuspend.drain(..inherited.min(signature.nosuspend.len()));
        for (_, ty) in &mut signature.parameters { *ty = written(ty); }
        signature.result = written(&signature.result);
        signature.clauses(&mut |expr, binder| {
            if binder == Some(DEFAULT_SELF) { return; }
            expr.visit_mut(&mut |e| {
                if let Expression::Name(n) = &mut e.kind && n == DEFAULT_SELF { *n = "Self".into(); }
                false
            });
        });
        for (ty, _) in &mut signature.predicates { *ty = written(ty); }
        for b in signature.bounds.iter_mut().chain(signature.predicates.iter_mut().map(|(_, bs)| bs)).flatten() {
            if b.contains(DEFAULT_SELF) { *b = b.replace(DEFAULT_SELF, "Self"); }
        }
        function.name = default_function(trait_name, &function.name);
        function.public = true;
        self.extra.push(Declaration::Function(function));
        Ok(Some(signature))
    }
    /// `Self` in an impl block is the implementing type as the header writes it, with its type
    /// arguments (`Pair<T>`); before `(` or `.` (a constructor, a static call) it is the type's
    /// name alone, as a constructor or call names a generic type (2026-11-19, the user's call).
    /// The block's tokens from the cursor are rewritten; a view receiver's `self: Self { ... }`
    /// keeps its word.
    fn self_is(&mut self, head: std::ops::Range<usize>, blanket: bool) {
        self.note_token_read(head.end);
        let written: Vec<Token> = self.tokens[head].to_vec();
        let bare = written.iter().position(|t| matches!(t.kind, Kind::Symbol("<"))).map_or(written.len(), |i| i);
        let mut depth = 0usize;
        let mut at = self.cursor;
        while at < self.tokens.len() {
            match &self.read_token(at).kind {
                Kind::Indent => depth += 1,
                Kind::Dedent => { if depth == 0 { break; } depth -= 1; }
                Kind::End => break,
                Kind::Name(word) if word == "Self" => {
                    let view = at >= 2 && matches!(&self.read_token(at - 2).kind, Kind::Name(w) if w == "self") && matches!(self.read_token(at - 1).kind, Kind::Symbol(":"))
                        && matches!(self.peek_token(at + 1).map(|t| &t.kind), Some(Kind::Symbol("{")));
                    let member = matches!(self.peek_token(at + 1).map(|t| &t.kind), Some(Kind::Symbol(".")));
                    if member && matches!(written.first().map(|t| &t.kind), Some(Kind::Symbol("&" | "("))) {
                        // Keep Self.WIDTH on the whole receiver. Replacing
                        // Self with &T here would instead borrow T.WIDTH.
                    } else if blanket && member
                        && let [Token { kind: Kind::Name(root), .. }] = written.as_slice() {
                        self.invalidate_checkpoint();
                        self.tokens[at].kind = Kind::Name(format!("{IMPL_SELF}{root}"));
                    } else if !view {
                        let used = if matches!(self.peek_token(at + 1).map(|t| &t.kind), Some(Kind::Symbol("(" | "."))) { &written[..bare] } else { &written[..] };
                        let span = self.read_token(at).span.clone();
                        let replacement: Vec<Token> = used.iter().map(|t| Token { span: span.clone(), ..t.clone() }).collect();
                        let count = replacement.len();
                        self.invalidate_checkpoint();
                        self.tokens.splice(at..at + 1, replacement);
                        at += count;
                        continue;
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }
    fn module(&self) -> u32 {
        let at = self.token().span.start;
        self.modules.iter().filter(|start| **start <= at).count().saturating_sub(1) as u32
    }
    // Check written requirements before elaboration adds the premises
    // implied by well-formed inputs. Those are available in every call.
    fn mark_case(f: &mut Function, suffix: &str) -> Result<(), Diagnostic> {
        if f.bounds.iter().flatten().any(|b| b != "?Move") || !f.predicates.is_empty() || f.nosuspend.contains(&true) {
            return Err(Diagnostic::new("W0401", f.span.clone(), "structural case parameters cannot add requirements"));
        }
        f.name.push_str(suffix);
        Ok(())
    }
    // '$' cannot be spelled in a source identifier.
    fn specialization(&mut self) -> Result<Option<String>, Diagnostic> {
        if !self.keyword("specialize") { return Ok(None); }
        self.expect(Kind::Symbol("<"))?;
        let types = self.parameters(">", |parser| parser.ty().map(|ty| ty.render()))?;
        if !matches!(&self.token().kind, Kind::Name(n) if matches!(n.as_str(), "fn" | "pure" | "nopanic" | "tailrec")) {
            return Err(self.error("a specialization needs a function body"));
        }
        Ok(Some(["$case$", &types.join(",")].concat()))
    }

    fn function(&mut self) -> Result<Function, Diagnostic> { self.function_with_trait(0) }
    fn function_with_trait(&mut self, trait_slots: usize) -> Result<Function, Diagnostic> {
        // A method's own type and lifetime parameters are not in scope in the next method.
        let outer = self.generic_scope.len();
        let outer_lifetimes = self.lifetime_scope.len();
        let outer_bounds = self.generic_bounds.len();
        let function = self.function_inner(trait_slots);
        self.generic_bounds.truncate(outer_bounds);
        self.generic_scope.truncate(outer);
        self.lifetime_scope.truncate(outer_lifetimes);
        function
    }
    /// `impl Trait + 'a`: the traits the hidden type implements, and the lifetimes it may
    /// borrow at (`Type::Lifetime` among the bounds; `'_` an elided one).
    fn opaque_result(&mut self) -> Result<Type, Diagnostic> {
        let mut bounds = Vec::new();
        loop {
            if let Kind::Lifetime(name) = self.token().kind.clone() {
                let at = self.take().span.clone();
                self.used_lifetime(&name, &at)?;
                if name.starts_with("'self") { return Err(Diagnostic::new("W0100", at, "an opaque return borrows at a lifetime of the function's (`impl Trait + 'a`)")); }
                bounds.push(Type::Lifetime(name));
                if !self.symbol("+") { break; }
                continue;
            }
            let at = self.token().span.clone();
            let trait_name = self.name()?;
            self.type_use(&trait_name, at);
            let arguments = if self.symbol("<") {
                self.parameters(">", Self::bound_argument)?
            } else {
                Vec::new()
            };
            bounds.push(Type::Named(trait_name, arguments));
            if !self.symbol("+") {
                break;
            }
        }
        Ok(Type::Named("#OpaqueResult".into(), bounds))
    }

    fn function_inner(&mut self, trait_slots: usize) -> Result<Function, Diagnostic> {
        let start = self.token().span.clone();
        let module = self.module();
        let name = self.name()?;
        let mut lifetimes = Lifetimes::default();
        let (mut generics, mut any, mut bounds, mut nosuspend) = self.bounded_generics(&mut lifetimes)?;
        let outer_quiet = std::mem::take(&mut self.quiet);
        self.expect(Kind::Symbol("("))?;
        self.fn_types = true;
        // `by: U64 = 10`: a default, a literal, for parameters after all those without one.
        let parameters = self.parameters(")", |parser| {
            parser.impl_parameters = true;
            let named = parser.typed_name();
            parser.impl_parameters = false;
            let named = named?;
            let default = if parser.symbol("=") {
                let value = parser.expression(0)?;
                let literal = |e: &Expr| matches!(e.kind, Expression::Integer(_) | Expression::Float(_) | Expression::Bool(_));
                let site = matches!(&value.kind, Expression::SourceSite(label) if label.is_empty());
                if !(site || literal(&value) || matches!(&value.kind, Expression::Unary("-", inner) if literal(inner))) {
                    return Err(Diagnostic::new("W0100", value.span, "a parameter's default is a number or a Bool written out"));
                }
                Some(value)
            } else { None };
            Ok((named, default))
        });
        self.fn_types = false;
        let (mut parameters, mut defaults): (Vec<(String, Type)>, Vec<Option<Expr>>) = parameters?.into_iter().unzip();
        // `x: impl Show` is `<Impl#n: Show>` and `x: Impl#n`, a type parameter of its own each.
        for (index, (_, ty)) in parameters.iter_mut().enumerate() {
            if let Type::Named(name, _) = ty && let Some(bound) = name.strip_prefix("impl#") {
                let fresh = format!("Impl#{index}");
                generics.push(fresh.clone()); any.push(false); bounds.push(vec![bound.to_string()]); nosuspend.push(false);
                self.generic_scope.push(fresh.clone());
                *ty = Type::Named(fresh, Vec::new());
            }
        }
        if let Some(first) = defaults.iter().position(Option::is_some) && defaults[first..].iter().any(Option::is_none) {
            return Err(Diagnostic::new("W0100", start.clone(), "parameters with a default come after all those without one"));
        }
        // A view receiver is one reference parameter per field it lists (`self#count:
        // &mut #FieldOf<count>`, typed when the impl is lifted: methods.rs).
        self.view = Vec::new();
        if let Some((_, Type::Named(view, fields))) = parameters.first() && view == "#View" {
            let fields = fields.clone();
            let mut expanded = Vec::new();
            for field in &fields {
                let Type::Named(name, mark) = field else { unreachable!("a view lists names") };
                if self.view.iter().any(|(n, _)| n == name) { return Err(Diagnostic::new("W0100", start.clone(), "a view receiver lists each field once")); }
                self.view.push((name.clone(), !mark.is_empty()));
                expanded.push((format!("self#{name}"), Type::borrow(!mark.is_empty(), Type::Named("#FieldOf".into(), vec![Type::Named(name.clone(), Vec::new())]))));
            }
            let added = expanded.len();
            parameters.splice(0..1, expanded);
            defaults.splice(0..1, std::iter::repeat_n(None, added));
        }
        if parameters.iter().skip(1).any(|(_, t)| matches!(t, Type::Named(v, _) if v == "#View")) { return Err(Diagnostic::new("W0100", start.clone(), "only a method's first parameter, `self`, may be a view")); }
        // A function's parameters are bound one level inside it: its body's own level.
        let level = self.indent + 1;
        let mut callback_effects = Vec::new();
        self.fn_locals = self.function_parameters(&mut generics, &mut any, &mut bounds, &mut nosuspend, &mut callback_effects, &mut parameters)?.into_iter().map(|n| (n, level)).collect();
        self.scope_types = parameters.iter().map(|(n, t)| LocalType {
            name: n.clone(), ty: Some(t.clone()), level, at: 0, integer: false,
        }).collect();
        // A function may return a closure: `-> fn(U64) -> U64` (closure.rs `returned`).
        self.fn_types = true;
        let result = if self.symbol("->") {
            if self.keyword("impl") { self.opaque_result() } else { self.ty() }
        } else {
            Ok(Type::Unit)
        };
        self.fn_types = false;
        let result = result?;
        // `-> T suspends`: this function may pause its task (docs/design-async.md).
        let suspends = self.keyword("suspends");
        let excludes = self.execution_promises()?;
        // A parameter made generic by the signature has `nosuspend` where its function type says so.
        nosuspend.resize(generics.len(), false);
        let mut predicates = Vec::new();
        // A requirement on Self or a trait input yields a conditional
        // helper. Method parameters belong to the overridable signature.
        let inherited = if self.keyword("where") && self.where_clauses(
            &generics, &mut any, &mut bounds, &mut lifetimes, Some(&mut predicates),
        )? < trait_slots { trait_slots } else { 0 };
        if self.eat(&Kind::Newline) {
            self.quiet = outer_quiet;
            return Ok(Function { predicates, const_fn: false, derived: false, name, generics, inherited, any, bounds, required: true, module, public: true, sealed: false, pure: false, nopanic: None, tailrec: None, span: start.clone(), suspends, excludes, callback_effects, nosuspend, quiet: Vec::new(), parameters, defaults, result, body: Vec::new(), requires: Vec::new(), tail_invariants: Vec::new(), ensures: Vec::new(), keeps: Vec::new(), projections: Vec::new(), lifetimes, made: None });
        }
        let enclosing = self.generic_predicates.len();
        self.generic_predicates.extend_from_slice(&predicates);
        let (requires, tail_invariants, ensures, keeps, body) = self.nested(|parser| {
            parser.open_block()?;
            let (mut requires, mut tail_invariants, mut ensures, mut keeps) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            loop {
                if parser.at(&Kind::Name("keeps".into())) && matches!(&parser.read_token(parser.cursor + 1).kind, Kind::Name(_)) {
                    // `keeps lent`: the first parameter, a `&mut`, keeps what these lend until it
                    // is consumed (docs/wasm-borrowed-tasks.md).
                    parser.keyword("keeps");
                    let span = parser.token().span.clone();
                    let mut from = vec![parser.name()?];
                    while parser.eat(&Kind::Symbol(",")) { from.push(parser.name()?); }
                    parser.expect(Kind::Newline)?;
                    keeps.push(Keeps { from, span });
                } else if parser.keyword("requires") {
                    requires.push(parser.spec_clause()?);
                } else if parser.keyword("invariant") {
                    tail_invariants.push(parser.spec_clause()?);
                } else if parser.keyword("ensures") {
                    ensures.push(parser.postcondition()?);
                } else { break }
            }
            if (!requires.is_empty() || !tail_invariants.is_empty()) && ensures.is_empty() {
                ensures.push(Postcondition::truth(start.clone()));
            }
            if parser.keyword("by") {
                parser.justification()?;
                return Err(Diagnostic::new("W0315", parser.token().span.clone(),
                    "external Lean body terms are retired; use source contracts and proof assertions"));
            }
            let mut body = Vec::new();
            while !parser.at(&Kind::Dedent) { parser.statement_into(&mut body)?; }
            parser.expect(Kind::Dedent)?;
            Ok((requires, tail_invariants, ensures, keeps, body))
        })?;
        self.generic_predicates.truncate(enclosing);
        self.view = Vec::new();
        let quiet = std::mem::replace(&mut self.quiet, outer_quiet);
        let result = closure::returned(result, &body, &start, &self.closure_shapes, &self.closure_generics)?;
        Ok(Function { predicates, const_fn: false, derived: false, name, generics, inherited, any, bounds, required: false, module, public: false, sealed: false, pure: false, nopanic: None, tailrec: None, span: start.clone(), suspends, excludes, callback_effects, nosuspend, quiet, parameters, defaults, result, body, requires, tail_invariants, ensures, keeps, projections: Vec::new(), lifetimes, made: None })
    }
    fn open_block(&mut self) -> Result<(), Diagnostic> {
        self.expect(Kind::Symbol(":"))?;
        self.expect(Kind::Newline)?;
        self.expect(Kind::Indent)
    }
    fn block(&mut self) -> Result<Vec<Statement>, Diagnostic> {
        self.nested(Self::block_inner)
    }
    fn block_inner(&mut self) -> Result<Vec<Statement>, Diagnostic> {
        self.open_block()?;
        let mut statements = Vec::new();
        while !self.at(&Kind::Dedent) {
            self.statement_into(&mut statements)?;
        }
        self.expect(Kind::Dedent)?;
        Ok(statements)
    }
    /// The next statement of a block, after the value it lends if that needs a name (`outlives`).
    fn statement_into(&mut self, block: &mut Vec<Statement>) -> Result<(), Diagnostic> {
        let mut made = self.statement()?;
        block.extend(self.outlives(&mut made));
        block.push(made);
        Ok(())
    }
    /// `let r = &mut Point(1, 2)`: a value with no name that a `let` lends lives as long as the
    /// name does. It is given a name of its own, by the statement this answers, and that is lent.
    fn outlives(&self, statement: &mut Statement) -> Option<Statement> {
        let Statement::Bind { ty, value, .. } = statement else { return None };
        let Expression::Unary(op @ ("&" | "&mut"), target) = &mut value.kind else { return None };
        let made = match &target.kind {
            Expression::Call(callee, _) => !matches!(&callee.kind, Expression::Name(name) if name == "Text"),
            // A variant that holds nothing is written as a name.
            Expression::Name(name) => name.starts_with(|c: char| c.is_ascii_uppercase()) && !self.scope_types.iter().any(|local| local.name == *name),
            Expression::Integer(_) | Expression::Float(_) | Expression::Bool(_) | Expression::Binary(..) | Expression::Record(_) | Expression::Inject(..) | Expression::Array(_) | Expression::Repeat(..) => true,
            _ => false,
        };
        if !made { return None; }
        let ty = match ty {
            Some(Type::Borrow { inner, .. }) if !matches!(**inner, Type::Slice(_)) => Some((**inner).clone()),
            _ => None,
        };
        let name = format!("{OUTLIVES}{}", target.span.start);
        let named = Expr { kind: Expression::Name(name.clone()), span: target.span.clone() };
        let mutable = *op == "&mut";
        Some(Statement::Bind { mutable, name, ty, value: std::mem::replace(&mut **target, named), proof: None })
    }
    fn proof_steps(&mut self) -> Result<Vec<ProofStep>, Diagnostic> {
        self.open_block()?;
        let mut steps = Vec::new();
        while !self.at(&Kind::Dedent) {
            let step = if self.keyword("auto") { ProofStep::Auto }
                else if self.keyword("have") {
                    if matches!(self.token().kind, Kind::Name(_))
                        && self.peek_token(self.cursor + 1).is_some_and(|token|token.kind == Kind::Symbol(":")) {
                        let name = self.name()?; self.expect(Kind::Symbol(":"))?;
                        ProofStep::NamedHave { name, claim: self.expression(0)? }
                    } else { ProofStep::Have(self.expression(0)?) }
                }
                else if self.keyword("apply") {
                    let application = self.expression(0)?;
                    let facts = if self.keyword("using") {
                        let mut facts = vec![self.name()?];
                        while self.symbol(",") { facts.push(self.name()?); }
                        Some(facts)
                    } else { None };
                    let binding = if self.keyword("as") { Some(self.name()?) } else { None };
                    if facts.is_some() || binding.is_some() { ProofStep::ApplyUsing { application, facts, binding } }
                    else { ProofStep::Apply(application) }
                }
                else if self.keyword("exact") {
                    let span = self.token().span.clone();
                    ProofStep::Exact { name: self.name()?, span }
                }
                else { return Err(self.error("expected auto, have, apply or exact in checked proof")); };
            self.expect(Kind::Newline)?;
            steps.push(step);
        }
        self.expect(Kind::Dedent)?;
        if steps.is_empty() { return Err(self.error("proof block cannot be empty")); }
        Ok(steps)
    }
    /// What a variant holds: nothing, one type, or `(A, B, ...)`, which is the record `.{0: A, 1: B, ...}`.
    /// No source can write those labels, so such a value is made and opened only by position.
    fn held(&mut self) -> Result<Option<Type>, Diagnostic> {
        if !self.symbol("(") { return Ok(None); }
        let mut types = vec![self.ty()?];
        while self.symbol(",") { types.push(self.ty()?); }
        self.expect(Kind::Symbol(")"))?;
        Ok(Some(if types.len() == 1 { types.remove(0) } else {
            Type::Record(types.into_iter().enumerate().map(|(index, ty)| (index.to_string(), ty)).collect())
        }))
    }
    /// `Variant`, `Variant(name)` or `Variant(Pattern)`. Inside the parentheses a variant is told from a
    /// name by its dot, its own parentheses or its capital letter.
    /// `(a, b)`, an optional `: Type`, `=` and the value: a tuple opened by position.
    fn tuple_binding(&mut self, mutable: bool) -> Result<Statement, Diagnostic> {
        self.expect(Kind::Symbol("("))?;
        let names = self.parameters(")", Self::name)?;
        if names.len() < 2 { return Err(self.error("`let (a, b) =` opens a tuple of two values or more")); }
        let fields: Vec<(String, String)> = names.into_iter().enumerate().map(|(index, name)| (index.to_string(), name)).collect();
        let ty = if self.symbol(":") { Some(self.ty()?) } else { None };
        self.expect(Kind::Symbol("="))?;
        let value = self.expression(0)?;
        self.expect(Kind::Newline)?;
        for (_, name) in &fields { self.bound(name, None, self.indent); }
        Ok(Statement::OpenFields { fields, value, mutable, ty })
    }
    fn pattern(&mut self) -> Result<Pattern, Diagnostic> {
        // `.Tag` names a variant of an anonymous sum.
        let variant = if self.symbol(".") { format!(".{}", self.name()?) } else { let name = self.name()?; self.unqualified(name)? };
        let (mut binding, mut nested, mut open) = (None, None, Vec::new());
        if self.symbol("(") {
            let inner = matches!(&self.token().kind, Kind::Symbol("."))
                || matches!(&self.token().kind, Kind::Name(name) if name.starts_with(|c: char| c.is_ascii_uppercase()))
                || matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("(")));
            if inner { nested = Some(Box::new(self.nested(|p| p.pattern())?)); } else {
                let first = self.binder()?;
                // `Variant(a, b)`: one name for each value the variant holds.
                if self.at(&Kind::Symbol(",")) {
                    open.push(first);
                    while self.symbol(",") { open.push(self.binder()?); }
                } else { binding = Some(first); }
            }
            self.expect(Kind::Symbol(")"))?;
        }
        Ok(Pattern { variant, binding, nested, open })
    }
    /// `match value:` whose arms are numbers is the chain of `if value == n:` it reads as,
    /// ending in the `_` arm. The value is written once per test, so it must be a name or
    /// fields of one: reading it runs nothing.
    fn number_arms(&mut self, value: Expr) -> Result<Statement, Diagnostic> {
        fn named(expr: &Expr) -> bool {
            match &expr.kind { Expression::Name(_) => true, Expression::Field(base, _) | Expression::Unary("*", base) => named(base), _ => false }
        }
        if !named(&value) { return Err(Diagnostic::new("W0100", value.span.clone(), "a match on numbers reads a named value: bind it with `let` first")); }
        let mut arms = Vec::new();
        let mut rest = None;
        while !self.at(&Kind::Dedent) {
            if matches!(&self.token().kind, Kind::Name(n) if n == "_") {
                self.take();
                rest = Some(self.block()?);
                break;
            }
            // `k:` last: the `_` arm, with the value bound to `k`.
            if let Kind::Name(name) = self.token().kind.clone() && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol(":"))) {
                let span = self.token().span.clone();
                self.take();
                let mut body = vec![Statement::Bind { mutable: false, name, ty: None, value: Expr { kind: value.kind.clone(), span }, proof: None }];
                body.extend(self.block()?);
                rest = Some(body);
                break;
            }
            let mut condition: Option<Expr> = None;
            loop {
                let token = self.token().clone();
                let Kind::Integer(number) = token.kind else { return Err(Diagnostic::new("W0100", token.span, "expected a number or `_`")); };
                self.take();
                let literal = |number: u64, span: &std::ops::Range<usize>| Box::new(Expr { kind: Expression::Integer(number), span: span.clone() });
                let compare = |operator: &'static str, number: u64| Expr { kind: Expression::Binary(operator, Box::new(value.clone()), literal(number, &token.span)), span: token.span.clone() };
                // `lo..hi` stops before `hi`, as a counting `for` does; `lo..=hi` includes it.
                let test = if self.symbol("..") {
                    let inclusive = self.symbol("=");
                    let end = self.token().clone();
                    let Kind::Integer(last) = end.kind else { return Err(Diagnostic::new("W0100", end.span, "a range in a match on numbers ends with a number")); };
                    self.take();
                    if last < number || (!inclusive && last == number) { return Err(Diagnostic::new("W0100", end.span, "this range holds no number")); }
                    Expr { kind: Expression::Binary("&&", Box::new(compare(">=", number)), Box::new(compare(if inclusive { "<=" } else { "<" }, last))), span: token.span.clone() }
                } else { compare("==", number) };
                condition = Some(match condition {
                    None => test,
                    Some(earlier) => Expr { kind: Expression::Binary("||", Box::new(earlier), Box::new(test)), span: token.span },
                });
                if !self.symbol("|") { break; }
            }
            arms.push((condition.expect("one number"), self.block()?));
        }
        let end = self.token().span.clone();
        if rest.is_none() || !self.at(&Kind::Dedent) { return Err(Diagnostic::new("W0100", end, "a match on numbers ends with a `_` arm, or a name bound to the value, which is the last")); }
        self.expect(Kind::Dedent)?;
        let mut no = rest.expect("checked");
        for (condition, yes) in arms.into_iter().rev() { no = vec![Statement::If { condition, yes, no }]; }
        Ok(no.pop().expect("one arm"))
    }
    fn statement(&mut self) -> Result<Statement, Diagnostic> {
        if matches!(&self.token().kind, Kind::Name(n) if n == "static")
            && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "error")
        {
            let span = self.take().span.clone();
            self.take();
            let mut args = vec![self.expression(0)?];
            if self.symbol(",") { args.push(self.expression(0)?); }
            self.expect(Kind::Newline)?;
            let callee = Expr { kind: Expression::Name("#static_error".into()), span: span.clone() };
            let call = Expr { kind: Expression::Call(Box::new(callee), args), span: span.clone() };
            return Ok(Statement::Block(vec![Statement::Expr(call),
                Statement::Unreachable(Site { span, why: Why::Written })]));
        }
        if self.keyword("proof") { return Ok(Statement::Proof(self.proof_steps()?)); }
        // `yield value`: the next value of the `gen fn` being read.
        // `yield` outside a `gen fn` (a closure inside one is outside it too).
        if !self.generator && matches!(&self.token().kind, Kind::Name(n) if n == "yield")
            && !matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("=" | "(" | "." | "+=" | "-="))) {
            return Err(self.error("`yield` is written in a `gen fn`, and a closure inside one is not part of it"));
        }
        if self.generator && self.keyword("yield") {
            let value = self.expression(0)?;
            self.expect(Kind::Newline)?;
            return Ok(Statement::Yield { name: generator::YIELD.into(), value });
        }
        if self.keyword("assert") {
            let claim = self.expression(0)?;
            self.expect(Kind::Newline)?;
            return Ok(Statement::Assert(claim));
        }
        if self.keyword("match") {
            let value = self.expression(0)?;
            self.open_block()?;
            if matches!(self.token().kind, Kind::Integer(_)) { return self.number_arms(value); }
            let mut arms = Vec::new();
            let mut guards = 0;
            while !self.at(&Kind::Dedent) {
                // `.Tag` names a variant of an anonymous sum.
                // `A | B:` is an arm for each pattern with the one body, which is checked for each.
                let mut patterns = vec![self.pattern()?];
                while self.symbol("|") { patterns.push(self.pattern()?); }
                for pattern in &patterns { self.opened(pattern); }
                // `Some(x) if x > 3:`: the arm is taken only when the guard holds.
                let guard = if self.keyword("if") { guards += 1; Some(self.expression(0)?) } else { None };
                let body = self.block()?;
                for Pattern { variant, binding, nested, open } in patterns {
                    if guard.is_some() && variant == "_" { return Err(self.error("a `_` arm has no guard: it is the arm taken when no other is")); }
                    arms.push((MatchArm { variant, binding, body: body.clone(), nested, open }, guard.clone()));
                }
            }
            self.expect(Kind::Dedent)?;
            if guards == 0 { return Ok(Statement::Match { value, arms: arms.into_iter().map(|(arm, _)| arm).collect() }); }
            fn place(e: &Expr) -> bool { match &e.kind { Expression::Name(_) => true, Expression::Field(inner, _) => place(inner), _ => false } }
            if !place(&value) { return Err(Diagnostic::new("W0100", value.span.clone(), "a match with guards matches a name or a field of one: when a guard fails the value is matched again by the arms after it")); }
            if guards > 8 { return Err(Diagnostic::new("W0100", value.span.clone(), "a match has at most 8 guards")); }
            // A guard does not name the matched value: a failed guard has it matched again by the
            // later arms, which must see the value first matched (red-team review: a guard that
            // changed it through `&mut` left no arm to run). It reads what the arm binds.
            fn root(e: &Expr) -> &str { match &e.kind { Expression::Field(inner, _) => root(inner), Expression::Name(n) => n, _ => "" } }
            let matched = root(&value).to_string();
            for (_, guard) in &arms {
                let Some(guard) = guard else { continue };
                let mut named = false;
                let mut probe = guard.clone();
                probe.visit_mut(&mut |e| { if matches!(&e.kind, Expression::Name(n) if *n == matched) { named = true; } false });
                if named { return Err(Diagnostic::new("W0100", guard.span.clone(), "a guard reads what its arm binds, not the matched value: the arms after it match that value again when it fails")); }
            }
            return guarded(&value, &arms);
        }
        let here = self.token().span.clone();
        for (word, statement) in [("break", Statement::Break(here.clone())), ("continue", Statement::Continue(here.clone())), ("unreachable", Statement::Unreachable(Site { span: here, why: Why::Written }))] {
            if matches!(&self.token().kind, Kind::Name(n) if n == word) && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Newline)) {
                self.take(); self.expect(Kind::Newline)?;
                return Ok(statement);
            }
        }
        if self.keyword("while") {
            // `while let Variant(x) = value:` is `while true:` around a `match` of that arm and a
            // `_` arm that leaves the loop; `value` is evaluated again on each pass.
            let pattern = if self.keyword("let") {
                let pattern = self.pattern()?;
                self.expect(Kind::Symbol("="))?;
                Some(pattern)
            } else { None };
            let condition = self.expression(0)?;
            if let Some(pattern) = &pattern { self.opened(pattern); }
            if let Some(Pattern { variant, binding, nested, open }) = pattern {
                let (invariants, body) = self.nested(|parser| {
                    parser.open_block()?;
                    let mut invariants = Vec::new();
                    while parser.keyword("invariant") {
                        invariants.push(parser.expression(0)?); parser.expect(Kind::Newline)?;
                    }
                    let mut body = Vec::new();
                    while !parser.at(&Kind::Dedent) { parser.statement_into(&mut body)?; }
                    parser.expect(Kind::Dedent)?;
                    Ok((invariants, body))
                })?;
                let span = condition.span.clone();
                let arms = vec![
                    MatchArm { variant, binding, body, nested, open },
                    MatchArm { variant: "_".into(), binding: None, body: vec![Statement::Break(0..0)], nested: None, open: vec![] },
                ];
                return Ok(Statement::While { condition: Expr { kind: Expression::Bool(true), span }, invariants, body: vec![Statement::Match { value: condition, arms }] });
            }
            let (invariants, body) = self.nested(|parser| {
                parser.open_block()?;
                let mut invariants = Vec::new();
                while parser.keyword("invariant") {
                    invariants.push(parser.expression(0)?); parser.expect(Kind::Newline)?;
                }
                let mut body = Vec::new();
                while !parser.at(&Kind::Dedent) { parser.statement_into(&mut body)?; }
                parser.expect(Kind::Dedent)?;
                Ok((invariants, body))
            })?;
            return Ok(Statement::While { condition, invariants, body });
        }
        // `for (a, b) in values:` takes each value apart: `for ?for<at> in values:` whose body
        // starts `let (a, b) = ?for<at>`. `for (i, x) in values.enumerate():` is
        // `for i, x in values:`, the walk with an index. Both are rewritten here, in the tokens,
        // and parsed as those loops.
        if matches!(&self.token().kind, Kind::Name(n) if n == "for") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("("))) {
            let at = self.token().span.clone();
            let mut close = self.cursor + 2;
            let mut names = Vec::new();
            loop {
                match self.peek_token(close).map(|t| &t.kind) {
                    Some(Kind::Name(name)) => names.push(name.clone()),
                    _ => return Err(Diagnostic::new("W0100", at, "`for (a, b) in` names each part of the value")),
                }
                match self.peek_token(close + 1).map(|t| &t.kind) {
                    Some(Kind::Symbol(",")) => close += 2,
                    Some(Kind::Symbol(")")) => { close += 1; break; }
                    _ => return Err(Diagnostic::new("W0100", at, "`for (a, b) in` names each part of the value")),
                }
            }
            if names.len() < 2 { return Err(Diagnostic::new("W0100", at, "`for (a, b) in` takes a value of two parts or more apart; one name is `for item in`")); }
            if !matches!(self.peek_token(close + 1).map(|t| &t.kind), Some(Kind::Name(n)) if n == "in") { return Err(Diagnostic::new("W0100", at, "expected `in` after `for (a, b)`")); }
            // The first `:` at depth 0, where the block opens (review: the last one could be a
            // body's, were a one-line body allowed).
            let mut depth = 0i32;
            let mut colon = None;
            for index in close + 2..self.tokens.len() {
                match &self.read_token(index).kind {
                    Kind::Symbol("(" | "[" | "{") => depth += 1,
                    Kind::Symbol(")" | "]" | "}") => depth -= 1,
                    Kind::Symbol(":") if depth == 0 => { colon = Some(index); break; }
                    Kind::Newline | Kind::End => break,
                    _ => {}
                }
            }
            let Some(colon) = colon else { return Err(Diagnostic::new("W0100", at, "expected `:` here; a line that opens a block (`if`, `for`, `while`, `match`, `fn`, `type`) ends with `:`")) };
            let enumerate = names.len() == 2 && colon >= 4
                && matches!(&self.read_token(colon - 4).kind, Kind::Symbol("."))
                && matches!(&self.read_token(colon - 3).kind, Kind::Name(n) if n == "enumerate")
                && matches!(&self.read_token(colon - 2).kind, Kind::Symbol("("))
                && matches!(&self.read_token(colon - 1).kind, Kind::Symbol(")"));
            let token = |kind: Kind| Token { kind, span: at.clone() };
            if enumerate {
                self.invalidate_checkpoint();
                self.tokens.drain(colon - 4..colon);
                let pair = vec![token(Kind::Name(names[0].clone())), token(Kind::Symbol(",")), token(Kind::Name(names[1].clone()))];
                self.tokens.splice(self.cursor + 1..=close, pair);
                return self.statement();
            }
            let hidden = format!("?for{}", at.start);
            self.invalidate_checkpoint();
            self.tokens.splice(self.cursor + 1..=close, [token(Kind::Name(hidden.clone()))]);
            for name in &names { self.bound(name, None, self.indent + 1); }
            let mut made = self.statement()?;
            if let Statement::For { body, .. } = &mut made {
                let value = Expr { kind: Expression::Name(hidden), span: at.clone() };
                body.insert(0, Statement::OpenFields { fields: names.into_iter().enumerate().map(|(index, name)| (index.to_string(), name)).collect(), value, mutable: false, ty: None });
            }
            return Ok(made);
        }
        // `for item in …` or `for index, item in container`.
        let pair = matches!(self.peek_token(self.cursor + 2).map(|t| &t.kind), Some(Kind::Symbol(","))) && matches!(self.peek_token(self.cursor + 4).map(|t| &t.kind), Some(Kind::Name(n)) if n == "in");
        if matches!(&self.token().kind, Kind::Name(n) if n == "for") && (pair || matches!(self.peek_token(self.cursor + 2).map(|t| &t.kind), Some(Kind::Name(n)) if n == "in")) {
            self.take();
            let index = if pair { let name = self.name()?; self.take(); Some(name) } else { None };
            let binding = self.name()?;
            self.take();
            // `for item in move c`: the container is taken, and its items given by value
            // (`IntoIterator`, docs/wasm-iteration.md). `move` before a name or a call's name
            // is the word; alone it is a variable of that name.
            let taken = matches!(&self.token().kind, Kind::Name(n) if n == "move") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Name(_)));
            let moved_at = self.token().span.clone();
            if taken { self.take(); }
            let start = self.expression(0)?;
            let start = if taken { Expr { span: moved_at.start..start.span.end, kind: Expression::Unary("move", Box::new(start)) } } else { start };
            // `a..=b` includes `b`: its end is marked `..=` for the rewrite (iteration.rs).
            let end = if self.symbol("..") {
                let inclusive = self.symbol("=");
                let end = self.expression(0)?;
                Some(if inclusive { Expr { span: end.span.clone(), kind: Expression::Unary("..=", Box::new(end)) } } else { end })
            } else { None };
            if index.is_some() && end.is_some() { return Err(Diagnostic::new("W0100", start.span.clone(), "`for index, item in` walks a container; a count has one name, `for index in a..b`")); }
            // A count is a U64 a closure in the body may capture; an item's type is not known here.
            // Both are the body's, one level in.
            let (scope, called) = (self.scope_types.len(), self.fn_locals.clone());
            let u64 = Type::Named("U64".into(), Vec::new());
            let level = self.indent + 1;
            if let Some(index) = &index { self.bound(index, Some(u64.clone()), level); }
            self.bound(&binding, end.is_some().then_some(u64), level);
            self.fn_locals.retain(|(n, _)| *n != binding);
            let parsed = self.nested(|parser| {
                parser.open_block()?;
                let mut invariants = Vec::new();
                while parser.keyword("invariant") {
                    invariants.push(parser.expression(0)?); parser.expect(Kind::Newline)?;
                }
                let mut body = Vec::new();
                while !parser.at(&Kind::Dedent) { parser.statement_into(&mut body)?; }
                parser.expect(Kind::Dedent)?;
                Ok((invariants, body))
            });
            self.scope_types.truncate(scope);
            self.fn_locals = called;
            let (invariants, body) = parsed?;
            if !invariants.is_empty() && matches!(&end, Some(Expr { kind: Expression::Unary("..=", _), .. })) {
                return Err(Diagnostic::new("W0100", start.span.clone(), "a loop over `a..=b` takes no invariants: write `a..b + 1` when `b` is below the largest U64"));
            }
            return Ok(Statement::For { index, binding, start, end, invariants, body });
        }
        // `nosuspend:`: no call in the block may pause its task, cleanup included. The block is
        // an ordinary block; its range is what the effect check reads (docs/design-async.md).
        if matches!(&self.token().kind, Kind::Name(n) if n == "nosuspend") && matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol(":"))) {
            let start = self.take().span.start;
            let body = self.block()?;
            let end = self.read_token(self.cursor.saturating_sub(1)).span.end;
            self.quiet.push((start, end));
            return Ok(Statement::Block(body));
        }
        // `brand roads.nodes() as nodes:`: an opening (docs/design-brands.md). The value is a call
        // of a function with a `Fresh` type parameter; the checker gives that parameter a brand
        // of its own, new at this opening, which nothing outside the block can name. Read as a
        // block whose first line binds the name to the marked call: `as mut name` binds it
        // mutable (`brand GhostToken.new() as mut token:`).
        if matches!(self.token().kind, Kind::Brand) {
            let at = self.take().span.clone();
            let value = self.expression(0)?;
            if !self.keyword("as") { return Err(self.error("an opening reads `brand value as name:` or `brand value as mut name:`")); }
            let mutable = self.keyword("mut");
            let name = self.name()?;
            self.bound(&name, None, self.indent + 1);
            let mut body = self.block()?;
            let span = at.start..value.span.end;
            let opened = Expr { kind: Expression::Call(Box::new(Expr { kind: Expression::Name(OPENING.to_string()), span: span.clone() }), vec![value]), span };
            body.insert(0, Statement::Bind { mutable, name, ty: None, value: opened, proof: None });
            return Ok(Statement::Block(body));
        }
        if self.keyword("using") {
            let mutable = self.keyword("mut");
            let name = self.name()?;
            let ty = if self.symbol(":") { Some(self.ty()?) } else { None };
            self.expect(Kind::Symbol("="))?;
            let value = self.expression(0)?;
            self.initializer_type(&name, ty.as_ref(), &value, self.indent + 1);
            let body = self.block()?;
            return Ok(Statement::Using { mutable, name, ty, value, body });
        }
        // `if c: a else: b` (or `if let`) on one line is a value, as a statement too: a function's
        // last line gives it back.
        if matches!(&self.token().kind, Kind::Name(n) if n == "if") {
            // Read by tokens, not by parsing (parsing a text literal's `${...}` makes code, so
            // it is parsed once): the first `:` outside brackets ends the condition, and on one
            // line a value follows it.
            let mut depth = 0usize;
            let mut one_line = false;
            for at in self.cursor + 1..self.tokens.len() {
                match &self.read_token(at).kind {
                    Kind::Newline | Kind::End => break,
                    Kind::Symbol("(" | "[" | "{") => depth += 1,
                    Kind::Symbol(")" | "]" | "}") => depth = depth.saturating_sub(1),
                    Kind::Symbol(":") if depth == 0 => {
                        one_line = !matches!(self.peek_token(at + 1).map(|t| &t.kind), Some(Kind::Newline) | None);
                        break;
                    }
                    _ => {}
                }
            }
            if one_line {
                // The `if` or `match` statement it reads as, each branch one value.
                let value = self.expression(0)?;
                self.expect(Kind::Newline)?;
                // Branches that are one-line `if`s themselves become statements the same way.
                fn statement(value: Expr) -> Statement {
                    let Expression::Conditional(condition, yes, no) = value.kind else { return Statement::Expr(value) };
                    match condition.kind {
                        Expression::Matches(matched, arm) => Statement::Match { value: *matched, arms: vec![
                            MatchArm { body: vec![statement(*yes)], ..*arm },
                            MatchArm { variant: "_".into(), binding: None, body: vec![statement(*no)], nested: None, open: vec![] },
                        ] },
                        _ => Statement::If { condition: *condition, yes: vec![statement(*yes)], no: vec![statement(*no)] },
                    }
                }
                return Ok(statement(value));
            }
        }
        if matches!(&self.token().kind,Kind::Name(n) if n=="static") &&
            matches!(self.peek_token(self.cursor+1).map(|t|&t.kind),Some(Kind::Name(n)) if n=="if") {
            self.take();
            self.take();
            let condition = self.static_comparison()?;
            let yes=self.block()?;
            let no=if self.keyword("else") { self.block()? } else { vec![] };
            return Ok(Statement::If {condition,yes,no});
        }
        if self.keyword("if") {
            // `if let Variant(x) = value: ... else: ...` is a `match` of that one arm and a `_` arm
            // (book: tour-errors.md). The `_` arm may not drop an owner, as any `_` arm may not:
            // when the other variants hold one, the program writes the whole `match`.
            if self.keyword("let") {
                let pattern = self.pattern()?;
                self.expect(Kind::Symbol("="))?;
                let value = self.expression(0)?;
                self.opened(&pattern);
                let yes = self.block()?;
                let no = if self.keyword("else") {
                    if matches!(&self.token().kind, Kind::Name(n) if n == "if") { vec![self.statement()?] } else { self.block()? }
                } else {
                    vec![Statement::Expr(Expr { kind: Expression::Unit, span: value.span.clone() })]
                };
                let Pattern { variant, binding, nested, open } = pattern;
                let arms = vec![
                    MatchArm { variant, binding, body: yes, nested, open },
                    MatchArm { variant: "_".into(), binding: None, body: no, nested: None, open: vec![] },
                ];
                return Ok(Statement::Match { value, arms });
            }
            let condition = self.expression(0)?;
            let yes = self.block()?;
            let no = if self.keyword("else") {
                // `else if` is an `if` alone in the else block.
                if matches!(&self.token().kind, Kind::Name(n) if n == "if") { vec![self.statement()?] } else { self.block()? }
            } else {
                Vec::new()
            };
            return Ok(Statement::If { condition, yes, no });
        }
        let statement = if self.keyword("let") {
            // `let mut name = value`: a variable. `let mut (a, b) = pair`: each name one.
            let mutable = matches!(&self.token().kind, Kind::Name(word) if word == "mut")
                && !matches!(self.peek_token(self.cursor + 1).map(|t| &t.kind), Some(Kind::Symbol("=" | ":")));
            if mutable {
                self.take();
                if self.at(&Kind::Symbol("(")) { return self.tuple_binding(true); }
            }
            if self.symbol(".") {
                self.expect(Kind::Symbol("{"))?;
                let fields = self.parameters("}", |parser| {
                    let label = parser.name()?;
                    let name = if parser.symbol(":") { parser.name()? } else { label.clone() };
                    Ok((label, name))
                })?;
                self.expect(Kind::Symbol("="))?;
                let value = self.expression(0)?;
                self.expect(Kind::Newline)?;
                for (_, name) in &fields { self.bound(name, None, self.indent); }
                return Ok(Statement::OpenFields { fields, value, mutable: false, ty: None });
            }
            // `let (a, b) = pair`: a tuple opened by position; `_` takes nothing from its place.
            if self.at(&Kind::Symbol("(")) { return self.tuple_binding(false); }
            if self.peek_token(self.cursor + 1).is_some_and(|token| token.kind == Kind::Symbol("(")) {
                let variant = self.name()?;
                self.expect(Kind::Symbol("("))?;
                let mut names = self.parameters(")", Self::binder)?;
                let ty = if self.symbol(":") { Some(self.ty()?) } else { None };
                self.expect(Kind::Symbol("="))?;
                let value = self.expression(0)?;
                if !self.keyword("else") {
                    if ty.is_some() { return Err(self.error("a typed `let Variant(name): Type = value` needs `else`")); }
                    self.expect(Kind::Newline)?;
                    // Each name has its field's type, when the record is known here; a closure that
                    // captures one without is refused (it was not seen as a capture at all).
                    let types = self.record_fields.get(&variant).filter(|types| types.len() == names.len()).cloned();
                    for (index, name) in names.iter().enumerate() {
                        let name = name.strip_prefix("mut ").unwrap_or(name);
                        self.bound(name, types.as_ref().map(|types| types[index].clone()), self.indent);
                    }
                    return Ok(Statement::Open { record: variant, names, value });
                }
                if names.len() != 1 { return Err(self.error("refutable binding takes one name")); }
                let binding = names.remove(0);
                let variant_failure = self.name()?;
                let payload = if self.symbol("(") {
                    let name = self.name()?; self.expect(Kind::Symbol(")"))?; Some(name)
                } else { None };
                let failure = MatchArm { variant: variant_failure, binding: payload, body: self.block()?, nested: None, open: vec![] };
                // What it binds is in scope after the `else` block; with its type, a closure may capture it.
                let bound = binding.strip_prefix("mut ").unwrap_or(&binding).to_string();
                self.bound(&bound, ty.clone(), self.indent);
                self.fn_locals.retain(|(n, _)| *n != bound);
                return Ok(Statement::Guard { value, variant, binding, ty, failure });
            }
            self.binding(mutable)?
        } else if self.keyword("return") {
            let written = self.tokens[self.cursor - 1].span.clone();
            // `return match ...:` returns the value that ends whichever path runs.
            if self.chooses() { return self.chosen(&|value| Statement::Return(Some(value), written.clone())); }
            Statement::Return(if self.at(&Kind::Newline) {
                None
            } else {
                Some(self.expression(0)?)
            }, written)
        } else {
            let target = self.expression(0)?;
            let operation = ["=", "+=", "-="].into_iter().find(|s| self.symbol(s));
            // `x *= y` is `x = x * y`. The target is read twice, so it must be one whose reading runs nothing.
            let scaled = [("*=", "*"), ("/=", "/"), ("%=", "%")].into_iter().find(|(symbol, _)| self.symbol(symbol));
            fn quiet(expr: &Expr) -> bool {
                match &expr.kind {
                    Expression::Name(_) | Expression::Integer(_) => true,
                    Expression::Field(value, _) | Expression::Unary("*", value) => quiet(value),
                    Expression::Index(value, index) => quiet(value) && quiet(index),
                    _ => false,
                }
            }
            // `target = match ...:` assigns the value that ends whichever path runs. The target is
            // written once per path, so it must be one whose reading runs nothing.
            if (operation.is_some() || scaled.is_some()) && self.chooses() {
                if !quiet(&target) { return Err(Diagnostic::new("W0101", target.span.clone(), "assigning a `match` or `if` needs a target that is a name, a field or an element at a named index")); }
                return self.chosen(&|value| match (operation, scaled) {
                    (Some(operation), _) => Statement::Assign { target: target.clone(), operation, value },
                    (None, Some((_, operator))) => {
                        let span = target.span.start..value.span.end;
                        Statement::Assign { target: target.clone(), operation: "=", value: Expr { kind: Expression::Binary(operator, Box::new(target.clone()), Box::new(value)), span } }
                    }
                    (None, None) => unreachable!(),
                });
            }
            if let Some((symbol, operator)) = scaled {
                if !quiet(&target) {
                    return Err(Diagnostic::new("W0101", target.span.clone(), match symbol {
                        "*=" => "`*=` needs a target that is a name, a field or an element at a named index",
                        "/=" => "`/=` needs a target that is a name, a field or an element at a named index",
                        _ => "`%=` needs a target that is a name, a field or an element at a named index",
                    }));
                }
                let value = self.expression(0)?;
                let span = target.span.start..value.span.end;
                Statement::Assign { target: target.clone(), operation: "=", value: Expr { kind: Expression::Binary(operator, Box::new(target), Box::new(value)), span } }
            } else if let Some(operation) = operation {
                Statement::Assign {
                    target,
                    operation,
                    value: self.expression(0)?,
                }
            } else {
                Statement::Expr(target)
            }
        };
        // A `match` or `if` bound as a value ends with its own block.
        // A closure with a block body ends with that block too (closure.rs).
        let block_ended = self.cursor > 0 && matches!(self.read_token(self.cursor - 1).kind, Kind::Dedent);
        if !matches!(statement, Statement::Choose { .. }) && !block_ended { self.expect(Kind::Newline)?; }
        Ok(statement)
    }
    /// Whether a `match` or `if` starts here, where a value is expected.
    /// A `match` or an `if` whose paths are blocks: its line ends with `:`. A one-line
    /// `if c: a else: b` is an expression.
    fn chooses(&self) -> bool {
        match &self.token().kind {
            Kind::Name(n) if n == "match" => true,
            Kind::Name(n) if n == "if" => {
                let end = (self.cursor..self.tokens.len()).find(|&index| matches!(self.read_token(index).kind, Kind::Newline | Kind::End)).unwrap_or(self.tokens.len());
                end > self.cursor && matches!(self.read_token(end - 1).kind, Kind::Symbol(":"))
            }
            _ => false,
        }
    }
    /// The `match` or `if` that starts here, each of its paths ending in what `with` makes of its value.
    fn chosen(&mut self, with: &dyn Fn(Expr) -> Statement) -> Result<Statement, Diagnostic> {
        let mut inner = vec![self.statement()?];
        if let Err(message) = Self::tails(&mut inner, with) { return Err(self.error(message)); }
        Ok(inner.remove(0))
    }
    /// Turns the value that ends each path of a `match` or `if` into the statement `with` makes of it.
    fn tails(body: &mut Vec<Statement>, with: &dyn Fn(Expr) -> Statement) -> Result<(), &'static str> {
        match body.last_mut() {
            Some(Statement::Expr(_)) => {
                let Some(Statement::Expr(value)) = body.pop() else { unreachable!() };
                body.push(with(value));
                Ok(())
            }
            Some(Statement::Return(_, _) | Statement::Break(_) | Statement::Continue(_) | Statement::Unreachable(_)) => Ok(()),
            Some(Statement::If { yes, no, .. }) => {
                if no.is_empty() { return Err("an `if` used as a value needs an `else`"); }
                Self::tails(yes, with)?;
                Self::tails(no, with)
            }
            Some(Statement::Match { arms, .. }) => arms.iter_mut().try_for_each(|arm| Self::tails(&mut arm.body, with)),
            Some(Statement::Using { body, .. }) => Self::tails(body, with),
            _ => Err("each path of a `match` or `if` used as a value ends with the value, or leaves with `return`, `break`, `continue` or `unreachable`"),
        }
    }
    /// `a..b` or `a..=b` written as a value (an argument, a `let`): the language's `Range` or
    /// `RangeInclusive` from `start`, an `Iterator` over U64 (`prelude_iteration`). A counting
    /// `for` reads its range itself and makes no value.
    pub(super) fn ranged(&mut self, start: Expr) -> Result<Expr, Diagnostic> {
        if !self.at(&Kind::Symbol("..")) { return Ok(start); }
        let at = self.take().span.clone();
        let inclusive = self.symbol("=");
        let end = self.expression(0)?;
        let span = start.span.start..end.span.end;
        self.ranges.get_or_insert(at.clone());
        let name = Expr { kind: Expression::Name((if inclusive { RANGE_INCLUSIVE } else { RANGE }).into()), span: at.clone() };
        let mut values = vec![start, end];
        if inclusive { values.push(Expr { kind: Expression::Bool(false), span: at }); }
        Ok(Expr { kind: Expression::Call(Box::new(name), values), span })
    }
    fn binding(&mut self, mutable: bool) -> Result<Statement, Diagnostic> {
        let name = self.name()?;
        let ty = if self.symbol(":") {
            Some(self.ty()?)
        } else {
            None
        };
        self.expect(Kind::Symbol("="))?;
        if self.chooses() {
            let inner = self.chosen(&|value| Statement::Yield { name: name.clone(), value })?;
            return Ok(Statement::Choose { mutable, name, ty, inner: Box::new(inner) });
        }
        let value = self.expression(0)?;
        let value = self.ranged(value)?;
        // What a later closure may capture, and whether this name is now called as a function.
        // Unwritten, the type is taken from what is plainly evident (`allocator.share()`, `move x`).
        self.initializer_type(&name, ty.as_ref(), &value, self.indent);
        let closure = matches!(&value.kind, Expression::Call(callee, _) if matches!(&callee.kind, Expression::Name(n) if n.starts_with("Closure#")));
        self.fn_locals.retain(|(n, _)| *n != name);
        if closure { self.fn_locals.push((name.clone(), self.indent)); }
        let proof = if self.keyword("by") {
            Some(self.justification()?)
        } else {
            None
        };
        Ok(Statement::Bind {
            mutable,
            name,
            ty,
            value,
            proof,
        })
    }
    fn justification(&mut self) -> Result<Justification, Diagnostic> {
        if self.keyword("trust") {
            return Err(Diagnostic::new("W0304", self.token().span.clone(),
                "trust cannot discharge a safety obligation; supply a checked proof"));
        }
        let mut name = self.name()?;
        while self.symbol(".") { name.push('.'); name.push_str(&self.name()?); }
        Ok(Justification::Rule(name))
    }
}


/// A match whose arms have guards, as matches without: a guarded arm runs its body when the guard
/// holds and otherwise matches the same value again by the arms after it. Later arms for a variant
/// whose arm has a guard are reached only through that inner match, so the arms are still tried in
/// the order written. The value is read again, so one that holds an owner is refused as used after
/// it moved, as it would be written out by hand.
fn guarded(value: &Expr, arms: &[(MatchArm, Option<Expr>)]) -> Result<Statement, Diagnostic> {
    let mut out = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    for (at, (arm, guard)) in arms.iter().enumerate() {
        if arm.variant != "_" && taken.contains(&arm.variant) { continue; }
        let Some(guard) = guard else { out.push(arm.clone()); continue };
        let rest = &arms[at + 1..];
        if !rest.iter().any(|(later, _)| later.variant == arm.variant || later.variant == "_") {
            return Err(Diagnostic::new("W0100", guard.span.clone(), "when this guard fails, a later arm for the same variant, or `_`, is taken: write one"));
        }
        if arm.nested.is_some() { return Err(Diagnostic::new("W0100", guard.span.clone(), "a guard follows a pattern one level deep: match the inner value in the arm")); }
        let otherwise = guarded(value, rest)?;
        // The arm binds hidden names, so the inner match may bind the same ones; the guard reads
        // the hidden names, and the body binds the written ones to them first.
        let hidden = |name: &str| format!("guard#{name}#{}#{}", arm.variant, guard.span.start);
        let names: Vec<String> = arm.binding.iter().chain(arm.open.iter()).filter(|n| *n != "_").cloned().collect();
        let mut condition = guard.clone();
        condition.visit_mut(&mut |e| { if let Expression::Name(n) = &mut e.kind && names.contains(n) { *n = hidden(n); } false });
        let mut yes: Vec<Statement> = names.iter().map(|n| Statement::Bind { mutable: false, name: n.clone(), ty: None, value: Expr { kind: Expression::Name(hidden(n)), span: guard.span.clone() }, proof: None }).collect();
        yes.extend(arm.body.iter().cloned());
        let rename = |n: &String| if n == "_" { n.clone() } else { hidden(n) };
        let body = vec![Statement::If { condition, yes, no: vec![otherwise] }];
        out.push(MatchArm { body, binding: arm.binding.as_ref().map(rename), open: arm.open.iter().map(rename).collect(), ..arm.clone() });
        taken.push(arm.variant.clone());
    }
    // Arms of the variants taken earlier are missing from an inner match, and a `_` may name no
    // variant left once guarded arms have their own: `_?` is the `_` arm that may be taken by none
    // (wasm/nested_patterns.rs). An inner one is never run: it is reached only for the guarded
    // variant, which a later arm names.
    const REST: &str = "_?";
    for arm in out.iter_mut() { if arm.variant == "_" { arm.variant = REST.into(); } }
    if !out.iter().any(|arm| arm.variant == REST) {
        out.push(MatchArm { variant: REST.into(), binding: None, body: vec![Statement::Expr(Expr { kind: Expression::Unit, span: value.span.clone() })], nested: None, open: vec![] });
    }
    Ok(Statement::Match { value: value.clone(), arms: out })
}

/// `results` under this and a `gen fn`'s name (not generic, not a method): the type of the
/// generator a call of it makes.
pub(crate) const MADE: &str = "#made ";
/// What a `gen fn` whose parameters are numbers binds with `let`, from the tokens after its
/// parameters: the type names written (`let n: U64`) and the functions called where none is
/// (`let it = inner(k)`). `None` where a `let` binds anything else: a pattern, or a type that is
/// not one name. Its locals are numbers when each type is a number or another such generator's,
/// and each function called is not a `gen fn` or another such one (`results`, to a fixed point).
fn numbers_only(tokens: &[Token], close: usize) -> Option<(Vec<String>, Vec<String>)> {
    let name_at = |i: usize| match tokens.get(i).map(|t| &t.kind) { Some(Kind::Name(n)) => Some(n.as_str()), _ => None };
    let symbol_at = |i: usize, s: &str| matches!(tokens.get(i).map(|t| &t.kind), Some(Kind::Symbol(x)) if *x == s);
    // The body: the block after the signature's `:`.
    let mut at = close + 1;
    while at < tokens.len() && !matches!(tokens[at].kind, Kind::Indent) {
        if matches!(tokens[at].kind, Kind::Dedent | Kind::End) { return Some((Vec::new(), Vec::new())); }
        at += 1;
    }
    let (mut types, mut calls) = (Vec::new(), Vec::new());
    let mut depth = 0usize;
    while at < tokens.len() {
        match &tokens[at].kind {
            Kind::Indent => depth += 1,
            Kind::Dedent => { depth -= 1; if depth == 0 { break; } }
            Kind::End => break,
            Kind::Name(word) if word == "let" => {
                let mut j = at + 1;
                if name_at(j) == Some("mut") && name_at(j + 1).is_some() { j += 1; }
                name_at(j)?;
                if symbol_at(j + 1, ":") {
                    let ty = name_at(j + 2)?;
                    if !(symbol_at(j + 3, "=") || matches!(tokens.get(j + 3).map(|t| &t.kind), Some(Kind::Newline))) { return None; }
                    types.push(ty.to_string());
                } else if symbol_at(j + 1, "=") {
                    if let Some(called) = name_at(j + 2) && symbol_at(j + 3, "(") { calls.push(called.to_string()); }
                } else { return None; }
            }
            _ => {}
        }
        at += 1;
    }
    Some((types, calls))
}

/// `fn name(...) -> Type:` at the start of a line, without type parameters: the result type, read
/// from the tokens before anything is parsed, so a function declared later is known too.
fn results(tokens: &[Token], modules: &[usize]) -> std::collections::BTreeMap<String, Option<Type>> {
    let mut found: std::collections::BTreeMap<String, Option<Type>> = Default::default();
    // `gen fn`s whose parameters are numbers, with what their locals name (`numbers_only`).
    let mut candidates: Vec<(String, (Vec<String>, Vec<String>))> = Vec::new();
    let mut gen_fns = std::collections::BTreeSet::new();
    for at in 0..tokens.len() {
        if !matches!(&tokens[at].kind, Kind::Name(n) if n == "fn") { continue; }
        if at > 0 && !matches!(tokens[at - 1].kind, Kind::Newline | Kind::Indent | Kind::Dedent) && !matches!(&tokens[at - 1].kind, Kind::Name(n) if matches!(n.as_str(), "pub" | "sealed" | "pure" | "nopanic" | "tailrec" | "gen")) { continue; }
        let Some(Token { kind: Kind::Name(name), .. }) = tokens.get(at + 1) else { continue };
        // A generic function's result depends on the call: its name is known to be unknown, so a
        // plain function of the same name elsewhere does not lend it a type (red-team review).
        if matches!(tokens.get(at + 2).map(|t| &t.kind), Some(Kind::Symbol("<"))) { found.insert(name.clone(), None); continue; }
        if !matches!(tokens.get(at + 2).map(|t| &t.kind), Some(Kind::Symbol("("))) { continue; }
        // A method (`self` first) is not called by its bare name. A function whose first
        // parameter is a plain named type without type arguments (`value: &String`) is also
        // kept as `Owner.name`, for `x.name()` (the same key twice is unknown, as below).
        let is_method = matches!(tokens.get(at + 3).map(|t| &t.kind), Some(Kind::Name(n)) if n == "self");
        let mut from = at + 5;
        while matches!(tokens.get(from).map(|t| &t.kind), Some(Kind::Symbol("&"))) || matches!(tokens.get(from).map(|t| &t.kind), Some(Kind::Name(m)) if m == "mut") { from += 1; }
        let owner = match (tokens.get(at + 3).map(|t| &t.kind), tokens.get(at + 4).map(|t| &t.kind), tokens.get(from).map(|t| &t.kind), tokens.get(from + 1).map(|t| &t.kind)) {
            (Some(Kind::Name(_)), Some(Kind::Symbol(":")), Some(Kind::Name(owner)), Some(Kind::Symbol("," | ")"))) => Some(format!("{owner}.{name}")),
            _ => None,
        };
        let keys: Vec<String> = owner.into_iter().chain((!is_method).then(|| name.clone())).collect();
        if keys.is_empty() { continue; }
        let mut depth = 0usize;
        let mut close = None;
        for (index, token) in tokens.iter().enumerate().skip(at + 2) {
            match token.kind { Kind::Symbol("(" | "[" | "{") => depth += 1, Kind::Symbol(")" | "]" | "}") => { depth -= 1; if depth == 0 { close = Some(index); break; } } Kind::Newline | Kind::End => break, _ => {} }
        }
        let Some(close) = close else { continue };
        // A `gen fn` (not generic) whose parameters are all numbers or Bools: a call of it makes its
        // generator, a record of numbers (its locals are numbers too), whose type is named for it.
        // Such a generator may be a local of another `gen fn` (generator.rs `collect`).
        if at > 0 && matches!(&tokens[at - 1].kind, Kind::Name(g) if g == "gen") && !is_method {
            gen_fns.insert(name.clone());
            let mut numbers = true;
            let mut index = at + 3;
            while index < close {
                // `name: Type` then `,` or the closing `)`.
                let shaped = matches!(tokens.get(index).map(|t| &t.kind), Some(Kind::Name(_)))
                    && matches!(tokens.get(index + 1).map(|t| &t.kind), Some(Kind::Symbol(":")))
                    && matches!(tokens.get(index + 2).map(|t| &t.kind), Some(Kind::Name(t)) if matches!(t.as_str(), "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64" | "Bool"))
                    && (index + 3 == close || matches!(tokens.get(index + 3).map(|t| &t.kind), Some(Kind::Symbol(","))));
                if !shaped { numbers = false; break; }
                index += 4;
            }
            // Any such `gen fn` makes its generator, stepped by `next` where a local of another
            // holds it (generator.rs `containers`), under a key no source can spell.
            if !generator::built_in(&generator::type_name(name)) {
                let made = Type::Named(generator::type_name(name), Vec::new());
                match found.get(&format!("{MADE}{name}")) { Some(_) => { found.insert(format!("{MADE}{name}"), None); } None => { found.insert(format!("{MADE}{name}"), Some(made)); } }
            }
            // Its locals are numbers too, or generators of numbers: with any other, it is lowered
            // once its body is checked and its record holds more than numbers (review of the
            // lowering: a local of another `gen fn` that held one was copied as numbers).
            let locals = if numbers { numbers_only(tokens, close) } else { None };
            if numbers && locals.is_none() { numbers = false; }
            if let Some(locals) = locals { candidates.push((name.clone(), locals)); }
            if numbers && !generator::built_in(&generator::type_name(name)) {
                let made = Type::Named(generator::type_name(name), Vec::new());
                match found.get(name) { Some(_) => { found.insert(name.clone(), None); } None => { found.insert(name.clone(), Some(made)); } }
                // How to make one to start from: the function and its parameters' types, under a
                // key no source can spell (generator.rs `default`).
                let parameters: Vec<Type> = (at + 3..close).step_by(4).filter_map(|i| match &tokens[i + 2].kind { Kind::Name(t) => Some(Type::Named(t.clone(), Vec::new())), _ => None }).collect();
                found.insert(format!("#generator {}", generator::type_name(name)), Some(Type::Named(name.clone(), parameters)));
            }
            continue;
        }
        let ty = if matches!(tokens.get(close + 1).map(|t| &t.kind), Some(Kind::Symbol("->"))) {
            let end = tokens[close + 2..].iter().position(|t| matches!(t.kind, Kind::Symbol(":") | Kind::Newline)).map(|p| close + 2 + p);
            end.and_then(|end| {
                let mut slice = tokens[close + 2..end].to_vec();
                slice.push(Token { kind: Kind::End, span: tokens[end].span.clone() });
                let mut parser = Parser::written(slice, modules);
                parser.ty().ok().filter(|t| matches!(t, Type::Named(n, a) if a.is_empty() && matches!(n.as_str(), "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64" | "Bool")))
            })
        } else { None };
        for name in keys { match found.get(&name) { Some(_) => { found.insert(name, None); } None => { found.insert(name, ty.clone()); } } }
    }
    // A generator of numbers whose locals are not all numbers, or hold a generator that is not
    // one, is not one either; to a fixed point.
    let number = |t: &str| matches!(t, "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64" | "Bool");
    loop {
        let kept: std::collections::BTreeSet<String> = candidates.iter().map(|(n, _)| n.clone()).collect();
        let made: std::collections::BTreeSet<String> = kept.iter().map(|n| generator::type_name(n)).collect();
        let before = candidates.len();
        candidates.retain(|(_, (types, calls))| types.iter().all(|t| number(t) || made.contains(t)) && calls.iter().all(|c| !gen_fns.contains(c) || kept.contains(c)));
        if candidates.len() == before { break; }
    }
    let kept: std::collections::BTreeSet<String> = candidates.into_iter().map(|(n, _)| n).collect();
    let dropped: Vec<String> = found.iter().filter_map(|(key, value)| {
        let made = key.strip_prefix("#generator ")?;
        match value { Some(Type::Named(function, _)) if !kept.contains(function) => Some(made.to_string()), _ => None }
    }).collect();
    for made in dropped {
        if let Some(Some(Type::Named(function, _))) = found.remove(&format!("#generator {made}")) && found.get(&function).is_some_and(|t| t.as_ref().is_some_and(|t| matches!(t, Type::Named(n, a) if *n == made && a.is_empty()))) {
            found.remove(&function);
        }
    }
    found
}

#[cfg(test)]
mod checkpoint_differential {
    use super::*;

    #[test]
    fn import_prefix_reuse_preserves_current_suffix_and_global_inputs() {
        let prefix = "pub fn bump(n: U64) -> U64:\n    return n + 1\n";
        let suffixes = [
            "import library 0\nfn main():\n    let x = library.bump(1)\n    return\n",
            "import library 0\nfn main():\n    let renamed = library.bump(1)\n    return\n",
            "import library 0\nfn later() -> U64:\n    return 2\nfn main():\n    return\n",
            "import library 0\nfn later() -> Bool:\n    return true\nfn main():\n    return\n",
            "import library 0\nfn main():\n    let =\n",
        ];
        let mut cache = Prefix::default();
        for prefix in [prefix, "pub fn bump(n: U64) -> U64:\n    return n + 2\n"] {
            for (index, suffix) in suffixes.iter().enumerate() {
                let source = format!("{prefix}{suffix}");
                let modules = [0, prefix.len()];
                let parse = |checkpoint| parse_target_inner(
                    &source, &modules, &Default::default(), None, None, Target::Wasm, checkpoint, None,
                );
                match (parse(Some(&mut cache)), parse(None)) {
                    (Ok(cached), Ok(fresh)) if index < 4 => {
                        assert_eq!(cached, fresh);
                        assert!(cache.source.is_some());
                    }
                    (Err(cached), Err(fresh)) if index == 4 => assert_eq!(
                        (cached.code, cached.span, cached.message),
                        (fresh.code, fresh.span, fresh.message),
                    ),
                    _ => panic!("checkpoint changed parse outcome"),
                }
            }
        }
    }
}
