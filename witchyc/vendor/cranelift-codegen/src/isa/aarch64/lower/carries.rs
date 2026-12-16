//! Keep an unsigned carry in NZCV across adjacent wide operations.
//! The scalar flag, its extension and the discarded low limb must
//! have no other users, including block arguments and debug values.
use super::*;
use alloc::vec;
use alloc::vec::Vec;
use regalloc2::{Function as _, OperandKind, VReg};

fn uses(code: &VCode<Inst>) -> Vec<u8> {
    let mut counts = vec![0u8; code.num_vregs()];
    let mut record = |v: VReg| {
        let n = &mut counts[v.vreg()];
        *n = n.saturating_add(1);
    };
    for k in 0..code.num_insts() {
        for op in code.inst_operands(InsnIndex::new(k)) {
            if op.kind() == OperandKind::Use {
                record(op.vreg());
            }
        }
    }
    for k in 0..code.num_blocks() {
        let b = BlockIndex::new(k);
        for i in 0..code.block_succs(b).len() {
            for &v in code.branch_blockparams(b, code.block_insns(b).last(), i) {
                record(v);
            }
        }
    }
    for &(v, ..) in code.debug_value_labels() {
        record(v);
    }
    counts
}

fn seed(code: &VCode<Inst>, start: usize, at: usize, input: VReg, add: bool) -> bool {
    for n in (start.max(at.saturating_sub(64))..at).rev() {
        let i = InsnIndex::new(n);
        if let Inst::MovWide { op, imm, size, .. } = code[i]
            && imm.bits == 0
            && matches!(code.inst_operands(i), [dst] if dst.vreg() == input)
        {
            return if add {
                matches!((op, size), (MoveWideOp::MovN, OperandSize::Size64))
            } else {
                matches!(op, MoveWideOp::MovZ)
            };
        }
    }
    false
}

fn redundant(
    code: &VCode<Inst>,
    count: &[u8],
    start: usize,
    at: usize,
    last: usize,
) -> Option<[usize; 3]> {
    let index = InsnIndex::new;
    let add = match code[index(at)] {
        Inst::CSet { cond: Cond::Hs, .. } => true,
        Inst::CSet { cond: Cond::Lo, .. } => false,
        _ => return None,
    };
    let [bit] = code.inst_operands(index(at)) else {
        return None;
    };
    if count[bit.vreg().vreg()] != 1 {
        return None;
    }
    // CSET HS gives C. CSET LO gives !C. The next ADDS with MAX
    // or SUBS from zero reconstitutes exactly that original C bit.
    // Permit only operations known to preserve NZCV between them.
    for n in at + 1..=(at + 9).min(last - 2) {
        match code[index(n)] {
            Inst::ULoad64 { .. } | Inst::Store64 { .. } => continue,
            Inst::BitfieldMove {
                bfm_op: BfmOp::UBfm,
                immr,
                imms,
                ..
            } if immr.imm == 0 && imms.imm == 7 => {}
            _ => return None,
        }
        let [extended, src] = code.inst_operands(index(n)) else {
            return None;
        };
        if src.vreg() != bit.vreg() || count[extended.vreg().vreg()] != 1 {
            return None;
        }
        let op = |i| match code[index(i)] {
            Inst::AluRRR {
                alu_op,
                size: OperandSize::Size64,
                ..
            } => Some(alu_op),
            _ => None,
        };
        if !matches!(
            (add, op(n + 1)?, op(n + 2)?),
            (true, ALUOp::AddS, ALUOp::AdcS) | (false, ALUOp::SubS, ALUOp::SbcS)
        ) {
            return None;
        }
        let [out, constant, flag] = code.inst_operands(index(n + 1)) else {
            return None;
        };
        if count[out.vreg().vreg()] == 0
            && flag.vreg() == extended.vreg()
            && seed(code, start, n, constant.vreg(), add)
        {
            return Some([at, n, n + 1]);
        }
        return None;
    }
    None
}

