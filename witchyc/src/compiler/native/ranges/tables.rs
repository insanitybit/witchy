//! Bounds for loads from compiler-owned immutable data. The symbol, width,
//! extent and index must all agree. A slice length alone says nothing
//! about the payload. Never use a range to justify its own table access.
use super::{Data, Facts, Form, Function, I64, Op, ValueDef};
use cranelift_codegen::ir::{ExternalName, GlobalValueData, Inst, MemFlagsData, Value};
use cranelift_module::DataId;
use std::collections::BTreeMap;

struct Extent {
    length: u64,
    width: usize,
    low: u64,
    high: u64,
}

#[derive(Default)]
pub(in crate::compiler::native) struct Tables {
    pub(in crate::compiler::native) remaining: usize,
    entries: BTreeMap<u32, Extent>,
}

impl Tables {
    pub(in crate::compiler::native) fn record(&mut self, id: DataId, bytes: &[u8], length: u64) {
        if bytes.is_empty() || bytes.len() > self.remaining || bytes.len() > 8192
            || self.entries.len() >= 128 || self.entries.contains_key(&id.as_u32())
        {
            return;
        }
        let Some(len) = usize::try_from(length).ok().filter(|&n| n != 0) else { return };
        let width = bytes.len() / len;
        if !matches!(width, 1 | 2 | 4 | 8) || bytes.len() % len != 0 { return }
        self.remaining -= bytes.len();
        let (mut low, mut high) = (u64::MAX, 0);
        for chunk in bytes.chunks_exact(width) {
            // Both supported native targets use little endian storage.
            let mut word = [0u8; 8];
            word[..width].copy_from_slice(chunk);
            let value = u64::from_le_bytes(word);
            low = low.min(value);
            high = high.max(value);
        }
        self.entries.insert(id.as_u32(), Extent { length, width, low, high });
    }

    pub(super) fn available(&self, f: &Function) -> bool {
        !self.entries.is_empty() && !f.global_values.is_empty()
    }

    pub(super) fn lookup(&self, f: &Function, facts: &Facts, inst: Inst) -> Option<(u64, u64)> {
        let d = &f.dfg;
        let source = |v: Value| match d.value_def(d.resolve_aliases(v)) {
            ValueDef::Result(i, 0) => Some(i),
            _ => None,
        };
        if d.value_type(d.first_result(inst)) != I64 { return None }
        let load = match d.insts[inst] {
            Data::Unary { opcode: Op::Uextend, arg } => source(arg)?,
            _ => inst,
        };
        let Data::Load { opcode: Op::Load, arg, offset, flags } = d.insts[load] else { return None };
        if i32::from(offset) != 0 || d.mem_flags[flags].with_readonly(false) != MemFlagsData::new() {
            return None;
        }
        let Data::Binary { opcode: Op::Iadd, args: [base, scaled] } = d.insts[source(arg)?] else {
            return None;
        };
        let Data::UnaryGlobalValue { opcode: Op::SymbolValue, global_value } = d.insts[source(base)?]
            else { return None };
        let GlobalValueData::Symbol { name: ExternalName::User(r), offset, tls: false, .. }
            = &f.global_values[global_value] else { return None };
        let name = f.params.user_named_funcs().get(*r)?;
        if name.namespace != 1 || offset.bits() != 0 { return None }
        let entry = self.entries.get(&name.index)?;
        let ty = d.value_type(d.first_result(load));
        if !ty.is_int() || ty.bytes() as usize != entry.width { return None }
        let index = match source(scaled).map(|i| d.insts[i]) {
            Some(Data::Binary { opcode: Op::Ishl, args: [v, shift] }) => {
                let Data::UnaryImm { opcode: Op::Iconst, imm } = d.insts[source(shift)?] else {
                    return None;
                };
                if imm.bits() != i64::from(entry.width.trailing_zeros()) { return None }
                v
            }
            _ if entry.width == 1 => scaled,
            _ => return None,
        };
        if d.value_type(index) != I64 { return None }
        let goal = Form::constant(i128::from(entry.length - 1)).minus(&facts.form(f, index))?;
        facts.proves_range(f, &goal).then_some((entry.low, entry.high))
    }
}
