//! The allocation store is private to an evaluation. IDs are never reused,
//! including when growth replaces a buffer or a function frame is popped.
use super::*;

impl View {
    pub(super) fn read_cost(&self) -> usize {
        match self {
            Self::Frozen(_, format) => format.cells.max(1),
            _ => 1,
        }
    }
    pub(super) fn cell(&self, i: usize) -> Result<Address> {
        let root = match self {
            Self::Text(text) => {
                let b = text
                    .as_bytes()
                    .get(i)
                    .ok_or_else(|| error("static text index out of range"))?;
                Root::Immutable(Rc::new(Data::Number(*b as u64)))
            }
            Self::Frozen(object, format) => Root::Immutable(Rc::new(format.read(object, i)?)),
            Self::Array(place) => {
                let mut addr = place.clone();
                addr.fields.push(i);
                return Ok(addr);
            }
            Self::Buffer(id) => Root::Cell(*id, i),
        };
        Ok(Address {
            root,
            fields: vec![],
        })
    }
}

fn vacant() -> Diagnostic {
    error("constant evaluation read a vacant or expired cell")
}
fn invalid() -> Diagnostic {
    error("invalid or expired static allocation")
}
fn range() -> Diagnostic {
    error("static allocation range out of bounds")
}
fn present(value: &Data) -> Result<&Data> {
    if matches!(value, Data::Vacant) {
        Err(vacant())
    } else {
        Ok(value)
    }
}

