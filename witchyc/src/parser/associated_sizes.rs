//! Keep operations in source order until the selecting trait, its inputs
//! and its premises are known. Only closed arithmetic and ordinary const
//! parameters can be normalized before name resolution.
use super::*;

impl Parser {
    pub(super) fn static_comparison(&mut self) -> Result<Expr, Diagnostic> {
        fn mark(e: &mut Expr, arithmetic: &mut bool, depth: u8) -> Option<bool> {
            if depth > 32 { return None; }
            match &mut e.kind {
                Expression::Field(root, item) if matches!(root.kind, Expression::Name(_)) => {
                    *item = format!("#static#{item}");
                    Some(true)
                }
                Expression::Integer(_) | Expression::Bool(_) => Some(false),
                Expression::Binary("+" | "-" | "*", a, b) => {
                    *arithmetic = true;
                    Some(mark(a, arithmetic, depth+1)? | mark(b, arithmetic, depth+1)?)
                }
                _ => None,
            }
        }
        let mut e = self.expression(0)?;
        let mut arithmetic = false;
        let has_slot = match &mut e.kind {
            Expression::Binary("==" | "!=" | "<" | "<=" | ">" | ">=", a, b) =>
                mark(a, &mut arithmetic, 0).zip(mark(b, &mut arithmetic, 0)).map(|(x,y)| x || y),
            Expression::Field(..) => mark(&mut e, &mut arithmetic, 0),
            _ => None,
        };
        if has_slot != Some(true) { return Err(self.error("static if needs a generic constant condition")); }
        if !arithmetic { return Ok(e); }
        let span = e.span.clone();
        self.uses.push(("#static-size".into(), span.clone()));
        Ok(Expr { kind: Expression::Unary("#static-size", Box::new(e)), span })
    }

    pub(super) fn associated_size(&mut self) -> Result<Option<Type>, Diagnostic> {
        if !self.tokens[self.cursor..].iter()
            .take_while(|t| !matches!(t.kind, Kind::Symbol("]") | Kind::Newline | Kind::End))
            .any(|t| t.kind == Kind::Symbol(".")) {
            return Ok(None);
        }
        Ok(Some(self.size_sum(0, 0)?))
    }

    fn size_sum(&mut self, precedence: u8, depth: usize) -> Result<Type, Diagnostic> {
        if depth > 32 {
            return Err(self.error("associated length expression is too deep"));
        }
        let start = self.cursor;
        let mut term = self.size_atom(depth)?;
        loop {
            let (power, op) = match self.token().kind {
                Kind::Symbol("+") => (1, "Witchy#SizeAdd"),
                Kind::Symbol("-") => (1, "Witchy#SizeSub"),
                Kind::Symbol("*") => (2, "Witchy#SizeMul"),
                _ => break,
            };
            if power <= precedence { break; }
            if self.cursor - start > 128 {
                return Err(self.error("associated length expression is too large"));
            }
            self.take();
            let rhs = self.size_sum(power, depth + 1)?;
            term = Type::Named(op.into(), vec![term, rhs]);
        }
        Ok(term)
    }

    // Called after an opening parenthesis in expressions and sizes.
    // Look only for a complete type application followed by `as`.
    pub(super) fn qualified_receiver(&self, mut at: usize) -> bool {
        // Leave ordinary borrows in parentheses to the expression
        // parser. A reference here belongs to the receiver type.
        while matches!(self.peek_token(at).map(|t| &t.kind), Some(Kind::Symbol("&" | "&&"))) {
            at += 1;
            if matches!(self.peek_token(at).map(|t| &t.kind), Some(Kind::Lifetime(_))) { at += 1; }
            if matches!(self.peek_token(at).map(|t| &t.kind), Some(Kind::Name(n)) if n == "mut") { at += 1; }
        }
        if !matches!(self.peek_token(at).map(|t| &t.kind), Some(Kind::Name(_))) { return false; }
        let mut next = at + 1;
        if matches!(self.peek_token(next).map(|t| &t.kind), Some(Kind::Symbol("<"))) {
            let Some((end, _)) = const_generics::list(&self.tokens, next) else { return false };
            next = end + 1;
        }
        matches!(self.peek_token(next).map(|t| &t.kind), Some(Kind::Name(n)) if n == "as")
    }

