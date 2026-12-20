use super::{Block, Body, I64, InstBuilder, LANE_BYTES, Result, Stmt, TRAP, Value};
use crate::compiler::logical_body::{Arm, Expr, Pointee, Ty};
use cranelift_codegen::ir::{BlockArg, condcodes::IntCC};
use cranelift_frontend::Switch;

impl Body<'_, '_> {
    pub(super) fn sum_value(&mut self, ty: Ty, arm: u8, payload: Vec<Value>) -> Result<Vec<Value>> {
        if let Some(empty) = self.layout.zero_arm(ty) {
            return Ok(if arm == empty { vec![self.constant(0)] } else { payload });
        }
        let size = self.layout.lanes(ty)? as usize;
        let mut lanes = Vec::with_capacity(size);
        lanes.push(self.fb.ins().iconst(I64, i64::from(arm)));
        let payload_ty = self.layout.sum(ty)?.arms[arm as usize];
        lanes.extend(self.pack_arm(payload_ty, payload)?);
        if lanes.len() < size {
            let zero = self.fb.ins().iconst(I64, 0);
            lanes.resize(size, zero);
        }
        Ok(lanes)
    }

    fn discriminant(&mut self, word: Value, zero_arm: Option<u8>) -> Value {
        let Some(empty) = zero_arm else { return word };
        let comparison = if empty == 0 { IntCC::NotEqual } else { IntCC::Equal };
        let tag = self.fb.ins().icmp_imm_s(comparison, word, 0);
        self.fb.ins().uextend(I64, tag)
    }

    pub(super) fn retag(&mut self, ty: Ty, inner: &Expr, map: &[u8]) -> Result<Vec<Value>> {
        let mut lanes = self.expr(inner)?;
        let zero_arm = self.layout.zero_arm(inner.ty);
        let original = self.discriminant(lanes[0], zero_arm);
        if zero_arm.is_some() {
            lanes.insert(0, original);
        }
        let invalid = self.fb.ins().icmp_imm_s(
            IntCC::UnsignedGreaterThanOrEqual,
            original,
            map.len() as i64,
        );
        self.fb.ins().trapnz(invalid, TRAP);
        let mut tag = self.fb.ins().iconst(I64, i64::from(map[0]));
        for (i, new) in map.iter().enumerate().skip(1) {
            let matches = self.fb.ins().icmp_imm_s(IntCC::Equal, original, i as i64);
            let new = self.fb.ins().iconst(I64, i64::from(*new));
            tag = self.fb.ins().select(matches, new, tag);
        }
        if let Some(empty) = self.layout.zero_arm(ty) {
            let is_empty = self.fb.ins().icmp_imm_u(IntCC::Equal, tag, i64::from(empty));
            let zero = self.constant(0);
            let word = lanes.get(1).copied().unwrap_or(zero);
            return Ok(vec![self.fb.ins().select(is_empty, zero, word)]);
        }
        lanes[0] = tag;
        let size = self.layout.lanes(ty)? as usize;
        if lanes.len() < size {
            let zero = self.fb.ins().iconst(I64, 0);
            lanes.resize(size, zero);
        }
        Ok(lanes)
    }

    pub(super) fn result(
        &mut self,
        ty: Ty,
        error: Value,
        success: impl FnOnce(&mut Self) -> Result<Vec<Value>>,
        failure: impl FnOnce(&mut Self) -> Result<Vec<Value>>,
    ) -> Result<Vec<Value>> {
        let failed = self.fb.create_block();
        let succeeded = self.fb.create_block();
        let join = self.fb.create_block();
        for _ in 0..self.layout.lanes(ty)? {
            self.fb.append_block_param(join, I64);
        }
        self.fb.ins().brif(error, failed, &[], succeeded, &[]);
        self.switch_to(succeeded);
        let values = success(self)?;
        let ok = self.sum_value(ty, 0, values)?;
        let ok = ok.into_iter().map(BlockArg::from).collect::<Vec<_>>();
        self.fb.ins().jump(join, &ok);
        self.switch_to(failed);
        let values = failure(self)?;
        let err = self.sum_value(ty, 1, values)?;
        let err = err.into_iter().map(BlockArg::from).collect::<Vec<_>>();
        self.fb.ins().jump(join, &err);
        self.switch_to(join);
        Ok(self.fb.block_params(join).to_vec())
    }

