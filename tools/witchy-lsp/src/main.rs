mod highlight;
mod index;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use index::{Index, Symbol, SymbolKind};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use serde_json::{Value, json};
use url::Url;
use witchy_two::{compiler::standard_library_sources, lexer::editor_line_tokens, token::Kind};

const MAX_SOURCE: u64 = 1 << 20;
const KEYWORDS: &[&str] = &[
    "always",
    "assert",
    "assume",
    "async",
    "auto",
    "await",
    "borrows",
    "brand",
    "break",
    "const",
    "continue",
    "derive",
    "else",
    "ensures",
    "false",
    "fn",
    "for",
    "from",
    "gen",
    "if",
    "impl",
    "import",
    "in",
    "invariant",
    "lemma",
    "let",
    "match",
    "move",
    "mut",
    "nopanic",
    "nosuspend",
    "predicate",
    "proof",
    "pub",
    "pure",
    "requires",
    "return",
    "sealed",
    "suspends",
    "test",
    "trait",
    "true",
    "type",
    "unsafe",
    "using",
    "var",
    "while",
    "with",
];
const BUILTIN_TYPES: &[&str] = &[
    "Any", "Bool", "F32", "F64", "I8", "I16", "I32", "I64", "Text", "U8", "U16", "U32", "U64",
    "str",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (connection, threads) = Connection::stdio();
    let initialize = connection.initialize(json!({
        "positionEncoding": "utf-16",
        "textDocumentSync": 1,
        "completionProvider": { "triggerCharacters": ["."] },
        "hoverProvider": true,
        "definitionProvider": true,
        "semanticTokensProvider": {
            "legend": { "tokenTypes": highlight::TOKEN_TYPES, "tokenModifiers": [] },
            "full": true
        },
        "workspace": { "workspaceFolders": { "supported": true, "changeNotifications": true } },
    }))?;
    let mut server = Server::new(initialize);
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    break;
                }
                connection.sender.send(server.request(request).into())?;
            }
            Message::Notification(notification) if notification.method == "exit" => break,
            Message::Notification(notification) => server.notification(notification),
            Message::Response(_) => {}
        }
    }
    drop(connection);
    threads.join()?;
    Ok(())
}

struct Document {
    text: String,
    index: Index,
}

impl Document {
    fn new(text: String) -> Self {
        let index = if text.len() <= MAX_SOURCE as usize {
            Index::new(&text)
        } else {
            Index::default()
        };
        Self { text, index }
    }
}

struct StandardModule {
    file: &'static str,
    index: Index,
}

struct Server {
    open: HashMap<String, Document>,
    roots: HashSet<PathBuf>,
    standard: BTreeMap<String, StandardModule>,
    library: Option<PathBuf>,
}

enum Imported<'a> {
    Open(&'a str, &'a Index),
    Disk(String, Index),
    Standard(Option<String>, &'a Index),
}

impl Imported<'_> {
    fn index(&self) -> &Index {
        match self {
            Self::Open(_, index) | Self::Standard(_, index) => index,
            Self::Disk(_, index) => index,
        }
    }

    fn uri(&self) -> Option<&str> {
        match self {
            Self::Open(uri, _) => Some(uri),
            Self::Disk(uri, _) => Some(uri),
            Self::Standard(uri, _) => uri.as_deref(),
        }
    }
}

impl Server {
    fn new(initialize: Value) -> Self {
        let mut roots = workspace_folders(&initialize["workspaceFolders"]).collect::<HashSet<_>>();
        if let Some(root) = initialize["rootUri"]
            .as_str()
            .and_then(file_path)
            .and_then(|path| path.canonicalize().ok())
        {
            roots.insert(root);
        }
        let standard = standard_library_sources()
            .iter()
            .map(|&(file, source)| {
                let name = file
                    .trim_start_matches("wasm-")
                    .trim_end_matches(".wy")
                    .replace('-', "_");
                (
                    name,
                    StandardModule {
                        file,
                        index: Index::new(source),
                    },
                )
            })
            .collect();
        let library = std::env::var_os("WITCHY_LIBRARY")
            .map(PathBuf::from)
            .or_else(|| {
                roots
                    .iter()
                    .map(|root| root.join("witchyc/library"))
                    .find(|path| path.join("wasm-vec.wy").is_file())
            });
        Self {
            open: HashMap::new(),
            roots,
            standard,
            library,
        }
    }