// Only these ordinary loads, stores and non-flag-setting operations
// preserve NZCV here. In particular, reject a compare before a branch.
fn transparent(i: &Inst) -> bool {
    matches!(
        i,
        Inst::ULoad64 { .. }
            | Inst::Store64 { .. }
            | Inst::MovWide { .. }
            | Inst::AluRRRShift {
                alu_op: ALUOp::Add,
                ..
            }
            | Inst::AluRRImm12 {
                alu_op: ALUOp::Add | ALUOp::Sub,
                ..
            }
            | Inst::AluRRImmLogic {
                alu_op: ALUOp::And,
                ..
            }
    )
}

// Check one incoming edge, including a possible critical-edge block.
// The value passed to the header must be precisely the C bit (or its
// complement for a borrow) saved by a CSET on this path.
fn incoming(code: &VCode<Inst>, from: BlockIndex, mut arg: VReg, add: bool) -> bool {
    let mut range = code.block_insns(from);
    if range.len() == 1 && matches!(code[range.first()], Inst::Jump { .. }) {
        let [parent] = code.block_preds(from) else {
            return false;
        };
        if !code.block_params(from).is_empty() {
            return false;
        }
        range = code.block_insns(*parent);
    }
    for i in range.iter().rev().take(12) {
        match code[i] {
            Inst::Jump { .. }
            | Inst::CondBr {
                kind: CondBrKind::Zero(..) | CondBrKind::NotZero(..),
                ..
            } if i == range.last() => {}
            Inst::BitfieldMove {
                bfm_op: BfmOp::UBfm,
                immr,
                imms,
                ..
            } if immr.imm == 0 && imms.imm == 7 => {
                let [dst, src] = code.inst_operands(i) else {
                    return false;
                };
                if dst.vreg() != arg {
                    return false;
                }
                arg = src.vreg();
            }
            Inst::CSet { cond, .. } => {
                return matches!((add, cond), (true, Cond::Hs) | (false, Cond::Lo))
                    && matches!(code.inst_operands(i), [d] if d.vreg() == arg);
            }
            ref inst if transparent(inst) => {}
            _ => return false,
        }
    }
    false
}

fn header(code: &VCode<Inst>, counts: &[u8], block: BlockIndex) -> Option<usize> {
    if block == code.entry_block() || code.block_preds(block).len() != 2 {
        return None;
    }
    let r = code.block_insns(block);
    let inst = r.iter().take(12).find(|&i| !transparent(&code[i]))?;
    let at = inst.index();
    if inst == r.last() {
        return None;
    }
    let op = |i| match code[i] {
        Inst::AluRRR {
            alu_op,
            size: OperandSize::Size64,
            ..
        } => Some(alu_op),
        _ => None,
    };
    let add = match (op(inst)?, op(InsnIndex::new(at + 1))?) {
        (ALUOp::AddS, ALUOp::AdcS) => true,
        (ALUOp::SubS, ALUOp::SbcS) => false,
        _ => return None,
    };
    let [out, constant, flag] = code.inst_operands(inst) else {
        return None;
    };
    if counts[out.vreg().vreg()] != 0 || !seed(code, r.first().index(), at, constant.vreg(), add) {
        return None;
    }
    let k = code
        .block_params(block)
        .iter()
        .position(|&v| v == flag.vreg())?;
    for &from in code.block_preds(block) {
        if code.block_succs(from) != [block] {
            return None;
        }
        let args = code.branch_blockparams(from, code.block_insns(from).last(), 0);
        if !incoming(code, from, *args.get(k)?, add) {
            return None;
        }
    }
    Some(at)
}

