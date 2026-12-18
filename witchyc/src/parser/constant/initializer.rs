//! Preserve non-scalar initializers as private compiler functions so they
//! have a normal signature, scope, control flow and ownership check. A
//! reference to one is a zero-argument call until target specialization.
use super::{Diagnostic, Expr, Expression, Kind, Token, word};

pub(super) struct Header {
    pub tokens: Vec<Token>,
    pub expression: Expression,
    pub next: usize,
    pub through: usize,
}

pub(super) fn lower(
    tokens: &[Token],
    at: usize,
    end: usize,
    file: usize,
    name: &str,
    declared: Option<&[Token]>,
    rhs: &[Token],
) -> Result<Header, Diagnostic> {
    let site = tokens[at + 1].span.clone();
    let refuse = |message: &'static str| Diagnostic::new("W0100", site.clone(), message);
    let marker = if declared.is_some() { "" } else { "I" };
    let key = format!("#constant{marker}{file}_{name}");
    let tok = |kind| Token {
        kind,
        span: site.clone(),
    };
    let ident = |n: &str| tok(Kind::Name(n.into()));
    let sym = |s| tok(Kind::Symbol(s));
    let mut header = vec![ident("fn"), ident(&key), sym("("), sym(")")];
    if let Some(ty) = declared {
        header.push(sym("->"));
        header.extend_from_slice(ty);
    }
    header.extend([sym(":"), tok(Kind::Newline), tok(Kind::Indent)]);
    let (next, through) = if word(rhs.first(), "static") {
        if rhs.len() != 5
            || rhs[1].kind != Kind::Symbol("(")
            || rhs[3].kind != Kind::Symbol(")")
            || rhs[4].kind != Kind::Symbol(":")
        {
            return Err(refuse("expected `static(allocator):`"));
        }
        let binder = &rhs[2];
        if !matches!(binder.kind, Kind::Name(_)) {
            return Err(refuse("expected an allocator name"));
        }
        let last = super::super::static_if::block(tokens, end + 1, &tokens[at])?;
        header.extend([
            ident("let"),
            binder.clone(),
            sym("="),
            ident("#static_allocator"),
            sym("("),
            sym(")"),
            tok(Kind::Newline),
        ]);
        // Keep the written block and its dedent, including every source span.
        (end + 2, last + 1)
    } else {
        header.push(ident("return"));
        header.extend_from_slice(rhs);
        header.extend([tok(Kind::Newline), tok(Kind::Dedent)]);
        let next = end + usize::from(tokens.get(end).is_some_and(|t| t.kind == Kind::Newline));
        (next, next)
    };
    let callee = Expr {
        kind: Expression::Name(key),
        span: site,
    };
    Ok(Header {
        tokens: header,
        expression: Expression::Call(Box::new(callee), Vec::new()),
        next,
        through,
    })
}
