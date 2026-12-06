#![no_main]

#[path = "../../../runtime/native/budget.rs"]
mod budget;
#[path = "../../../runtime/native/heap.rs"]
mod heap;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let mut remaining = 31u64;
    for (i, &byte) in data.iter().enumerate() {
        let charge = u64::from(byte);
        let next = budget::debit(remaining, u64::MAX, charge);
        assert_eq!(next, remaining.checked_sub(charge).map(|total| (total, u64::MAX)));
        if let Some((total, _)) = next {
            remaining = total;
        }
        if i % 7 == 0 {
            remaining = charge;
        }
    }
    let expected = if data == b"unlimited" {
        Some(u64::MAX)
    } else if data.iter().all(u8::is_ascii_digit) {
        core::str::from_utf8(data)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            .filter(|value| *value <= 1 << 40)
    } else {
        None
    };
    assert_eq!(budget::parse_limit(data), expected);
    allocator_sequence(data);
});

// Exercise the production allocator and its actual pointers; the independent
// model tracks values and occupancy without inspecting allocator metadata.
fn allocator_sequence(data: &[u8]) {
    use heap::checked::{
        witchy_checked_allocate_array as allocate, witchy_checked_array_range as range,
        witchy_checked_release_array as release,
    };

    const INIT: u8 = 0;
    const TAKE: u8 = 1;
    const READ: u8 = 2;
    heap::witchy_allow_allocator();
    let bases = [allocate(2, 8, 1, 1), allocate(2, 8, 1, 1)];
    assert!(bases.iter().all(|base| !base.is_null()));
    let mut model = [[None::<u8>; 8]; 2];
    for action in data.chunks_exact(3) {
        let side = usize::from(action[0] & 1);
        let index = usize::from(action[1] % 8);
        let base = bases[side];
        unsafe {
            match ((action[0] >> 1) % 4, model[side][index]) {
                (0, None) => {
                    range(base, index, 1, INIT).write(action[2]);
                    model[side][index] = Some(action[2]);
                }
                (1, Some(expected)) => {
                    assert_eq!(range(base, index, 1, READ).read(), expected);
                }
                (2, Some(expected)) => {
                    assert_eq!(range(base, index, 1, TAKE).read(), expected);
                    model[side][index] = None;
                }
                (3, _) => {
                    let target = 1 - side;
                    let count = usize::from(action[2] % 9);
                    if index + count <= 8
                        && model[side][..count].iter().all(Option::is_some)
                        && model[target][index..index + count].iter().all(Option::is_none)
                    {
                        let from = range(base, 0, count, TAKE);
                        let to = range(bases[target], index, count, INIT);
                        heap::witchy_copy_slice(to, from, count);
                        for cell in 0..count {
                            model[target][index + cell] = model[side][cell].take();
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for (base, cells) in bases.into_iter().zip(model) {
        unsafe {
            for (index, cell) in cells.into_iter().enumerate() {
                if let Some(expected) = cell {
                    assert_eq!(range(base, index, 1, TAKE).read(), expected);
                }
            }
            release(base, 8, 1);
        }
    }
}
