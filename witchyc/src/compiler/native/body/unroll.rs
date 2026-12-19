//! Strip-mine a canonical ascending U64 loop at the original source sites.
//! Each duplicate uses the original scalar lowering, including traps.
//! The fast loop precedes the unchanged scalar loop, which covers the tail.
use super::{Binary, Block, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, Result, Stmt, Ty, Value};

mod fixed;
mod split;

#[derive(Clone, Copy)]
pub(in crate::compiler::native) enum Tail {
    Fold,
    Stream,
}

#[derive(Default)]
pub(in crate::compiler::native) struct State {
    pub double: bool,
    pub scan: bool,
    pub folds: usize,
    pub fold_growth: usize,
    pub fold_visits: usize,
    pub fold_budget: usize,
    pub fold_sites: String,
    pub fold_ns: u128,
    pub widen: bool,
    pub fold_tail: Option<Tail>,
    pub lanes: bool,
    pub original_scan: bool,
    pub lane_counts: usize,
    pub maps: bool,
    pub numeric: bool,
    pub checked_sums: bool,
    pub fusion: bool,
    pub overwrite_maps: bool,
    pub empty_allocations: bool,
    pub destinations: bool,
    pub increments: bool,
    pub empty_requests: usize,
    pub empty_releases: usize,
    pub token_reads: bool,
    pub niches: bool,
    pub takes: bool,
    pub numeric_helpers: bool,
    pub numeric_fuel: usize,
    pub numeric_work: usize,
    pub zipmaps: bool,
    pub zipped: usize,
    pub copied: usize,
    pub mapped: usize,
    pub map_extra: usize,
    pub path_growth: usize,
    pub descriptor_guards: usize,
    pub guarded_maps: usize,
    pub map_limits: usize,
    pub fold: bool,
    pub rangescan: bool,
    pub extrema: bool,
    pub stream: bool,
    pub ranged: usize,
    pub streams: usize,
    pub stream_extra: usize,
    pub search_extra: usize,
    pub short_slices: u64,
    pub fold_short: usize,
    pub conditions: bool,
    pub unswitch: bool,
    pub extentguards: bool,
    pub extent: super::extent::Counts,
    pub extent_sites: Vec<(u32, Binary)>,
    pub entryguards: bool,
    pub guarded_versions: usize,
    pub peel: bool,
    pub arithmetic: bool,
    pub canonical: bool,
    pub reductions: bool,
    pub split: usize,
    pub split_visits: usize,
    pub split_growth: usize,
    pub split_ns: u128,
    pub split_refused: usize,
    pub split_budget: usize,
    pub split_sites: String,
    pub considered: usize,
    pub unswitched: usize,
    pub peeled: usize,
    pub version_sites: String,
    pub unswitch_growth: usize,
    pub unswitch_ns: u128,
    pub refused: usize,
    pub scans: usize,
    pub scan_visits: usize,
    pub scan_sites: String,
    pub scan_short: usize,
    pub scan_budget: usize,
    pub scan_ns: u128,
    pub factor: Option<usize>,
    pub fixed_budget: usize,
    pub fixed_visits: usize,
    pub fixed_offsets: bool,
    pub available: usize,
    pub visit_limit: usize,
    pub measure: bool,
    pub shift_visits: usize,
    pub shifts_removed: usize,
    pub shift_sites: String,
    pub decisions: String,
    pub decision_count: usize,
    pub ns: u128,
    pub visits: usize,
    pub growth: usize,
    pub full: usize,
    pub partial: usize,
    pub declined: usize,
    pub exhausted: bool,
}

