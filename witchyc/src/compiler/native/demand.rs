//! Backward demand for private parameters. A bare local forwarded to another
//! parameter is live only if that parameter is live. Projected accesses can
//! trap, so they and all other producers still execute at the call site.
use crate::compiler::{
    instances::Plan,
    logical_body::{Binary, Bits, Expr, Pointee, Stmt, Ty, Value},
    logical_place::Place,
};
use crate::compiler::{logical_body::InstanceCall, logical_visit::Visit};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn forwarded(arg: &Expr) -> Option<usize> {
    match &arg.kind {
        Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => Some(p.root as usize),
        Value::Address(p) if p.projections.is_empty() => Some(p.root as usize),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Omit,
    Constant(u64),
    Fields(u64),
    All,
    // The address of storage that holds the whole value. Nothing writes it
    // during the call, and no result slot of the call overlaps it.
    Address,
}

// A record that would take more words than there are argument registers.
const ADDRESS_WORDS: u32 = 8;

// Pass a record that its callee keeps in memory by the address of the
// caller's copy. A parameter is never assigned in the source language, so
// the callee only reads it. Task adapters copy their payload word by word,
// and a suspended callee can outlive an ordinary caller's frame. A record
// whose fields are passed in words of their own (`Fields`) stays as it is.
pub(super) fn by_address(plan: &Plan, layout: &super::layout::Layout<'_>, private: &mut Private) -> super::Result<()> {
    let Some(adapters) = &private.adapters else { return Ok(()) };
    for (i, instance) in plan.instances.iter().enumerate() {
        let f = &instance.function;
        if i == plan.main as usize || f.suspends || adapters.contains(&i) { continue; }
        for (&ty, input) in f.params.iter().zip(&mut private.inputs[i]) {
            if *input == Input::All && matches!(ty, Ty::Aggregate(_)) && layout.lanes(ty)? > ADDRESS_WORDS {
                *input = Input::Address;
            }
        }
    }
    Ok(())
}

// Use the same low-to-high order for direct calls, task payloads and
// parameter reconstruction. Record bits denote scalar fields. A tagged
// result uses bit zero for the tag and higher bits for packed union words.
pub(super) fn fields(mut bits: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let field = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        Some(field)
    })
}

// Only a simple, typed allocator operand at a runtime grant use may
// lose its address. Expressions and all identity-observing uses stay live.
pub(super) fn marker(arg: &Expr) -> bool {
    use crate::compiler::logical_body::{Pointee, Ty};
    matches!(
        arg.ty,
        Ty::Borrow {
            pointee: Pointee::Allocator,
            ..
        }
    ) && forwarded(arg).is_some()
}

// Meet over all incoming calls. A recursive edge can propagate a literal
// from outside its component, but a cycle alone establishes no constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Consensus {
    Unseen,
    Literal(u64),
    // Keep the hull of the caller intervals alongside the fixed bits.
    // For example 3 and 6 share bit 1, but the bits alone allow 2 and 7.
    Integer { zero: u64, one: u64, low: u64, high: u64 },
    // Zero-valued fields common to all calls and the valid lane mask.
    // These are facts about a whole private argument, never integer bits.
    ZeroFields(u64, u64),
    // Bounds on the descriptor length, never on its pointer or contents.
    Extent(u32, u32),
    // Only an explicitly represented discriminant. A niche can never
    // supply the payload bits from its variant number.
    Tag(u8),
    Dynamic,
}

impl Consensus {
    fn masks(self) -> Option<(u64, u64)> {
        match self {
            Self::Literal(n) => Some((!n, n)),
            Self::Integer { zero, one, .. } => Some((zero, one)),
            Self::Dynamic => Some((0, 0)),
            _ => None,
        }
    }

    fn known(zero: u64, one: u64) -> Self {
        debug_assert_eq!(zero & one, 0);
        Self::integer(zero, one, one, !zero)
    }

    fn integer(zero: u64, one: u64, low: u64, high: u64) -> Self {
        debug_assert!(one <= low && low <= high && high <= !zero);
        if low == high {
            Self::Literal(low)
        } else if low == 0 && high == u64::MAX {
            Self::Dynamic
        } else {
            Self::Integer { zero, one, low, high }
        }
    }

    fn interval(lo: u64, hi: u64, maximum: u64) -> Self {
        if hi > maximum || lo > hi {
            return Self::Dynamic;
        }
        // Only the common prefix is fixed throughout an interval.
        let prefix = u64::MAX.checked_shl(64 - (lo ^ hi).leading_zeros()).unwrap_or(0);
        Self::integer(!lo & prefix, lo & prefix, lo, hi)
    }

    fn bounds(self, zero: u64, one: u64) -> (u64, u64) {
        match self {
            Self::Integer { low, high, .. } => (low, high),
            _ => (one, !zero),
        }
    }

    fn common(self, other: Self) -> Self {
        if let (Self::ZeroFields(x, a), Self::ZeroFields(y, b)) = (self, other) {
            return if a == b && x & y != 0 { Self::ZeroFields(x & y, a) } else { Self::Dynamic };
        }
        if let (Self::Extent(a, b), Self::Extent(c, d)) = (self, other) {
            return Self::Extent(a.min(c), b.max(d));
        }
        match (self.masks(), other.masks()) {
            (Some((a, b)), Some((c, d))) => {
                let (lo, hi) = self.bounds(a, b);
                let (other_lo, other_hi) = other.bounds(c, d);
                Self::integer(a & c, b & d, lo.min(other_lo), hi.max(other_hi))
            }
            _ => Self::Dynamic,
        }
    }
}

#[test]
fn joined_integers_preserve_intervals_and_non_prefix_bits() {
    use Consensus::*;
    let both = Literal(3).common(Literal(6));
    assert_eq!(both, Integer { zero: !7, one: 2, low: 3, high: 6 });
    let facts = [both, Literal(2)];
    let eval = |op| Calculation { op, left: 0, right: 1, maximum: u64::MAX }.evaluate(&facts);
    assert_eq!(eval(Operator::Widen(255)), both);
    assert_eq!(eval(Operator::Bits(Bits::And)), Literal(2));
    assert_eq!(eval(Operator::Binary(Binary::Gt)), Literal(1));
    assert_eq!(eval(Operator::Binary(Binary::Sub)), Consensus::interval(1, 4, 255));
    let more = Consensus::interval(0, 5, 255);
    assert_eq!(both.common(more), Consensus::interval(0, 6, 255));
    assert_eq!(both.common(more), Literal(3).common(more.common(Literal(6))));
    assert_eq!(both.common(Dynamic), Dynamic);
    assert_eq!(Literal(0).common(Literal(u64::MAX)), Dynamic);
}

// Expression nodes participate in the same monotone meet as forwarded
// arguments. An input can lose a provisional constant when another caller
// arrives. Recompute from both current operands on every such change.
#[derive(Clone, Copy)]
enum Operator {
    Length,
    Choice(usize),
    Widen(u64),
    Binary(Binary),
    Bits(Bits),
    Not,
}

#[derive(Clone, Copy)]
struct Calculation {
    op: Operator,
    left: usize,
    right: usize,
    maximum: u64,
}

