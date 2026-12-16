//! Bounded frames, one request per private stream. Both participants
//! must be the same compiler. Nothing here is a disk format.
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

type Result<T> = io::Result<T>;

pub(super) const REQUEST: usize = 2 * 1024 * 1024;
pub(super) const RESPONSE: usize = 8 * 1024 * 1024;

pub(super) fn check(condition: bool) -> Result<()> {
    if condition { Ok(()) } else { Err(invalid()) }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid compiler worker message",
    )
}

#[derive(PartialEq)]
pub(super) struct Frame(Vec<u8>);

impl Frame {
    pub fn new(tag: u8) -> Self {
        Self(vec![tag])
    }

    pub fn put(&mut self, n: u32) {
        self.0.extend_from_slice(&n.to_be_bytes());
    }

    pub fn count(&mut self, n: usize) -> Result<()> {
        self.put(n.try_into().map_err(|_| invalid())?);
        Ok(())
    }

    pub fn time(&mut self, ns: u128) -> Result<()> {
        let value = u64::try_from(ns).map_err(|_| invalid())?;
        self.0.extend_from_slice(&value.to_be_bytes());
        Ok(())
    }

    pub fn field(&mut self, bytes: &[u8]) -> Result<()> {
        self.count(bytes.len())?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    pub fn text(&mut self, text: &str) -> Result<()> {
        self.field(text.as_bytes())
    }

    pub fn send(&self, mut stream: &UnixStream, limit: usize) -> Result<()> {
        check(self.0.len() <= limit)?;
        stream.write_all(&(self.0.len() as u32).to_be_bytes())?;
        stream.write_all(&self.0)
    }

    pub fn receive(mut stream: &UnixStream, limit: usize) -> Result<Self> {
        let mut len = [0; 4];
        stream.read_exact(&mut len)?;
        let n = u32::from_be_bytes(len) as usize;
        check(n > 0 && n <= limit)?;
        let mut bytes = vec![0; n];
        stream.read_exact(&mut bytes)?;
        Ok(Self(bytes))
    }

    pub fn open(&self, tag: u8) -> Result<Fields<'_>> {
        check(self.0.first() == Some(&tag))?;
        Ok(Fields(&self.0[1..]))
    }
}

pub(super) struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(n).ok_or_else(invalid)?;
        self.0 = rest;
        Ok(bytes)
    }

    pub fn number(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn count(&mut self, limit: usize) -> Result<usize> {
        let n = self.number()? as usize;
        check(n <= limit)?;
        Ok(n)
    }

    pub fn time(&mut self) -> Result<u128> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()) as u128)
    }

    pub fn field(&mut self) -> Result<&'a [u8]> {
        let len = self.number()? as usize;
        self.take(len)
    }

    pub fn text(&mut self) -> Result<&'a str> {
        std::str::from_utf8(self.field()?).map_err(|_| invalid())
    }

    pub fn end(self) -> Result<()> {
        check(self.0.is_empty())
    }
}
