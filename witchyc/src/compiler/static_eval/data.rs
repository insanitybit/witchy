//! Publication is the only conversion from interpreter storage to target data.
//! Reuse each backend's cell offsets. The initialized prefix has no pointers,
//! no interior mutation, and no release obligation.
use super::*;

pub(super) fn publishable(types: &Types, ty: Ty, slices: bool, depth: usize) -> Result<()> {
    if depth >= DEPTH {
        return Err(error("frozen value exceeds the type nesting limit"));
    }
    if !types.concrete(ty) || types.opaque_return_parts(ty).is_some() {
        return Err(error("a frozen value needs a concrete representation"));
    }
    if types.authority_in(ty, 0) || types.changes_through_shared(ty) || !types.properties(ty).copy {
        return Err(error(
            "a frozen value must be immutable and Copy throughout",
        ));
    }
    match ty {
        Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::Bool => Ok(()),
        Ty::Borrow {
            mutable: false,
            pointee: Pointee::Slice(index),
        } if slices => publishable(types, types.slice_element(index), false, depth + 1),
        Ty::Aggregate(_) => {
            for field in &types.get(ty).unwrap().fields {
                publishable(types, field.ty, slices, depth + 1)?;
            }
            Ok(())
        }
        Ty::Sum(_) => {
            for &arm in &types.sum(ty).unwrap().arms {
                publishable(types, arm, slices, depth + 1)?;
            }
            Ok(())
        }
        _ => Err(error(
            "cannot freeze references, capabilities, owners or unsupported scalar types",
        )),
    }
}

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
            return Err(error("freeze produces a shared static slice"));
        };
        let element = self.types.slice_element(s);
        let id = self.owner(value.field(0)?)?;
        let len = value.field(1)?.index()?;
        let capacity = value.field(2)?.index()?;
        let buffer = self.remove(id)?;
        if buffer.element != element || buffer.elements.len() != capacity {
            return Err(error("wrong element type or capacity at freeze"));
        }
        self.charge(capacity)?;
        buffer.prefix(len)?;
        let format = self.format(element)?;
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
                .write(value, &mut bytes[i * stride..(i + 1) * stride])?;
        }
        let object = Frozen {
            bytes,
            length: len as u64,
            name: self.name.into(),
        };
        Ok(Data::Slice(View::Frozen(Arc::new(object), format), 0, len))
    }

    pub(super) fn publish(&mut self, value: Data, ty: Ty) -> Result<Expr> {
        self.charge(1)?;
        let kind = match (value, ty) {
            (Data::Unit, Ty::Unit) => Value::Unit,
            (Data::Number(n), Ty::Bool) if n <= 1 => Value::Bool(n != 0),
            (Data::Number(n), Ty::Unsigned(s)) if n <= s.layout().maximum() => Value::U64(n),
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
                    Value::Frozen(Arc::new(Frozen {
                        bytes: text.as_bytes()[start..start + len].to_vec(),
                        length: len as u64,
                        name: self.name.into(),
                    }))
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
                    Value::Frozen(Arc::new(Frozen {
                        bytes: bytes.to_vec(),
                        length: len as u64,
                        name: self.name.into(),
                    }))
                }
                _ => {
                    return Err(error(
                        "a temporary borrow cannot escape a constant initializer, freeze its owner",
                    ));
                }
            },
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
    shape: Shape,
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
}

impl Shape {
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
            Ty::Bool | Ty::I64 | Ty::Unsigned(_) => Self::Number(next(cells)?),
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
                let tag = next(cells)?;
                let mut variants = Vec::new();
                let mut used = 0;
                for &arm in &types.sum(ty).unwrap().arms {
                    if wasm {
                        // Wasm records separate (possibly overlapping) cells for each arm.
                        variants.push(Self::new(types, arm, wasm, cells)?);
                    } else {
                        // Native arms share one set of payload lanes.
                        let mut cursor = cells.clone();
                        variants.push(Self::new(types, arm, wasm, &mut cursor)?);
                        used = used.max(cells.len() - cursor.len());
                    }
                }
                if used != 0 {
                    cells.nth(used - 1);
                }
                Self::Sum(tag, variants)
            }
            _ => return Err(error("unsupported frozen element")),
        })
    }
    fn write(&self, value: &Data, bytes: &mut [u8]) -> Result<()> {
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
                    shape.write(field, bytes)?;
                }
            }
            (Self::Sum(cell, arms), Data::Arm(tag, payload)) => {
                put(*cell, *tag as u64, bytes)?;
                arms.get(*tag as usize)
                    .ok_or_else(|| error("invalid frozen sum tag"))?
                    .write(payload, bytes)?;
            }
            _ => return Err(error("wrong shape for frozen value")),
        }
        Ok(())
    }
    fn read(&self, bytes: &[u8]) -> Result<Data> {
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
        })
    }
}
