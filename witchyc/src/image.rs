//! Private, same-build standard library image. Only the compiler installation
//! supplies bytes. No paths, expressions or type IDs from an application are
//! decoded here. Pointers, collection capacity and padding are never written.
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

/// Library bodies precede the importing file. The compiler's declarations
/// following that file move by the number of extra application functions.
/// Normalize only that interval. Never renumber sentinels such as IMPL.
#[derive(Clone, Copy, Default)]
pub(crate) struct Shift {
    pub(crate) first: u32,
    pub(crate) extra: u32,
    pub(crate) limit: u32,
}

#[derive(Default)]
pub(crate) struct Writer {
    bytes: Vec<u8>,
    pub(crate) invalid: bool,
    ignore_locations: bool,
    symbols: Option<BTreeMap<&'static str, usize>>,
    pub(crate) shift: Shift,
}

impl std::ops::Deref for Writer {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        &self.bytes
    }
}
impl std::ops::DerefMut for Writer {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        &mut self.bytes
    }
}

#[derive(Default)]
pub(crate) struct Section {
    pub(crate) symbols: Vec<&'static str>,
    pub(crate) data: Vec<u8>,
}

impl Writer {
    /// Only for comparing computations. A real library image always retains
    /// all locations, including the ones needed solely for diagnostics.
    pub(crate) fn comparison() -> Self {
        Self { ignore_locations: true, ..Self::default() }
    }

    pub(crate) fn location<T: Image + Default>(&mut self, field: &T) {
        if self.ignore_locations {
            T::default().encode(self);
        } else {
            field.encode(self);
        }
    }

    pub(crate) fn section() -> Self {
        Self {
            symbols: Some(Default::default()),
            ..Default::default()
        }
    }
    pub(crate) fn bytes(self) -> Vec<u8> {
        self.bytes
    }
    pub(crate) fn finish(self) -> Section {
        let mut symbols = vec![""; self.symbols.as_ref().map_or(0, BTreeMap::len)];
        for (name, i) in self.symbols.unwrap_or_default() {
            symbols[i] = name;
        }
        Section {
            symbols,
            data: self.bytes,
        }
    }
}

impl Section {
    pub(crate) fn reader(&self) -> Reader<'_> {
        Reader::section(&self.data, &self.symbols)
    }
}

