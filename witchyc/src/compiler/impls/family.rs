//! An equation over the inputs of an associated family.
use super::{IMPL, Result, Ty, Types, error};
use crate::ast::{self as a, FamilyKind};

/// The layout of an array remains symbolic while the defining impl is
/// checked. A family length is a binder index, never a trait input.
#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
enum FamilyBody {
    Value(Ty),
    Array { element: Ty, length: usize, boxed: bool },
}

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(in crate::compiler) struct Family {
    pub name: String,
    pub kinds: Vec<bool>,
    pub lengths: usize,
    body: FamilyBody,
    pub any: bool,
}

impl Family {
    pub(in crate::compiler) fn check(
        layouts: &mut Types,
        i: &a::Implements,
        name: &str,
        params: &[(String, FamilyKind)],
        body: &a::Type,
        any: &bool,
    ) -> Result<Self> {
        let fail = |message: &str| error(message.to_owned());
        // Type arguments extend the impl's rigid scope. The length
        // telescope is disjoint, even if two applications have equal
        // element types.
        let lengths = params.iter().filter(|(_, k)| *k == FamilyKind::Length).map(|(n, _)| n).collect::<Vec<_>>();
        let typed = params.iter().filter(|(_, k)| *k != FamilyKind::Length);
        let names = i.parameters.iter().cloned().chain(typed.clone().map(|(n, _)| n.clone())).collect::<Vec<_>>();
        let kinds = typed.map(|(_, k)| *k == FamilyKind::Any).collect::<Vec<_>>();
        let boxed = matches!(body,a::Type::Named(n,args) if n == "Box" && args.len() == 1);
        let inner = match body {
            a::Type::Named(_, args) if boxed => &args[0],
            _ => body,
        };
        let array = match inner {
            a::Type::Named(n, args) if args.len() == 1 => n.strip_prefix("#counted#").map(|key| (key, &args[0])),
            _ => None,
        };
        let written = array.map_or(body, |(_, elem)| elem);
        let ty = layouts.ty_in(written, IMPL, &names)?;
        let owns = |index: usize| {
            if index < i.any.len() { i.any[index] } else { kinds.get(index - i.any.len()).copied().unwrap_or(true) }
        };
        if (!any || array.is_some())
            && layouts
                .parameters_of(ty)
                .into_iter()
                .any(|t| matches!(t, Ty::Param { owner: IMPL, index } if owns(index as usize)))
        {
            return Err(fail("a copied associated family or array element cannot hold an owner parameter"));
        }
        if layouts.lends(ty) || matches!(ty, Ty::Borrow { .. }) {
            return Err(fail("a borrowing family output needs a lifetime origin"));
        }
        let body = if let Some((key, _)) = array {
            let length = lengths.iter().position(|n| *n == key).ok_or_else(|| fail("unbound family length"))?;
            if boxed && !any {
                return Err(fail("a boxed family requires an Any output"));
            }
            layouts.copy_storage(ty)?;
            layouts.associated_argument(ty, false, false)?;
            FamilyBody::Array { element: ty, length, boxed }
        } else {
            layouts.associated_argument(ty, *any, false)?;
            FamilyBody::Value(ty)
        };
        Ok(Family { name: name.to_string(), kinds, lengths: lengths.len(), body, any: *any })
    }

    pub(super) fn instantiate(
        &self,
        types: &mut Types,
        mut given: Vec<Ty>,
        inputs: &[Ty],
        lengths: &[u64],
    ) -> Result<Ty> {
        if inputs.len() != self.kinds.len() || lengths.len() != self.lengths {
            return Err(error(format!("wrong argument count for associated family `{}`", self.name)));
        }
        for (&arg, &any) in inputs.iter().zip(&self.kinds) {
            if types.lends(arg) || matches!(arg, Ty::Borrow { .. }) {
                return Err(error("a borrowed family argument needs a lifetime origin".into()));
            }
            types.function_argument(arg, any, false)?;
        }
        given.extend_from_slice(inputs);
        let actual = match self.body {
            FamilyBody::Value(ty) => types.substitute(ty, IMPL, &given)?,
            FamilyBody::Array { element, length, boxed } => {
                let element = types.substitute(element, IMPL, &given)?;
                let array = types.array(element, lengths[length])?;
                if boxed { types.boxed_value(array)? } else { array }
            }
        };
        types.associated_argument(actual, self.any, false)?;
        Ok(actual)
    }
}
