//! A checked library prefix leaves the lexer between complete lines. Save
//! a parser checkpoint, its reads of whole-program tables and the last
//! declaration. Reparse that declaration with the current trailing dedents.
//! When the client could change a library token, use the full source path.
use super::{Declaration, Kind, Parser, Prefix, Target, Token, Type};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

type Results = BTreeMap<String, Option<Type>>;

// Only active while creating an image from the compiler's own library.
// Record negative reads too. A previously absent name can acquire a type.
thread_local! {
    static RECORD: RefCell<Option<Record>> = const { RefCell::new(None) };
}

pub(crate) fn preparing<T>(run: impl FnOnce() -> T) -> (T, Record) {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            RECORD.take();
        }
    }
    let _restore = Restore;
    RECORD.set(Some(Record::default()));
    let result = run();
    (result, RECORD.take().unwrap_or_default())
}

// A later client can instantiate a library pattern with new arguments.
// The saved parser only has the expansions for the original arguments.
pub(super) fn omit_syntax() {
    RECORD.take();
}

pub(super) fn get<'a>(results: &'a Results, key: &str) -> Option<&'a Option<Type>> {
    RECORD.with_borrow_mut(|record| {
        if let Some(reads) = record {
            reads.keys.insert(key.to_owned());
        }
    });
    results.get(key)
}

pub(super) fn contains(results: &Results, key: &str) -> bool {
    get(results, key).is_some()
}

// The dedents ending a module can have the first application token's
// position. Stop before the last complete declaration so comments and
// blank lines above the first import don't move a cached span.
pub(super) fn boundary(tokens: &[Token], end: usize) -> usize {
    if !RECORD.with_borrow(Option::is_some) {
        return end;
    }
    let mut last = None;
    let mut indent = 0usize;
    let mut line = true;
    for token in tokens.iter().take_while(|t| t.span.start < end) {
        match token.kind {
            Kind::Indent => indent += 1,
            Kind::Dedent => indent = indent.saturating_sub(1),
            Kind::Newline => line = true,
            _ => {
                if line && indent == 0 {
                    last = Some(token.span.start);
                }
                line = false;
            }
        }
    }
    last.filter(|&at| at > 0).unwrap_or(end)
}

use crate::{
    compiler::standard::{self, Library},
    image::Image,
};

#[derive(Default)]
pub(crate) struct Record {
    keys: BTreeSet<String>,
    tail: Option<Tail>,
    types: BTreeSet<String>,
}

#[derive(witchy_library_image::Image, Clone)]
struct Tail {
    words: BTreeSet<String>,
    tokens: Vec<Token>,
}

pub(super) fn tables(declared: &super::private_types::Shared) {
    RECORD.with_borrow_mut(|record| {
        if let Some(record) = record {
            record.types.extend(declared.keys().cloned());
        }
    });
}

