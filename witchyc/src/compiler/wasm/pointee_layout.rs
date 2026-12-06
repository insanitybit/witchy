//! Concrete layout of values reached through a heap pointer.
use super::ir::Ty;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PointeeLayout {
    pub element: Ty,
    pub element_name: String,
    pub allocation: bool,
    pub stride: u64,
    pub alignment: u64,
}