impl State {
    // Synthetic comparisons may share a sentinel site. Number emitted
    // versions within the instance, including copies after unswitching.
    fn record(&mut self, outcome: &str, cost: Option<(&Census<'_>, Option<u64>, usize)>) {
        if !self.measure || self.decisions.len() >= 4096 {
            return;
        }
        use std::fmt::Write;
        if !self.decisions.is_empty() {
            self.decisions.push('|');
        }
        self.decision_count += 1;
        write!(self.decisions, "{}={outcome}", self.decision_count).unwrap();
        if let Some((body, trip, growth)) = cost {
            write!(self.decisions, ",work={},locals={},chain={},growth={growth}",
                body.cost, body.count, body.recurrence).unwrap();
            write!(self.decisions, ",live={},values={},copies={}",
                body.peak, body.values, body.copies).unwrap();
            if let Some(n) = trip {
                write!(self.decisions, ",trip={n}").unwrap();
            }
            if body.exits != 0 {
                write!(self.decisions, ",exits={}", body.exits).unwrap();
            }
            if body.helper || body.divisions != 0 {
                let n = body.divisions;
                write!(self.decisions, ",divisions={n}").unwrap();
            }
        }
        if self.decisions.len() >= 4096 {
            self.decisions.push_str("|limit");
        }
    }
}

#[derive(Debug, PartialEq)]
enum Shape {
    Full(usize),
    Chunk(usize),
}

fn choose(trip: Option<u64>, cost: usize, locals: u32, factor: Option<usize>) -> Option<Shape> {
    if factor == Some(1) || cost == 0 {
        return None;
    }
    if let Some(n) = trip
        && n <= 8
        && n as usize * cost <= 96
        && factor.is_none()
    {
        return Some(Shape::Full(n as usize));
    }
    let width = match factor {
        Some(k @ (2 | 4)) => k,
        None if locals <= 5 && cost <= 10 => 4,
        None if locals <= 9 && cost <= 28 => 2,
        _ => return None,
    };
    if trip.is_some_and(|n| n < width as u64) {
        return None;
    }
    Some(Shape::Chunk(width))
}

// Inspect typed operands without rewriting the source tree. The counter
// is a bare local, so reversing the comparison cannot reorder effects.
pub(super) fn ascending(test: &Expr, canonical: bool) -> Option<(&Expr, &Expr)> {
    match &test.kind {
        Logical::Binary(_, Binary::Lt, i, n) => Some((i, n)),
        Logical::Binary(_, Binary::Gt, n, i) if canonical && variable(i).is_some() => Some((i, n)),
        _ => None,
    }
}

pub(super) fn increment(stmt: &Stmt, canonical: bool) -> Option<u32> {
    let Stmt::StorePlace(_, p, op, e) = stmt else { return None };
    if p.pointer || !p.projections.is_empty() || p.ty != Ty::U64 {
        return None;
    }
    let one = |v: &Expr| matches!(v.kind, Logical::U64(1));
    match (op, &e.kind) {
        (Some(Binary::Add), _) if one(e) => Some(p.root),
        (None, Logical::Binary(_, Binary::Add, a, b)) if canonical
            && ((variable(a) == Some(p.root) && one(b))
                || (one(a) && variable(b) == Some(p.root))) => Some(p.root),
        _ => None,
    }
}

pub(super) fn variable(expr: &Expr) -> Option<u32> {
    match &expr.kind {
        Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() && p.ty == Ty::U64 => {
            Some(p.root)
        }
        _ => None,
    }
}

// A scalar local and a literal are the complete operands. The original
// logical site remains authoritative outside the guarded copies.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Operation {
    op: Binary,
    id: u32,
    constant: u64,
}

impl Operation {
    pub(super) fn of(e: &Expr) -> Option<Self> {
        let Logical::Binary(_, op, left, right) = &e.kind else {
            return None;
        };
        let Logical::U64(constant) = right.kind else {
            return None;
        };
        if e.ty != Ty::U64 || right.ty != Ty::U64 {
            return None;
        }
        Some(Self {
            op: *op,
            id: variable(left)?,
            constant,
        })
    }
}

#[derive(Default)]
pub(super) struct Reuse {
    pub invariant: Option<(Operation, Value)>,
    pub offset: Option<(Operation, Value)>,
}

// Estimate the longest arithmetic path from each argument to the result.
// Zero means unused. These weights affect profitability only. Calls and
// their checked operations are still emitted at their original sites.
#[derive(Clone, Copy)]
pub(in crate::compiler::native) struct Arithmetic {
    nodes: u8,
    product: Option<Product>,
    divisions: u8,
    paths: [u8; 4],
}

#[derive(Clone, Copy)]
enum Product {
    Pair(u8, u8),
    Scaled(u8, u64),
}

fn latency(op: Binary) -> u8 {
    match op {
        Binary::Div | Binary::Rem => 8,
        Binary::Mul => 3,
        _ => 1,
    }
}

pub(super) fn variable_division(op: Binary, divisor: &Expr) -> bool {
    matches!(op, Binary::Div | Binary::Rem) && !matches!(divisor.kind, Logical::U64(_))
}

