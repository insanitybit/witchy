//! Build a guarded vector loop followed by the original scalar path.
use super::{AT, BYTES, Plan, SIZE};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        self, Block, Endianness, Function, InstBuilder, InstructionData as Data, MemFlagsData,
        Value,
        condcodes::IntCC,
        types::{I8, I8X16, I16, I64, I64X2},
    },
};
const WIDTH: i64 = 16;

// The destination cannot overlap the descriptor or the private input state.
// With those dependences excluded, the two induction variables can stay
// private until the first interesting byte, refill or capacity boundary.
pub(super) fn emit(f: &mut Function, p: Plan) {
    let [gate, check, room, address, scan, next, finish] = [(); 7].map(|_| {
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        b
    });
    let at = f.dfg.append_block_param(gate, I64);
    let offset = f.dfg.append_block_param(scan, I64);
    let kept = f.dfg.append_block_param(scan, I64);
    let used = f.dfg.append_block_param(next, I64);
    let filled = f.dfg.append_block_param(next, I64);
    let d = &mut f.dfg;
    let Data::Brif { blocks, .. } = &mut d.insts[p.guard] else {
        unreachable!()
    };
    let scalar = blocks[0].block(&d.value_lists);
    blocks[0].set_block(gate, &mut d.value_lists);
    let header_args: Vec<ir::BlockArg> =
        d.block_params(p.header).iter().map(|&v| v.into()).collect();
    let size = i64::from(f.sized_stack_slots[p.base.0].size);
    let mem = ir::MemFlagsData::new();
    let mut c = FuncCursor::new(f).at_bottom(gate);
    let left = c.ins().isub(p.limit, at);
    let mut ok = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, left, WIDTH);
    // A borrowed grant must also be stable when we only skip bytes.
    if let Some(ptr) = p.borrowed_grant {
        let end = c.ins().iadd_imm_s(ptr, 8);
        let past = c.ins().iadd_imm_s(p.buffer, BYTES as i64 + SIZE as i64);
        let below = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, p.buffer);
        let above = c.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, ptr, past);
        let disjoint = c.ins().bor(below, above);
        ok = c.ins().band(ok, disjoint);
    }
    for &(v, expected) in &p.stable {
        let same = c.ins().icmp_imm_s(IntCC::Equal, v, expected);
        ok = c.ins().band(ok, same);
    }
    c.ins().brif(ok, check, &[], scalar, &[at.into()]);

    // Prove that the first ordinary iteration actually consults the
    // descriptor before loading even its length or capacity.
    let mut c = FuncCursor::new(f).at_bottom(check);
    let src = c.ins().iadd(p.buffer, at);
    if p.delimiters.is_empty() {
        c.ins().jump(room, &[]);
    } else {
        let first = c.ins().uload8(I64, mem, src, BYTES);
        let mut regular = None;
        for &k in &p.delimiters {
            let ne = c.ins().icmp_imm_s(IntCC::NotEqual, first, i64::from(k));
            regular = Some(match regular {
                Some(prev) => c.ins().band(prev, ne),
                None => ne,
            });
        }
        if let Some(k) = p.ignore {
            // Consecutive separators need no valid output descriptor.
            let check_group = c.func.dfg.make_block();
            let skip = c.func.dfg.make_block();
            c.func.layout.append_block(check_group);
            c.func.layout.append_block(skip);
            c.ins().brif(regular.unwrap(), room, &[], check_group, &[]);
            c.goto_bottom(check_group);
            let group = c.ins().load(I8X16, mem, src, BYTES);
            let value = c.ins().iconst(I8, i64::from(k));
            let key = c.ins().splat(I8X16, value);
            let equal = c.ins().icmp(IntCC::Equal, group, key);
            let all = c.ins().vall_true(equal);
            c.ins().brif(all, skip, &[], scalar, &[at.into()]);
            c.goto_bottom(skip);
            let consumed = c.ins().iadd_imm_s(at, WIDTH);
            c.ins().store(mem, consumed, p.buffer, AT);
            c.ins().jump(p.header, &header_args);
        } else {
            c.ins()
                .brif(regular.unwrap(), room, &[], scalar, &[at.into()]);
        }
    }
    let mut c = FuncCursor::new(f).at_bottom(room);
    let stack = c.ins().stack_addr(I64, p.base.0, 0);
    let len = c.ins().load(I64, mem, stack, p.len.1);
    let cap = c.ins().load(I64, mem, stack, p.cap.1);
    let valid = c.ins().icmp(IntCC::UnsignedLessThan, len, cap);
    let spare = c.ins().isub(cap, len);
    let fits = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, spare, WIDTH);
    let safe = c.ins().band(valid, fits);
    c.ins().brif(safe, address, &[], scalar, &[at.into()]);
    let mut c = FuncCursor::new(f).at_bottom(address);
    let data = c.ins().load(I64, mem, stack, p.base.1);
    let dst = c.ins().iadd(data, len);
    let span = c.ins().umin(left, spare);
    let end = c.ins().iadd(dst, span);
    let mut disjoint = c.ins().icmp(IntCC::UnsignedGreaterThan, end, dst);
    for (base, n) in [(stack, size), (p.buffer, i64::from(BYTES) + SIZE as i64)] {
        let after = c.ins().iadd_imm_s(base, n);
        let above = c.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, dst, after);
        let below = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, base);
        let outside = c.ins().bor(above, below);
        disjoint = c.ins().band(disjoint, outside);
    }
    if let Some(ptr) = p.borrowed_grant {
        let past = c.ins().iadd_imm_s(ptr, 8);
        for (start, stop) in [(dst, end), (stack, c.ins().iadd_imm_s(stack, size))] {
            let below = c.ins().icmp(IntCC::UnsignedLessThanOrEqual, past, start);
            let above = c.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, ptr, stop);
            let outside = c.ins().bor(above, below);
            disjoint = c.ins().band(disjoint, outside);
        }
    }
    let zero = c.ins().iconst(I64, 0);
    c.ins().brif(
        disjoint,
        scan,
        &[zero.into(), zero.into()],
        scalar,
        &[at.into()],
    );

    let mut c = FuncCursor::new(f).at_bottom(scan);
    let from = c.ins().iadd(src, offset);
    let to = c.ins().iadd(dst, kept);
    let step = c.ins().iadd_imm_s(offset, WIDTH);
    let bytes = c.ins().load(I8X16, mem, from, BYTES);
    if p.delimiters.is_empty() {
        c.ins().store(mem, bytes, to, 0);
        c.ins().jump(next, &[step.into(), step.into()]);
    } else {
        let [full, split] = new_blocks(&mut c);
        let mut stops = None;
        let mut skips = None;
        for &k in &p.delimiters {
            let v = c.ins().iconst(I8, i64::from(k));
            let key = c.ins().splat(I8X16, v);
            let eq = c.ins().icmp(IntCC::Equal, bytes, key);
            if Some(k) == p.ignore {
                skips = Some(eq);
            } else {
                stops = Some(match stops {
                    None => eq,
                    Some(other) => c.ins().bor(other, eq),
                });
            }
        }
        let hit = match (stops, skips) {
            (Some(a), Some(b)) => c.ins().bor(a, b),
            (Some(a), None) | (None, Some(a)) => a,
            _ => unreachable!(),
        };
        let special = c.ins().vany_true(hit);
        c.ins().brif(special, split, &[], full, &[]);
        c.goto_bottom(full);
        c.ins().store(mem, bytes, to, 0);
        let all = c.ins().iadd_imm_s(kept, WIDTH);
        c.ins().jump(next, &[step.into(), all.into()]);
        c.goto_bottom(split);
        let first = c.ins().iadd_imm_s(from, i64::from(BYTES));

        // If a byte with observable behavior appears anywhere in the
        // group, process only the plain prefix. Leave even an earlier
        // ignored delimiter for the original scalar continuation.
        if let Some(stop) = stops {
            let [resume] = new_blocks(&mut c);
            if skips.is_some() {
                let [filter] = new_blocks(&mut c);
                let exceptional = c.ins().vany_true(stop);
                c.ins().brif(exceptional, resume, &[], filter, &[]);
                c.goto_bottom(filter);
            } else {
                c.ins().jump(resume, &[]);
            }
            let mut slow = FuncCursor::new(c.func).at_bottom(resume);
            let bits = slow.ins().vhigh_bits(I16, hit);
            let count = slow.ins().ctz(bits);
            let n = slow.ins().uextend(I64, count);
            copy_prefix(&mut slow, first, mem, to, n);
            let pos = slow.ins().iadd(offset, n);
            let added = slow.ins().iadd(kept, n);
            let consumed = slow.ins().iadd(at, pos);
            let written = slow.ins().iadd(len, added);
            slow.ins().store(mem, consumed, p.buffer, AT);
            slow.ins().store(mem, written, stack, p.len.1);
            slow.ins().jump(scalar, &[consumed.into()]);
        }
        if let Some(ignore) = p.ignore {
            let group = Group {
                first,
                to,
                dst,
                offset,
                kept,
                next,
            };
            group.filter(&mut c, hit, ignore);
        }
    }
    let mut c = FuncCursor::new(f).at_bottom(next);
    let remaining = c.ins().isub(span, used);
    let more = c
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, remaining, WIDTH);
    c.ins()
        .brif(more, scan, &[used.into(), filled.into()], finish, &[]);

    // At either extent boundary re-enter through the full loop test.
    let mut c = FuncCursor::new(f).at_bottom(finish);
    let consumed = c.ins().iadd(at, used);
    let written = c.ins().iadd(len, filled);
    c.ins().store(mem, consumed, p.buffer, AT);
    c.ins().store(mem, written, stack, p.len.1);
    c.ins().jump(p.header, &header_args);
}

