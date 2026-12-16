//! Overlap independent Cranelift compilations with ordered Witchy lowering.
//! Only the lowering thread sees the module. Definitions and relocations are
//! committed in the original order even if the workers finish out of order.
use super::{Result, Times, code_cache, error};
use cranelift_codegen::{Context, ir, isa::OwnedTargetIsa};
use cranelift_module::{FuncId, Module, ModuleError};
use cranelift_object::ObjectModule;
use std::{collections::VecDeque, sync::mpsc, thread};

const WINDOW: usize = 6;

struct Worker {
    input: mpsc::Sender<Box<Context>>,
    output: mpsc::Receiver<Result<Box<Context>>>,
}

struct Pending {
    id: FuncId,
    worker: usize,
    input: Option<ir::Function>,
}

pub(super) struct Pipeline<'a> {
    generation: Option<code_cache::Generation<'a>>,
    workers: Vec<Worker>,
    threads: Vec<thread::JoinHandle<()>>,
    pending: VecDeque<Pending>,
    next: usize,
}

impl<'a> Pipeline<'a> {
    pub(super) fn new(
        isa: OwnedTargetIsa,
        functions: usize,
        cache: Option<&'a mut code_cache::Cache>,
    ) -> Self {
        let generation = cache.map(code_cache::Cache::begin);
        // A warm edit normally needs only one definition. Avoid creating
        // threads for work already covered by the machine code cache.
        let count =
            if functions >= 16 && generation.as_ref().is_none_or(code_cache::Generation::cold) {
                thread::available_parallelism().map_or(0, |n| n.get().saturating_sub(1).min(2))
            } else {
                0
            };
        let mut workers = Vec::new();
        let mut threads = Vec::new();
        for _ in 0..count {
            let isa = isa.clone();
            let (input, jobs) = mpsc::channel::<Box<Context>>();
            let (results, output) = mpsc::channel();
            let Ok(handle) = thread::Builder::new()
                .stack_size(crate::compiler::COMPILER_STACK)
                .spawn(move || {
                    for mut ctx in jobs {
                        let result = ctx
                            .compile(&*isa, &mut Default::default())
                            .map(|_| ())
                            .map_err(|e| error(ModuleError::from(e)));
                        if results.send(result.map(|_| ctx)).is_err() {
                            break;
                        }
                    }
                })
            else {
                break;
            };
            workers.push(Worker { input, output });
            threads.push(handle);
        }
        Self {
            generation,
            workers,
            threads,
            pending: VecDeque::new(),
            next: 0,
        }
    }

    pub(super) fn define(
        &mut self,
        module: &mut ObjectModule,
        id: FuncId,
        ctx: &mut Context,
        times: &mut Times,
    ) -> Result<()> {
        // Do not hold a window of unusually large bodies or argument lists.
        let dfg = &ctx.func.dfg;
        if self.workers.is_empty()
            || dfg.num_insts() + dfg.num_values() + dfg.num_blocks() > 16_384
            || dfg.value_lists.capacity() > 32_768
            || dfg.constants.byte_size() > 65_536
        {
            self.drain(module)?;
            return code_cache::define(module, id, ctx, self.generation.as_mut(), times);
        }
        let mut job = if self.pending.len() == WINDOW {
            self.publish(module)?
        } else {
            Box::new(module.make_context())
        };
        std::mem::swap(&mut *job, ctx);
        // Cranelift mutates its input. Save the same pre-compilation
        // function as the serial path, subject to the same budget.
        let input = self
            .generation
            .as_mut()
            .and_then(|cache| cache.admit(&job.func).then(|| job.func.clone()));
        self.workers[self.next]
            .input
            .send(job)
            .map_err(|_| error("native code worker stopped"))?;
        self.pending.push_back(Pending {
            id,
            worker: self.next,
            input,
        });
        self.next = (self.next + 1) % self.workers.len();
        Ok(())
    }

    fn publish(&mut self, module: &mut ObjectModule) -> Result<Box<Context>> {
        let Pending { id, worker, input } = self.pending.pop_front().expect("outstanding function");
        let ctx = self.workers[worker]
            .output
            .recv()
            .map_err(|_| error("native code worker stopped"))??;
        let buffer = &ctx.compiled_code().expect("compiled function").buffer;
        let relocs = code_cache::relocations(&ctx, id);
        module
            .define_function_bytes(id, u64::from(buffer.min_alignment), buffer.data(), &relocs)
            .map_err(error)?;
        if let (Some(input), Some(cache)) = (input, &mut self.generation) {
            cache.compiled(id, input, &ctx, relocs);
        }
        Ok(ctx)
    }

    pub(super) fn finish(mut self, module: &mut ObjectModule) -> Result<()> {
        self.drain(module)
    }

    fn drain(&mut self, module: &mut ObjectModule) -> Result<()> {
        while !self.pending.is_empty() {
            self.publish(module)?;
        }
        Ok(())
    }
}

impl Drop for Pipeline<'_> {
    fn drop(&mut self) {
        self.workers.clear();
        let mut failure = None;
        for worker in self.threads.drain(..) {
            if let Err(panic) = worker.join() {
                failure = Some(panic);
            }
        }
        if let Some(panic) = failure
            && !thread::panicking()
        {
            std::panic::resume_unwind(panic);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::compiler::native::{self, build::Session};
    use std::fmt::Write;

    #[test]
    fn ordered_emission_matches_serial_definitions_and_relocation() {
        let mut source = String::new();
        for i in 0..24 {
            writeln!(source, "fn f{i}(n: U64) -> U64:\n    return n + {i}\n").unwrap();
        }
        source.push_str("fn main(out: Console<Write>):\n");
        for i in 0..24 {
            writeln!(source, "    out.print_int(f{i}({}))", 50 - i).unwrap();
        }
        let compile = |state: Option<&mut Session>| {
            native::compile(&source, &[0], None, &|_, _| Ok(()), None, state).unwrap()
        };
        let (parallel, times) = compile(None);
        assert!(times.functions >= 25);
        let mut session = Session::default();
        let first = compile(Some(&mut session)).0;
        assert!(parallel.bytes == first.bytes);
        let mut warm = Session::default();
        native::compile(
            "fn main():\n    return\n",
            &[0],
            None,
            &|_, _| Ok(()),
            None,
            Some(&mut warm),
        )
        .unwrap();
        let serial = compile(Some(&mut warm)).0;
        assert!(parallel.bytes == serial.bytes);
        let (cached, times) = compile(Some(&mut session));
        assert_eq!(times.functions, times.reused_functions);
        assert!(parallel.bytes == cached.bytes);
    }
}
