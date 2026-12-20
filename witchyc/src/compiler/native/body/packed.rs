use super::{Body, I64, InstBuilder, Local, Result, Value};
use crate::compiler::{
    logical_body::{Bits, Expr, Value as Logical},
    logical_place::Projection,
    operations::{LaneOp, Packed},
};
use cranelift_codegen::ir::{Endianness, MemFlagsData, Type, condcodes::IntCC, types::*};

impl Body<'_, '_> {
    fn packed_cast(&mut self, value: Value, ty: Type) -> Value {
        let flags = MemFlagsData::new().with_endianness(Endianness::Little);
        self.fb.ins().bitcast(ty, flags, value)
    }

    pub(super) fn byte_product(&mut self, a: Value, b: Value) -> Value {
        if !cfg!(target_arch = "x86_64") {
            return self.fb.ins().imul(a, b);
        }
        // x86 has no packed byte multiply. The low byte of each
        // word product already has the even-lane result. Multiply
        // the two upper bytes separately for the odd lanes.
        let left = self.packed_cast(a, I16X8);
        let right = self.packed_cast(b, I16X8);
        let product = self.fb.ins().imul(left, right);
        let byte = self.fb.ins().iconst(I16, 255);
        let mask = self.fb.ins().splat(I16X8, byte);
        let even = self.fb.ins().band(product, mask);
        let x = self.fb.ins().ushr_imm_u(left, 8);
        let y = self.fb.ins().ushr_imm_u(right, 8);
        let high = self.fb.ins().imul(x, y);
        let odd = self.fb.ins().ishl_imm_u(high, 8);
        let words = self.fb.ins().bor(even, odd);
        self.packed_cast(words, I8X16)
    }

    pub(super) fn vector_pair_expr(&mut self, expr: &Expr) -> Result<Value> {
        let carrier = self.layout.vector_pair(expr.ty)?.expect("pair carrier");
        match &expr.kind {
            Logical::ReadPlace(place)
            | Logical::Move { place, .. }
            | Logical::Extract { place, .. }
                if !place.pointer && place.projections.is_empty() =>
            {
                if let Local::VectorPair(var, _) = self.locals[place.root as usize] {
                    return Ok(self.fb.use_var(var));
                }
            }
            Logical::Aggregate(fields) => return self.packed_pair(fields, carrier),
            Logical::Call(call) => return Ok(self.emit_call_carriers(call, None)?[0]),
            Logical::Bits(_, Bits::Packed(op), args) if op.both => {
                return self.packed_vector(*op, args);
            }
            _ => {}
        }
        let values = self.expr(expr)?;
        Ok(self.pack_pair_values(&values, carrier))
    }

    fn packed_float(&mut self, op: Packed, args: &[Expr]) -> Result<Value> {
        let a = self.packed_pair(args, F64X2)?;
        let b = self.packed_pair(&args[2..], F64X2)?;
        Ok(match op.op {
            LaneOp::FloatAdd => self.fb.ins().fadd(a, b),
            LaneOp::FloatMul => self.fb.ins().fmul(a, b),
            LaneOp::FloatDiv => self.fb.ins().fdiv(a, b),
            _ => unreachable!(),
        })
    }

    pub(super) fn pack_pair_values(&mut self, values: &[Value], ty: Type) -> Value {
        let low = self.bitcast_to(values[0], ty.lane_type());
        let high = self.bitcast_to(values[1], ty.lane_type());
        self.pairs.word_pairs |= ty == I64X2;
        let vector = self.fb.ins().splat(ty, low);
        self.fb.ins().insertlane(vector, high, 1)
    }

    pub(super) fn vector_pair_words(&mut self, vector: Value) -> Vec<Value> {
        let words = if self.fb.func.dfg.value_type(vector) == I64X2 {
            vector
        } else {
            self.packed_cast(vector, I64X2)
        };
        vec![
            self.fb.ins().extractlane(words, 0),
            self.fb.ins().extractlane(words, 1),
        ]
    }

