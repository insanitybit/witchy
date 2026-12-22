//! Publication is the only conversion from interpreter storage to target data.
//! Reuse each backend's cell offsets. Published data has no interior mutation. What it
//! owns or refers to is published with it, and since a program reaches it only through a
//! shared static reference, nothing in it is ever changed, moved out or released.
use super::*;

/// What a constant's own value may be: Copy, with any storage behind shared references.
pub(super) fn publishable(types: &Types, ty: Ty, depth: usize) -> Result<()> {
    if depth >= DEPTH {
        return Err(error("frozen value exceeds the type nesting limit"));
    }
    immutable(types, ty)?;
    if !types.properties(ty).copy {
        return Err(error("a constant must be immutable and Copy throughout, freeze what it owns"));
    }
    match ty {
        Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool => Ok(()),
        Ty::Borrow { mutable: false, .. } => storable(types, ty),
        Ty::Aggregate(_) => {
            for field in &types.get(ty).unwrap().fields {
                publishable(types, field.ty, depth + 1)?;
            }
            Ok(())
        }
        Ty::Sum(_) => {
            for &arm in &types.sum(ty).unwrap().arms {
                publishable(types, arm, depth + 1)?;
            }
            Ok(())
        }
        _ => Err(unsupported()),
    }
}

fn unsupported() -> Diagnostic {
    error("cannot freeze pointers, boxes, capabilities, mutable references or unsupported scalar types")
}

fn immutable(types: &Types, ty: Ty) -> Result<()> {
    if !types.concrete(ty) || types.opaque_return_parts(ty).is_some() {
        return Err(error("a frozen value needs a concrete representation"));
    }
    if types.authority_in(ty, 0) || types.changes_through_shared(ty) {
        return Err(error("a frozen value must be immutable and hold no capability"));
    }
    Ok(())
}

/// What may be behind a static reference. Storage may hold storage, and a type may contain
/// vectors of itself, so each type is looked at once.
pub(super) fn storable(types: &Types, ty: Ty) -> Result<()> {
    immutable(types, ty)?;
    let mut seen = std::collections::HashSet::new();
    let mut todo = vec![ty];
    while let Some(ty) = todo.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match ty {
            Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool => {}
            Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) } => todo.push(types.slice_element(id)),
            Ty::Borrow { mutable: false, pointee } => todo.push(pointee.ty()),
            Ty::Allocation(id) => todo.push(types.element_layouts().get(id as usize).ok_or_else(unsupported)?.element),
            Ty::Aggregate(_) => todo.extend(types.get(ty).unwrap().fields.iter().map(|field| field.ty)),
            Ty::Sum(_) => todo.extend(&types.sum(ty).unwrap().arms),
            _ => return Err(unsupported()),
        }
    }
    Ok(())
}

/// Four times what one initializer may freeze.
const REACH: u64 = 16 * 1024 * 1024;

type Cell = (usize, usize);
pub(super) type Layout = (usize, Vec<Cell>);

