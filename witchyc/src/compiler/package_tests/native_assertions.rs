//! Validate native reporter results against assertion sites checked in the suite.

use super::super::source_site;

#[derive(Default)]
pub(super) struct AssertionSource {
    known: Vec<u64>,
    source: String,
    members: Vec<String>,
    starts: Vec<usize>,
}

impl AssertionSource {
    pub(super) fn record(&mut self, sites: impl Iterator<Item = (usize, usize)>) {
        self.known.extend(sites.map(|(start, end)| source_site::encode(start, end)));
    }

    pub(super) fn bind(&mut self, source: String, members: Vec<String>, starts: Vec<usize>) {
        self.known.sort_unstable();
        self.known.dedup();
        self.source = source;
        self.members = members;
        self.starts = starts;
    }

    pub(super) fn explain(&self, bytes: &[u8], sensitive: bool) -> Option<String> {
        let failure = Failure::decode(bytes)?;
        self.known.binary_search(&failure.site).ok()?;
        let offset = source_site::start(failure.site)?;
        let member = self.starts.partition_point(|&start| start <= offset).checked_sub(1)?;
        let before = self.source.get(self.starts[member]..offset)?;
        let line = before.bytes().filter(|&byte| byte == b'\n').count() + 1;
        let column = before.rsplit('\n').next()?.chars().count() + 1;
        if sensitive {
            return Some(format!("line {line}, column {column}: {}", failure.reason_name()));
        }
        let path = self.members.get(member)?;
        Some(format!("{path}:{line}:{column}: {}", failure.detail()))
    }
}

struct Failure {
    reason: u64,
    site: u64,
    actual: u64,
    expected: u64,
}

impl Failure {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; 32] = bytes.try_into().ok()?;
        let [reason, site, actual, expected] = std::array::from_fn(|i| {
            let offset = i * 8;
            u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
        });
        (reason != 0 && site != 0).then_some(Self { reason, site, actual, expected })
    }

    fn reason_name(&self) -> &'static str {
        match self.reason {
            1 => "u64_mismatch",
            2 => "bool_mismatch",
            3 => "condition",
            4 => "i64_mismatch",
            5 => "byte_mismatch",
            6 => "length_mismatch",
            7 => "set_up_failed",
            _ => "assertion",
        }
    }

    fn detail(&self) -> String {
        let Self { reason, actual, expected, .. } = *self;
        match reason {
            1 => format!("eq_u64: got {actual}, expected {expected}"),
            2 => format!("eq_bool: got {}, expected {}", actual != 0, expected != 0),
            3 => "ok: the condition was false".into(),
            4 => format!("eq_i64: got {}, expected {}", actual as i64, expected as i64),
            5 => format!("eq_bytes: the byte at index {actual} is not the expected {expected} (0x{:02x})", expected & 0xff),
            6 => format!("eq_bytes: got {actual} bytes, expected {expected}; one is the start of the other"),
            7 => format!("set_up: the step answered Err({actual})"),
            _ => format!("reason {reason}: actual {actual}, expected {expected}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AssertionSource, source_site};

    #[test]
    fn binds_assertion_offsets_and_redacts_sensitive_values() {
        let source = "first\n  compare";
        let mut assertions = AssertionSource::default();
        assertions.record([(8, 15)].into_iter());
        assertions.bind(source.into(), vec!["test.wy".into()], vec![0]);
        let report = |site| [1, site, 190, 28].into_iter().flat_map(u64::to_le_bytes).collect::<Vec<_>>();
        let valid = report(source_site::encode(8, 15));
        assert_eq!(assertions.explain(&valid, false).as_deref(), Some("test.wy:2:3: eq_u64: got 190, expected 28"));
        assert_eq!(assertions.explain(&valid, true).as_deref(), Some("line 2, column 3: u64_mismatch"));
        assert!(assertions.explain(&report(source_site::encode(7, 15)), false).is_none());
        assert!(assertions.explain(&valid[..31], false).is_none());
    }
}
