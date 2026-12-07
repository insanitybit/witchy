use witchy_two::{
    lexer::editor_line_tokens,
    token::{Kind, Token},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Method = 2,
    Field = 5,
    Variable = 6,
    Type = 7,
    Module = 9,
    Variant = 20,
    Constant = 21,
    Function = 3,
    Keyword = 14,
}

#[derive(Clone)]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    pub detail: String,
    pub line: usize,
    pub column: usize,
    pub exported: bool,
    pub owner: Option<String>,
    pub ty: Option<String>,
}

struct Owner {
    name: String,
    is_record_or_sum: bool,
    exported: bool,
    sealed: bool,
}

pub struct Import {
    pub target: String,
    pub standard: bool,
    pub symbol: Option<Symbol>,
}

#[derive(Default)]
pub struct Index {
    pub top: Vec<Symbol>,
    pub members: Vec<Symbol>,
    pub imports: Vec<Import>,
    bindings: Vec<Binding>,
}

struct Binding {
    symbol: Symbol,
    indent: usize,
    end: usize,
}

impl Index {
    pub fn new(text: &str) -> Self {
        let mut result = Self::default();
        let mut owner: Option<Owner> = None;
        let mut active: Vec<usize> = Vec::new();
        let mut pending = None::<(usize, Vec<Symbol>)>;

        for (line, raw) in text.lines().enumerate() {
            let tokens = editor_line_tokens(raw);
            let Some(first) = tokens.first() else {
                continue;
            };
            let indent = first.span.start;
            while let Some(&binding) = active.last() {
                if result.bindings[binding].indent < indent {
                    break;
                }
                active.pop();
                result.bindings[binding].end = line;
            }
            if indent == 0 {
                owner = None;
            }
            if let Some((declaration, parameters)) = pending.take()
                && indent > declaration
            {
                for parameter in parameters {
                    result.bind(parameter, indent.saturating_sub(1), &mut active);
                }
            }

            let mut head = tokens.as_slice();
            let exported = word(head.first()) == Some("pub");
            let mut sealed = false;
            while matches!(
                word(head.first()),
                Some("pub" | "pure" | "nopanic" | "async" | "sealed" | "gen" | "unsafe")
            ) {
                sealed |= word(head.first()) == Some("sealed");
                head = &head[1..];
            }
            let Some(keyword) = word(head.first()) else {
                continue;
            };
            let Some(next) = head.get(1) else {
                if indent == 4
                    && let Some(owner) = owner.as_ref().filter(|owner| owner.is_record_or_sum)
                    && keyword.starts_with(|c: char| c.is_ascii_uppercase())
                {
                    result.members.push(symbol(
                        first,
                        line,
                        raw,
                        SymbolKind::Variant,
                        owner.exported,
                        Some(&owner.name),
                    ));
                }
                continue;
            };

            if indent == 0 && keyword == "import" {
                if let Some(import) = import(next, line, raw) {
                    result.imports.push(import);
                }
                continue;
            }

            if indent == 0 && keyword == "impl" {
                let header = after_generics(&head[1..]);
                let target = header
                    .iter()
                    .position(|t| word(Some(t)) == Some("for"))
                    .map_or(header, |index| &header[index + 1..]);
                owner = base_type(target).map(|name| Owner {
                    name,
                    is_record_or_sum: false,
                    exported: false,
                    sealed: false,
                });
                continue;
            }

            if indent == 0
                && matches!(keyword, "type" | "trait" | "capability" | "brand")
                && let Some(name) = word(Some(next))
            {
                result
                    .top
                    .push(symbol(next, line, raw, SymbolKind::Type, exported, None));
                owner = Some(Owner {
                    name: name.to_owned(),
                    is_record_or_sum: keyword == "type",
                    exported,
                    sealed,
                });
                continue;
            }

            if word(Some(next)).is_none() && !matches!(next.kind, Kind::Symbol(":" | "(")) {
                continue;
            }
            let member_owner = owner
                .as_ref()
                .filter(|_| indent == 4)
                .map(|owner| owner.name.as_str());
            match keyword {
                "fn" | "predicate" | "lemma"
                    if (indent == 0 || member_owner.is_some()) && word(Some(next)).is_some() =>
                {
                    let kind = if member_owner.is_some() {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    let mut declaration = symbol(next, line, raw, kind, exported, member_owner);
                    let (parameters, returns) = signature(&head[2..], line, raw);
                    pending = Some((indent, parameters));
                    declaration.ty = returns;
                    if member_owner.is_some() {
                        result.members.push(declaration);
                    } else {
                        result.top.push(declaration);
                    }
                }
                "let" if indent == 0 && word(Some(next)).is_some() => {
                    let mut declaration =
                        symbol(next, line, raw, SymbolKind::Constant, exported, None);
                    declaration.ty = binding_type(&head[2..], &result.top);
                    result.top.push(declaration);
                }
                "let" | "var" | "for" if indent > 0 && word(Some(next)).is_some() => {
                    let mut local = symbol(next, line, raw, SymbolKind::Variable, false, None);
                    local.ty = binding_type(&head[2..], &result.top);
                    // A loop variable is visible only in the loop body.
                    let scope = if keyword == "for" { indent } else { indent - 1 };
                    result.bind(local, scope, &mut active);
                }
                _ if indent == 4
                    && let Some(owner) = owner.as_ref().filter(|owner| owner.is_record_or_sum) =>
                {
                    let kind = match next.kind {
                        Kind::Symbol(":") => SymbolKind::Field,
                        Kind::Symbol("(")
                            if keyword.starts_with(|c: char| c.is_ascii_uppercase()) =>
                        {
                            SymbolKind::Variant
                        }
                        _ => continue,
                    };
                    let mut member = symbol(
                        first,
                        line,
                        raw,
                        kind,
                        owner.exported && (kind != SymbolKind::Field || !owner.sealed),
                        Some(&owner.name),
                    );
                    if kind == SymbolKind::Field {
                        member.ty = base_type(&head[2..]);
                    }
                    result.members.push(member);
                }
                _ => {}
            }
        }
        result
    }

    fn bind(&mut self, symbol: Symbol, indent: usize, active: &mut Vec<usize>) {
        active.push(self.bindings.len());
        self.bindings.push(Binding {
            symbol,
            indent,
            end: usize::MAX,
        });
    }

    pub fn locals(&self, line: usize, indent: usize) -> impl Iterator<Item = &Symbol> {
        self.bindings
            .iter()
            .rev()
            .filter(move |binding| {
                binding.symbol.line < line && line < binding.end && binding.indent < indent
            })
            .map(|binding| &binding.symbol)
    }
}

pub fn word(token: Option<&Token>) -> Option<&str> {
    match &token?.kind {
        Kind::Name(name) => Some(name),
        Kind::Reserved(name) => Some(name),
        Kind::Brand => Some("brand"),
        _ => None,
    }
}

fn symbol(
    token: &Token,
    line: usize,
    raw: &str,
    kind: SymbolKind,
    exported: bool,
    owner: Option<&str>,
) -> Symbol {
    Symbol {
        name: word(Some(token)).unwrap().to_owned(),
        kind,
        detail: raw
            .trim()
            .strip_suffix(':')
            .unwrap_or(raw.trim())
            .to_owned(),
        line,
        column: token.span.start,
        exported,
        owner: owner.map(str::to_owned),
        ty: None,
    }
}

fn import(token: &Token, line: usize, raw: &str) -> Option<Import> {
    let (target, standard, alias) = match &token.kind {
        Kind::Name(name) => (name.clone(), true, Some(name.clone())),
        Kind::Text(path) => {
            let alias = std::path::Path::new(path.trim_start_matches('@'))
                .file_stem()
                .and_then(|part| part.to_str())
                .filter(|name| {
                    name.starts_with(|c: char| c.is_ascii_lowercase())
                        && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
                .map(str::to_owned);
            (path.clone(), false, alias)
        }
        _ => return None,
    };
    let symbol = alias.map(|name| Symbol {
        name,
        kind: SymbolKind::Module,
        detail: raw.trim().to_owned(),
        line,
        column: token.span.start + usize::from(!standard),
        exported: false,
        owner: None,
        ty: None,
    });
    Some(Import {
        target,
        standard,
        symbol,
    })
}

fn after_generics(tokens: &[Token]) -> &[Token] {
    if !matches!(
        tokens.first().map(|token| &token.kind),
        Some(Kind::Symbol("<"))
    ) {
        return tokens;
    }
    let mut depth = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Symbol("<") => depth += 1,
            Kind::Symbol(">") => {
                depth -= 1;
                if depth == 0 {
                    return &tokens[index + 1..];
                }
            }
            _ => {}
        }
    }
    &[]
}

fn base_type(tokens: &[Token]) -> Option<String> {
    let mut start = 0;
    while let Some(t) = tokens.get(start) {
        if matches!(t.kind, Kind::Symbol("&")) || matches!(word(Some(t)), Some("mut" | "own")) {
            start += 1;
        } else {
            break;
        }
    }
    let name = word(tokens.get(start))?;
    if matches!(
        tokens.get(start + 1).map(|t| &t.kind),
        Some(Kind::Symbol("."))
    ) {
        return word(tokens.get(start + 2)).map(str::to_owned);
    }
    Some(name.to_owned())
}

fn signature(tokens: &[Token], line: usize, raw: &str) -> (Vec<Symbol>, Option<String>) {
    let mut parameters = Vec::new();
    let mut depth = 0usize;
    let mut generic = 0usize;
    let mut expect_parameter = false;
    let mut parameters_started = false;
    for (index, token) in tokens.iter().enumerate() {
        if expect_parameter {
            expect_parameter = false;
            if word(Some(token)).is_some()
                && matches!(
                    tokens.get(index + 1).map(|t| &t.kind),
                    Some(Kind::Symbol(":"))
                )
            {
                let mut parameter = symbol(token, line, raw, SymbolKind::Variable, false, None);
                parameter.ty = base_type(&tokens[index + 2..]);
                parameter.detail = parameter.ty.as_ref().map_or_else(
                    || parameter.name.clone(),
                    |ty| format!("{}: {ty}", parameter.name),
                );
                parameters.push(parameter);
            }
        }
        match token.kind {
            Kind::Symbol("<") => generic += 1,
            Kind::Symbol(">") => generic = generic.saturating_sub(1),
            Kind::Symbol("(") => {
                depth += 1;
                if !parameters_started {
                    parameters_started = true;
                    expect_parameter = true;
                }
            }
            Kind::Symbol(")") => depth = depth.saturating_sub(1),
            Kind::Symbol(",") if depth == 1 && generic == 0 => expect_parameter = true,
            Kind::Symbol("->") if depth == 0 => {
                return (parameters, base_type(&tokens[index + 1..]));
            }
            _ => {}
        }
    }
    (parameters, None)
}

fn binding_type(tokens: &[Token], functions: &[Symbol]) -> Option<String> {
    let first = tokens.first()?;
    if first.kind == Kind::Symbol(":") {
        return base_type(&tokens[1..]);
    }
    if first.kind != Kind::Symbol("=") {
        return None;
    }
    match &tokens.get(1)?.kind {
        Kind::Text(_) => Some("Text".into()),
        Kind::Name(name) if matches!(name.as_str(), "true" | "false") => Some("Bool".into()),
        Kind::Name(_) => {
            let name = base_type(&tokens[1..])?;
            if name.starts_with(|c: char| c.is_ascii_uppercase()) {
                return Some(name);
            }
            functions
                .iter()
                .find(|f| f.name == name)
                .and_then(|f| f.ty.clone())
        }
        _ => None,
    }
}
