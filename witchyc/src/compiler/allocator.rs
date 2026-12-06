//! Wasm heap allocation and release. Planning is read-only.
//!
//! Payload addresses point directly into program memory. The allocator keeps
//! search state and extent boundaries in private memory, one byte per quantum.
use super::{allocator_code::Code, indices::Indices, ir::Program};
use std::cell::Cell;

/// Sizes a build may choose. Everything else in the layout follows from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heap {
    /// Pages of program memory; the heap is what lies above `HEAP_LOW`.
    pub pages: u32,
    /// Reserved in the existing build-session configuration.
    pub slots: u64,
    /// Bytes of call frames.
    pub stack: u32,
}
impl Heap {
    pub const DEFAULT: Heap = Heap { pages: 3, slots: 64, stack: 16_384 };
    pub fn checked(self) -> Result<Self, String> {
        if !(3..=16_384).contains(&self.pages) { return Err("heap pages must be between 3 and 16384".into()); }
        if !self.slots.is_power_of_two() || !(64..=1_048_576).contains(&self.slots) {
            return Err("allocation slots must be a power of two between 64 and 1048576".into());
        }
        if self.stack % 8 != 0 || !(1024..=65_536).contains(&self.stack) {
            return Err("stack bytes must be a multiple of 8 between 1024 and 65536".into());
        }
        Ok(self)
    }
    pub fn stack_low(self) -> u32 { STACK_HIGH - self.stack }
    pub fn heap_high(self) -> u64 { self.pages as u64 * 65_536 }
    pub fn heap_bytes(self) -> u64 { self.heap_high() - HEAP_LOW }
    pub fn quanta(self) -> u64 { self.heap_bytes() / QUANTUM }
    pub fn occupancy(self) -> u64 { 64 }
    pub fn metadata_pages(self) -> u32 { (self.occupancy() + self.quanta()).div_ceil(65_536) as u32 }
}
static CHOSEN: std::sync::OnceLock<Heap> = std::sync::OnceLock::new();
thread_local! { static OVERRIDE: Cell<Option<Heap>> = const { Cell::new(None) }; }
/// Chosen once per process, before anything is emitted.
pub fn configure(heap: Heap) -> Result<(), String> {
    CHOSEN.set(heap.checked()?).map_err(|_| "the heap was already configured".to_owned())
}
pub(super) fn heap() -> Heap { OVERRIDE.with(Cell::get).or_else(|| CHOSEN.get().copied()).unwrap_or(Heap::DEFAULT) }
/// Run one request with its own validated memory layout.
pub(super) fn with_heap<T>(heap: Heap, body: impl FnOnce() -> T) -> T {
    let previous = OVERRIDE.with(|cell| cell.replace(Some(heap.checked().expect("validated heap"))));
    let result = body();
    OVERRIDE.with(|cell| cell.set(previous));
    result
}

pub(super) const STACK_HIGH: u32 = 66_560;
pub(super) const HEAP_LOW: u64 = 98_304;
pub(super) const QUANTUM: u64 = 32;
pub(super) const HANDLE: u32 = 2;
/// Only the allocator's helpers name this memory, which the host checks on every module it runs.
pub(super) const METADATA_MEMORY: u8 = 1;
/// The helpers are the last defined functions of a module that has a heap.
pub(super) const HELPERS: u32 = 7;
pub(super) const ELEMENT_CARRIERS: usize = 30;
/// A direct allocation receives an element layout and count. Release receives its byte size.
/// The flag is outside the wasm32 address range and every compiled layout identifier.
pub(super) const DIRECT_STORAGE: u64 = 1 << 62;
const DIRECT_ALIGNMENT_SHIFT: u64 = 32;
const DIRECT_STRIDE_MASK: u64 = u32::MAX as u64;
pub(super) fn direct_layout(stride: u64, alignment: u64) -> u64 {
    debug_assert!(alignment.is_power_of_two() && alignment <= 8);
    // A stride above wasm32's address space can only succeed for an empty allocation.
    DIRECT_STORAGE | (u64::from(alignment.trailing_zeros()) << DIRECT_ALIGNMENT_SHIFT)
        | stride.min(DIRECT_STRIDE_MASK)
}
/// A checked position request uses the allocator grant without allocating a cell.
pub(super) const POSITION_REQUEST: u64 = 1 << 63;
const FREE_QUANTUM: u64 = 8;
const LAST_POSITION: u64 = 40;
/// Repeat an extent marker in every byte of a word.
const REPEAT_BYTE: u64 = 0x0101_0101_0101_0101;
// Allocation boundaries in the allocator's private quantum map for direct pointers.
const DIRECT_START: u64 = 2;
const DIRECT_CONTINUATION: u64 = 3;
// i64 opcodes used below.
const EQZ: u8 = 0x50; const EQ: u8 = 0x51; const NE: u8 = 0x52; const LT: u8 = 0x54; const GT: u8 = 0x56;
const LE: u8 = 0x58; const GE: u8 = 0x5a; const ADD: u8 = 0x7c; const SUB: u8 = 0x7d; const MUL: u8 = 0x7e;
const DIV: u8 = 0x80; const AND: u8 = 0x83;
const SHL: u8 = 0x86; const SHR: u8 = 0x88;
const RETURN: u8 = 0x0f;