impl Machine<'_> {
    pub(super) fn layout(&mut self, ty: Ty) -> Result<Rc<Layout>> {
        if let Some(layout) = self.layouts.get(&ty) {
            return Ok(layout.clone());
        }
        let layout = if self.target == Target::Wasm {
            super::super::wasm::concrete::frozen_layout(self.types, ty)
        } else {
            #[cfg(witchy_native_host)]
            {
                super::super::native::frozen_layout(self.types, ty)
            }
            #[cfg(not(witchy_native_host))]
            {
                Err(error("native layout unavailable for this build"))
            }
        }?;
        let layout = Rc::new(layout);
        self.layouts.insert(ty, layout.clone());
        Ok(layout)
    }

    pub(super) fn format(&mut self, ty: Ty) -> Result<Rc<Format>> {
        if let Some(format) = self.formats.get(&ty) {
            return Ok(format.clone());
        }
        check_element(self.types, ty)?;
        let layout = self.layout(ty)?;
        let mut cells = layout.1.iter();
        let shape = Shape::new(self.types, ty, self.target == Target::Wasm, &mut cells)?;
        if cells.next().is_some() {
            return Err(error("incomplete frozen element layout"));
        }
        let format = Rc::new(Format {
            stride: layout.0,
            cells: layout.1.len(),
            linked: shape.linked(),
            shape,
        });
        self.formats.insert(ty, format.clone());
        Ok(format)
    }

    pub(super) fn freeze(&mut self, value: Data, ty: Ty) -> Result<Data> {
        let Ty::Borrow {
            mutable: false,
            pointee: Pointee::Slice(s),
        } = ty
        else {
            let Ty::Borrow { mutable: false, pointee } = ty else {
                return Err(error("freeze produces a shared static reference"));
            };
            self.seal(&value, 0)?;
            let id = self.hold(vec![value], pointee.ty())?;
            return Ok(Data::Ref(Address { root: Root::Cell(id, 0), fields: vec![] }));
        };
        let element = self.types.slice_element(s);
        let id = self.owner(value.field(0)?)?;
        let len = value.field(1)?.index()?;
        let capacity = value.field(2)?.index()?;
        let format = self.format(element)?;
        if format.linked {
            let buffer = self.buffer(id)?;
            if buffer.element != element || buffer.elements.len() != capacity {
                return Err(error("wrong element type or capacity at freeze"));
            }
            buffer.prefix(len)?;
            self.seal(&Data::Owner(id), 0)?;
            return Ok(Data::Slice(View::Buffer(id), 0, len));
        }
        let buffer = self.remove(id)?;
        if buffer.element != element || buffer.elements.len() != capacity {
            return Err(error("wrong element type or capacity at freeze"));
        }
        self.charge(capacity)?;
        buffer.prefix(len)?;
        let stride = format.stride;
        let count = stride
            .checked_mul(len)
            .ok_or_else(|| error("frozen data size overflow"))?;
        self.cost.output(count)?;
        self.charge(len.saturating_mul(format.cells))?;
        let mut bytes = vec![0; count];
        for (i, value) in buffer.elements[..len].iter().enumerate() {
            format
                .shape
                .write(value, &mut bytes[i * stride..(i + 1) * stride], i * stride, &mut vec![])?;
        }
        let object = self.dense(bytes, len)?;
        Ok(Data::Slice(View::Frozen(object, format), 0, len))
    }

    fn dense(&self, bytes: Vec<u8>, len: usize) -> Result<Arc<Frozen>> {
        self.object(bytes, len, len, vec![], vec![])
    }

    fn object(&self, bytes: Vec<u8>, len: usize, capacity: usize, mut links: Vec<FrozenLink>, vacant: Vec<u8>) -> Result<Arc<Frozen>> {
        links.sort_by_key(|link| link.offset);
        let reach = links.iter().fold((bytes.len() + vacant.len()) as u64, |sum, link| {
            sum.saturating_add(24).saturating_add(link.target.reach)
        });
        if reach > REACH {
            return Err(error("a frozen value leads to the same data too many times"));
        }
        Ok(Arc::new(Frozen {
            bytes, length: len as u64, capacity: capacity as u64, name: self.name.into(), links, vacant, reach,
        }))
    }

    /// Storage that was frozen from the start.
    fn hold(&mut self, elements: Vec<Data>, element: Ty) -> Result<usize> {
        self.live_cells += elements.len();
        self.cost.allocate(0, self.live_bytes, self.live_cells)?;
        self.charge(1 + elements.len())?;
        self.heap.push(Some(Allocation { elements, bytes: 0, element, frozen: true, full: 0 }));
        Ok(self.heap.len() - 1)
    }

    /// End every write to what a value owns, and refuse one that refers to anything which ends
    /// with the evaluation.
    fn seal(&mut self, value: &Data, depth: usize) -> Result<()> {
        self.charge(1)?;
        if depth > DEPTH {
            return Err(error("frozen value exceeds the nesting limit"));
        }
        match value {
            Data::Unit | Data::Number(_) => Ok(()),
            Data::Fields(values) => values.iter().try_for_each(|value| self.seal(value, depth + 1)),
            Data::Arm(_, payload) => self.seal(payload, depth + 1),
            Data::Owner(id) => {
                if self.buffer(*id)?.frozen {
                    return Ok(());
                }
                let buffer = self.heap[*id].as_mut().unwrap();
                buffer.frozen = true;
                let elements = std::mem::take(&mut buffer.elements);
                // A cell that holds nothing stays so: only what the type keeps to reads it.
                let sealed = elements.iter().filter(|cell| !matches!(cell, Data::Vacant))
                    .try_for_each(|cell| self.seal(cell, depth + 1));
                self.heap[*id].as_mut().unwrap().elements = elements;
                sealed
            }
            Data::Slice(View::Text(_) | View::Frozen(..), ..) => Ok(()),
            Data::Slice(View::Buffer(id), ..) if self.buffer(*id)?.frozen => Ok(()),
            Data::Slice(View::Array(address), ..) | Data::Ref(address) if self.lasting(address)? => Ok(()),
            Data::Slice(..) | Data::Ref(_) => Err(temporary()),
            Data::Vacant => Err(error("a frozen value was moved out of")),
            Data::Grant => Err(error("a frozen value must hold no capability")),
        }
    }

    fn lasting(&self, address: &Address) -> Result<bool> {
        Ok(match &address.root {
            Root::Immutable(_) => true,
            Root::Cell(id, _) => self.buffer(*id)?.frozen,
            Root::Local(..) => false,
        })
    }

    /// The elements a view of lasting storage is of.
    fn elements(&self, view: &View, start: usize, len: usize) -> Result<Vec<Data>> {
        let lasting = match view {
            View::Text(_) | View::Frozen(..) => true,
            View::Buffer(id) => self.buffer(*id)?.frozen,
            View::Array(address) => self.lasting(address)?,
        };
        if !lasting {
            return Err(temporary());
        }
        (start..start + len).map(|i| Ok(self.read(&view.cell(i)?)?.clone())).collect()
    }

    /// Target data for a run of elements, and for all they lead to.
    fn encode(&mut self, values: &[Data], capacity: usize, element: Ty, depth: usize) -> Result<Arc<Frozen>> {
        if depth > DEPTH {
            return Err(error("frozen value exceeds the nesting limit"));
        }
        let format = self.format(element)?;
        let stride = format.stride;
        let count = stride.checked_mul(values.len()).ok_or_else(|| error("frozen data size overflow"))?;
        self.cost.output(count)?;
        self.charge(values.len().saturating_mul(format.cells))?;
        let mut bytes = vec![0; count];
        let mut wanted = vec![];
        let mut vacant = Vec::new();
        for (i, value) in values.iter().enumerate() {
            if matches!(value, Data::Vacant) {
                if vacant.is_empty() {
                    vacant.resize(values.len().div_ceil(8), 0);
                }
                vacant[i / 8] |= 1 << (i % 8);
                continue;
            }
            format.shape.write(value, &mut bytes[i * stride..(i + 1) * stride], i * stride, &mut wanted)?;
        }
        let mut links = vec![];
        for ((offset, width), target, element) in wanted {
            let owner = matches!(target, Data::Owner(_));
            let object = match target {
                Data::Owner(id) => {
                    if let Some(object) = self.sealed.get(&id) {
                        object.clone()
                    } else {
                        let buffer = self.buffer(id)?;
                        if !buffer.frozen || buffer.element != element {
                            return Err(temporary());
                        }
                        let used = buffer.elements.iter().rposition(|cell| !matches!(cell, Data::Vacant)).map_or(0, |i| i + 1);
                        let elements = buffer.elements[..used].to_vec();
                        let object = self.encode(&elements, buffer.elements.len(), element, depth + 1)?;
                        self.sealed.insert(id, object.clone());
                        object
                    }
                }
                Data::Slice(View::Text(text), start, len) => {
                    self.cost.output(len)?;
                    let bytes = text.as_bytes().get(start..start + len).ok_or_else(|| error("frozen range out of bounds"))?;
                    self.dense(bytes.to_vec(), len)?
                }
                Data::Slice(View::Frozen(object, _), 0, len) if object.length == len as u64 => object,
                Data::Slice(view, start, len) => {
                    let elements = self.elements(&view, start, len)?;
                    self.encode(&elements, len, element, depth + 1)?
                }
                Data::Ref(address) => self.referent(&address, element, depth + 1)?,
                _ => return Err(error("wrong shape for frozen value")),
            };
            links.push(FrozenLink { offset: offset as u64, width: width as u64, target: object, owner });
        }
        self.object(bytes, values.len(), capacity, links, vacant)
    }

    fn referent(&mut self, address: &Address, ty: Ty, depth: usize) -> Result<Arc<Frozen>> {
        if !self.lasting(address)? {
            return Err(temporary());
        }
        // A whole value frozen on its own is one object however often it is reached.
        let whole = match &address.root {
            Root::Cell(id, 0) if address.fields.is_empty() && self.buffer(*id)?.elements.len() == 1 => Some(*id),
            _ => None,
        };
        if let Some(object) = whole.and_then(|id| self.sealed.get(&id)) {
            return Ok(object.clone());
        }
        let value = self.read(address)?.clone();
        let object = self.encode(&[value], 1, ty, depth)?;
        if let Some(id) = whole {
            self.sealed.insert(id, object.clone());
        }
        Ok(object)
    }

    /// An earlier constant's object as storage of this evaluation.
    pub(super) fn import(&mut self, object: &Arc<Frozen>, element: Ty, depth: usize) -> Result<usize> {
        let key = (Arc::as_ptr(object), element);
        if let Some(&id) = self.imported.get(&key) {
            return Ok(id);
        }
        if depth > DEPTH {
            return Err(error("frozen value exceeds the nesting limit"));
        }
        let format = self.format(element)?;
        let count = object.length as usize;
        if object.capacity < object.length || (!object.vacant.is_empty() && object.vacant.len() != count.div_ceil(8)) {
            return Err(error("invalid frozen allocation extent"));
        }
        self.charge(count.saturating_mul(format.cells))?;
        let mut elements = Vec::with_capacity(count);
        for i in 0..count {
            if !object.vacant.is_empty() && object.vacant[i / 8] & (1 << (i % 8)) != 0 {
                elements.push(Data::Vacant);
                continue;
            }
            let bytes = object.bytes.get(i * format.stride..(i + 1) * format.stride)
                .ok_or_else(|| error("frozen element out of bounds"))?;
            elements.push(self.restore(&format.shape, bytes, i * format.stride, object, depth)?);
        }
        let id = self.hold(elements, element)?;
        self.sealed.insert(id, object.clone());
        self.imported.insert(key, id);
        Ok(id)
    }

    fn restore(&mut self, shape: &Shape, bytes: &[u8], base: usize, object: &Frozen, depth: usize) -> Result<Data> {
        // Links are in the order of their offsets.
        let link = |cell: &Cell| {
            let at = (base + cell.0) as u64;
            object.links.binary_search_by_key(&at, |link| link.offset).ok().map(|i| object.links[i].target.clone())
        };
        Ok(match shape {
            Shape::Fields(fields) => Data::Fields(Rc::new(
                fields.iter().map(|field| self.restore(field, bytes, base, object, depth)).collect::<Result<_>>()?,
            )),
            Shape::Sum(cell, arms) => {
                let tag = get(*cell, bytes)?;
                let arm = arms.get(tag as usize).ok_or_else(|| error("invalid frozen sum tag"))?;
                Data::arm(tag as u8, self.restore(arm, bytes, base, object, depth)?)
            }
            Shape::Null(empty, shape) => match self.restore(shape, bytes, base, object, depth)? {
                Data::Vacant => Data::arm(*empty, Data::Unit),
                payload => Data::arm(1 - *empty, payload),
            },
            // A cell that held nothing was written as zeros, without its links.
            Shape::Owner(cell, element) => match link(cell) {
                Some(target) => Data::Owner(self.import(&target, *element, depth + 1)?),
                None => Data::Vacant,
            },
            Shape::Ref(cell, ty) => match link(cell) {
                Some(target) => Data::Ref(Address { root: Root::Cell(self.import(&target, *ty, depth + 1)?, 0), fields: vec![] }),
                None => Data::Vacant,
            },
            Shape::Slice(cell, count, element) => match link(cell) {
                Some(target) => {
                    let held = self.import(&target, *element, depth + 1)?;
                    Data::Slice(View::Buffer(held), 0, get(*count, bytes)? as usize)
                }
                None => Data::Vacant,
            },
            flat => flat.read(bytes)?,
        })
    }

    pub(super) fn publish(&mut self, value: Data, ty: Ty) -> Result<Expr> {
        self.charge(1)?;
        let kind = match (value, ty) {
            (Data::Unit, Ty::Unit) => Value::Unit,
            (Data::Number(n), Ty::Bool) if n <= 1 => Value::Bool(n != 0),
            (Data::Number(n), Ty::Unsigned(s)) if n <= s.layout().maximum() => Value::U64(n),
            (Data::Number(n), Ty::F64) => Value::Float(
                super::super::operations::Float::FromBits,
                vec![Expr {
                    ty: Ty::U64,
                    kind: Value::U64(n),
                }],
            ),
            (Data::Number(n), Ty::I64) => Value::Signed(
                Signed::FromBits,
                vec![Expr {
                    ty: Ty::U64,
                    kind: Value::U64(n),
                }],
            ),
            (Data::Fields(values), Ty::Aggregate(_)) => {
                let fields = &self.types.get(ty).unwrap().fields;
                if values.len() != fields.len() {
                    return Err(error("incomplete static record"));
                }
                let values = fields
                    .iter()
                    .zip(values.iter())
                    .map(|(field, v)| self.publish(v.clone(), field.ty))
                    .collect::<Result<Vec<_>>>()?;
                Value::Aggregate(values)
            }
            (Data::Arm(tag, payload), Ty::Sum(_)) => {
                let inner = self.types.sum(ty).unwrap().arms[tag as usize];
                Value::Sum {
                    arm: tag,
                    payload: Box::new(self.publish((*payload).clone(), inner)?),
                }
            }
            (
                Data::Slice(view, start, len),
                Ty::Borrow {
                    mutable: false,
                    pointee: Pointee::Slice(s),
                },
            ) => match view {
                View::Text(text) if self.types.is_str(s) => {
                    self.cost.output(len)?;
                    Value::StaticStr(
                        text.get(start..start + len)
                            .ok_or_else(|| error("invalid frozen UTF-8"))?
                            .into(),
                    )
                }
                View::Text(text) => {
                    self.cost.output(len)?;
                    Value::Frozen(self.dense(text.as_bytes()[start..start + len].to_vec(), len)?)
                }
                View::Frozen(data, _) if self.types.is_str(s) => {
                    let bytes = data
                        .bytes
                        .get(start..start + len)
                        .ok_or_else(|| error("frozen range out of bounds"))?;
                    let text =
                        std::str::from_utf8(bytes).map_err(|_| error("invalid frozen UTF-8"))?;
                    self.cost.output(len)?;
                    Value::StaticStr(text.into())
                }
                View::Frozen(data, _) if start == 0 && data.length == len as u64 => {
                    Value::Frozen(data)
                }
                View::Frozen(data, format) => {
                    let stride = format.stride;
                    let bytes = data
                        .bytes
                        .get(start * stride..(start + len) * stride)
                        .ok_or_else(|| error("frozen range out of bounds"))?;
                    self.cost.output(bytes.len())?;
                    Value::Frozen(self.dense(bytes.to_vec(), len)?)
                }
                view => {
                    let elements = self.elements(&view, start, len)?;
                    if self.types.is_str(s) {
                        let bytes = elements.iter().map(|byte| Ok(byte.number()? as u8)).collect::<Result<Vec<_>>>()?;
                        self.cost.output(len)?;
                        Value::StaticStr(String::from_utf8(bytes).map_err(|_| error("invalid frozen UTF-8"))?.into())
                    } else {
                        Value::Frozen(self.encode(&elements, len, self.types.slice_element(s), 0)?)
                    }
                }
            },
            (Data::Ref(address), Ty::Borrow { mutable: false, pointee }) => {
                Value::Frozen(self.referent(&address, pointee.ty(), 0)?)
            }
            _ => {
                return Err(error(
                    "cannot publish temporary storage or authority from a constant initializer",
                ));
            }
        };
        Ok(Expr { ty, kind })
    }
}