pub(in crate::compiler::native) fn cost(
    plan: &crate::compiler::instances::Plan,
    i: usize,
    remaining: &mut usize,
    refusal: &mut &'static str,
) -> Option<Arithmetic> {
    use crate::compiler::instances::Plan;
    type Paths = [u8; 4];
    struct Work {
        left: u8,
        divisions: u8,
        exhausted: bool,
    }
    impl Work {
        fn charge(&mut self, nodes: u8) -> Option<()> {
            if nodes > self.left {
                self.exhausted = true;
                return None;
            }
            self.left -= nodes;
            Some(())
        }
    }
    fn price(plan: &Plan, e: &Expr, fuel: &mut Work, depth: usize) -> Option<(Paths, Option<Product>)> {
        fuel.charge(1)?;
        // Only a call at the root of a returned expression can forward a
        // product. Never propagate one from an arithmetic operand.
        let mut callee = None;
        if e.ty != Ty::U64 {
            return None;
        }
        let mut paths = [0; 4];
        match &e.kind {
            Logical::U64(_) => {}
            Logical::ReadPlace(_) => *paths.get_mut(variable(e)? as usize)? = 1,
            Logical::Binary(
                _,
                op @ (Binary::Add | Binary::Sub | Binary::Mul | Binary::Div | Binary::Rem),
                a,
                b,
            ) => {
                if variable_division(*op, b) {
                    fuel.divisions += 1;
                }
                let (x, _) = price(plan, a, fuel, depth)?;
                let (y, _) = price(plan, b, fuel, depth)?;
                for j in 0..4 {
                    let p = x[j].max(y[j]);
                    if p != 0 {
                        paths[j] = p.saturating_add(latency(*op));
                    }
                }
            }
            Logical::Call(c) if depth < 3 && c.contract_site.is_none() => {
                let (next, product) = visit(plan, c.instance? as usize, fuel, depth + 1)?;
                callee = product;
                for (k, arg) in c.args.iter().enumerate() {
                    let (x, _) = price(plan, arg, fuel, depth)?;
                    let p = *next.get(k)?;
                    for j in 0..4 {
                        if p != 0 && x[j] != 0 {
                            paths[j] = paths[j].max(x[j].saturating_add(p - 1));
                        }
                    }
                }
            }
            _ => return None,
        }
        Some((paths, callee))
    }
    // Pricing and product recognition must see the identical expression.
    // Refuse any extra initializer, including an unused checked operation.
    fn returned(f: &super::LogicalFunction) -> Option<(&Expr, u8)> {
        let [bindings @ .., Stmt::Return(e, drops, _)] = super::scan::body(&f.body) else {
            return None;
        };
        if !drops.is_empty() || bindings.len() > 4 {
            return None;
        }
        let mut prefix = bindings;
        let value = super::unbind(e, &mut prefix, f.params.len());
        prefix.is_empty().then_some((value, bindings.len() as u8))
    }
    fn visit(plan: &Plan, i: usize, fuel: &mut Work, depth: usize) -> Option<(Paths, Option<Product>)> {
        let f = &plan.instances.get(i)?.function;
        if f.result != Ty::U64
            || f.params.len() > 4
            || f.params.iter().any(|t| *t != Ty::U64)
            || f.contract.is_some()
            || f.suspends
            || !f.addressed.is_empty()
        {
            return None;
        }
        let (e, copies) = returned(f)?;
        fuel.charge(copies)?;
        let (paths, callee) = price(plan, e, fuel, depth)?;
        Some((paths, product(e, f.params.len(), callee)))
    }
    // Resolve factors while unwinding the same checked walk. Even
    // discarded arguments must be total at every forwarding boundary.
    fn product(e: &Expr, inputs: usize, callee: Option<Product>) -> Option<Product> {
        let formal = |arg: &Expr| {
            let id = variable(arg)?;
            (id < inputs as u32).then_some(id as u8)
        };
        // At least one factor must still name a formal. A constant-only
        // product could itself trap when the original helper executes.
        let bind = |x: &Expr, y: &Expr| match (&x.kind, &y.kind) {
            (Logical::U64(k), _) => Some(Product::Scaled(formal(y)?, *k)),
            (_, Logical::U64(k)) => Some(Product::Scaled(formal(x)?, *k)),
            _ => Some(Product::Pair(formal(x)?, formal(y)?)),
        };
        match &e.kind {
            Logical::Binary(_, Binary::Mul, x, y) => bind(x, y),
            Logical::Call(c) if c.args.iter().all(|arg|
                formal(arg).is_some() || matches!(arg.kind, Logical::U64(_))) => {
                let arg = |id: u8| c.args.get(id as usize);
                match callee? {
                    Product::Pair(x, y) => bind(arg(x)?, arg(y)?),
                    Product::Scaled(x, k) => Some(Product::Scaled(formal(arg(x)?)?, k)),
                }
            }
            _ => None,
        }
    }
    let limit = (*remaining).min(20) as u8;
    let mut fuel = Work { left: limit, divisions: 0, exhausted: false };
    let result = visit(plan, i, &mut fuel, 0);
    let nodes = limit - fuel.left;
    *remaining -= usize::from(nodes);
    if fuel.exhausted {
        *refusal = "budget";
    }
    let (paths, product) = result?;
    Some(Arithmetic { product, nodes, divisions: fuel.divisions, paths })
}

impl Arithmetic {
    pub(in crate::compiler::native) fn describe(self) -> String {
        let kind = match self.product {
            Some(Product::Pair(..)) => "pair",
            Some(Product::Scaled(..)) => "scaled",
            None => "none",
        };
        format!("product={kind},divisions={},paths={:?}", self.divisions, self.paths)
    }
}

// Each edge crosses one iteration. A cycle of k edges therefore
// constrains throughput by its total latency divided by k. Weights
// encode a zero-cost copy as one, and no dependence as zero.
fn carried_latency(paths: &[[u8; 16]; 16], n: usize) -> u8 {
    let mut direct = 0;
    let mut largest = 0;
    for (i, row) in paths[..n].iter().enumerate() {
        direct = direct.max(row[i].saturating_sub(1));
        largest = largest.max(row[..n].iter().copied().max().unwrap_or(0).saturating_sub(1));
    }
    if largest <= direct {
        return direct;
    }

    // Karp's maximum cycle mean with every local a possible start.
    // The longest walk has at most 16 edges of weight at most 254.
    // Keep disconnected and one-way paths out of the result.
    let mut best = [[-1i16; 16]; 17];
    best[0] = [0; 16];
    for step in 1..=n {
        for (dst, row) in paths[..n].iter().enumerate() {
            for (src, &edge) in row[..n].iter().enumerate() {
                let prefix = best[step - 1][src];
                if edge != 0 && prefix >= 0 {
                    best[step][dst] = best[step][dst].max(prefix + i16::from(edge - 1));
                }
            }
        }
    }
    let mut result = direct;
    for dst in 0..n {
        let last = best[n][dst];
        if last < 0 {
            continue;
        }
        let mut bound = largest;
        for (k, row) in best[..n].iter().enumerate() {
            if row[dst] >= 0 {
                let gain = (last - row[dst]).max(0) as usize;
                bound = bound.min(gain.div_ceil(n - k).min(255) as u8);
            }
        }
        result = result.max(bound);
    }
    result
}

