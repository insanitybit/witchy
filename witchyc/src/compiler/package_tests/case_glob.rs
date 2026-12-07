//! Case-sensitive shell patterns for package-relative test IDs.

use std::collections::VecDeque;

enum Token {
    Star,
    Any,
    Literal(char),
    Class { negated: bool, ranges: Vec<(char, char)> },
}

pub(super) struct CaseGlob(Vec<Token>);

impl CaseGlob {
    pub(super) fn parse(pattern: &str) -> Self {
        let chars: Vec<_> = pattern.chars().collect();
        let mut tokens = Vec::new();
        let mut index = 0;
        while index < chars.len() {
            let token = match chars[index] {
                '*' => Token::Star,
                '?' => Token::Any,
                '[' => match parse_class(&chars, &mut index) {
                    Some(class) => class,
                    None => Token::Literal('['),
                },
                literal => Token::Literal(literal),
            };
            if !matches!((&token, tokens.last()), (Token::Star, Some(Token::Star))) {
                tokens.push(token);
            }
            index += 1;
        }
        Self(tokens)
    }

    pub(super) fn matches(&self, id: &str) -> bool {
        let chars: Vec<_> = id.chars().collect();
        // Each entry says whether the tokens so far match a prefix of this length.
        let mut matched = vec![false; chars.len() + 1];
        matched[0] = true;
        for token in &self.0 {
            if matches!(token, Token::Star) {
                for index in 1..matched.len() {
                    matched[index] |= matched[index - 1];
                }
            } else {
                for (index, &ch) in chars.iter().enumerate().rev() {
                    matched[index + 1] = matched[index] && token.matches(ch);
                }
                matched[0] = false;
            }
        }
        matched[chars.len()]
    }
}

impl Token {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::Any => true,
            Self::Literal(literal) => ch == *literal,
            Self::Class { negated, ranges } => {
                ranges.iter().any(|&(first, last)| (first..=last).contains(&ch)) != *negated
            }
            Self::Star => unreachable!("stars match prefixes, not individual characters"),
        }
    }
}

fn parse_class(chars: &[char], index: &mut usize) -> Option<Token> {
    let start = *index + 1;
    let initial_bang = chars.get(start) == Some(&'!');
    // A closing bracket at the beginning of a class is a member of that class.
    let content = start + usize::from(initial_bang);
    let first_close = content + usize::from(chars.get(content) == Some(&']'));
    let end = first_close + chars[first_close..].iter().position(|&ch| ch == ']')?;
    let atoms = class_atoms(&chars[start..end], initial_bang);
    // Descending ranges are discarded before interpreting a leading exclamation mark.
    // Removing a range can expose an exclamation mark that was originally inside the class.
    let negated = atoms.first() == Some(&Some('!'));
    let mut rest = &atoms[usize::from(negated)..];
    let mut ranges = Vec::new();
    while !rest.is_empty() {
        let first = rest[0].unwrap_or('-');
        if let [_, None, last, ..] = rest {
            ranges.push((first, last.unwrap_or('-')));
            rest = &rest[3..];
        } else {
            ranges.push((first, first));
            rest = &rest[1..];
        }
    }
    *index = end;
    Some(Token::Class { negated, ranges })
}

// A range delimiter sits between two fragments. A hyphen within a fragment is literal.
fn class_atoms(content: &[char], initial_bang: bool) -> Vec<Option<char>> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut scan = 1 + usize::from(initial_bang);
    while let Some(tail) = content.get(scan..) {
        let Some(offset) = tail.iter().position(|&ch| ch == '-') else { break; };
        let delimiter = scan + offset;
        if delimiter + 1 == content.len() { break; }
        chunks.push(&content[start..delimiter]);
        start = delimiter + 1;
        scan = delimiter + 3;
    }
    chunks.push(&content[start..]);

    let mut cleaned: Vec<VecDeque<char>> = Vec::new();
    for chunk in chunks.into_iter().rev() {
        if let Some(right) = cleaned.last_mut()
            && chunk.last().zip(right.front()).is_some_and(|(first, last)| first > last)
        {
            right.pop_front();
            for &ch in chunk[..chunk.len() - 1].iter().rev() { right.push_front(ch); }
        } else {
            cleaned.push(chunk.iter().copied().collect());
        }
    }

    let mut atoms = Vec::new();
    for (index, chunk) in cleaned.into_iter().rev().enumerate() {
        if index != 0 { atoms.push(None); }
        atoms.extend(chunk.into_iter().map(Some));
    }
    atoms
}

#[cfg(test)]
mod tests {
    use super::CaseGlob;

    #[test]
    fn matches_case_sensitive_patterns_without_shell_path_rules() {
        for (pattern, id, expected) in [
            ("*::[a-c]?", "suites/test.wy::bé", true),
            ("*::[a-c]?", "suites/test.wy::Be", false),
            ("*[!0-9]", "test.wy::case3", false),
            ("*[!0-9]", "test.wy::casé", true),
            ("*[!z-a]", "test.wy::case3", true),
            ("[]]", "]", true),
            ("[!]]", "]", false),
            ("[", "[", true),
            ("[!]", "[!]", true),
            ("[?]\\*", "?\\label", true),
            ("[a--!]", "-", true),
            ("[a-!!]", "é", true),
            ("[z-a]", "z", false),
            ("[!z-a]", "z", true),
            ("[a-]", "-", true),
        ] {
            assert_eq!(CaseGlob::parse(pattern).matches(id), expected, "{pattern:?} {id:?}");
        }
    }
}