impl Calculation {
    fn evaluate(self, facts: &[Consensus]) -> Consensus {
        use Consensus::*;
        if let Operator::Choice(test) = self.op {
            let (yes, no) = (facts[self.left], facts[self.right]);
            return match facts[test] {
                Literal(0) => no,
                Literal(1) => yes,
                _ if yes == no => yes,
                Unseen => Unseen,
                _ if yes == Unseen || no == Unseen => Unseen,
                _ => yes.common(no),
            };
        }
        let (left, right) = (facts[self.left], facts[self.right]);
        if left == Unseen || right == Unseen {
            return Unseen;
        }
        if matches!(self.op, Operator::Length) {
            return match left {
                Extent(lo, hi) => Consensus::interval(lo.into(), hi.into(), u64::MAX),
                _ => Dynamic,
            };
        }
        if let (Some((az, ao)), Some((bz, bo))) = (left.masks(), right.masks()) {
            let narrow = |z, o| Consensus::known(z | !self.maximum, o & self.maximum);
            // For unsigned values the known ones form a lower bound
            // and the complement of the known zeros an upper bound.
            let (amin, amax) = left.bounds(az, ao);
            let (bmin, bmax) = right.bounds(bz, bo);
            match self.op {
                Operator::Widen(source) if amax <= source => return left,
                Operator::Widen(source) => return Consensus::known(az | !source, ao & source),
                Operator::Bits(Bits::Not) => return narrow(ao, az),
                Operator::Bits(Bits::WrapMul) => {
                    let (ones, possible) = super::scalar::product_bits((ao, !az), (bo, !bz));
                    return narrow(!possible, ones);
                }
                Operator::Bits(op @ (Bits::WrapAdd | Bits::WrapSub)) => {
                    let (ones, possible) = super::scalar::sum_bits(
                        (ao, !az), (bo, !bz), op == Bits::WrapSub,
                    );
                    return narrow(!possible, ones);
                }
                Operator::Bits(op @ (Bits::Shl | Bits::Shr)) => {
                    let Literal(n) = right else { return Dynamic };
                    if n >= u64::from(self.maximum.count_ones()) {
                        return Dynamic;
                    }
                    return if op == Bits::Shl {
                        narrow(!(!az << n), ao << n)
                    } else {
                        narrow(!((!az & self.maximum) >> n), ao >> n)
                    };
                }
                Operator::Binary(Binary::Lt | Binary::Ge) if amax < bmin || amin >= bmax =>
                    return Literal(u64::from(matches!(self.op, Operator::Binary(Binary::Lt)) == (amax < bmin))),
                Operator::Binary(Binary::Gt | Binary::Le) if bmax < amin || bmin >= amax =>
                    return Literal(u64::from(matches!(self.op, Operator::Binary(Binary::Gt)) == (bmax < amin))),
                Operator::Binary(Binary::And) | Operator::Bits(Bits::And) =>
                    return narrow(az | bz, ao & bo),
                Operator::Binary(Binary::Or) | Operator::Bits(Bits::Or) =>
                    return narrow(az & bz, ao | bo),
                Operator::Bits(Bits::Xor) =>
                    return narrow((az & bz) | (ao & bo), (az & bo) | (ao & bz)),
                Operator::Binary(op @ (Binary::Eq | Binary::Ne))
                    if (ao & bz) | (bo & az) != 0 || amax < bmin || bmax < amin =>
                    return Literal(u64::from(op == Binary::Ne)),
                _ => {}
            }
            // Keep checked arithmetic conservative if any extremum
            // can fail. Wrapping operations use their own transfer.
            if !matches!((left, right), (Literal(_), Literal(_))) {
                let bounds = match self.op {
                    Operator::Binary(Binary::Add) => amin.checked_add(bmin).zip(amax.checked_add(bmax)),
                    Operator::Binary(Binary::Sub) => amin.checked_sub(bmax).zip(amax.checked_sub(bmin)),
                    Operator::Binary(Binary::Mul) => amin.checked_mul(bmin).zip(amax.checked_mul(bmax)),
                    Operator::Binary(Binary::Div) if bmin != 0 => Some((amin / bmax, amax / bmin)),
                    Operator::Binary(Binary::Rem) if bmin != 0 => Some((0, amax.min(bmax - 1))),
                    _ => None,
                };
                return bounds.map_or(Dynamic, |(lo, hi)| Consensus::interval(lo, hi, self.maximum));
            }
        }
        let (x, y) = match (left, right) {
            (Literal(x), Literal(y)) => (x, y),
            _ => return Dynamic,
        };
        let result = match self.op {
            Operator::Choice(_) | Operator::Widen(_) | Operator::Length => unreachable!(),
            Operator::Not => Some(x ^ 1),
            Operator::Binary(op) => match op {
                Binary::Add => x.checked_add(y),
                Binary::Sub => x.checked_sub(y),
                Binary::Mul => x.checked_mul(y),
                Binary::Div => x.checked_div(y),
                Binary::Rem => x.checked_rem(y),
                Binary::Eq => Some(u64::from(x == y)),
                Binary::Ne => Some(u64::from(x != y)),
                Binary::Lt => Some(u64::from(x < y)),
                Binary::Le => Some(u64::from(x <= y)),
                Binary::Gt => Some(u64::from(x > y)),
                Binary::Ge => Some(u64::from(x >= y)),
                Binary::And => Some(x & y),
                Binary::Or => Some(x | y),
            },
            Operator::Bits(op) => Some(
                match op {
                    Bits::And => x & y,
                    Bits::Or => x | y,
                    Bits::Xor => x ^ y,
                    Bits::WrapAdd => x.wrapping_add(y),
                    Bits::WrapSub => x.wrapping_sub(y),
                    Bits::WrapMul => x.wrapping_mul(y),
                    _ => return Dynamic,
                } & self.maximum,
            ),
        };
        result
            .filter(|&v| v <= self.maximum)
            .map_or(Dynamic, Literal)
    }
}

// Diagnostics snapshot the same traversal that builds the live ABI.
// Module fuel is sampled before the next instance starts.
#[derive(Default)]
pub(super) struct SignatureTrace {
    pub locals: usize,
    pub elapsed: u128,
    pub expressions_left: usize,
    pub body_left: usize,
    pub results_left: usize,
}

type LiteralSite = (usize, usize, std::sync::Arc<str>);

#[derive(Clone, Copy)]
pub(super) struct Bound {
    pub slot: usize,
    pub low: u64,
    pub high: u64,
}

pub(super) struct Private {
    pub ordinary_calls: Vec<(usize, usize)>,
    pub word_sites: BTreeMap<usize, super::inline::loan_reads::Site>,
    pub bounds: BTreeMap<usize, Vec<Bound>>,
    // Ordinary calls returning sum types, in caller discovery order.
    tag_edges: Vec<(usize, usize)>,
    guard_edges: Vec<(usize, usize)>,
    pair_helpers: Vec<usize>,
    // Only small immutable inputs for bounded private-call evaluation.
    pub literals: Vec<LiteralSite>,
    // Potential results of an argument-producing call. The actual
    // descriptor must match before a caller can use a literal's facts.
    pub returned_literals: Vec<LiteralSite>,
    pub inputs: Vec<Vec<Input>>,
    // Only ordinary private calls may acquire an extra byte index. None
    // means demand was disabled or a foreign operation prevents reuse.
    pub adapters: Option<BTreeSet<usize>>,
    // Explicit task stacks can make recursion depth observable.
    pub reuse_stack: bool,
    pub short_slices: Vec<u64>,
    pub results: Vec<Option<u64>>,
    // An indirect private result whose only readers immediately match it.
    pub arm_results: Vec<bool>,
}

impl Private {
    // Cranelift's ordinary ARM64 convention supports eight integer
    // returns. Use up to four for a private tagged result that would
    // otherwise cross a call in memory. Short wrappers often inline
    // their result slot away already. A loop makes that less likely.
    // The task adapter shares its signature with ordinary callers.
    pub(super) fn register_result(&self, plan: &Plan, index: usize, lanes: u32) -> bool {
        if !(3..=4).contains(&lanes) || index == plan.main as usize
            || self.results[index].is_some()
            || !self.adapters.as_ref().is_some_and(|tasks| !tasks.contains(&index))
        {
            return false;
        }
        let f = &plan.instances[index].function;
        !f.suspends && matches!(f.result, Ty::Sum(_))
            && (f.body.len() > 8 || f.locals.len() > 16
                || f.body.iter().any(|s| matches!(s, Stmt::While(..))))
    }

    // A shared scalar guard may have been discovered via an unrelated
    // caller before the wrapper that needs it. Give these direct callees
    // a chance to register a short path before lowering the wrapper.
    // Never walk the graph again or schedule a task or the entry point.
    pub(super) fn guard_order(
        &mut self, plan: &Plan, leaves: &[bool], functions: &[super::Function],
    ) -> BTreeSet<usize> {
        let mut ready = BTreeSet::new();
        for (caller, target) in std::mem::take(&mut self.guard_edges) {
            // Projection can remove the result slot. Still schedule the
            // wrapper's direct guard before its other consumers.
            if target == plan.main as usize
                || (!functions[caller].small_tagged_slot() && functions[caller].result_fields.is_none())
            {
                continue;
            }
            let callee = &plan.instances[target];
            let f = &callee.function;
            if !leaves[callee.definition.0 as usize] && !f.suspends && f.params.len() <= 8
                && f.locals.len() <= 64 && f.body.len() <= 32
            {
                ready.insert(target);
                if ready.len() == 32 { break; }
            }
        }
        ready
    }