struct Census<'a> {
    functions: &'a [super::Function],
    ids: [u32; 16],
    count: usize,
    cost: usize,
    // Exact products disappear from a split loop. Keep their expansion
    // cost separate until we know whether scalar copies will be made.
    product_cost: usize,
    consider_split: bool,
    // Rows describe the current SSA version of each local in terms
    // of loop-entry locals. As in Arithmetic, one encodes a copy.
    paths: [[u8; 16]; 16],
    result: [u8; 16],
    recurrence: u8,
    uses: u16,
    peak: u32,
    values: u32,
    copies: usize,
    helper: bool,
    divisions: u8,
    exits: usize,
    bound_index: u32,
    offset: Option<Operation>,
    invariant: Option<Operation>,
}

#[derive(Default)]
struct ExitPaths {
    suffix: bool,
    next: bool,
}

impl Census<'_> {
    fn add(&mut self, id: u32) -> bool {
        if self.ids[..self.count].contains(&id) {
            return true;
        }
        if self.count == self.ids.len() {
            return false;
        }
        self.paths[self.count][self.count] = 1;
        self.ids[self.count] = id;
        self.count += 1;
        true
    }
    fn depend(&mut self, slot: usize, path: u8) {
        // Even unused helper arguments are evaluated.
        self.uses |= 1 << slot;
        if path == 0 {
            return;
        }
        for (out, &input) in self.result.iter_mut().zip(&self.paths[slot][..self.count]) {
            if input != 0 {
                *out = (*out).max(input.saturating_add(path - 1));
            }
        }
    }

    fn operand(&mut self, e: &Expr, path: u8) -> bool {
        if let Some(op) = Operation::of(e) {
            match op.op {
                Binary::Mul if op.id == self.bound_index && op.constant > 1 => {
                    self.offset = Some(op)
                }
                Binary::Div | Binary::Rem if op.id != self.bound_index && op.constant != 0 => {
                    self.invariant = Some(op)
                }
                _ => (),
            }
        }
        self.cost += 1;
        if self.cost > 40 || e.ty != Ty::U64 {
            return false;
        }
        match &e.kind {
            Logical::Call(c) if c.contract_site.is_none() => {
                let Some(cost) = c
                    .instance
                    .and_then(|i| self.functions.get(i as usize)?.arithmetic)
                else {
                    return false;
                };
                self.helper = true;
                self.divisions = self.divisions.saturating_add(cost.divisions);
                if self.consider_split && cost.product.is_some() {
                    self.product_cost += usize::from(cost.nodes);
                } else {
                    self.cost += usize::from(cost.nodes);
                }
                self.cost <= 40
                    && c.args.len() <= 4
                    && c.args
                        .iter()
                        .zip(cost.paths)
                        .all(|(arg, p)| {
                            // Unused arguments still cost work and can trap.
                            let next = if p == 0 || path == 0 { 0 } else { path.saturating_add(p - 1) };
                            self.operand(arg, next)
                        })
            }
            Logical::U64(_) => true,
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                if !self.add(p.root) {
                    return false;
                }
                let slot = self.ids[..self.count].iter().position(|&id| id == p.root).unwrap();
                self.depend(slot, path);
                true
            }
            Logical::Binary(
                _,
                op @ (Binary::Add | Binary::Sub | Binary::Mul | Binary::Div | Binary::Rem),
                a,
                b,
            ) => {
                if variable_division(*op, b) {
                    self.divisions += 1;
                }
                let next = if path == 0 { 0 } else { path.saturating_add(latency(*op)) };
                self.operand(a, next) && self.operand(b, next)
            }
            _ => false,
        }
    }

    fn exit_expression(&mut self, locals: &[Local], e: &Expr) -> bool {
        let Some((work, calls, divisions, inputs)) =
            super::unswitch::exit_expression(self.functions, locals, e) else { return false };
        self.cost += work;
        self.helper |= calls;
        self.divisions = self.divisions.saturating_add(divisions);
        for id in inputs {
            if !self.add(id) {
                return false;
            }
            let slot = self.ids[..self.count].iter().position(|&v| v == id).unwrap();
            self.depend(slot, 0);
        }
        self.cost <= 40
    }

    // A decision tree can reach the suffix, the next copy, or neither.
    // Check both arms under the same step state. No arm can mutate a local.
    // Each nested test consumes at least four units of the 40-unit budget.
    fn exit_paths(&mut self, locals: &[Local], stmt: &Stmt, stepped: bool) -> Option<ExitPaths> {
        match stmt {
            Stmt::If(test, yes, no) => {
                self.cost += 3;
                self.exit_expression(locals, test).then_some(())?;
                let mut paths = ExitPaths::default();
                for arm in [yes, no] {
                    match arm.as_slice() {
                        [] => paths.suffix = true,
                        [child] => {
                            let branch = self.exit_paths(locals, child, stepped)?;
                            paths.suffix |= branch.suffix;
                            paths.next |= branch.next;
                        }
                        _ => return None,
                    }
                }
                return Some(paths);
            }
            Stmt::Break => {}
            Stmt::Continue if stepped => {}
            Stmt::Return(value, drops, _) if drops.is_empty() => {
                self.exit_expression(locals, value).then_some(())?;
            }
            _ => return None,
        }
        self.exits += 1;
        Some(ExitPaths { suffix: false, next: matches!(stmt, Stmt::Continue) })
    }

    fn legal(&mut self, locals: &[Local], stmts: &[Stmt], index: u32, end: Option<u32>, canonical: bool) -> bool {
        let mut stepped = false;
        let mut early_step = false;
        let mut boolean = false;
        let mut written = [None; 16];
        let mut accesses = [(0u16, 0u16); 16];
        let mut copies = [0u16; 16];
        let mut after = [0u16; 16];
        // The counter and optional bound were interned before the body.
        let mut exits = (1u16 << self.count) - 1;
        for (slot, s) in stmts.iter().enumerate() {
            // A break bypasses every remaining copy and the scalar tail.
            // Continue must have executed the unique counter step already.
            // Otherwise it could repeat the same iteration indefinitely.
            if canonical && matches!(s, Stmt::If(..)) {
                self.uses = 0;
                let before = self.exits;
                let Some(paths) = self.exit_paths(locals, s, stepped) else { return false };
                // A terminal tree must still have a reachable next copy.
                if before == self.exits || (!paths.suffix && !paths.next) {
                    return false;
                }
                accesses[slot] = (self.uses, 0);
                continue;
            }
            let (id, op, e) = match s {
                Stmt::StorePlace(_, p, op, e)
                    if !p.pointer && p.projections.is_empty() && p.ty == Ty::U64 =>
                {
                    (p.root, *op, e)
                }
                Stmt::Set(id, e) => (*id, None, e),
                Stmt::Expire(ids) if ids.len() <= 16 => continue,
                _ => return false,
            };
            early_step |= stepped;
            written[slot] = Some(id);
            if op.is_some_and(|op| variable_division(op, e)) {
                self.divisions += 1;
            }
            if Some(id) == end || !self.add(id) {
                return false;
            }
            let dst = self.ids[..self.count].iter().position(|&local| local == id).unwrap();
            self.uses = 0;
            self.result = [0; 16];
            let path = 1 + op.map_or(0, latency);
            if op.is_some() {
                self.depend(dst, path);
            }
            if canonical && e.ty == Ty::Bool && op.is_none() {
                boolean = true;
                if !self.exit_expression(locals, e) {
                    return false;
                }
            } else if !self.operand(e, path) {
                return false;
            }
            accesses[slot] = (self.uses, 1 << dst);
            if op.is_none() && variable(e).is_some() {
                copies[slot] = self.uses;
                self.copies += 1;
            }
            if matches!(s, Stmt::StorePlace(..)) {
                // Conservatively keep assignments visible after loop exit.
                exits |= 1 << dst;
            }
            self.paths[dst] = self.result;
            self.cost += 1;
            if id == index {
                if stepped || increment(s, canonical) != Some(index)
                {
                    return false;
                }
                stepped = true;
            }
        }
        // For a straight-line body live-in is GEN | (live-out & !KILL).
        // One backward walk discovers every upward-exposed use. The
        // second starts with those uses live across the back edge.
        let mut live = exits;
        for _ in 0..2 {
            live |= exits;
            for (slot, &(uses, def)) in accesses[..stmts.len()].iter().enumerate().rev() {
                after[slot] = live | def;
                self.peak = self.peak.max((live | def).count_ones());
                live = (live & !def) | uses;
                self.peak = self.peak.max(live.count_ones());
            }
        }
        self.values = self.peak;
        if self.copies != 0 {
            // The first sixteen identities are distinct entry values.
            // Assignments create a fresh value or snapshot the source's
            // current identity. A later update cannot change an old copy.
            let mut versions: [u32; 16] = std::array::from_fn(|i| 1 << i);
            self.values = live.count_ones();
            for (slot, &(_, def)) in accesses[..stmts.len()].iter().enumerate() {
                if def == 0 {
                    continue;
                }
                versions[def.trailing_zeros() as usize] = if copies[slot] == 0 {
                    1 << (16 + slot)
                } else {
                    versions[copies[slot].trailing_zeros() as usize]
                };
                let mut mask = after[slot];
                let mut distinct = 0u32;
                while mask != 0 {
                    distinct |= versions[mask.trailing_zeros() as usize];
                    mask &= mask - 1;
                }
                self.values = self.values.max(distinct.count_ones());
            }
        }
        // Only the final definition flows around the back edge.
        self.recurrence = carried_latency(&self.paths, self.count);
        if self.exits != 0 {
            // A skipped suffix may carry any of the incoming locals.
            // Price all identities and avoid speculative substitutions.
            self.values = self.count as u32;
            self.invariant = None;
        }
        if early_step || self.exits != 0 {
            self.offset = None;
        }
        if self
            .invariant
            .is_some_and(|op| written.contains(&Some(op.id)))
        {
            self.invariant = None;
        }
        stepped && (!boolean || self.exits != 0)
    }
}