    fn bind_arm(&mut self, arm: &Arm, reference: Option<Value>, lanes: &[Value], niche: bool) -> Result<()> {
        if let Some(local) = arm.binding {
            if let Some(addr) = reference {
                let payload = if niche { addr } else {
                    self.fb.ins().iadd_imm_s(addr, i64::from(LANE_BYTES))
                };
                self.set(local, &[payload])?;
            } else {
                let payload = self.unpack_arm(arm.payload, if niche { lanes } else { &lanes[1..] })?;
                self.set(local, &payload)?;
            }
        }
        Ok(())
    }

    pub(super) fn match_sum(
        &mut self,
        value: &Expr,
        arms: &[Arm],
        loop_blocks: Option<(Block, Block)>,
    ) -> Result<bool> {
        // An active-arm call has the usual slot and logical frame charge.
        // Its tag is always initialized, its inactive payload is not. Wait
        // for the dispatch before reading any bytes of the selected arm.
        let mut active = None;
        let lanes = if let super::Logical::Call(call) = &value.kind
            && self.functions[call.instance.expect("specialized call") as usize].arm_result
        {
            let slot = self.physical_slot(value.ty)?;
            let address = self.fb.ins().stack_addr(I64, slot, 0);
            self.emit_call(call, Some(address))?;
            active = Some(address);
            vec![self.load_word(address)]
        } else {
            self.expr(value)?
        };
        let reference = if matches!(
            value.ty,
            Ty::Borrow {
                pointee: Pointee::Sum(_),
                ..
            }
        ) {
            Some(lanes[0])
        } else {
            None
        };
        let ty = match value.ty {
            Ty::Borrow { pointee, .. } => pointee.ty(),
            ty => ty,
        };
        let zero_arm = self.layout.zero_arm(ty);
        let word = match reference {
            Some(addr) => self.load_word(addr),
            None => lanes[0],
        };
        if self.loops.niches
            && let Some(empty) = zero_arm
            && arms[usize::from(empty)].binding.is_none()
            && matches!(arms[usize::from(empty)].body.as_slice(), [Stmt::Trap(_)])
        {
            // A bare failing empty arm needs neither a join nor a tag.
            self.fb.ins().trapz(word, TRAP);
            let arm = &arms[1 - usize::from(empty)];
            self.bind_arm(arm, reference, &lanes, true)?;
            return self.block(&arm.body, loop_blocks);
        }
        let blocks = arms
            .iter()
            .map(|_| self.fb.create_block())
            .collect::<Vec<_>>();
        let join;
        if self.loops.niches && let Some(empty) = zero_arm {
            // A niche sum has exactly two arms. The word itself is
            // total as a discriminant, including when loaded by reference.
            // Explicit tags still use the invalid-value trap below.
            join = self.fb.create_block();
            let zero = usize::from(empty);
            self.fb.ins().brif(word, blocks[1 - zero], &[], blocks[zero], &[]);
        } else {
            let tag = self.discriminant(word, zero_arm);
            let invalid = self.fb.create_block();
            join = self.fb.create_block();
            if blocks.len() <= 4 {
                // A few arms: compares in a row. A jump table costs an indirect branch, which
                // a two-armed `Result` taken apart on every call cannot afford.
                for (value, block) in blocks.iter().enumerate() {
                    let next = self.fb.create_block();
                    let is = self.fb.ins().icmp_imm_u(super::IntCC::Equal, tag, value as i64);
                    self.fb.ins().brif(is, *block, &[], next, &[]);
                    self.switch_to(next);
                }
                self.fb.ins().jump(invalid, &[]);
            } else {
                let mut select = Switch::new();
                for (tag, block) in blocks.iter().enumerate() {
                    select.set_entry(tag as u128, *block);
                }
                select.emit(&mut self.fb, tag, invalid);
            }
            self.switch_to(invalid);
            self.fb.ins().trap(TRAP);
        }

        let mut falls_through = false;
        for (arm, block) in arms.iter().zip(blocks) {
            self.switch_to(block);
            if let Some(address) = active {
                if let Some(local) = arm.binding {
                    let at = self.fb.ins().iadd_imm_s(address, i64::from(LANE_BYTES));
                    let payload = self.load_typed(at, arm.payload)?;
                    self.set(local, &payload)?;
                }
            } else {
                self.bind_arm(arm, reference, &lanes, zero_arm.is_some())?;
            }
            if self.block(&arm.body, loop_blocks)? {
                self.fb.ins().jump(join, &[]);
                falls_through = true;
            }
        }
        if falls_through {
            self.switch_to(join);
        }
        Ok(falls_through)
    }
}
