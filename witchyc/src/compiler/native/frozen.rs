//! Read-only allocation descriptors for checked and observed builds.
//! A function can read through an argument before its caller's data
//! has been lowered. Declare the table on first use and fill it once
//! all reachable objects are known.
use super::{ObjectModule, Result, error};
use crate::compiler::logical_body::Frozen;
use cranelift_module::{DataDescription, DataId, Module};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

#[derive(Default)]
pub(super) struct Data {
    pub objects: BTreeMap<Arc<Frozen>, DataId>,
    reads: Option<DataId>,
}

impl Data {
    pub fn reads(&mut self, module: &mut ObjectModule) -> Result<DataId> {
        if let Some(id) = self.reads { return Ok(id); }
        let id = module.declare_anonymous_data(false, false).map_err(error)?;
        self.reads = Some(id);
        Ok(id)
    }

    pub fn define_reads(&self, module: &mut ObjectModule) -> Result<()> {
        let Some(id) = self.reads else { return Ok(()) };
        let mut owners = BTreeSet::new();
        for object in self.objects.keys() {
            for link in &object.links {
                if link.owner { owners.insert(&link.target); }
            }
        }
        // A count followed by native FrozenArray records (heap_checked.rs).
        let mut bytes = (owners.len() as u64).to_le_bytes().to_vec();
        let mut table = DataDescription::new();
        table.set_align(8);
        for object in owners {
            if object.capacity < object.length {
                return Err(error("invalid frozen allocation extent"));
            }
            let offset = u32::try_from(bytes.len()).map_err(|_| error("too many frozen arrays"))?;
            bytes.extend_from_slice(&[0; 8]);
            bytes.extend_from_slice(&object.length.to_le_bytes());
            bytes.extend_from_slice(&object.capacity.to_le_bytes());
            bytes.extend_from_slice(&(object.bytes.len() as u64).to_le_bytes());
            bytes.extend_from_slice(&[0; 8]);
            let base = module.declare_data_in_data(self.objects[object], &mut table);
            table.write_data_addr(offset, base, 0);
            if !object.vacant.is_empty() {
                if object.vacant.len() as u64 != object.length.div_ceil(8) {
                    return Err(error("invalid frozen array occupancy"));
                }
                let mask = module.declare_anonymous_data(false, false).map_err(error)?;
                let mut data = DataDescription::new();
                data.define(object.vacant.as_slice().into());
                module.define_data(mask, &data).map_err(error)?;
                let bits = module.declare_data_in_data(mask, &mut table);
                let at = offset.checked_add(32).ok_or_else(|| error("too many frozen arrays"))?;
                table.write_data_addr(at, bits, 0);
            }
        }
        table.define(bytes.into_boxed_slice());
        module.define_data(id, &table).map_err(error)
    }
}
