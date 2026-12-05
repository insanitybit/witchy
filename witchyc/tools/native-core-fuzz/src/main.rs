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
    heap::witchy_allow_allocator();
    let mut handles = [0u64; 2];
    for handle in &mut handles {
        *handle = heap::witchy_allocate(2, 1, 1, 8);
        assert!(*handle > 2);
    }
    let mut model = [[None::<u8>; 8]; 2];
    for action in data.chunks_exact(3) {
        let side = usize::from(action[0] & 1);
        let index = usize::from(action[1] % 8);
        match (action[0] >> 1) % 4 {
            0 if model[side][index].is_none() => {
                heap::witchy_init_word(handles[side], 1, index, 1, u64::from(action[2]));
                model[side][index] = Some(action[2]);
            }
            1 if model[side][index].is_some() => {
                assert_eq!(
                    heap::witchy_read_word(handles[side], 1, index, 1),
                    u64::from(model[side][index].unwrap())
                );
            }
            2 if model[side][index].is_some() => {
                assert!(heap::witchy_cell(handles[side], 1, index, 1) > 2);
                model[side][index] = None;
            }
            3 => {
                let source = side;
                let target = 1 - side;
                let count = usize::from(action[2] % 9);
                if index + count <= 8
                    && model[source][..count].iter().all(Option::is_some)
                    && model[target][index..index + count]
                        .iter()
                        .all(Option::is_none)
                {
                    heap::witchy_transfer(handles[source], handles[target], 1, index, count, 1);
                    for cell in 0..count {
                        model[target][index + cell] = model[source][cell].take();
                    }
                }
            }
            _ => {}
        }
    }
    for side in 0..2 {
        assert_eq!(heap::witchy_cell(handles[side], 1, 8, 2), 1);
        for index in 0..8 {
            if let Some(value) = model[side][index] {
                assert_eq!(
                    heap::witchy_read_word(handles[side], 1, index, 1),
                    u64::from(value)
                );
                assert!(heap::witchy_cell(handles[side], 1, index, 1) > 2);
            } else {
                assert_eq!(heap::witchy_cell(handles[side], 1, index, 2), 2);
            }
        }
        assert_eq!(heap::witchy_release(handles[side], 1), 0);
    }
}
