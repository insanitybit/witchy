//! Every proof obligation of a program: record and memory models, then scalar code.
use super::{logical_body::*,proof::Goal};
use crate::diagnostic::Diagnostic;
type Result<T> = std::result::Result<T,Diagnostic>;
pub(super) fn prepare(program:&Program)->Result<Vec<Goal>>{Ok(prepare_with_sites(program)?.goals)}
pub(super) fn prepare_with_sites(program:&Program)->Result<super::proof_body::Prepared>{
    // The record bodies are most of the work and spread over threads of their own; the other
    // models run beside them on one more. Each reads the program only. Results are taken in
    // the order they always were, so the goals, and the first refusal, are as before.
    let(memory,scalar,record)=std::thread::scope(|scope|{
        let others=super::parallel::spawn(scope,||{
            let memory = super::memory_model::prepare_proved(program);
            let no_sites = Default::default();
            let scalar = super::scalar_vc::prepare(program, memory.as_ref().map_or(&no_sites, |(_, _, sites)| sites));
            (memory, scalar)
        });
        // On a thread of its own too, so every model runs with the same stack (`parallel::STACK`).
        let bodies=super::parallel::spawn(scope,||super::record_model::bodies(program)).join().unwrap_or_else(|panic|std::panic::resume_unwind(panic));
        let(memory,scalar)=others.join().unwrap_or_else(|panic|std::panic::resume_unwind(panic));
        (memory,scalar,bodies)
    });
    let(memory,shown)=match memory{Ok((goals,shown,_))=>(Ok(goals),shown),Err(refusal)=>(Err(refusal),Default::default())};
    let mut prepared=super::record_model::finish(program,record,&memory)?;let mut goals=std::mem::take(&mut prepared.goals);goals.extend(memory?);
    let(scalar,proved,proved_sites)=scalar?;prepared.proved_sites=proved_sites;goals.extend(scalar);prepared.goals=goals;prepared.proved_arithmetic.extend(proved);prepared.proved_arithmetic.extend(shown);Ok(prepared)
}

#[cfg(test)]
mod tests{
    use super::*;
    const BUMP:&str="fn bump(x: U64) -> U64:\n    requires x < 18446744073709551615\n    ensures result == x + 1\n    proof:\n        auto\n    return x + 1\n";
    fn prepared(source:&str)->Result<Vec<Goal>>{
        let syntax=crate::compiler::parse(source)?;let logical=super::super::check::program(&syntax)?;
        let goals=prepare(&logical)?;super::super::instances::prepare(logical)?;Ok(goals)
    }
    #[test]
    fn only_the_guarded_slice_site_is_covered() {
        let source = "fn mixed(bytes: &[U64], first: U64, other: U64) -> U64:
    ensures true
    proof:
        auto
    if first >= bytes.len():
        return 256
    if bytes[first] == 0:
        return 0
    return bytes[other]
fn main():
    return
";
        let syntax = crate::compiler::parse(source).unwrap();
        let logical = super::super::check::program(&syntax).unwrap();
        let mixed = logical.functions.iter().find(|f| f.name == "mixed").unwrap();
        let evidence = prepare_with_sites(&logical).unwrap();
        let id = mixed.definition.0;
        assert_eq!(evidence.proved_sites.get(&id), Some(&[crate::compiler::scalar_vc::CheckSite::Slice(0)].into_iter().collect()));
        assert!(!evidence.proved_arithmetic.contains(&(id | super::super::scalar_vc::SLICE_PROVED)));
    }
    #[test]
    fn verified_indices_in_plain_callers_are_per_site_and_per_path() {
        use crate::compiler::scalar_vc::{CheckSite, INDEX_PROVED, SLICE_PROVED};
        let source = "fn small(number: U64) -> U64:
    ensures result < 8
    proof:
        auto
    if number >= 8:
        return 0
    return number
fn mixed(a: &[U64], b: &[U64], input: U64) -> U64:
    let mut at = small(input)
    if a.len() < 8:
        return 0
    if a[at] == 10:
        return b[at]
    at = input
    return a[at]
fn shorter(a: &[U64], input: U64) -> U64:
    if a.len() < 7:
        return 0
    return a[small(input)]
fn wrong_side(a: &[U64], input: U64) -> U64:
    if a.len() < 8:
        return a[small(input)]
    return 0
fn many(a: &[U64], input: U64) -> U64:
    if input == 0 || a.len() < 8:
        return 0
    return a[small(input)]
fn either(a: &[U64], input: U64) -> U64:
    if input == 0 || a.len() >= 8:
        return a[small(input)]
    return 0
fn missed(a: &[U64], input: U64) -> U64:
    if input == 0 && a.len() < 8:
        return 0
    return a[small(input)]
fn array(input: U64) -> U64:
    let a: [U64; 8] = [1; 8]
    return a[small(input)]
fn write(a: &mut [U64], input: U64):
    if 8 <= a.len():
        a[small(input)] = input
        a[input] = 9
fn main():
    return
";
        let tree = crate::compiler::parse(source).unwrap();
        let logical = super::super::check::program(&tree).unwrap();
        let evidence = prepare_with_sites(&logical).unwrap();
        for (name, expected) in [
            ("mixed", Some(CheckSite::Slice(0))),
            ("shorter", None), ("wrong_side", None),
            ("many", Some(CheckSite::Slice(0))),
            ("either", None), ("missed", None),
            ("array", Some(CheckSite::Array(0))),
            ("write", Some(CheckSite::Slice(0))),
        ] {
            let id = logical.functions.iter().find(|f| f.name == name).unwrap().definition.0;
            let sites = evidence.proved_sites.get(&id).cloned().unwrap_or_default();
            assert_eq!(sites, expected.into_iter().collect(), "{name}");
            for mask in [0, INDEX_PROVED, SLICE_PROVED] {
                assert!(!evidence.proved_arithmetic.contains(&(id | mask)), "{name}");
            }
            if expected.is_some() {
                assert!(evidence.goals.iter().any(|g| g.source_name == name && g.statement.contains(" < ")), "{name}");
            }
        }
    }

