//! Explicit value properties. Non-Copy does not imply permission to discard.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Properties {
    pub copy: bool,
    pub implicit_discard: bool,
}
