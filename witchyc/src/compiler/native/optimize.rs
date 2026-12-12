//! Native optimization decisions are local to one admitted instance.
//! The only state carried between instances is the module work budget.
use super::{Diagnostic, error, inline::Candidates};
use cranelift_codegen::Context;
use cranelift_module::FuncId;
use std::{fs::File, io::Write, time::Instant};

pub(super) struct Pipeline {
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
        let mut guards = literals;
        let mut scalar = literals;
        for name in setting("WITCHY_NATIVE_OPT_DISABLE")?.split(',') {
            match name {
                "" => (),
                "scalar" => scalar = false,
                "guards" => guards = false,
                "literals" => literals = false,
                _ => return Err(error(format!("unknown native optimization {name}"))),
            }
        }
        let mut report = std::env::var_os("WITCHY_NATIVE_OPT_REPORT")
            .map(|path| File::create_new(path).map_err(error))
            .transpose()?;
        if let Some(file) = &mut report {
            writeln!(file,"pass\tinstance\tstatus\tvisits\tforwarded\tprepared\tinlined\texpansion_bound\tphase_ns\tbranches\tremoved\tfolded").map_err(error)?;
        }
        Ok(Self {
            literals,
            guards,
            scalar,
            scalar_budget: 1 << 22,
            guard_budget: 1 << 22,
            remaining: 1 << 20,
            report,
        })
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
                "scalar\t{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t0\t{}\t{}",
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
                "guards\t{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t{}\t{}\t0",
                counts.visits,
                start.elapsed().as_nanos(),
                counts.branches,
                counts.removed
            )
            .map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn inline(
        &mut self,
        candidates: &Candidates,
        context: &mut Context,
        frame: u32,
        function: FuncId,
        index: usize,
    ) -> Result<(), Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut stats = Stats::default();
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
                "literals\t{index}\t{status}\t{}\t{}\t{}\t{}\t{}\t{}\t0\t0\t0",
                stats.visits,
                stats.loads,
                stats.prepared,
                stats.inlined,
                stats.expansion,
                start.elapsed().as_nanos()
            )
            .map_err(error)?;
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
