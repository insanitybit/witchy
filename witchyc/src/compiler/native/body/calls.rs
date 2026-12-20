use super::{Body, InstBuilder, Result, Value, error};
use crate::compiler::logical_body::{Expr, InstanceCall, Ty, Value as Logical};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_module::Module;

impl Body<'_, '_> {
    pub(super) fn has_plain_arguments(&self, call: &InstanceCall) -> bool {
        call.args
            .iter()
            .all(|arg| self.layout.is_plain_data(arg.ty))
    }

    // A return area can be the final local slot when the callee has no
    // way to observe it. Arguments see the old value, including any moved
    // owner, before the call writes its complete result. A private slot
    // cannot be reached through a second argument or a retained pointer.
    pub(super) fn result_into_local(&mut self, id: u32, value: &Expr, initial: bool) -> Result<bool> {
        let Logical::Call(call) = &value.kind else { return Ok(false) };
        if !matches!(self.locals[id as usize], super::Local::Stack(_, ty) if ty == call.result)
            || !self.functions[call.instance.expect("specialized call") as usize].indirect_result()
        {
            return Ok(false);
        }
        let private = self.loops.destinations && !self.addressed.contains(&id);
        // The original path for a definition with only flattened inputs
        // also works if the local is borrowed later.
        if !(private || initial && matches!(value.ty, Ty::Aggregate(_)) && self.has_plain_arguments(call)) {
            return Ok(false);
        }
        let dest = self.local_address(id)?;
        self.emit_call(call, Some(dest))?;
        self.forget_local(id);
        Ok(true)
    }

    pub(super) fn emit_call(
        &mut self,
        call: &InstanceCall,
        destination: Option<Value>,
    ) -> Result<Vec<Value>> {
        let values = self.emit_call_carriers(call, destination)?;
        if values.first().is_some_and(|&v| self.fb.func.dfg.value_type(v).is_vector()) {
            let mut words = Vec::with_capacity(2 * values.len());
            for v in values {
                words.extend(self.vector_pair_words(v));
            }
            return Ok(words);
        }
        Ok(values)
    }

    pub(super) fn emit_call_carriers(
        &mut self,
        call: &InstanceCall,
        destination: Option<Value>,
    ) -> Result<Vec<Value>> {
        let instance = call
            .instance
            .ok_or_else(|| error("unresolved function instance"))?;
        let callee = &self.functions[instance as usize];
        debug_assert!(!callee.arm_result || destination.is_some());
        // Tabulation proves totality of the callee only. Preserve the
        // argument's effects, including traps, exactly once at this site.
        if let Some(table) = &callee.byte_table
            && let [arg] = call.args.as_slice()
            && destination.is_none()
        {
            use cranelift_codegen::ir::{MemFlagsData, types::{I8, I64}};
            let argument = self.one(arg)?;
            let byte = self.fb.ins().ireduce(I8, argument);
            let index = self.fb.ins().uextend(I64, byte);
            let data = table.data(self.module, self.tables)?;
            let global = self.module.declare_data_in_func(data, self.fb.func);
            let base = self.fb.ins().symbol_value(I64, global);
            let address = self.fb.ins().iadd(base, index);
            let flags = MemFlagsData::new().with_readonly(true);
            let value = self.fb.ins().load(I8, flags, address, 0);
            return Ok(vec![self.fb.ins().uextend(I64, value)]);
        }
        let reference = self.module.declare_func_in_func(callee.id, self.fb.func);
        let result_lanes = callee.output_lanes;
        let result_ty = callee.result;
        let mut args = Vec::new();
        let mut temporary = None;
        if (callee.result_fields.is_some() || callee.bundle_result || callee.wide_result)
            && result_lanes > super::super::DIRECT_RESULT_WORDS
        {
            // Eliminating the physical return area preserves the logical charge.
            self.charge_frame(result_lanes)?;
        }
        if let Some(addr) = destination {
            // A forwarded result still counts toward the caller's logical frame limit.
            self.charge_frame(result_lanes)?;
            args.push(addr);
        } else if callee.indirect_result() {
            let addr = self.scratch(result_ty)?;
            args.push(addr);
            temporary = Some(addr);
        }
        let mut by_value = None;
        let mut taken = Vec::new();
        for (i, arg) in call.args.iter().enumerate() {
            use super::super::demand::Input;
            let keep = callee.inputs[i];
            // A computed constant can still have checked subexpressions.
            // Elide only literal and bare immutable scalar reads.
            if matches!(keep, Input::Constant(_))
                && (matches!(arg.kind, Logical::U64(_) | Logical::Bool(_))
                    || super::super::demand::forwarded(arg).is_some())
            {
                continue;
            }
            if keep == Input::Omit && super::super::demand::forwarded(arg).is_some() { continue; }
            if keep == Input::Address {
                args.push(self.record_argument(call, i, destination, &mut taken)?);
                continue;
            }
            let start = args.len();
            if let super::super::inline::loan_reads::Passing::Word(slot) = callee.passing
                && usize::from(slot) == i
            {
                by_value = Some(start);
            }
            if keep == Input::All
                && callee.bundle_args
                && let Some((ty, _)) = super::lanes::carrier(self.layout, arg.ty)
            {
                args.extend(self.bundle(arg, ty)?);
            } else if self.layout.vector_pair(arg.ty)?.is_some() {
                args.push(self.vector_pair_expr(arg)?);
            } else {
                args.extend(self.abi_lanes(arg)?);
            }
            match keep {
                Input::Omit | Input::Constant(_) => args.truncate(start),
                Input::Fields(bits) => {
                    // Ascending indices make compaction safe in place.
                    for (to, from) in super::super::demand::fields(bits).enumerate() {
                        args[start + to] = args[start + from];
                    }
                    args.truncate(start + bits.count_ones() as usize);
                }
                Input::All | Input::Address => {}
            }
        }
        // Read the final value of the initialized local at call entry,
        // after every argument effect and before the call itself.
        if let Some(column) = by_value {
            args[column] = self.load_word(args[column]);
        }
        if let Some(index) = &callee.index {
            if index.uses_index() { args.push(self.index_argument(call)); }
            if let Some(mask) = index.path_argument(call) { args.push(self.constant(mask)); }
        }
        // Each nested argument has already applied its own write barrier.
        if !self.has_plain_arguments(call) {
            self.reads.clear();
        }
        if destination.is_none() && temporary.is_none() && callee.result_fields.is_none()
            && !callee.wide_result
            && let Some(values) = self.guarded_path(call, reference, &args)
        {
            return Ok(values);
        }
        let inst = self.fb.ins().call(reference, &args);
        self.spare_slots.append(&mut taken);
        if let Some(bits) = callee.result_fields {
            // Restore logical positions for set() and match_sum(). All
            // uses agree on this private mask, including packed arms.
            let mut words = vec![self.constant(0); result_lanes as usize];
            for (index, &word) in super::super::demand::fields(bits).zip(self.fb.inst_results(inst)) {
                words[index] = word;
            }
            return Ok(words);
        }
        Ok(match temporary {
            Some(addr) => self.load_typed(addr, result_ty)?,
            None => self.fb.inst_results(inst).to_vec(),
        })
    }

