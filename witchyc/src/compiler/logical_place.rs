//! One typed place retains root identity separately from physical/flat projections.
use super::logical_body::{Expr, Ty, Value};

#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) struct Place {
    pub root: u32,
    pub identity: u32,
    pub root_ty: Ty,
    pub ty: Ty,
    pub pointer: bool,
    pub mutable: bool,
    pub projections: Vec<Projection>,
}
#[derive(Clone, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum Projection {
    Field { ordinal: u32 },
    Index { value: Expr, site: u32, length: super::logical_body::Extent },
}

impl Place {
    pub(super) fn first_effectful_index(&self) -> Option<usize> {
        self.projections.iter().position(|p| !p.quiet())
    }
}

impl Projection {
    /// A quiet index cannot write or call. Arithmetic may trap, in which
    /// case the projected value is never used.
    fn quiet(&self) -> bool {
        fn quiet(e: &Expr) -> bool {
            match &e.kind {
                Value::Unit | Value::U64(_) | Value::Bool(_) => true,
                Value::ReadPlace(place) => place.first_effectful_index().is_none(),
                Value::Binary(_, _, left, right) => quiet(left) && quiet(right),
                Value::Not(inner) | Value::Widen(inner) => quiet(inner),
                _ => false,
            }
        }
        match self {
            Self::Field { .. } => true,
            Self::Index { value, .. } => quiet(value),
        }
    }

    /// An array element is known before the layout has numbered fields.
    pub(super) fn result_type(&self, base: &super::semantic_types::Aggregate) -> Ty {
        match self {
            Self::Field { ordinal } => base.fields[*ordinal as usize].ty,
            Self::Index { .. } => {
                let super::semantic_types::Kind::Array(element, _) = base.kind else {
                    unreachable!("index projection into a non-array")
                };
                element
            }
        }
    }
}
