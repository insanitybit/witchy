//! Exact key for a parser checkpoint. Keep one flat copy of observed token
//! kinds, values and source positions instead of a second tree of strings.
use super::{Kind, Token};

pub(super) struct Tokens {
    count: usize,
    bytes: Box<[u8]>,
}

impl Tokens {
    pub(super) fn new(tokens: &[Token]) -> Option<Self> {
        let mut bytes = Vec::with_capacity(tokens.len() * 12);
        encode(tokens, |part| {
            bytes.extend_from_slice(part);
            Some(())
        })?;
        Some(Self {
            count: tokens.len(),
            bytes: bytes.into_boxed_slice(),
        })
    }

    pub(super) fn matches(&self, current: &[Token]) -> bool {
        let Some(tokens) = current.get(..self.count) else {
            return false;
        };
        let mut bytes = &*self.bytes;
        encode(tokens, |part| {
            bytes = bytes.strip_prefix(part)?;
            Some(())
        })
        .is_some()
            && bytes.is_empty()
    }
}

fn encode(tokens: &[Token], mut emit: impl FnMut(&[u8]) -> Option<()>) -> Option<()> {
    for token in tokens {
        emit(&u32::try_from(token.span.start).ok()?.to_le_bytes())?;
        emit(&u32::try_from(token.span.end).ok()?.to_le_bytes())?;
        let (tag, text): (u8, &str) = match &token.kind {
            Kind::Name(s) => (0, s),
            Kind::Text(s) => (1, s),
            Kind::Lifetime(s) => (2, s),
            Kind::Reserved(s) => (3, s),
            Kind::Symbol(s) => (4, s),
            Kind::Integer(n) => {
                emit(&[5])?;
                emit(&n.to_le_bytes())?;
                continue;
            }
            Kind::Duration(n) => {
                emit(&[6])?;
                emit(&n.to_le_bytes())?;
                continue;
            }
            Kind::Float(n) => {
                emit(&[7])?;
                emit(&n.to_le_bytes())?;
                continue;
            }
            Kind::Brand => {
                emit(&[8])?;
                continue;
            }
            Kind::Indent => {
                emit(&[9])?;
                continue;
            }
            Kind::Dedent => {
                emit(&[10])?;
                continue;
            }
            Kind::Newline => {
                emit(&[11])?;
                continue;
            }
            Kind::End => {
                emit(&[12])?;
                continue;
            }
        };
        emit(&[tag])?;
        emit(&u32::try_from(text.len()).ok()?.to_le_bytes())?;
        emit(text.as_bytes())?;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_kinds_positions_and_values_including_lookahead() {
        let kinds = [
            Kind::Name("a\0".into()),
            Kind::Text("a\0".into()),
            Kind::Lifetime("a".into()),
            Kind::Reserved("a"),
            Kind::Symbol("a"),
            Kind::Integer(1),
            Kind::Duration(1),
            Kind::Float(1),
            Kind::Brand,
            Kind::Indent,
            Kind::Dedent,
            Kind::Newline,
            Kind::End,
        ];
        let mut input: Vec<_> = kinds
            .iter()
            .cloned()
            .map(|kind| Token { kind, span: 3..7 })
            .collect();
        let key = Tokens::new(&input).unwrap();
        let end = input.pop().unwrap();
        assert!(!key.matches(&input));
        input.push(end.clone());
        input.push(end);
        assert!(key.matches(&input));
        for (i, kind) in kinds.iter().enumerate() {
            input[i].span.start += 1;
            assert!(!key.matches(&input));
            input[i].span.start -= 1;
            for replacement in &kinds {
                input[i].kind = replacement.clone();
                assert_eq!(key.matches(&input), kind == replacement);
            }
            input[i].kind = kind.clone();
        }
        input[0].kind = Kind::Name("a".into());
        assert!(!key.matches(&input));
        input[0].kind = kinds[0].clone();
        input[5].kind = Kind::Integer(u64::MAX);
        assert!(!key.matches(&input));
    }
}
