use super::{Result, error};
use crate::compiler::{
    logical_body::{Pointee, Ty},
    semantic_types::{Aggregate, Kind, Sum, Types, byte_words},
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// The native ABI uses aligned 64-bit lanes. A sum stores its tag followed by
/// room for its largest payload. A buffer owner is one runtime handle.
pub(super) struct Layout<'a> {
    pub types: &'a Types,
    storage: RefCell<BTreeMap<Shape, Rc<Storage>>>,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Shape {
    Scalar(u8),
    Words(u32),
    Aggregate(u32),
}

pub(super) struct Cell {
    pub offset: u32,
    pub bytes: u8,
}

impl Cell {
    pub fn integer_type(&self) -> cranelift_codegen::ir::Type {
        cranelift_codegen::ir::Type::int(u16::from(self.bytes) * 8).expect("native scalar width")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Field {
    pub ty: Ty,
    pub byte_offset: u32,
    pub lane_offset: u32,
}

pub(super) struct Storage {
    pub size: u32,
    pub align: u32,
    pub cells: Vec<Cell>,
    fields: Vec<Field>,
}

impl Storage {
    fn empty() -> Self {
        Self {
            size: 0,
            align: 1,
            cells: Vec::new(),
            fields: Vec::new(),
        }
    }

    fn append(&mut self, child: &Self) -> u32 {
        let start = self.size.next_multiple_of(child.align);
        self.cells.extend(child.cells.iter().map(|c| Cell {
            offset: start + c.offset,
            bytes: c.bytes,
        }));
        self.size = start + child.size;
        self.align = self.align.max(child.align);
        start
    }
}

impl<'a> Layout<'a> {
    pub fn new(types: &'a Types) -> Self {
        Self {
            types,
            storage: Default::default(),
        }
    }

    /// Byte offsets are shared by every addressable instance of a type, including
    /// stack locals, buffer cells, borrowed fields and array/slice elements.
    pub fn storage(&self, ty: Ty) -> Result<Rc<Storage>> {
        let shape = match ty {
            Ty::Unsigned(s) => Shape::Scalar(s.layout().size),
            Ty::Bool => Shape::Scalar(1),
            Ty::Aggregate(id) => Shape::Aggregate(id),
            _ => Shape::Words(self.lanes(ty)?),
        };
        if let Some(layout) = self.storage.borrow().get(&shape) {
            return Ok(layout.clone());
        }
        let mut layout = Storage::empty();
        match shape {
            Shape::Scalar(bytes) => {
                layout.size = u32::from(bytes);
                layout.align = layout.size;
                layout.cells.push(Cell { offset: 0, bytes });
            }
            Shape::Words(n) => {
                layout.size = n * 8;
                if n != 0 {
                    layout.align = 8;
                }
                layout.cells.extend((0..n).map(|i| Cell {
                    offset: i * 8,
                    bytes: 8,
                }));
            }
            Shape::Aggregate(_) => {
                self.lanes(ty)?; // enforce the existing per-value limit before expanding fields
                let aggregate = self.aggregate(ty)?;
                if let Kind::Array(element, n) = aggregate.kind
                    && let Some(words) = byte_words(element, n.fixed().into())
                {
                    layout.size = n.fixed();
                    layout.align = 8;
                    layout.cells.extend((0..words).map(|i| Cell { offset: 8 * i, bytes: 8 }));
                } else {
                    for field in &aggregate.fields {
                        let child = self.storage(field.ty)?;
                        let lane_offset = layout.cells.len() as u32;
                        let byte_offset = layout.append(&child);
                        layout.fields.push(Field {
                            ty: field.ty,
                            byte_offset,
                            lane_offset,
                        });
                    }
                    layout.size = layout.size.next_multiple_of(layout.align);
                }
            }
        }
        let layout = Rc::new(layout);
        self.storage.borrow_mut().insert(shape, layout.clone());
        Ok(layout)
    }
}

impl Layout<'_> {
    pub fn aggregate(&self, ty: Ty) -> Result<&Aggregate> {
        self.types
            .get(ty)
            .ok_or_else(|| error("expected fixed array or record"))
    }

    /// Where a stored value has its parts, with those of each arm of a sum in turn. An arm is
    /// stored after the tag as `pack_arm` leaves it, which is as it is stored on its own.
    pub fn frozen_cells(&self, ty: Ty, base: u32, cells: &mut Vec<(usize, usize)>) -> Result<()> {
        match ty {
            Ty::Aggregate(_) => {
                let storage = self.storage(ty)?;
                for field in &storage.fields { self.frozen_cells(field.ty, base + field.byte_offset, cells)?; }
            }
            Ty::Sum(_) => {
                let payload = if self.zero_arm(ty).is_some() { base } else {
                    cells.push((base as usize, 8));
                    base + 8
                };
                for &arm in &self.sum(ty)?.arms { self.frozen_cells(arm, payload, cells)?; }
            }
            _ => cells.extend(self.storage(ty)?.cells.iter().map(|cell| ((base + cell.offset) as usize, cell.bytes as usize))),
        }
        Ok(())
    }

    /// The empty arm of a two-variant sum whose other arm is one non-null pointer.
    pub fn zero_arm(&self, ty: Ty) -> Option<u8> {
        let (empty, payload) = match self.types.sum(ty)?.arms.as_slice() {
            [Ty::Unit, payload] => (0, *payload),
            [payload, Ty::Unit] => (1, *payload),
            _ => return None,
        };
        let nonnull = match payload {
            Ty::OwnedBox(_) => true,
            Ty::Allocation(id) => self.types.element_layouts()[id as usize].direct,
            Ty::Borrow { pointee, .. } => !matches!(pointee, Pointee::Slice(_) | Pointee::Host(_) |
                Pointee::Console | Pointee::Input | Pointee::Allocator | Pointee::Param(..)),
            _ => false,
        };
        nonnull.then_some(empty)
    }

    pub fn sum(&self, ty: Ty) -> Result<&Sum> {
        self.types.sum(ty).ok_or_else(|| error("expected sum type"))
    }

    /// Used by the alias barriers and forwarding, where every argument must
    /// be independent of caller storage and carry no access to the heap.
    pub fn is_plain_data(&self, ty: Ty) -> bool {
        match ty {
            Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool => true,
            Ty::Aggregate(_) => self.types.get(ty).is_some_and(|a| match a.kind {
                Kind::Array(element, _) => self.is_plain_data(element),
                Kind::Record(_) => a.fields.iter().all(|f| self.is_plain_data(f.ty)),
            }),
            Ty::Sum(_) => self
                .types
                .sum(ty)
                .is_some_and(|s| s.arms.iter().all(|t| self.is_plain_data(*t))),
            _ => false,
        }
    }

    pub fn lanes(&self, ty: Ty) -> Result<u32> {
        let count = match ty {
            // A permission token, and a reference to one, are erased: no lanes and no bytes
            // (docs/pointer-memory.md, "Permission tokens").
            Ty::Unit | Ty::Token(..) | Ty::Borrow { pointee: Pointee::Token(..), .. } => 0,
            Ty::Input | Ty::Borrow { pointee: Pointee::Input, .. } if super::BROKERED => 1,
            Ty::Unsigned(_)
            | Ty::I64
            | Ty::F64
            | Ty::Bool
            | Ty::Console
            | Ty::Allocator
            | Ty::Allocation(_) | Ty::OwnedBox(_) | Ty::Pointer(_, _) => 1,
            Ty::Host(host) | Ty::Borrow { pointee: Pointee::Host(host), .. }
                if super::host_grant(host).is_some()
                    || (super::BROKERED && matches!(host, crate::compiler::host::Host::Socket | crate::compiler::host::Host::Group | crate::compiler::host::Host::Run))
                    || host == crate::compiler::host::Host::P384Key
                    || host == crate::compiler::host::Host::Task
                    || host == crate::compiler::host::Host::Thread => 1,
            Ty::Borrow {
                pointee: Pointee::Slice(_),
                ..
            } => 2,
            Ty::Borrow { pointee, .. }
                if !matches!(
                    pointee,
                    Pointee::Host(_)
                        | Pointee::Input
                        | Pointee::Param(..)
                ) =>
            {
                1
            }
            Ty::Aggregate(_) => match self.aggregate(ty)?.kind {
                Kind::Array(element, length) => byte_words(element, length.fixed().into())
                    .unwrap_or(self.lanes(element)? * length.fixed()),
                Kind::Record(_) => self
                    .aggregate(ty)?
                    .fields
                    .iter()
                    .try_fold(0, |n, field| -> Result<u32> {
                        Ok(n + self.lanes(field.ty)?)
                    })?,
            },
            Ty::Sum(_) if self.zero_arm(ty).is_some() => 1,
            Ty::Sum(_) => {
                let largest = self
                    .sum(ty)?
                    .arms
                    .iter()
                    .try_fold(0, |n, arm| -> Result<u32> { Ok(n.max(self.lanes(*arm)?)) })?;
                1 + largest
            }
            _ => {
                let name = self
                    .types
                    .type_name(ty)
                    .unwrap_or_else(|_| format!("{ty:?}"));
                return Err(error(format_args!(
                    "unsupported type {name}; use the Wasm target"
                )));
            }
        };
        if count > 256 {
            return Err(error("fixed storage exceeds 256 native lanes"));
        }
        Ok(count)
    }

    // A non-addressed wrapper has the same field operations as a
    // scalar pair. Keep the public layout and result masks unchanged.
    pub fn small_record(&self, ty: Ty, wrappers: bool) -> Result<bool> {
        self.scalar_fields(ty, if wrappers { 1..=2 } else { 2..=2 })
    }

    // Each field has exactly one ABI word in declaration order.
    pub fn scalar_record(&self, ty: Ty) -> Result<bool> {
        self.scalar_fields(ty, 2..=64)
    }

    fn scalar_fields(&self, ty: Ty, sizes: std::ops::RangeInclusive<usize>) -> Result<bool> {
        if !matches!(ty, Ty::Aggregate(_)) {
            return Ok(false);
        }
        let aggregate = self.aggregate(ty)?;
        Ok(matches!(aggregate.kind, Kind::Record(_))
            && sizes.contains(&aggregate.fields.len())
            && aggregate.fields.iter().all(|field| matches!(field.ty,
                Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool)))
    }

    /// Private register carrier only. Memory always retains the two source fields.
    pub fn vector_pair(&self, ty: Ty) -> Result<Option<cranelift_codegen::ir::Type>> {
        use cranelift_codegen::ir::types::{F64X2,I64X2};
        if !matches!(ty, Ty::Aggregate(_)) || !matches!(self.aggregate(ty)?.kind, Kind::Record(_)) {
            return Ok(None);
        }
        let a = self.aggregate(ty)?;
        Ok(match a.fields.as_slice() {
            [x, y] if x.ty == Ty::F64 && y.ty == Ty::F64 => Some(F64X2),
            [x, y] if x.ty == Ty::U64 && y.ty == Ty::U64 &&
                matches!((x.name.as_str(), y.name.as_str()), ("low","high") | ("first","second")) => Some(I64X2),
            _ => None,
        })
    }

    pub fn field(&self, ty: Ty, ordinal: u32) -> Result<Field> {
        self.storage(ty)?
            .fields
            .get(ordinal as usize)
            .copied()
            .ok_or_else(|| error("invalid native field projection"))
    }

    pub fn array(&self, ty: Ty, length: u32) -> Result<Ty> {
        match self.aggregate(ty)?.kind {
            Kind::Array(element, count) if count.fixed() == length => Ok(element),
            _ => Err(error("expected fixed array")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Layout, Ty, Types};
    use crate::compiler::scalar::Scalar;

    #[test]
    fn storage_packs_nested_elements_and_aligns_fields_independently_of_abi_lanes() {
        let mut types = Types::default();
        let bytes = types.array(Ty::Unsigned(Scalar::U8), 3).unwrap();
        let record = types
            .anonymous(vec![
                ("a".into(), Ty::Bool),
                ("b".into(), Ty::Unsigned(Scalar::U16)),
                ("c".into(), bytes),
                ("d".into(), Ty::Unsigned(Scalar::U32)),
            ])
            .unwrap();
        let array = types.array(record, 2).unwrap();
        let layout = Layout::new(&types);
        let stored = layout.storage(record).unwrap();
        assert_eq!((stored.size, stored.align), (12, 4));
        assert_eq!(
            stored
                .fields
                .iter()
                .map(|f| f.byte_offset)
                .collect::<Vec<_>>(),
            [0, 2, 4, 8]
        );
        assert_eq!(layout.storage(array).unwrap().size, 24);
        assert_eq!(layout.lanes(array).unwrap(), 12);
    }
}