pub(super) fn capture(parser: &Parser, observed: usize) {
    RECORD.with_borrow_mut(|record| {
        let Some(record) = record else { return };
        if !parser.shared_private.is_empty() || !parser.recipes.is_empty() || parser.cursor == 0 {
            return;
        }
        let end = *parser.modules.last().unwrap();
        let Some(import) = parser
            .tokens
            .iter()
            .position(|t| t.span.start == end && matches!(&t.kind,Kind::Name(n) if n=="import"))
        else {
            return;
        };
        if import <= parser.cursor
            || observed > import
            || parser.tokens[..observed]
                .iter()
                .any(|t| t.span.start >= end)
        {
            return;
        }
        let words = parser.tokens[..import]
            .iter()
            .filter_map(|t| match &t.kind {
                Kind::Name(n) => Some(n.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        // The synthetic main contributes only one entry to results.
        if words.contains("main") {
            return;
        }
        // results() can remove a generator's entry when solving its
        // dependencies. An ordinary function with the same name in a
        // later file could turn that absence into an ambiguous entry.
        for tokens in parser.tokens[..import].windows(3) {
            if let (Kind::Name(g), Kind::Name(f), Kind::Name(name)) =
                (&tokens[0].kind, &tokens[1].kind, &tokens[2].kind)
                && g == "gen"
                && f == "fn"
            {
                record.keys.insert(name.clone());
            }
        }
        let tokens = parser.tokens[parser.cursor - 1..import].to_vec();
        if tokens
            .iter()
            .any(|t| t.span.start >= end && !(t.kind == Kind::Dedent && t.span == (end..end)))
        {
            return;
        }
        record.tail = Some(Tail { words, tokens });
    })
}

impl Prefix {
    pub(crate) fn image(self, record: Record) -> Option<crate::image::Section> {
        let saved = self.source?;
        let mut bytes = crate::image::Writer::section();
        Loaded {
            tail: record.tail?,
            types: record.types,
            reads: record.keys,
            state: saved.state,
            declarations: saved.declarations,
        }
        .encode(&mut bytes);
        Some(bytes.finish())
    }
}

#[derive(Clone, witchy_library_image::Image)]
struct Loaded {
    tail: Tail,
    types: BTreeSet<String>,
    reads: BTreeSet<String>,
    state: Parser,
    declarations: Vec<Declaration>,
}

impl Loaded {
    fn load(library: &Library) -> Option<Self> {
        let section = library.syntax()?;
        let mut bytes = section.reader();
        let value = Self::decode(&mut bytes)?;
        bytes.is_empty().then_some(value)
    }
}

// One entry in place of the resident source checkpoint. Prepare its copy
// between edits, just like a checkpoint built from application source.
pub(super) struct Resident {
    library: Library,
    saved: Loaded,
    next: Option<Loaded>,
}

impl Resident {
    pub(super) fn prepare(&mut self) {
        if self.next.is_none() {
            self.next = Some(self.saved.clone());
        }
    }
    fn take(cache: Option<&mut Prefix>, library: &Library) -> Option<Loaded> {
        let Some(cache) = cache else {
            return Loaded::load(library);
        };
        if let Some(old) = &mut cache.library
            && old.library.same_syntax(library)
        {
            return Some(old.next.take().unwrap_or_else(|| old.saved.clone()));
        }
        let loaded = Loaded::load(library)?;
        cache.library = Some(Box::new(Self {
            library: library.clone(),
            saved: loaded.clone(),
            next: None,
        }));
        Some(loaded)
    }
}

struct Suffix {
    at: usize,
    tokens: Vec<Token>,
    renamer: super::private_types::Renamer,
    sites: super::constant::Sites,
}

fn prepare_suffix(suffix: &str, end: usize, modules: &[usize], target: Target) -> Option<Suffix> {
    let mut tokens = crate::lexer::lex(suffix).ok()?;
    for token in &mut tokens {
        token.span.start += end;
        token.span.end += end;
    }
    let first = tokens.first()?;
    // A second dependency may start directly with a declaration. Preserve
    // the top-level token boundary needed to replay the trailing dedents.
    if !matches!(&first.kind, Kind::Name(n) if n=="import" ||
        (modules.last()!=Some(&end) && matches!(n.as_str(),"pub"|"fn"|"impl"|"type"|"trait"|"pure"|"nopanic")))
    {
        return None;
    }
    let at = first.span.start;
    super::closure::refuse_generated(&tokens, 0).ok()?;
    let tokens = super::static_if::select(tokens, target).ok()?;
    super::interpolation::written_names(&tokens).ok()?;
    // A new generator would require the full generator fixed point.
    if tokens
        .iter()
        .any(|t| matches!(&t.kind,Kind::Name(n) if n=="gen"))
    {
        standard::trace(|| "syntax miss (new generator)".into());
        return None;
    }
    let (tokens, shared, renamer, sites) = super::private_types::separate(tokens, modules).ok()?;
    if !shared.is_empty() {
        standard::trace(|| "syntax miss (shared type names)".into());
        return None;
    }
    Some(Suffix {
        at,
        tokens,
        renamer,
        sites,
    })
}

type Restored = (Parser, Vec<Declaration>, BTreeSet<String>);
pub(super) fn resume(
    library: &Library,
    source: &str,
    modules: &[usize],
    target: Target,
    cache: Option<&mut Prefix>,
) -> Option<Restored> {
    let end = library.end;
    if !library.has_syntax() || source.len() > 1_048_576 || !source[..end].ends_with('\n') {
        return None;
    }
    let suffix = source.get(end..)?;
    let prepare = || prepare_suffix(suffix, end, modules, target);
    // For a large suffix, its tokens and the packaged syntax can be
    // prepared independently. Only the parser thread handles source or a
    // resident checkpoint. All the usual compatibility checks follow.
    let (
        Suffix {
            at,
            tokens,
            renamer,
            sites,
        },
        loaded,
    ) = if cache.is_none()
        && suffix.len() >= 16 * 1024
        && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1)
    {
        std::thread::scope(|scope| {
            let pending = std::thread::Builder::new()
                .stack_size(crate::compiler::COMPILER_STACK)
                .spawn_scoped(scope, || Loaded::load(library));
            let suffix = prepare()?;
            let loaded = match pending {
                Ok(job) => job
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?,
                Err(_) => Loaded::load(library)?,
            };
            Some((suffix, loaded))
        })?
    } else {
        (prepare()?, Resident::take(cache, library)?)
    };
    let Loaded {
        mut tail,
        types,
        reads,
        mut state,
        declarations,
    } = loaded;
    // Detect even a private type which would rename a library declaration.
    for pair in tokens.windows(2) {
        if let (Kind::Name(keyword), Kind::Name(name)) = (&pair[0].kind, &pair[1].kind)
            && matches!(keyword.as_str(), "type" | "trait" | "capability")
            && types.contains(name)
        {
            standard::trace(|| format!("syntax miss (type name {name})"));
            return None;
        }
    }
    // Another library may follow the matched prefix. Its declarations
    // and the client are checked against all the original prefix reads.
    if !modules.starts_with(&state.modules) || state.modules.last() != Some(&end) {
        return None;
    }
    state.modules = modules.to_vec();
    // Module constants are resolved by name, including private-name
    // diagnostics and qualified uses. Reuse only when resolution is
    // independent in both directions. Otherwise run the full pass.
    if !state.constants.is_empty() {
        let names = state
            .constants
            .keys()
            .map(|key| key.rsplit_once('@').map(|(name, _)| name))
            .collect::<Option<BTreeSet<_>>>()?;
        if tokens
            .iter()
            .any(|t| matches!(&t.kind, Kind::Name(n) if names.contains(n.as_str())))
        {
            standard::trace(|| "syntax miss (library constant in suffix)".into());
            return None;
        }
    }
    let tokens = if sites.declarations.is_empty() {
        tokens
    } else {
        let (tokens, constants) = super::constant::lift(tokens, modules, sites).ok()?;
        for key in constants.keys() {
            if tail.words.contains(key.rsplit_once('@')?.0) {
                standard::trace(|| "syntax miss (client constant in prefix)".into());
                return None;
            }
        }
        state.constants.extend(constants);
        tokens
    };
    // Match prepare(): specialize after resolving module constants, before
    // collecting result types. A pattern is recognized by name across files.
    // If a library token could be one of its uses (or an ordinary function
    // of the same name), expansion needs the original source of both.
    let tokens = if suffix.contains("const") {
        let (tokens, patterns) = super::const_generics::expand(tokens, &state.constants).ok()?;
        if patterns.iter().any(|name| tail.words.contains(name)) {
            standard::trace(|| "syntax miss (client const parameter in prefix)".into());
            return None;
        }
        tokens
    } else {
        tokens
    };
    let mut results = super::results(&tokens, modules);
    super::expression::note_variants(&tokens, &mut results);
    if reads.contains("main") && results.get("main") != state.results.get("main") {
        return None;
    }
    state.results.remove("main");
    for (key, value) in results {
        // Just as in results(), two definitions with one name give no
        // type hint. Keep a prior successful read only if it is unchanged.
        if let Some(existing) = state.results.get_mut(&key) {
            if existing.is_some() && reads.contains(&key) {
                standard::trace(|| format!("syntax miss (ambiguous result for {key})"));
                return None;
            }
            *existing = None;
        } else {
            if reads.contains(&key) {
                standard::trace(|| format!("syntax miss (new result for {key})"));
                return None;
            }
            state.results.insert(key, value);
        }
    }
    for deferred in &mut state.deferred {
        deferred.results = state.results.clone();
    }
    for token in &mut tail.tokens {
        if token.span.start == end {
            token.span = at..at;
        }
    }
    state.renamer = renamer;
    state.cursor = 1;
    state.tokens = tail.tokens;
    state.tokens.extend(tokens);
    standard::trace(|| format!("restored {} declarations", declarations.len()));
    Some((state, declarations, tail.words))
}
