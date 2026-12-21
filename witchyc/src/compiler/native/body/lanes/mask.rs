//! Compare lanes and reduce matching bits without a temporary buffer.
use super::*;
use cranelift_codegen::ir::condcodes::FloatCC;

impl Counted<'_> {
    // A comparison folded into a bit set. All projections and shifts are
    // in range. False contributes zero, so the reduction is a tree of ORs
    // with the original accumulator evaluated once.
    pub(super) fn mask(&self, layout: &Layout, growth: &mut usize) -> Option<[Stmt; 3]> {
        let Stmt::If(test, yes, no) = self.action else {
            return None;
        };
        let [Stmt::StorePlace(site, dst, None, e)] = yes.as_slice() else {
            return None;
        };
        if !no.is_empty()
            || dst.pointer
            || !dst.projections.is_empty()
            || dst.ty != Ty::U64
            || [self.counter, self.last, self.index].contains(&dst.root)
        {
            return None;
        }
        let V::Bits(_, Bits::Or, parts) = &e.kind else {
            return None;
        };
        let [initial, bit] = parts.as_slice() else {
            return None;
        };
        let V::Bits(_, shift @ (Bits::Shr | Bits::Shl), args) = &bit.kind else {
            return None;
        };
        let [one, i] = args.as_slice() else {
            return None;
        };
        let V::U64(seed) = one.kind else {
            return None;
        };
        if bit.ty != Ty::U64
            || !seed.is_power_of_two()
            || local(i)? != self.index
            || local(initial)? != dst.root
        {
            return None;
        }
        let (lane, bound) = match &test.kind {
            V::Float(
                Float::Eq | Float::Ne | Float::Lt | Float::Gt | Float::Le | Float::Ge,
                args,
            ) if args.len() == 2 => (&args[0], &args[1]),
            V::Binary(
                _,
                Binary::Eq | Binary::Ne | Binary::Lt | Binary::Gt | Binary::Le | Binary::Ge,
                l,
                r,
            ) => (l.as_ref(), r.as_ref()),
            _ => return None,
        };
        let V::ReadPlace(p) = &lane.kind else {
            return None;
        };
        let [Projection::Index { value, length, .. }] = p.projections.as_slice() else {
            return None;
        };
        if p.pointer
            || !constant(bound)
            || carrier(layout, p.root_ty)?.1 != self.limit
            || length.fixed() != self.limit
            || local(value)? != self.index
        {
            return None;
        }
        *growth = growth.checked_sub(8 * self.limit as usize)?;
        let bits = |op, x, y| Expr {
            ty: Ty::U64,
            kind: V::Bits(u32::MAX, op, vec![x, y]),
        };
        let mut lanes = Vec::new();
        for n in 0..self.limit {
            let weight = if *shift == Bits::Shr {
                seed >> n
            } else {
                seed << n
            };
            if weight == 0 {
                continue;
            }
            let mut pred = test.clone();
            let lhs = match &mut pred.kind {
                V::Float(_, args) => &mut args[0],
                V::Binary(_, _, l, _) => l.as_mut(),
                _ => unreachable!(),
            };
            let V::ReadPlace(p) = &mut lhs.kind else {
                unreachable!()
            };
            p.projections[0] = Projection::Index {
                value: word(n.into()),
                length: crate::compiler::logical_body::Extent::Fixed(self.limit),
                site: u32::MAX,
            };
            let flag = Expr {
                ty: Ty::U64,
                kind: V::Widen(Box::new(pred)),
            };
            lanes.push(bits(Bits::Shl, flag, word(weight.trailing_zeros().into())));
        }
        while lanes.len() > 1 {
            let mut items = lanes.into_iter();
            lanes = Vec::new();
            while let Some(a) = items.next() {
                lanes.push(match items.next() {
                    Some(b) => bits(Bits::Or, a, b),
                    None => a,
                });
            }
        }
        Some(self.finish(
            *site,
            dst.clone(),
            bits(Bits::Or, initial.clone(), lanes.pop()?),
        ))
    }
}