/// A target layout paired with its logical type. Only the active arm of a
/// sum participates in a read or write. Inactive bytes and padding stay zero.
pub(super) struct Format {
    stride: usize,
    pub(super) cells: usize,
    /// Whether an element holds or refers to storage of its own.
    pub(super) linked: bool,
    shape: Shape,
}

/// The arm the target stores as a null address, if this sum has one.
fn zero_arm(types: &Types, ty: Ty, wasm: bool) -> Result<Option<u8>> {
    if wasm {
        return super::super::wasm::concrete::frozen_zero_arm(types, ty);
    }
    #[cfg(witchy_native_host)]
    { Ok(super::super::native::frozen_zero_arm(types, ty)) }
    #[cfg(not(witchy_native_host))]
    { Err(error("native layout unavailable for this build")) }
}

fn temporary() -> Diagnostic {
    error("a temporary borrow cannot escape a constant initializer, freeze its owner")
}

fn get((offset, width): Cell, bytes: &[u8]) -> Result<u64> {
    let src = bytes
        .get(offset..)
        .and_then(|rest| rest.get(..width))
        .filter(|_| matches!(width, 1 | 2 | 4 | 8))
        .ok_or_else(|| error("invalid frozen scalar layout"))?;
    let mut n = [0; 8];
    n[..width].copy_from_slice(src);
    Ok(u64::from_le_bytes(n))
}

