//! What a command collects before it runs: its arguments, input and environment, each grown as
//! the program adds to it.
use core::{ffi::{CStr, c_void}, ptr, slice};

unsafe extern "C" {
    fn realloc(address: *mut c_void, size: usize) -> *mut c_void;
    fn free(address: *mut c_void);
}

pub(super) struct Buffer {
    data: *mut u8,
    len: usize,
    capacity: usize,
}

impl Buffer {
    pub(super) const EMPTY: Self = Self {
        data: ptr::null_mut(),
        len: 0,
        capacity: 0,
    };

    pub(super) fn append(&mut self, bytes: &[u8]) -> bool {
        let Some(length) = self
            .len
            .checked_add(bytes.len())
            .and_then(|n| n.checked_add(1))
        else {
            return false;
        };
        if length > self.capacity {
            let capacity = length.max(self.capacity.saturating_mul(2)).max(64);
            let data = unsafe { realloc(self.data.cast(), capacity) }.cast::<u8>();
            if data.is_null() {
                return false;
            }
            self.data = data;
            self.capacity = capacity;
        }
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), self.data.add(self.len), bytes.len());
        }
        self.len += bytes.len();
        true
    }

    pub(super) fn bytes(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(self.data, self.len) }
        }
    }

    pub(super) fn clear(&mut self) {
        unsafe {
            free(self.data.cast());
        }
        self.data = ptr::null_mut();
        self.len = 0;
        self.capacity = 0;
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.clear();
    }
}

/// The C strings of a program's arguments or environment, and the list of them it starts with.
pub(super) struct Words {
    text: Buffer,
    count: usize,
}

impl Words {
    pub(super) const EMPTY: Self = Self {
        text: Buffer::EMPTY,
        count: 0,
    };

    /// Add one string. The caller has checked that it holds no NUL.
    pub(super) fn push(&mut self, parts: &[&[u8]]) -> bool {
        self.count += 1;
        parts.iter().all(|part| self.text.append(part)) && self.text.append(&[0])
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.count = 0;
    }

    /// Whether one of these strings is `name` and a value.
    pub(super) fn sets(&self, name: &[u8]) -> bool {
        self.text
            .bytes()
            .split(|&byte| byte == 0)
            .any(|entry| entry.strip_prefix(name).is_some_and(|rest| rest.starts_with(b"=")))
    }

    /// The addresses of `first`, when given, then of every string here, then a null. They last
    /// as long as `first` and these words do unchanged.
    pub(super) fn pointers(&self, first: Option<&CStr>) -> Option<Buffer> {
        let mut list = Buffer::EMPTY;
        let mut add = |address: usize| list.append(&address.to_ne_bytes());
        if let Some(first) = first {
            add(first.as_ptr().addr()).then_some(())?;
        }
        let text = self.text.bytes();
        let mut at = 0;
        for _ in 0..self.count {
            let end = text.get(at..)?.iter().position(|&byte| byte == 0)?;
            add(text[at..].as_ptr().addr()).then_some(())?;
            at += end + 1;
        }
        add(0).then_some(())?;
        Some(list)
    }
}

#[cfg(test)]
#[test]
fn a_buffer_grows_and_words_list_their_strings() {
    let mut buffer = Buffer::EMPTY;
    let data = vec![0x41; 3 << 20];
    assert!(buffer.append(&data) && buffer.append(b"x"));
    assert_eq!(buffer.bytes().len(), (3 << 20) + 1);
    buffer.clear();
    assert!(buffer.bytes().is_empty());
    let mut words = Words::EMPTY;
    assert!(words.push(&[b"LANG", b"=", b"C"]) && words.push(&[b""]));
    let list = words.pointers(Some(c"first")).unwrap();
    let addresses: Vec<usize> = list
        .bytes()
        .chunks(size_of::<usize>())
        .map(|part| usize::from_ne_bytes(part.try_into().unwrap()))
        .collect();
    let read = |address: usize| unsafe { CStr::from_ptr(address as *const _) }.to_bytes();
    assert_eq!(addresses.len(), 4);
    assert_eq!(read(addresses[0]), b"first");
    assert_eq!(read(addresses[1]), b"LANG=C");
    assert_eq!(read(addresses[2]), b"");
    assert_eq!(addresses[3], 0);
}
