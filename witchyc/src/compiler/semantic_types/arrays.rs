//! An open array carries the element and a scoped affine length.
//! It has no numbered fields until a concrete layout is requested.
use super::*;

impl Types {
    pub(in crate::compiler) fn extent(&mut self, term: Ty) -> Result<Extent> {
        match self.constant(term) {
            Some(Constant::Number(n)) => Ok(Extent::Fixed((*n).try_into().map_err(|_| error(ARRAY_LENGTH))?)),
            Some(Constant::Linear { base, weights, lo, hi }) => {
                // Branch-local interval evidence affects legality of a
                // call, not the identity of an array of this length.
                let id = if *lo == 0 && *hi == u64::MAX { term } else {
                    self.intern_constant(Constant::Linear {
                        base: *base, weights: weights.clone(), lo: 0, hi: u64::MAX,
                    })?
                };
                let Ty::Const(i) = id else { unreachable!() };
                Ok(Extent::Open(i))
            }
            _ => Err(error("an array length must be a U64 constant")),
        }
    }

    pub(super) fn matches_extent(&self, wanted: Extent, actual: Extent, owner: FunctionId, args: &[Option<Ty>]) -> Result<bool> {
        let Extent::Open(i) = wanted else { return Ok(wanted == actual); };
        match actual {
            Extent::Open(j) => self.matches_term(Ty::Const(i), owner, args, Ty::Const(j)),
            Extent::Fixed(n) => Ok(self.applied_form(Ty::Const(i), owner, args)? == Some(Constant::Number(u64::from(n)))),
        }
    }

    pub(in crate::compiler) fn sub_extent(&mut self, length: Extent, owner: FunctionId, args: &[Ty]) -> Result<Extent> {
        let Extent::Open(i) = length else { return Ok(length); };
        let term = self.sub_constant(Ty::Const(i), owner, args)?;
        self.extent(term)
    }

    pub(in crate::compiler) fn repetition(&mut self, count: &a::Count, owner: FunctionId, names: &[String]) -> Result<Extent> {
        match count {
            a::Count::Fixed(n) => Ok(Extent::Fixed((*n).try_into().map_err(|_| error(ARRAY_LENGTH))?)),
            a::Count::Open(ty) => {
                let term = self.ty_in(ty, owner, names)?;
                self.extent(term)
            }
        }
    }

    pub(in crate::compiler) fn array(&mut self, element: Ty, n: u64) -> Result<Ty> {
        self.array_by(element, Extent::Fixed(n.try_into().map_err(|_| error(ARRAY_LENGTH))?))
    }

    pub(in crate::compiler) fn array_by(&mut self, element: Ty, length: Extent) -> Result<Ty> {
        if let Extent::Fixed(n) = length
            && (n == 0 || (n > 256 && byte_words(element, n.into()).is_none())) {
            return Err(error(ARRAY_LENGTH));
        }
        if self.immovable_type(element) {
            return Err(error(format!("`{}` is `!Move`: an array's elements move with it and are copied in and out of it; hold each in a `let`, a field of a `!Move` record or a `Box`", self.type_name(element).unwrap_or_default())));
        }
        // A concrete literal can track a different unique loan in each
        // numbered element. An open array cannot claim that evidence.
        match element {
            Ty::Borrow { mutable: true, pointee } if !matches!(pointee.ty(), Ty::Token(..))
                && matches!(length, Extent::Fixed(_)) => {}
            Ty::Aggregate(_) | Ty::Sum(_) if self.lends_unique(element) && !self.holds_token(element)
                && matches!(length, Extent::Fixed(_)) => {}
            _ => self.copy_storage(element)?,
        }
        if let Some(&id) = self.arrays.get(&(element, length)) { return Ok(Ty::Aggregate(id)); }
        let (fields, concrete) = match length {
            Extent::Fixed(n) => ((0..n).map(|i| Field { name: i.to_string(), ty: element }).collect(), self.concrete(element)),
            Extent::Open(_) => (Vec::new(), false),
        };
        let properties = self.properties(element);
        let id = self.aggregates.len() as u32;
        self.aggregates.push(Aggregate { kind: Kind::Array(element, length), fields, origin: None, concrete,
            properties, building: false, recursive: false });
        self.walked_grow();
        self.arrays.insert((element, length), id);
        let ty = Ty::Aggregate(id);
        self.order.push(LayoutEntry::Value(ty));
        Ok(ty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_arrays_reach_the_same_element_before_layout() {
        let mut types = Types::default();
        let owner = FunctionId(7);
        let parameter = Ty::Param { owner, index: 0 };
        let term = types.intern_constant(Constant::Linear {
            base: 0, weights: BTreeMap::from([((owner, 1), 1)]), lo: 1, hi: 32,
        }).unwrap();
        let length = types.extent(term).unwrap();
        let open = types.array_by(parameter, length).unwrap();
        let fixed = types.array(parameter, 4).unwrap();
        assert!(types.get(open).unwrap().fields.is_empty());
        for array in [open, fixed] {
            assert_eq!(types.parameters_of(array), vec![parameter]);
            assert!(types.carries(array));
            assert!(types.mentions_lending_parameter(array));
        }
        let four = types.intern_constant(Constant::Number(4)).unwrap();
        let closed = types.substitute(open, owner, &[Ty::U64, four]).unwrap();
        assert_eq!(closed, types.array(Ty::U64, 4).unwrap());
        assert!(!types.carries(closed));
    }
}
