//! Number syntax for launch-plan values such as reply sizes and lock waits.

pub fn parse_limit(text: &[u8]) -> Option<u64> {
    if text == b"unlimited" {
        return Some(u64::MAX);
    }
    let mut limit = 0u64;
    if text.is_empty() {
        return None;
    }
    for &byte in text {
        if !byte.is_ascii_digit() {
            return None;
        }
        limit = limit.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
        if limit > 1 << 40 {
            return None;
        }
    }
    Some(limit)
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_limit_syntax_and_boundaries() {
        for (text, expected) in [
            ("unlimited", Some(u64::MAX)),
            ("0", Some(0)),
            ("0001", Some(1)),
            ("1099511627776", Some(1 << 40)),
            ("1099511627777", None),
            ("18446744073709551616", None),
            ("", None),
            ("+1", None),
            ("-1", None),
            ("1 ", None),
            (" 1", None),
            ("Unlimited", None),
        ] {
            assert_eq!(super::parse_limit(text.as_bytes()), expected, "{text:?}");
        }
    }
}
