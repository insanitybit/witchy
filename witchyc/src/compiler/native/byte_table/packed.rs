//! Represent a total byte function as the identity or a constant with
//! exceptions in at most four 16-byte pages. AArch64 TBL returns zero
//! for indices outside a page. Baseline x86 lacks a native byte swizzle.
use super::Table;
use cranelift_codegen::ir::{
    InstBuilder, Value,
    types::{I8, I8X16},
};
use cranelift_frontend::FunctionBuilder;

pub(super) struct Pages {
    default: Option<u8>,
    changes: u16,
}

impl Pages {
    fn select(table: &[u8; 256]) -> Option<Self> {
        let changed = |default: Option<u8>| {
            let mut mask = 0_u16;
            for (i, &byte) in table.iter().enumerate() {
                if byte != default.unwrap_or(i as u8) {
                    mask |= 1 << (i / 16);
                }
            }
            Self {
                default,
                changes: mask,
            }
        };
        let identity = changed(None);
        if identity.changes.count_ones() <= 4 {
            return Some(identity);
        }
        // If a constant works, it occupies at least five of any nine
        // distinct pages. Verify the candidate against all 256 entries.
        let mut sample: [u8; 9] = std::array::from_fn(|i| table[16 * i]);
        sample.sort_unstable();
        let constant = changed(Some(sample[4]));
        (constant.changes.count_ones() <= 4).then_some(constant)
    }
}

impl Table {
    pub(in crate::compiler::native) fn vectorizable(&self) -> bool {
        cfg!(target_arch = "aarch64")
            && self
                .packed
                .get_or_init(|| Pages::select(&self.bytes))
                .is_some()
    }

    pub(in crate::compiler::native) fn translate(
        &self,
        fb: &mut FunctionBuilder<'_>,
        input: Value,
    ) -> Value {
        let pages = self
            .packed
            .get()
            .and_then(Option::as_ref)
            .expect("selected byte table");
        let mut result = if let Some(byte) = pages.default {
            let scalar = fb.ins().iconst(I8, i64::from(byte));
            fb.ins().splat(I8X16, scalar)
        } else {
            input
        };
        let mut remaining = pages.changes;
        while remaining != 0 {
            let start = 16 * remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            let changes = (start..start + 16)
                .map(|i| self.bytes[i] ^ pages.default.unwrap_or(i as u8))
                .collect();
            let id = fb.func.dfg.constants.insert(changes);
            let table = fb.ins().vconst(I8X16, id);
            let offset = fb.ins().iconst(I8, start as i64);
            let base = fb.ins().splat(I8X16, offset);
            // Subtraction wraps within the lane. Exactly the 16 inputs
            // of this page produce an index in [0, 16). Only that page
            // can contribute a nonzero delta for any given input.
            let index = fb.ins().isub(input, base);
            let delta = fb.ins().swizzle(table, index);
            result = fb.ins().bxor(result, delta);
        }
        result
    }
}
