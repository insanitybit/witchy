//! Reuse the machine code of identical functions in consecutive native
//! build-session requests. The cache lives on the build session and holds
//! no paths, object files, linked addresses, or build permissions.
use super::{Result, error};
use cranelift_codegen::{Context, ir};
use cranelift_module::{FuncId, Module, ModuleReloc};
use cranelift_object::ObjectModule;
use std::collections::BTreeMap;

const DATA_LIMIT: usize = 1024 * 1024;

struct Saved {
    input: ir::Function,
    alignment: u64,
    bytes: Vec<u8>,
    relocs: Vec<ModuleReloc>,
}

#[derive(Default)]
pub(super) struct Cache(BTreeMap<FuncId, Saved>);

pub(super) struct Generation<'a> {
    old: BTreeMap<FuncId, Saved>,
    new: &'a mut BTreeMap<FuncId, Saved>,
    remaining: usize,
    data_bytes: usize,
}

impl Cache {
    pub(super) fn begin(&mut self) -> Generation<'_> {
        Generation {
            old: std::mem::take(&mut self.0),
            new: &mut self.0,
            remaining: 32_768,
            data_bytes: DATA_LIMIT,
        }
    }
}

pub(super) fn relocations(ctx: &Context, id: FuncId) -> Vec<ModuleReloc> {
    ctx.compiled_code()
        .expect("compiled function")
        .buffer
        .relocs()
        .iter()
        .map(|r| ModuleReloc::from_mach_reloc(r, &ctx.func, id))
        .collect()
}

impl Generation<'_> {
    pub(super) fn cold(&self) -> bool {
        self.old.is_empty()
    }

    pub(super) fn admit(&mut self, input: &ir::Function) -> bool {
        let dfg = &input.dfg;
        let cost =
            dfg.num_insts() + dfg.num_blocks() + dfg.num_values() + dfg.constants.byte_size();
        // A few instructions can still have many call or edge arguments.
        if cost > self.remaining
            || self.new.len() >= 256
            || dfg.value_lists.capacity() * size_of::<ir::Value>() > DATA_LIMIT
        {
            return false;
        }
        self.remaining -= cost;
        true
    }

    pub(super) fn compiled(
        &mut self,
        id: FuncId,
        input: ir::Function,
        ctx: &Context,
        relocs: Vec<ModuleReloc>,
    ) {
        let buffer = &ctx.compiled_code().expect("compiled function").buffer;
        self.insert(
            id,
            Saved {
                input,
                alignment: u64::from(buffer.min_alignment),
                bytes: buffer.data().to_vec(),
                relocs,
            },
        );
    }

    fn insert(&mut self, id: FuncId, saved: Saved) {
        // Charge the retained copy. The reusable compilation context can have
        // substantially more spare capacity than this function needs.
        let bytes = saved.input.dfg.value_lists.capacity() * size_of::<ir::Value>()
            + saved.bytes.capacity()
            + saved.relocs.capacity() * size_of::<ModuleReloc>();
        if self.new.len() < 256
            && let Some(left) = self.data_bytes.checked_sub(bytes)
        {
            self.data_bytes = left;
            self.new.insert(id, saved);
        }
    }
}

/// Every request uses the same host ISA and fixed settings in native::object.
/// Compare the whole input to Cranelift, including signature, memory flags,
/// control flow, constant pool and external names. The function ID is only
/// an index. Resolve all relocations in this request's fresh object module.
pub(super) fn define(
    module: &mut ObjectModule,
    id: FuncId,
    ctx: &mut Context,
    generation: Option<&mut Generation<'_>>,
    times: &mut super::Times,
) -> Result<()> {
    let Some(cache) = generation else {
        return module.define_function(id, ctx).map_err(error);
    };
    if !cache.admit(&ctx.func) {
        return module.define_function(id, ctx).map_err(error);
    }
    if let Some(saved) = cache
        .old
        .remove(&id)
        .filter(|saved| saved.input == ctx.func)
    {
        module
            .define_function_bytes(id, saved.alignment, &saved.bytes, &saved.relocs)
            .map_err(error)?;
        times.reused_functions += 1;
        cache.insert(id, saved);
    } else {
        // Compilation mutates its input. Capture it before the Cranelift
        // mid-end and obtain the relocations from the final code afterwards.
        let input = ctx.func.clone();
        module.define_function(id, ctx).map_err(error)?;
        cache.compiled(id, input, ctx, relocations(ctx, id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::compiler::native::{self, build::Session};

    #[test]
    fn unchanged_code_is_relocated_in_a_fresh_module_after_edits() {
        let mut session = Session::default();
        let mut previous = Vec::new();
        for (i, (delta, arg)) in [(1, 6), (1, 7), (4, 7), (4, 7)].into_iter().enumerate() {
            let source = format!(
                "fn add(n: U64) -> U64:
    if n == 0:
        return 0
    return {delta} + add(n - 1)

fn main(out: Console<Write>):
    out.print_int(add({arg}))
    out.print_int(add(3))
    out.print_byte(65)
"
            );
            let compile =
                |state| native::compile(&source, &[0], None, &|_, _| Ok(()), None, state).unwrap();
            let (object, times) = compile(Some(&mut session));
            let (fresh, single) = compile(None);
            assert_eq!(single.reused_functions, 0);
            assert!(object.bytes == fresh.bytes);
            assert_eq!(previous == object.bytes, i == 3);
            match i {
                0 => assert_eq!(times.reused_functions, 0),
                1 => assert!((1..times.functions).contains(&times.reused_functions)),
                2 => assert!(times.reused_functions < times.functions),
                _ => assert_eq!(times.reused_functions, times.functions),
            }
            previous = object.bytes;
        }
    }

    #[test]
    fn suffix_signature_change_invalidates_checked_prefix() {
        let source = "fn earlier() -> U64:
    return later(false)

fn main(out: Console<Write>):
    out.print_int(earlier())

fn later(input: Bool) -> U64:
    return 7
";
        let mut session = Session::default();
        let compile = |source: &str, state: Option<&mut Session>| {
            native::compile(source, &[0], None, &|_, _| Ok(()), None, state)
        };
        let good = compile(source, Some(&mut session)).unwrap().0.bytes;
        let changed = source.replace("input: Bool", "input: U64");
        let fresh = compile(&changed, None)
            .err()
            .expect("argument type mismatch");
        assert_eq!(compile(&changed, Some(&mut session)).err(), Some(fresh));
        assert!(compile(source, Some(&mut session)).unwrap().0.bytes == good);
    }
}