    #[test]
    fn an_optional_index_proof_budget_leaves_later_checks_in_place() {
        use crate::compiler::scalar_vc::{CheckSite, SLICE_PROVED};
        let reads: String = (0..40).map(|n| format!("    let item{n} = data[i]\n")).collect();
        let source = format!("fn first() -> U64:
    ensures result < 1
    proof:
        auto
    return 0
fn many(data: &[U64]) -> U64:
    if data.len() < 1:
        return 0
    let i = first()
{reads}    return item39
fn main():
    return
");
        let syntax = crate::compiler::parse(&source).unwrap();
        let logical = super::super::check::program(&syntax).unwrap();
        let id = logical.functions.iter().find(|f| f.name == "many").unwrap().definition.0;
        let evidence = prepare_with_sites(&logical).unwrap();
        let sites = &evidence.proved_sites[&id];
        assert_eq!(sites.len(), 32);
        assert!(sites.contains(&CheckSite::Slice(0)));
        assert!(!evidence.proved_arithmetic.contains(&(id | SLICE_PROVED)));
        assert!(!sites.contains(&CheckSite::Slice(39)));
    }

    #[test]
    fn sealed_projections_and_result_arms_carry_only_their_own_bounds() {
        use crate::compiler::scalar_vc::CheckSite;
        let source = "sealed type Slot:
    index: U64
    unchecked: U64
    invariant index <= 6
fn make(x: U64) -> Slot:
    ensures true
    proof:
        auto
    return Slot(3, x)
fn read(a: &Slot) -> U64:
    return (*a).index
fn other(a: &Slot) -> U64:
    return (*a).unchecked
fn change(a: Slot) -> U64:
    return a.index + 1
fn lookup(t: &[U64], a: Slot) -> U64:
    if t.len() <= 6:
        return 0
    if t[read(&a)] == 1:
        return t[other(&a)]
    return t[change(a)]
fn pick(x: U64) -> Result<U64, U64>:
    ensures match result:
        Ok(i):
            i < 7
    proof:
        auto
    if x >= 7:
        return Err(x)
    return Ok(x)
fn use_pick(t: &[U64], x: U64) -> U64:
    if t.len() < 7:
        return 0
    match pick(x):
        Ok(i):
            return t[i]
        Err(e):
            return t[e]
fn main():
    return
";
        let syntax = crate::compiler::parse(source).unwrap();
        let program = super::super::check::program(&syntax).unwrap();
        let function = |name| program.functions.iter().find(|f| f.name == name).unwrap();
        assert!(function("read").contract.is_some());
        assert!(function("other").contract.is_none());
        assert!(function("change").contract.is_none());
        let evidence = prepare_with_sites(&program).unwrap();
        for name in ["lookup", "use_pick"] {
            let expected = [CheckSite::Slice(0)].into_iter().collect();
            assert_eq!(evidence.proved_sites.get(&function(name).definition.0), Some(&expected), "{name}");
        }
        assert!(evidence.goals.iter().any(|g| g.source_name == "read" && g.statement.contains("6")));
    }

    #[test]
    fn a_projected_dynamic_limit_follows_the_same_value_only() {
        use crate::compiler::scalar_vc::CheckSite;
        let source = "sealed type Cursor:
    at: U64
    stop: U64
    invariant at < stop
fn make(n: U64) -> Option<Cursor>:
    ensures true
    proof:
        auto
    if n == 0:
        return None
    return Some(Cursor(0, n))
fn position(c: &Cursor) -> U64:
    return (*c).at
fn end(c: &Cursor) -> U64:
    return (*c).stop
fn lookup(t: &[U64], original: Cursor, other: Cursor) -> U64:
    let mut c = original
    if t.len() < end(&c):
        return 0
    if t[position(&c)] == 3:
        return t[position(&other)]
    c = other
    return t[position(&c)]
fn main():
    return
";
        let syntax = crate::compiler::parse(source).unwrap();
        let program = super::super::check::program(&syntax).unwrap();
        let evidence = prepare_with_sites(&program).unwrap();
        let f = program.functions.iter().find(|f| f.name == "lookup").unwrap();
        assert_eq!(evidence.proved_sites.get(&f.definition.0), Some(&[CheckSite::Slice(0)].into_iter().collect()));
    }

    #[test]
    fn a_returned_variant_only_covers_the_immediate_constructor() {
        let source = "sealed type Digit:
    n: U64
    invariant n < 10
fn relay(d: Digit) -> Digit:
    return d
fn bad() -> Option<Digit>:
    ensures true
    proof:
        auto
    return Some(relay(Digit(42)))
fn main():
    return
";
        let syntax = crate::compiler::parse(source).unwrap();
        let err = super::super::check::program(&syntax).err().expect("a nested constructor");
        assert!(err.message.contains("invariant"), "{err:?}");
    }

    #[test]
    fn unused_projections_do_not_introduce_a_proof_dependency() {
        let source = "sealed type Slot:
    index: U64
    invariant index < 8
fn read(a: Slot) -> U64:
    return a.index
fn main():
    return
";
        assert!(prepared(source).unwrap().is_empty());
    }

    #[test]
    fn guarded_borrows_are_distinct_from_unchecked_writes_and_reads() {
        use crate::compiler::scalar_vc::{CheckSite, SLICE_PROVED};
        let source = "fn mixed(a: &mut [U64], i: U64, j: U64) -> U64:
    ensures true
    proof:
        auto
    if i >= a.len():
        return 0
    a[i] = 7
    a[j] = 8
    return a[i]
fn main():
    return
";
        let tree = crate::compiler::parse(source).unwrap();
        let logical = super::super::check::program(&tree).unwrap();
        let evidence = prepare_with_sites(&logical).unwrap();
        let id = logical.functions.iter().find(|f| f.name == "mixed").unwrap().definition.0;
        // Each assignment has an additional ordinal for the store.
        // The writes are 0 and 2. The final read is 4.
        let expected = [CheckSite::Slice(0), CheckSite::Slice(4)].into_iter().collect();
        assert_eq!(evidence.proved_sites.get(&id), Some(&expected));
        assert!(!evidence.proved_arithmetic.contains(&(id | SLICE_PROVED)));
    }

    #[test]
    fn uncontracted_unused_bodies_still_require_memory_proofs() {
        let source = "fn read(buffer: &Allocation<U64>) -> U64:\n    return memory.get_unchecked(buffer, 0)\nfn main():\n    return\n";
        let error = prepared(source).err().unwrap();
        assert_eq!(error.code, "W0401");
        assert!(error.message.contains("unchecked memory operation requires an explicit supported contract"));
    }
    #[test]
    fn concurrent_diagnostics_keep_admission_goals_intact() {
        let source = format!("{}fn main():\n    bump(9)\n", BUMP.replace("    ensures", "    requires x != 2\n    ensures"));
        let syntax = crate::compiler::parse(&source).unwrap();
        let logical = super::super::check::program(&syntax).unwrap();
        let (admission, diagnostic) = std::thread::scope(|scope| {
            let diagnostic = scope.spawn(|| super::super::scalar_vc::diagnostic_parts(&logical));
            (prepare(&logical).unwrap(), diagnostic.join().unwrap().unwrap())
        });
        let count = |goals: &[Goal], kind| goals.iter().filter(|goal| {
            goal.source.as_ref().is_some_and(|identity| identity.kind == kind)
        }).count();
        assert_eq!(count(&admission, "function_body"), 1);
        assert_eq!(count(&admission, "call_precondition"), 1);
        assert_eq!(count(&admission, "function_body_part"), 0);
        assert_eq!(count(&admission, "call_precondition_part"), 0);
        assert!(count(&diagnostic, "function_body_part") > 0);
        assert_eq!(count(&diagnostic, "call_precondition_part"), 2);
    }
    #[test]
    fn body_return_and_each_actual_callsite_are_bound_without_running_lean(){
        let goals=prepared(&format!("{BUMP}fn main():\n    bump(9)\n    bump(18446744073709551615)\n")).unwrap();
        assert_eq!(goals.len(),3);assert_eq!(goals[0].source.as_ref().unwrap().kind,"function_body");
        assert!(goals[0].statement.contains("p0"));assert!(goals[0].statement.contains(" + (1 : Nat)"));
        assert!(goals[0].statement.contains("≤"));
        for(i,g)in goals[1..].iter().enumerate(){let id=g.source.as_ref().unwrap();assert_eq!(id.kind,"call_precondition");assert_eq!(id.function,"main");assert_eq!(id.callee.as_deref(),Some("bump"));assert_eq!(id.site,Some(i as u32));}
        assert_ne!(goals[1].statement,goals[2].statement);
        let changed=prepared(&format!("{}fn main():\n    return\n",BUMP.replace("    return x + 1","    return x + 2"))).unwrap();
        assert_ne!(goals[0].statement,changed[0].statement);assert!(changed[0].statement.contains("(2 : Nat)"));
    }
    #[test]
    fn clause_roles_cannot_capture_future_result_or_runtime_let(){
        for source in [
            "fn bad(x: U64) -> U64:\n    requires result == x\n    ensures true\n    proof:\n        auto\n    return x\nfn main():\n    return\n",
            "fn bad(result: U64) -> U64:\n    ensures result == 0\n    proof:\n        auto\n    return result\nfn main():\n    return\n",
            "fn bad(x: U64) -> U64:\n    ensures hidden == x\n    proof:\n        auto\n    let hidden = x\n    return hidden\nfn main():\n    return\n",
        ]{let e=prepared(source).err().unwrap();assert_eq!(e.code,"W0401");assert!(e.message.contains("contracts"));}
        let source="fn actual(x: U64) -> U64:\n    requires x <= 18446744073709551613\n    ensures result == x + 1\n    proof:\n        auto\n    let result = x + 2\n    return x + 1\nfn main():\n    return\n";
        let actual=prepared(source).unwrap();let changed=prepared(&source.replace("    return x + 1","    return result")).unwrap();
        assert_ne!(actual[0].statement,changed[0].statement);
        assert!(actual[0].statement.contains("(2 : Nat)")); // unused local addition still needs its own range check
    }
    #[test]
    fn modular_posts_are_available_after_each_distinct_call_only(){
        let source=format!("{BUMP}fn twice(x: U64) -> U64:\n    requires x <= 18446744073709551613\n    ensures result == x + 2\n    proof:\n        auto\n    let first = bump(x)\n    return bump(first)\nfn main():\n    return\n");
        let goals=prepared(&source).unwrap();let calls=goals.iter().filter(|g|g.source.as_ref().is_some_and(|m|m.function=="twice"&&m.kind=="call_precondition")).collect::<Vec<_>>();
        assert_eq!(calls.len(),2);assert!(!calls[0].statement.contains("v"));assert!(calls[1].statement.contains("v"));
        assert!(calls[1].statement.contains(" + (1 : Nat)"));
        let body=goals.iter().find(|g|g.source.as_ref().is_some_and(|m|m.function=="twice"&&m.kind=="function_body")).unwrap();
        assert!(body.statement.contains("(2 : Nat)"));
    }
    #[test]
    fn constant_calls_do_not_accumulate_irrelevant_modular_post_contexts(){
        let calls=(0..100).map(|_|"    bump(9)\n").collect::<String>();let goals=prepared(&format!("{BUMP}fn main():\n{calls}")).unwrap();
        assert_eq!(goals.len(),101);for(i,g)in goals[1..].iter().enumerate(){assert_eq!(g.statement,goals[1].statement);assert_eq!(g.source.as_ref().unwrap().site,Some(i as u32));}
        assert!(goals.iter().map(|g|g.statement.len()).sum::<usize>()<65536);
    }
    #[test]
    fn missing_directives_generics_and_cycles_fail_closed(){
        // A contract without a `proof:` block is discharged automatically (f9c4e93d): the
        // goals are those of the same function with `ensures true` and `auto` written out,
        // and a false claim is still a goal for the kernel, never dropped.
        let statements=|source:&str|prepared(source).unwrap().into_iter().map(|g|g.statement).collect::<Vec<_>>();
        for (implicit,explicit) in [
            ("    requires x == x\n","    requires x == x\n    ensures true\n    proof:\n        auto\n"),
            ("    ensures result == x\n","    ensures result == x\n    proof:\n        auto\n"),
            ("    ensures result == x + 1\n","    ensures result == x + 1\n    proof:\n        auto\n"),
        ]{
            let source=|clauses:&str|format!("fn bad(x: U64) -> U64:\n{clauses}    return x\nfn main():\n    return\n");
            let goals=statements(&source(implicit));assert_eq!(goals.len(),1,"{implicit}");assert_eq!(goals,statements(&source(explicit)),"{implicit}");
        }
        assert!(statements("fn bad(x: U64) -> U64:\n    ensures result == x + 1\n    return x\nfn main():\n    return\n")[0].ends_with("(p0 = (p0 + (1 : Nat)))"));
        for (source,message) in [
            ("fn bad(x: U64) -> U64:\n    ensures result == x\n    proof:\n        have true\n        auto\n    return x\nfn main():\n    return\n","an explicit function proof takes one auto step and may appear only once"),
            ("fn recurse(x: U64) -> U64:\n    ensures result == x\n    return recurse(x)\nfn main():\n    return\n","function contracts require an acyclic selected contract graph"),
            ("fn left(x: U64) -> U64:\n    ensures result == x\n    proof:\n        auto\n    return right(x)\nfn right(x: U64) -> U64:\n    ensures result == x\n    proof:\n        auto\n    return left(x)\nfn main():\n    return\n","function contracts require an acyclic selected contract graph"),
            ("fn left(x: U64) -> U64:\n    ensures result == x\n    return right(x)\nfn right(x: U64) -> U64:\n    ensures result == x\n    return left(x)\nfn main():\n    return\n","function contracts require an acyclic selected contract graph"),
        ]{let e=prepared(source).err().unwrap();assert_eq!(e.code,"W0401");assert!(e.message.starts_with(message),"{}",e.message);}
        assert!(prepared("fn id<T>(x: T) -> T:\n    return x\nfn main():\n    let n: U8 = id(1)\n").unwrap().is_empty());
    }
    #[test]
    fn calls_in_branches_and_loops_carry_the_facts_on_the_way_there(){
        let source=format!("{BUMP}fn main():\n    let mut value = 0\n    while value < 9:\n        if value > 3:\n            bump(value)\n        value += 1\n");
        let goals=prepared(&source).unwrap();
        let call=goals.iter().find(|g|g.source.as_ref().is_some_and(|m|m.function=="main"&&m.kind=="call_precondition")).unwrap();
        // The loop assigned `value`, so the call sees a fresh name under the loop and branch conditions.
        assert!(call.statement.contains("< (9 : Nat)")&&call.statement.contains("> (3 : Nat)"),"{}",call.statement);
        assert!(!call.statement.contains("(0 : Nat)"),"{}",call.statement);
    }
    #[test]
    fn loops_show_invariants_on_entry_and_after_each_pass_and_forget_assigned_locals(){
        let source="fn count(limit: U64) -> U64:\n    ensures result == limit\n    proof:\n        auto\n    let mut counter = 0\n    while counter < limit:\n        invariant counter <= limit\n        counter += 1\n    return counter\nfn main():\n    return\n";
        let goals=prepared(source).unwrap();assert_eq!(goals.len(),1);
        let body=&goals[0];
        // The entry invariant has a direct proof. Overflow of the increment,
        // preservation and the postcondition each still have a goal.
        let proof=body.prover.as_deref().unwrap();
        assert!(body.statement.starts_with("(∀ (p0 : Nat) , ((0 : Nat) ≤ p0)) ∧ "), "{}", body.statement);
        assert_eq!(body.statement.matches(" ∧ ").count(), 3, "{}", body.statement);
        assert!(proof.contains("⟨(by intros; exact Nat.zero_le _), ?_, ?_, ?_⟩"), "{proof}");
        let without=prepared(&source.replace("        invariant counter <= limit\n","")).unwrap();
        assert_eq!(without[0].prover.as_deref().map(|p|p.matches("?_").count()),Some(2));
    }
    #[test]
    fn a_local_lent_with_mut_is_unknown_after_the_call(){
        let source=format!("{BUMP}fn change(x: &mut U64):\n    *x = 18446744073709551615\nfn main():\n    let mut value = 1\n    change(&mut value)\n    bump(value)\n");
        let goals=prepared(&source).unwrap();
        let call=goals.iter().find(|g|g.source.as_ref().is_some_and(|m|m.function=="main")).unwrap();
        assert!(!call.statement.contains("(1 : Nat) <"),"{}",call.statement);
    }
}
