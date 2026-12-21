//! A producer proves its promises against one hidden representation.
//! Only the typed trait applications and the promised facts cross the
//! boundary. The caller cannot replace an interval by a private literal.
use super::*;
use crate::compiler::impls::ConstInterval;
use crate::compiler::semantic_types::{
    OpaqueBound,
    sizes::{OpaqueContract, OpaqueFacts, operation},
};
use crate::parser::const_generics::sizes::{Domain, Domains, Form};

impl Checker<'_> {
    pub(super) fn opaque_guarantees(&mut self, hidden: Ty, sig: &Signature) -> Result<OpaqueContract> {
        let mut public = Vec::new();
        for bound in &sig.opaque_bounds {
            let a::Type::Named(name, arguments) = bound else { return Err(error("invalid opaque bound")) };
            if name.starts_with("#range:") || operation(name).is_some() {
                continue;
            }
            let mut inputs = Vec::new();
            let mut outputs = Vec::new();
            for arg in arguments {
                if let a::Type::Named(label, values) = arg
                    && let Some(item) = label.strip_prefix('=')
                    && let [written] = values.as_slice()
                {
                    let expected = self.layouts.ty_in(written, sig.definition, &sig.generics)?;
                    outputs.push((item.to_owned(), expected));
                } else {
                    inputs.push(self.layouts.ty_in(arg, sig.definition, &sig.generics)?);
                }
            }
            self.satisfies(hidden, name, &inputs)?;
            for (item, expected) in &outputs {
                let actual = self.project(hidden, name, &inputs, item)?;
                if *expected != actual {
                    return Err(error(crate::compiler::impls::bound_mismatch(
                        self.layouts,
                        hidden,
                        item,
                        actual,
                        *expected,
                    )));
                }
            }
            public.push(OpaqueBound { index: public.len(), name: name.clone(), inputs, outputs, ranges: vec![] });
        }
        let mut relations = Vec::new();
        for clause in &sig.opaque_bounds {
            let a::Type::Named(test, operands) = clause else { continue };
            if operation(test).is_some() {
                let [x, y] = operands.as_slice() else { return Err(error("invalid opaque comparison")) };
                relations.push((x, test, y));
                continue;
            }
            let (head, Some(interval)) = ConstInterval::split(test)? else { continue };
            let (name, args, _) = crate::parser::parse_bound(head)?;
            let inputs = args
                .iter()
                .map(|arg| self.layouts.ty_in(arg, sig.definition, &sig.generics))
                .collect::<Result<Vec<_>>>()?;
            let applied = public
                .iter_mut()
                .find(|b| b.name == name && b.inputs == inputs)
                .ok_or_else(|| error("missing public trait for associated constant"))?;
            let premise =
                Predicate { receiver: hidden, name, arguments: inputs, interval: Some(interval), universal: false };
            self.require_premise(&premise, hidden, &premise.arguments)?;
            applied.add_range(*premise.interval.unwrap())?;
        }
        let mut facts = None;
        if !relations.is_empty() {
            // Interpret the same expression under the producer's facts and
            // again under public facts. Only a successful proof can narrow
            // a public domain, including for a body nobody calls.
            let mut private = self.sizes.as_deref().cloned().unwrap_or_default();
            let mut scope = PublicSizes::new(sig.generics.len(), &private);
            let mut tests = Vec::new();
            for (a, name, b) in relations {
                let op = operation(name).unwrap();
                let (x, left) = self.opaque_operand(hidden, &public, a, &mut private, &mut scope)?;
                let (y, right) = self.opaque_operand(hidden, &public, b, &mut private, &mut scope)?;
                if private.entails(&x, op, &y) != Some(true) {
                    return Err(error("the hidden type does not establish the promised size relation"));
                }
                if scope.domains.assume(&left, op, &right, true) != Some(true) {
                    return Err(error("cannot establish a consistent public size relation"));
                }
                tests.push((left, name.clone(), right));
            }
            facts = Some(Box::new(OpaqueFacts { parameters: sig.generics.len(), slots: scope.slots, tests }));
        }
        Ok(OpaqueContract { heads: public, facts })
    }

    fn opaque_operand(
        &mut self,
        hidden: Ty,
        public: &[OpaqueBound],
        term: &a::Type,
        private: &mut Domains,
        scope: &mut PublicSizes,
    ) -> Result<(Form, Form)> {
        let invalid = || error("invalid length in an opaque result bound");
        let a::Type::Named(key, args) = term else { return Err(invalid()) };
        // A normalized scalar argument may itself contain a qualified
        // projection. Substitute its arguments in both scopes at once.
        if key.starts_with("Witchy#Linear#") {
            use crate::compiler::semantic_types::Constant;
            let Constant::Linear { base, weights, .. } = Constant::read(&key[7..], args.len(), IMPL)? else {
                return Err(invalid());
            };
            let mut x = Form { base, ..Form::default() };
            let mut y = x.clone();
            for ((_, n), k) in weights {
                let (a, b) = self.opaque_operand(hidden, public, &args[n as usize], private, scope)?;
                x.add_scaled(&a, k).ok_or_else(invalid)?;
                y.add_scaled(&b, k).ok_or_else(invalid)?;
            }
            if x.range(private).is_none() || y.range(&scope.domains).is_none() {
                return Err(invalid());
            }
            return Ok((x, y));
        }
        if let [x, y] = args.as_slice()
            && key.starts_with("Witchy#Size")
        {
            let op = match key.as_str() {
                "Witchy#SizeAdd" => "+",
                "Witchy#SizeSub" => "-",
                "Witchy#SizeMul" => "*",
                _ => return Err(invalid()),
            };
            let (a, u) = self.opaque_operand(hidden, public, x, private, scope)?;
            let (b, v) = self.opaque_operand(hidden, public, y, private, scope)?;
            return Ok((a.operator(op, b, private).map_err(error)?, u.operator(op, v, &scope.domains).map_err(error)?));
        }
        let (actual, exposed) = if let Some(item) = key.strip_prefix("#result:#extent#") {
            let [a::Type::Named(root, _), a::Type::Named(head, inputs)] = args.as_slice() else {
                return Err(invalid());
            };
            if root != "Self" {
                return Err(invalid());
            }
            let inputs = inputs
                .iter()
                .map(|arg| self.layouts.ty_in(arg, self.definition, self.generics))
                .collect::<Result<Vec<_>>>()?;
            let i = public.iter().position(|b| b.name == *head && b.inputs == inputs).ok_or_else(invalid)?;
            let value = self.project(hidden, head, &inputs, &format!("#extent#{item}"))?;
            (value, Some(scope.variable(i, item, &public[i])))
        } else {
            (self.layouts.ty_in(term, self.definition, self.generics)?, None)
        };
        let private = self
            .layouts
            .public_size(actual, self.definition, self.bounds, private, &mut scope.sealed)
            .ok_or_else(invalid)?;
        Ok((private.clone(), exposed.unwrap_or(private)))
    }
}

struct PublicSizes {
    // An earlier opaque result can be the new representation. These
    // slots are local to the proof and never become public variables.
    sealed: Vec<u32>,
    slots: Vec<(usize, String)>,
    domains: Domains,
}

impl PublicSizes {
    fn new(parameters: usize, private: &Domains) -> Self {
        // Use declared parameter bounds for well-formedness. Only the
        // tests explicitly promised by the alias are exported.
        let mut domains = private.clone();
        domains.ranges.resize(parameters, Domain { lo: 0, hi: u64::MAX });
        Self { sealed: Vec::new(), slots: Vec::new(), domains }
    }
    fn variable(&mut self, index: usize, item: &str, bound: &OpaqueBound) -> Form {
        let start = self.domains.ranges.len() - self.slots.len();
        let i = self.slots.iter().position(|(b, n)| *b == index && n == item).unwrap_or_else(|| {
            self.slots.push((index, item.into()));
            let (lo, hi) = bound.range(item);
            self.domains.ranges.push(Domain { lo, hi });
            self.slots.len() - 1
        });
        Form { base: 0, factors: BTreeMap::from([(start + i, 1)]) }
    }
}