    // Reverse discovery puts shared helpers behind their later callers.
    // Prefer wrappers exposing a short leaf or a projected tag. Even
    // when another arm calls a large helper, the caller may expose the
    // leaf's result and address through an ordinary stack argument.
    // This is an availability hint. Every use is still priced on CLIF.
    pub(super) fn tag_order(
        &mut self, plan: &Plan, leaves: &[bool], functions: &[super::Function],
    ) -> BTreeSet<usize> {
        let mut ready = BTreeSet::new();
        // A scalar operation returning two lanes can itself wrap a leaf.
        // Only promote small shared definitions that reverse discovery
        // would otherwise emit after at least one consumer.
        for target in std::mem::take(&mut self.pair_helpers) {
            let instance = &plan.instances[target];
            let f = &instance.function;
            if target != plan.main as usize && functions[target].vector_pair_result
                && !leaves[instance.definition.0 as usize] && !f.suspends
                && f.params.len() <= 8 && f.locals.len() <= 24 && f.body.len() <= 16
            {
                ready.insert(target);
                if ready.len() == 16 { break; }
            }
        }
        let edges = std::mem::take(&mut self.tag_edges);
        for &(caller, target) in &edges {
            let wrapper = &functions[target];
            let slot = self.reuse_stack && wrapper.small_tagged_slot();
            if target >= caller || target == plan.main as usize
                || (wrapper.signature.returns.len() != 2 && !slot && wrapper.result_fields.is_none())
            {
                continue;
            }
            let at = edges.partition_point(|&(source, _)| source < target);
            if edges.get(at + 8).is_some_and(|e| e.0 == target)
                || !edges[at..].iter().take_while(|e| e.0 == target).any(|&(_, leaf)| {
                    leaves[plan.instances[leaf].definition.0 as usize]
                        && (functions[leaf].signature.returns.len() == 2 || functions[leaf].result_fields.is_some())
                })
            {
                continue;
            }
            let f = &plan.instances[target].function;
            if !f.suspends && f.params.len() <= 8 && f.locals.len() <= 16 && f.body.len() <= 8 {
                ready.insert(target);
                if ready.len() == 32 {
                    break;
                }
            }
        }
        ready
    }
}

enum ResultEdge {
    Copy(usize),
    Field { target: usize, output: u32, input: u32 },
}

struct Demand {
    call_limit: usize,
    ordinary_calls: Vec<(usize, usize)>,
    word_sites: BTreeMap<usize, super::inline::loan_reads::Site>,
    tag_limit: usize,
    small_sum: bool,
    tag_edges: Vec<(usize, usize)>,
    guard_edges: Vec<(usize, usize)>,
    pair_helpers: Vec<usize>,
    literal_limit: usize,
    literals: Vec<LiteralSite>,
    literal_returns: Vec<(usize, std::sync::Arc<str>)>,
    literal_sources: Vec<(usize, usize, usize)>,
    results: Vec<u64>,
    // Every call must immediately match this sum. Every non-unit arm
    // must trap before doing anything with its binding, including drop.
    trap_only: Vec<bool>,
    arm_results: Vec<bool>,
    return_edges: BTreeMap<usize, Vec<ResultEdge>>,
    // A zero mask is meaningful only for a producer with a recorded caller.
    tracked: BTreeSet<usize>,
    scalar_return: bool,
    tag_return: Option<Ty>,
    constructor: Option<usize>,
    returning: bool,
    projection: Option<u64>,
    copy_read: bool,
    local_results: BTreeMap<usize, usize>,
    consumers: Vec<(usize, usize)>,
    argument: Option<usize>,
    result_fuel: usize,
    reads: Vec<u64>,
    captures: Vec<(usize, usize)>,
    payloads: Vec<(usize, usize)>,
    assignment: Option<usize>,
    // Extra nodes participate only in the constant meet, never in ABI liveness.
    locals: std::ops::Range<usize>,
    constants: Vec<Consensus>,
    expression_fuel: usize,
    call_ranges: bool,
    body_fuel: usize,
    extra_nodes: usize,
    operations: BTreeMap<usize, Calculation>,
    returns: bool,
    scalar_results: BTreeMap<usize, usize>,
    structured_return: bool,
    forwards: Vec<Vec<usize>>,
    changed: Vec<usize>,
    propagating: bool,
    marker: bool,
    foreign: bool,
    task_stacks: bool,
    tasks: BTreeSet<usize>,
    records: Vec<bool>,
    offsets: Vec<usize>,
    live: Vec<Input>,
    users: Vec<Vec<usize>>,
    work: Vec<usize>,
    main: usize,
    caller: usize,
}

