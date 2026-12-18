//! Map a parser's byte offset back to the source spelling of its argument.
//! This runs only on an error. A computed argument has no such mapping.
use super::{Function, ast};
use ast::{Expression, Statement};
use std::ops::Range;

pub(super) fn input_byte(
    text: &str,
    syntax: &ast::Program,
    function: &Function,
    error: &Range<usize>,
    offset: u64,
) -> Option<Range<usize>> {
    let initializer = syntax.declarations.iter().find_map(|d| match d {
        ast::Declaration::Function(f) if f.name == function.name => Some(f),
        _ => None,
    })?;
    let span = argument(&initializer.body, error)?;
    let raw = text
        .get(span.clone())?
        .strip_prefix('"')?
        .strip_suffix('"')?;
    let mut decoded = 0;
    let mut chars = raw.char_indices();
    let offset = usize::try_from(offset).ok()?;
    while let Some((i, c)) = chars.next() {
        let (len, bytes) = if c == '\\' {
            chars.next()?;
            (2, 1)
        } else {
            (c.len_utf8(), c.len_utf8())
        };
        decoded += bytes;
        if offset < decoded {
            let start = span.start + 1 + i;
            return Some(start..start + len);
        }
    }
    (offset == decoded).then(|| span.end - 1..span.end)
}

fn argument(body: &[Statement], error: &Range<usize>) -> Option<Range<usize>> {
    let contains = |s: &Statement| s.any_expr(&|e| &e.span == error);
    let statement = body.iter().find(|s| contains(s))?;
    let (call, branch) = match statement {
        Statement::Match { value, arms } => {
            let arm = arms.iter().find(|a| a.body.iter().any(contains))?;
            (value, &arm.body)
        }
        Statement::Guard { value, failure, .. } => (value, &failure.body),
        Statement::Block(body)
        | Statement::Using { body, .. }
        | Statement::For { body, .. }
        | Statement::While { body, .. } => return argument(body, error),
        Statement::If { yes, no, .. } => {
            return argument(yes, error).or_else(|| argument(no, error));
        }
        _ => return None,
    };
    // Nested matches often unpack an error enum before reporting its payload.
    if !matches!(call.kind, Expression::Call(..)) {
        return argument(branch, error);
    }
    let Expression::Call(_, args) = &call.kind else {
        return None;
    };
    let mut literals = args.iter().filter(|arg| {
        matches!(&arg.kind,
        Expression::Call(name, _) if matches!(&name.kind, Expression::Name(n) if n == "Text"))
    });
    let arg = literals.next()?;
    literals.next().is_none().then(|| arg.span.clone())
}
