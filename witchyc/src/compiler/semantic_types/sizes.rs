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
            Constant::Flag(_) | Constant::SealedFlag(_) => None,
            Constant::Linear { base, weights, .. } => {
                let mut factors = BTreeMap::new();
                for (&(owner, index), &k) in weights {
                    factors.insert(slot(owner, index)?, k);
                }
                Some(Form { base: *base, factors })
            }
        }
    }

    // Append only the opaque variables used by this judgment. Independent
    // occurrences of one output share a slot. A hidden representation
    // contributes no facts here, even if it has a concrete layout.
    pub(in crate::compiler) fn public_size(&self, ty: Ty, definition: FunctionId, bounds: &[Vec<String>],
        domains: &mut Domains, sealed: &mut Vec<u32>) -> Option<Form> {
        if let Some(form) = self.scoped_size(ty, definition, bounds) { return Some(form); }
        let Constant::Linear { base, weights, .. } = self.constant(ty)? else { return None };
        let mut factors = BTreeMap::new();
        for (&(owner, index), &k) in weights {
            let i = if owner == constants::SEALED {
                let start = domains.ranges.len() - sealed.len();
                if let Some(i) = sealed.iter().position(|n| *n == index) {
                    start + i
                } else {
                    let (lo, hi) = self.sealed_range(index)?;
                    sealed.push(index);
                    domains.ranges.push(Domain { lo, hi });
                    self.public_facts(index, definition, bounds, domains, sealed)?;
                    domains.ranges.len() - 1
                }
            } else if owner == definition && scalar_bound(bounds.get(index as usize)?) == Some("U64") {
                index as usize
            } else { return None };
            factors.insert(i, k);
        }
        Some(Form { base: *base, factors })
    }

    pub(in crate::compiler) fn size_context(&self, definition: FunctionId, bounds: &[Vec<String>], predicates: &[Predicate], projections: &[Associated]) -> Result<Option<Box<Domains>>> {
        if !bounds.iter().any(|b| scalar_bound(b) == Some("U64")) { return Ok(None); }
        let mut env = Domains::new(vec![Domain { lo: 0, hi: u64::MAX }; bounds.len()]);
        for p in predicates {
            let Some(d) = &p.interval else { continue };
            let direct = (p.name == "Witchy#ConstU64" && d.item == "VALUE").then_some(p.receiver);
            for ty in direct.into_iter().chain(p.selected_scalars(projections, d)) {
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

/// A result promise can mention both captured scalar parameters and
/// constants of several qualified applications. Parameters precede
/// output slots, in the same order as the opaque type's arguments.
#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(in crate::compiler) struct OpaqueContract {
    pub heads: Vec<OpaqueBound>,
    pub facts: Option<Box<OpaqueFacts>>,
}

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(in crate::compiler) struct OpaqueFacts {
    // Producers can have extra projection witnesses after the parameters
    // of a named result. They are never additional public outputs.
    pub parameters: usize,
    pub slots: Vec<(usize, String)>,
    pub tests: Vec<(Form, String, Form)>,
}

impl OpaqueContract {
    pub(super) fn specialize(&self, types: &Types, args: &[Ty]) -> Result<Vec<OpaqueBound>> {
        let mut heads = self.heads.clone();
        let Some(facts) = &self.facts else { return Ok(heads) };
        // Discharge closed inputs first. An open comparison is retained
        // for the caller, whose binder can supply the missing arguments.
        let mut domains = Domains::default();
        for (i, item) in &facts.slots {
            let (lo, hi) = heads[*i].range(item);
            domains.ranges.push(Domain { lo, hi });
        }
        facts.install(&mut domains, &|n| {
            if n < facts.parameters {
                let Constant::Number(value) = types.constant(*args.get(n)?)? else { return None };
                Some(Form::literal(*value))
            } else {
                let i = n - facts.parameters;
                facts.slots.get(i)?;
                Some(Form { base: 0, factors: BTreeMap::from([(i, 1)]) })
            }
        }).ok_or_else(|| error("invalid public size promise"))?;
        for ((index, item), domain) in facts.slots.iter().zip(&domains.ranges) {
            heads[*index].add_range(super::super::impls::ConstInterval {
                item: item.clone(), lo: domain.lo, hi: domain.hi,
            })?;
        }
        Ok(heads)
    }
}

impl OpaqueFacts {
    fn install(&self, domains: &mut Domains, variable: &dyn Fn(usize) -> Option<Form>) -> Option<()> {
        let applied = |term: &Form| -> Option<Option<Form>> {
            let mut sum = Form { base: term.base, ..Form::default() };
            for (&i, &k) in &term.factors {
                let Some(value) = variable(i) else { return Some(None) };
                sum.add_scaled(&value, k)?;
            }
            Some(Some(sum))
        };
        for (left, name, right) in &self.tests {
            let (Some(x), Some(y)) = (applied(left)?, applied(right)?) else { continue };
            if !domains.assume(&x, operation(name)?, &y, true)? { return None; }
        }
        Some(())
    }
}

impl Types {
    fn public_facts(&self, index: u32, definition: FunctionId, bounds: &[Vec<String>],
        domains: &mut Domains, sealed: &[u32]) -> Option<()> {
        let (ty, _, _) = self.sealed_output(index)?;
        let (owner, args, _) = self.opaque_return_parts(ty)?;
        let Some(facts) = &self.opaque_traits.get(&owner.0)?.facts else { return Some(()) };
        let start = domains.ranges.len() - sealed.len();
        facts.install(domains, &|n| {
            if n < facts.parameters { return self.scoped_size(*args.get(n)?, definition, bounds); }
            let (head, item) = facts.slots.get(n - facts.parameters)?;
            let pos = sealed.iter().position(|&i| self.sealed_output(i) == Some((ty, *head, item.as_str())))?;
            Some(Form { base: 0, factors: BTreeMap::from([(start + pos, 1)]) })
        })
    }
}
