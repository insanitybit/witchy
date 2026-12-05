//! Occupancy checks used before lending a native payload address.

/// Recount every cell and verify the recorded lower bound on the occupied prefix.
pub(super) fn audit(bitmap: &[u8], capacity: usize, occupied: u32, prefix: usize) -> bool {
    if prefix > capacity { return false; }
    let (whole, tail) = bitmap.split_at(capacity / 8);
    let (words, spare) = whole.as_chunks::<8>();
    let stored = words.iter().map(|bytes| u64::from_ne_bytes(*bytes).count_ones()).sum::<u32>()
        + spare.iter().map(|byte| byte.count_ones()).sum::<u32>()
        + (tail.first().copied().unwrap_or(0) & ((1 << (capacity % 8)) - 1)).count_ones();
    let (whole_prefix, partial) = bitmap.split_at(prefix / 8);
    let mask = (1 << (prefix % 8)) - 1;
    stored == occupied
        && whole_prefix.iter().all(|byte| *byte == u8::MAX)
        && partial.first().copied().unwrap_or(0) & mask == mask
}

#[cfg(test)]
#[test]
fn auditing_checks_counts_and_prefixes_without_counting_padding() {
    let mut bitmap = [u8::MAX; 10];
    bitmap[1] = 0b0000_0111;
    assert!(audit(&bitmap, 75, 70, 11));
    assert!(!audit(&bitmap, 75, 71, 11));
    assert!(!audit(&bitmap, 75, 70, 12));
    assert!(!audit(&bitmap, 75, 70, 76));
    assert!(audit(&[], 0, 0, 0));
}

pub fn permits(bitmap: &[u8], prefix: usize, from: usize, end: usize, mode: u8) -> bool {
    if from > end || mode > 2 {
        return false;
    }
    if from == end {
        return true;
    }

    let needs_occupied = mode != 0;
    let first = if needs_occupied {
        from.max(prefix)
    } else {
        from
    };
    (first..end).all(|index| {
        bitmap
            .get(index / 8)
            .is_some_and(|byte| (byte & (1 << (index % 8)) != 0) == needs_occupied)
    })
}

#[cfg(test)]
#[test]
fn sparse_ranges_match_cell_by_cell_policy() {
    for bitmap in 0u8..=255 {
        let prefix = bitmap.trailing_ones() as usize;
        for from in 0..=8 {
            for end in from..=8 {
                for mode in 0..=2 {
                    let expected =
                        (from..end).all(|index| (bitmap & (1 << index) != 0) == (mode != 0));
                    assert_eq!(permits(&[bitmap], prefix, from, end, mode), expected);
                }
            }
        }
    }
}

/// Apply a transition whose occupancy preconditions were checked by the caller.
/// Returns the new prefix and occupied count.
pub fn mark(
    bitmap: &mut [u8],
    prefix: u32,
    occupied: u32,
    from: u32,
    end: u32,
    mode: u8,
) -> Option<(u32, u32)> {
    let count = end.checked_sub(from)?;
    if mode > 2 {
        return None;
    }
    if count == 0 || mode == 2 {
        return Some((prefix, occupied));
    }
    if ((end - 1) / 8) as usize >= bitmap.len() {
        return None;
    }
    let next = if mode == 0 {
        (
            if from == prefix { end } else { prefix },
            occupied.checked_add(count)?,
        )
    } else {
        (prefix.min(from), occupied.checked_sub(count)?)
    };
    for index in from..end {
        let byte = bitmap.get_mut((index / 8) as usize)?;
        let mask = 1 << (index % 8);
        if mode == 0 {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
    Some(next)
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(12)]
fn sparse_transitions_preserve_occupancy() {
    let initial: u8 = kani::any();
    let mut bitmap = [initial];
    let mut model = initial;
    let mut prefix = initial.trailing_ones();
    let mut occupied = initial.count_ones();

    for _ in 0..3 {
        let from: u8 = kani::any();
        let end: u8 = kani::any();
        let mode: u8 = kani::any();
        kani::assume(from <= end && end <= 8 && mode <= 2);
        let mask = ((1u16 << end) - (1u16 << from)) as u8;
        let expected = if mode == 0 {
            model & mask == 0
        } else {
            model & mask == mask
        };
        let allowed = permits(
            &bitmap,
            prefix as usize,
            from as usize,
            end as usize,
            mode,
        );
        assert_eq!(allowed, expected);
        if allowed {
            let next = mark(
                &mut bitmap,
                prefix,
                occupied,
                from.into(),
                end.into(),
                mode,
            );
            assert!(next.is_some());
            (prefix, occupied) = next.unwrap();
            if mode == 0 {
                model |= mask;
            } else if mode == 1 {
                model &= !mask;
            }
        }
        assert_eq!(bitmap[0], model);
        assert_eq!(occupied, model.count_ones());
        assert!(prefix <= model.trailing_ones());
    }
}

#[cfg(test)]
#[test]
fn sparse_transitions_match_bitmap_model() {
    for initial in 0u8..=255 {
        let prefix = initial.trailing_ones();
        let occupied = initial.count_ones();
        for from in 0..=8 {
            for end in from..=8 {
                for mode in 0..=1 {
                    if !permits(
                        &[initial],
                        prefix as usize,
                        from as usize,
                        end as usize,
                        mode,
                    ) {
                        continue;
                    }
                    let mut bitmap = [initial];
                    let (next_prefix, next_count) =
                        mark(&mut bitmap, prefix, occupied, from, end, mode).unwrap();
                    let mask = ((1u16 << end) - (1u16 << from)) as u8;
                    let expected = if mode == 0 {
                        initial | mask
                    } else {
                        initial & !mask
                    };
                    assert_eq!(bitmap[0], expected);
                    assert_eq!(next_count, expected.count_ones());
                    assert!(next_prefix <= expected.trailing_ones());
                }
            }
        }
    }
}