// Recognize the pure leaves of the balanced OR reduction. A failed
// pairing keeps the scalar projections without changing their order.
struct Flag {
    pair: usize,
    test: FloatCC,
    limit: u64,
    bit: u64,
}

impl Body<'_, '_> {
    fn flags(&self, e: &Expr, depth: u8, out: &mut Vec<Flag>) -> Option<()> {
        if depth == 0 || out.len() >= 8 {
            return None;
        }
        let V::Bits(_, op, args) = &e.kind else {
            return None;
        };
        let [a, b] = args.as_slice() else {
            return None;
        };
        if *op == Bits::Or {
            self.flags(a, depth - 1, out)?;
            return self.flags(b, depth - 1, out);
        }
        if *op != Bits::Shl || e.ty != Ty::U64 {
            return None;
        }
        let V::U64(n @ 0..64) = b.kind else {
            return None;
        };
        let V::Widen(pred) = &a.kind else {
            return None;
        };
        let V::Float(cmp, v) = &pred.kind else {
            return None;
        };
        let test = match cmp {
            Float::Eq => FloatCC::Equal,
            Float::Ne => FloatCC::NotEqual,
            Float::Lt => FloatCC::LessThan,
            Float::Le => FloatCC::LessThanOrEqual,
            Float::Gt => FloatCC::GreaterThan,
            Float::Ge => FloatCC::GreaterThanOrEqual,
            _ => return None,
        };
        let [value, limit] = v.as_slice() else {
            return None;
        };
        let lane = (out.len() % 2) as u64;
        let pair = self.pair_lane(value, lane)?;
        let limit = super::super::numbers::literal(limit)?;
        if lane == 1 {
            let low = out.last()?;
            if low.pair != pair || low.test != test || low.limit != limit {
                return None;
            }
        }
        out.push(Flag {
            pair,
            test,
            limit,
            bit: 1 << n,
        });
        Some(())
    }

    pub(in crate::compiler::native::body) fn packed_mask(
        &mut self,
        operands: &[Expr],
    ) -> Option<Value> {
        let [base, tree] = operands else {
            return None;
        };
        if self.pairs.limit.saturating_sub(self.pairs.visits) < 8
            || !matches!(tree.kind, V::Bits(_, Bits::Or, _))
        {
            return None;
        }
        let Local::Scalar(initial, _) = self.locals[local(base)? as usize] else {
            return None;
        };
        let mut flags = Vec::new();
        self.flags(tree, 4, &mut flags)?;
        if flags.len() % 2 != 0 {
            return None;
        }
        self.pairs.visits += flags.len();
        self.pairs.packed += flags.len() / 2;
        if self.loops.measure {
            self.pairs
                .record(format_args!("compare-mask({})", flags.len()));
        }
        let mut merged = None;
        for pair in flags.chunks_exact(2) {
            let low = &pair[0];
            let values = self.fb.use_var(self.words[low.pair]);
            let limit =
                self.fb
                    .ins()
                    .f64const(cranelift_codegen::ir::immediates::Ieee64::with_bits(
                        low.limit,
                    ));
            let limits = self.fb.ins().splat(F64X2, limit);
            let mask = self.fb.ins().fcmp(low.test, values, limits);
            let data = self.fb.func.dfg.constants.insert(
                pair.iter()
                    .flat_map(|flag| flag.bit.to_le_bytes())
                    .collect(),
            );
            let weights = self.fb.ins().vconst(I64X2, data);
            let bits = self.fb.ins().band(mask, weights);
            merged = Some(match merged {
                Some(previous) => self.fb.ins().bor(previous, bits),
                None => bits,
            });
        }
        let parts = self.vector_pair_words(merged?);
        let bits = self.fb.ins().bor(parts[0], parts[1]);
        let base = self.fb.use_var(initial);
        Some(self.fb.ins().bor(base, bits))
    }
}
