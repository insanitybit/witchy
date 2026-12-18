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
pub(super) struct Cache {
    saved: BTreeMap<FuncId, Saved>,
    pub workers: Option<super::emit::Pool>,
}

pub(super) struct Generation<'a> {
    old: BTreeMap<FuncId, Saved>,
    pub next: &'a mut Cache,
    remaining: usize,
    data_bytes: usize,
}

impl Cache {
    pub(super) fn begin(&mut self) -> Generation<'_> {
        Generation {
            old: std::mem::take(&mut self.saved),
            next: self,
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
    pub(super) fn hit(&self, id: FuncId, input: &ir::Function) -> bool {
        self.old.get(&id).is_some_and(|saved| saved.input == *input)
    }

    pub(super) fn replay(&mut self, module: &mut ObjectModule, id: FuncId) -> Result<()> {
        let saved = self.old.remove(&id).expect("matched definition");
        module
            .define_function_bytes(id, saved.alignment, &saved.bytes, &saved.relocs)
            .map_err(error)?;
        self.insert(id, saved);
        Ok(())
    }

    pub(super) fn admit(&mut self, input: &ir::Function) -> bool {
        let dfg = &input.dfg;
        let cost =
            dfg.num_insts() + dfg.num_blocks() + dfg.num_values() + dfg.constants.byte_size();
        // A few instructions can still have many call or edge arguments.
        if cost > self.remaining
            || self.next.saved.len() >= 256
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
        if self.next.saved.len() < 256
            && let Some(left) = self.data_bytes.checked_sub(bytes)
        {
            self.data_bytes = left;
            self.next.saved.insert(id, saved);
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
    if cache.hit(id, &ctx.func) {
        cache.replay(module, id)?;
        times.reused_functions += 1;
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
    fn entry_literal_edits_refresh_bytes_and_respect_earlier_reads() {
        let mut session = Session::default();
        let compile = |source: &str, state: Option<&mut Session>| {
            native::compile(source, &[0], None, &|_, _| Ok(()), None, state).unwrap()
        };
        let mut previous = Vec::new();
        for (prefix, entry, reuse) in [
            ("pine", "blue", false),
            ("pine", "gold", true),
            ("mint", "gold", false),
            ("mint", "mint", false),
        ] {
            let source = format!(r#"fn earlier() -> &'static str:
    return "{prefix}"

fn main(out: Console<Write>):
    let text: Text = "{entry}"
    out.print_int(U8.to_u64(earlier().as_bytes()[0]))
    out.print_int(U8.to_u64(text.as_str().as_bytes()[0]))
"#);
            let (object, times) = compile(&source, Some(&mut session));
            let (fresh, _) = compile(&source, None);
            assert_eq!(times.reused_bodies > 0, reuse);
            assert!(object.bytes == fresh.bytes);
            assert!(object.bytes != previous);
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

    #[test]
    fn first_local_helper_edit_keeps_imports_and_checks_their_current_declarations() {
        let library = "pub fn bump(n: U64) -> U64:\n    return n + 1\n";
        let local = "import library 0\nfn helper(v: U64) -> U64:\n    return library.bump(v) + 2\n\nfn main(out: Console<Write>):\n    out.print_int(helper(3))\n";
        let mut session = Session::default();
        let compile = |prefix: &str, text: &str, state: Option<&mut Session>| {
            let source = format!("{prefix}{text}");
            native::compile(
                &source,
                &[0, prefix.len()],
                None,
                &|_, _| Ok(()),
                None,
                state,
            )
        };
        let helper = local.replace("+ 2", "+ 4");
        let main = helper.replace("(3)", "(5)");
        for (i, text) in [local, &helper, &main].into_iter().enumerate() {
            let (object, times) = compile(library, text, Some(&mut session)).unwrap();
            let (fresh, _) = compile(library, text, None).unwrap();
            assert_eq!(object.bytes, fresh.bytes);
            if i > 0 {
                assert!(times.reused_bodies > 0);
            }
        }
        let changed = library.replace("n + 1", "n + 6");
        let (object, _) = compile(&changed, &main, Some(&mut session)).unwrap();
        assert_eq!(
            object.bytes,
            compile(&changed, &main, None).unwrap().0.bytes
        );
        let bad = library.replace("n + 1", "x + 1");
        let refusal = compile(&bad, &main, None).err().expect("bad import");
        assert_eq!(
            compile(&bad, &main, Some(&mut session)).err(),
            Some(refusal)
        );
    }

    #[test]
    fn alternating_helper_edits_keep_the_middle_and_suffix() {
        let mut session = Session::default();
        let compile = |text: &str, session: Option<&mut Session>| {
            native::compile(text, &[0], None, &|_, _| Ok(()), None, session)
        };
        let mut input = String::new();
        for (step, (x, y)) in [(1, 2), (3, 2), (3, 4), (5, 4), (5, 6)].into_iter().enumerate() {
            input = format!(
                "fn first(v: U64) -> U64:
    return v + {x}
fn between(v: U64) -> U64:
    return first(v)
fn last(v: U64) -> U64:
    return between(v) + {y}
fn main(out: Console<Write>):
    out.print_int(last(1))
"
            );
            let (actual, times) = compile(&input, Some(&mut session)).unwrap();
            assert_eq!(actual.bytes, compile(&input, None).unwrap().0.bytes);
            if step >= 3 {
                assert!(times.reused_bodies >= 2, "lost the middle or suffix at edit {step}");
            }
        }
        for bad in [
            input.replace("first(v)", "first(z)"),
            input.replace("first(v: U64)", "first(v: Bool)"),
            input.replace("last(1)", "last(x)"),
        ] {
            let fresh = compile(&bad, None).err().expect("invalid edit");
            assert_eq!(compile(&bad, Some(&mut session)).err(), Some(fresh));
        }
        let changed = input.replace("first(v)", "first(0)");
        assert_eq!(compile(&changed, Some(&mut session)).unwrap().0.bytes,
            compile(&changed, None).unwrap().0.bytes);
    }

    #[test]
    fn sparse_edits_reuse_checked_siblings_but_regenerate_inlined_callers() {
        let mut session = Session::default();
        let source = |x, y| {
            format!(
                "fn first(v: U64) -> U64:
    return v + {x}

fn between(v: U64) -> U64:
    return first(v)

fn last(v: U64) -> U64:
    return between(v) + {y}

fn main(out: Console<Write>):
    out.print_int(last(1))
"
            )
        };
        let compile = |text: &str, session: Option<&mut Session>| {
            native::compile(text, &[0], None, &|_, _| Ok(()), None, session)
        };
        let mut old = Vec::new();
        for (x, y) in [(1, 2), (2, 3), (4, 5)] {
            let input = source(x, y);
            let (actual, times) = compile(&input, Some(&mut session)).unwrap();
            let (fresh, _) = compile(&input, None).unwrap();
            assert_eq!(actual.bytes, fresh.bytes);
            assert_ne!(actual.bytes, old);
            old = actual.bytes;
            if x == 4 {
                // The sibling calls an edited helper, main calls the other.
                // Both type checks still hold. Their callers' CLIF is new.
                assert!(times.reused_bodies >= 2);
                assert!(times.reused_functions < times.functions);
            }
        }
        let original = source(4, 5);
        for invalid in [
            original.replace("return first(v)", "return first(x)"),
            original.replace("first(v: U64)", "first(v: Bool)"),
            original.replace("last(1)", "last(false)"),
        ] {
            let fresh = compile(&invalid, None).err().expect("invalid dependency");
            assert_eq!(compile(&invalid, Some(&mut session)).err(), Some(fresh));
        }
        assert_eq!(compile(&original, Some(&mut session)).unwrap().0.bytes, old);
    }
}