    fn notification(&mut self, notification: Notification) {
        let params = notification.params;
        if notification.method == "workspace/didChangeWorkspaceFolders" {
            for removed in workspace_folders(&params["event"]["removed"]) {
                self.roots.remove(&removed);
            }
            self.roots
                .extend(workspace_folders(&params["event"]["added"]));
            return;
        }
        let Some(uri) = params["textDocument"]["uri"].as_str() else {
            return;
        };
        match notification.method.as_str() {
            "textDocument/didOpen" => {
                if let Some(text) = params["textDocument"]["text"].as_str() {
                    self.open
                        .insert(uri.to_owned(), Document::new(text.to_owned()));
                }
            }
            "textDocument/didChange" => {
                if let Some(text) = params["contentChanges"]
                    .as_array()
                    .and_then(|changes| changes.last())
                    .filter(|change| change.get("range").is_none())
                    .and_then(|change| change["text"].as_str())
                    && let Some(document) = self.open.get_mut(uri)
                {
                    *document = Document::new(text.to_owned());
                }
            }
            "textDocument/didClose" => {
                self.open.remove(uri);
            }
            _ => {}
        }
    }

    fn request(&self, request: Request) -> Response {
        let result = match request.method.as_str() {
            "textDocument/semanticTokens/full" => {
                let data = self
                    .document(&request.params)
                    .filter(|document| document.text.len() <= MAX_SOURCE as usize)
                    .map_or_else(Vec::new, |document| highlight::encode(&document.text));
                json!({ "data": data })
            }
            method @ ("textDocument/completion"
            | "textDocument/hover"
            | "textDocument/definition") => self.at_position(method, &request.params),
            _ => {
                return Response::new_err(
                    request.id,
                    ErrorCode::MethodNotFound as i32,
                    request.method,
                );
            }
        };
        Response::new_ok(request.id, result)
    }

    fn document(&self, params: &Value) -> Option<&Document> {
        self.open.get(params["textDocument"]["uri"].as_str()?)
    }

    fn at_position(&self, method: &str, params: &Value) -> Value {
        let Some(uri) = params["textDocument"]["uri"].as_str() else {
            return Value::Null;
        };
        let Some(document) = self.open.get(uri) else {
            return Value::Null;
        };
        let Some(position) = Position::read(&params["position"], &document.text) else {
            return Value::Null;
        };
        let site = Site::new(position);
        let completion = method == "textDocument/completion";
        if site.in_comment_or_string {
            return if completion { json!([]) } else { Value::Null };
        }
        if completion && site.before.trim() == "import" && site.receiver.is_empty() {
            return Value::Array(
                self.standard
                    .keys()
                    .filter(|name| name.starts_with(site.prefix))
                    .map(|name| {
                        item(
                            name,
                            SymbolKind::Module,
                            Some("Witchy standard library"),
                            0,
                            &site,
                        )
                    })
                    .collect(),
            );
        }

        let imports = self.imports(&document.index, uri);
        let mut candidates = Vec::new();
        let index = &document.index;
        let locals = || index.locals(site.line, site.indent);
        if site.receiver.is_empty() {
            candidates.extend(locals().map(|symbol| (symbol, Some(uri), 0)));
            candidates.extend(index.top.iter().map(|symbol| (symbol, Some(uri), 1)));
            for (import, module) in &imports {
                if let Some(symbol) = &import.symbol {
                    candidates.push((symbol, Some(uri), 2));
                }
                candidates.extend(
                    module
                        .index()
                        .top
                        .iter()
                        .filter(|s| s.exported)
                        .map(|symbol| (symbol, module.uri(), 3)),
                );
            }
        } else if let Some((_, module)) = imports.iter().find(|(import, _)| {
            import
                .symbol
                .as_ref()
                .is_some_and(|s| site.receiver == [s.name.as_str()])
                && !locals().any(|local| local.name == site.receiver[0])
        }) {
            candidates.extend(
                module
                    .index()
                    .top
                    .iter()
                    .filter(|s| s.exported)
                    .map(|symbol| (symbol, module.uri(), 1)),
            );
        } else if let Some(owner) = member_owner(&site.receiver, locals(), index, &imports) {
            candidates.extend(
                index
                    .members
                    .iter()
                    .filter(|s| s.owner.as_deref() == Some(&owner))
                    .map(|symbol| (symbol, Some(uri), 1)),
            );
            for (_, module) in &imports {
                candidates.extend(
                    module
                        .index()
                        .members
                        .iter()
                        .filter(|s| s.exported && s.owner.as_deref() == Some(&owner))
                        .map(|symbol| (symbol, module.uri(), 2)),
                );
            }
        }

        if completion {
            let mut seen = HashSet::new();
            let mut items = candidates
                .into_iter()
                .filter(|(s, _, _)| s.name.starts_with(site.prefix))
                .filter(|(s, _, _)| seen.insert(s.name.as_str()))
                .map(|(s, _, rank)| item(&s.name, s.kind, Some(&s.detail), rank, &site))
                .collect::<Vec<_>>();
            if site.receiver.is_empty() {
                for (names, kind) in [
                    (BUILTIN_TYPES, SymbolKind::Type),
                    (KEYWORDS, SymbolKind::Keyword),
                ] {
                    items.extend(
                        names
                            .iter()
                            .filter(|name| name.starts_with(site.prefix) && seen.insert(**name))
                            .map(|name| item(name, kind, None, 4, &site)),
                    );
                }
            }
            return Value::Array(items);
        }

        let Some((symbol, target, _)) = candidates
            .into_iter()
            .find(|(symbol, _, _)| symbol.name == site.name)
        else {
            return Value::Null;
        };
        if method == "textDocument/hover" {
            return json!({ "contents": { "kind": "plaintext", "value": symbol.detail } });
        }
        let Some(target) = target else {
            return Value::Null;
        };
        // A token's byte column may follow a default value containing non-ASCII text.
        let line = self
            .open
            .get(target)
            .and_then(|doc| doc.text.lines().nth(symbol.line))
            .map(str::to_owned)
            .or_else(|| {
                file_path(target)
                    .and_then(|path| read_source(&path))
                    .and_then(|text| text.lines().nth(symbol.line).map(str::to_owned))
            });
        let column = line
            .as_deref()
            .and_then(|line| line.get(..symbol.column))
            .map_or(symbol.column, |prefix| prefix.encode_utf16().count());
        json!({ "uri": target, "range": range(symbol.line, column, column + symbol.name.len()) })
    }

