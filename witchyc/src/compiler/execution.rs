//! Diagnostic may-effects over the specialized program. The build never
//! consults this report to justify removing the operations it describes.
use super::{
    caps, files,
    instances::Plan,
    logical_body::{Expr, InstanceCall, Pointee, Stmt, Ty, Value},
    logical_place::{Place, Projection},
    logical_visit::Visit,
    operations::{BoxOp as B, StorageOp},
    traps,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::Write,
};

pub fn effects_file(input: &std::path::Path) -> Result<String, String> {
    inspect_file(input, None)
}

pub fn check_effect(input: &std::path::Path, name: &str, promise: &str) -> Result<String, String> {
    let promise = match promise {
        "noalloc" => Promise::NoAlloc,
        "noblock" => Promise::NoBlock,
        "nosuspend" => Promise::NoSuspend,
        "noreentry" => Promise::NoReentry,
        _ => return Err(format!("unknown effect promise {promise}")),
    };
    inspect_file(input, Some((name, promise)))
}

#[derive(Clone, Copy, Debug)]
enum Promise {
    NoAlloc,
    NoBlock,
    NoSuspend,
    NoReentry,
}
impl Promise {
    fn excludes(self, effect: &str) -> bool {
        if effect == "unknown effects" {
            return true;
        }
        match self {
            Self::NoAlloc => matches!(
                effect,
                "allocate"
                    | "unknown runtime allocation"
                    | "unknown host memory and allocation"
                    | "unknown pointer memory effects"
            ),
            Self::NoBlock => effect == "may block",
            Self::NoSuspend => effect == "suspend",
            Self::NoReentry => effect == "run other code",
        }
    }
}

fn inspect_file(input: &std::path::Path, check: Option<(&str, Promise)>) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    let render = |e| files::render(&source, &parts, &e);
    let mut session = super::proof_session::Session::publishing().map_err(render)?;
    let result = (|| {
        let (checked, _) = super::analyze_gated(&source, session.as_mut(), None, || {
            super::wasm::analyze(&source, &files::starts(&parts))
        })?;
        let (syntax, logical) = checked.into_parts();
        let held = caps::footprint(&logical, caps::main_grant(&syntax));
        let goals = super::source_vc::prepare_with_sites(&logical)?;
        let catalog = super::proof_reach::Catalog::of(&source, &syntax, &logical.functions);
        let plan = super::instances::prepare(logical)?;
        let (goals, left_out) = catalog.unreached_by_plan(&plan).select(goals);
        let proved = goals.proved_arithmetic.clone();
        let sites = goals.proved_sites.clone();
        super::verify_build(&syntax, &source, goals, session.as_mut(), &left_out, None)?;
        traps::check_pure(&plan)?;
        if let Some(p) = traps::Promises::prepare(&plan) {
            p.check(&proved, &sites)?;
        }
        Ok(report(&plan, &held, &proved, &sites, check))
    })();
    if let Some(session) = session.as_mut() {
        if result.is_err() {
            session.refuse();
        } else {
            session.validate_publication().map_err(render)?;
            session.finish().map_err(render)?;
        }
    }
    result.map_err(render)?
}

// These names identify roots within the witness function only. They
// are diagnostic information, never a disjointness or alias certificate.
fn region(p: &Place) -> String {
    let mut name = format!("local {}", p.root);
    for projection in &p.projections {
        match projection {
            Projection::Field { ordinal } => write!(name, ".{ordinal}").unwrap(),
            Projection::Index { .. } => name.push_str("[*]"),
        }
    }
    name
}

fn base(e: &Expr) -> String {
    match &e.kind {
        Value::ReadPlace(p)
        | Value::Address(p)
        | Value::SliceOf(p, _)
        | Value::Move { place: p, .. } => region(p),
        Value::SlicePart(a, ..) | Value::SliceWithin(a, ..) => base(a),
        _ => "unknown region".to_owned(),
    }
}