pub(super) fn inputs(
    plan: &Plan,
    marker: bool,
    layout: &super::layout::Layout,
    calls: bool,
    local_budget: usize,
    expression_fuel: usize,
    returns: bool,
    result_fuel: usize,
    track_short: bool,
    call_ranges: bool,
    literal_limit: usize,
    tag_limit: usize,
    trap_tags: bool,
    arm_results: bool,
    zero_fields: bool,
    word_limit: usize,
    order_budget: usize,
    mut trace: Option<&mut Vec<SignatureTrace>>,
) -> super::Result<Private> {
    let mut word_sites = BTreeMap::new();
    let mut records = vec![];
    let mut constants = vec![];
    let mut offsets = vec![0];
    for (i, instance) in plan.instances.iter().enumerate() {
        // Entry grants are synthesized locals instead of ABI parameters.
        let f = &instance.function;
        let count = if i == plan.main as usize {
            f.locals.len()
        } else {
            f.params.len()
        };
        for (j, ty) in f.params.iter().enumerate() {
            if word_sites.len() < word_limit && f.params.len() <= 16 && !f.suspends
                && let Some(site) = super::inline::loan_reads::Site::new(*ty, j)
            {
                word_sites.entry(i).or_insert(site);
            }
            constants.push(
                // Unsigned literals of every width have already passed the
                // source range check and share the I64 private carrier.
                if (matches!(*ty, Ty::Unsigned(_) | Ty::Bool)
                    || call_ranges && matches!(*ty, Ty::Sum(_)) && layout.zero_arm(*ty).is_none()
                    || (track_short || call_ranges)
                        && matches!(
                            *ty,
                            Ty::Borrow {
                                pointee: Pointee::Slice(_),
                                ..
                            }
                        ))
                    && !f.locals[j].mutable
                    && !f.addressed.contains(&(j as u32))
                {
                    Consensus::Unseen
                } else {
                    Consensus::Dynamic
                },
            );
            let record = !f.addressed.contains(&(j as u32))
                && layout.scalar_record(*ty)? && layout.vector_pair(*ty)?.is_none();
            if zero_fields && record && !f.locals[j].mutable {
                *constants.last_mut().unwrap() = Consensus::Unseen;
            }
            records.push(record);
        }
        constants.resize(offsets.last().unwrap() + count, Consensus::Dynamic);
        records.resize(offsets.last().unwrap() + count, false);
        offsets.push(offsets.last().unwrap() + count);
    }
    let n = *offsets.last().unwrap();
    let mut d = Demand {
        call_limit: if plan.instances.len() <= 4096 {
            order_budget.saturating_sub(plan.instances.len())
        } else { 0 },
        ordinary_calls: Vec::new(),
        word_sites,
        tag_limit,
        tag_edges: Vec::new(),
        guard_edges: Vec::new(),
        pair_helpers: Vec::new(),
        small_sum: false,
        literal_limit,
        literals: Vec::new(),
        literal_returns: Vec::new(),
        literal_sources: Vec::new(),
        results: vec![0; plan.instances.len()],
        trap_only: if trap_tags && tag_limit != 0 { vec![true; plan.instances.len()] } else { vec![] },
        arm_results: if arm_results && tag_limit != 0 && plan.instances.len() <= 4096 {
            vec![true; plan.instances.len()]
        } else { vec![] },
        return_edges: BTreeMap::new(),
        tracked: BTreeSet::new(),
        scalar_return: false,
        tag_return: None,
        constructor: None,
        returning: false,
        projection: None,
        copy_read: false,
        local_results: BTreeMap::new(),
        consumers: vec![],
        argument: None,
        result_fuel,
        reads: vec![],
        captures: vec![],
        payloads: vec![],
        assignment: None,
        locals: 0..0,
        constants,
        expression_fuel,
        call_ranges,
        body_fuel: 0,
        extra_nodes: 0,
        operations: BTreeMap::new(),
        returns,
        scalar_results: BTreeMap::new(),
        structured_return: false,
        forwards: vec![vec![]; n],
        changed: vec![],
        propagating: false,
        foreign: false,
        task_stacks: false,
        tasks: BTreeSet::new(),
        marker,
        offsets,
        records,
        live: vec![Input::Omit; n],
        users: vec![vec![]; n],
        work: vec![],
        main: plan.main as usize,
        caller: 0,
    };
    let mut adapters = None;
    if std::env::var_os("WITCHY_NATIVE_ARGUMENTS").is_some_and(|s| s == "off") {
        d.live.fill(Input::All);
    } else {
        debug_assert!(
            plan.instances[plan.main as usize]
                .function
                .params
                .is_empty()
        );
        let mut parameters = BTreeMap::new();
        for (i, instance) in plan.instances.iter().enumerate() {
            let start_time = trace.as_ref().map(|_| std::time::Instant::now());
            d.caller = i;
            d.body_fuel = 256;
            let f = &instance.function;
            d.small_sum = tag_limit != 0 && matches!(f.result, Ty::Sum(_))
                && !f.suspends && f.params.len() <= 8 && f.locals.len() <= 16 && f.body.len() <= 8;
            let start = d.constants.len();
            d.locals = start..start;
            // Limit the total number of extra nodes. A local outside this
            // budget is an unknown source, as in parameter-only propagation.
            if calls
                && f.locals.len() <= 4096
                && start - n - d.extra_nodes + f.locals.len() <= local_budget
            {
                d.locals = start..start + f.locals.len();
                for local in &f.locals {
                    let stable = !local.mutable
                        && (matches!(local.ty, Ty::Unsigned(_) | Ty::Bool)
                            || call_ranges
                                && matches!(local.ty, Ty::Sum(_))
                                && layout.zero_arm(local.ty).is_none()
                            || (track_short || call_ranges)
                                && matches!(
                                    local.ty,
                                    Ty::Borrow {
                                        pointee: Pointee::Slice(_),
                                        ..
                                    }
                                ))
                        && !f.addressed.contains(&local.id);
                    d.constants.push(if stable {
                        Consensus::Unseen
                    } else {
                        Consensus::Dynamic
                    });
                    d.forwards.push(vec![]);
                }
            }
            d.reads.clear();
            d.reads.resize(d.locals.len(), 0);
            d.structured_return = returns
                && matches!(f.result, Ty::Bool | Ty::Unsigned(_))
                && f.body.len() <= 16
                && f.body.iter().any(|s| matches!(s, Stmt::If(..)))
                && d.return_tree(&f.body, 8).is_some_and(|src| {
                    let Some(dest) = d.scalar_result(i) else { return false };
                    d.forwards[src].push(dest);
                    true
                });
            d.scalar_return = d.result_fuel != 0 && i != d.main && !d.locals.is_empty()
                && layout.scalar_record(f.result)? && layout.vector_pair(f.result)?.is_none();
            // Only a direct, unchanged sum can relay a packed demand.
            // Task entry points receive full demand from the adapter.
            d.tag_return = (tag_limit != 0 && !f.suspends && matches!(f.result, Ty::Sum(_)))
                .then_some(f.result);
            d.block(&f.body);
            debug_assert!(d.constructor.is_none());
            let exposed = |id: usize| f.locals[id].mutable || f.addressed.contains(&(id as u32));
            for (&local, &node) in &d.local_results {
                let param = d.offsets[i] + local;
                if local < f.params.len() && d.records[param] && !exposed(local) {
                    parameters.insert(param, node);
                }
                d.results[node] = if exposed(local) {
                    u64::MAX
                } else {
                    d.reads[local]
                };
            }
            for (target, local) in d.captures.drain(..) {
                if let Some(&node) = d.local_results.get(&local) {
                    if d.result_fuel == 0 {
                        d.results[target] = u64::MAX;
                    } else {
                        d.result_fuel -= 1;
                        d.tracked.insert(target);
                        d.return_edges.entry(node).or_default().push(ResultEdge::Copy(target));
                    }
                } else {
                    d.results[target] |= if exposed(local) {
                        u64::MAX
                    } else {
                        d.reads[local]
                    };
                    if d.results[target] == 0 && d.result_fuel != 0
                        && matches!(f.locals[local].ty, Ty::Aggregate(_))
                    {
                        d.result_fuel -= 1;
                        d.tracked.insert(target);
                    }
                }
            }
            // A direct match always needs the tag. Join payload demand
            // across every arm and caller, after collecting all uses of
            // their bindings. A copied or forwarded value may have hidden
            // reads in the record demand graph, so keep the whole result.
            for (target, local) in d.payloads.drain(..) {
                let reads = d.reads[local];
                if exposed(local) || d.local_results.contains_key(&local) {
                    d.results[target] = u64::MAX;
                } else if reads != 0 {
                    let ty = f.locals[local].ty;
                    if layout.lanes(ty)? == 1 {
                        d.results[target] |= 2;
                    } else if reads != u64::MAX && layout.scalar_record(ty)? {
                        // Small fields may occupy the same physical word.
                        let storage = layout.storage(ty)?;
                        for field in fields(reads) {
                            let bit = 1 + storage.cells[field].offset / 8;
                            d.results[target] |= 1u64.checked_shl(bit).unwrap_or(u64::MAX);
                        }
                    } else {
                        d.results[target] = u64::MAX;
                    }
                }
            }
            d.local_results.clear();
            if let (Some(rows), Some(start_time)) = (&mut trace, start_time) {
                rows.push(SignatureTrace {
                    locals: d.locals.len(),
                    elapsed: start_time.elapsed().as_nanos(),
                    expressions_left: d.expression_fuel,
                    body_left: d.body_fuel,
                    results_left: d.result_fuel,
                });
            }
        }
        let tasks = std::mem::take(&mut d.tasks);
        for &target in &tasks {
            // Task adapters keep their original parameter plan even if
            // ordinary calls to the same function request fewer fields.
            for param in d.offsets[target]..d.offsets[target + 1] {
                parameters.remove(&param);
            }
            // Preserve the runtime's rejection of oversized task inputs.
            if layout.lanes(plan.instances[target].function.params[0])? > 256 {
                d.retain(target);
            }
        }
        if !d.foreign { adapters = Some(tasks); }
        while let Some(id) = d.work.pop() {
            for j in 0..d.users[id].len() {
                d.mark(d.users[id][j], d.live[id]);
            }
        }
        // The ordinary parameter solution is a conservative upper bound.
        // Connect forwarded records to their producers before closing the
        // graph so demand can cross a call in either direction, even in cycles.
        parameters.retain(|&param, _| d.live[param] != Input::Omit);
        for (param, node) in d.consumers.drain(..) {
            if node < plan.instances.len() {
                d.tracked.insert(node);
            }
            if let Some(&source) = parameters.get(&param) {
                d.return_edges.entry(source).or_default().push(ResultEdge::Copy(node));
                continue;
            }
            d.results[node] |= match d.live[param] {
                Input::Fields(mask) => mask,
                Input::Omit => 0,
                _ => u64::MAX,
            };
        }
        // A wrapper can transmit empty demand only if its own signature
        // can omit the result. Otherwise seed full demand before lowering.
        for &id in d.return_edges.keys() {
            if id < plan.instances.len() && d.results[id] == 0 && d.tracked.contains(&id) {
                let ty = plan.instances[id].function.result;
                if id == d.main || !layout.scalar_record(ty)? || layout.vector_pair(ty)?.is_some() {
                    d.tracked.remove(&id);
                }
            }
        }
        d.resolve_results(plan.instances.len());
        for (param, node) in parameters {
            let mask = d.results[node];
            // A zero mask initializes the local with zero carriers. Omit
            // would leave reads in the original constructor uninitialized.
            if mask != u64::MAX {
                d.live[param] = Input::Fields(mask);
            }
        }
        d.results.truncate(plan.instances.len());
        d.resolve_constants();
    }
    let mut results = vec![None; plan.instances.len()];
    for (i, bits) in d.results.into_iter().enumerate() {
        let ty = plan.instances[i].function.result;
        if i != d.main
            && (bits != 0 || d.tracked.contains(&i))
            && bits.count_ones() <= super::DIRECT_RESULT_WORDS
            && (layout.scalar_record(ty)?
                || tag_limit != 0 && matches!(ty, Ty::Sum(_)) && bits & 1 != 0
                    && adapters.as_ref().is_some_and(|tasks| !tasks.contains(&i))
                    && !plan.instances[i].function.suspends
                    && layout.zero_arm(ty).is_none()
                    && (layout.is_plain_data(ty) || bits == 1 && d.trap_only.get(i) == Some(&true))
                    && layout.lanes(ty)? > super::DIRECT_RESULT_WORDS)
            && layout.vector_pair(ty)?.is_none()
            && bits.count_ones() < layout.lanes(ty)?
        {
            results[i] = Some(bits);
        }
    }
    // One caller storing, passing or otherwise retaining an entire sum
    // requires the full layout through every chain of tail returns. Reuse
    // the bounded result graph. Each wrapper loses permission at most once,
    // even on recursive paths. A local result node is never a sum wrapper.
    let mut arm_results = d.arm_results;
    if let Some(tasks) = &adapters {
        for (id, allowed) in arm_results.iter_mut().enumerate() {
            let f = &plan.instances[id].function;
            *allowed &= id != d.main && !f.suspends && !tasks.contains(&id)
                && results[id].is_none() && matches!(f.result, Ty::Sum(_))
                && layout.lanes(f.result)? > 4;
        }
        if !arm_results.is_empty() {
            d.work.extend(d.return_edges.keys().copied().filter(|&id| {
                id < arm_results.len() && !arm_results[id]
                    && matches!(plan.instances[id].function.result, Ty::Sum(_))
            }));
            while let Some(wrapper) = d.work.pop() {
                let Some(edges) = d.return_edges.get(&wrapper) else { continue };
                for edge in edges {
                    if let ResultEdge::Copy(target) = *edge
                        && let Some(allowed) = arm_results.get_mut(target)
                        && std::mem::take(allowed)
                    {
                        d.work.push(target);
                    }
                }
            }
        }
    } else {
        arm_results.clear();
    }
    let short_slices = if track_short {
        d.offsets
            .windows(2)
            .map(|w| {
                d.constants[w[0]..w[1]]
                    .iter()
                    .take(64)
                    .enumerate()
                    .fold(0, |mask, (i, v)| {
                        mask | (u64::from(matches!(v, Consensus::Extent(_, hi) if *hi < 16)) << i)
                    })
            })
            .collect()
    } else {
        Vec::new()
    };
    // Only publish facts after every incoming call and every recursive
    // edge has contributed. A task entry, unknown source or exhausted
    // analysis leaves the original descriptor or scalar intact.
    let mut bounds = BTreeMap::<usize, Vec<Bound>>::new();
    if call_ranges && adapters.is_some() {
        let mut left = expression_fuel.min(4096);
        for (i, instance) in plan.instances.iter().enumerate() {
            if i == d.main || left == 0 {
                continue;
            }
            for (slot, ty) in instance.function.params.iter().take(8).enumerate() {
                let id = d.offsets[i] + slot;
                if d.live[id] != Input::All {
                    continue;
                }
                let (low, high) = match (*ty, d.constants[id]) {
                    (Ty::Borrow { pointee: Pointee::Slice(_), .. }, Consensus::Extent(lo, hi)) =>
                        (u64::from(lo), u64::from(hi)),
                    (Ty::U64, Consensus::Integer { low, high, .. }) => (low, high),
                    (Ty::Sum(_), Consensus::Tag(tag)) if layout.zero_arm(*ty).is_none() =>
                        (u64::from(tag), u64::from(tag)),
                    _ => continue,
                };
                bounds.entry(i).or_default().push(Bound { slot, low, high });
                left -= 1;
                if left == 0 {
                    break;
                }
            }
        }
    }
    // The normal visit collected both sides. Cap the join as well as
    // each input. Missing entries always use the original computation.
    let mut returned_literals = Vec::new();
    let mut remaining = literal_limit.saturating_mul(16);
    'sources: for (target, slot, producer) in d.literal_sources {
        for (owner, text) in &d.literal_returns {
            if remaining == 0 || returned_literals.len() == literal_limit {
                break 'sources;
            }
            remaining -= 1;
            if *owner == producer {
                returned_literals.push((target, slot, text.clone()));
            }
        }
    }
    Ok(Private {
        ordinary_calls: d.ordinary_calls,
        bounds,
        word_sites: d.word_sites,
        tag_edges: d.tag_edges,
        guard_edges: d.guard_edges,
        pair_helpers: d.pair_helpers,
        literals: d.literals,
        returned_literals,
        reuse_stack: adapters.is_some() && !d.task_stacks,
        adapters,
        short_slices,
        results,
        arm_results,
        inputs: d
            .offsets
            .windows(2)
            .map(|w| d.live[w[0]..w[1]].to_vec())
            .collect(),
    })
}

