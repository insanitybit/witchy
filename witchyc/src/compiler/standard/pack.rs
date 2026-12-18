//! The same imported file occurs in many roots, often at different type
//! numbers and positions. Share matching runs of bytes. A section can
//! reference at most two earlier sections, so loading one never expands
//! the library. Only the builder keeps a search index.
use crate::image::{Image, Reader, Section, Writer};
use std::ops::Range;

const LEVELS: usize = 2;
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Pack {
    pub data: Vec<u8>,
    bases: Vec<Base>,
    positions: Vec<u32>,
}

struct Base {
    range: Range<usize>,
    level: usize,
    words: Vec<usize>,
    bytes: Vec<u8>,
}

fn word(at: &[u8]) -> usize {
    (u64::from_le_bytes(at[..8].try_into().unwrap()).wrapping_mul(0x9e3779b97f4a7c15) >> 44)
        as usize
}

// Score a small, reproducible sample of the eight-byte windows. Collisions
// can only affect compression, every copy is compared byte for byte.
fn sample(bytes: &[u8]) -> Vec<usize> {
    let mut words = bytes
        .windows(8)
        .map(word)
        .filter(|w| w & 1023 == 0)
        .collect::<Vec<_>>();
    words.sort_unstable();
    words.dedup();
    words
}

fn score(a: &[usize], b: &[usize]) -> usize {
    let mut j = 0;
    let mut shared = 0;
    for key in a {
        while j < b.len() && b[j] < *key {
            j += 1;
        }
        shared += usize::from(b.get(j) == Some(key));
    }
    shared * 1000 / (1 + a.len() + b.len())
}

fn delta(old: &[u8], new: &[u8], positions: &mut Vec<u32>) -> Vec<u8> {
    positions.resize(1 << 20, u32::MAX);
    positions.fill(u32::MAX);
    for (at, w) in old.windows(8).enumerate() {
        positions[word(w)] = at as u32;
    }
    let mut out = Writer::default();
    let (mut at, mut from, mut previous) = (0, 0, 0usize);
    while at + 8 <= new.len() {
        let base = positions[word(&new[at..])] as usize;
        let count = old.get(base..).map_or(0, |s| {
            s.iter().zip(&new[at..]).take_while(|(x, y)| x == y).count()
        });
        if count < 8 {
            at += 1;
            continue;
        }
        (at - from).encode(&mut out);
        out.extend_from_slice(&new[from..at]);
        (count - 8).encode(&mut out);
        let step = base as i64 - previous as i64;
        ((step << 1) ^ (step >> 63)).encode(&mut out);
        previous = base + count;
        at += count;
        from = at;
    }
    (new.len() - from).encode(&mut out);
    out.extend_from_slice(&new[from..]);
    out.bytes()
}

fn apply_delta(base: &[u8], data: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut input = Reader::new(data);
    let mut previous = 0i64;
    let mut out = Vec::with_capacity(size);
    loop {
        let n = usize::decode(&mut input)?;
        if n > size - out.len() {
            return None;
        }
        let (literal, rest) = input.data.split_at_checked(n)?;
        out.extend_from_slice(literal);
        if rest.is_empty() {
            break;
        }
        input.data = rest;
        let count = usize::decode(&mut input)?.checked_add(8)?;
        if count > size - out.len() {
            return None;
        }
        let step = u64::decode(&mut input)?;
        let start =
            usize::try_from(previous.checked_add((step >> 1) as i64 ^ -(step as i64 & 1))?).ok()?;
        out.extend_from_slice(base.get(start..)?.get(..count)?);
        previous = (start + count) as i64;
    }
    (out.len() == size).then_some(out)
}

