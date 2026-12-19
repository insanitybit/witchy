use super::{Body, I64, InstBuilder, LANE_BYTES, Result, Value, error, storage::Runtime};
use crate::compiler::logical_body::{Expr, Ty, Value as Logical, WorkerTarget};
use cranelift_codegen::ir::{AbiParam, MemFlagsData, StackSlotData, StackSlotKind};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};

impl Body<'_, '_> {
    /// Adapt the runtime's single input pointer to the selected function's ABI.
    fn task_entry(&mut self, function: FuncId, lanes: u32, input_ty: Ty) -> Result<Value> {
        let mut context = self.module.make_context();
        context.func.signature.params.push(AbiParam::new(I64));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)
            .map_err(error)?;
        let mut builder_context = FunctionBuilderContext::new();
        let target = self
            .module
            .declare_func_in_func(function, &mut context.func);
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        let input = builder.block_params(entry)[0];
        let arguments = if lanes == 0 {
            vec![]
        } else if let Some(ty) = self.layout.vector_pair(input_ty)? {
            vec![builder.ins().load(ty, MemFlagsData::new(), input, 0)]
        } else {
            (0..lanes)
                .map(|lane| {
                    builder
                        .ins()
                        .load(I64, MemFlagsData::new(), input, (lane * LANE_BYTES) as i32)
                })
                .collect::<Vec<_>>()
        };
        builder.ins().call(target, &arguments);
        builder.ins().return_(&[]);
        builder.finalize(self.module.isa().frontend_config());
        self.module
            .define_function(id, &mut context)
            .map_err(error)?;
        let reference = self.module.declare_func_in_func(id, self.fb.func);
        Ok(self.fb.ins().func_addr(I64, reference))
    }

    pub(super) fn spawn_task(
        &mut self,
        result: Ty,
        allocator: &Expr,
        bytes: &Expr,
        entry: &Expr,
    ) -> Result<Vec<Value>> {
        let Logical::Call(call) = &entry.kind else {
            return Err(error("task entry must be a direct call"));
        };
        let [input] = call.args.as_slice() else {
            return Err(error("task entry must take one input"));
        };
        let instance = call
            .instance
            .ok_or_else(|| error("unresolved task entry"))?;
        let function = &self.functions[instance as usize];
        if function.result != Ty::Unit {
            return Err(error("task entry must return unit"));
        }
        let demand = function.inputs[0];
        let function = function.id;
        let grant = self.allocator_grant(allocator)?;
        let bytes = self.one(bytes)?;
        let values = self.abi_lanes(input)?;
        // Charge and evaluate the full logical input, even when the task
        // consumes only one field. The error arm returns all of it.
        use super::super::demand::Input;
        self.charge_frame(values.len() as u32)?;
        let selected;
        let payload = match demand {
            Input::All => values.as_slice(),
            Input::Fields(bits) => {
                selected = super::super::demand::fields(bits).map(|i| values[i]).collect::<Vec<_>>();
                selected.as_slice()
            }
            Input::Omit => &[],
            Input::Constant(_) | Input::Address => return Err(error("task inputs cannot use private call conventions")),
        };
        let lanes = payload.len() as u32;
        let count = self.constant(u64::from(lanes));
        let address = if lanes == 0 {
            self.constant(0)
        } else {
            let size = lanes * LANE_BYTES;
            let slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                size,
                3,
            ));
            for (i, value) in payload.iter().enumerate() {
                self.fb
                    .ins()
                    .stack_store(I64, *value, slot, (i as u32 * LANE_BYTES) as i32);
            }
            self.fb.ins().stack_addr(I64, slot, 0)
        };
        let entry = self.task_entry(function, lanes, input.ty)?;
        let handle =
            self.runtime_value(Runtime::TaskSpawn, &[grant, bytes, entry, address, count])?;
        let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, handle, 0);
        self.result(result, failed, |_| Ok(vec![handle]), |_| Ok(values))
    }

    /// The bytes a thread's result takes in the buffer it hands back, and whether the work
    /// writes it through a result pointer (as `Function::indirect_result` says) rather than
    /// returning its lanes.
    fn thread_result(&self, ty: Ty) -> Result<(u32, bool)> {
        let lanes = self.layout.lanes(ty)?;
        if lanes > super::super::DIRECT_RESULT_WORDS {
            Ok((self.layout.storage(ty)?.size, true))
        } else {
            Ok((lanes * LANE_BYTES, false))
        }
    }

    /// Adapt the runtime's buffer to the work's ABI: read every input lane, run the work,
    /// and write what it gives back at the same address.
    fn thread_entry(&mut self, function: FuncId, params: &[AbiParam], lanes: u32, indirect: bool) -> Result<Value> {
        let mut context = self.module.make_context();
        context.func.signature.params.push(AbiParam::new(I64));
        context.func.signature.params.push(AbiParam::new(I64));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)
            .map_err(error)?;
        let mut builder_context = FunctionBuilderContext::new();
        let target = self.module.declare_func_in_func(function, &mut context.func);
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        let input = builder.block_params(entry)[0];
        let output = builder.block_params(entry)[1];
        // Buffers always carry scalar lanes. Private calls may instead
        // take or return one packed vector. Store it whole on return.
        let mut arguments = Vec::with_capacity(params.len());
        let mut offset = 0;
        if indirect { arguments.push(output); }
        for param in params.iter().skip(usize::from(indirect)) {
            let ty = param.value_type;
            arguments.push(builder.ins().load(ty, MemFlagsData::new(), input, offset as i32));
            offset += ty.bytes();
        }
        if offset != lanes * LANE_BYTES {
            return Err(error("worker parameter layout disagrees with transfer buffer"));
        }
        let call = builder.ins().call(target, &arguments);
        let results = builder.inst_results(call).to_vec();
        for (lane, value) in results.into_iter().enumerate() {
            builder.ins().store(MemFlagsData::new(), value, output, (lane as u32 * LANE_BYTES) as i32);
        }
        builder.ins().return_(&[]);
        builder.finalize(self.module.isa().frontend_config());
        self.module.define_function(id, &mut context).map_err(error)?;
        let reference = self.module.declare_func_in_func(id, self.fb.func);
        Ok(self.fb.ins().func_addr(I64, reference))
    }

    pub(super) fn spawn_thread(&mut self, result: Ty, target: &WorkerTarget, entry: &Expr) -> Result<Vec<Value>> {
        use super::super::demand::Input;
        let Logical::Call(call) = &entry.kind else {
            return Err(error("a worker must be a direct call"));
        };
        let instance = call.instance.ok_or_else(|| error("unresolved thread work"))?;
        let function = &self.functions[instance as usize];
        let (bytes, indirect) = self.thread_result(function.result)?;
        let (grant, charge) = match target {
            WorkerTarget::Dedicated(allocator) => (self.allocator_grant(allocator)?, None),
            WorkerTarget::Pool(args) => (self.one(&args[0])?, Some(self.one(&args[1])?)),
        };
        // Preserve all evaluations and return the entire closure on
        // refusal. A scoped loan is a separate ABI input and never moves.
        let mut capture = Vec::new();
        let mut payload = Vec::new();
        for (index, input) in call.args.iter().enumerate() {
            let values = self.abi_lanes(input)?;
            self.charge_frame(values.len() as u32)?;
            match function.inputs[index] {
                Input::All => payload.extend_from_slice(&values),
                Input::Fields(bits) => payload.extend(super::super::demand::fields(bits).map(|i| values[i])),
                Input::Omit => {}
                Input::Constant(_) | Input::Address => return Err(error("worker inputs cannot use private call conventions")),
            }
            if index == 0 { capture = values; }
        }
        let lanes = payload.len() as u32;
        let count = self.constant(u64::from(lanes));
        let address = if lanes == 0 {
            self.constant(0)
        } else {
            let size = lanes * LANE_BYTES;
            let slot = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3));
            for (i, value) in payload.iter().enumerate() {
                self.fb.ins().stack_store(I64, *value, slot, (i as u32 * LANE_BYTES) as i32);
            }
            self.fb.ins().stack_addr(I64, slot, 0)
        };
        let entry = self.thread_entry(function.id, &function.signature.params, lanes, indirect)?;
        let bytes = self.constant(u64::from(bytes));
        let handle = match charge {
            Some(retained) => self.runtime_value(Runtime::WorkerSubmit, &[grant, entry, address, count, bytes, retained])?,
            None => self.runtime_value(Runtime::ThreadSpawn, &[grant, entry, address, count, bytes])?,
        };
        let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, handle, 0);
        self.result(result, failed, |_| Ok(vec![handle]), |_| Ok(capture))
    }

    pub(super) fn join_thread(&mut self, result: Ty, thread: &Expr) -> Result<Vec<Value>> {
        let handle = self.one(thread)?;
        let (bytes, indirect) = self.thread_result(result)?;
        let size = self.charge_frame(bytes.div_ceil(LANE_BYTES).max(1))?;
        let slot = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3));
        let address = self.fb.ins().stack_addr(I64, slot, 0);
        let count = self.constant(u64::from(bytes));
        self.runtime(Runtime::ThreadJoin, &[handle, address, count])?;
        if indirect {
            return self.load_typed(address, result);
        }
        Ok((0..bytes / LANE_BYTES)
            .map(|lane| self.fb.ins().load(I64, MemFlagsData::new(), address, (lane * LANE_BYTES) as i32))
            .collect())
    }

    pub(super) fn step_task(&mut self, result: Ty, task: &Expr, word: &Expr) -> Result<Vec<Value>> {
        let word = self.one(word)?;
        let handle = self.handle(task)?;
        let token = self.runtime_value(Runtime::TaskStep, &[handle, word])?;
        let status = self.runtime_value(Runtime::TaskStatus, &[handle])?;
        let paused = self.fb.ins().icmp_imm_s(super::IntCC::Equal, status, 1);
        self.result(result, paused, |_| Ok(vec![]), |_| Ok(vec![token]))
    }
}
