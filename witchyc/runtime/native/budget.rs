//! Limit syntax and accounting for the native host.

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

/// What is left of `limit` after `bytes`, or `None` when they do not fit. An unlimited
/// budget stays unlimited.
pub fn debit(limit: u64, bytes: u64) -> Option<u64> {
    if bytes > limit {
        return None;
    }
    Some(if limit == u64::MAX { limit } else { limit - bytes })
}

#[cfg(kani)]
mod verification {
    #[kani::proof]
    fn debit_matches_policy() {
        let limit: u64 = kani::any();
        let bytes: u64 = kani::any();
        let result = super::debit(limit, bytes);
        if limit < bytes {
            assert_eq!(result, None);
        } else if limit == u64::MAX {
            assert_eq!(result, Some(limit));
        } else {
            assert_eq!(result, Some(limit - bytes));
        }
    }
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

    #[test]
    fn debits_match_reference_model_across_a_sequence() {
        for initial in [0, 7, 1000, u64::MAX] {
            let mut actual = initial;
            let mut expected = (initial != u64::MAX).then_some(u128::from(initial));
            for bytes in (0..128).map(|i| (i * 71) % 23).chain([u64::MAX]) {
                let next = match expected {
                    None => Some(None),
                    Some(limit) => limit.checked_sub(u128::from(bytes)).map(Some),
                };
                let result = super::debit(actual, bytes);
                assert_eq!(result, next.map(|left| left.map_or(u64::MAX, |n| n as u64)));
                if let (Some(left), Some(result)) = (next, result) {
                    expected = left;
                    actual = result;
                }
            }
        }
    }
}