#[derive(Default)]
struct Local {
    direct: BTreeMap<String, String>,
    calls: BTreeSet<usize>,
    deferred: BTreeSet<usize>,
}
impl Local {
    fn add(&mut self, key: impl Into<String>, op: impl Into<String>) {
        self.direct.entry(key.into()).or_insert_with(|| op.into());
    }
    fn host(&mut self, name: String) {
        self.add(format!("host {name}"), &name);
        self.add("may block", &name);
        self.add("unknown host memory and allocation", &name);
    }
}
impl Visit for Local {
    fn call(&mut self, c: &InstanceCall, task: bool) {
        for arg in &c.args {
            self.expr(arg);
        }
        if let Some(i) = c.instance {
            if task {
                self.deferred.insert(i as usize);
            } else {
                self.calls.insert(i as usize);
            }
        } else {
            self.add("unknown effects", "unresolved call");
        }
    }
    fn statement(&mut self, s: &Stmt) {
        if let Stmt::StorePlace(_, p, _, _) | Stmt::Replace(_, p, _) = s {
            self.add(format!("write place {}", region(p)), "assignment");
            if matches!(s, Stmt::StorePlace(_, _, Some(_), _)) {
                self.add(
                    "read place",
                    format!("compound assignment through {}", region(p)),
                );
            }
        }
    }
    fn operation(&mut self, e: &Expr) {
        use Value::*;
        match &e.kind {
            TryAlloc { .. } => self.add("allocate", "try_alloc"),
            Storage { op, .. } => match op {
                StorageOp::ReleaseAllocation => self.add("release", "release allocation"),
                StorageOp::GetUnchecked | StorageOp::ReadWordUnchecked => {
                    self.add("read heap", format!("{op:?}"))
                }
                StorageOp::RefUnchecked | StorageOp::MutUnchecked | StorageOp::SliceUnchecked => {}
                _ => {
                    self.add("write heap", format!("{op:?}"));
                    self.add("read heap", format!("{op:?}"));
                }
            },
            BoxOp(op, ..) => match op {
                B::AllocateOwned | B::AllocateWith => self.add("allocate", format!("{op:?}")),
                B::Release | B::IntoInner => self.add("release", format!("{op:?}")),
                B::TokenInit | B::CellSet => self.add("write heap", format!("{op:?}")),
                B::CellGet => self.add("read heap", format!("{op:?}")),
                B::TokenTake => {
                    self.add("write heap", "take");
                    self.add("read heap", "take");
                }
                _ => self.add("unknown pointer memory effects", format!("{op:?}")),
            },
            TaskSpawn { .. } => {
                self.add("create task", "spawn");
                self.add("allocate", "task storage");
                self.add("unknown runtime allocation", "task creation");
            }
            TaskStep(..) => {
                self.add("run other code", "step");
                self.add("unknown effects", "dynamic task body");
            }
            TaskStatus(_) | InTask | TaskWord => self.add("read scheduler state", "task state"),
            TaskFinish(_) => self.add("release", "task storage"),
            Pause(_) => self.add("suspend", "pause"),
            Host(op, place, args) => {
                let ty = place
                    .as_ref()
                    .map(|p| p.ty)
                    .or_else(|| args.first().map(|v| v.ty));
                let resource = match ty {
                    Some(
                        Ty::Host(h)
                        | Ty::Borrow {
                            pointee: Pointee::Host(h),
                            ..
                        },
                    ) => h.name(),
                    _ => "implicit",
                };
                self.host(format!("{resource} {op:?}"));
            }
            Print(..) => self.host("console write".into()),
            Read(..) => self.host("console read".into()),
            SliceAt(a, ..) | SliceIndex(a, ..) | SliceReadLe64(a, ..) => {
                self.add(format!("read slice {}", base(a)), "load")
            }
            SliceCopy(target, source) => {
                self.add(format!("read slice {}", base(source)), "copy");
                self.add(format!("write slice {}", base(target)), "copy");
            }
            SlicePart(..) | SliceWithin(..) => {
                self.add("read slice", "possible text boundary check")
            }
            Exchange(..) => {
                self.add("read place", "exchange");
                self.add("write place", "exchange");
            }
            ReadPlace(p) | Move { place: p, .. } | Extract { place: p, .. } if p.pointer => {
                self.add(format!("read place {}", region(p)), "dereference")
            }
            _ => {}
        }
    }
}

