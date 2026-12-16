//! One typed place retains root identity separately from physical/flat projections.
use super::logical_body::{Expr, Ty};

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
    Index { value: Expr, site: u32, length: u32 },
}