    fn imports<'a>(
        &'a self,
        index: &'a Index,
        uri: &str,
    ) -> Vec<(&'a index::Import, Imported<'a>)> {
        let path = file_path(uri);
        index
            .imports
            .iter()
            .filter_map(|import| {
                let module = if import.standard {
                    let standard = self.standard.get(&import.target)?;
                    let uri = self
                        .library
                        .as_ref()
                        .and_then(|library| library.join(standard.file).canonicalize().ok())
                        .and_then(|file| Url::from_file_path(file).ok())
                        .map(String::from);
                    Imported::Standard(uri, &standard.index)
                } else {
                    let source = path.as_deref()?;
                    let parent = source.parent()?;
                    let relative = Path::new(&import.target);
                    if relative.is_absolute() || relative.extension()?.to_str()? != "wy" {
                        return None;
                    }
                    let target = parent.join(relative);
                    let canonical = canonical_document_path(&target)?;
                    let source_root = parent.canonicalize().ok()?;
                    if !(canonical.starts_with(&source_root)
                        || self.roots.iter().any(|root| {
                            source_root.starts_with(root) && canonical.starts_with(root)
                        }))
                    {
                        return None;
                    }
                    let uri = Url::from_file_path(canonical.clone()).ok()?.to_string();
                    let open = self.open.get_key_value(&uri).or_else(|| {
                        self.open.iter().find(|(key, _)| {
                            file_path(key)
                                .and_then(|path| canonical_document_path(&path))
                                .as_ref()
                                == Some(&canonical)
                        })
                    });
                    if let Some((key, doc)) = open {
                        Imported::Open(key, &doc.index)
                    } else {
                        Imported::Disk(uri, Index::new(&read_source(&canonical)?))
                    }
                };
                Some((import, module))
            })
            .collect()
    }
}

fn member_owner<'a>(
    receiver: &[&str],
    locals: impl Iterator<Item = &'a Symbol>,
    index: &'a Index,
    imports: &[(&index::Import, Imported<'_>)],
) -> Option<String> {
    let first = receiver[0];
    let mut owner = locals
        .chain(&index.top)
        .find(|s| s.name == first)
        .map(|s| {
            if s.kind == SymbolKind::Type {
                Some(s.name.clone())
            } else {
                s.ty.clone()
            }
        })
        .unwrap_or_else(|| Some(first.to_owned()))?;
    let mut selectors = &receiver[1..];
    if let Some((_, module)) = imports
        .iter()
        .find(|(import, _)| import.symbol.as_ref().is_some_and(|s| s.name == first))
        && owner == first
        && let Some((second, rest)) = selectors.split_first()
    {
        let symbol = module
            .index()
            .top
            .iter()
            .find(|s| s.exported && s.name == *second)?;
        owner = if symbol.kind == SymbolKind::Type {
            symbol.name.clone()
        } else {
            symbol.ty.clone()?
        };
        selectors = rest;
    }
    for selector in selectors {
        owner = index
            .members
            .iter()
            .chain(
                imports
                    .iter()
                    .flat_map(|(_, module)| module.index().members.iter().filter(|s| s.exported)),
            )
            .find(|s| s.owner.as_deref() == Some(&owner) && s.name == *selector)?
            .ty
            .clone()?;
    }
    Some(owner)
}

fn file_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

fn canonical_document_path(path: &Path) -> Option<PathBuf> {
    match path.canonicalize() {
        Ok(canonical) => Some(canonical),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
        }
        Err(_) => None,
    }
}