// Tarjan numbers callees before their callers. Compute the closure once per
// recursive group. A breadth-first traversal then chooses shortest witnesses
// and stops as soon as every reachable effect has been explained.
fn report(
    plan: &Plan,
    held: &caps::Footprint,
    proved: &BTreeSet<u32>,
    sites: &super::scalar_vc::SiteMap,
    check: Option<(&str, Promise)>,
) -> Result<String, String> {
    let mut matched = false;
    let locals: Vec<_> = plan
        .instances
        .iter()
        .map(|i| {
            let mut l = Local::default();
            l.block(&i.function.body);
            let reasons = traps::local_reasons(i, proved, sites);
            for r in reasons.split(", ").filter(|s| !s.is_empty()) {
                l.add(format!("trap {r}"), r);
            }
            l
        })
        .collect();
    let edges: Vec<Vec<_>> = locals
        .iter()
        .map(|l| l.calls.iter().copied().collect())
        .collect();
    let groups = super::call_graph::components(&edges);
    let mut members = vec![vec![]; locals.len()];
    for (i, &g) in groups.iter().enumerate() {
        members[g].push(i);
    }
    let mut all = Vec::<BTreeSet<&str>>::new();
    for (g, ids) in members.iter().enumerate() {
        let mut effects = BTreeSet::new();
        for &i in ids {
            effects.extend(locals[i].direct.keys().map(String::as_str));
            for &j in &edges[i] {
                if groups[j] != g {
                    effects.extend(all[groups[j]].iter().copied());
                }
            }
        }
        all.push(effects);
    }
    let names: Vec<_> = plan
        .instances
        .iter()
        .map(|i| plan.instance_name(i))
        .collect();
    let mut out = String::new();
    for (i, instance) in plan.instances.iter().enumerate() {
        if let Some((target, _)) = check {
            if target != names[i] {
                continue;
            }
            matched = true;
        }
        let mut authority = held
            .by_index
            .get(&instance.definition.0)
            .cloned()
            .unwrap_or_default();
        for ty in &instance.function.params {
            authority.extend(caps::described(&plan.types, *ty));
        }
        writeln!(
            out,
            "{} holds [{}]",
            names[i],
            authority.into_iter().collect::<Vec<_>>().join(", ")
        )
        .unwrap();
        for &target in &locals[i].deferred {
            writeln!(out, "  deferred entry {}", names[target]).unwrap();
        }
        let mut remaining = all[groups[i]].clone();
        if remaining.is_empty() {
            out.push_str("  no modeled effects\n");
            continue;
        }
        let mut queue = VecDeque::from([i]);
        let mut prev = BTreeMap::from([(i, i)]);
        while let Some(j) = queue.pop_front() {
            for (effect, op) in &locals[j].direct {
                if !remaining.remove(effect.as_str()) {
                    continue;
                }
                let mut path = vec![names[j].as_str()];
                let mut k = j;
                while k != i {
                    k = prev[&k];
                    path.push(&names[k]);
                }
                path.reverse();
                if let Some((target, promise)) = check
                    && promise.excludes(effect)
                {
                    return Err(format!(
                        "{target} cannot establish {promise:?}, {effect} via {} ({op})",
                        path.join(" -> ")
                    ));
                }
                writeln!(out, "  {effect} via {} ({op})", path.join(" -> ")).unwrap();
            }
            if remaining.is_empty() {
                break;
            }
            for &k in &edges[j] {
                if let std::collections::btree_map::Entry::Vacant(v) = prev.entry(k) {
                    v.insert(j);
                    queue.push_back(k);
                }
            }
        }
        debug_assert!(remaining.is_empty());
    }
    if let Some((target, _)) = check
        && !matched
    {
        return Err(format!("no reachable instance named {target}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    fn inspect(source: &str) -> String {
        checked(source, None).unwrap()
    }
    fn checked(source: &str, check: Option<(&str, super::Promise)>) -> Result<String, String> {
        let syntax = crate::compiler::parse(source).unwrap();
        let logical = crate::compiler::check::program(&syntax).unwrap();
        let held = super::caps::footprint(&logical, super::caps::main_grant(&syntax));
        let plan = crate::compiler::instances::prepare(logical).unwrap();
        super::report(
            &plan,
            &held,
            &Default::default(),
            &Default::default(),
            check,
        )
    }

    #[test]
    fn held_authority_is_independent_of_execution() {
        let report = inspect(
            "fn ignore(own: &Allocator) -> U64:\n    return 42\n\nfn main(console: Console<Write>, allocator: Allocator):\n    console.print_int(ignore(&allocator))\n",
        );
        assert!(
            report.contains("ignore holds [Allocator]\n  no modeled effects"),
            "{report}"
        );
        assert!(!report.contains("  allocate via"), "{report}");
        assert!(report.contains("may block via main"), "{report}");
    }

    #[test]
    fn recursive_witness_takes_shortest_path() {
        let report = inspect(
            "fn leaf(x: U64) -> U64:\n    return x * x\n\nfn again(x: U64) -> U64:\n    if x == 0:\n        return leaf(x)\n    return again(0)\n\nfn main(console: Console<Write>):\n    console.print_int(again(1))\n    console.print_int(leaf(2))\n",
        );
        assert!(
            report.contains("trap overflow via main -> leaf"),
            "{report}"
        );
        assert!(
            report.contains("trap overflow via again -> leaf"),
            "{report}"
        );
        assert!(!report.contains("main -> again -> leaf"), "{report}");
    }

    #[test]
    fn promises_follow_calls_and_refuse_unknown_targets() {
        use super::Promise::*;
        let source = "fn log(out: &Console<Write>):\n    out.print_int(1)\n\nfn main(console: Console<Write>):\n    log(&console)\n";
        for promise in [NoAlloc, NoBlock] {
            let reason = checked(source, Some(("main", promise))).unwrap_err();
            assert!(reason.contains("main -> log"), "{reason}");
        }
        assert!(checked(source, Some(("main", NoSuspend))).is_ok());
        assert!(checked(source, Some(("missing", NoReentry))).is_err());
        for promise in [NoAlloc, NoBlock, NoSuspend, NoReentry] {
            assert!(promise.excludes("unknown effects"));
        }
        assert!(!NoAlloc.excludes("release"));
    }
}