fn new_blocks<const N: usize>(c: &mut FuncCursor<'_>) -> [Block; N] {
    [(); N].map(|_| {
        let block = c.func.dfg.make_block();
        c.func.layout.append_block(block);
        block
    })
}

// Both callers have disjoint, checked ranges of at least sixteen
// bytes. A nonempty comparison mask gives n in 0..16. Leave all
// destination bytes past the prefix untouched, even for n == 0.
pub(super) fn copy_prefix(
    c: &mut FuncCursor<'_>,
    ptr: Value,
    source: MemFlagsData,
    target: Value,
    n: Value,
) {
    let [done] = new_blocks(c);
    let mem = MemFlagsData::new();
    // Two overlapping stores of size k cover every prefix in [k, 2*k).
    for ty in [I64, ir::types::I32, I16, ir::types::I8] {
        let [copy, smaller] = new_blocks(c);
        let k = i64::from(ty.bytes());
        let fits = c.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, n, k);
        c.ins().brif(fits, copy, &[], smaller, &[]);
        c.goto_bottom(copy);
        let left = c.ins().load(ty, source, ptr, 0);
        c.ins().store(mem, left, target, 0);
        if k != 1 {
            let off = c.ins().iadd_imm_s(n, -k);
            let at = c.ins().iadd(ptr, off);
            let last = c.ins().iadd(target, off);
            let right = c.ins().load(ty, source, at, 0);
            c.ins().store(mem, right, last, 0);
        }
        c.ins().jump(done, &[]);
        c.goto_bottom(smaller);
    }
    c.ins().jump(done, &[]);
    c.goto_bottom(done);
}