    fn size_atom(&mut self, depth: usize) -> Result<Type, Diagnostic> {
        let at = self.token().span.clone();
        if self.at(&Kind::Symbol("(")) {
            if self.qualified_receiver(self.cursor + 1) {
                let Type::Named(name, head) = self.ty()? else {
                    return Err(self.error("expected a qualified associated constant"));
                };
                let Some(item) = name.strip_prefix("#as:").filter(|_| head.len() == 2) else {
                    return Err(self.error("expected a qualified associated constant"));
                };
                let key = format!("#extent#{item}");
                self.uses.push((key.clone(), at));
                let path = Type::Named(format!("#as:{key}"), head);
                return Ok(const_generics::length_of(path));
            }
            self.take();
            let term = self.size_sum(0, depth + 1)?;
            self.expect(Kind::Symbol(")"))?;
            return Ok(term);
        }
        if let Kind::Integer(n) = self.token().kind {
            self.take();
            return Ok(Type::Named(format!("Witchy#U64#{n}"), vec![]));
        }
        let root = self.name()?;
        if !self.symbol(".") {
            if let Some(Expression::Integer(n)) = self.constants.get(&root) {
                return Ok(Type::Named(format!("Witchy#U64#{n}"), vec![]));
            }
            return Err(self.error("expected a U64 constant or a projected length"));
        }
        let item = self.name()?;
        // In a const-generic declaration the earlier scalar pass spells
        // a read of N as N.VALUE. Check its binding before using the slot.
        if item == "VALUE" && self.generic_bounds.iter().rev().find(|(name, ..)| *name == root)
            .is_some_and(|(_, _, bs)| const_generics::scalar_bound(bs) == Some("U64")) {
            return Ok(const_generics::length_slot(&root));
        }
        let root = if root.starts_with(IMPL_SELF) { "Self".into() } else { root };
        let key = format!("#extent#{item}");
        self.type_use(&root, at.clone());
        self.uses.push((format!("{key}#{root}"), at));
        Ok(const_generics::length_slot(&format!("{root}.{key}")))
    }
}

// Return the length of a clause that compares two size expressions
// with a projected operand. A qualifier can contain trait arguments,
// commas and a closing angle. The direct literal and Bool bounds are
// still intervals on the selected head, including equality written =.
pub(super) fn relation(tokens: &[Token], keep_literals: bool) -> Option<usize> {
    let mut parens = 0usize;
    let mut dot = false;
    let mut op = None;
    let mut i = 0;
    for t in tokens {
        match &t.kind {
            Kind::End | Kind::Newline => break,
            Kind::Symbol("(") => parens += 1,
            Kind::Symbol(")") => parens = parens.checked_sub(1)?,
            Kind::Symbol(".") => dot = true,
            Kind::Symbol("," | ":" | "=") if parens == 0 => break,
            Kind::Symbol("<" | "<=" | ">" | ">=" | "==" | "!=") if parens == 0 => {
                if op.is_some() { return None; }
                op = Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    let j = op?;
    if !dot { return None; }
    if keep_literals && i == j + 2 && tokens[j].kind != Kind::Symbol("!=")
        && (matches!(tokens[j+1].kind, Kind::Integer(_))
            || matches!(&tokens[j+1].kind, Kind::Name(n) if n == "true" || n == "false"))
        && !tokens[..j].iter().any(|t| matches!(t.kind, Kind::Symbol("+" | "-" | "*")))
        && !(tokens.first().is_some_and(|t| t.kind == Kind::Symbol("("))
            && tokens[j - 1].kind == Kind::Symbol(")")) {
        return None;
    }
    Some(i)
}

impl Parser {
    pub(super) fn size_relation(&mut self, generics: &[String], first: &mut usize,
        terms: &mut Vec<(Type, Vec<String>)>) -> Result<(), Diagnostic> {
        let start = self.cursor;
        let left = self.size_sum(0, 0)?;
        let op = match self.token().kind {
            Kind::Symbol("<") => "lt",
            Kind::Symbol("<=") => "le",
            Kind::Symbol(">") => "gt",
            Kind::Symbol(">=") => "ge",
            Kind::Symbol("==") => "eq",
            Kind::Symbol("!=") => "ne",
            _ => return Err(self.error("expected a size comparison")),
        };
        self.take();
        let right = self.size_sum(0, 0)?;
        for t in &self.tokens[start..self.cursor] {
            if let Kind::Name(n) = &t.kind
                && let Some(i) = generics.iter().position(|g| g == n) {
                *first = (*first).min(i);
            }
        }
        terms.push((Type::Named("Witchy#Operands".into(), vec![left, right]),
            vec![format!("Witchy#Compare#{op}")]));
        Ok(())
    }
}