// ADC t, hi, xzr followed by ADDS lo, lo, t can keep the incoming
// carry in NZCV. This requires hi + C to fit, otherwise the next carry
// could change. For a high product hi <= (2^64 - 1)^2 >> 64 = 2^64 - 2.
// Only pair with an unsigned carry consumer, as signed overflow may differ.
fn product(code: &mut VCode<Inst>, counts: &[u8], start: usize, at: usize, last: usize) -> bool {
    let index = InsnIndex::new;
    let Inst::AluRRR {
        alu_op: ALUOp::Adc,
        size: OperandSize::Size64,
        rn: high,
        rm,
        ..
    } = code[index(at)]
    else {
        return false;
    };
    let &[out, input] = code.inst_operands(index(at)) else {
        return false;
    };
    if rm != zero_reg() || counts[out.vreg().vreg()] != 1 {
        return false;
    }
    let defined = (start.max(at.saturating_sub(16))..at).rev().find(|&n| {
        code.inst_operands(index(n))
            .iter()
            .any(|op| op.kind() == OperandKind::Def && op.vreg() == input.vreg())
    });
    let Some(n) = defined else { return false };
    if !matches!(
        code[index(n)],
        Inst::AluRRR {
            alu_op: ALUOp::UMulH,
            size: OperandSize::Size64,
            ..
        }
    ) {
        return false;
    }
    for n in at + 1..=(at + 12).min(last - 1) {
        let i = index(n);
        match &code[i] {
            Inst::AluRRR {
                alu_op: ALUOp::AddS,
                size: OperandSize::Size64,
                ..
            } => {}
            Inst::AluRRR {
                alu_op: ALUOp::UMulH,
                ..
            }
            | Inst::AluRRRR {
                alu_op: ALUOp3::MAdd,
                ..
            } => continue,
            inst if transparent(inst) => continue,
            _ => return false,
        }
        if !matches!(
            code[index(n + 1)],
            Inst::AluRRR {
                alu_op: ALUOp::Adc,
                size: OperandSize::Size64,
                ..
            }
        ) {
            return false;
        }
        let [_, x, y] = code.inst_operands(i) else {
            return false;
        };
        let arg = if x.vreg() == out.vreg() {
            1
        } else if y.vreg() == out.vreg() {
            2
        } else {
            return false;
        };
        let (inst, operands) = code.edit_pure(i);
        let Inst::AluRRR { alu_op, rn, rm, .. } = inst else {
            unreachable!()
        };
        *alu_op = ALUOp::AdcS;
        if arg == 1 {
            *rn = high;
        } else {
            *rm = high;
        }
        operands[arg] = input;
        return true;
    }
    false
}

pub(super) fn forward(code: &mut VCode<Inst>) {
    if code.num_insts() > 4096 || code.num_vregs() > 8192 {
        return;
    }
    let counts = uses(code);
    let mut dead = Vec::new();
    for k in 0..code.num_blocks() {
        let r = code.block_insns(BlockIndex::new(k));
        let start = r.first().index();
        for i in r.iter() {
            let at = i.index();
            if at + 3 > r.last().index() {
                break;
            }
            if product(code, &counts, start, at, r.last().index()) {
                dead.push(at);
            } else if let Some(drop) = redundant(code, &counts, start, at, r.last().index()) {
                dead.extend(drop);
            }
        }
    }
    for k in 0..code.num_blocks() {
        if let Some(i) = header(code, &counts, BlockIndex::new(k)) {
            dead.push(i);
        }
    }
    if dead.is_empty() {
        return;
    }
    // The low constants are often shared by every restore in a
    // chain. Drop only those whose last use went away with it.
    let mut left = counts.clone();
    for &i in &dead {
        for op in code.inst_operands(InsnIndex::new(i)) {
            if op.kind() == OperandKind::Use {
                let k = op.vreg().vreg();
                if counts[k] != u8::MAX {
                    left[k] -= 1;
                }
            }
        }
    }
    for n in 0..code.num_insts() {
        let i = InsnIndex::new(n);
        if matches!(code[i], Inst::MovWide { .. })
            && let [dst] = code.inst_operands(i)
            && counts[dst.vreg().vreg()] != 0
            && left[dst.vreg().vreg()] == 0
        {
            dead.push(n);
        }
    }
    dead.sort_unstable();
    code.elide_pure(&dead);
}