impl Machine<'_> {
    pub(super) fn read<'a>(&'a self, addr: &'a Address) -> Result<&'a Data> {
        let mut value = match &addr.root {
            Root::Immutable(v) => v.as_ref(),
            Root::Cell(id, i) => self.buffer(*id)?.elements.get(*i).ok_or_else(range)?,
            Root::Local(index, generation) => {
                let (current, value) = self.locals.get(*index).ok_or_else(vacant)?;
                if current != generation {
                    return Err(vacant());
                }
                value
            }
        };
        for &i in &addr.fields {
            value = match value {
                Data::Arm(tag, payload) if *tag as usize == i => payload.as_ref(),
                _ => value.field(i)?,
            };
        }
        present(value)
    }

    pub(super) fn write(&mut self, addr: &Address) -> Result<&mut Data> {
        let mut value = match addr.root {
            Root::Immutable(_) => return Err(error("cannot write through a frozen reference")),
            Root::Cell(id, i) => self
                .heap
                .get_mut(id)
                .and_then(Option::as_mut)
                .filter(|buffer| !buffer.frozen)
                .ok_or_else(invalid)?
                .elements
                .get_mut(i)
                .ok_or_else(range)?,
            Root::Local(index, generation) => {
                let (current, value) = self.locals.get_mut(index).ok_or_else(vacant)?;
                if *current != generation {
                    return Err(vacant());
                }
                value
            }
        };
        for &i in &addr.fields {
            value = match value {
                Data::Fields(values) => {
                    // A read of a Copy aggregate shares its elements until the
                    // first write. Account for the copy before splitting it.
                    if Rc::strong_count(values) > 1 {
                        self.cost.charge(values.len())?;
                    }
                    Rc::make_mut(values).get_mut(i).ok_or_else(range)?
                }
                Data::Arm(tag, payload) if *tag as usize == i => {
                    if Rc::strong_count(payload) > 1 {
                        self.cost.charge(1)?;
                    }
                    Rc::make_mut(payload)
                }
                _ => return Err(error("invalid static write projection")),
            };
        }
        Ok(value)
    }

    /// Move a value out of its place.
    pub(super) fn vacate(&mut self, addr: &Address) -> Result<Data> {
        self.read(addr)?;
        let value = std::mem::replace(self.write(addr)?, Data::Vacant);
        if let Root::Cell(id, i) = addr.root {
            let buffer = self.buffer_mut(id)?;
            buffer.full = buffer.full.min(i);
        }
        Ok(value)
    }

    pub(super) fn grant(&self, value: &Data) -> Result<()> {
        if let Data::Ref(addr) = value
            && matches!(self.read(addr)?, Data::Grant)
        {
            return Ok(());
        }
        Err(error(
            "a static allocation requires the evaluation's allocator",
        ))
    }

    pub(super) fn owner(&self, value: &Data) -> Result<usize> {
        match value {
            Data::Owner(id) => Ok(*id),
            Data::Ref(addr) => match self.read(addr)? {
                Data::Owner(id) => Ok(*id),
                _ => Err(invalid()),
            },
            _ => Err(invalid()),
        }
    }
    pub(super) fn buffer(&self, id: usize) -> Result<&Allocation> {
        self.heap
            .get(id)
            .and_then(Option::as_ref)
            .ok_or_else(invalid)
    }
    fn buffer_mut(&mut self, id: usize) -> Result<&mut Allocation> {
        self.heap
            .get_mut(id)
            .and_then(Option::as_mut)
            .filter(|buffer| !buffer.frozen)
            .ok_or_else(invalid)
    }

    pub(super) fn remove(&mut self, id: usize) -> Result<Allocation> {
        self.buffer_mut(id)?;
        let buffer = self.heap[id].take().ok_or_else(invalid)?;
        self.live_bytes -= buffer.bytes;
        self.live_cells -= buffer.elements.len();
        Ok(buffer)
    }

    pub(super) fn allocate(&mut self, layout: u32, count: u64) -> Result<Option<usize>> {
        let ty = self
            .types
            .element_layouts()
            .get(layout as usize)
            .ok_or_else(invalid)?
            .element;
        let bytes = if count == 0 {
            0
        } else {
            let stride = self.layout(ty)?.0;
            let Some(size) = count.checked_mul(stride.max(1) as u64) else {
                return Ok(None);
            };
            if size
                > self
                    .types
                    .unsigned("Usize")
                    .ok_or_else(invalid)?
                    .layout()
                    .maximum()
            {
                return Ok(None);
            }
            #[cfg(test)]
            if let Some(remaining) = &mut self.fail_after {
                if *remaining == 0 {
                    return Ok(None);
                }
                *remaining -= 1;
            }
            size as usize
        };
        let count = count as usize;
        self.cost.allocate(
            bytes,
            self.live_bytes.saturating_add(bytes),
            self.live_cells.saturating_add(count),
        )?;
        self.charge(1 + count + bytes / 8)?;
        let id = self.heap.len();
        self.live_bytes += bytes;
        self.live_cells += count;
        self.heap.push(Some(Allocation {
            elements: vec![Data::Vacant; count],
            bytes,
            element: ty,
            frozen: false,
            full: 0,
        }));
        Ok(Some(id))
    }

    pub(super) fn grow(&mut self, layout: u32, args: Vec<Data>) -> Result<Data> {
        let [grant, owner, old, length, new] = args.as_slice() else {
            return Err(invalid());
        };
        self.grant(grant)?;
        let id = self.owner(owner)?;
        let (capacity, length, requested) = (old.index()?, length.index()?, new.number()?);
        if requested <= capacity as u64 || self.buffer(id)?.elements.len() != capacity {
            return Err(invalid());
        }
        self.charge(capacity)?;
        self.buffer(id)?.prefix(length)?;
        let Some(next) = self.allocate(layout, requested)? else {
            return Ok(Data::arm(1, Data::Owner(id)));
        };
        let mut old = self.remove(id)?;
        let new = self.buffer_mut(next)?;
        if old.element != new.element {
            return Err(invalid());
        }
        new.elements[..length].swap_with_slice(&mut old.elements[..length]);
        new.full = length;
        Ok(Data::arm(0, Data::Owner(next)))
    }

    fn take(&mut self, id: usize, i: usize) -> Result<Data> {
        let buffer = self.buffer_mut(id)?;
        let slot = buffer.elements.get_mut(i).ok_or_else(range)?;
        present(slot)?;
        buffer.full = buffer.full.min(i);
        Ok(std::mem::replace(slot, Data::Vacant))
    }
    fn init(&mut self, id: usize, i: usize, item: Data) -> Result<()> {
        let buffer = self.buffer_mut(id)?;
        let slot = buffer.elements.get_mut(i).ok_or_else(range)?;
        if !matches!(slot, Data::Vacant) {
            return Err(error("static allocation cell already initialized"));
        }
        *slot = item;
        if buffer.full == i {
            buffer.full += 1;
        }
        Ok(())
    }

    pub(super) fn storage(
        &mut self,
        op: StorageOp,
        receiver: Data,
        index: usize,
        value: Option<Data>,
    ) -> Result<Data> {
        use StorageOp::*;
        let id = self.owner(&receiver)?;
        let value = value.unwrap_or(Data::Unit);
        let size = self.buffer(id)?.elements.len();
        if index > size {
            // A previously published allocation omits its trailing
            // vacant cells. A zero-width read can still name a position
            // up to its original capacity. No element is materialized.
            if self.sealed.get(&id).is_some_and(|object| index as u64 <= object.capacity) {
                match op {
                    SliceUnchecked if value.index()? == index => return Ok(Data::Slice(View::Buffer(id), index, 0)),
                    ReadWordUnchecked if value.index()? == 0 => return Ok(Data::Number(0)),
                    _ => {}
                }
            }
            return Err(range());
        }
        match op {
            ReleaseAllocation => {
                if index != size {
                    return Err(invalid());
                }
                self.charge(size)?;
                self.remove(id)?.prefix(0)?;
            }
            RefUnchecked | MutUnchecked | GetUnchecked => {
                let item = present(self.buffer(id)?.elements.get(index).ok_or_else(range)?)?;
                if op == GetUnchecked {
                    return Ok(item.clone());
                }
                return Ok(Data::Ref(Address {
                    root: Root::Cell(id, index),
                    fields: vec![],
                }));
            }
            InitUnchecked => self.init(id, index, value)?,
            TakeUnchecked => return self.take(id, index),
            ReplaceUnchecked => {
                let old = self.take(id, index)?;
                self.init(id, index, value)?;
                return Ok(old);
            }
            SliceUnchecked => {
                let end = value.index()?;
                if end > size || end < index {
                    return Err(range());
                }
                let known = self.buffer(id)?.full.max(index);
                if known < end {
                    self.charge(end - known)?;
                    for item in &self.buffer(id)?.elements[known..end] {
                        present(item)?;
                    }
                    let buffer = self.heap[id].as_mut().unwrap();
                    if index <= buffer.full {
                        buffer.full = end;
                    }
                }
                return Ok(Data::Slice(View::Buffer(id), index, end - index));
            }
            MovePrefixUnchecked | CopyIntoUnchecked => {
                let (target, at) = if op == MovePrefixUnchecked {
                    (self.owner(&value)?, 0)
                } else {
                    (self.owner(value.field(0)?)?, value.field(1)?.index()?)
                };
                if at
                    .checked_add(index)
                    .is_none_or(|n| n > self.buffer(target).map_or(0, |b| b.elements.len()))
                {
                    return Err(range());
                }
                self.charge(index)?;
                for i in 0..index {
                    let item = if op == MovePrefixUnchecked {
                        self.take(id, i)?
                    } else {
                        present(&self.buffer(id)?.elements[i])?.clone()
                    };
                    self.init(target, at + i, item)?;
                }
            }
            TakePrefixUnchecked | DiscardRangeUnchecked => {
                let (start, end) = if op == TakePrefixUnchecked {
                    (0, index)
                } else {
                    (index, value.index()?)
                };
                if start > end || end > size {
                    return Err(range());
                }
                self.charge(end - start)?;
                for i in start..end {
                    self.take(id, i)?;
                }
            }
            FillUnchecked => {
                self.charge(index)?;
                for i in 0..index {
                    self.init(id, i, value.clone())?;
                }
            }
            InitWordUnchecked => {
                let word = value.field(0)?.number()?.to_le_bytes();
                let n = value.field(1)?.index()?;
                for (i, &byte) in word.get(..n).ok_or_else(range)?.iter().enumerate() {
                    self.init(id, index + i, Data::Number(byte as u64))?;
                }
            }
            InitSliceUnchecked => {
                let (source, start, n) = value.view()?;
                self.charge(n.saturating_mul(source.read_cost()))?;
                for i in 0..n {
                    let byte = self.read(&source.cell(start + i)?)?.clone();
                    self.init(id, index + i, byte)?;
                }
            }
            ReadWordUnchecked => {
                let n = value.index()?;
                let mut word = [0; 8];
                for (i, byte) in word.get_mut(..n).ok_or_else(range)?.iter_mut().enumerate() {
                    *byte = self
                        .buffer(id)?
                        .elements
                        .get(index + i)
                        .ok_or_else(range)?
                        .number()? as u8;
                }
                return Ok(Data::Number(u64::from_le_bytes(word)));
            }
        }
        Ok(Data::Unit)
    }
}

impl Allocation {
    pub(super) fn prefix(&self, n: usize) -> Result<()> {
        if n > self.elements.len()
            || self
                .elements
                .iter()
                .enumerate()
                .any(|(i, entry)| (i < n) == matches!(entry, Data::Vacant))
        {
            return Err(error(
                "invalid initialized prefix during constant evaluation",
            ));
        }
        Ok(())
    }
}
