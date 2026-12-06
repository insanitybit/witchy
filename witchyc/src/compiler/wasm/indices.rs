//! One canonical function/type index assignment shared by encoding and receipts.
use super::ir::Program;

pub(super) struct Indices {
    pub print: Option<u32>,
    /// The byte output import; present exactly when `print` is.
    pub print_byte: Option<u32>,
    /// Eight bytes, lowest first, in one call (`console.print_word`): the third output import.
    pub print_word: Option<u32>,
    /// Up to seven bytes of input in one call (`input.next_run()`): the second input import.
    pub read_run: Option<u32>,
    /// The input import: after the three output imports, before the allocator's.
    pub read: Option<u32>,
    /// Per host family: its authorizer's index, followed by one import per operation.
    pub host: [Option<u32>; crate::compiler::host::Family::ALL.len()],
    pub authorize: Option<u32>,
    pub source: u32,
    pub try_alloc: u32,
    pub release: u32,
    pub authorize_type: u32,
    pub helper_types: u32,
    /// Type indices for host operations with arities 3, 4, and 5.
    pub extended_host_types: [Option<u32>; 3],
}
/// Output imports, together or none: a number and a newline, one byte, eight bytes.
const OUTPUT: u32 = 3;
/// Input imports, together or none: one byte, a run of up to seven.
const INPUT: u32 = 2;
const ARITHMETIC_HELPERS: u32 = 6;

impl Indices {
    pub fn defined_functions(program: &Program) -> u32 {
        program.functions.len() as u32 + ARITHMETIC_HELPERS
            + if program.layouts.uses_heap() { super::allocator::HELPERS } else { 0 }
    }

    pub fn check_function_limit(&self, program: &Program) -> Result<(), crate::diagnostic::Diagnostic> {
        if self.source + Self::defined_functions(program) > 4096 {
            return Err(crate::diagnostic::Diagnostic::new("W0403", 0..0, "the program needs more than the 4096 functions a Wasm module may hold, including imports and runtime helpers"));
        }
        Ok(())
    }

    pub fn new(program: &Program) -> Self {
        let heap = program.layouts.uses_heap();
        let print = program.output.then_some(0);
        let print_byte = program.output.then_some(1);
        let print_word = program.output.then_some(2);
        let read = program.input.then_some(OUTPUT * u32::from(program.output));
        let read_run = program.input.then_some(OUTPUT * u32::from(program.output) + 1);
        let mut next = OUTPUT * u32::from(program.output) + INPUT * u32::from(program.input);
        let mut host = [None; crate::compiler::host::Family::ALL.len()];
        for family in crate::compiler::host::Family::ALL {
            if !program.host[family.ordinal()] { continue; }
            host[family.ordinal()] = Some(next);
            next += family.imports();
        }
        let host_imports = next - OUTPUT * u32::from(program.output) - INPUT * u32::from(program.input);
        let authorize = heap.then_some(OUTPUT * u32::from(program.output) + INPUT * u32::from(program.input) + host_imports);
        let source = OUTPUT * u32::from(program.output) + INPUT * u32::from(program.input) + host_imports + u32::from(authorize.is_some());
        let arithmetic = source + program.functions.len() as u32;
        let first_allocator_helper = arithmetic + ARITHMETIC_HELPERS;
        let authorize_type = 3 + program.functions.len() as u32;
        let mut next_type = authorize_type + if heap { 1 + super::allocator::HELPERS } else { 0 };
        let extended_host_types = [3, 4, 5].map(|arity| {
            crate::compiler::host::Family::ALL.iter().any(|family| {
                program.host[family.ordinal()] && family.ops().iter().any(|op| op.arity() == arity)
            }).then(|| {
                let index = next_type;
                next_type += 1;
                index
            })
        });
        Self { print, print_byte, print_word, read_run, read, host, authorize, source,
            try_alloc: first_allocator_helper, release: first_allocator_helper + 1,
            authorize_type, helper_types: authorize_type + 1, extended_host_types }
    }
}
