//! An equation over the inputs of an associated family.
use super::{IMPL, Result, Ty, Types, error};
use crate::ast::{self as a, FamilyKind};

/// The impl's parameters and then the family's parameters form one
/// rigid scope. The body uses the same affine arrays as a function.
/// A lifetime is an origin on the application, never a layout input.
#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(in crate::compiler) struct Family {
    pub name: String,
    kinds: Vec<FamilyKind>,
    /// The mutability of the outer loan, when the equation lends.
    loan: Option<bool>,
    body: Ty,
    any: bool,
}

impl Family {
    /// The reference can lend a value without copying it. Arrays still
    /// require a copied element, even behind a reference.
    pub(in crate::compiler) fn check_lent_element(body: &a::Type, params: &[(String, FamilyKind)])
        -> Result<()> {
        let element = match body {
            a::Type::Named(n, args) if n == "Witchy#Array" => args.first(),
            a::Type::Array { element, .. } => Some(element.as_ref()),
            _ => None,
        };
        if matches!(element.unwrap_or(body), a::Type::Named(n, args) if args.is_empty() &&
            params.iter().any(|(p, k)| p == n && (*k == FamilyKind::Copy ||
                (element.is_none() && *k == FamilyKind::Any)))) {
            Ok(())
        } else {
            Err(error("a lending typed family borrows a type parameter or an array of a copied parameter".into()))
        }
    }

    pub(in crate::compiler) fn check(
        layouts: &mut Types,
        i: &a::Implements,
        name: &str,
        params: &[(String, FamilyKind)],
        body: &a::Type,
        any: &bool,
    ) -> Result<Self> {
        let fail = |message: &str| error(message.to_owned());
        // The equation reader has already matched the outer
        // borrow to the family binder. Inner origins come from the
        // argument supplied at each application of the equation.
        let (loan, body) = match body {
            a::Type::Borrow { mutable, inner, .. } => (Some(*mutable), inner.as_ref()),
            _ => (None, body),
        };
        let boxed = matches!(body, a::Type::Named(n, args) if n == "Box" && args.len() == 1);
        let inner = match body {
            a::Type::Named(_, args) if boxed => &args[0],
            _ => body,
        };
        let element = match inner {
            a::Type::Named(n, args) if n == "Witchy#Array" => args.first(),
            a::Type::Array { element, .. } => Some(element.as_ref()),
            _ => None,
        };
        if loan.is_some() { Self::check_lent_element(body, params)?; }
        if boxed && !any {
            return Err(fail("a boxed family requires an Any output"));
        }
        let ty = layouts.family_body(&i.parameters, params, body)?;
        let owns = |index: usize| {
            if index < i.any.len() { i.any[index] }
            else { params.get(index - i.any.len()).is_none_or(|(_, kind)| *kind == FamilyKind::Any) }
        };
        if ((!any && loan.is_none()) || element.is_some()) && layouts.parameters_of(ty).into_iter()
            .any(|t| matches!(t, Ty::Param { owner: IMPL, index } if owns(index as usize)))
        {
            return Err(fail("a copied associated family or array element cannot hold an owner parameter"));
        }
        let captured = name.starts_with("#return#") && body.names_lifetime();
        if !captured && (layouts.lends(ty) || matches!(ty, Ty::Borrow { .. })) {
            return Err(fail("a borrowing family output needs a lifetime origin"));
        }
        layouts.associated_argument(ty, *any || loan.is_some(), captured)?;
        let kinds = params.iter().map(|(_, k)| *k).collect();
        Ok(Family { name: name.to_string(), kinds, loan, body: ty, any: *any })
    }

    pub(super) fn instantiate(&self, types: &mut Types, mut given: Vec<Ty>, inputs: &[Ty]) -> Result<Ty> {
        if inputs.len() != self.kinds.len() {
            return Err(error(format!("wrong argument count for associated family `{}`", self.name)));
        }
        // The hidden output of a static method takes its own function
        // inputs and carries their loan origins. A public storage
        // equation has no such tie to an application.
        let captured = self.name.starts_with("#return#");
        for (&arg, &kind) in inputs.iter().zip(&self.kinds) {
            if let Some(expected) = kind.scalar() {
                if !matches!(arg, Ty::Param { .. }) && !types.constant(arg).is_some_and(|t| t.kind() == expected) {
                    return Err(error(format!("associated family needs a {expected} constant")));
                }
                continue;
            }
            if !captured && self.loan.is_none() && (types.lends(arg) || matches!(arg, Ty::Borrow { .. })) {
                return Err(error("a borrowed family argument needs a lifetime origin".into()));
            }
            types.function_argument(arg, kind == FamilyKind::Any, captured || self.loan.is_some())?;
        }
        given.extend_from_slice(inputs);
        let actual = types.substitute(self.body, IMPL, &given)?;
        let actual = if let Some(mutable) = self.loan {
            let pointee = crate::compiler::logical_body::Pointee::from_ty(actual)
                .ok_or_else(|| error("a lending family needs a referenceable element".into()))?;
            Ty::Borrow { mutable, pointee }
        } else { actual };
        types.associated_argument(actual, self.any, self.loan.is_some() || captured)?;
        Ok(actual)
    }
}
