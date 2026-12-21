//! Scalar arguments are immutable facts of the generic signature.
//! A proof names them separately from local bindings. At a call, replace
//! the callee's slots by the checked terms in the caller's scope.
use super::*;
use super::super::semantic_types::Constant;

fn maximum(family: ParameterFamily) -> Option<u64> {
    match family {
        ParameterFamily::ConstU64 => Some(u64::MAX),
        ParameterFamily::ConstBool => Some(1),
        _ => None,
    }
}

fn invalid() -> Diagnostic { error("unresolved scalar parameter in a function contract") }

impl Context<'_> {
    pub(super) fn introduce_constants(&mut self) -> Result<()> {
        for (i, parameter) in self.function.type_parameters.iter().enumerate() {
            if let Some(max) = maximum(parameter.family) {
                let binding = self.slot(i as u32)?;
                self.next = self.function.locals.len() as u32 + i as u32 + 1;
                self.hypotheses.push(Prop::Compare("≤", binding, Math::Literal(max)));
            }
        }
        if let Some(premises) = &self.function.scalar_premises {
            for premise in premises.iter() {
                match *premise {
                    ScalarPremise::Between(ty, lo, hi) => {
                        let value = self.applied(ty)?;
                        if lo > 0 { self.hypotheses.push(Prop::Compare("≤", Math::Literal(lo), value.clone())); }
                        if hi < u64::MAX { self.hypotheses.push(Prop::Compare("≤", value, Math::Literal(hi))); }
                    }
                    ScalarPremise::Compare(op, a, b) => {
                        let fact = Prop::Compare(op, self.applied(a)?, self.applied(b)?);
                        self.hypotheses.push(fact);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn slot(&self, i: u32) -> Result<Math> {
        let p = self.function.type_parameters.get(i as usize).ok_or_else(invalid)?;
        maximum(p.family).ok_or_else(invalid)?;
        Ok(Math::Binding(self.function.locals.len() as u32 + i))
    }

    pub(super) fn actual(&self, call: &InstanceCall, index: u32) -> Result<Math> {
        self.applied(*call.substitutions.get(index as usize).ok_or_else(invalid)?)
    }

    pub(super) fn applied(&self, ty: Ty) -> Result<Math> {
        if let Ty::Param { owner, index } = ty && owner == self.function.definition {
            return self.slot(index);
        }
        match self.types.constant(ty).ok_or_else(invalid)? {
            Constant::Number(n) => Ok(Math::Literal(*n)),
            Constant::Flag(b) => Ok(Math::Literal(u64::from(*b))),
            Constant::SealedFlag(_) => Err(error("the opaque result does not guarantee this flag in a contract")),
            Constant::Linear { base, weights, .. } => {
                // Natural subtraction truncates. Sum the two sides
                // separately and subtract only once, after normalization.
                let magnitude = |v: i128| u64::try_from(v.unsigned_abs()).map(Math::Literal)
                    .map_err(|_| error("a scalar coefficient in the contract exceeds U64"));
                let mut sides: [Option<Math>; 2] = [None, None];
                if *base != 0 { sides[usize::from(*base < 0)] = Some(magnitude(*base)?); }
                for (&(owner, i), &k) in weights {
                    if owner != self.function.definition { return Err(invalid()); }
                    let mut value = self.slot(i)?;
                    if k.unsigned_abs() != 1 {
                        value = Math::Mul(Box::new(magnitude(k)?), Box::new(value));
                    }
                    let side = &mut sides[usize::from(k < 0)];
                    if let Some(sum) = side.take() {
                        value = Math::Add(Box::new(sum), Box::new(value));
                    }
                    *side = Some(value);
                }
                let [pos, neg] = sides;
                let pos = pos.unwrap_or(Math::Literal(0));
                Ok(match neg {
                    Some(neg) => Math::Sub(Box::new(pos), Box::new(neg)),
                    None => pos,
                })
            }
        }
    }
}
