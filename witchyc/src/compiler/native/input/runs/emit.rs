//! Build a guarded vector loop followed by the original scalar path.
use super::{AT, BYTES, Plan, SIZE};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        self, Endianness, Function, InstBuilder, InstructionData as Data,
        condcodes::IntCC,
        types::{I8, I8X16, I64, I64X2},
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
        let [full, lane, append, advance, split, prefix] = [(); 6].map(|_| {
            let b = c.func.dfg.make_block();
            c.func.layout.append_block(b);
            b
        });
        let pos = c.func.dfg.append_block_param(lane, I64);
        let wrote = c.func.dfg.append_block_param(lane, I64);
        let length = c.func.dfg.append_block_param(advance, I64);
        let mut hit = None;
        for &k in &p.delimiters {
            let v = c.ins().iconst(I8, i64::from(k));
            let key = c.ins().splat(I8X16, v);
            let eq = c.ins().icmp(IntCC::Equal, bytes, key);
            hit = Some(match hit {
                None => eq,
                Some(other) => c.ins().bor(other, eq),
            });
        }
        let hit = hit.unwrap();
        let special = c.ins().vany_true(hit);
        // Any ordinary prefix of 8 to 15 bytes can be copied with two
        // overlapping words. No store reaches the first exceptional byte.
        c.ins().brif(special, split, &[], full, &[]);
        c.goto_bottom(split);
        let flags = mem.with_endianness(Endianness::Little);
        let words = c.ins().bitcast(I64X2, flags, hit);
        let low = c.ins().extractlane(words, 0);
        c.ins()
            .brif(low, lane, &[offset.into(), kept.into()], prefix, &[]);
        c.goto_bottom(prefix);
        let high = c.ins().extractlane(words, 1);
        let bits = c.ins().ctz(high);
        let extra = c.ins().ushr_imm_s(bits, 3);
        let n = c.ins().iadd_imm_s(extra, 8);
        let end_from = c.ins().iadd(from, extra);
        let end_to = c.ins().iadd(to, extra);
        let first = c.ins().load(I64, mem, from, BYTES);
        let last = c.ins().load(I64, mem, end_from, BYTES);
        c.ins().store(mem, first, to, 0);
        c.ins().store(mem, last, end_to, 0);
        let start = c.ins().iadd(offset, n);
        let saved = c.ins().iadd(kept, n);
        // An ignored delimiter ends this prefix. Resume with the next
        // byte, leaving the suffix to the next vector or scalar step.
        // The prefix consumes 8 to 15 bytes, so skipping one more
        // cannot cross either checked extent.
        if let Some(k) = p.ignore {
            let after = c.ins().iadd_imm_s(start, 1);
            if p.delimiters.len() == 1 {
                c.ins().jump(next, &[after.into(), saved.into()]);
            } else {
                let byte = c.ins().uload8(I64, mem, end_from, BYTES + 8);
                let ignore = c.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(k));
                c.ins().brif(
                    ignore,
                    next,
                    &[after.into(), saved.into()],
                    lane,
                    &[start.into(), saved.into()],
                );
            }
        } else {
            c.ins().jump(lane, &[start.into(), saved.into()]);
        }
        let mut c = FuncCursor::new(f).at_bottom(full);
        c.ins().store(mem, bytes, to, 0);
        let all = c.ins().iadd_imm_s(kept, WIDTH);
        c.ins().jump(next, &[step.into(), all.into()]);

        // A mixed group runs once with private cursors. Never pay the
        // descriptor and alias checks again for each successive delimiter.
        let mut c = FuncCursor::new(f).at_bottom(lane);
        let ptr = c.ins().iadd(src, pos);
        let byte = c.ins().uload8(I64, mem, ptr, BYTES);
        let mut stop = None;
        for &k in &p.delimiters {
            if Some(k) == p.ignore {
                continue;
            }
            let eq = c.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(k));
            stop = Some(match stop {
                Some(x) => c.ins().bor(x, eq),
                None => eq,
            });
        }
        if let Some(stop) = stop {
            let check = c.func.dfg.make_block();
            let resume = c.func.dfg.make_block();
            c.func.layout.append_block(check);
            c.func.layout.append_block(resume);
            c.ins().brif(stop, resume, &[], check, &[]);
            // Leave this exceptional byte unconsumed for the original path.
            c.goto_bottom(resume);
            let consumed = c.ins().iadd(at, pos);
            let written = c.ins().iadd(len, wrote);
            c.ins().store(mem, consumed, p.buffer, AT);
            c.ins().store(mem, written, stack, p.len.1);
            c.ins().jump(scalar, &[consumed.into()]);
            c.goto_bottom(check);
        }
        if let Some(k) = p.ignore {
            let discard = c.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(k));
            c.ins().brif(discard, advance, &[wrote.into()], append, &[]);
        } else {
            c.ins().jump(append, &[]);
        }
        let mut c = FuncCursor::new(f).at_bottom(append);
        let destination = c.ins().iadd(dst, wrote);
        c.ins().istore8(mem, byte, destination, 0);
        let one_more = c.ins().iadd_imm_s(wrote, 1);
        c.ins().jump(advance, &[one_more.into()]);
        let mut c = FuncCursor::new(f).at_bottom(advance);
        let later = c.ins().iadd_imm_s(pos, 1);
        let pending = c.ins().icmp(IntCC::UnsignedLessThan, later, step);
        c.ins().brif(
            pending,
            lane,
            &[later.into(), length.into()],
            next,
            &[step.into(), length.into()],
        );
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
