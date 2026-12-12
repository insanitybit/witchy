//! Native optimization decisions are local to one admitted instance.
//! The only state carried between instances is the module work budget.
use super::{Diagnostic, error, inline::Candidates};
use cranelift_codegen::Context;
use cranelift_module::FuncId;
use std::{fs::File, io::Write, time::Instant};

pub(super) struct Pipeline {
    unroll: Option<usize>,
    expansion: usize,
    loop_visits: usize,
    special_clones: usize,
    special_budget: usize,
    edge_budget: usize,
    capture_budget: usize,
    pair_budget: usize,
    scan: bool,
    aggregate_budget: usize,
    pub(super) calls: bool,
    literals: bool,
    guards: bool,
    scalar: bool,
    scalar_budget: usize,
    guard_budget: usize,
    remaining: usize,
    report: Option<File>,
}

#[derive(Default)]
pub(super) struct Stats {
    pub visits: usize,
    pub special: super::inline::specialize::Work,
    pub capture_candidate: bool,
    pub loads: usize,
    pub prepared: usize,
    pub inlined: usize,
    pub expansion: usize,
}

impl Pipeline {
    pub(super) fn new() -> Result<Self, Diagnostic> {
        let setting = |key| match std::env::var(key) {
            Ok(s) => Ok(s),
            Err(std::env::VarError::NotPresent) => Ok(String::new()),
            Err(e) => Err(error(e)),
        };
        let mut literals = match setting("WITCHY_NATIVE_OPT")?.as_str() {
            "" | "on" => !super::checked(),
            "off" => false,
            _ => return Err(error("expected WITCHY_NATIVE_OPT=on or off")),
        };
        let mut unroll = match setting("WITCHY_NATIVE_UNROLL")?.as_str() {
            "" | "auto" => None,
            "1" => Some(1),
            "2" => Some(2),
            "4" => Some(4),
            _ => return Err(error("expected WITCHY_NATIVE_UNROLL=auto, 1, 2 or 4")),
        };
        if !literals {
            unroll = Some(1);
        }
        let mut scan = literals && cfg!(any(target_arch = "aarch64", target_arch = "x86_64"));
        let mut specialize = literals;
        let mut edges = literals;
        let mut captures = literals;
        let mut pairs = scan;
        let mut aggregates = literals;
        let mut calls = literals;
        let mut guards = literals;
        let mut scalar = literals;
        for name in setting("WITCHY_NATIVE_OPT_DISABLE")?.split(',') {
            match name {
                "" => (),
                "specialize" => specialize = false,
                "edges" => edges = false,
                "captures" => captures = false,
                "pairs" => pairs = false,
                "scan" => scan = false,
                "aggregates" => aggregates = false,
                "calls" => calls = false,
                "scalar" => scalar = false,
                "unroll" => unroll = Some(1),
                "guards" => guards = false,
                "literals" => literals = false,
                _ => return Err(error(format!("unknown native optimization {name}"))),
            }
        }
        let mut report = std::env::var_os("WITCHY_NATIVE_OPT_REPORT")
            .map(|path| File::create_new(path).map_err(error))
            .transpose()?;
        if let Some(file) = &mut report {
            writeln!(file,"pass\tinstance\tstatus\tvisits\tforwarded\tprepared\tinlined\texpansion_bound\tphase_ns\tbranches\tremoved\tfolded\tfull\tpartial\tdeclined").map_err(error)?;
        }
        Ok(Self {
            unroll,
            expansion: 8192,
            loop_visits: 16384,
            special_clones: 128,
            special_budget: if specialize { 65536 } else { 0 },
            edge_budget: if edges { 1 << 20 } else { 0 },
            capture_budget: if captures { 1 << 18 } else { 0 },
            pair_budget: if pairs { 65536 } else { 0 },
            scan,
            aggregate_budget: if aggregates { 1 << 20 } else { 0 },
            calls,
            literals,
            guards,
            scalar,
            scalar_budget: 1 << 22,
            guard_budget: 1 << 22,
            remaining: 1 << 20,
            report,
        })
    }