// Only the descriptor of an ordinary part on a successful path has
// this exact length. A proved text subrange can instead become empty
// at a split UTF-8 code point and must retain its original descriptor.
fn extent(e: &Expr) -> Option<u32> {
    if !matches!(e.ty, Ty::Borrow { pointee: Pointee::Slice(_), .. }) {
        return None;
    }
    match &e.kind {
        Value::SliceOf(_, n) | Value::SliceWhole(_, n) => Some(n.fixed()),
        Value::StaticStr(text) => u32::try_from(text.len()).ok(),
        Value::Frozen(data) => u32::try_from(data.length).ok(),
        Value::SlicePart(_, a, b, _) => match (&a.kind, &b.kind) {
            (Value::U64(lo), Value::U64(hi)) => u32::try_from(hi.checked_sub(*lo)?).ok(),
            _ => None,
        },
        _ => None,
    }
}

impl Demand {
    fn source(&self, root: u32) -> Option<usize> {
        let index = root as usize;
        let param = self.offsets[self.caller] + index;
        // main has a live slot for each local to track grant use. Its
        // constants have separate nodes, just like those in a helper.
        if param < self.offsets[self.caller + 1] && self.caller != self.main {
            Some(param)
        } else if index < self.locals.len() {
            Some(self.locals.start + index)
        } else {
            None
        }
    }

    // A single meet per specialization covers every normal return.
    // Allocate on either the first use or the first definition. Never
    // expand a callee into its caller, even in a recursive component.
    fn scalar_result(&mut self, target: usize) -> Option<usize> {
        if let Some(&id) = self.scalar_results.get(&target) {
            return Some(id);
        }
        self.expression_fuel = self.expression_fuel.checked_sub(1)?;
        let id = self.constants.len();
        self.constants.push(Consensus::Unseen);
        self.forwards.push(Vec::new());
        self.extra_nodes += 1;
        self.scalar_results.insert(target, id);
        Some(id)
    }

    // An unknown operand affects only the paths using it. It must
    // still wake a choice when every other operand is unresolved.
    fn path_value(&mut self, e: &Expr, depth: usize) -> Option<usize> {
        if let Some(id) = self.expression(e, depth) {
            return Some(id);
        }
        self.expression_fuel = self.expression_fuel.checked_sub(1)?;
        self.body_fuel = self.body_fuel.checked_sub(1)?;
        let id = self.constants.len();
        self.constants.push(Consensus::Dynamic);
        self.forwards.push(Vec::new());
        self.extra_nodes += 1;
        self.changed.push(id);
        Some(id)
    }