pub(super) fn receipt(program: &Program, indices: &Indices) -> String {
    let h = heap();
    let print = indices.print.map(|i| i.to_string()).unwrap_or_else(|| "null".into());
    let authorize = indices.authorize.expect("heap authorizer import");
    let types = program.layouts.buffers().iter().enumerate().map(|(id, buffer)| {
        format!("{{\"buffer_id\":{id},\"allocation_type_id\":{},\"element\":\"{}\",\"stride\":{},\"alignment\":{},\"initialized_operations\":{},\"element_carriers\":{}}}",
            id + 1, buffer.element_name, buffer.stride, buffer.alignment,
            program.layouts.flat(buffer.element).len() <= ELEMENT_CARRIERS, program.layouts.flat(buffer.element).len())
    }).collect::<Vec<_>>().join(",");
    format!("{{\"contract\":\"witchy.typed-buffer.v3\",\"profile\":\"witchy.buffer.v2\",\"memory_pages\":{},\"memory_bytes\":{},\"stack_low\":{},\"stack_high\":{STACK_HIGH},\"heap_low\":{HEAP_LOW},\"heap_high\":{},\"quantum\":{QUANTUM},\"metadata_memory\":{METADATA_MEMORY},\"metadata_pages\":{},\"metadata_slots\":0,\"metadata_entry_bytes\":0,\"metadata_base\":0,\"free_hints\":{FREE_QUANTUM},\"occupancy_base\":{},\"generation_max\":0,\"allocator_handle\":{HANDLE},\"initialization_bitmap_low\":{},\"initialization_bitmap_high\":{},\"element_carrier_limit\":{ELEMENT_CARRIERS},\"imports\":{{\"print\":{print},\"authorize\":{authorize}}},\"helpers\":{{\"type_info\":{},\"validate\":{},\"try_alloc\":{},\"capacity\":{},\"try_release\":{},\"slot_prepare\":{}}},\"type_ids\":[{types}]}}",
        h.pages, h.heap_high(), h.stack_low(), h.heap_high(), h.metadata_pages(), h.occupancy(), h.occupancy() + h.quanta(), h.occupancy() + h.quanta(),
        indices.type_info, indices.validate, indices.try_alloc, indices.capacity, indices.try_release, indices.slot_prepare)
}
pub(super) fn bodies(program: &Program) -> Vec<Vec<u8>> {
    let mut helpers = vec![vec![0, 0x00, 0x0b]; HELPERS as usize];
    let direct = program.layouts.direct_operations;
    let positions = program.layouts.position_ids;
    // The current host reserves seven trailing indices for private heap
    // helpers. Use only the two that direct allocations and positions need.
    if direct || positions {
        helpers[2] = try_alloc(heap(), direct, positions);
    }
    if direct {
        helpers[4] = try_release(heap());
    }
    helpers
}
fn span(c: &mut Code, address: u32, remaining: u32, word: impl Fn(&mut Code), byte: impl Fn(&mut Code)) {
    for (step, body) in [(8u64, &word as &dyn Fn(&mut Code)), (1, &byte)] {
        c.loop_(|c| {
            c.get(remaining); c.i64(step); c.op(LT); c.branch_if(1);
            body(c);
            c.get(address); c.i64(step); c.op(ADD); c.set(address);
            c.get(remaining); c.i64(step); c.op(SUB); c.set(remaining);
            c.branch(0);
        });
    }
}
fn allocation_error(c: &mut Code, error: u64) {
    c.i32(1); c.i64(0); c.i64(error); c.op(RETURN);
}
fn try_alloc(h: Heap, direct: bool, positions: bool) -> Vec<u8> {
    // Parameters: grant, layout, count.
    let (stride, quanta, first, start, cursor, address, word, lowest, remaining) =
        (3, 4, 5, 6, 7, 8, 9, 10, 11);
    let mut c = Code::new(9);
    c.get(0); c.i32(HANDLE); c.op(0x47); c.trap_if();
    if positions {
        c.get(1); c.i64(POSITION_REQUEST); c.op(EQ);
        c.if_(|c| {
            let last = LAST_POSITION;
            c.load_at(last, 0x29, 3); c.set(word);
            c.get(word); c.i64(u64::MAX); c.op(EQ);
            c.if_(|c| allocation_error(c, 1));
            c.get(word); c.i64(1); c.op(ADD); c.set(word);
            c.store_at(last, |c| c.get(word), 0x37, 3);
            c.i32(0); c.get(word); c.i64(0); c.op(RETURN);
        });
    }
    if !direct {
        c.op(0x00);
        return c.finish();
    }
    c.get(1); c.i64(DIRECT_STORAGE); c.op(AND); c.op(EQZ); c.trap_if();
    c.get(1); c.i64(DIRECT_STRIDE_MASK); c.op(AND); c.set(stride);
    c.get(stride); c.op(EQZ); c.get(2); c.op(EQZ); c.op(0x72); // i32.or
    c.if_(|c| {
        // A count remains representable in a wasm32 slice even when its byte extent is zero.
        c.get(2); c.i64(u64::from(u32::MAX)); c.op(GT);
        c.if_(|c| allocation_error(c, 1));
        // Zero bytes need only an aligned, non-null sentinel.
        c.i32(0); c.i64(1); c.get(1); c.i64(DIRECT_ALIGNMENT_SHIFT); c.op(SHR);
        c.i64(3); c.op(AND); c.op(SHL); c.i64(0); c.op(RETURN);
    });
    c.get(2); c.i64(h.heap_bytes()); c.get(stride); c.op(DIV); c.op(GT);
    c.if_(|c| allocation_error(c, 1)); // bound count before multiplying
    c.get(2); c.get(stride); c.op(MUL);
    c.i64(QUANTUM - 1); c.op(ADD); c.i64(5); c.op(SHR); c.set(quanta);

    // First fit. No quantum below the hint is free, so no run starts below it.
    // `start` is where the current free run began; `lowest` the first free quantum seen.
    c.i64(h.quanta()); c.set(first); c.i64(h.quanta()); c.set(lowest);
    c.load_at(FREE_QUANTUM, 0x29, 3); c.set(cursor);
    c.get(cursor); c.set(start);
    c.loop_(|c| {
        c.get(cursor); c.i64(h.quanta()); c.op(GE); c.branch_if(1);
        // Eight quanta at once when the cursor is word-aligned and eight remain.
        c.get(cursor); c.i64(7); c.op(AND); c.op(EQZ);
        c.get(cursor); c.i64(8); c.op(ADD); c.i64(h.quanta()); c.op(LE); c.op(0x71);
        c.if_(|c| {
            c.i64(h.occupancy()); c.get(cursor); c.op(ADD); c.set(address);
            c.load_from(address, 0x29, 0); c.set(word);
            c.get(word); c.i64(REPEAT_BYTE * DIRECT_CONTINUATION); c.op(EQ);
            c.if_(|c| {
                c.get(cursor); c.i64(8); c.op(ADD); c.set(cursor); c.get(cursor); c.set(start);
                c.branch(2); // if/if/loop
            });
            c.get(word); c.op(EQZ);
            c.if_(|c| {
                c.get(lowest); c.i64(h.quanta()); c.op(EQ); c.if_(|c| { c.get(cursor); c.set(lowest); });
                c.get(cursor); c.i64(8); c.op(ADD); c.set(cursor);
                c.get(cursor); c.get(start); c.op(SUB); c.get(quanta); c.op(GE);
                c.if_(|c| { c.get(start); c.set(first); c.branch(4); }); // if/if/if/loop/exit block
                c.branch(2);
            });
        });
        c.i64(h.occupancy()); c.get(cursor); c.op(ADD); c.set(address);
        c.load_from(address, 0x31, 0); c.op(EQZ);
        c.if_else(|c| {
            c.get(lowest); c.i64(h.quanta()); c.op(EQ); c.if_(|c| { c.get(cursor); c.set(lowest); });
            c.get(cursor); c.i64(1); c.op(ADD); c.set(cursor);
            c.get(cursor); c.get(start); c.op(SUB); c.get(quanta); c.op(GE);
            c.if_(|c| { c.get(start); c.set(first); c.branch(3); }); // if/if-else/loop/exit block
        }, |c| { c.get(cursor); c.i64(1); c.op(ADD); c.set(cursor); c.get(cursor); c.set(start); });
        c.branch(0);
    });
    c.get(first); c.i64(h.quanta()); c.op(EQ);
    c.if_(|c| allocation_error(c, 2));

    // Everything fits. Update only the allocator's private extent map.
    c.get(lowest); c.get(first); c.op(EQ);
    c.if_else(|c| c.store_at(FREE_QUANTUM, |c| { c.get(first); c.get(quanta); c.op(ADD); }, 0x37, 3),
        |c| c.store_at(FREE_QUANTUM, |c| c.get(lowest), 0x37, 3));
    c.i64(h.occupancy()); c.get(first); c.op(ADD); c.set(address);
    c.store_to(address, |c| c.i64(DIRECT_START), 0x3c, 0);
    c.get(address); c.i64(1); c.op(ADD); c.set(address);
    c.get(quanta); c.i64(1); c.op(SUB); c.set(remaining);
    span(&mut c, address, remaining,
        |c| c.store_to(address, |c| c.i64(REPEAT_BYTE * DIRECT_CONTINUATION), 0x37, 0),
        |c| c.store_to(address, |c| c.i64(DIRECT_CONTINUATION), 0x3c, 0));
    c.i32(0); // success, payload address, inactive error
    c.i64(HEAP_LOW); c.get(first); c.i64(5); c.op(SHL); c.op(ADD);
    c.i64(0);
    c.finish()
}
/// Return a validated allocation extent to the free-quantum search.
fn free_quanta(c: &mut Code, h: Heap, first: u32, quanta: u32, address: u32, remaining: u32) {
    c.i64(h.occupancy()); c.get(first); c.op(ADD); c.set(address); c.get(quanta); c.set(remaining);
    span(c, address, remaining,
        |c| c.store_to(address, |c| c.i64(0), 0x37, 0),
        |c| c.store_to(address, |c| c.i64(0), 0x3c, 0));
    c.get(first); c.load_at(FREE_QUANTUM, 0x29, 3); c.op(LT);
    c.if_(|c| c.store_at(FREE_QUANTUM, |c| c.get(first), 0x37, 3));
}
fn try_release(h: Heap) -> Vec<u8> {
    // Parameters: payload address and layout size.
    let (quanta, first, remaining, address, size) = (2, 3, 4, 5, 6);
    let mut c = Code::new(5);
    c.get(1); c.i64(DIRECT_STORAGE); c.op(AND); c.op(EQZ); c.trap_if();
    c.get(1); c.i64(!DIRECT_STORAGE); c.op(AND); c.set(size);
    c.get(size); c.i64(h.heap_bytes()); c.op(GT); c.trap_if();
    c.get(size); c.op(EQZ);
    c.if_(|c| { c.i32(0); c.i64(0); c.op(RETURN); });
    c.get(0); c.i64(HEAP_LOW); c.op(LT); c.trap_if();
    c.get(0); c.i64(h.heap_high()); c.op(GE); c.trap_if();
    c.get(0); c.i64(QUANTUM - 1); c.op(AND); c.i64(0); c.op(NE); c.trap_if();
    c.get(0); c.i64(HEAP_LOW); c.op(SUB); c.i64(5); c.op(SHR); c.set(first);
    c.get(size); c.i64(QUANTUM - 1); c.op(ADD); c.i64(5); c.op(SHR); c.set(quanta);
    c.get(first); c.get(quanta); c.op(ADD); c.i64(h.quanta()); c.op(GT); c.trap_if();
    c.i64(h.occupancy()); c.get(first); c.op(ADD); c.set(address);
    c.load_from(address, 0x31, 0); c.i64(DIRECT_START); c.op(NE); c.trap_if();
    c.get(address); c.i64(1); c.op(ADD); c.set(address);
    c.get(quanta); c.i64(1); c.op(SUB); c.set(remaining);
    span(&mut c, address, remaining,
        |c| { c.load_from(address, 0x29, 0); c.i64(REPEAT_BYTE * DIRECT_CONTINUATION); c.op(NE); c.trap_if(); },
        |c| { c.load_from(address, 0x31, 0); c.i64(DIRECT_CONTINUATION); c.op(NE); c.trap_if(); });
    c.get(first); c.get(quanta); c.op(ADD); c.i64(h.quanta()); c.op(LT);
    c.if_(|c| { c.load_from(address, 0x31, 0); c.i64(DIRECT_CONTINUATION); c.op(EQ); c.trap_if(); });
    free_quanta(&mut c, h, first, quanta, address, remaining);
    c.i32(0); c.i64(0);
    c.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Instruction {
        opcode: u8,
        operand: u64,
    }

    struct Block {
        opener: usize,
        exits: Vec<usize>,
    }

    struct DecodedHelper {
        instructions: Vec<Instruction>,
        local_count: usize,
    }

    fn read_leb(body: &[u8], at: &mut usize, signed: bool) -> u64 {
        let (mut value, mut shift) = (0u64, 0u32);
        loop {
            let byte = body[*at];
            *at += 1;
            if shift < 64 { value |= u64::from(byte & 127) << shift; }
            shift += 7;
            if byte & 128 == 0 {
                if signed && shift < 64 && byte & 64 != 0 { value |= u64::MAX << shift; }
                return value;
            }
        }
    }

    fn decode(body: Vec<u8>) -> DecodedHelper {
        let leb = |at: &mut usize, signed| read_leb(&body, at, signed);
        // Locals: the arguments, then the one declared run of i64.
        let mut at = 0;
        let groups = leb(&mut at, false);
        assert!(groups <= 1, "allocator helper declares at most one group of locals");
        let local_count = if groups == 1 {
            let count = leb(&mut at, false);
            assert_eq!(body[at], 0x7e);
            at += 1;
            count as usize
        } else {
            0
        };
        // Resolve every structured branch once, using the lexical block stack.
        let mut instructions: Vec<Instruction> = Vec::new();
        let mut open: Vec<Block> = Vec::new();
        while at < body.len() {
            let mut opcode = body[at];
            at += 1;
            let index = instructions.len();
            let next = (index + 1) as u64;
            let operand = match opcode {
                0x02..=0x04 => {
                    assert_eq!(body[at], 0x40, "allocator helper blocks have no results");
                    at += 1;
                    open.push(Block { opener: index, exits: Vec::new() });
                    0
                }
                0x05 => {
                    let block = open.last_mut().unwrap();
                    let opener = &mut instructions[block.opener];
                    assert_eq!((opener.opcode, opener.operand), (0x04, 0), "else requires a fresh if");
                    opener.operand = next;
                    block.exits.push(index);
                    0
                }
                0x0b => {
                    if let Some(Block { opener, exits }) = open.pop() {
                        let first = &mut instructions[opener];
                        if first.opcode == 0x04 && first.operand == 0 {
                            first.operand = next;
                        }
                        for exit in exits {
                            instructions[exit].operand = next;
                        }
                    } else {
                        assert_eq!(at, body.len(), "the function end is the final byte");
                        opcode = 0x0f;
                    }
                    0
                }
                0x0c | 0x0d => {
                    let depth = leb(&mut at, false) as usize;
                    let block_index = open.len() - depth - 1;
                    let block = &mut open[block_index];
                    if instructions[block.opener].opcode == 0x03 {
                        (block.opener + 1) as u64
                    } else {
                        block.exits.push(index);
                        0
                    }
                }
                0x20 | 0x21 => leb(&mut at, false),
                0x41 => leb(&mut at, true) & 0xffff_ffff,
                0x42 => leb(&mut at, true),
                0x29 | 0x31 | 0x35 | 0x37 | 0x3c | 0x3e => {
                    let align = leb(&mut at, false);
                    assert_eq!((align & 0x40, leb(&mut at, false), leb(&mut at, false)), (0x40, 1, 0), "a helper names memory 1 at offset 0");
                    0
                }
                _ => 0,
            };
            instructions.push(Instruction { opcode, operand });
        }
        assert!(open.is_empty(), "unclosed allocator helper block");
        DecodedHelper { instructions, local_count }
    }

    #[derive(Default)]
    struct Interpreter {
        locals: Vec<u64>,
        stack: Vec<u64>,
    }

    impl Interpreter {
        /// Run a decoded helper on metadata memory, returning `None` for a trap.
        /// The engine admits only the helper instructions below, all on memory 1.
        fn run(&mut self, helper: &DecodedHelper, arguments: &[u64], memory: &mut [u8]) -> Option<&[u64]> {
            let DecodedHelper { instructions, local_count } = helper;
            let Self { locals, stack } = self;
            locals.clear();
            locals.extend_from_slice(arguments);
            locals.resize(arguments.len() + *local_count, 0);
            stack.clear();
            let mut at = 0;
            let mut steps = 0u64;
            while at < instructions.len() {
                steps += 1; assert!(steps < 50_000_000, "a helper that does not end");
                let Instruction { opcode: op, operand } = instructions[at];
                at += 1;
                macro_rules! two {
                    ($a:ident, $b:ident => $result:expr) => {{
                        let $b = stack.pop().unwrap();
                        let left = stack.last_mut().unwrap();
                        let $a = *left;
                        *left = $result;
                    }};
                }
                match op {
                    0x00 => return None,
                    0x02 | 0x03 | 0x0b => {}
                    0x04 => {
                        if stack.pop().unwrap() == 0 { at = operand as usize; }
                    }
                    0x05 | 0x0c => at = operand as usize,
                    0x0d => {
                        if stack.pop().unwrap() != 0 { at = operand as usize; }
                    }
                    0x0f => return Some(stack.as_slice()),
                    0x1b => {
                        let condition = stack.pop().unwrap();
                        let otherwise = stack.pop().unwrap();
                        let selected = stack.last_mut().unwrap();
                        if condition == 0 { *selected = otherwise; }
                    }
                    0x20 => stack.push(locals[operand as usize]),
                    0x21 => locals[operand as usize] = stack.pop().unwrap(),
                    0x41 | 0x42 => stack.push(operand),
                    0x29 | 0x31 | 0x35 => {
                        let top = stack.last_mut().unwrap();
                        let source = memory.get(*top as usize..)?;
                        *top = match op {
                            0x29 => u64::from_le_bytes(*source.first_chunk::<8>()?),
                            0x31 => u64::from(*source.first()?),
                            _ => u64::from(u32::from_le_bytes(*source.first_chunk::<4>()?)),
                        };
                    }
                    0x37 | 0x3c | 0x3e => {
                        let value = stack.pop().unwrap();
                        let address = stack.pop().unwrap() as usize;
                        let destination = memory.get_mut(address..)?;
                        match op {
                            0x37 => *destination.first_chunk_mut::<8>()? = value.to_le_bytes(),
                            0x3c => *destination.first_mut()? = value as u8,
                            _ => unreachable!(),
                        }
                    }
                    0x45 | 0x50 => {
                        let top = stack.last_mut().unwrap();
                        *top = u64::from(*top == 0);
                    }
                    0x47 | 0x52 => two!(a, b => u64::from(a != b)),
                    0x51 => two!(a, b => u64::from(a == b)),
                    0x54 => two!(a, b => u64::from(a < b)),
                    0x56 => two!(a, b => u64::from(a > b)),
                    0x58 => two!(a, b => u64::from(a <= b)),
                    0x5a => two!(a, b => u64::from(a >= b)),
                    0x71 | 0x83 => two!(a, b => a & b),
                    0x72 | 0x84 => two!(a, b => a | b),
                    0x7c => two!(a, b => a.wrapping_add(b)),
                    0x7d => two!(a, b => a.wrapping_sub(b)),
                    0x7e => two!(a, b => a.wrapping_mul(b)),
                    0x80 | 0x82 => {
                        let right = stack.pop().unwrap();
                        let left = stack.last_mut().unwrap();
                        if right == 0 { return None; }
                        *left = if op == 0x80 { *left / right } else { *left % right };
                    }
                    0x85 => two!(a, b => a ^ b),
                    0x86 => two!(a, b => a << (b & 63)),
                    0x88 => two!(a, b => a >> (b & 63)),
                    0xa7 => *stack.last_mut().unwrap() &= 0xffff_ffff,
                    other => panic!("an instruction no helper has: {other:#x}"),
                }
            }
            Some(stack.as_slice())
        }
    }
    #[test]
    fn position_exhaustion_preserves_the_final_identity() {
        let h = Heap::DEFAULT;
        let allocate = decode(try_alloc(h, false, true));
        let mut memory = vec![0; h.metadata_pages() as usize * 65_536];
        let counter = (LAST_POSITION) as usize;
        memory[counter..counter + 8].copy_from_slice(&(u64::MAX - 1).to_le_bytes());
        let mut interpreter = Interpreter::default();
        let request = [u64::from(HANDLE), POSITION_REQUEST, 0];
        assert_eq!(interpreter.run(&allocate, &request, &mut memory), Some([0, u64::MAX, 0].as_slice()));
        for _ in 0..2 {
            assert_eq!(interpreter.run(&allocate, &request, &mut memory), Some([1, 0, 1].as_slice()));
        }
        assert_eq!(memory[counter..counter + 8], u64::MAX.to_le_bytes());
        assert!(memory[counter + 8..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn direct_allocation_decodes_layout_without_nominal_types() {
        let h = Heap::DEFAULT;
        let allocate = decode(try_alloc(h, true, false));
        let mut memory = vec![0; h.metadata_pages() as usize * 65_536];
        let mut interpreter = Interpreter::default();
        for (stride, alignment, count, expected) in [
            (0, 4, u64::from(u32::MAX), [0, 4, 0]),
            (0, 4, u64::from(u32::MAX) + 1, [1, 0, 1]),
            (1 << 33, 8, 0, [0, 8, 0]),
            (1 << 33, 8, 1, [1, 0, 1]),
            (24, 8, 2, [0, HEAP_LOW, 0]),
        ] {
            let request = [u64::from(HANDLE), direct_layout(stride, alignment), count];
            assert_eq!(interpreter.run(&allocate, &request, &mut memory), Some(expected.as_slice()));
        }
        assert!(interpreter.run(&allocate, &[u64::from(HANDLE), 1, 1], &mut memory).is_none());
    }

    #[test]
    fn direct_allocations_reuse_extents_without_a_slot_limit() {
        let h = Heap::DEFAULT;
        let allocate = decode(try_alloc(h, true, false));
        let release = decode(try_release(h));
        let mut memory = vec![0; h.metadata_pages() as usize * 65_536];
        let mut interpreter = Interpreter::default();
        let layout = direct_layout(8, 8);
        let mut run = |count, memory: &mut [u8]| {
            let result = interpreter.run(&allocate, &[u64::from(HANDLE), layout, count], memory).unwrap();
            assert_eq!(result[0], 0);
            result[1]
        };
        assert_eq!(run(0, &mut memory), 8);
        let owners: Vec<_> = (0..128).map(|_| run(9, &mut memory)).collect();
        assert!(owners.iter().all(|p| p.is_multiple_of(8)));
        assert!(owners.windows(2).all(|pair| pair[1] >= pair[0] + 72));
        // A wrong extent cannot partially release a live allocation.
        let saved = memory.clone();
        assert!(interpreter.run(&release, &[owners[0], DIRECT_STORAGE | 32], &mut memory).is_none());
        assert_eq!(memory, saved);
        for p in owners {
            assert_eq!(interpreter.run(&release, &[p, DIRECT_STORAGE | 72], &mut memory), Some([0, 0].as_slice()));
        }
        assert_eq!(interpreter.run(&release, &[8, DIRECT_STORAGE], &mut memory), Some([0, 0].as_slice()));
        assert!(memory.iter().all(|b| *b == 0));
        let again = interpreter.run(&allocate, &[u64::from(HANDLE), layout, 9], &mut memory).unwrap();
        assert_eq!(again, [0, HEAP_LOW, 0]);
    }

    #[test]
    fn fragmented_extents_match_first_fit() {
        let heap = Heap::DEFAULT;
        let allocate = decode(try_alloc(heap, true, false));
        let release = decode(try_release(heap));
        let mut memory = vec![0; heap.metadata_pages() as usize * 65_536];
        let mut used = vec![false; heap.quanta() as usize];
        let mut live: Vec<(usize, usize)> = Vec::new();
        let mut interpreter = Interpreter::default();
        let mut seed = 0x4f36c651_u32;
        let (mut releases, mut refusals) = (0, 0);
        for _ in 0..576 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let choice = seed >> 16;
            if !live.is_empty() && choice % 4 == 0 {
                let (start, length) = live.swap_remove((choice >> 2) as usize % live.len());
                let addr = HEAP_LOW + start as u64 * QUANTUM;
                let request = [addr, DIRECT_STORAGE | (length as u64 * QUANTUM)];
                assert_eq!(interpreter.run(&release, &request, &mut memory), Some([0, 0].as_slice()));
                used[start..start + length].fill(false);
                releases += 1;
            } else {
                let length = 1 + (choice >> 2) as usize % 192;
                let mut run = 0;
                let expected = used.iter().position(|&occupied| {
                    run = if occupied { 0 } else { run + 1 };
                    run == length
                });
                let request = [u64::from(HANDLE), direct_layout(QUANTUM, 8), length as u64];
                let answer = interpreter.run(&allocate, &request, &mut memory).unwrap();
                if let Some(end) = expected {
                    let start = end + 1 - length;
                    assert_eq!(answer, [0, HEAP_LOW + start as u64 * QUANTUM, 0]);
                    used[start..start + length].fill(true);
                    live.push((start, length));
                } else {
                    assert_eq!(answer, [1, 0, 2]);
                    refusals += 1;
                }
            }
            let map = &memory[heap.occupancy() as usize..][..used.len()];
            assert!(map.iter().zip(&used).all(|(&byte, &occupied)| (byte != 0) == occupied));
        }
        assert!(releases > 32 && refusals > 32);
    }

    #[test]
    fn layout_regions_are_ordered_and_fit_their_pages() {
        for heap in [Heap::DEFAULT, Heap { pages: 5, slots: 128, stack: 4096 }, Heap { pages: 16_384, slots: 1_048_576, stack: 65_536 }] {
            let h = heap.checked().expect("supported sizes");
            assert!(h.stack_low() >= 1024 && h.stack_low() < STACK_HIGH && (STACK_HIGH as u64) <= HEAP_LOW);
            assert_eq!(h.heap_bytes() % QUANTUM, 0);
            assert!(h.occupancy() >= LAST_POSITION + 8);
            assert!(h.occupancy() + h.quanta() <= h.metadata_pages() as u64 * 65_536);
            assert!(h.occupancy() + h.quanta() < 1 << 31 && h.heap_high() <= 1 << 30);
        }
        assert_eq!((Heap::DEFAULT.occupancy(), Heap::DEFAULT.metadata_pages()), (64, 1));
    }
    #[test]
    fn unsupported_sizes_are_refused() {
        for heap in [Heap { pages: 2, ..Heap::DEFAULT }, Heap { pages: 16_385, ..Heap::DEFAULT }, Heap { slots: 96, ..Heap::DEFAULT },
            Heap { slots: 32, ..Heap::DEFAULT }, Heap { stack: 1020, ..Heap::DEFAULT }, Heap { stack: 65_544, ..Heap::DEFAULT }] {
            assert!(heap.checked().is_err(), "{heap:?}");
        }
    }
    #[test]
    fn a_thread_can_build_with_its_own_sizes() {
        let chosen = Heap { pages: 9, slots: 256, stack: 2048 };
        assert_eq!(with_heap(chosen, heap), chosen);
        assert_eq!(heap(), Heap::DEFAULT);
    }
}