    // Two little-endian reads of one byte slice, at i and i+8. Restrict
    // both repeated expressions to plain local reads so the fusion never
    // drops a side effect or a projected access. If the first read fits,
    // i+8 cannot overflow. The second read fits iff len-i is at least 16.
    fn byte_window(&mut self, operands: &[Expr]) -> Result<Option<Value>> {
        use crate::compiler::logical_body::Binary;
        fn local(e: &Expr) -> Option<u32> {
            match &e.kind {
                Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => Some(p.root),
                _ => None,
            }
        }
        let (Logical::SliceReadLe64(a, i, first), Logical::SliceReadLe64(b, next, second)) =
            (&operands[0].kind, &operands[1].kind)
        else {
            return Ok(None);
        };
        let Logical::Binary(_, Binary::Add, j, step) = &next.kind else {
            return Ok(None);
        };
        if !matches!(step.kind, Logical::U64(8))
            || local(i).is_none()
            || local(i) != local(j)
            || local(a).is_none()
            || local(a) != local(b)
            || super::super::checked()
        {
            return Ok(None);
        }
        let (base, len) = self.slice(a)?;
        let offset = self.one(i)?;
        if !self.slice_proved(*first) || !self.slice_proved(*second) {
            let past = self.fb.ins().icmp(IntCC::UnsignedGreaterThan, offset, len);
            self.fb.ins().trapnz(past, super::TRAP);
            let remaining = self.fb.ins().isub(len, offset);
            let short = self
                .fb
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, remaining, 16);
            self.fb.ins().trapnz(short, super::TRAP);
        }
        let address = self.fb.ins().iadd(base, offset);
        Ok(Some(self.fb.ins().load(
            I64X2,
            MemFlagsData::new(),
            address,
            0,
        )))
    }

    fn packed_pair(&mut self, operands: &[Expr], ty: Type) -> Result<Value> {
        if let Some(result) = self.pack_scalars(operands, ty) {
            return Ok(result);
        }
        if ty == I64X2
            && let Some(window) = self.byte_window(operands)?
        {
            return Ok(window);
        }
        if let Some(low) = self.vector_pair_lane(&operands[0], 0)
            && self.vector_pair_lane(&operands[1], 1) == Some(low)
        {
            return Ok(self.fb.use_var(low));
        }
        let low = self.one(&operands[0])?;
        let high = self.one(&operands[1])?;
        let pair = self.fb.ins().splat(ty, low);
        Ok(if low == high {
            // A repeated word can turn out to be a single narrower
            // broadcast once the producer of the word is visible.
            self.pairs.word_pairs |= ty == I64X2 && cfg!(target_arch = "aarch64");
            pair
        } else {
            // Mark the assembly itself. The operands may become shifts
            // only after inlining helpers or propagating through locals.
            self.pairs.word_pairs |= ty == I64X2;
            self.fb.ins().insertlane(pair, high, 1)
        })
    }

    pub(super) fn vector_pair_lane(&self, expr: &Expr, lane: u32) -> Option<cranelift_frontend::Variable> {
        let place = match &expr.kind {
            Logical::ReadPlace(place)
                if matches!(place.projections.as_slice(),
                [Projection::Field { ordinal }] if *ordinal == lane) =>
            {
                place
            }
            Logical::Project(inner, ordinal) if *ordinal == lane => match &inner.kind {
                Logical::ReadPlace(place) if place.projections.is_empty() => place,
                _ => return None,
            },
            _ => return None,
        };
        match self.locals[place.root as usize] {
            Local::VectorPair(var, _) if !place.pointer => Some(var),
            _ => None,
        }
    }

    pub(super) fn packed(&mut self, op: Packed, args: &[Expr]) -> Result<Vec<Value>> {
        let value = self.packed_vector(op, args)?;
        if op.both {
            return Ok(self.vector_pair_words(value));
        }
        if matches!(op.op, LaneOp::Mask | LaneOp::EqMask) {
            return Ok(vec![value]);
        }
        Ok(vec![self.fb.ins().extractlane(value, u8::from(op.high))])
    }

    fn packed_vector(&mut self, op: Packed, args: &[Expr]) -> Result<Value> {
        if op.floating() {
            return self.packed_float(op, args);
        }
        let ty = match op.bits {
            8 => I8X16,
            16 => I16X8,
            32 => I32X4,
            64 => I64X2,
            _ => unreachable!(),
        };
        let pair = self.packed_pair(args, I64X2)?;
        let a = if ty == I64X2 {
            pair
        } else {
            self.packed_cast(pair, ty)
        };
        if op.op == LaneOp::Mask {
            let mask = self.fb.ins().vhigh_bits(I16, a);
            return Ok(self.fb.ins().uextend(I64, mask));
        }
        let pair = self.packed_pair(&args[2..], I64X2)?;
        let b = if ty == I64X2 {
            pair
        } else {
            self.packed_cast(pair, ty)
        };
        // A helper may supply a constant scale only after inlining.
        self.pairs.word_pairs |= op.op == LaneOp::Mul;
        let result = match op.op {
            LaneOp::Add => self.fb.ins().iadd(a, b),
            LaneOp::Sub => self.fb.ins().isub(a, b),
            LaneOp::Mul if ty == I8X16 => self.byte_product(a, b),
            LaneOp::Mul => self.fb.ins().imul(a, b),
            LaneOp::Eq | LaneOp::EqMask => self.fb.ins().icmp(IntCC::Equal, a, b),
            LaneOp::Gt => self.fb.ins().icmp(IntCC::UnsignedGreaterThan, a, b),
            #[cfg(not(target_arch = "x86_64"))]
            LaneOp::Swizzle => self.fb.ins().swizzle(a, b),
            // The portable x86 target has SSE2. Cranelift lowers swizzle
            // there to an external pshufb helper. Broadcast each table byte
            // into its selected lanes instead. No match leaves zero.
            #[cfg(target_arch = "x86_64")]
            LaneOp::Swizzle => {
                let zero = self.fb.ins().iconst(I8, 0);
                let mut result = self.fb.ins().splat(I8X16, zero);
                for lane in 0..16 {
                    let index = self.fb.ins().iconst(I8, i64::from(lane));
                    let indices = self.fb.ins().splat(I8X16, index);
                    let mask = self.fb.ins().icmp(IntCC::Equal, b, indices);
                    let byte = self.fb.ins().extractlane(a, lane);
                    let broadcast = self.fb.ins().splat(I8X16, byte);
                    let selected = self.fb.ins().band(mask, broadcast);
                    result = self.fb.ins().bor(result, selected);
                }
                result
            }
            LaneOp::And => self.fb.ins().band(a, b),
            LaneOp::Or => self.fb.ins().bor(a, b),
            LaneOp::Xor => self.fb.ins().bxor(a, b),
            LaneOp::FloatAdd | LaneOp::FloatMul | LaneOp::FloatDiv | LaneOp::Mask => unreachable!(),
        };
        if op.op == LaneOp::EqMask {
            let mask = self.fb.ins().vhigh_bits(I16, result);
            return Ok(self.fb.ins().uextend(I64, mask));
        }
        let pair = if ty == I64X2 {
            result
        } else {
            self.packed_cast(result, I64X2)
        };
        Ok(pair)
    }
}