    // Cover every return or leave the ordinary all-returns meet in
    // charge. The normal visitor still traverses both arms, including
    // local definitions, side effects, argument demand and cleanup.
    fn return_tree(&mut self, mut body: &[Stmt], depth: usize) -> Option<usize> {
        if depth == 0 {
            return None;
        }
        while let Some((stmt, rest)) = body.split_first() {
            self.expression_fuel = self.expression_fuel.checked_sub(1)?;
            self.body_fuel = self.body_fuel.checked_sub(1)?;
            match stmt {
                Stmt::Set(..) | Stmt::Eval(_) | Stmt::Expire(_) => body = rest,
                Stmt::Return(e, ..) => return self.path_value(e, 8),
                Stmt::If(test, yes, no) => {
                    let test = self.path_value(test, 8)?;
                    let left = self.return_tree(yes, depth - 1)?;
                    // An empty else falls through to the original suffix.
                    // Otherwise both arms must independently terminate.
                    let right = self.return_tree(if no.is_empty() { rest } else { no }, depth - 1)?;
                    let id = self.constants.len();
                    self.constants.push(Consensus::Unseen);
                    self.forwards.push(Vec::new());
                    self.extra_nodes += 1;
                    self.operations.insert(id, Calculation {
                        op: Operator::Choice(test), left, right, maximum: u64::MAX,
                    });
                    for source in [test, left, right] {
                        self.forwards[source].push(id);
                    }
                    return Some(id);
                }
                _ => return None,
            }
        }
        None
    }

    // Only immutable, unaddressed scalar sources enter the graph. Keep
    // the original call-site evaluation even for a computed constant.
    fn expression(&mut self, e: &Expr, depth: usize) -> Option<usize> {
        if depth == 0 || self.expression_fuel == 0 || self.body_fuel == 0 {
            return None;
        }
        self.expression_fuel -= 1;
        self.body_fuel -= 1;
        let maximum = match e.ty {
            Ty::Bool => 1,
            Ty::Unsigned(scalar) => scalar.layout().maximum(),
            Ty::Sum(_) | Ty::Borrow { pointee: Pointee::Slice(_), .. } if self.call_ranges => u64::MAX,
            _ => return None,
        };
        let (op, left, right) = match &e.kind {
            Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                let id = self.source(p.root)?;
                return (self.constants[id] != Consensus::Dynamic).then_some(id);
            }
            Value::Bool(_) | Value::U64(_) => {
                let id = self.constants.len();
                self.constants.push(Consensus::Unseen);
                self.forwards.push(Vec::new());
                self.extra_nodes += 1;
                self.connect(id, e);
                return Some(id);
            }
            Value::Call(c) if self.returns => {
                return self.scalar_result(c.instance? as usize);
            }
            _ if self.call_ranges && (matches!(e.kind, Value::Sum { .. }) || extent(e).is_some()) => {
                let id = self.constants.len();
                self.constants.push(Consensus::Unseen);
                self.forwards.push(Vec::new());
                self.extra_nodes += 1;
                self.connect(id, e);
                return Some(id);
            }
            Value::SliceLen(slice) if self.call_ranges => {
                let left = self.expression(slice, depth - 1)?;
                let id = self.constants.len();
                self.constants.push(Consensus::Unseen);
                self.forwards.push(Vec::new());
                self.extra_nodes += 1;
                self.operations.insert(id, Calculation { op: Operator::Length, left, right: left, maximum });
                self.forwards[left].push(id);
                return Some(id);
            }
            Value::Widen(x) => {
                let Ty::Unsigned(source) = x.ty else { return None };
                (Operator::Widen(source.layout().maximum()), x.as_ref(), None)
            }
            Value::Bits(_, Bits::Not, args) => {
                let [x] = args.as_slice() else { return None };
                (Operator::Bits(Bits::Not), x, None)
            }
            Value::Not(x) => (Operator::Not, x.as_ref(), None),
            Value::Binary(_, op, x, y) => (Operator::Binary(*op), x.as_ref(), Some(y.as_ref())),
            Value::Bits(_,
                op @ (Bits::And
                | Bits::Or
                | Bits::Xor
                | Bits::Shl
                | Bits::Shr
                | Bits::WrapAdd
                | Bits::WrapSub
                | Bits::WrapMul),
                args,
            ) => {
                let [x, y] = args.as_slice() else { return None };
                (Operator::Bits(*op), x, Some(y))
            }
            _ => return None,
        };
        // Even an opaque input can have bits forced by the other
        // operand. This changes only the known result on normal return.
        let operand = |d: &mut Self, e: &Expr| match op {
            Operator::Binary(Binary::And | Binary::Or)
            | Operator::Widen(_)
            | Operator::Bits(Bits::And | Bits::Or | Bits::Xor | Bits::Not | Bits::Shl | Bits::Shr) =>
                d.path_value(e, depth - 1),
            _ => d.expression(e, depth - 1),
        };
        let left = operand(self, left)?;
        let right = match right {
            Some(y) => operand(self, y)?,
            None => left,
        };
        let id = self.constants.len();
        self.constants.push(Consensus::Unseen);
        self.forwards.push(Vec::new());
        self.extra_nodes += 1;
        self.operations.insert(
            id,
            Calculation {
                op,
                left,
                right,
                maximum,
            },
        );
        self.forwards[left].push(id);
        if right != left {
            self.forwards[right].push(id);
        }
        Some(id)
    }

    fn connect(&mut self, dest: usize, arg: &Expr) {
        if self.constants[dest] == Consensus::Dynamic {
            return;
        }
        match &arg.kind {
            Value::Aggregate(fields)
                if self.records.get(dest) == Some(&true)
                    && (2..=64).contains(&fields.len())
                    && fields.len() <= self.expression_fuel =>
            {
                self.expression_fuel -= fields.len();
                // A bare literal has an all-zero representation at its
                // declared width. Never treat a floating sign bit as zero.
                let mut zero = 0;
                for (k, field) in fields.iter().enumerate() {
                    if matches!(field.kind, Value::U64(0) | Value::Bool(false)) {
                        zero |= 1u64 << k;
                    }
                }
                let all = u64::MAX >> (64 - fields.len());
                self.incoming(dest, if zero == 0 { Consensus::Dynamic } else { Consensus::ZeroFields(zero, all) });
            }
            Value::Sum { arm, .. } if self.call_ranges => self.incoming(dest, Consensus::Tag(*arm)),
            _ if let Some(n) = extent(arg)
                && (self.call_ranges || matches!(arg.kind, Value::SliceOf(..)) && n < 16) =>
                self.incoming(dest, Consensus::Extent(n, n)),
            Value::U64(n) => self.incoming(dest, Consensus::Literal(*n)),
            Value::Bool(b) => self.incoming(dest, Consensus::Literal(u64::from(*b))),
            Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                if let Some(src) = self.source(p.root)
                    && self.constants[src] != Consensus::Dynamic
                {
                    self.forwards[src].push(dest);
                } else {
                    self.incoming(dest, Consensus::Dynamic);
                }
            }
            _ if self.expression_fuel != 0 => {
                if let Some(src) = self.expression(arg, 8) {
                    self.forwards[src].push(dest);
                } else {
                    self.incoming(dest, Consensus::Dynamic);
                }
            }
            _ => self.incoming(dest, Consensus::Dynamic),
        }
    }

    fn incoming(&mut self, id: usize, value: Consensus) {
        let old = self.constants[id];
        if old == Consensus::Dynamic || old == value || value == Consensus::Unseen {
            return;
        }
        let next = if old == Consensus::Unseen {
            value
        } else {
            let common = old.common(value);
            if common == old {
                return;
            }
            // Before propagation the first change is still queued. Fold
            // all caller literals into it without another graph traversal.
            // During propagation every extra weakening beyond the original
            // three-state budget must pay for all outgoing edges up front.
            if matches!(old, Consensus::Integer { .. } | Consensus::ZeroFields(..) | Consensus::Extent(..))
                && common != Consensus::Dynamic
            {
                let cost = if self.propagating { 1 + self.forwards[id].len() } else { 1 };
                if self.expression_fuel < cost {
                    self.constants[id] = Consensus::Dynamic;
                } else {
                    self.expression_fuel -= cost;
                    self.constants[id] = common;
                }
                if self.propagating {
                    self.changed.push(id);
                }
                return;
            }
            common
        };
        self.constants[id] = next;
        self.changed.push(id);
    }

    // A temporary node links projections, copies, returns and argument uses.
    // Local numbers are reused across instances, graph nodes never are.
    fn local_result(&mut self, local: usize) -> usize {
        *self.local_results.entry(local).or_insert_with(|| {
            self.results.push(0);
            self.results.len() - 1
        })
    }

    // A direct return passes the same logical record unchanged. All callers
    // contribute to the union, including recursive cycles and task adapters.
    // A mask can grow at most twice before requiring the full private ABI.
    fn resolve_results(&mut self, instances: usize) {
        if self.return_edges.is_empty() {
            return;
        }
        for finalize in [false, true] {
            for &id in self.return_edges.keys() {
                // Untracked functions still have a physical result ABI.
                // Wait for live callers before falling back to full demand.
                if finalize && (id >= instances || self.tracked.contains(&id)) {
                    continue;
                }
                if finalize == (self.results[id] == 0) {
                    if finalize {
                        self.results[id] = u64::MAX;
                    }
                    self.work.push(id);
                }
            }
            while let Some(id) = self.work.pop() {
                let Some(targets) = self.return_edges.get(&id) else {
                    continue;
                };
                let demand = self.results[id];
                for edge in targets {
                    let (target, required) = match *edge {
                        ResultEdge::Copy(target) => (target, demand),
                        ResultEdge::Field { target, output, input } => {
                            if demand.count_ones() <= super::DIRECT_RESULT_WORDS
                                && demand & (1 << output) == 0
                            {
                                continue;
                            }
                            (target, 1 << input)
                        }
                    };
                    let bits = self.results[target] | required;
                    if bits != self.results[target] {
                        self.results[target] = if bits.count_ones() > super::DIRECT_RESULT_WORDS {
                            u64::MAX
                        } else {
                            bits
                        };
                        self.work.push(target);
                    }
                }
            }
        }
    }

    fn resolve_constants(&mut self) {
        // Each node gets at most three uncharged updates. Subsequent
        // partial meets consume the remaining expression budget. Always
        // propagate a final unknown, including on budget exhaustion.
        self.propagating = true;
        for finalize in [false, true] {
            if finalize {
                for id in 0..self.constants.len() {
                    if self.constants[id] == Consensus::Unseen {
                        self.incoming(id, Consensus::Dynamic);
                    }
                }
            }
            while let Some(id) = self.changed.pop() {
                for j in 0..self.forwards[id].len() {
                    let dest = self.forwards[id][j];
                    let value = self
                        .operations
                        .get(&dest)
                        .map_or(self.constants[id], |op| op.evaluate(&self.constants));
                    self.incoming(dest, value);
                }
            }
        }
        for (id, value) in self.constants[..self.live.len()].iter().enumerate() {
            match (*value, self.live[id]) {
                (Consensus::Literal(word), Input::All) => self.live[id] = Input::Constant(word),
                // Field prologues already reconstruct omitted lanes with zero.
                // Narrow only after solving all ordinary input and result uses.
                (Consensus::ZeroFields(zero, all), input) if self.records[id] => {
                    let mask = match input {
                        Input::All => all,
                        Input::Fields(required) => required,
                        _ => continue,
                    };
                    self.live[id] = Input::Fields(mask & !zero);
                }
                _ => {}
            }
        }
    }

    fn mark(&mut self, id: usize, need: Input) {
        let old = self.live[id];
        let merged = match (self.records[id], old, need) {
            (true, Input::Omit, fields) => fields,
            (true, Input::Fields(a), Input::Fields(b)) => Input::Fields(a | b),
            _ => Input::All,
        };
        if old != merged {
            self.live[id] = merged;
            self.work.push(id);
        }
    }
    fn retain(&mut self, i: usize) {
        for id in self.offsets[i]..self.offsets[i + 1] {
            self.mark(id, Input::All);
        }
    }
}
fn field_read(e: &Expr) -> Option<(usize, u32)> {
    let Value::ReadPlace(p) = &e.kind else { return None };
    let [crate::compiler::logical_place::Projection::Field { ordinal }] = p.projections.as_slice()
        else { return None };
    (!p.pointer && *ordinal < 64).then_some((p.root as usize, *ordinal))
}