struct Group {
    first: Value,
    to: Value,
    dst: Value,
    offset: Value,
    kept: Value,
    next: Block,
}

impl Group {
    // At least one ignored byte, no stop bytes. Only the real input
    // cursor and the number of bytes stored advance on these paths.
    fn filter(&self, c: &mut FuncCursor<'_>, hit: Value, ignore: u8) {
        let [short, prefix, single, dense] = new_blocks(c);
        let mem = MemFlagsData::new().with_endianness(Endianness::Little);
        let words = c.ins().bitcast(I64X2, mem, hit);
        let low = c.ins().extractlane(words, 0);
        c.ins().brif(low, short, &[], prefix, &[]);

        // A first ignored byte at index 8..15 leaves a prefix covered
        // by two overlapping words. Resume immediately after that byte.
        c.goto_bottom(prefix);
        let high = c.ins().extractlane(words, 1);
        let bits = c.ins().ctz(high);
        let extra = c.ins().ushr_imm_s(bits, 3);
        let n = c.ins().iadd_imm_s(extra, 8);
        let end_from = c.ins().iadd(self.first, extra);
        let end_to = c.ins().iadd(self.to, extra);
        let first = c.ins().load(I64, mem, self.first, 0);
        let last = c.ins().load(I64, mem, end_from, 0);
        c.ins().store(mem, first, self.to, 0);
        c.ins().store(mem, last, end_to, 0);
        let start = c.ins().iadd(self.offset, n);
        let saved = c.ins().iadd(self.kept, n);
        let after = c.ins().iadd_imm_s(start, 1);
        c.ins().jump(self.next, &[after.into(), saved.into()]);

        // One bit at the bottom of each skipped byte. Subtracting
        // one from a single bit selects every byte before the skip.
        c.goto_bottom(short);
        let hits = c.ins().band_imm_s(low, 0x0101_0101_0101_0101);
        let keep = c.ins().iadd_imm_s(hits, -1);
        let extra = c.ins().band(keep, hits);
        c.ins().brif(extra, dense, &[], single, &[]);
        c.goto_bottom(single);
        let data = c.ins().load(I64, mem, self.first, 0);
        let rest = c.ins().ushr_imm_s(data, 8);
        let packed = c.ins().bitselect(keep, data, rest);
        let end = c.ins().ushr_imm_s(packed, 24);
        c.ins().istore32(mem, packed, self.to, 0);
        c.ins().istore32(mem, end, self.to, 3);
        let consumed = c.ins().iadd_imm_s(self.offset, 8);
        let stored = c.ins().iadd_imm_s(self.kept, 7);
        c.ins().jump(self.next, &[consumed.into(), stored.into()]);

        // Multiple ignored bytes in the low half. Walk the whole
        // group four bytes at a time using private cursors.
        c.goto_bottom(dense);
        let [lane] = new_blocks(c);
        let pos = c.func.dfg.append_block_param(lane, I64);
        let mut wrote = c.func.dfg.append_block_param(lane, I64);
        let zero = c.ins().iconst(I64, 0);
        c.ins().jump(lane, &[zero.into(), self.kept.into()]);
        c.goto_bottom(lane);
        let ptr = c.ins().iadd(self.first, pos);
        for k in 0..4 {
            let [copy, resume] = new_blocks(c);
            let n = c.func.dfg.append_block_param(resume, I64);
            let byte = c.ins().uload8(I64, mem, ptr, k);
            let discard = c.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(ignore));
            c.ins().brif(discard, resume, &[wrote.into()], copy, &[]);
            c.goto_bottom(copy);
            let dest = c.ins().iadd(self.dst, wrote);
            c.ins().istore8(mem, byte, dest, 0);
            let next = c.ins().iadd_imm_s(wrote, 1);
            c.ins().jump(resume, &[next.into()]);
            c.goto_bottom(resume);
            wrote = n;
        }
        let later = c.ins().iadd_imm_s(pos, 4);
        let pending = c.ins().icmp_imm_s(IntCC::UnsignedLessThan, later, WIDTH);
        let step = c.ins().iadd_imm_s(self.offset, WIDTH);
        c.ins().brif(
            pending,
            lane,
            &[later.into(), wrote.into()],
            self.next,
            &[step.into(), wrote.into()],
        );
    }
}
