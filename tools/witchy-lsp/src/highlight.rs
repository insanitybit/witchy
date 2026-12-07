use witchy_two::{
    lexer::editor_line_tokens,
    token::{Kind, Token},
};

use crate::{BUILTIN_TYPES, KEYWORDS};

pub const TOKEN_TYPES: &[&str] = &[
    "keyword",
    "type",
    "function",
    "string",
    "number",
    "comment",
    "operator",
    "namespace",
];

#[repr(u32)]
enum Highlight {
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    Operator,
    Namespace,
}

/// LSP encodes tokens as five integers, relative to the preceding token.
pub fn encode(source: &str) -> Vec<u32> {
    let mut data = Vec::new();
    let (mut previous_line, mut previous_column) = (0, 0);
    for (row, line) in source.lines().enumerate() {
        let tokens = editor_line_tokens(line);
        let (mut end, mut column) = (0, 0);
        let mut append = |start, finish, kind| {
            column += utf16_len(&line[end..start]);
            let length = utf16_len(&line[start..finish]);
            let row = row as u32;
            let delta_line = row - previous_line;
            let delta_column = if delta_line == 0 {
                column - previous_column
            } else {
                column
            };
            data.extend([delta_line, delta_column, length, kind as u32, 0]);
            (previous_line, previous_column) = (row, column);
            end = finish;
            column += length;
        };

        for (index, token) in tokens.iter().enumerate() {
            let previous = index.checked_sub(1).and_then(|i| tokens.get(i));
            if let Some(kind) = classify(token, previous, tokens.get(index + 1), line) {
                append(token.span.start, token.span.end, kind);
            }
        }

        // The compiler lexer discards line comments and keeps the prefix of a
        // malformed line for editor clients.
        let lexed = tokens.last().map_or(0, |token| token.span.end);
        let remaining = line[lexed..].trim_start();
        let kind = if remaining.starts_with("//") {
            Some(Highlight::Comment)
        } else if remaining.starts_with(['"', '\'']) {
            Some(Highlight::String)
        } else {
            None
        };
        if let Some(kind) = kind {
            append(line.len() - remaining.len(), line.len(), kind);
        }
    }
    data
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

fn classify(
    token: &Token,
    previous: Option<&Token>,
    next: Option<&Token>,
    line: &str,
) -> Option<Highlight> {
    Some(match &token.kind {
        Kind::Reserved(_) | Kind::Brand => Highlight::Keyword,
        Kind::Name(name) if KEYWORDS.contains(&name.as_str()) => Highlight::Keyword,
        Kind::Name(name)
            if BUILTIN_TYPES.contains(&name.as_str())
                || name.starts_with(|character: char| character.is_ascii_uppercase()) =>
        {
            Highlight::Type
        }
        Kind::Name(_)
            if matches!(previous.map(|token| &token.kind),
            Some(Kind::Name(keyword)) if matches!(keyword.as_str(), "import" | "from")) =>
        {
            Highlight::Namespace
        }
        Kind::Name(_)
            if matches!(previous.map(|token| &token.kind),
            Some(Kind::Name(keyword)) if matches!(keyword.as_str(), "fn" | "lemma" | "predicate"))
                || matches!(next.map(|token| &token.kind), Some(Kind::Symbol("("))) =>
        {
            Highlight::Function
        }
        Kind::Text(_) => Highlight::String,
        Kind::Integer(_) if line[token.span.clone()].starts_with('\'') => Highlight::String,
        Kind::Integer(_) | Kind::Float(_) | Kind::Duration(_) => Highlight::Number,
        Kind::Symbol(symbol)
            if !matches!(
                *symbol,
                "(" | ")" | "[" | "]" | "{" | "}" | "." | "," | ":" | ";"
            ) =>
        {
            Highlight::Operator
        }
        _ => return None,
    })
}