impl Visit for Demand {
    fn aggregate_fields(&mut self, fields: &[Expr]) {
        let dest = self.constructor.take();
        for (output, field) in fields.iter().enumerate() {
            // Only direct field reads inherit demand. Computed fields keep
            // every operand live, including values needed to detect failure.
            if let Some(dest) = dest
                && let Some((local, input)) = field_read(field)
            {
                let target = self.local_result(local);
                self.return_edges.entry(dest).or_default().push(ResultEdge::Field {
                    target, output: output as u32, input,
                });
                self.copy_read = true;
            }
            self.expr(field);
        }
    }

    fn operation(&mut self, e: &Expr) {
        self.foreign |= matches!(e.kind, Value::Foreign(..));
        self.task_stacks |= matches!(e.kind, Value::TaskSpawn { .. });
        // Both operations visit the immediate producer before its arguments.
        if self.result_fuel == 0 {
            return;
        }
        let (inner, bits) = match &e.kind {
            Value::Project(inner, ordinal) => (inner, 1u64.checked_shl(*ordinal).unwrap_or(u64::MAX)),
            Value::Discard(inner) => (inner, 0),
            _ => return,
        };
        if matches!(inner.ty, Ty::Aggregate(_)) && matches!(inner.kind, Value::Call(_)) {
            self.result_fuel -= 1;
            self.projection = Some(bits);
        }
    }