    pub(super) fn aggregates(
        &mut self,
        index: usize,
        function: &crate::compiler::logical_body::Function,
        layout: &super::layout::Layout<'_>,
    ) -> Result<super::body::aggregates::Plan, Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let plan = super::body::aggregates::analyze(function, layout, &mut self.aggregate_budget)?;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if plan.split + plan.reused > 0 { "applied" }
                else if self.aggregate_budget == 0 { "disabled-or-budget" }
                else { "no-candidate" };
            writeln!(report, "aggregates\t{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t0\t{}\t{}\t0\t0\t{}",
                plan.visits, start.elapsed().as_nanos(), plan.reused, plan.split, plan.refused).map_err(error)?;
        }
        Ok(plan)
    }

    pub(super) fn pairs(&self) -> super::body::pairs::Pairs {
        super::body::pairs::Pairs { limit: self.pair_budget.min(256), ..Default::default() }
    }

    pub(super) fn finish_pairs(&mut self, index: usize, state: super::body::pairs::Pairs) -> Result<(), Diagnostic> {
        self.pair_budget -= state.visits;
        if let Some(report) = &mut self.report {
            let status = if state.packed > 0 { "applied" }
                else if state.visits == state.limit { "disabled-or-budget" }
                else if state.declined > 0 { "incompatible" }
                else { "no-pairs" };
            writeln!(report, "pairs\t{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t0\t{}\t0\t0\t0\t{}",
                state.visits, state.elapsed, state.packed, state.declined).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn loops(&self) -> super::body::unroll::State {
        super::body::unroll::State {
            measure: self.report.is_some(),
            scan: self.scan,
            factor: self.unroll,
            available: self.expansion.min(256),
            visit_limit: self.loop_visits.min(128),
            ..Default::default()
        }
    }

    pub(super) fn finish_loops(
        &mut self,
        index: usize,
        state: super::body::unroll::State,
    ) -> Result<(), Diagnostic> {
        self.expansion -= state.growth;
        self.loop_visits -= state.visits;
        if let Some(report) = &mut self.report {
            let outcome = if !self.scan { "disabled" } else if state.scans > 0 { "applied" } else { "no-scan" };
            writeln!(report, "scan\t{index}\t{outcome}\t{}\t0\t0\t0\t{}\t{}\t0\t{}\t0\t0\t0\t0",
                state.scan_visits, state.scans * 40, state.scan_ns, state.scans).map_err(error)?;
            let status = if self.unroll == Some(1) {
                "disabled"
            } else if state.exhausted || state.available == 0 {
                "budget"
            } else if state.partial + state.full > 0 {
                "applied"
            } else if state.declined > 0 {
                "cost"
            } else {
                "no-counted-loop"
            };
            writeln!(
                report,
                "unroll\t{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t0\t0\t0\t{}\t{}\t{}",
                state.visits - state.scan_visits, state.growth - state.scans * 40, state.ns, state.full, state.partial, state.declined
            )
            .map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn simplify(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: Option<&super::alias::Flow>,
        index: usize,
    ) -> Result<(), Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut values = super::scalar::Counts::default();
        let status = match flow {
            _ if !self.scalar => "disabled",
            None => "no-flow",
            Some(flow) => super::scalar::run(f, flow, &mut values, &mut self.scalar_budget),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            writeln!(
                report,
                "scalar\t{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t0\t{}\t{}\t0\t0\t0",
                values.visits,
                values.reused,
                start.elapsed().as_nanos(),
                values.dead,
                values.folded
            )
            .map_err(error)?;
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut counts = super::guards::Counts::default();
        let status = match flow {
            _ if !self.guards => "disabled",
            None => "no-flow",
            Some(_) if f.dfg.num_insts() < 3 => "tiny",
            Some(flow) => super::guards::simplify(f, flow, &mut counts, &mut self.guard_budget),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            writeln!(
                report,
                "guards\t{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t{}\t{}\t0\t0\t0\t0",
                counts.visits,
                start.elapsed().as_nanos(),
                counts.branches,
                counts.removed
            )
            .map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn prepare_calls(&self, candidates: &Candidates, f: &mut cranelift_codegen::ir::Function) -> Stats {
        let mut stats = Stats::default();
        stats.special.limit = self.special_clones.min(2);
        if stats.special.limit > 0 { stats.special.budget = self.special_budget.min(1024); }
        stats.special.measure = self.report.is_some();
        if stats.special.budget > 0 && candidates.enabled() && !f.dfg.ext_funcs.is_empty() {
            stats.special.prepare(candidates, f);
        }
        stats
    }

    pub(super) fn inline(
        &mut self,
        candidates: &Candidates,
        context: &mut Context,
        frame: u32,
        function: FuncId,
        mut stats: Stats,
        index: usize,
    ) -> Result<(), Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let f = &context.func;
        let skipped = if !self.literals || !candidates.enabled() {
            Some("disabled")
        } else if f.dfg.ext_funcs.is_empty() {
            Some("leaf")
        } else if !reserve(
            &mut self.remaining,
            f.dfg.num_insts(),
            f.dfg.ext_funcs.len(),
        ) {
            Some("budget")
        } else {
            None
        };
        let prepared = if skipped.is_none() {
            candidates.prepare_literals(&mut context.func, &mut stats)
        } else {
            Default::default()
        };
        candidates.inline(context, frame, function, &prepared, &mut stats)?;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if stats.inlined > 0 {
                "applied"
            } else if stats.prepared > 0 {
                "no-eligible-call"
            } else {
                skipped.unwrap_or("no-symbol-leaf")
            };
            writeln!(
                report,
                "literals\t{index}\t{status}\t{}\t{}\t{}\t{}\t{}\t{}\t0\t0\t0\t0\t0\t0",
                stats.visits,
                stats.loads,
                stats.prepared,
                stats.inlined,
                stats.expansion,
                start.elapsed().as_nanos()
            )
            .map_err(error)?;
        }
        let work = &stats.special;
        self.special_budget -= work.visits;
        self.special_clones -= work.clones;
        if let Some(report) = &mut self.report {
            let status = if work.clones > 0 { "applied" } else if work.budget == 0 { "disabled-or-budget" }
                else if work.attempts > 0 { "unknown-or-large" } else { "no-large-call" };
            writeln!(report, "specialize\t{index}\t{status}\t{}\t0\t{}\t{}\t{}\t{}\t0\t0\t0\t0\t0\t{}",
                work.visits, work.attempts, work.clones, work.growth, work.elapsed, work.attempts-work.clones).map_err(error)?;
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let f = &mut context.func;
        let cost = f.dfg.num_insts();
        let (status, visits, removed) = if self.capture_budget == 0 {
            ("disabled-or-budget", 0, 0)
        } else if !stats.capture_candidate || f.sized_stack_slots.is_empty() {
            ("no-environment", 0, 0)
        } else if cost > 2048 || cost > self.capture_budget {
            ("budget", 0, 0)
        } else {
            self.capture_budget -= cost;
            let removed = super::inline::captures(f);
            (if removed > 0 { "applied" } else { "no-private-word" }, cost, removed)
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            writeln!(report, "captures\t{index}\t{status}\t{visits}\t{removed}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos()).map_err(error)?;
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let (visits, changed) = super::edges::run(f, &mut self.edge_budget);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if changed > 0 { "applied" } else if visits == 0 { "disabled-or-budget" } else { "no-dispatch" };
            writeln!(report, "edges\t{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t{changed}\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos()).map_err(error)?;
        }
        Ok(())
    }
}

// Charge the worst case before modifying either namespace or any SSA value.
// The existing inliner separately caps total expansion at 512 per caller.
fn reserve(left: &mut usize, instructions: usize, calls: usize) -> bool {
    if instructions > 2048 || calls > 64 {
        return false;
    }
    let Some(next) = left.checked_sub(instructions + calls + 4 * 64) else {
        return false;
    };
    *left = next;
    true
}

#[test]
fn exhaustion_is_atomic() {
    let mut left = 2048 + 64 + 256;
    assert!(!reserve(&mut left, 2049, 1));
    assert!(!reserve(&mut left, 1, 65));
    assert!(reserve(&mut left, 2048, 64));
    assert!(!reserve(&mut left, 1, 1));
    assert_eq!(left, 0);
}
