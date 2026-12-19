//! One descriptor drives concrete aggregate typing, ABI shapes and frame storage.
//! Record ownership follows one field spine; physical cells never grant Copy.
use super::ir::Ty;
use crate::{compiler::semantic_types::MOST_SLOTS, diagnostic::Diagnostic};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message: impl Into<std::borrow::Cow<'static, str>>) -> Diagnostic {
    Diagnostic::new("W0403", 0..0, message)
}
/// The most record, array, sum and pointee layouts one program may lay out, counted together.
/// Nothing is sized by it: type ids are `u32` in every table, receipt and proof name, and no
/// encoding packs one into fewer bits. It bounds the compiler's work only (the tables are
/// searched linearly), as the other program size limits do (docs/decisions.md, 2026-11-22).
pub(super) const MAX_DESCRIPTORS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Record(String),
    Array(Ty, u32),
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Field {
    pub name: String,
    pub ty: Ty,
    pub slot: u32,
    pub byte_offset: u64,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Aggregate {
    pub kind: Kind,
    pub fields: Vec<Field>,
    pub flat: Vec<Ty>,
    pub size: u64,
    pub alignment: u64,
    /// A view carries a loan and can be materialized in an addressable stack frame.
    pub view: bool,
}
#[derive(Default, Debug, Clone, PartialEq)]
pub(super) struct Layouts {
    pub aggregates: Vec<Aggregate>,
    sums: Vec<super::sum::Sum>,
    console_used: bool,
    input_used: bool,
    allocator_used: bool,
    heap_operations: bool,
    pub allocation_operations: bool,
    pub position_ids: bool,
    element_layouts: Vec<super::pointee_layout::PointeeLayout>,
    /// Each slice type's element and its stride in bytes (docs/design-slices.md).
    slices: Vec<(Ty, u64)>,
    pub static_text: bool,
    templates: Option<String>,
    traits: HashMap<Ty, crate::compiler::properties::Properties>,
}
impl Layouts {
    pub fn initialize(&mut self, types: &crate::compiler::semantic_types::Types) {
        let templates = types.generic_records().map(|(name, parameters, owner)| {
            let parameters = parameters.iter().map(|parameter| format!(r#""{parameter}""#)).collect::<Vec<_>>().join(",");
            let validation = if owner { "structural-owning-template" } else { "structural-copyable-template" };
            format!(r#"{{"name":"{name}","parameters":[{parameters}],"validation":"{validation}"}}"#)
        }).collect::<Vec<_>>();
        self.templates = (!templates.is_empty()).then(|| format!("[{}]", templates.join(",")));
    }
    /// Whether the emitted program holds the input grant.
    pub fn input(&mut self, used: bool) { self.input_used = used; }
    pub fn output(&mut self, used: bool) { self.console_used = used; }
    /// Whether the emitted program holds an allocator, and whether it uses the heap at all.
    pub fn heap(&mut self, allocator: bool, heap: bool) { self.allocator_used = allocator; self.heap_operations = heap; }
    pub fn remember(&mut self, ty: Ty, properties: crate::compiler::properties::Properties) {
        self.traits.entry(ty).or_insert(properties);
    }
    /// The slice type of these elements: `&[T]` is the address of the first and the count.
    pub fn slice(&mut self, element: Ty) -> Result<Ty> {
        if let Some(i) = self.slices.iter().position(|(e, _)| *e == element) { return Ok(Ty::Slice(i as u32)); }
        let (size, alignment) = self.storage(element)?;
        let stride = size.checked_add(alignment - 1).ok_or_else(|| error("layout overflow"))? / alignment * alignment;
        self.slices.push((element, stride));
        Ok(Ty::Slice(self.slices.len() as u32 - 1))
    }
    /// Room for one more type. The count is of the whole program, the library files it imports
    /// included, and of every type argument list a generic type is used with; it has no one
    /// place in the source, so the message says so and gives the numbers.
    fn room(&self) -> Result<()> {
        let (records, sums, element_layouts) = (self.aggregates.len(), self.sums.len(), self.element_layouts.len());
        if records + sums + element_layouts < MAX_DESCRIPTORS { return Ok(()); }
        Err(error(format!("the whole program lays out more than {MAX_DESCRIPTORS} types ({records} records and arrays, {sums} sum types, {element_layouts} pointee layouts, counting each imported file's and each type argument list a generic type is given): this is a limit on the compiler's work, not on one file; use fewer distinct instances of generic types, or split the program")))
    }
    pub fn slice_element(&self, id: u32) -> (Ty, u64) { self.slices[id as usize] }
    pub fn reserve_pointee(&mut self, element_name: String, allocation: bool) -> Result<u32> {
        self.room()?;
        let index = self.element_layouts.len() as u32;
        self.element_layouts.push(super::pointee_layout::PointeeLayout { element: Ty::Unit, element_name, allocation, stride: 0, alignment: 1 });
        Ok(index)
    }
    pub fn finish_pointee(&mut self, index: u32, element: Ty) -> Result<()> {
        // A `&mut` is one word that is moved: it has no second holder to be copied to.
        let moved = self.supported_linear(element) || matches!(element, Ty::Borrow { mutable: true, .. });
        if !(self.properties(element).copy || moved) || matches!(element, Ty::Tag) {
            return Err(error("pointees require concrete storage: Copy values or one owner"));
        }
        let (stride, alignment) = self.storage(element)?;
        if stride == 0 && !self.element_layouts[index as usize].allocation {
            return Err(error("non-allocation pointees require nonzero storage size"));
        }
        if alignment > 8 { return Err(error("pointee alignment exceeds 8")); }
        let entry = &mut self.element_layouts[index as usize];
        (entry.element, entry.stride, entry.alignment) = (element, stride, alignment);
        Ok(())
    }
    /// A type that is moved and never ended by doing nothing, though no field of it is: its
    /// own `discard` makes it so (semantic_types.rs, `properties`).
    fn owner_by_discard(&self, ty: Ty) -> bool { self.traits.get(&ty).is_some_and(|p| !p.copy && !p.implicit_discard) }
    pub fn supported_linear(&self, ty: Ty) -> bool {
        match ty {
            // A task must be closed: it holds its memory, and may hold owners that are paused.
            Ty::Allocation(_) | Ty::OwnedBox | Ty::Host(crate::compiler::host::Host::File(crate::compiler::host::Right::Write) | crate::compiler::host::Host::Task | crate::compiler::host::Host::Thread | crate::compiler::host::Host::P384Key) => true,
            // One with a `discard` of its own is an owner whatever it holds, numbers alone too.
            // One that is moved though every field is copied: `GhostToken` and `GhostCell`, which
            // the semantic types keep from being copied (`Types::unique`).
            Ty::Aggregate(_) => self.owner_field(ty).is_some() || self.owner_by_discard(ty)
                // So is an array of `&mut`, or of records that hold one.
                || (!self.properties(ty).copy && self.get(ty).is_some()),
            // Or one that is moved for the `&mut` in it (`Option<&mut T>`).
            Ty::Sum(index) => self.sums[index as usize].arms.iter().any(|ty| self.supported_linear(*ty) || matches!(ty, Ty::Borrow { mutable: true, .. })) || self.owner_by_discard(ty),
            _ => false,
        }
    }
    pub fn pointee_layouts_receipt(&self) -> Option<String> {
        if self.element_layouts.is_empty() { return None; }
        let entries = self.element_layouts.iter().enumerate().map(|(id, buffer)| {
            let name = if buffer.allocation { "Allocation" } else { "Pointee" };
            format!("{{\"id\":{id},\"name\":\"{name}<{}>\",\"ownership\":\"linear\",\"carrier\":\"i64\",\"frame_storage\":true,\"element\":\"{}\",\"element_stride\":{},\"element_alignment\":{}}}",
                buffer.element_name, buffer.element_name, buffer.stride, buffer.alignment)
        }).collect::<Vec<_>>().join(",");
        Some(format!("[{entries}]"))
    }
    fn nonzero_word(&self, ty: Ty) -> Option<Ty> {
        match ty {
            Ty::Allocation(_) | Ty::OwnedBox => Some(ty),
            Ty::Borrow { pointee, .. } if !matches!(pointee,
                super::borrow::Pointee::Slice(_) | super::borrow::Pointee::Host(_) |
                super::borrow::Pointee::Console | super::borrow::Pointee::Input |
                super::borrow::Pointee::Allocator) => Some(ty),
            Ty::Aggregate(_) => {
                let [field] = self.get(ty)?.fields.as_slice() else { return None };
                self.nonzero_word(field.ty)
            }
            _ => None,
        }
    }
    /// One tag, then each variant's own carriers side by side.
    /// A record's or sum's place among the layouts, taken before what it holds is laid out: a
    /// type that reaches itself through a reference (`Node<'a>` holding `Option<&'a Node<'a>>`)
    /// names its own layout in a field. The layout is written there when it is known
    /// (`aggregate_into`, `sum_layout_into`).
    pub fn reserve_aggregate(&mut self) -> Result<Ty> {
        self.room()?;
        self.aggregates.push(Aggregate { kind: Kind::Record(String::new()), fields: Vec::new(), flat: Vec::new(), size: 0, alignment: 1, view: false });
        Ok(Ty::Aggregate(self.aggregates.len() as u32 - 1))
    }
    pub fn reserve_sum(&mut self) -> Result<Ty> {
        self.room()?;
        self.sums.push(super::sum::Sum { name: String::new(), arms: Vec::new(), names: Vec::new(), starts: Vec::new(), counts: Vec::new(), carriers: Vec::new(), stored: None, arm_offsets: Vec::new(), zero_arm: None });
        Ok(Ty::Sum(self.sums.len() as u32 - 1))
    }
    fn place_sum(&mut self, into: Option<u32>, sum: super::sum::Sum) -> Ty {
        match into {
            Some(index) => { self.sums[index as usize] = sum; Ty::Sum(index) }
            None => { self.sums.push(sum); Ty::Sum(self.sums.len() as u32 - 1) }
        }
    }
    pub fn sum_layout_into(&mut self, name: String, arms: Vec<Ty>, names: Vec<String>, into: Option<u32>) -> Result<Ty> {
        if arms.iter().any(|ty| matches!(ty, Ty::Tag)) {
            return Err(error("a variant cannot hold a tag"));
        }
        if arms.iter().any(|ty| { let p = self.properties(*ty); !p.copy && !p.implicit_discard && !self.supported_linear(*ty) }) {
            return Err(error("unsupported nondiscardable Result payload"));
        }
        if into.is_none() && let Some(index) = self.sums.iter().position(|sum| sum.arms == arms && sum.names == names && sum.name == name) { return Ok(Ty::Sum(index as u32)); }
        if into.is_none() { self.room()?; }
        if let [left, right] = arms.as_slice() {
            let eligible = match (*left, *right) {
                (Ty::Unit, payload) => self.nonzero_word(payload).map(|word| (0, word)),
                (payload, Ty::Unit) => self.nonzero_word(payload).map(|word| (1, word)),
                _ => None,
            };
            if let Some((zero, word)) = eligible {
                // Sums carrying a loan remain register values. For an owning pointer
                // use its target storage width, independently of its register width.
                let stored = self.storage(word).ok().map(|(size, align)| (vec![0], size, align));
                let counts = arms.iter().map(|arm| u32::from(*arm != Ty::Unit)).collect();
                return Ok(self.place_sum(into, super::sum::Sum {
                    name, arms, names, starts: vec![0, 0], counts, carriers: vec![word],
                    stored, arm_offsets: vec![0, 0], zero_arm: Some(zero),
                }));
            }
        }
        let mut carriers = vec![Ty::Tag];
        let (mut starts, mut counts) = (Vec::new(), Vec::new());
        for arm in &arms {
            let flat = self.flat(*arm);
            starts.push(carriers.len() as u32);
            counts.push(flat.len() as u32);
            carriers.extend(flat);
        }
        if carriers.len() > MOST_SLOTS { return Err(error("a sum value exceeds 256 private carriers including its tag")); }
        // In memory: the tag, then each variant's value laid out as its own type, all of them in
        // the one space after the tag: a value holds one variant, so they share it. Writes of
        // a variant's cells are conditional on the tag (`guards`), so one never overwrites another.
        let mut stored = Some((vec![0u64], 4u64, 4u64));
        let mut arm_offsets = Vec::new();
        for arm in &arms {
            let Some((offsets, size, alignment)) = &mut stored else { break };
            if *arm == Ty::Unit { arm_offsets.push(4); continue; }
            let (Ok((bytes, align)), Ok(cells)) = (self.storage(*arm), self.cells(*arm)) else { stored = None; break };
            *alignment = (*alignment).max(align);
            let offset = 4u64.div_ceil(align) * align;
            arm_offsets.push(offset);
            offsets.extend(cells.iter().map(|cell| offset + cell.byte_offset));
            *size = (*size).max(offset + bytes);
        }
        if let Some((offsets, size, alignment)) = &mut stored {
            debug_assert_eq!(offsets.len(), carriers.len());
            *size = size.div_ceil(*alignment) * *alignment;
        }
        Ok(self.place_sum(into, super::sum::Sum { name, arms, names, starts, counts, carriers, stored, arm_offsets, zero_arm: None }))
    }
    /// For each carrier slot of a value of `ty`: the (tag slot, tag) pairs that must all hold for
    /// the slot to be part of the value. A slot of a variant is live only while its sum's tag
    /// says that variant, at every level of nesting. Stored variants share bytes, so a cell is
    /// written to memory only when it is live.
    pub fn guards(&self, ty: Ty) -> Vec<Vec<(u32, u8)>> {
        let mut out = vec![Vec::new(); self.flat(ty).len()];
        self.guards_into(ty, 0, &[], &mut out, 0);
        out
    }
    fn guards_into(&self, ty: Ty, base: u32, outer: &[(u32, u8)], out: &mut [Vec<(u32, u8)>], depth: usize) {
        if depth > 64 { return; }
        if let Some(layout) = self.get(ty) {
            for field in &layout.fields { self.guards_into(field.ty, base + field.slot, outer, out, depth + 1); }
        } else if let Some(sum) = self.sum(ty) {
            out[base as usize] = outer.to_vec();
            // Only variants that share bytes with another need a condition.
            let shared = sum.counts.iter().filter(|count| **count > 0).count() >= 2;
            for (tag, arm) in sum.arms.iter().enumerate() {
                let mut inner = outer.to_vec();
                if shared { inner.push((base, tag as u8)); }
                self.guards_into(*arm, base + sum.starts[tag], &inner, out, depth + 1);
            }
        } else {
            for slot in base..base + self.flat(ty).len() as u32 { out[slot as usize] = outer.to_vec(); }
        }
    }
    pub fn sum(&self, ty: Ty) -> Option<&super::sum::Sum> {
        if let Ty::Sum(index) = ty { self.sums.get(index as usize) } else { None }
    }
    pub fn sums_receipt(&self) -> Option<String> {
        if self.sums.is_empty() { return None; }
        let entries = self.sums.iter().enumerate().map(|(id, sum)| {
            let variants = sum.names.iter().enumerate().map(|(tag, name)| {
                format!("{{\"name\":\"{name}\",\"tag\":{tag},\"type\":\"{:?}\",\"carrier_start\":{},\"carrier_count\":{}}}",
                    sum.arms[tag], sum.starts[tag], sum.counts[tag])
            }).collect::<Vec<_>>().join(",");
            let properties = self.properties(Ty::Sum(id as u32));
            let ownership = if properties.copy { "copyable" } else if properties.implicit_discard { "affine" } else { "linear" };
            let kind = if sum.names == ["Ok", "Err"] { "Result" } else { "Sum" };
            // In locals a sum is carriers; in a buffer or behind a reference it has the stored layout, when it has one.
            let storage = match &sum.stored { Some((_, size, alignment)) => format!("true,\"storage_bytes\":{size},\"alignment\":{alignment}"), None => "false".into() };
            // Key order as documented (docs/wasm-results.md): representation, storage, then how the variant is told.
            let (representation, tag) = match sum.zero_arm {
                Some(zero) => ("zero-niche", format!("\"zero_variant\":{zero}")),
                None => ("private-registers", "\"tag_carrier\":\"i32\",\"tag_slot\":0".into()),
            };
            format!("{{\"id\":{id},\"kind\":\"{kind}\",\"representation\":\"{representation}\",\"storage\":{storage},{tag},\"carrier_count\":{},\"variants\":[{variants}],\"ownership\":\"{ownership}\",\"implicit_discard\":{}}}", sum.carriers.len(), properties.implicit_discard)
        }).collect::<Vec<_>>().join(",");
        Some(format!("[{entries}]"))
    }
    /// Template coverage is separate from the concrete layouts in `write_receipt`.
    /// No layout is manufactured for an unused generic record.
    pub fn templates_receipt(&self) -> Option<String> { self.templates.clone() }
    pub fn aggregate_into(&mut self, kind: Kind, fields: Vec<(String, Ty)>, into: Option<u32>) -> Result<Ty> {
        // A record has at most 32 fields and an array 256 elements.
        let most = if matches!(kind, Kind::Array(..)) { 256 } else { 32 };
        if fields.is_empty() || fields.len() > most {
            return Err(error("aggregate shape limit"));
        }
        if into.is_none() { self.room()?; }
        let (mut offset, mut alignment) = (0u64, 1u64);
        let mut output: Vec<Field> = Vec::with_capacity(fields.len());
        let mut flat = Vec::with_capacity(fields.len());
        // The type checker gives array fields consecutive numeric names and
        // a common type. Verify that shape and flatten the element once.
        let array = match kind {
            Kind::Array(element, count) => {
                if count as usize != fields.len() { return Err(error("aggregate shape limit")); }
                Some(element)
            }
            Kind::Record(_) => None,
        };
        let mut element_words = None;
        let mut view = false;
        for (name, ty) in fields {
            // A capability is affine but owns no storage: a record may carry it, and is not Copy.
            let capability = matches!(ty, Ty::Console | Ty::Input | Ty::Allocator | Ty::Host(_));
            // A `&mut` field is a pointer, moved with its record (stage 5).
            if !self.properties(ty).copy && !capability && !matches!(ty, Ty::Borrow { .. }) {
                // An array's element may be moved, never an owner: a record that holds a `&mut`.
                let element = !matches!(kind, Kind::Record(_));
                if element && !self.properties(ty).implicit_discard || !self.supported_linear(ty) {
                    return Err(error("aggregate owner fields require one supported record spine"));
                }
            }
            if capability && !matches!(kind, Kind::Record(_)) { return Err(error("a capability sits in a named record, not an array or anonymous record")); }
            // A unit field is an erased permission token in a tuple: no bytes, no slots. The
            // lowering refuses every other unit field before this (concrete.rs `shape`).
            let erased = ty == Ty::Unit && matches!(kind, Kind::Record(_));
            let invalid = match array {
                Some(element) => element != ty || name.parse::<usize>() != Ok(output.len()),
                // A record has at most 32 fields. Compare the names already stored.
                None => output.iter().any(|field| field.name == name),
            };
            if (matches!(ty, Ty::Unit | Ty::Tag) && !erased) || invalid {
                return Err(error("unit or duplicate aggregate field"));
            }
            if erased {
                output.push(Field { name, ty, slot: flat.len() as u32, byte_offset: offset });
                continue;
            }
            // References inside addressable views use wasm32 words in the frame.
            let inner = self.get(ty).filter(|inner| inner.view).map(|inner| (inner.size, inner.alignment));
            let reference = matches!(ty, Ty::Borrow { .. });
            view |= reference || inner.is_some();
            let slice = matches!(ty, Ty::Borrow { pointee: super::borrow::Pointee::Slice(_), .. });
            let (size, align) = if slice { (8, 4) } else if reference { (4, 4) } else if let Some(extent) = inner { extent } else { self.storage(ty)? };
            alignment = alignment.max(align);
            offset = offset
                .checked_add(align - 1)
                .ok_or_else(|| error("layout overflow"))?
                / align
                * align;
            let slot = flat.len() as u32;
            if array.is_some() {
                flat.extend_from_slice(element_words.get_or_insert_with(|| self.flat(ty)));
            } else {
                flat.extend(self.flat(ty));
            }
            if flat.len() > MOST_SLOTS {
                return Err(error(crate::compiler::semantic_types::SLOTS));
            }
            output.push(Field {
                name,
                ty,
                slot,
                byte_offset: offset,
            });
            offset = offset
                .checked_add(size)
                .ok_or_else(|| error("layout overflow"))?;
        }
        let size = offset
            .checked_add(alignment - 1)
            .ok_or_else(|| error("layout overflow"))?
            / alignment
            * alignment;
        let made = Aggregate { kind, fields: output, flat, size, alignment, view };
        Ok(match into {
            Some(index) => { self.aggregates[index as usize] = made; Ty::Aggregate(index) }
            None => { self.aggregates.push(made); Ty::Aggregate(self.aggregates.len() as u32 - 1) }
        })
    }
    pub fn get(&self, ty: Ty) -> Option<&Aggregate> {
        if let Ty::Aggregate(index) = ty {
            self.aggregates.get(index as usize)
        } else {
            None
        }
    }
    pub fn flat(&self, ty: Ty) -> Vec<Ty> {
        match ty {
            Ty::Unit => vec![],
            Ty::Aggregate(index) => self.aggregates[index as usize].flat.clone(),
            Ty::Sum(index) => self.sums[index as usize].carriers.clone(),
            // `&[T]`: a reference to the first element, then how many there are.
            Ty::Borrow { mutable, pointee: super::borrow::Pointee::Slice(i) } => {
                let element = self.slices[i as usize].0;
                // For &[&T] this word addresses the first reference slot.
                let first = super::borrow::Pointee::from_ty(element).unwrap_or(super::borrow::Pointee::Unsigned(crate::compiler::scalar::Scalar::U32));
                vec![Ty::Borrow { mutable, pointee: first }, Ty::Unsigned(crate::compiler::scalar::Scalar::U32)]
            }
            _ => vec![ty],
        }
    }
    /// Append directly to the checker's JSON. Large arrays can contribute
    /// many fields, each with its own slot and byte offset.
    pub fn write_receipt(&self, out: &mut String) {
        use std::fmt::Write;
        out.push('[');
        for (index, layout) in self.aggregates.iter().enumerate() {
            if index != 0 { out.push(','); }
            write!(out, "{{\"id\":{index},\"kind\":\"").unwrap();
            match &layout.kind {
                Kind::Record(name) => write!(out, "record:{name}"),
                Kind::Array(_, count) => write!(out, "array:{count}"),
            }.unwrap();
            write!(out, "\",\"storage_bytes\":{},\"alignment\":{},\"fields\":[", layout.size, layout.alignment).unwrap();
            for (i, field) in layout.fields.iter().enumerate() {
                if i != 0 { out.push(','); }
                write!(out, "{{\"name\":\"{}\",\"type\":\"{:?}\",\"slot\":{},\"byte_offset\":{}}}",
                    field.name, field.ty, field.slot, field.byte_offset).unwrap();
            }
            out.push(']');
            let mut owners = layout.fields.iter().filter(|field| !self.properties(field.ty).copy);
            if let Some(first) = owners.next() {
                out.push_str(",\"ownership\":\"linear\",\"implicit_discard\":false,\"owner_fields\":[");
                write!(out, "\"{}\"", first.name).unwrap();
                for field in owners { write!(out, ",\"{}\"", field.name).unwrap(); }
                out.push(']');
            }
            out.push('}');
        }
        out.push(']');
    }
    /// Bounded leaf traversal preserves nested/trailing padding through field
    /// byte offsets; it never infers storage by packing flattened registers.
    pub fn cells(&self, root: Ty) -> Result<Vec<super::cell::Cell>> {
        let mut pending = vec![(root, 0u32, 0u64)];
        let mut cells = Vec::new();
        let mut visits = 0;
        while let Some((ty, slot, byte_offset)) = pending.pop() {
            visits += 1;
            if visits > 4096 { return Err(error("initialized-cell traversal limit")); }
            if ty == Ty::Unit { continue; }
            if let Some(layout) = self.get(ty) {
                for field in layout.fields.iter().rev() {
                    pending.push((field.ty, slot + field.slot, byte_offset.checked_add(field.byte_offset)
                        .ok_or_else(|| error("cell offset overflow"))?));
                }
            } else if let Some(sum) = self.sum(ty) {
                let (offsets, ..) = sum.stored.as_ref().ok_or_else(|| error("a sum that holds a reference has no stored form"))?;
                for (index, carrier) in sum.carriers.iter().enumerate().rev() {
                    pending.push((*carrier, slot + index as u32, byte_offset.checked_add(offsets[index])
                        .ok_or_else(|| error("cell offset overflow"))?));
                }
            } else if let Ty::Borrow { pointee: super::borrow::Pointee::Slice(_), .. } = ty {
                // The length occupies the second wasm32 word and zero-extends on load.
                let words = self.flat(ty);
                if cells.len() + 2 > 256 { return Err(error("at most 256 initialized cells")); }
                cells.push(super::cell::Cell { slot, ty: words[0], byte_offset });
                cells.push(super::cell::Cell { slot: slot + 1, ty: words[1], byte_offset: byte_offset.checked_add(4).ok_or_else(|| error("cell offset overflow"))? });
            } else if matches!(ty, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool | Ty::Console | Ty::Input | Ty::Allocator | Ty::Host(_) | Ty::Allocation(_) | Ty::OwnedBox | Ty::Tag | Ty::Borrow { .. }) {
                if cells.len() >= 256 { return Err(error("at most 256 initialized cells")); }
                cells.push(super::cell::Cell { slot, ty, byte_offset });
            } else { return Err(error("initialized cells require copyable or singly owned storage")); }
        }
        Ok(cells)
    }
    pub fn properties(&self, ty: Ty) -> crate::compiler::properties::Properties {
        self.traits.get(&ty).copied().unwrap_or_else(|| {
            // Tag is private physical padding, never a semantic/source type.
            if ty==Ty::Tag { crate::compiler::properties::Properties{copy:true,implicit_discard:true} }
            else { panic!("concrete descriptor missing semantic properties") }
        })
    }
    pub fn owner_field(&self, ty: Ty) -> Option<&Field> {
        let layout = self.get(ty)?;
        if !matches!(layout.kind, Kind::Record(_)) { return None; }
        layout.fields.iter().find(|field| !self.properties(field.ty).copy)
    }
    pub fn element_layouts(&self) -> &[super::pointee_layout::PointeeLayout] { &self.element_layouts }
    pub fn uses_heap(&self) -> bool { self.allocator_used || self.heap_operations }
    pub fn capabilities_receipt(&self) -> Option<String> {
        let mut entries = Vec::new();
        for (used, ty, name, entry) in [(self.console_used, Ty::Console, "Console<Write>", "main-output-grant"),
            (self.input_used, Ty::Input, "Console<Read>", "main-input-grant"),
            (self.allocator_used, Ty::Allocator, "Allocator", "main-allocator-grant")] {
            if used {
                let (bytes, alignment) = self.storage(ty).expect("opaque capability frame representation");
                let carrier = if ty == Ty::Input { "i64" } else { "i32" };
                entries.push(format!("{{\"name\":\"{name}\",\"ownership\":\"affine\",\"carrier\":\"{carrier}\",\"frame_bytes\":{bytes},\"frame_alignment\":{alignment},\"record_storage\":false,\"entry\":\"{entry}\"}}"));
            }
        }
        if entries.is_empty() { None } else { Some(format!("[{}]", entries.join(","))) }
    }
    pub fn storage(&self, ty: Ty) -> Result<(u64, u64)> {
        Ok(match ty {
            Ty::Unsigned(s) => {
                let l = s.layout();
                (l.size as u64, l.alignment as u64)
            }
            Ty::I64 | Ty::F64 => (8, 8),
            Ty::Bool => (1, 1),
            Ty::Console | Ty::Allocator => (4, 4),
            Ty::Input | Ty::Host(_) => (8, 8),
            Ty::Allocation(_) | Ty::OwnedBox => (4, 4),
            Ty::Unit => (0, 1),
            Ty::Tag => (4, 4),
            Ty::Sum(i) => {
                let (_, size, alignment) = self.sums[i as usize].stored.as_ref().ok_or_else(|| error("a sum that holds a reference has no stored form"))?;
                (*size, *alignment)
            }
            // A stored reference (`Vec<&T>`, stage 5): an address, or an address and a count.
            Ty::Borrow { pointee: super::borrow::Pointee::Slice(_), .. } => (8, 4),
            Ty::Borrow { .. } => (4, 4),
            Ty::Slice(_) => return Err(error("a slice `[T]` has no size of its own: it is used behind `&`")),
            Ty::Aggregate(i) => {
                let a = &self.aggregates[i as usize];
                // A view is stored only where a shared reference to it needs an address
                // (docs/design-references-to-views.md); the checker keeps it out of heap cells.
                (a.size, a.alignment)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::scalar::Scalar;
    use crate::ast::Type;
    use super::super::concrete::test_layouts;
    fn named(n:&str)->Type {Type::Named(n.into(),vec![])}
    fn result(a:Type,b:Type)->Type {Type::Named("Result".into(),vec![a,b])}
    fn allocation(t:Type)->Type {Type::Named("Allocation".into(),vec![t])}
    #[test]
    fn stored_variants_share_the_bytes_after_the_tag_and_writes_are_guarded_by_it() {
        let (layouts,t)=test_layouts("",&[result(named("U64"),named("U64")),result(named("U8"),named("U64")),result(Type::Unit,named("U64"))]).unwrap();
        // Tag, padding to 8, one U64 for whichever variant it is: 16 bytes, not 24.
        assert_eq!(layouts.storage(t[0]).unwrap(),(16,8));
        let cells=layouts.cells(t[0]).unwrap();
        assert_eq!(cells.iter().map(|c|c.byte_offset).collect::<Vec<_>>(),vec![0,8,8]);
        assert_eq!(layouts.guards(t[0]),vec![vec![],vec![(0,0)],vec![(0,1)]]);
        // A U8 variant sits right after the tag; the U64 one at 8; the value is 16 bytes.
        assert_eq!(layouts.cells(t[1]).unwrap().iter().map(|c|c.byte_offset).collect::<Vec<_>>(),vec![0,4,8]);
        assert_eq!(layouts.storage(t[1]).unwrap(),(16,8));
        // One variant with a value shares with nothing: no condition on its write.
        assert_eq!(layouts.guards(t[2]),vec![vec![],vec![]]);
    }
    #[test]
    fn a_sum_is_stored_as_its_tag_and_carriers_and_unit_has_no_payload_carrier() {
        let (layouts,t)=test_layouts("",&[result(Type::Unit,Type::Unit),result(Type::Unit,named("U64")),result(named("U64"),Type::Unit)]).unwrap();
        assert_eq!(layouts.flat(t[0]),vec![Ty::Tag]);
        assert_eq!(layouts.sum(t[0]).unwrap().starts,[1,1]);
        assert_eq!(layouts.sum(t[0]).unwrap().counts,[0,0]);
        assert_eq!(layouts.sum(t[1]).unwrap().starts,[1,1]);
        assert_eq!(layouts.sum(t[1]).unwrap().counts,[0,1]);
        assert_eq!(layouts.sum(t[2]).unwrap().starts,[1,2]);
        assert_eq!(layouts.sum(t[2]).unwrap().counts,[1,0]);
        assert_eq!(layouts.storage(t[0]).unwrap(),(4,4));
        assert_eq!(layouts.storage(t[1]).unwrap(),(16,8));
        let cells=layouts.cells(t[1]).unwrap();
        assert_eq!(cells.iter().map(|c|(c.slot,c.ty,c.byte_offset)).collect::<Vec<_>>(),vec![(0,Ty::Tag,0),(1,Ty::U64,8)]);
    }
    #[test]
    fn array_fields_keep_their_element_type_order_and_stride() {
        let pair = Type::Named("Pair".into(), vec![named("U16")]);
        let array = |element, length| Type::Array {element: Box::new(element), length};
        let (mut layouts, ids) = test_layouts(
            "type Pair<T>:\n    lo: U8\n    hi: T\n",
            &[array(pair.clone(), 2), pair.clone(), array(pair.clone(), 2), array(pair, 3),
              array(named("U8"), 2), named("U8"), named("U16")],
        ).unwrap();
        let [two, element, again, three, bytes, u8_ty, u16_ty] = ids[..] else { unreachable!() };
        assert_eq!(two, again);
        assert_ne!(two, three);
        assert_ne!(two, bytes);
        assert_eq!(layouts.storage(two).unwrap(), (8, 2));
        assert_eq!(layouts.flat(two), [u8_ty, u16_ty, u8_ty, u16_ty]);
        let fields = &layouts.get(two).unwrap().fields;
        assert_eq!(fields.iter().map(|f| (f.name.as_str(), f.ty, f.slot, f.byte_offset)).collect::<Vec<_>>(),
                   [("0", element, 0, 0), ("1", element, 2, 4)]);
        let kind = Kind::Array(element, 2);
        for invalid in [
            vec![("0".into(), element)],
            vec![("0".into(), element), ("1".into(), u8_ty)],
            vec![("0".into(), element), ("0".into(), element)],
            vec![("1".into(), element), ("0".into(), element)],
        ] {
            assert!(layouts.aggregate_into(kind.clone(), invalid, None).is_err());
        }
        let wrong = Kind::Array(Ty::Aggregate(u32::MAX), 1);
        assert!(layouts.aggregate_into(wrong, vec![("0".into(), u8_ty)], None).is_err());
        let repeated = vec![("x".into(), u8_ty), ("x".into(), u16_ty)];
        assert!(layouts.aggregate_into(Kind::Record("Bad".into()), repeated, None).is_err());
    }
    #[test]
    fn combined_descriptor_cap_is_enforced_by_both_interners() {
        // 1024 arrays and enough records to leave room for exactly one more type.
        let mut requests=Vec::new();
        for s in Scalar::ALL {for n in 1..=256 {requests.push(Type::Array{element:Box::new(named(s.layout().name)),length:n});}}
        let records=|n:usize|(0..n).map(|i|format!("type R{i}:\n    v: U8\n")).collect::<String>();
        let source=records(MAX_DESCRIPTORS-requests.len()-1);
        let first=result(named("U8"),named("U64"));
        requests.push(first);
        test_layouts(&source,&requests).unwrap();
        requests.push(result(named("Bool"),named("U64")));
        assert!(test_layouts(&source,&requests).is_err());
        // The same with a record as the type too many.
        requests.pop();
        assert!(test_layouts(&records(MAX_DESCRIPTORS-requests.len()+1),&requests).is_err());
    }
    #[test]
    fn a_wasm32_allocation_stores_a_pointer_and_result_inherits_ownership() {
        let (layouts,t)=test_layouts("",&[allocation(named("U8")),allocation(named("U16")),allocation(named("U8")),result(allocation(named("U8")),named("U64"))]).unwrap();
        assert_ne!(t[0],t[1]);assert_eq!(t[0],t[2]);
        let p=layouts.properties(t[0]);assert!(!p.copy&&!p.implicit_discard);
        assert_eq!(layouts.storage(t[0]).unwrap(),(4,4));
        let cells=layouts.cells(t[0]).unwrap();assert_eq!(cells.len(),1);assert_eq!(cells[0].ty,t[0]);
        assert!(super::super::borrow::Pointee::from_ty(t[0]).is_some());
        let p=layouts.properties(t[3]);assert!(!p.copy&&!p.implicit_discard);
        assert!(layouts.sums_receipt().unwrap().contains("\"ownership\":\"linear\",\"implicit_discard\":false"));
    }
    #[test]
    fn wasm32_view_stores_slice_words_and_neighbor_at_distinct_offsets() {
        let (layouts, types) = test_layouts(
            "type Window:\n    prefix: U8\n    items: &[U16]\n    tail: U32\n",
            &[named("Window")],
        ).unwrap();
        let window = types[0];
        assert_eq!(layouts.storage(window).unwrap(), (16, 4));
        let cells = layouts.cells(window).unwrap();
        assert_eq!(cells.iter().map(|cell| cell.byte_offset).collect::<Vec<_>>(), [0, 4, 8, 12]);
        assert_eq!(cells[2].ty, Ty::Unsigned(Scalar::U32));
    }
    #[test]
    fn pointee_descriptors_share_the_existing_total_type_budget() {
        // Records, arrays, sums and allocations count together, to `MAX_DESCRIPTORS`.
        let mut requests=vec![allocation(named("U8"))];
        for s in Scalar::ALL {for n in 1..=256 {requests.push(Type::Array{element:Box::new(named(s.layout().name)),length:n});}}
        let records=|n:usize|(0..n).map(|i|format!("type R{i}:\n    v: U8\n")).collect::<String>();
        let fill=MAX_DESCRIPTORS-requests.len();
        test_layouts(&records(fill),&requests).unwrap();
        let refused=test_layouts(&records(fill+1),&requests).unwrap_err();
        assert!(refused.message.contains("the whole program lays out more than 4096 types"),"{}",refused.message);
        assert!(refused.message.contains("sum types, 1 pointee layouts"),"{}",refused.message);
        // What the old limit of 128 refused: a server's imports and a library's own types.
        let source=(0..300).map(|i|format!("type R{i}:\n    value: U8\n")).collect::<String>();
        test_layouts(&source,&[allocation(named("U8"))]).unwrap();
    }
}
