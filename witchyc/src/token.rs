use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Kind {
    Name(String),
    Brand,
    Reserved(&'static str),
    Integer(u64),
    /// `250ms`, `1m30s`: a Duration of that many milliseconds (library/wasm-time.wy).
    Duration(u64),
    /// `1.5`, `2.0e-3`: the 64 bits of the nearest F64.
    Float(u64),
    Text(String),
    /// `'a`, `'_`, `'static`: a lifetime, with its quote.
    Lifetime(String),
    Symbol(&'static str),
    Indent,
    Dedent,
    Newline,
    End,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Token {
    pub kind: Kind,
    pub span: Range<usize>,
}