fn workspace_folders(folders: &Value) -> impl Iterator<Item = PathBuf> + '_ {
    folders
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|folder| file_path(folder["uri"].as_str()?)?.canonicalize().ok())
}

fn read_source(path: &Path) -> Option<String> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut source = String::new();
    let len = File::open(path)
        .ok()?
        .take(MAX_SOURCE + 1)
        .read_to_string(&mut source)
        .ok()?;
    (len as u64 <= MAX_SOURCE).then_some(source)
}

struct Position<'a> {
    line: usize,
    raw: &'a str,
    byte: usize,
}

impl<'a> Position<'a> {
    fn read(value: &Value, source: &'a str) -> Option<Self> {
        let line = usize::try_from(value["line"].as_u64()?).ok()?;
        let character = usize::try_from(value["character"].as_u64()?).ok()?;
        let raw = source.split('\n').nth(line)?.trim_end_matches('\r');
        let mut units = 0;
        for (byte, ch) in raw.char_indices() {
            if units == character {
                return Some(Self { line, raw, byte });
            }
            units += ch.len_utf16();
            if units > character {
                return None;
            }
        }
        (units == character).then_some(Self {
            line,
            raw,
            byte: raw.len(),
        })
    }
}

struct Site<'a> {
    line: usize,
    indent: usize,
    before: &'a str,
    prefix: &'a str,
    name: &'a str,
    receiver: Vec<&'a str>,
    edit: Value,
    in_comment_or_string: bool,
}

impl<'a> Site<'a> {
    fn new(position: Position<'a>) -> Self {
        let Position { line, raw, byte } = position;
        let start = name_start(raw, byte);
        let end = byte + raw[byte..].bytes().take_while(|b| identifier(*b)).count();
        let before = &raw[..start];
        let prefix = &raw[start..byte];
        let mut receiver = Vec::new();
        let mut expression = before;
        while let Some(left) = expression.strip_suffix('.') {
            let start = name_start(left, left.len());
            if start == left.len() {
                break;
            }
            receiver.push(&left[start..]);
            expression = &left[..start];
        }
        receiver.reverse();
        let in_comment_or_string = editor_line_tokens(raw).iter().any(|token| {
            matches!(token.kind, Kind::Text(_)) && token.span.start < byte && byte < token.span.end
        }) || comment_or_unfinished_string(&raw[..byte]);
        Self {
            line,
            indent: raw
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count(),
            before,
            prefix,
            name: &raw[start..end],
            receiver,
            edit: range(
                line,
                raw[..start].encode_utf16().count(),
                raw[..end].encode_utf16().count(),
            ),
            in_comment_or_string,
        }
    }
}

fn comment_or_unfinished_string(before: &str) -> bool {
    let mut string = None;
    let mut chars = before.chars().peekable();
    while let Some(ch) = chars.next() {
        match string {
            Some(_) if ch == '\\' => {
                chars.next();
            }
            Some(quote) if ch == quote => string = None,
            None if ch == '/' && chars.peek() == Some(&'/') => return true,
            None if matches!(ch, '"' | '\'') => string = Some(ch),
            _ => {}
        }
    }
    string.is_some()
}

fn identifier(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn name_start(raw: &str, end: usize) -> usize {
    end - raw.as_bytes()[..end]
        .iter()
        .rev()
        .take_while(|byte| identifier(**byte))
        .count()
}

fn range(line: usize, start: usize, end: usize) -> Value {
    json!({ "start": { "line": line, "character": start }, "end": { "line": line, "character": end } })
}

fn item(name: &str, kind: SymbolKind, detail: Option<&str>, rank: u8, site: &Site<'_>) -> Value {
    json!({
        "label": name,
        "kind": kind as u8,
        "detail": detail.unwrap_or_default(),
        "sortText": format!("{rank}{name}"),
        "textEdit": { "range": site.edit, "newText": name }
    })
}