    pub(super) fn emit_entry_return(&mut self, expr: Option<&Expr>) -> Result<()> {
        let zero = self.constant(0);
        let status = match expr {
            Some(expr) if expr.ty == Ty::Unit => {
                self.abi_lanes(expr)?;
                zero
            }
            Some(expr) => {
                let lanes = self.abi_lanes(expr)?;
                let [tag, code] = lanes[..] else {
                    return Err(error("expected a two-lane result from native main"));
                };
                let one = self.constant(1);
                let offset = self.fb.ins().iadd_imm_s(code, -1);
                let in_range = self.fb.ins().icmp_imm_u(IntCC::UnsignedLessThan, offset, 255);
                let failure = self.fb.ins().select(in_range, code, one);
                self.fb.ins().select(tag, failure, zero)
            }
            None => zero,
        };
        self.fb.ins().return_(&[status]);
        Ok(())
    }

    pub(super) fn emit_return(&mut self, expr: &Expr) -> Result<()> {
        if self.entry_grants.is_some() {
            return self.emit_entry_return(Some(expr));
        }
        if let Some(bits) = self.abi.result_fields {
            // Evaluate every field, including trapping or effectful producers.
            let words = self.abi_lanes(expr)?;
            let kept: Vec<_> = super::super::demand::fields(bits).map(|i| words[i]).collect();
            self.fb.ins().return_(&kept);
            return Ok(());
        }
        if self.abi.bundle_result {
            let (ty, _) = super::lanes::carrier(self.layout, expr.ty).expect("private array return");
            let values = self.bundle(expr, ty)?;
            self.fb.ins().return_(&values);
            return Ok(());
        }
        if self.abi.vector_pair_result {
            let vector = self.vector_pair_expr(expr)?;
            self.fb.ins().return_(&[vector]);
            return Ok(());
        }
        let Some(slot) = self.return_slot else {
            let lanes = self.abi_lanes(expr)?;
            self.fb.ins().return_(&lanes);
            return Ok(());
        };

        // A call in return position can fill our caller's result slot directly.
        if let Logical::Call(call) = &expr.kind
            && self.functions[call.instance.unwrap() as usize].indirect_result()
        {
            debug_assert!(self.abi.arm_result || !self.functions[call.instance.unwrap() as usize].arm_result);
            self.emit_call(call, Some(slot))?;
        } else if self.abi.arm_result && let Logical::Sum { arm, payload } = &expr.kind {
            // Only the selected arm's typed fields will be read. The
            // caller's private return area cannot alias the arguments.
            let at = self.fb.ins().iadd_imm_s(slot, i64::from(super::LANE_BYTES));
            self.store_value(at, payload)?;
            let tag = self.constant(u64::from(*arm));
            self.fb.ins().store(super::MemFlagsData::new(), tag, slot, 0);
        } else if !self.store_bundle_result(slot, expr)? {
            self.store_value(slot, expr)?;
        }
        self.fb.ins().return_(&[]);
        Ok(())
    }
}
