//! Size expressions relative to the binder that supplies their slots.
use super::*;
use crate::compiler::impls::{Associated, Predicate};
use crate::parser::const_generics::{scalar_bound, sizes::{Domain, Domains, Form}};

pub(in crate::compiler) fn operation(name: &str) -> Option<&'static str> {
    Some(match name.strip_prefix("Witchy#Compare#")? {
        "le" => "<=", "lt" => "<", "ge" => ">=", "gt" => ">", "eq" => "==", "ne" => "!=",
        _ => return None,
    })
}

impl Types {
    pub(in crate::compiler) fn scoped_size(&self, ty: Ty, definition: FunctionId, bounds: &[Vec<String>]) -> Option<Form> {
        let slot = |owner, index: u32| {
            let i = index as usize;
            (owner == definition && scalar_bound(bounds.get(i)?) == Some("U64")).then_some(i)
        };
        if let Ty::Param { owner, index } = ty {
            return Some(Form { base: 0, factors: BTreeMap::from([(slot(owner, index)?, 1)]) });
        }
        match self.constant(ty)? {
            Constant::Number(n) => Some(Form::literal(*n)),
            Constant::Flag(_) => None,
            Constant::Linear { base, weights, .. } => {
                let mut factors = BTreeMap::new();
                for (&(owner, index), &k) in weights {
                    factors.insert(slot(owner, index)?, k);
                }
                Some(Form { base: *base, factors })
            }
        }
    }

    pub(in crate::compiler) fn size_context(&self, definition: FunctionId, bounds: &[Vec<String>], predicates: &[Predicate], projections: &[Associated]) -> Result<Option<Box<Domains>>> {
        if !bounds.iter().any(|b| scalar_bound(b) == Some("U64")) { return Ok(None); }
        let mut env = Domains::new(vec![Domain { lo: 0, hi: u64::MAX }; bounds.len()]);
        for p in predicates {
            let Some(d) = &p.interval else { continue };
            let direct = (p.name == "Witchy#ConstU64" && d.item == "VALUE").then_some(p.receiver);
            for ty in direct.into_iter().chain(p.selected_scalars(definition, projections, d)) {
                if let Ty::Param { owner, index } = ty && owner == definition
                    && scalar_bound(&bounds[index as usize]) == Some("U64") {
                    let range = &mut env.ranges[index as usize];
                    range.lo = range.lo.max(d.lo);
                    range.hi = range.hi.min(d.hi);
                    if range.lo > range.hi { return Err(error("contradictory size bounds")); }
                }
            }
        }
        for p in predicates {
            let Some(op) = operation(&p.name) else { continue };
            let Some(x) = self.scoped_size(p.receiver, definition, bounds) else { return Err(error("unbound left size operand")); };
            let Some(y) = self.scoped_size(p.arguments[0], definition, bounds) else { return Err(error("unbound right size operand")); };
            match env.assume(&x, op, &y, true) {
                Some(true) => {}
                Some(false) => return Err(error("contradictory size bounds")),
                None => return Err(error("size bound exceeds the arithmetic budget")),
            }
        }
        Ok(Some(Box::new(env)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, witchy_library_image::Image)]
pub(super) enum Arithmetic { Add, Sub, Mul }

impl Arithmetic {
    pub(super) fn read(name: &str) -> Result<Self> {
        match name {
            "Witchy#SizeAdd" => Ok(Self::Add),
            "Witchy#SizeSub" => Ok(Self::Sub),
            "Witchy#SizeMul" => Ok(Self::Mul),
            _ => Err(error("unrecognized size operation")),
        }
    }
    pub(super) fn symbol(self) -> &'static str {
        match self { Self::Add => "+", Self::Sub => "-", Self::Mul => "*" }
    }
}