pub(crate) struct Reader<'a> {
    pub(crate) data: &'a [u8],
    symbols: &'a [&'static str],
    pub(crate) shift: Shift,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            symbols: &[],
            shift: Shift::default(),
        }
    }
    pub(crate) fn section(data: &'a [u8], symbols: &'a [&'static str]) -> Self {
        Self {
            data,
            symbols,
            shift: Shift::default(),
        }
    }
    // Collections use the same prefix as Vec. Check it against the
    // unread bytes before reserving or reading entries.
    fn count(&mut self) -> Option<usize> {
        let count = usize::decode(self)?;
        (count <= self.data.len()).then_some(count)
    }
    pub(crate) fn text(&mut self) -> Option<&'a str> {
        let size = usize::decode(self)?;
        let (data, rest) = self.data.split_at_checked(size)?;
        self.data = rest;
        std::str::from_utf8(data).ok()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

pub(crate) trait Image: Sized {
    fn encode(&self, out: &mut Writer);
    fn decode(input: &mut Reader<'_>) -> Option<Self>;
}

impl Image for u8 {
    fn encode(&self, out: &mut Writer) {
        out.push(*self);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let (value, rest) = input.data.split_first()?;
        input.data = rest;
        Some(*value)
    }
}

impl Image for bool {
    fn encode(&self, out: &mut Writer) {
        out.push(u8::from(*self));
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        match u8::decode(input)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

macro_rules! integer {
    ($($t:ty),+) => {$(
        impl Image for $t {
            fn encode(&self, out: &mut Writer) {
                let mut n = *self;
                while n >= 128 {
                    out.push(n as u8 | 128);
                    n >>= 7;
                }
                out.push(n as u8);
            }
            fn decode(input: &mut Reader<'_>) -> Option<Self> {
                let mut n = 0;
                for shift in (0..Self::BITS).step_by(7) {
                    let b = u8::decode(input)?;
                    let part = (b & 127) as Self;
                    if part > Self::MAX >> shift { return None }
                    n |= part << shift;
                    if b < 128 { return Some(n) }
                }
                None
            }
        }
    )+};
}
integer!(usize, u16, u32, u64, u128);

impl Image for i128 {
    fn encode(&self, out: &mut Writer) { (*self as u128).encode(out); }
    fn decode(input: &mut Reader<'_>) -> Option<Self> { Some(u128::decode(input)? as i128) }
}

impl Image for &'static str {
    fn encode(&self, out: &mut Writer) {
        if let Some(symbols) = &mut out.symbols {
            let next = symbols.len();
            let id = *symbols.entry(*self).or_insert(next);
            id.encode(out);
        } else {
            self.len().encode(out);
            out.extend_from_slice(self.as_bytes());
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let index = usize::decode(input)?;
        input.symbols.get(index).copied()
    }
}

impl Image for String {
    fn encode(&self, out: &mut Writer) {
        self.len().encode(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(input.text()?.into())
    }
}

impl Image for Arc<str> {
    fn encode(&self, out: &mut Writer) {
        self.len().encode(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(input.text()?.into())
    }
}

impl<T: Image> Image for Option<T> {
    fn encode(&self, out: &mut Writer) {
        self.is_some().encode(out);
        if let Some(t) = self {
            t.encode(out);
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        if bool::decode(input)? {
            Some(Some(T::decode(input)?))
        } else {
            Some(None)
        }
    }
}

impl<T: Image> Image for Box<T> {
    fn encode(&self, out: &mut Writer) {
        (**self).encode(out);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(Box::new(T::decode(input)?))
    }
}

impl<T: Image + Copy> Image for Cell<T> {
    fn encode(&self, out: &mut Writer) {
        self.get().encode(out);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(Cell::new(T::decode(input)?))
    }
}

impl<T: Image> Image for Range<T> {
    fn encode(&self, out: &mut Writer) {
        self.start.encode(out);
        self.end.encode(out);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(T::decode(input)?..T::decode(input)?)
    }
}

impl<T: Image> Image for Vec<T> {
    fn encode(&self, out: &mut Writer) {
        self.len().encode(out);
        for v in self {
            v.encode(out);
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let count = input.count()?;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            values.push(T::decode(input)?);
        }
        Some(values)
    }
}

impl<K: Image + Ord, V: Image> Image for BTreeMap<K, V> {
    fn encode(&self, out: &mut Writer) {
        self.len().encode(out);
        for (k, v) in self {
            k.encode(out);
            v.encode(out);
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let mut entries = Self::new();
        for _ in 0..input.count()? {
            entries.insert(K::decode(input)?, V::decode(input)?);
        }
        Some(entries)
    }
}

impl<T: Image + Ord> Image for BTreeSet<T> {
    fn encode(&self, out: &mut Writer) {
        self.len().encode(out);
        for v in self {
            v.encode(out);
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let mut entries = Self::new();
        for _ in 0..input.count()? {
            entries.insert(T::decode(input)?);
        }
        Some(entries)
    }
}

macro_rules! tuple {
    ($($t:ident.$idx:tt),+) => {
        impl<$($t: Image),+> Image for ($($t,)+) {
            fn encode(&self, out: &mut Writer) { $(self.$idx.encode(out);)+ }
            fn decode(input: &mut Reader<'_>) -> Option<Self> { Some(($($t::decode(input)?,)+)) }
        }
    };
}
tuple!(A.0, B.1);
tuple!(A.0, B.1, C.2);
tuple!(A.0, B.1, C.2, D.3);
tuple!(A.0, B.1, C.2, D.3, E.4);

impl<T: Image> Image for Arc<T> {
    fn encode(&self, out: &mut Writer) {
        (**self).encode(out);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(Arc::new(T::decode(input)?))
    }
}

impl<T: Image, const N: usize> Image for [T; N] {
    fn encode(&self, out: &mut Writer) {
        for item in self {
            item.encode(out);
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let mut items = Vec::with_capacity(N);
        for _ in 0..N {
            items.push(T::decode(input)?);
        }
        items.try_into().ok()
    }
}

impl Image for i64 {
    fn encode(&self, out: &mut Writer) {
        (*self as u64).encode(out);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(u64::decode(input)? as Self)
    }
}

// Hash tables have process-local seeds. Keep both the image and any keys
// made from the table independent of its iteration order.
impl<K: Image + Eq + std::hash::Hash, V: Image> Image for std::collections::HashMap<K, V> {
    fn encode(&self, out: &mut Writer) {
        // Sort by the key's self-contained encoding. Write through the
        // original writer so symbol IDs are assigned in this same order.
        let mut rows: Vec<_> = self
            .iter()
            .map(|(key, value)| {
                let mut bytes = Writer {
                    shift: out.shift,
                    ..Default::default()
                };
                key.encode(&mut bytes);
                (bytes.bytes, key, value)
            })
            .collect();
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        rows.len().encode(out);
        for (_, key, value) in rows {
            key.encode(out);
            value.encode(out);
        }
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let count = input.count()?;
        // Do not eagerly allocate a large table for a truncated payload.
        let mut entries = Self::with_capacity(count.min(4096));
        for _ in 0..count {
            entries.insert(K::decode(input)?, V::decode(input)?);
        }
        Some(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn collections_read_the_existing_wire_format_and_reject_truncation() {
        fn check<C: Image + PartialEq + std::fmt::Debug>(table: C) {
            let mut out = Writer::default();
            table.encode(&mut out);
            for end in 0..out.len() {
                assert!(C::decode(&mut Reader::new(&out[..end])).is_none());
            }
            let mut input = Reader::new(&out);
            assert_eq!(C::decode(&mut input), Some(table));
            assert!(input.is_empty());
            let mut oversized = Writer::default();
            usize::MAX.encode(&mut oversized);
            assert!(C::decode(&mut Reader::new(&oversized)).is_none());
        }
        let pairs = [(1u32, 10u64), (2, 20), (3, 30)];
        let mut old = Writer::default();
        pairs.to_vec().encode(&mut old);
        let map = BTreeMap::from(pairs);
        assert_eq!(BTreeMap::decode(&mut Reader::new(&old)), Some(map.clone()));
        check(map);
        check(HashMap::from(pairs));
        check(BTreeSet::from([1u32, 3, 5]));
        check(BTreeMap::<u32, u64>::new());
        check(Vec::<u32>::new());
    }

    #[test]
    fn map_order_and_symbols_are_stable() {
        let records = [(7u32, "seven"), (8, "eight"), (15, "seven")];
        let table = HashMap::from(records);
        let mut first = Writer::section();
        table.encode(&mut first);
        let section = first.finish();
        let mut reverse = Writer::section();
        records
            .into_iter()
            .rev()
            .collect::<HashMap<_, _>>()
            .encode(&mut reverse);
        let reverse = reverse.finish();
        assert_eq!(section.data, reverse.data);
        assert_eq!(section.symbols, reverse.symbols);
        let mut reader = section.reader();
        assert_eq!(HashMap::decode(&mut reader), Some(table));
        assert!(reader.is_empty());
    }
}

impl<T: Image> Image for std::rc::Rc<T> {
    fn encode(&self, out: &mut Writer) {
        (**self).encode(out);
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        Some(Self::new(T::decode(input)?))
    }
}

/// A value of the image decoded when first read: most signatures loaded are not asked for theirs.
/// `T` holds no interned name, location or function id, which are read against the whole image.
#[derive(Clone)]
pub(crate) struct Deferred<T>(std::rc::Rc<(std::cell::OnceCell<T>, Vec<u8>)>);

impl<T: Image> Deferred<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(std::rc::Rc::new((value.into(), Vec::new())))
    }
}
impl<T: Image> std::ops::Deref for Deferred<T> {
    type Target = T;
    fn deref(&self) -> &T {
        let (value, bytes) = &*self.0;
        value.get_or_init(|| T::decode(&mut Reader::new(bytes)).expect("the installation's image was checked when it was opened"))
    }
}
impl<T: Image + PartialEq> PartialEq for Deferred<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}
impl<T: Image + std::fmt::Debug> std::fmt::Debug for Deferred<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}
impl<T: Image> Image for Deferred<T> {
    fn encode(&self, out: &mut Writer) {
        let mut own = Writer::default();
        (**self).encode(&mut own);
        own.len().encode(out);
        out.extend_from_slice(&own);
        out.invalid |= own.invalid;
    }
    fn decode(input: &mut Reader<'_>) -> Option<Self> {
        let size = usize::decode(input)?;
        let (data, rest) = input.data.split_at_checked(size)?;
        input.data = rest;
        Some(Self(std::rc::Rc::new((std::cell::OnceCell::new(), data.to_vec()))))
    }
}

#[cfg(test)]
mod deferred_tests {
    use super::*;

    #[test]
    fn a_deferred_value_reads_back_and_leaves_what_follows() {
        let value = Deferred::new(vec![Some("'a".to_owned()), None]);
        let mut out = Writer::default();
        (value.clone(), 7u32).encode(&mut out);
        let bytes = out.bytes();
        let mut input = Reader::new(&bytes);
        let (back, after) = <(Deferred<Vec<Option<String>>>, u32)>::decode(&mut input).expect("decodes");
        assert_eq!(after, 7);
        assert!(input.is_empty());
        assert_eq!(back, value);
        assert!(Deferred::<Vec<String>>::decode(&mut Reader::new(&bytes[..1])).is_none());
    }
}
