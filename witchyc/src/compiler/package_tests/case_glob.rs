//! Case-sensitive shell patterns for package-relative test IDs.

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
    let mut start = *index + 1;
    let negated = chars.get(start) == Some(&'!');
    start += usize::from(negated);
    // A closing bracket at the beginning of a class is a member of that class.
    let first_close = start + usize::from(chars.get(start) == Some(&']'));
    let end = first_close + chars[first_close..].iter().position(|&ch| ch == ']')?;
    let mut ranges = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let first = chars[cursor];
        if cursor + 2 < end && chars[cursor + 1] == '-' {
            ranges.push((first, chars[cursor + 2]));
            cursor += 3;
        } else {
            ranges.push((first, first));
            cursor += 1;
        }
    }
    *index = end;
    Some(Token::Class { negated, ranges })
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
        ] {
            assert_eq!(CaseGlob::parse(pattern).matches(id), expected, "{pattern:?} {id:?}");
        }
    }
}