impl Body<'_, '_> {
    // An entire chunk fits exactly when i < limit.saturating_sub(width - 1).
    // Compute the exclusive threshold once, without forming i + width.
    // This handles reversed ranges and the maximum unsigned endpoint.
    pub(super) fn chunk_stop(&mut self, limit: Value, width: u64) -> Option<Value> {
        if !self.loops.arithmetic {
            return None;
        }
        let margin = self.constant(width - 1);
        let zero = self.constant(0);
        let valid = self.fb.ins().icmp(IntCC::UnsignedGreaterThan, limit, margin);
        // The wrapped difference is discarded for every short range.
        let difference = self.fb.ins().isub(limit, margin);
        Some(self.fb.ins().select(valid, difference, zero))
    }

    // Share the saturating threshold between entry and the rotated
    // backedge. A separate constant-start test can sink the subtraction
    // into the loop when Cranelift rematerializes the latch limit.
    pub(super) fn chunk_entry(
        &mut self, start: Value, limit: Value, width: u64,
    ) -> (Value, Option<Value>) {
        let stop = self.chunk_stop(limit, width);
        (self.chunk_fits(start, limit, width, stop), stop)
    }

    pub(super) fn chunk_fits(
        &mut self, i: Value, limit: Value, width: u64, stop: Option<Value>,
    ) -> Value {
        if let Some(end) = stop {
            return self.fb.ins().icmp(IntCC::UnsignedLessThan, i, end);
        }
        let ordered = self.fb.ins().icmp(IntCC::UnsignedLessThan, i, limit);
        let left = self.fb.ins().isub(limit, i);
        let k = self.constant(width);
        let fits = self.fb.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, left, k);
        self.fb.ins().band(ordered, fits)
    }

    // The first chunk was guarded and every update advances by exactly
    // width, so next <= limit even when the threshold is disabled.
    pub(super) fn another_chunk(
        &mut self, next: Value, limit: Value, width: u64, stop: Option<Value>,
    ) -> Value {
        if let Some(end) = stop {
            return self.fb.ins().icmp(IntCC::UnsignedLessThan, next, end);
        }
        let remaining = self.fb.ins().isub(limit, next);
        let k = self.constant(width);
        self.fb.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, remaining, k)
    }

    pub(super) fn unroll(&mut self, condition: &Expr, stmts: &[Stmt]) -> Result<bool> {
        if self.loops.factor == Some(1) {
            return Ok(false);
        }
        if self.loops.visits >= self.loops.visit_limit || self.loops.growth >= self.loops.available
        {
            self.loops.exhausted = true;
            self.loops.record("budget", None);
            return Ok(false);
        }
        let start = self.loops.measure.then(std::time::Instant::now);
        let result = self.unroll_counted(condition, stmts);
        if let Some(t) = start {
            self.loops.ns += t.elapsed().as_nanos();
        }
        result
    }

    fn unrolled_copy(&mut self, stmts: &[Stmt], exit: Option<Block>) -> Result<()> {
        if let Some(exit) = exit {
            let next = self.fb.create_block();
            if self.block(stmts, Some((next, exit)))? {
                self.fb.ins().jump(next, &[]);
            }
            self.switch_to(next);
        } else {
            self.block(stmts, None)?;
        }
        Ok(())
    }

    fn unroll_counted(&mut self, condition: &Expr, stmts: &[Stmt]) -> Result<bool> {
        self.loops.visits += 1;
        let Some((a, b)) = ascending(condition, self.loops.canonical) else {
            self.loops.record("condition", None);
            return Ok(false);
        };
        let Some(index) = variable(a) else {
            self.loops.record("index", None);
            return Ok(false);
        };
        let end = variable(b);
        if self.loops.fixed_visits < self.loops.fixed_budget
            && self.fixed_loop(index, b, stmts)?
        {
            return Ok(true);
        }
        if stmts.len() > 16
            || b.ty != Ty::U64
            || (end.is_none() && !matches!(b.kind, Logical::U64(_)))
        {
            self.loops.record("limit-or-body-size", None);
            return Ok(false);
        }
        let mut census = Census {
            functions: self.functions,
            ids: [0; 16],
            count: 0,
            cost: 0,
            product_cost: 0,
            consider_split: self.loops.reductions && self.loops.factor.is_none(),
            paths: [[0; 16]; 16],
            result: [0; 16],
            recurrence: 0,
            uses: 0,
            peak: 0,
            values: 0,
            copies: 0,
            helper: false,
            divisions: 0,
            exits: 0,
            bound_index: index,
            offset: None,
            invariant: None,
        };
        if !census.add(index)
            || end.is_some_and(|id| !census.add(id))
            || !census.legal(&self.locals, stmts, index, end, self.loops.canonical)
            || !census.ids[..census.count]
                .iter()
                .all(|id| matches!(self.locals[*id as usize], Local::Scalar(_, I64)))
        {
            self.loops.record("unsupported-body", None);
            return Ok(false);
        }
        let Local::Scalar(counter, _) = self.locals[index as usize] else {
            unreachable!()
        };
        let start = self.fb.use_var(counter);
        let limit = self.one(b)?;
        let trip = self
            .literal_word(start)
            .zip(self.literal_word(limit))
            .map(|(i, n)| n.saturating_sub(i));
        if census.exits == 0 && self.loops.reductions && self.loops.factor.is_none() {
            self.loops.split_visits += 1;
            let start_time = self.loops.measure.then(std::time::Instant::now);
            let plan = split::Sum::of(stmts, index, self.functions, self.loops.canonical);
            let mut proposed = 0;
            let outcome = match plan {
                Err(reason) => Err(reason),
                Ok(plan) => {
                    proposed = plan.expansion();
                    if trip.is_some_and(|n| n < 8) {
                        self.loops.split_refused += 1;
                        Err("short")
                    } else if self.loops.growth + proposed > self.loops.available {
                        self.loops.split_budget += 1;
                        Err("budget")
                    } else {
                        self.loops.split += 1;
                        self.loops.split_growth += proposed;
                        self.loops.growth += proposed;
                        plan.emit(self, index, start, limit);
                        Ok(())
                    }
                }
            };
            if let Some(t) = start_time {
                self.loops.split_ns += t.elapsed().as_nanos();
                // Range conditions have a synthetic site. Anchor the decision
                // to the first remainder and distinguish emitted copies.
                if let Logical::Binary(site, ..) = &condition.kind {
                    use std::fmt::Write;
                    let sites = &mut self.loops.split_sites;
                    if sites.len() < 4096 {
                        if !sites.is_empty() { sites.push('|'); }
                        let site = stmts.iter().find_map(|stmt| {
                            if let Stmt::StorePlace(_, _, None, value) = stmt
                                && let Logical::Binary(id, Binary::Rem, ..) = &value.kind
                            {
                                return Some(id);
                            }
                            None
                        }).unwrap_or(site);
                        let result = outcome.err().unwrap_or("applied");
                        write!(sites, "{site}#{}={result},proposed={proposed}", self.loops.split_visits).unwrap();
                        if sites.len() >= 4096 { sites.push_str("|limit"); }
                    }
                }
            }
            if outcome.is_ok() {
                // The original loop remains the fallback and scalar tail.
                self.loops.record("reduction", Some((&census, trip, 0)));
                return Ok(false);
            }
        }
        // All scalar proposals still pay for the entire helper chain.
        // The last assignment can add one unit after the operand cap.
        census.cost += census.product_cost;
        if census.cost > 41 {
            self.loops.declined += 1;
            self.loops.record("cost", Some((&census, trip, 0)));
            return Ok(false);
        }
        let pressure = if self.loops.arithmetic { census.values } else { census.count as u32 };
        let Some(shape) = choose(trip, census.cost, pressure, self.loops.factor) else {
            self.loops.declined += 1;
            self.loops.record("cost", Some((&census, trip, 0)));
            return Ok(false);
        };
        // The usual cost includes actual arguments and the specialized
        // expression. Pay that full expansion cost even if inlining removes
        // the calls. Allow a larger chunk only when the useful work can
        // overlap a short carried path, with few locals and room for a tail.
        let shape = match shape {
            Shape::Chunk(_) if self.loops.arithmetic && self.loops.factor.is_none() => {
                // Charge the same variable operations across helper boundaries.
                // Even when quotient reuse later combines a pair, each chunk
                // and its tail would still need separate division sequences.
                if census.divisions >= 2 || (census.helper && pressure > 7) {
                    self.loops.declined += 1;
                    self.loops.record("pressure-or-division", Some((&census, trip, 0)));
                    return Ok(false);
                }
                if census.exits != 0 || census.recurrence > 2 {
                    Shape::Chunk(2)
                } else if pressure <= 5
                    // Scalar copies bind existing SSA values. Charge
                    // their full lowering cost against expansion below.
                    && census.cost - 2 * census.copies <= 16
                    && trip.is_none_or(|n| n >= 8)
                {
                    Shape::Chunk(4)
                } else {
                    shape
                }
            }
            _ => shape,
        };
        // For short constant ranges a pair avoids two extra scalar
        // copies when the four-wide remainder would be two or three.
        let shape = match shape {
            Shape::Chunk(4) if self.loops.arithmetic && self.loops.factor.is_none()
                && trip.is_some_and(|n| n < 32 && n % 4 >= 2) => Shape::Chunk(2),
            other => other,
        };
        let exact = match (&shape, trip, self.literal_word(limit)) {
            (Shape::Chunk(k), Some(n), Some(end)) if self.loops.arithmetic => {
                // A known unsafe product still needs checked lowering in
                // every lane. No speculative offset or fallback edge.
                if census.offset.is_some_and(|op| end > u64::MAX / op.constant + 1) {
                    census.offset = None;
                }
                let remainder = n % *k as u64;
                Some((end - remainder, remainder as usize))
            }
            _ => None,
        };
        let growth = match shape {
            Shape::Full(n) => n.saturating_sub(1) * census.cost,
            Shape::Chunk(k) => {
                // The original body already accounts for one copy.
                let copies = exact.map_or(k, |(_, tail)| k + tail - 1);
                copies * census.cost
                    + 8
                    + if census.offset.is_some() { k + 4 } else { 0 }
                    + if census.invariant.is_some() { 10 } else { 0 }
            }
        };
        if self.loops.growth + growth > self.loops.available {
            self.loops.exhausted = true;
            self.loops.record("growth-budget", Some((&census, trip, growth)));
            return Ok(false);
        }
        let outcome = match shape {
            Shape::Full(_) => "full",
            Shape::Chunk(2) => "partial-2",
            Shape::Chunk(_) => "partial-4",
        };
        self.loops.record(outcome, Some((&census, trip, growth)));
        if let Some((_, tail)) = exact
            && self.loops.measure && self.loops.decisions.len() < 4096
        {
            use std::fmt::Write;
            write!(self.loops.decisions, ",tail={tail}").unwrap();
        }
        self.loops.growth += growth;
        let exit = (census.exits != 0).then(|| self.fb.create_block());
        match shape {
            Shape::Full(n) => {
                self.loops.full += 1;
                for _ in 0..n {
                    self.unrolled_copy(stmts, exit)?;
                }
                if let Some(exit) = exit {
                    self.fb.ins().jump(exit, &[]);
                    self.switch_to(exit);
                }
                Ok(true)
            }
            Shape::Chunk(width) => {
                self.loops.partial += 1;
                let head = self.fb.create_block();
                let run = self.fb.create_block();
                let tail = self.fb.create_block();
                // The preheader only speculates total scalar arithmetic.
                // The dividend is never written and the divisor is nonzero.
                if let Some(op) = census.invariant {
                    let Local::Scalar(var, _) = self.locals[op.id as usize] else {
                        unreachable!()
                    };
                    let dividend = self.fb.use_var(var);
                    let value = self.unsigned_constant_division(op.op, dividend, op.constant);
                    self.reuse.invariant = Some((op, value));
                }
                // Every index below limit has a representable product when
                // limit <= floor(MAX/stride)+1. Otherwise use the original
                // checked loop, which may exit or trap before any overflow.
                let stop = exact.map(|(end, _)| self.constant(end))
                    .or_else(|| self.chunk_stop(limit, width as u64));
                if let Some(op) = census.offset && exact.is_none() {
                    let max = self.constant(u64::MAX / op.constant + 1);
                    let safe = self
                        .fb
                        .ins()
                        .icmp(IntCC::UnsignedLessThanOrEqual, limit, max);
                    self.fb.ins().brif(safe, head, &[], tail, &[]);
                } else {
                    self.fb.ins().jump(head, &[]);
                }
                self.switch_to(head);
                let i = self.fb.use_var(counter);
                let enough = self.chunk_fits(i, limit, width as u64, stop);
                self.fb.ins().brif(enough, run, &[], tail, &[]);
                self.switch_to(run);
                // Derive successive byte offsets by addition within a
                // complete chunk. Never compute the one-past product.
                let stride = census.offset.map(|op| self.constant(op.constant));
                if let (Some(op), Some(k)) = (census.offset, stride) {
                    self.reuse.offset = Some((op, self.fb.ins().imul(i, k)));
                }
                for lane in 0..width {
                    self.unrolled_copy(stmts, exit)?;
                    if lane + 1 < width
                        && let (Some((op, v)), Some(k)) = (self.reuse.offset, stride)
                    {
                        self.reuse.offset = Some((op, self.fb.ins().iadd(v, k)));
                    }
                }
                self.reuse = Reuse::default();
                self.fb.ins().jump(head, &[]);
                self.switch_to(tail);
                if let Some((_, remainder)) = exact {
                    for _ in 0..remainder {
                        self.unrolled_copy(stmts, exit)?;
                    }
                } else if exit.is_some() {
                    self.scalar_loop(condition, stmts)?;
                } else {
                    return Ok(false);
                }
                if let Some(exit) = exit {
                    self.fb.ins().jump(exit, &[]);
                    self.switch_to(exit);
                }
                Ok(true)
            }
        }
    }
}

#[test]
fn choose_full_partial_and_scalar() {
    assert_eq!(choose(Some(4), 8, 3, None), Some(Shape::Full(4)));
    assert_eq!(choose(Some(0), 8, 3, None), Some(Shape::Full(0)));
    assert_eq!(choose(Some(u64::MAX), 8, 3, None), Some(Shape::Chunk(4)));
    assert_eq!(choose(None, 24, 8, None), Some(Shape::Chunk(2)));
    assert_eq!(choose(None, 30, 8, None), None);
    assert_eq!(choose(Some(5), 8, 3, Some(1)), None);
    assert_eq!(choose(None, 8, 3, Some(2)), Some(Shape::Chunk(2)));
    for k in [2, 4] {
        for start in [0, 1, 7, u64::MAX - 4, u64::MAX] {
            for end in [0, 1, 2, 3, 4, 5, 9, u64::MAX - 1, u64::MAX] {
                assert_eq!(
                    start < end && end.wrapping_sub(start) >= k,
                    start.checked_add(k).is_some_and(|v| v <= end)
                );
            }
        }
    }
}