impl Pack {
    pub(super) fn add(&mut self, section: Section) -> Result<Range<usize>, String> {
        let Section { data, symbols } = section;
        if data.len() > LIMIT {
            return Err("library section exceeds size limit".into());
        }
        let words = sample(&data);
        let parent = self
            .bases
            .iter()
            .filter(|base| base.bytes.len() <= data.len() * 2)
            .map(|base| (base, score(&words, &base.words)))
            .max_by_key(|&(_, s)| s)
            .filter(|&(_, s)| s > 30);
        let mut level = 0;
        let mut from = None;
        let mut runs = Vec::new();
        if let Some((base, _)) = parent {
            runs = delta(&base.bytes, &data, &mut self.positions);
            // Demand a larger saving for every additional level to load.
            if runs.len() * 100 + data.len() * base.level * 50 < data.len() * 82 {
                level = base.level + 1;
                from = Some(base.range.clone());
            }
        }
        let bytes = if from.is_some() { &runs } else { &data };
        let mut record = Writer::default();
        symbols.encode(&mut record);
        data.len().encode(&mut record);
        from.encode(&mut record);
        // Many deltas are only a few KiB. Keep the smallest ones raw and
        // store a compressed section only when it shrinks the installed image.
        // Spend a little more time once at packaging to reduce the bytes
        // read on each proof check when hashing the compiler image.
        let compressed = (bytes.len() >= 4 * 1024)
            .then(|| miniz_oxide::deflate::compress_to_vec(bytes, 4))
            .filter(|encoded| encoded.len() < bytes.len());
        compressed.is_some().encode(&mut record);
        record.extend_from_slice(compressed.as_deref().unwrap_or(bytes));
        let start = self.data.len();
        self.data.extend(record.bytes());
        let range = start..self.data.len();
        if level < LEVELS {
            self.bases.push(Base {
                range: range.clone(),
                level,
                words,
                bytes: data,
            });
        }
        Ok(range)
    }
}

pub(super) fn unpack(data: &'static [u8], range: Range<usize>) -> Option<Section> {
    fn read(data: &'static [u8], depth: usize, range: Range<usize>) -> Option<Section> {
        if depth > LEVELS {
            return None;
        }
        let mut input = Reader::new(data.get(range.clone())?);
        let mut symbols = Vec::new();
        for _ in 0..usize::decode(&mut input)? {
            symbols.push(input.text()?);
        }
        let size = usize::decode(&mut input)?;
        if size > LIMIT {
            return None;
        }
        let from = Option::<Range<usize>>::decode(&mut input)?;
        let bytes = if bool::decode(&mut input)? {
            miniz_oxide::inflate::decompress_to_vec_with_limit(input.data, size).ok()?
        } else {
            input.data.to_vec()
        };
        let data = match from {
            Some(parent) if parent.end <= range.start => {
                apply_delta(&read(data, depth + 1, parent)?.data, &bytes, size)?
            }
            None if bytes.len() == size => bytes,
            _ => return None,
        };
        Some(Section { symbols, data })
    }
    read(data, 0, range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medium_sections_shrink_and_round_trip() {
        let mut pack = Pack::default();
        let data = b"repeated name".repeat(512);
        let range = pack
            .add(Section {
                data: data.clone(),
                symbols: vec!["name"],
            })
            .unwrap();
        assert!(range.len() < data.len() / 2);
        let section = unpack(pack.data.leak(), range).unwrap();
        assert_eq!(section.symbols, ["name"]);
        assert_eq!(section.data, data);
    }

    #[test]
    fn shared_sections_round_trip_and_reject_invalid_references() {
        let mut pack = Pack::default();
        let data = (0..10500u32)
            .flat_map(|i| i.wrapping_mul(456791).to_le_bytes())
            .collect::<Vec<_>>();
        let original = pack
            .add(Section {
                data: data.clone(),
                symbols: vec!["first"],
            })
            .unwrap();
        let mut changed = data.clone();
        changed.rotate_left(500);
        changed[712] = 0;
        changed.extend_from_slice(b"last");
        let next = pack
            .add(Section {
                data: changed.clone(),
                symbols: vec!["second"],
            })
            .unwrap();
        assert!(next.len() < changed.len() / 4);
        let bytes = pack.data.leak();
        let section = unpack(bytes, next.clone()).unwrap();
        assert_eq!(section.symbols, ["second"]);
        assert_eq!(section.data, changed);
        assert_eq!(unpack(bytes, original).unwrap().data, data);
        assert!(unpack(bytes, next.start..next.end - 1).is_none());
        assert!(unpack(bytes, next.start..usize::MAX).is_none());
        assert!(apply_delta(&[], &[0, 0, 0, 0], 8).is_none());
        assert!(apply_delta(&data, &[1, 0], 0).is_none());
    }
}
