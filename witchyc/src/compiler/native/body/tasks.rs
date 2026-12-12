use super::{Body, I64, InstBuilder, LANE_BYTES, Result, Value, error, storage::Runtime};
use crate::compiler::logical_body::{Expr, Ty, Value as Logical};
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
            Input::Constant(_) => return Err(error("task inputs cannot use private call constants")),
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
        if self.layout.vector_pair(ty)?.is_some() {
            return Err(error("a thread's work cannot give back a two-lane vector record (two F64, or U64 low/high or first/second) yet: add another field"));
        }
        let lanes = self.layout.lanes(ty)?;
        if lanes > super::super::DIRECT_RESULT_WORDS {
            Ok((self.layout.storage(ty)?.size, true))
        } else {
            Ok((lanes * LANE_BYTES, false))
        }
    }

    /// Adapt the runtime's buffer to the work's ABI: read every input lane, run the work,
    /// and write what it gives back at the same address.
    fn thread_entry(&mut self, function: FuncId, lanes: u32, indirect: bool) -> Result<Value> {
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
        let mut arguments = (0..lanes)
            .map(|lane| builder.ins().load(I64, MemFlagsData::new(), input, (lane * LANE_BYTES) as i32))
            .collect::<Vec<_>>();
        if indirect {
            arguments.insert(0, output);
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

    pub(super) fn spawn_thread(&mut self, result: Ty, allocator: &Expr, entry: &Expr) -> Result<Vec<Value>> {
        let Logical::Call(call) = &entry.kind else {
            return Err(error("a thread's work must be a direct call"));
        };
        let [input] = call.args.as_slice() else {
            return Err(error("a thread's work must take one input"));
        };
        let instance = call.instance.ok_or_else(|| error("unresolved thread work"))?;
        if self.layout.vector_pair(input.ty)?.is_some() {
            return Err(error("a thread's work cannot take a two-lane vector record (two F64, or U64 low/high or first/second) yet: add another field"));
        }
        let demand = self.functions[instance as usize].inputs[0];
        let given = self.functions[instance as usize].result;
        let (bytes, indirect) = self.thread_result(given)?;
        let function = self.functions[instance as usize].id;
        let grant = self.allocator_grant(allocator)?;
        let values = self.abi_lanes(input)?;
        // As for a task: evaluate the whole input, pass the work only what it reads, and
        // hand the whole input back if the thread cannot start.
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
            Input::Constant(_) => return Err(error("thread inputs cannot use private call constants")),
        };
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
        let entry = self.thread_entry(function, lanes, indirect)?;
        let bytes = self.constant(u64::from(bytes));
        let handle = self.runtime_value(Runtime::ThreadSpawn, &[grant, entry, address, count, bytes])?;
        let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, handle, 0);
        self.result(result, failed, |_| Ok(vec![handle]), |_| Ok(values))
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
