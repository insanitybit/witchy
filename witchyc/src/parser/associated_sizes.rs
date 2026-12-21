//! Keep operations in source order until the selecting trait, its inputs
//! and its premises are known. Only closed arithmetic and ordinary const
//! parameters can be normalized before name resolution.
use super::*;

impl Parser {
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

    fn size_atom(&mut self, depth: usize) -> Result<Type, Diagnostic> {
        let at = self.token().span.clone();
        if self.at(&Kind::Symbol("(")) {
            if matches!(self.peek_token(self.cursor + 2).map(|t| &t.kind), Some(Kind::Name(n)) if n == "as") {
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
        self.uses.push((key.clone(), at));
        Ok(const_generics::length_slot(&format!("{root}.{key}")))
    }
}