    fn statement(&mut self, stmt: &Stmt) {
        if self.literal_returns.len() < self.literal_limit
            && let Stmt::Return(e, ..) = stmt
            && let Value::StaticStr(text) = &e.kind
            && (1..=64).contains(&text.len())
        {
            self.literal_returns.push((self.caller, text.clone()));
        }
        // The ordinary visitor still visits every call and argument.
        // A constant result says nothing about effects or termination.
        if self.returns
            && !self.structured_return
            && let Stmt::Return(e, ..) = stmt
            && (matches!(e.ty, Ty::Bool | Ty::Unsigned(_))
                || self.call_ranges
                    && matches!(e.ty, Ty::Sum(_) | Ty::Borrow { pointee: Pointee::Slice(_), .. }))
            && let Some(dest) = self.scalar_result(self.caller)
        {
            if let Some(src) = self.expression(e, 8) {
                self.forwards[src].push(dest);
            } else {
                // Even a late failure must invalidate earlier returns.
                self.incoming(dest, Consensus::Dynamic);
            }
        }
        if self.result_fuel != 0
            && let Stmt::Eval(e) = stmt
            && matches!(e.ty, Ty::Aggregate(_))
            && matches!(e.kind, Value::Call(_))
        {
            self.result_fuel -= 1;
            self.projection = Some(0);
        }
        // The visitor enters the outer call before traversing its operands.
        if self.result_fuel != 0
            && self.caller != self.main
            && let Stmt::Return(e, ..) = stmt
            && (matches!(e.ty, Ty::Aggregate(_)) || self.tag_return == Some(e.ty))
            && matches!(e.kind, Value::Call(_))
        {
            self.returning = true;
        }
        if self.locals.is_empty() {
            return;
        }
        // The immediate constructor consumes the destination before visiting
        // any nested expressions. Local nodes also collect reads and escapes.
        if self.result_fuel != 0
            && let Stmt::Set(_, e) | Stmt::Return(e, ..) = stmt
            && matches!(e.ty, Ty::Aggregate(_))
            && let Value::Aggregate(args) = &e.kind
            && args.len() <= self.result_fuel
            && args.len() <= 64
            && args.iter().all(|a| matches!(a.ty, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool))
            && args.iter().any(|arg| field_read(arg).is_some())
        {
            self.constructor = match stmt {
                Stmt::Set(id, _) => Some(self.local_result(*id as usize)),
                _ if self.scalar_return => Some(self.caller),
                _ => None,
            };
            if self.constructor.is_some() {
                self.result_fuel -= args.len();
            }
        }
        // Visit calls root immediately for a bare read. Suppress only the
        // whole-record local read, retaining ordinary parameter liveness.
        if self.result_fuel != 0
            && let Stmt::Set(_, e) | Stmt::Return(e, ..) = stmt
            && matches!(e.ty, Ty::Aggregate(_))
            && matches!(e.kind, Value::ReadPlace(_))
            && let Some(src) = forwarded(e)
        {
            let dest = if let Stmt::Set(dest, _) = stmt {
                self.local_result(*dest as usize)
            } else if self.caller != self.main {
                self.caller
            } else {
                return;
            };
            let source = self.local_result(src);
            self.return_edges.entry(dest).or_default().push(ResultEdge::Copy(source));
            self.result_fuel -= 1;
            self.copy_read = true;
        }
        match stmt {
            Stmt::Set(id, e) => {
                // Visit enters a direct call before any of its arguments.
                // Only this outermost call can inherit the binding's demand.
                if matches!(e.kind, Value::Call(_)) {
                    self.assignment = Some(*id as usize);
                }
                self.connect(self.locals.start + *id as usize, e);
            }
            Stmt::StorePlace(_, p, _, _) | Stmt::Replace(_, p, _) => {
                self.incoming(self.locals.start + p.root as usize, Consensus::Dynamic);
            }
            Stmt::Match { value, arms } => {
                if self.tag_limit != 0 && arms.len() < self.result_fuel
                    && matches!(value.ty, Ty::Sum(_))
                    && let Value::Call(call) = &value.kind
                    && let Some(target) = call.instance
                {
                    // The visitor enters this call first. Its arguments
                    // and the statements in all arms are still visited.
                    self.result_fuel -= 1 + arms.len();
                    self.projection = Some(1);
                    if let Some(only) = self.trap_only.get_mut(target as usize) {
                        *only &= arms.iter().all(|arm| arm.payload == Ty::Unit
                            || matches!(arm.body.as_slice(), [Stmt::Trap(_)]));
                    }
                    self.payloads.extend(arms.iter().filter_map(|a| a.binding)
                        .map(|local| (target as usize, local as usize)));
                }
                for id in arms.iter().filter_map(|a| a.binding) {
                    self.incoming(self.locals.start + id as usize, Consensus::Dynamic);
                }
            }
            _ => {}
        }
    }
    fn allocator(&mut self, arg: &Expr) {
        if !(self.marker && marker(arg)) {
            self.expr(arg);
        }
    }
    fn root(&mut self, p: &Place) {
        if !std::mem::take(&mut self.copy_read)
            && let Some(bits) = self.reads.get_mut(p.root as usize)
        {
            *bits |= match p.projections.as_slice() {
                [crate::compiler::logical_place::Projection::Field { ordinal }] if !p.pointer => {
                    1u64.checked_shl(*ordinal).unwrap_or(u64::MAX)
                }
                _ => u64::MAX,
            };
        }
        let id = self.offsets[self.caller] + p.root as usize;
        if id < self.offsets[self.caller + 1] {
            let need = match p.projections.as_slice() {
                [crate::compiler::logical_place::Projection::Field { ordinal }] if !p.pointer => {
                    1u64.checked_shl(*ordinal).map_or(Input::All, Input::Fields)
                }
                _ => Input::All,
            };
            self.mark(id, need);
        }
    }
    fn call(&mut self, c: &InstanceCall, task: bool) {
        if task {
            let target = c.instance.expect("task entry") as usize;
            self.results[target] = u64::MAX;
            self.tasks.insert(target);
            for id in self.offsets[target]..self.offsets[target + 1] {
                self.incoming(id, Consensus::Dynamic);
            }
            // Spawn failure hands the whole original argument back.
            for arg in &c.args {
                self.expr(arg);
            }
            return;
        }
        let target = c.instance.expect("specialized call") as usize;
        // A value returned through another function, retained in a
        // local, or passed as an argument can still own a live payload.
        if self.projection != Some(1) && let Some(only) = self.trap_only.get_mut(target) {
            *only = false;
        }
        // For a sum, only a direct match records this projection. Only
        // unchanged tail calls can relay it. An exhausted visitor records
        // neither, requiring a complete value instead.
        if self.projection != Some(1) && !self.returning
            && let Some(only) = self.arm_results.get_mut(target)
        {
            *only = false;
        }
        // Reuse the mandatory argument visit. A truncated graph cannot
        // identify cycles, so discard the entire scheduling hint on overflow.
        if self.call_limit != 0 {
            if self.ordinary_calls.len() == self.call_limit {
                self.ordinary_calls.clear();
                self.call_limit = 0;
            } else {
                self.ordinary_calls.push((self.caller, target));
            }
        }
        if let Some(site) = self.word_sites.get_mut(&target) {
            site.call(self.caller, &c.args);
        }
        if self.tag_edges.len() < self.tag_limit && matches!(c.result, Ty::Sum(_)) {
            self.tag_edges.push((self.caller, target));
        } else if target < self.caller && self.pair_helpers.len() < self.tag_limit
            && matches!(c.result, Ty::Aggregate(_))
        {
            self.pair_helpers.push(target);
        } else if self.small_sum && target < self.caller && self.guard_edges.len() < self.tag_limit
            && matches!(c.result, Ty::Unsigned(_) | Ty::Bool)
        {
            self.guard_edges.push((self.caller, target));
        }
        if std::mem::take(&mut self.returning) {
            self.result_fuel -= 1;
            self.tracked.insert(target);
            self.return_edges
                .entry(self.caller)
                .or_default()
                .push(ResultEdge::Copy(target));
        } else if let Some(param) = self.argument.take() {
            self.consumers.push((param, target));
        } else if let Some(local) = self.assignment.take() {
            if matches!(c.result, Ty::Sum(_)) {
                // A named sum can escape, be retagged or be used later.
                self.results[target] = u64::MAX;
            } else {
                self.captures.push((target, local));
            }
        } else if let Some(bits) = self.projection.take() {
            if bits == 0 {
                self.tracked.insert(target);
            }
            self.results[target] |= bits;
        } else {
            self.results[target] = u64::MAX;
        }
        for (i, arg) in c.args.iter().enumerate() {
            if self.literals.len() < self.literal_limit
                && let Value::StaticStr(text) = &arg.kind
                && !text.is_empty() && text.len() <= 64
            {
                self.literals.push((target, i, text.clone()));
            } else if self.literal_sources.len() < self.literal_limit
                && let Value::Call(producer) = &arg.kind
                && matches!(arg.ty, Ty::Borrow { mutable: false, pointee: Pointee::Slice(_) })
                && let Some(source) = producer.instance
            {
                self.literal_sources.push((target, i, source as usize));
            }
            let dest = self.offsets[target] + i;
            self.connect(dest, arg);
            let project = self.result_fuel != 0 && self.records[dest];
            if let Some(root) = forwarded(arg) {
                if project && root < self.reads.len() && matches!(arg.kind, Value::ReadPlace(_)) {
                    self.result_fuel -= 1;
                    let node = self.local_result(root);
                    self.consumers.push((dest, node));
                } else if let Some(bits) = self.reads.get_mut(root) {
                    *bits = u64::MAX;
                }
                let id = self.offsets[self.caller] + root;
                if id < self.offsets[self.caller + 1] {
                    self.users[dest].push(id);
                }
            } else {
                // Visit consumes this marker before entering nested arguments.
                if project && matches!(arg.kind, Value::Call(_)) {
                    self.result_fuel -= 1;
                    self.argument = Some(dest);
                }
                self.expr(arg);
            }
        }
    }
}