impl Format {
    pub(super) fn read(&self, object: &Frozen, i: usize) -> Result<Data> {
        let bytes = i
            .checked_mul(self.stride)
            .filter(|_| i < object.length as usize)
            .and_then(|start| object.bytes.get(start..))
            .and_then(|rest| rest.get(..self.stride))
            .ok_or_else(|| error("frozen element out of bounds"))?;
        self.shape.read(bytes)
    }
}

enum Shape {
    Unit,
    Number(Cell),
    Fields(Vec<Shape>),
    Sum(Cell, Vec<Shape>),
    /// A sum without a tag: a null address is the arm of this number, and any other the other arm.
    Null(u8, Box<Shape>),
    /// An allocation's address, and the type of its elements.
    Owner(Cell, Ty),
    Ref(Cell, Ty),
    Slice(Cell, Cell, Ty),
}

impl Shape {
    fn linked(&self) -> bool {
        match self {
            Self::Unit | Self::Number(_) => false,
            Self::Fields(parts) | Self::Sum(_, parts) => parts.iter().any(Self::linked),
            Self::Null(..) | Self::Owner(..) | Self::Ref(..) | Self::Slice(..) => true,
        }
    }
    fn new(
        types: &Types,
        ty: Ty,
        wasm: bool,
        cells: &mut std::slice::Iter<'_, Cell>,
    ) -> Result<Self> {
        let next = |it: &mut std::slice::Iter<'_, Cell>| {
            it.next()
                .copied()
                .ok_or_else(|| error("missing frozen layout cell"))
        };
        Ok(match ty {
            Ty::Unit => Self::Unit,
            Ty::Bool | Ty::I64 | Ty::F64 | Ty::Unsigned(_) => Self::Number(next(cells)?),
            Ty::Aggregate(_) => Self::Fields(
                types
                    .get(ty)
                    .unwrap()
                    .fields
                    .iter()
                    .map(|f| Self::new(types, f.ty, wasm, cells))
                    .collect::<Result<_>>()?,
            ),
            Ty::Sum(_) => {
                let empty = zero_arm(types, ty, wasm)?;
                let tag = if empty.is_none() { Some(next(cells)?) } else { None };
                let arms = &types.sum(ty).unwrap().arms;
                let mut variants = arms.iter().map(|&arm| Self::new(types, arm, wasm, cells)).collect::<Result<Vec<_>>>()?;
                let Some(tag) = tag else {
                    let empty = empty.unwrap_or_default();
                    return Ok(Self::Null(empty, Box::new(variants.swap_remove(usize::from(empty == 0)))));
                };
                Self::Sum(tag, variants)
            }
            Ty::Allocation(id) => Self::Owner(next(cells)?, types.element_layouts().get(id as usize).ok_or_else(unsupported)?.element),
            Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) } => {
                let (address, count) = (next(cells)?, next(cells)?);
                // In memory32 a stored length is one word, widened when it is read.
                Self::Slice(address, if wasm { (count.0, 4) } else { count }, types.slice_element(id))
            }
            Ty::Borrow { mutable: false, pointee } => Self::Ref(next(cells)?, pointee.ty()),
            _ => return Err(error("unsupported frozen element")),
        })
    }
    /// `base` is where `bytes` begins in its object, and `links` gets what belongs at each address.
    fn write(&self, value: &Data, bytes: &mut [u8], base: usize, links: &mut Vec<(Cell, Data, Ty)>) -> Result<()> {
        fn put((offset, width): Cell, n: u64, bytes: &mut [u8]) -> Result<()> {
            let dst = bytes
                .get_mut(offset..)
                .and_then(|rest| rest.get_mut(..width))
                .filter(|_| matches!(width, 1 | 2 | 4 | 8))
                .ok_or_else(|| error("invalid frozen scalar layout"))?;
            dst.copy_from_slice(&n.to_le_bytes()[..width]);
            Ok(())
        }
        match (self, value) {
            (Self::Unit, Data::Unit) => {}
            (Self::Number(cell), Data::Number(n)) => put(*cell, *n, bytes)?,
            (Self::Fields(fields), Data::Fields(values)) if fields.len() == values.len() => {
                for (shape, field) in fields.iter().zip(values.iter()) {
                    shape.write(field, bytes, base, links)?;
                }
            }
            (Self::Sum(cell, arms), Data::Arm(tag, payload)) => {
                put(*cell, *tag as u64, bytes)?;
                arms.get(*tag as usize)
                    .ok_or_else(|| error("invalid frozen sum tag"))?
                    .write(payload, bytes, base, links)?;
            }
            // The bytes are zeros already.
            (Self::Null(empty, _), Data::Arm(tag, _)) if tag == empty => {}
            (Self::Null(_, shape), Data::Arm(_, payload)) => shape.write(payload, bytes, base, links)?,
            (Self::Owner(cell, element), Data::Owner(_)) | (Self::Ref(cell, element), Data::Ref(_)) => {
                links.push(((base + cell.0, cell.1), value.clone(), *element));
            }
            (Self::Slice(cell, count, element), Data::Slice(_, _, len)) => {
                put(*count, *len as u64, bytes)?;
                links.push(((base + cell.0, cell.1), value.clone(), *element));
            }
            _ => return Err(error("wrong shape for frozen value")),
        }
        Ok(())
    }
    fn read(&self, bytes: &[u8]) -> Result<Data> {
        Ok(match self {
            Self::Unit => Data::Unit,
            Self::Number(cell) => Data::Number(get(*cell, bytes)?),
            Self::Fields(fields) => Data::Fields(Rc::new(
                fields
                    .iter()
                    .map(|f| f.read(bytes))
                    .collect::<Result<_>>()?,
            )),
            Self::Sum(cell, arms) => {
                let tag = get(*cell, bytes)?;
                let arm = arms
                    .get(tag as usize)
                    .ok_or_else(|| error("invalid frozen sum tag"))?;
                Data::arm(tag as u8, arm.read(bytes)?)
            }
            Self::Null(..) | Self::Owner(..) | Self::Ref(..) | Self::Slice(..) => return Err(error("a frozen address was read as a number")),
        })
    }
}
