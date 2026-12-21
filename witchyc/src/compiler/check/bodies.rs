pub(super) mod library;
pub(super) mod reached;
use super::invariants::{element_clauses, guarded_names, invariant_clauses, invariant_escape};
use super::diagnostics::missing_main;
use super::*;
use std::rc::Rc;
use crate::compiler::logical_body::EntryGrant;

/// Resolved inputs to checking imported bodies. AST metadata and the
/// declarations of the cached prefix are checked separately.
#[derive(Clone, PartialEq)]
struct CheckpointEnvironment {
    target: crate::parser::Target,
    main: FunctionId,
    secret_slots: Vec<(String, crate::compiler::host::SlotKind)>,
    layouts: Types,
    // A live edit keeps exactly the header table that the body pass
    // read. Inferred results and normalized library positions detach
    // before writing so they cannot change an earlier checkpoint.
    signatures: Rc<BTreeMap<String, Signature>>,
    reach: Reach,
    impls: Impls,
}

#[derive(Clone)]
struct BodyCheckpoint {
    literal_prefix: usize,
    environment: Option<CheckpointEnvironment>,
    entry: Boundary,
    imports: Option<Box<Boundary>>,
    tail: Option<Box<Tail>>,
    runs: Vec<Run>,
    input: a::Program,
    functions: Vec<Function>,
    effects: Vec<crate::compiler::effects::Facts>,
}

/// Body checking reads the resolved declarations, then threads type IDs
/// and assertion labels through the bodies in declaration order. Keep
/// at most three boundaries, before local functions and on either side
/// of an edited interval. Check every input before reusing a suffix.
#[derive(Clone)]
#[derive(witchy_library_image::Image)]
struct Boundary {
    index: usize,
    functions: usize,
    layouts: Types,
    sites: BTreeMap<(usize, usize), (u32, String, String)>,
}

#[derive(Clone)]
struct Tail {
    entry: Boundary,
    layouts: Types,
    functions: Vec<Function>,
    effects: Vec<crate::compiler::effects::Facts>,
    sites: BTreeMap<(usize, usize), (u32, String, String)>,
}

/// A run between edited helpers must leave every shared input as it
/// found it. No per-function clones of the type table are kept.
#[derive(Clone)]
struct Run {
    slots: std::ops::Range<usize>,
    before: usize,
    functions: Vec<Function>,
    effects: Vec<crate::compiler::effects::Facts>,
}

impl BodyCheckpoint {
    // All declarations, even ones after this prefix, contribute to the
    // resolved environment. Preserve source positions for diagnostics.
    fn prefix(&self, program: &a::Program, environment: &CheckpointEnvironment, index: usize) -> Option<&Boundary> {
        if Some(environment) != self.environment.as_ref() || !program.same_checkpoint_metadata(&self.input) {
            return None;
        }
        [&self.entry].into_iter().chain(self.imports.as_deref()).find(|entry| {
            entry.index <= index && program.declarations.get(..entry.index)
                == self.input.declarations.get(..entry.index)
        })
    }

    fn can_repeat(&self, layouts: &Types, sites: &BTreeMap<(usize, usize), (u32, String, String)>) -> bool {
        *sites == self.entry.sites && *layouts == self.entry.layouts
    }
}

// Observe only clean runs between consecutive edits. Bound comparisons
// against the complete type table independently of program size.
fn clean_runs(previous: &a::Program, now: &a::Program, slots: std::ops::Range<usize>)
    -> Vec<std::ops::Range<usize>>
{
    let mut runs = Vec::new();
    // Both endpoints are edit sites, even when only one changed since
    // the last snapshot. Always check them and observe the gap between.
    let mut start = slots.start + 1;
    let last = slots.end - 1;
    for index in start..slots.end {
        if index == last || previous.declarations[index] != now.declarations[index] {
            if start < index {
                runs.push(start..index);
                if runs.len() == 16 { break; }
            }
            start = index + 1;
        }
    }
    runs
}

#[derive(Default)]
pub(in crate::compiler) struct BodyCache {
    saved: Option<Box<BodyCheckpoint>>,
    reused: usize,
    library_reads: Option<std::cell::RefCell<library::Reads>>,
}

impl BodyCache {
    pub(in crate::compiler) fn reused(&self) -> usize { self.reused }

    // Initially cover edits to main. If a different declaration changes,
    // learn that interval on the full pass. Keep one interval regardless
    // of the number of edits. Exact positions matter for diagnostics.
    fn edit(&self, program: &a::Program, main: usize) -> Option<std::ops::Range<usize>> {
        let saved = self.saved.as_ref()?;
        let before = &saved.input.declarations;
        let now = &program.declarations;
        if before.len() != now.len() { return None; }
        let mut changes = now.iter().zip(before).enumerate().filter(|(_, (a,b))| a != b);
        let Some((first, _)) = changes.next() else {
            return Some(saved.entry.index..saved.tail.as_ref().map_or(now.len(), |tail| tail.entry.index));
        };
        let last = changes.next_back().map_or(first, |(i,_)| i);
        if first == main || !matches!(now[first], a::Declaration::Function(_)) { return None; }
        // An edit to A followed by an edit to B would repeatedly discard
        // the intervening checked helpers. Learn the two sites together.
        // Restrict this prediction to local pairs before main. A third
        // site starts over. The usual environment, declaration, layout and
        // assertion checks still decide whether any part can be restored.
        if first == last && first < main && let Some(tail) = &saved.tail {
            let left = saved.entry.index;
            let right = tail.entry.index - 1;
            if right < main && (left == right || first == left || first == right)
                && matches!(&now[left], a::Declaration::Function(f)
                    if matches!(&now[first], a::Declaration::Function(g) if f.module == g.module))
            {
                return Some(first.min(left)..first.max(right) + 1);
            }
        }
        Some(first..last + 1)
    }
}

thread_local! {
    static BODY_CHECKPOINT: std::cell::RefCell<Option<BodyCheckpoint>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn checked_program(
    program: &a::Program,
    at: &mut Option<std::ops::Range<usize>>,
    target: crate::parser::Target,
    mut cache: Option<&mut BodyCache>,
    library: Option<&crate::compiler::standard::Library>,
    source: Option<&str>,
) -> Result<Program> {
    let mut expanded = prepare(program)?;
    let _remembered = super::lifetimes::Remembered::begin();
    loop {
        let mut required = BTreeSet::new();
        let started = crate::compiler::loan_time::on().then(std::time::Instant::now);
        let result = check_bodies(&expanded, at, &mut required, target, cache.as_deref_mut(), library, source);
        if let Some(started) = started { crate::compiler::loan_time::check(started.elapsed()); }
        if required.is_empty() { return result; }
        // A body can discover a proof requirement through its resolved operand types.
        // Rebuild signatures too, so every caller consumes the same checked contract.
        for declaration in &mut expanded.to_mut().declarations {
            if let a::Declaration::Function(f)=declaration && required.contains(&f.name) {
                f.ensures.push(a::Postcondition::truth(f.span.clone()));
            }
        }
    }
}

pub(in crate::compiler) fn implementations(program: &a::Program, layouts: &mut Types) -> Result<Impls> {
    // Every impl, its header read over its own type parameters (`impl<T> Walk<T> for Vec<T>`, a
    // closure made in a generic function): each is a parameter of `IMPL`, which the arguments
    // of the type a bound is asked of take the place of (`satisfies`).
    let mut impls = Impls::default();
    for d in &program.declarations {
        if let a::Declaration::Function(f) = d && f.name.contains(".#const#")
            && let Some(value) = AssociatedValue::read(f) {
            impls.constants.insert(f.name.clone(), value);
        }
    }
    for i in &program.implements {
        let blanket = i.target.starts_with('#');
        let placed = |mut refusal: Diagnostic| { if refusal.span == (0..0) { refusal.span = i.at..i.at + 4; } refusal };
        let mut projections = Vec::with_capacity(i.projections.len());
        for projection in &i.projections {
            projections.push(Associated {
                parameter: projection.parameter, trait_name: projection.trait_name.clone(), name: projection.name.clone(),
                arguments: projection.arguments.iter().map(|t| layouts.ty_in(t, IMPL, &i.parameters)).collect::<Result<_>>().map_err(placed)?,
                ty: layouts.ty_in(&projection.ty, IMPL, &i.parameters).map_err(placed)?,
            });
        }
        layouts.remember_bounds(IMPL, &i.parameters, &i.bounds, &projections);
        let predicates = super::declarations::requirements(layouts, IMPL, &i.parameters, &i.bounds, &i.predicates).map_err(placed)?;
        let arguments = i.arguments.iter().map(|t| layouts.ty_in(t, IMPL, &i.parameters)).collect::<Result<Vec<_>>>().map_err(placed)?;
        // `impl Hash for str`: a type with no size of its own is read behind a reference.
        let this = match layouts.ty_in(&i.self_type, IMPL, &i.parameters) {
            Ok(this) => this,
            Err(refusal) => match layouts.ty_in(&a::Type::borrow(false, i.self_type.clone()), IMPL, &i.parameters) {
                Ok(Ty::Borrow { pointee, .. }) => pointee.ty(),
                _ => return Err(placed(refusal)),
            },
        };
        let mut families = Vec::new();
        for (name, params, body, any) in &i.families {
            families.push(crate::compiler::impls::Family::check(layouts,i,name,params,body,any).map_err(placed)?);
        }
        let mut outputs = Vec::with_capacity(i.outputs.len());
        for (name, given, any, borrowed) in &i.outputs {
            let ty = layouts.ty_in(given, IMPL, &i.parameters).map_err(placed)?;
            if let Some((_, expected)) = crate::compiler::methods::scalar(name) {
                // An impl fixes the scalar, independently of which
                // element types use it. Check each layout at formation.
                let kind = match ty {
                    Ty::Param { owner: IMPL, index } =>
                        crate::parser::const_generics::scalar_bound(&i.bounds[index as usize]),
                    _ => layouts.constant(ty).map(|c| c.kind()),
                };
                if kind != Some(expected) {
                    return Err(placed(error("an associated constant must have its declared kind")));
                }
                outputs.push((name.clone(), ty));
                continue;
            }
            // An associated type admits what a type parameter of its kind does: `type Item` a
            // copied value, `type Item: Any` an owner too; either a reference or a value that
            // holds one; never a capability. Read here for every type the impl could give: one
            // that names an `Any` parameter of the impl may be an owner, and the rest of it is
            // read with a number for each parameter. What a
            // parameter is given is admitted again where each instance is made
            // (`associated_argument`).
            let shown = |name: &str| name.split('@').next().unwrap_or(name).to_string();
            let copied = || placed(error(format!("`{}` is not copied, and `{}` declares `type {name}`, a copied value: declare it `type {name}: Any` in the trait to give an owner", given.render(), shown(&i.trait_name))));
            let may_own = layouts.parameters_of(ty).into_iter().any(|t| matches!(t, Ty::Param { owner: IMPL, index } if i.any.get(index as usize).copied().unwrap_or(true)));
            if may_own && !any { return Err(copied()); }
            let mut numbers = vec![Ty::U64; i.parameters.len().max(1)];
            // A scalar slot is not a type placeholder. Keep it scoped
            // in a length until instantiation supplies the actual value.
            for (index, bounds) in i.bounds.iter().enumerate() {
                if crate::parser::const_generics::scalar_bound(bounds).is_some() {
                    numbers[index] = Ty::Param { owner: IMPL, index: index as u32 };
                }
            }
            let read = layouts.substitute(ty, IMPL, &numbers).map_err(placed)?;
            if let Err(refusal) = layouts.associated_argument(read, *any, *borrowed) {
                return Err(if refusal.message.contains("Copy storage") || refusal.message.contains("is not copied") { copied() }
                    else { placed(error(format!("`{}` as `{name}`: {}", given.render(), refusal.message))) });
            }
            outputs.push((name.clone(), ty));
        }
        let home = program.derived.iter().find(|d| d.recipe.contains(&i.at) && d.recipe_module == i.module && d.target == i.target).map_or(i.module, |d| d.module);
        layouts.made_at(&(i.at..i.at + 4))?;
        let mapped = if !blanket && !i.parameters.is_empty()
            && (i.bounds.iter().any(|b| crate::parser::const_generics::scalar_bound(b).is_some())
                || matches!(&i.self_type, a::Type::Named(_, args) if args.iter().any(|a|
                    matches!(a, a::Type::Named(n, _) if n.starts_with("Witchy#U64#") || n.starts_with("Witchy#Bool#"))))) {
            let count = i.parameters.iter().take_while(|p| !p.contains('.')).count();
            let slots = layouts.impl_arguments(this);
            if slots.len() == count && slots.iter().enumerate().all(|(index,t)|
                *t == Ty::Param { owner: IMPL, index: index as u32 }) { 0 } else { count }
        } else { 0 };
        impls.add(Impl {
            families, mapped,
            predicates,
            trait_name: i.trait_name.clone(), owner: if blanket { format!("#{}", i.trait_name) } else { i.target.clone() }, blanket, number: i.number,
            parameters: i.parameters.clone(), any: i.any.clone(), bounds: i.bounds.clone(), this, arguments, outputs, projections, home, at: i.at, header: i.header.clone(),
        });
    }
    layouts.forget_impl_bounds();
    Ok(impls)
}

fn headers(
    program: &a::Program,
    at: &mut Option<std::ops::Range<usize>>,
    target: crate::parser::Target,
) -> Result<CheckpointEnvironment> {
    let CheckedDeclarations { mut layouts, signatures, main, secret_slots } = declarations(program, at, target)?;
    if super::core_emit::recording() { super::core_emit::record_declarations(&layouts, &signatures, super::lifetimes::Shapes::of(program, &layouts.interior_names)?); }
    let main = match main { Some(main) => main, None => return Err(error(missing_main(program))) };
    let reach = Reach::of(program);
    // A type or trait named where only one can be: declared in the naming file, or offered by a
    // file it imports itself. Code a derive recipe wrote carries its recipe's spans: it names
    // what the recipe's file or a deriving file sees (`Checker::sees_from`).
    for (name, span) in &program.type_uses {
        let Some(&(home, at)) = reach.homes.get(name) else { continue };
        let here = program.starts.partition_point(|first| *first <= span.start).saturating_sub(1) as u32;
        if reach.language.contains(name) || name.contains('#') || reach.sees(here, home) { continue; }
        if program.derived.iter().any(|d| d.recipe_module == here && d.recipe.contains(&span.start) && reach.sees(d.module, home)) { continue; }
        let bare = name.split('@').next().unwrap_or(name);
        return Err(Diagnostic::new("W0401", span.clone(), format!(
            "`{bare}` is declared in a file this one does not import (⟪at {at}⟫): a file names its own types and those the files it imports itself offer with `pub`; import that file here{}", standard_import(&reach, home, crate::compiler::files::module_declaring_type(bare)))));
    }
    let impls = match layouts.data_impls() {
        Some(impls) => impls.clone(),
        None => implementations(program, &mut layouts)?,
    };
    // Only the standard library implements `StableDeref` (the parser refuses any other impl).
    let stable: BTreeSet<&str> = program.implements.iter().filter(|i| i.trait_name == "StableDeref").map(|i| i.target.as_str()).collect();
    for declaration in &program.declarations {
        let a::Declaration::Record { name, generics, fields, span, .. } = declaration else { continue };
        if fields.iter().all(|(_, t)| t.self_owners().is_empty()) { continue; }
        let shown = name.split('@').next().unwrap_or(name);
        let record = layouts.ty_in(&a::Type::Named(name.clone(), generics.iter().map(|g| a::Type::Named(g.clone(), Vec::new())).collect()), IMPL, generics).map_err(|mut e| { if e.span == (0..0) { e.span = span.clone(); } e })?;
        let types: Vec<Ty> = layouts.get(record).map(|r| r.fields.iter().map(|f| f.ty).collect()).unwrap_or_default();
        for (field, owner) in layouts.standing(record).to_vec() {
            let (owner_name, owner_ty) = (&fields[owner as usize].0, types[owner as usize]);
            let owner_type = &fields[owner as usize].1;
            let stable_deref = matches!(owner_ty, Ty::OwnedBox(_)) || matches!(owner_type, a::Type::Named(n, _) if stable.contains(n.as_str()));
            // A sibling kept in a `!Move` record stays where it is too. The record is made before
            // anything can borrow it, so the field starts empty (standing.rs, `standing_inline`).
            if !stable_deref && layouts.immovable_type(record) {
                let held = types[field as usize];
                // (A `&mut` is never copied; a value that holds one and owns nothing is dropped where
                // it stands, so the field may be emptied.)
                let properties = layouts.properties(held);
                if matches!(held, Ty::Borrow { .. }) || !properties.copy && !(layouts.lends_unique(held) && properties.implicit_discard) {
                    return Err(Diagnostic::new("W0401", span.clone(), format!("the field `{}` of `{shown}` borrows `{owner_name}`, kept in the record itself, whose place is known only once the record is made: it starts empty and is given the reference after, so it is an `Option<&'self.{owner_name} {}>` (`c.{} = Some(&c.{owner_name})`)", fields[field as usize].0, owner_type.render(), fields[field as usize].0)));
                }
                continue;
            }
            if !stable_deref {
                return Err(Diagnostic::new("W0401", span.clone(), format!("`'self.{owner_name}` in `{shown}` borrows the heap contents of `{owner_name}`, a `{}`, which is not `StableDeref`: a field may borrow only what a `String`, a `Vec` or a `Box` keeps in an allocation of its own, which stays where it is when the record moves", owner_type.render())));
            }
            // One field that may write it, and no other that reads it beside.
            if layouts.lends_unique(types[field as usize]) && let Some((other, _)) = layouts.standing(record).iter().find(|(d, o)| *o == owner && *d != field) {
                return Err(Diagnostic::new("W0401", span.clone(), format!("the field `{}` of `{shown}` may write the heap contents of `{owner_name}`, and `{}` borrows them too: a `&'self.{owner_name} mut` is the only borrow of them. Hold both in one field, made from two halves (`split_at_mut`)", fields[field as usize].0, fields[*other as usize].0)));
            }
        }
    }
    // No two impls of one trait fit one type and argument list: the second declared is refused.
    // Their headers are compared, never their bounds, so an impl for every type overlaps a
    // type's own with the same arguments whether or not the type meets its bounds.
    for trait_name in program.implements.iter().map(|i| i.trait_name.as_str()).collect::<BTreeSet<_>>() {
        let blankets = impls.blankets(trait_name);
        for of_type in impls.of_trait(trait_name) {
            let direct = !of_type.first().is_some_and(|i| i.blanket);
            for (index, later) in of_type.iter().enumerate() {
                let earlier = of_type[..index].iter().chain(blankets.iter().filter(|_| direct));
                for earlier in earlier {
                    if !overlap(&mut layouts, earlier, later)? { continue; }
                    let (first, second) = if earlier.at <= later.at { (earlier, later) } else { (later, earlier) };
                    return Err(Diagnostic::new("W0401", second.at..second.at + 4, crate::compiler::methods::overlaps(trait_name, first.at)));
                }
            }
        }
    }
    // With a projected interface, the hidden slots are outputs. Complete
    // them under the selected impl before comparing the case signature.
    for d in &program.declarations {
        let a::Declaration::Function(f) = d else { continue };
        if !f.name.as_bytes().contains(&b'$') { continue; }
        let Some((name, args)) = f.name.split_once("$case$") else { continue };
        let base = &signatures[name];
        if base.projections.is_empty() { continue; }
        let case = &signatures[&f.name];
        let mut given = crate::compiler::methods::case_keys(args)?.iter()
            .map(|t| layouts.ty_in(t, case.definition, &case.generics)).collect::<Result<Vec<_>>>()?;
        impls.complete(&mut layouts, &base.projections, base.definition, &mut given, None, 0)?;
        let mismatch = || Diagnostic::new("W0401", f.span.clone(), "a specialization must have the fallback signature after normalizing associated types");
        if given.len() != base.generics.len() || layouts.substitute(base.result, base.definition, &given)? != case.result
            || (layouts.carries(case.result) && base.reading != case.reading) { return Err(mismatch()); }
        for (&t, &u) in base.params.iter().zip(&case.params) {
            if layouts.substitute(t, base.definition, &given)? != u { return Err(mismatch()); }
        }
    }
    // A trait call on a value is sent to `Type.method` when that exists, so a type with a method of
    // a blanket trait's name must have it from implementing that trait directly; otherwise refuse.
    for blanket in impls.all().filter(|i| i.blanket) {
        let trait_name = &blanket.trait_name;
        // A blanket impl has exactly one receiver parameter. A chain of
        // blanket prerequisites on that same receiver with identical
        // input terms cannot make progress, even in an unused declaration.
        let mut pending = vec![blanket];
        let mut seen = BTreeSet::new();
        while let Some(current) = pending.pop() {
            if !seen.insert(current.at) { continue; }
            for premise in &current.predicates {
                if premise.receiver != current.this { continue; }
                for next in impls.blankets(&premise.name) {
                    if next.arguments != premise.arguments { continue; }
                    if std::ptr::eq(next, blanket) {
                        return Err(Diagnostic::new("W0401", blanket.at..blanket.at + 4,
                            format!("circular requirement for `{trait_name}` in blanket impls")));
                    }
                    pending.push(next);
                }
            }
        }
        let names = program.declarations.iter().filter_map(|d| match d { a::Declaration::Function(f) if f.required => f.name.strip_prefix(&format!("{trait_name}.")).map(str::to_string), _ => None }).collect::<Vec<_>>();
        for d in &program.declarations {
            let a::Declaration::Function(f) = d else { continue };
            if f.required { continue; }
            let Some((owner, method)) = crate::compiler::methods::shown_method(&f.name) else { continue };
            if owner.starts_with('#') || !names.iter().any(|n| n == method) { continue; }
            if impls.own(trait_name, owner).is_empty() {
                return Err(error("a type has a method named like one of a trait that has an impl for every type; rename it or implement the trait"));
            }
        }
    }
    let traits = program.declared_traits.iter().map(String::as_str).collect::<BTreeSet<_>>();
    for declaration in &program.declarations {
        let a::Declaration::Function(f) = declaration else { continue; };
        // Placed at the function, naming the bound (it had no place: a library's was found nowhere).
        if let Some(bound) = f.bounds.iter().flatten().find(|bound| !traits.contains(crate::compiler::methods::bound_name(bound)) && !matches!(bound.as_str(), "Brand" | "Fresh" | "'static" | "?Move" | super::LENT)) {
            let shown = crate::compiler::methods::bound_name(bound).split('@').next().unwrap_or(bound);
            return Err(Diagnostic::new("W0401", f.span.clone(), format!("a type parameter bound names a declared trait or `Any`: `{shown}` in `{}` is not a trait this program has", f.name.split('@').next().unwrap_or(&f.name))));
        }
        // A `Fresh` parameter is given only by an opening: no parameter may name it, so nothing
        // passed in can carry it (docs/design-brands.md).
        // One `Fresh` type parameter per function, the impl's counted: an opening offers one brand,
        // so two would name the same numbering (review: `issue<A: Fresh, B: Fresh>` let their rows mix).
        if f.bounds.iter().filter(|bounds| bounds.iter().any(|b| b == "Fresh")).count() > 1 {
            return Err(Diagnostic::new("W0401", f.span.clone(), "a function has one `Fresh` type parameter: an opening makes one new numbering, so a second would be the same one. Open twice for two"));
        }
        // A function whose result is `!Move` makes it in its caller's place: each `return` gives
        // a literal of the record (OWNERSHIP-DESIGN §8, case 3), or a call that gives one: that
        // callee made it under this same rule, and no one has learned an address for it yet.
        if let a::Type::Named(result, _) = &f.result && program.immovable.iter().any(|(name, ..)| name == result) {
            let shown = result.split('@').next().unwrap_or(result);
            if let Some(at) = immovable_return(&f.body, result) {
                return Err(Diagnostic::new("W0401", at, format!("`{shown}` is `!Move`, so a function returning one makes it in its caller's place: `return {shown}(...)`, or `return` of a call that gives one (a local would be moved)")));
            }
        }
        for (index, bounds) in f.bounds.iter().enumerate() {
            if !bounds.iter().any(|b| b == "Fresh") { continue; }
            let name = &f.generics[index];
            if f.parameters.iter().any(|(_, t)| type_mentions(t, name)) {
                return Err(Diagnostic::new("W0401", f.span.clone(), "a `Fresh` type parameter is new at each opening, so no parameter's type may name it; only the result does"));
            }
        }
    }
    Ok(CheckpointEnvironment { target, main, secret_slots, layouts, signatures: Rc::new(signatures), reach, impls })
}

impl BodyCheckpoint {
    // Only the entry body may differ. It cannot be a destructor. Exclude
    // borrowed parameters (interior mutation), immovable results and a
    // change to the syntactic result shape consumed by signature checking.
    // Copy live source positions only from an unnormalized environment.
    fn entry_edit(&self, program: &a::Program, target: crate::parser::Target) -> Option<CheckpointEnvironment> {
        let env = self.environment.as_ref()?;
        let a::Declaration::Function(entry) = program.declarations.get(self.entry.index)? else { return None };
        if env.target != target || entry.name != "main"
            || entry.parameters.iter().any(|(_, ty)| matches!(ty, a::Type::Borrow { .. }))
            || matches!(&entry.result, a::Type::Named(name, _) if program.immovable.iter().any(|(n, ..)| n == name))
            || env.signatures.get("main")?.shape != Shape::of(entry)
            || !program.same_except_body_and_literals(&self.input, self.entry.index)
        {
            return None;
        }
        Some(CheckpointEnvironment {
            target, main: env.main, secret_slots: env.secret_slots.clone(),
            layouts: self.entry.layouts.with_literals(&program.text_literals, self.literal_prefix)?,
            signatures: env.signatures.clone(),
            reach: env.reach.clone(), impls: env.impls.clone(),
        })
    }
}

fn check_bodies(
    program: &a::Program,
    at: &mut Option<std::ops::Range<usize>>,
    required: &mut BTreeSet<String>,
    target: crate::parser::Target,
    cache: Option<&mut BodyCache>,
    library: Option<&crate::compiler::standard::Library>,
    source: Option<&str>,
) -> Result<Program> {
    let collecting = super::generators::collecting();
    let mut capture_bodies = Vec::new();
    if collecting {
        for decl in &program.declarations {
            if let a::Declaration::Function(f) = decl
                && f.name.starts_with("Closure#")
                && let Some((owner, method)) = f.name.split_once('.')
                && matches!(method.split('#').next(), Some("call" | "call_once"))
                && let Some(open) = super::generators::requested(owner) {
                capture_bodies.push((owner, f, open));
            }
        }
    }
    let exact = cache.as_ref().and_then(|c| c.saved.as_deref())
        .filter(|_| !collecting && !super::core_emit::recording())
        .and_then(|saved| Some((saved, saved.entry_edit(program, target)?)));
    let mut restored = exact.is_some();
    let (initial, mut start, mut functions, mut effects, mut assertion_sites) = match exact {
        Some((saved, initial)) => (initial, saved.entry.index, saved.functions.clone(), saved.effects.clone(), saved.entry.sites.clone()),
        None => (headers(program, at, target)?, 0, Vec::new(), Vec::new(), BTreeMap::new()),
    };
    let signatures = &initial.signatures;
    let mut first: Option<Diagnostic> = None;
    let mut defaults: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // Only these callees need resolution before checking an unlabelled call.
    let mut optional = BTreeSet::new();
    let mut others: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut has_opaque_returns = false;
    let mut has_inferred_constants = false;
    for (key, sig) in signatures.iter() {
        has_opaque_returns |= !sig.opaque_bounds.is_empty();
        has_inferred_constants |= key.starts_with("#constantI");
        if sig.defaults.iter().any(Option::is_some) {
            optional.insert(key.split('@').next().unwrap().to_owned());
        }
        if let Some((of, method)) = key.rsplit_once('#') && !of.contains(['.', '#']) { defaults.entry(method.to_string()).or_default().push(of.to_string()); }
        if let Some((name, file)) = key.rsplit_once('@') && file.parse::<u32>().is_ok() { others.entry(name.to_string()).or_default().push(key.clone()); }
    }
    let required_result = program.test_reporter.as_ref().map(|key| {
        signatures.get(key).and_then(|s| s.params.first()).copied().ok_or_else(|| error("missing checked test reporter"))
    }).transpose()?;
    LATER.with(|later| later.borrow_mut().clear());
    // Checking only deferred generators' bodies (check/generators.rs): no other body, and no
    // checkpoint of a check that is not whole.
    let reusable = !restored && (cache.is_some() || crate::compiler::compiler_session::active());
    // An inferred initializer writes its signature during body checking.
    // A helper interval can only start after every inferred initializer.
    // That puts all signature writes in the prefix, never in a run or tail.
    let infer_constants = reusable && has_inferred_constants;
    let main_slot = (reusable && !has_opaque_returns && (!infer_constants || cache.is_some())
        && !collecting && !super::core_emit::recording())
        .then(|| program.declarations.iter().position(|d| {
            matches!(d, a::Declaration::Function(f) if f.name == "main" && !f.required)
        })).flatten();
    let interval = main_slot.and_then(|main| {
        let range = cache.as_ref()?.edit(program, main)?;
        if infer_constants && (range.start >= main || program.declarations[range.start..].iter()
            .any(|d| matches!(d, a::Declaration::Function(f) if f.name.starts_with("#constantI"))))
        {
            return None;
        }
        Some(range)
    });
    let checkpoint = interval.as_ref().map(|range| range.start)
        .or_else(|| main_slot.filter(|&index| index != 0 || cache.is_some()));
    // A build session compares the fresh headers directly. Only resident
    // checks need a normalized copy before deciding whether to reuse.
    let mut environment = checkpoint.filter(|_| cache.is_none()).map(|_| {
        let mut env = initial.clone();
        for (name, signature) in Rc::make_mut(&mut env.signatures) {
            if name.starts_with("Format#") { signature.at = 0; }
        }
        for (name, (_, at)) in &mut env.reach.homes {
            if name.starts_with("Format#") { *at = 0; }
        }
        for ((_, name), places) in &mut env.reach.impls {
            if name.starts_with("Format#") { for (_, at) in places { *at = 0; } }
        }
        for entry in env.impls.all_mut() { if entry.owner.starts_with("Format#") { entry.at = 0; } }
        env
    });
    // Before the first local edit we don't know which helper will
    // change. A second starting point lets the first such edit keep
    // imported functions without predicting the edited declaration.
    let home = checkpoint.filter(|_| cache.is_some() && program.starts.len() > 1).and_then(|end| {
        program.declarations[..end].iter().position(|decl| matches!(decl,
            a::Declaration::Function(f) if f.module as usize + 1 == program.starts.len()
        )).filter(|&i| i != 0)
    });
    let mut imports = None;
    // Entry edits keep resolved signatures for direct restoration. Helper
    // edits compare the original headers and replay only the checked prefix.
    let restore_constants = |signatures: &mut BTreeMap<String, Signature>, checked: &[Function]| {
        for f in checked.iter().filter(|f| f.name.starts_with("#constantI")) {
            signatures.get_mut(&f.name).expect("checked constant").result = f.result;
        }
    };
    let mut prefix_layouts = None;
    if (!infer_constants || interval.is_some()) && let Some(index) = checkpoint {
        let env = environment.as_ref().unwrap_or(&initial);
        let mut restore = |saved: Option<&BodyCheckpoint>| {
            let Some(saved) = saved else { return };
            let Some(entry) = saved.prefix(program, env, index) else { return };
            prefix_layouts = Some(entry.layouts.clone());
            functions = saved.functions[..entry.functions].to_vec();
            effects = saved.effects[..entry.functions].to_vec();
            assertion_sites = entry.sites.clone();
            start = entry.index;
            // Relearn a changed interval even when its prefix matches.
            restored = saved.entry.index == index && start == index
                && interval.as_ref().is_none_or(|range| {
                    range.end == saved.tail.as_ref().map_or(program.declarations.len(), |t| t.entry.index)
                });
            if !restored && home.is_some_and(|i| i < start) {
                imports = saved.imports.clone();
            }
        };
        if let Some(cache) = &cache {
            restore(cache.saved.as_deref());
        } else {
            BODY_CHECKPOINT.with_borrow(|saved| restore(saved.as_ref()));
        }
    }
    // Keep the input environment only when installing a new boundary.
    // Even a partially reusable prefix needs the original declarations,
    // before installing its layouts or any inferred constant results.
    if cache.is_some() && checkpoint.is_some() && !restored {
        environment = Some(initial.clone());
    }
    let CheckpointEnvironment { mut layouts, mut signatures, reach, impls, main, secret_slots, .. } = initial;
    if let Some(prefix) = prefix_layouts {
        layouts = prefix;
        if infer_constants { restore_constants(Rc::make_mut(&mut signatures), &functions); }
    }
    // A prefix restored without its read history keeps the entire table.
    let literal_prefix = std::cell::Cell::new(if start == 0 { 0 } else { program.text_literals.len() });
    // A build that checks only what is reached has less to do than reading every body back.
    if start == 0 && source.is_none() && !collecting && !has_opaque_returns && !super::core_emit::recording()
        && let Some(library) = library
        && let Some(saved) = library::restore(library,program,&mut layouts,&signatures,&reach,&impls) {
        start = saved.boundary.index;
        literal_prefix.set(saved.literal_prefix);
        layouts = saved.boundary.layouts;
        assertion_sites = saved.boundary.sites;
        effects = saved.effects;
        functions = saved.functions;
    }
    let previous = cache.as_ref().and_then(|c| c.saved.as_deref());
    let learn = match (&interval, previous) {
        (Some(range), Some(saved)) if !restored => clean_runs(&saved.input, program, range.clone()),
        _ => Vec::new(),
    };
    let mut observing: Option<(&std::ops::Range<usize>, usize)> = None;
    let mut pending: Option<BodyCheckpoint> = None;
    let mut boundary = None;
    let mut reused = functions.len();
    let opaque_declaration = |declaration: &a::Declaration| {
        matches!(declaration, a::Declaration::Function(function)
            if matches!(&function.result, a::Type::Named(marker, _) if marker == "#OpaqueResult"))
    };
    let declarations = || program.declarations.iter().enumerate().skip(start);
    let mut opaque_first = std::collections::VecDeque::new();
    if has_opaque_returns {
        opaque_first.extend(declarations().filter(|(_, declaration)| opaque_declaration(declaration)));
    }
    // The library functions nothing has named yet (`reached.rs`): each is checked once something does.
    let mut waiting = source.filter(|_| start == 0 && cache.is_none() && checkpoint.is_none() && !collecting && !super::core_emit::recording())
        .and_then(|source| reached::Waiting::new(source, program, &signatures, opaque_declaration));
    let set_aside = waiting.as_ref().map_or(Vec::new(), |w| w.slots.clone());
    let mut ordinary = declarations().filter(|(slot, declaration)| {
        (!has_opaque_returns || !opaque_declaration(declaration)) && !set_aside.get(*slot).copied().unwrap_or(false)
    });
    let mut deferred = 0;
    let mut recursive_seeds = BTreeMap::new();
    let mut resume = 0;
    while let Some((slot, declaration)) = opaque_first.pop_front().or_else(|| ordinary.next())
        .or_else(|| waiting.as_mut()?.next().map(|slot| (slot, &program.declarations[slot])))
    {
        if slot < resume { continue; }
        if first.is_none() && required.is_empty() {
            if !restored && home == Some(slot) {
                imports = Some(Box::new(Boundary { index: slot, functions: functions.len(),
                    layouts: layouts.clone(), sites: assertion_sites.clone() }));
            }
            if restored && let Some(saved) = previous
                && let Some(run) = saved.runs.iter().find(|run| run.slots.start == slot)
                && run.before == functions.len()
                && program.declarations.get(run.slots.clone()) == Some(&saved.input.declarations[run.slots.clone()])
                && saved.can_repeat(&layouts, &assertion_sites)
            {
                functions.extend_from_slice(&run.functions);
                effects.extend_from_slice(&run.effects);
                reused += run.functions.len();
                resume = run.slots.end;
                continue;
            }
            if let Some(saved) = &mut pending && !learn.is_empty() {
                if let Some((slots, before)) = observing && slots.end == slot {
                    if saved.can_repeat(&layouts, &assertion_sites) {
                        saved.runs.push(Run {
                            slots: slots.clone(), before,
                            functions: functions[before..].to_vec(), effects: effects[before..].to_vec(),
                        });
                    }
                    observing = None;
                }
                if let Some(range) = learn.iter().find(|range| range.start == slot)
                    && saved.can_repeat(&layouts, &assertion_sites)
                {
                    observing = Some((range, functions.len()));
                }
            }
        }
        if let Some(range) = &interval && slot == range.end
            && first.is_none() && required.is_empty()
        {
            if restored && let Some(saved) = previous
                && let Some(tail) = &saved.tail
                && tail.entry.index == slot && tail.entry.functions == functions.len()
                && tail.entry.layouts == layouts && tail.entry.sites == assertion_sites
                && program.declarations[slot..] == saved.input.declarations[slot..]
            {
                layouts = tail.layouts.clone();
                assertion_sites = tail.sites.clone();
                functions.extend_from_slice(&tail.functions);
                effects.extend_from_slice(&tail.effects);
                reused += tail.functions.len();
                break;
            }
            if pending.is_some() {
                boundary = Some(Boundary { index: slot, functions: functions.len(),
                    layouts: layouts.clone(), sites: assertion_sites.clone() });
            }
        }
        if !restored && first.is_none() && required.is_empty() && checkpoint == Some(slot) {
            if infer_constants && interval.is_none() && let Some(env) = &mut environment {
                restore_constants(Rc::make_mut(&mut env.signatures), &functions);
            }
            pending = Some(BodyCheckpoint {
                literal_prefix: literal_prefix.get(),
                environment: environment.take(),
                entry: Boundary { index: slot, functions: functions.len(), layouts: layouts.clone(),
                    sites: assertion_sites.clone() },
                imports: imports.take(), tail: None, runs: Vec::new(),
                input: program.clone(), functions: functions.clone(), effects: effects.clone(),
            });
        }
        let a::Declaration::Function(f) = declaration else {
            continue;
        };
        if collecting && !super::generators::wanted(f, opaque_declaration(declaration)) { continue; }
        *at = (f.span != (0..0)).then(|| f.span.clone());
        let span = at.clone();
        // One function at a time: a refusal is kept and the rest are still checked, so one
        // build reports a refusal in each function that has one (`LATER`).
        let needs_contract=std::cell::Cell::new(false);
        let mut resolved_opaque = None;
        let mut recursive_seed = None;
        let seed = recursive_seeds.remove(&slot);
        let effects_before = effects.len();
        let opaque_assertions = opaque_declaration(declaration).then(|| assertion_sites.clone());
        let shapes = super::lifetimes::Shapes::of(program, &layouts.interior_names)?;
        let mut one = || -> Result<()> {
            let sig = &signatures[&f.name];
            let assertion_result = program.test_members.contains(&f.module).then_some(required_result).flatten();
            crate::compiler::early_exit::forget_guards();
            layouts.formation_module(Some(f.module));
            let mut checker = Checker {
                literal_prefix: &literal_prefix,
                test_edges: &program.test_edges, assertion_result,
                signatures: library::Signatures { items: &signatures,
                    reads: cache.as_ref().and_then(|c| c.library_reads.as_ref()).filter(|_| checkpoint.is_some_and(|index| slot < index)) },
                others: &others,
                defaults: &defaults,
                capture_bodies: &capture_bodies,
                inline_generators: &program.inline_generators,
                inlining: Vec::new(),
                adapting: false,
                definition: sig.definition,
                module: f.module,
                derived: program.derived.iter().find(|d| d.recipe.contains(&f.span.start) && d.recipe_module == f.module
                    && f.name.split('.').next() == Some(d.target.as_str())).cloned(),
                private: &program.private,
                imports: &program.imports,
                reach: &reach,
                operator: false,
                generics: &sig.generics,
                calls: Vec::new(),
                sites: Vec::new(),
                contract_sites: 0,
                call_spans: Vec::new(),
                operands: None,
                hint_work: 0,
                hint_memo: BTreeMap::new(),
                hinting: 0,
                hint_chain: std::ptr::null(),
                hint_reach: 0,
                needs_contract: &needs_contract,
                static_initializer: f.name.starts_with("#constant"),
                infer_constant: f.name.starts_with("#constantI"),
                entry: f.name == "main",
                nopanic_body:f.nopanic.is_some(),
                contracted: !f.requires.is_empty()||!f.ensures.is_empty(),
                suspends: f.suspends,
                proof_requests: 0,
                memory_proof: false,
                returning: false,
                scalar_proof: false,
                brief_lend: false,
                memory_element: None,
                record_proof: None,
                disposers: BTreeMap::new(),
                layouts: &mut layouts,
                scope: BTreeMap::new(),
                bound_at: BTreeMap::new(),
                moved_at: BTreeMap::new(),
                local_names: BTreeMap::new(),
                locals: Vec::new(),
                flow: Flow::default(),
                loops: Vec::new(),
                edges: Vec::new(),
                yields: Vec::new(),
                chosen: Vec::new(),
                held: None,
                checks: 0,
                element_limits: Vec::new(), layout_arms: None,
                next_check_site: 0,
                steps: BTreeSet::new(),
                overwrites: BTreeSet::new(), lent_elements: BTreeMap::new(),
                guarded: crate::compiler::guarded::counters(&f.body),
                open_numbers: false,
                result: seed.unwrap_or(sig.result),
                written_result: f.result.clone(),
                inferred_opaque_result: seed,
                deferred_recursive_return: false,
                nodes: 0,
                at: 0..0,
                nesting: 0,
                addressed: BTreeSet::new(),
                loans: BTreeMap::new(),
                paths: Vec::new(),
                parameters: sig.params.len() as u32,
                carried: Vec::new(),
                split: None,
                pending_parts: None,
                reread: None,
                pending_through: None,
                parted: None,
                recorded: None,
                whole_lent: Default::default(),
                bind_as: None,
                shapes: shapes.clone(),
                declared_locals: BTreeMap::new(),
                declared_call: None,
                built: None,
                returned_at: 0..0,
                returned_constructor: None,
                own: sig.reading.clone(),
                own_keeps: sig.keeps.clone(),
                scope_kept: Vec::new(),
                kept_sink: false,
                dropping: false,
                disposing: None,
                in_place: false,
                temporaries: Vec::new(),
                lent_copies: Vec::new(),
                guard_match: None,
                hoisting: false,
                loop_starts: Vec::new(),
                parameter_names: f.parameters.iter().map(|(name, _)| name.clone()).collect(),
                holds: BTreeMap::new(),
                joins: 0,
                joined: Vec::new(),
                rebind_here: false,
                killed: Vec::new(),
                try_exit: None,
                clause_limit: std::cell::RefCell::new(None),
                observed: Default::default(),
                adopt: Vec::new(),
                beyond: BTreeMap::new(),
                opened_views: Vec::new(),
                standing_copies: Vec::new(),
                standing_taking: false,
                generator_held: Vec::new(),
                first_place: 0,
                jump_released: Vec::new(),
                jump_given: Vec::new(),
                emptied: Vec::new(),
                bound: None,
                bounds: &sig.bounds,
                predicates: &sig.predicates,
                sizes: None,
                projections: &sig.projections,
                answers: Vec::new(),
                impls: &impls,
                opening: None,
                fresh_for: None,
                static_selves: BTreeMap::new(),
                type_arguments: BTreeMap::new(),
                opened: false,
                for_reach: BTreeSet::new(),
                for_outer: None,
            };
            if !f.predicates.is_empty() {
                // A closed requirement has no future substitution that could
                // establish it. Check it without assuming the conclusion.
                checker.predicates = &[];
                for premise in &sig.predicates {
                    if checker.layouts.concrete(premise.receiver)
                        && premise.arguments.iter().all(|ty| checker.layouts.concrete(*ty)) {
                        checker.require_premise(premise, premise.receiver, &premise.arguments)?;
                    }
                }
                checker.predicates = &sig.predicates;
            }
            if !sig.bounds.is_empty() { checker.sizes = checker.declared_sizes()?; }
            if let Some(derived) = checker.derived.clone().filter(|d| d.module != f.module) {
                if let Some(given) = &derived.for_type {
                    let ty = checker.layouts.ty_in(given, sig.definition, &sig.generics)
                        .map_err(|_| Diagnostic::new("W0100", f.span.clone(), "a derive's `for:` names a type the deriving file declares or imports"))?;
                    checker.for_reach = guarded_names(checker.layouts, ty, f.module);
                    let mut outer = ty;
                    while let Ty::Borrow { pointee, .. } = outer { outer = pointee.ty(); }
                    checker.for_outer = checker.layouts.nominal(outer).map(str::to_string);
                }
                // The target's fields are the user's choice too (`static for f in fields:` writes
                // through each): what they reach is not the recipe file's either (review round 5:
                // a field of the recipe module's sealed `Token` was written). The target itself
                // stays reachable.
                let target = (0..=sig.generics.len()).find_map(|k| {
                    let named = a::Type::Named(derived.target.clone(), sig.generics[..k].iter().map(|g| a::Type::Named(g.clone(), Vec::new())).collect());
                    checker.layouts.ty_in(&named, sig.definition, &sig.generics).ok()
                });
                if let Some(target) = target {
                    let fields: Vec<Ty> = checker.layouts.get(target).map(|a| a.fields.iter().map(|f| f.ty).collect()).unwrap_or_default();
                    let arms: Vec<Ty> = checker.layouts.sum(target).map(|s| s.arms.clone()).unwrap_or_default();
                    for held in fields.into_iter().chain(arms) { checker.for_reach.extend(guarded_names(checker.layouts, held, f.module)); }
                    if let Some(name) = checker.layouts.nominal(target) { checker.for_reach.remove(name); }
                }
            }
            effects.push(crate::compiler::effects::Facts::of(f, &sig.predicates));
            if f.required {
                // A trait method: a signature only. Each call is replaced by the implementing type's
                // method. Its contract, over its numbers, is what generic callers show and rely on;
                // every implementation proves it (methods.rs gives it the clauses).
                let contract = if checker.contracted {
                    let (mut parameters, mut bools, mut scalars, mut integers) = (BTreeMap::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
                    for ((name, _), t) in f.parameters.iter().zip(&sig.params) {
                        let local = checker.new_local(*t, false, None)?;
                        parameters.insert(name.clone(), local.id);
                        if *t == Ty::Bool { bools.insert(local.id); }
                        if matches!(t, Ty::Unsigned(_) | Ty::Bool | Ty::I64) { scalars.insert(local.id); }
                        if *t == Ty::I64 { integers.insert(local.id); }
                    }
                    let result = matches!(sig.result, Ty::Unsigned(_) | Ty::Bool | Ty::I64).then_some(sig.result == Ty::Bool);
                    Some(crate::compiler::contract::resolve(f, &parameters, &bools, &scalars, &integers, sig.result == Ty::I64, result, None,
                        &|local, method| checker.observer(local, method), &|local, names, starred| checker.clause_field(local, names, starred))
                        .map_err(|e| if e.message.starts_with("function contracts require ensures") { error("a trait method's contract has an `ensures`, as every contract does") } else { error("a trait method's contract speaks of its numbers, its result, and pure methods of `self` only") })?)
                } else { None };
                functions.push(Function {
                    const_fn: f.const_fn,
                    definition: sig.definition,
                    type_parameters: reached::type_parameters(sig), outputs: reached::outputs(sig), scalar_premises: sizes::premises(sig),
                    calls: Vec::new(), contract, name: f.name.clone(), checked_nodes: 0, params: sig.params.clone(), result: sig.result,
                    locals: std::mem::take(&mut checker.locals), local_names: BTreeMap::new(), body: Default::default(), addressed: BTreeSet::new(), checks: 0, element_limits: Vec::new(), layout_arms: None, required: true, unchecked: false, nopanic: None, module: f.module, pure: f.pure, suspends: f.suspends, steps: BTreeSet::new(), overwrites: BTreeSet::new(), call_spans: Vec::new(), span: (f.span.start, f.span.end),
                });
                return Ok(());
            }
            for ((name, _), t) in f.parameters.iter().zip(&sig.params) {
                let local = checker.new_local(*t, false, None)?;
                if checker.layouts.carries(*t) && !matches!(t, Ty::Borrow { .. }) {
                    // A by-value sum can carry references supplied by the caller.
                    // Its parameter identity stands for those external origins, not
                    // for the address of the parameter's own local carrier slots.
                    let held = match checker.positional(*t) {
                        // What it carries at each lifetime position stands apart (`Lifetime::Part`).
                        Some(count) => {
                            let parts: Vec<u32> = (0..count).map(|k| checker.path_loan(local.id, vec![PART + k as u32])).collect();
                            Held { loans: parts.clone(), variants: None, positions: Some(parts.iter().map(|loan| vec![*loan]).collect()), through: None, fields: None }
                        }
                        // A value of a type parameter: what it carries is the caller's, apart
                        // from the parameter's own place (`&x` points into this frame).
                        None if !checker.layouts.lends(*t) => Held::whole(vec![checker.path_loan(local.id, vec![THROUGH])]),
                        None => Held::whole(vec![local.id]),
                    };
                    checker.holds.insert(local.id, held);
                }
                if { checker.local_names.insert(local.id, name.clone()); checker.scope.insert(name.clone(), local).is_some() } {
                    return Err(error("duplicate parameter"));
                }
            }
            let contract=if checker.contracted{
                let parameters:BTreeMap<String,u32>=checker.scope.iter().map(|(n,l)|(n.clone(),l.id)).collect();
                // A proof reads a returned shared reference as the value it points at.
                let plain=checker.layouts.plain(sig.result)?;
                let typed:BTreeMap<String,(u32,Ty)>=checker.scope.iter().map(|(n,l)|(n.clone(),(l.id,l.ty))).collect();
                let modelled=if crate::compiler::memory_contract::eligible(sig.definition,sig.generics.len(),&sig.params,plain,checker.layouts) {
                    Some(crate::compiler::memory_contract::resolve(f,&typed,checker.layouts,plain,sig.definition))
                }else if crate::compiler::record_contract::eligible(sig.definition,sig.generics.len(),&sig.params,sig.result,checker.layouts) {
                    Some(crate::compiler::record_contract::resolve(f,&typed,checker.layouts,sig.result,sig.definition))
                }else{None};
                // A type's invariant, for a proof over numbers (docs/proposal-scalar-invariants.md).
                let scope = crate::compiler::extent::Scope {
                    f, definition: sig.definition, types: checker.layouts,
                    length_is_u64: &|ty| {
                        let Some(owner) = checker.layouts.nominal(ty) else { return false };
                        checker.signatures.get(&crate::compiler::methods::name(owner, "len")).is_some_and(|s| s.result == Ty::U64)
                    },
                };
                let (assumed,shown)=invariant_clauses(&scope,&sig.params,sig.result)?;
                // Copies of the whole function (body and all) only where they differ from it: most
                // functions have no invariant clauses (a copy per contract was a profile's hot spot).
                let augmented=(!shown.is_empty()).then(||{let mut augmented=f.clone();augmented.ensures.extend(shown);augmented});
                let assuming=(!assumed.is_empty()).then(||{
                    let mut assuming=f.clone();assuming.requires=assumed;
                    // Resolved only for its `requires`; a contract has at least one `ensures`.
                    assuming.ensures=vec![a::Postcondition{kind:a::PostconditionKind::Predicate(a::Expr{kind:a::Expression::Bool(true),span:f.span.clone()}),span:f.span.clone()}];
                    assuming
                });
                let f=augmented.as_ref().unwrap_or(f);
                let scalar=||{
                    let bools=checker.scope.values().filter(|l|l.ty==Ty::Bool).map(|l|l.id).collect();
                    let scalars=checker.scope.values().filter(|l|matches!(l.ty,Ty::Unsigned(_)|Ty::Bool|Ty::I64)).map(|l|l.id).collect();
                    let result=matches!(sig.result,Ty::Unsigned(_)|Ty::Bool|Ty::I64).then_some(sig.result==Ty::Bool);
                    let integers=checker.scope.values().filter(|l|l.ty==Ty::I64).map(|l|l.id).collect();
                    let resolve=|f:&a::Function|crate::compiler::contract::resolve(f,&parameters,&bools,&scalars,&integers,sig.result==Ty::I64,result,checker.layouts.sum(sig.result).map(|s|s.names.as_slice()),&|local,method|checker.observer(local,method),&|local,names,starred|checker.clause_field(local,names,starred));
                    let mut contract=resolve(f).map_err(|e|checker.clause_refusal(e))?;
                    if let Some(assuming)=&assuming{contract.assumed=resolve(assuming).map_err(|e|checker.clause_refusal(e))?.requires;}
                    // Invariants over a container's elements: each clause, and how many elements
                    // there are, resolved as a `requires` is (two clauses an invariant).
                    let over=element_clauses(f,&sig.params,checker.layouts)?;
                    if !over.is_empty(){
                        let mut reading=f.clone();
                        reading.requires=over.iter().flat_map(|clause|[clause.body.clone(),a::Expr{kind:a::Expression::Binary("<=",Box::new(a::Expr{kind:a::Expression::Integer(0),span:clause.span.clone()}),Box::new(clause.upper.clone())),span:clause.span.clone()}]).collect();
                        reading.ensures=vec![a::Postcondition{kind:a::PostconditionKind::Predicate(a::Expr{kind:a::Expression::Bool(true),span:f.span.clone()}),span:f.span.clone()}];
                        let resolved=resolve(&reading)?.requires;
                        for (clause,pair) in over.iter().zip(resolved.chunks(2)){
                            let [body,crate::compiler::contract::Clause{value:crate::compiler::contract::Prop::Compare(_,_,upper),..}]=pair else{return Err(Diagnostic::new("W0401",clause.span.clone(),"a type invariant over elements ends its range at the length of a field"))};
                            contract.elements.push(crate::compiler::contract::ElementInvariant{upper:upper.clone(),body:body.value.clone(),span:clause.span.clone()});
                        }
                    }
                    Ok(contract)
                };
                // A function that only reads what it is given, and never says `memory.` in its body
                // or its clauses, needs no memory model: the proof over numbers reads it, and follows
                // more kinds of body. One that can change or consume a value keeps the memory model,
                // which is what covers a type's invariant.
                let numbers=!crate::compiler::lending::function_names(f,"memory")
                    &&sig.params.iter().all(|ty|matches!(ty,Ty::Borrow{mutable:false,..})||checker.layouts.properties(*ty).copy);
                Some(match modelled{
                    Some(Ok(contract))=>match (numbers&&contract.memory.is_some()).then(||scalar()){Some(Ok(plain))=>plain,_=>contract},
                    // The clauses are not in a memory or record model's vocabulary: they may still be
                    // plain claims about numbers and fields read through methods.
                    // A type's invariant that does not make sense is reported as itself, before any other model is tried.
                    Some(Err(refusal)) if refusal.message.starts_with("a type invariant")=>return Err(refusal),
                    Some(Err(refusal))=>scalar().map_err(|_|refusal)?,
                    None=>scalar()?,
                })
            }else{None};
            checker.scalar_proof = contract.as_ref().is_some_and(|c|c.memory.is_none()&&c.record.is_none());
            if checker.scalar_proof && let Some(name) = invariant_escape(f, &sig.params, checker.layouts, &|ty| checker.scalar_invariant(ty)) {
                return Err(Diagnostic::new("W0401", f.span.clone(), format!("`{name}`'s fields are written here, which may break its type's invariant until the function returns: use it only through its fields (`(*{name}).field`), not lent, read whole or with a method called on it")));
            }
            checker.memory_proof = contract.as_ref().is_some_and(|c|c.memory.is_some());
            checker.memory_element = contract.as_ref().and_then(|c|c.memory.as_ref()).map(|memory|memory.element);
            checker.record_proof = contract.as_ref().and_then(|c|c.record.as_ref()).map(|record|(sig.params.len() as u32,record.element));
            let mut entry = Vec::new();
            if f.name == "main" {
                // Fixed secrets and package test directories are numbered in parameter order.
                let mut slots = 0;
                let mut dirs = 0;
                for (name, source_ty) in &f.parameters {
                    let ty = checker.layouts.ty_in(source_ty,checker.definition,&checker.generics)?;
                    let local = checker.new_local(ty, false, None)?;
                    if { checker.local_names.insert(local.id, name.clone()); checker.scope.insert(name.clone(), local).is_some() } { return Err(error("duplicate main capability name")); }
                    let kind = match ty { Ty::Console => Value::EntryConsole, Ty::Input => Value::EntryInput,
                        Ty::Host(host) => {
                            let grant = if let Some(kind) = host.slot_kind() {
                                let ordinal = slots;
                                slots += 1;
                                EntryGrant::FixedSlot { ordinal, kind }
                            } else if matches!(host, crate::compiler::host::Host::Dir(_)) && program.test_adapter == Some(f.module) {
                                let ordinal = dirs;
                                dirs += 1;
                                EntryGrant::TestDirectory(ordinal)
                            } else {
                                EntryGrant::Default
                            };
                            Value::EntryHost(host, grant)
                        }
                        _ => Value::EntryAllocator };
                    entry.push(Stmt::Set(local.id, Expr { ty, kind }));
                }
            }
            checker.checks += 1; // actual source body checking entry, not a post-hoc inventory
            // A function with a result may end in its value: a last expression is returned, through
            // a last `if`/`else`, `match`, `using` or block (book: tour-functions.md). Such a body
            // was refused before ("can fall through"), so no program that compiled changes meaning.
            let mut source_body = f.body.clone();
            checker.labels(&optional, &mut source_body,&mut assertion_sites,&f.name)?;
            if sig.result != Ty::Unit || !sig.opaque_bounds.is_empty() || checker.infer_constant { source_body = tail(source_body); }
            // Only local bindings use a scope marker to end a loan. A parameter
            // with implicit discard therefore needs no marker on any exit.
            // Main's grants are local slots outside the formal signature.
            let taken = f.parameters.iter().enumerate().filter_map(|(i, (name, _))| {
                if sig.params.get(i).is_some_and(|&ty| checker.layouts.properties(ty).implicit_discard) {
                    None
                } else {
                    Some(name.as_str())
                }
            });
            source_body = crate::compiler::using::mutable_patterns(source_body);
            source_body = crate::compiler::using::parameters(source_body, taken, &f.result)?;
            checker.note_disposers(&source_body);
            let checked = checker.block(&source_body);
            // Keep the exact body the checker read, even on refusal. It is
            // no longer borrowed, so emit-core can take it without a copy.
            if super::core_emit::recording() { super::core_emit::record_body(&f.name, source_body); }
            // Fail closed: a caller that asked for a hint and went on without one must not decide
            // what the program means, or which refusal is shown, once the work has run out.
            if checker.hint_work > HINT_WORK { return Err(Diagnostic::new("W0401", f.span.clone(), HINT_WORK_MESSAGE)); }
            let (mut body, returns) = checked?;
            if checker.scalar_proof && crate::compiler::extent::introduces(f, sig.definition, checker.layouts, sig.result)
                && !matches!(body.as_slice(),
                [Stmt::Return(Expr { kind: Value::Aggregate(_), ty, .. }, ..)] if *ty == sig.result)
            {
                return Err(Diagnostic::new("W0401", f.span.clone(),
                    "a fresh extent is bound by directly returning one sealed record"));
            }
            checker.layouts.made_at(&checker.at)?;
            if (sig.result != Ty::Unit || !sig.opaque_bounds.is_empty() || checker.infer_constant) && !returns {
                return Err(error(format!("function can fall through without a return: the end of `{}` can be reached, and it returns a value", f.name.split('@').next().unwrap_or(&f.name))));
            }
            if checker.infer_constant {
                resolved_opaque = Some(checker.inferred_opaque_result.filter(|t| *t != Ty::Unit)
                    .ok_or_else(|| error("give this constant a result type or return a value"))?);
            } else if !sig.opaque_bounds.is_empty() {
                let hidden = checker.inferred_opaque_result
                    .ok_or_else(|| error("an opaque return needs a return expression to determine its hidden type"))?;
                if checker.deferred_recursive_return {
                    recursive_seed = Some(hidden);
                    return Ok(());
                }
                let mut public_bounds = Vec::new();
                for bound in &sig.opaque_bounds {
                    let (name, inputs, outputs) = crate::parser::parse_bound(bound)?;
                    let inputs = inputs.iter().map(|ty| checker.layouts.ty_in(ty, sig.definition, &sig.generics))
                        .collect::<Result<Vec<_>>>()?;
                    checker.satisfies(hidden, &name, &inputs)?;
                    let mut checked_outputs = Vec::new();
                    for (output, written) in outputs {
                        let expected = checker.layouts.ty_in(&written, sig.definition, &sig.generics)?;
                        let actual = checker.project(hidden, &name, &inputs, &output)?;
                        if expected != actual {
                            return Err(error(crate::compiler::impls::bound_mismatch(
                                checker.layouts, hidden, &output, actual, expected,
                            )));
                        }
                        checked_outputs.push((output, expected));
                    }
                    public_bounds.push(crate::compiler::semantic_types::OpaqueBound { name, inputs, outputs: checked_outputs });
                }
                if checker.layouts.authority_in(hidden, 0) {
                    return Err(error("an opaque return cannot hide capability authority"));
                }
                // Its caller holds a value of a type that moves: a `!Move` value is made in the
                // place it stays in, and the hidden type would let it be moved there.
                if checker.layouts.immovable_type(hidden) {
                    let shown = checker.layouts.type_name(hidden).unwrap_or_default();
                    return Err(error(format!("`{shown}` is `!Move`, and an opaque return's value moves as any value does: return the `{shown}` by its own type, built in the caller's place, or behind a `Box`")));
                }
                // What the hidden value borrows was held to the lifetimes the opaque type
                // captures (`impl Trait + 'a`) at each `return` (`returned_sources`).
                let properties = checker.layouts.properties(hidden);
                if !properties.copy && !properties.implicit_discard
                    && !public_bounds.iter().any(|bound| bound.name == "Discard" && bound.inputs.is_empty())
                {
                    return Err(error("an owning opaque return must expose its cleanup with a `Discard` bound"));
                }
                let arguments = sig.generics.iter().enumerate().map(|(index, _)| Ty::Param {
                    owner: sig.definition, index: index as u32,
                }).collect();
                let opaque = if let Some((name, owner, published, expected)) = checker.layouts.named_opaque(sig.definition, &sig.generics)? {
                    if hidden != expected && hidden != published {
                        return Err(error(format!("producers of `{name}` disagree on its hidden type")));
                    }
                    if checker.layouts.lends(expected) && !f.result.names_lifetime() && f.generics.is_empty() {
                        return Err(error("a closed opaque alias cannot hide a borrow"));
                    }
                    if owner != sig.definition && !sig.generics.is_empty() {
                        let slots = (0..sig.generics.len()).map(|index| Ty::Param { owner, index: index as u32 }).collect::<Vec<_>>();
                        for bound in &mut public_bounds {
                            for t in bound.inputs.iter_mut().chain(bound.outputs.iter_mut().map(|(_, t)| t)) {
                                *t = checker.layouts.substitute(*t, sig.definition, &slots)?;
                            }
                        }
                    }
                    checker.layouts.declare_opaque_traits(owner, &name, public_bounds);
                    published
                } else {
                    checker.layouts.declare_opaque_traits(sig.definition, &f.name, public_bounds);
                    checker.layouts.opaque_return(sig.definition, arguments, hidden)
                };
                if opaque != hidden { wrap_opaque_returns(&mut body, opaque); }
                resolved_opaque = Some(opaque);
            }
            let expired = checker.expire_visible()?;
            if !expired.is_empty() { body.push(Stmt::Expire(expired)); }
            if let Some(waiting) = &mut waiting { waiting.named(checker.calls.iter().map(|c| c.definition).chain(checker.observed.take())); }
            entry.extend(body);
            let body = entry;
            effects.last_mut().expect("pushed above").sites = std::mem::take(&mut checker.sites);
            functions.push(Function {
                const_fn: f.const_fn,
                definition: sig.definition,
                type_parameters: reached::type_parameters(sig), outputs: reached::outputs(sig), scalar_premises: sizes::premises(sig),
                calls: checker.calls,
                contract,
                name: f.name.clone(),
                checked_nodes: checker.nodes,
                params: sig.params.clone(),
                result: resolved_opaque.unwrap_or(sig.result),
                locals: checker.locals,
                local_names: checker.local_names,
                body: body.into(),
                addressed: checker.addressed,
                checks: checker.checks,
                element_limits: checker.element_limits, layout_arms: checker.layout_arms,
                steps: checker.steps,
                overwrites: checker.overwrites,
                call_spans: checker.call_spans,
                span: (f.span.start, f.span.end),
                required: false,
                unchecked: false,
                nopanic: f.nopanic.clone(),
                module: f.module,
                pure: f.pure,
                suspends: f.suspends,
            });
            Ok(())
        };
        let timing = crate::compiler::loan_time::on().then(|| (std::time::Instant::now(), crate::compiler::loan_time::spent()));
        let outcome = if first.is_none() { one() } else {
            // After a refusal, state another function left may not hold: a panic ends the list.
            let hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(one));
            std::panic::set_hook(hook);
            match caught { Ok(outcome) => outcome, Err(_) => break }
        };
        layouts.formation_module(None);
        if let Some(hidden) = recursive_seed {
            effects.truncate(effects_before);
            assertion_sites = opaque_assertions.expect("opaque body checkpoint");
            recursive_seeds.insert(slot, hidden);
            opaque_first.push_front((slot, declaration));
            continue;
        }
        if let Err(refusal) = &outcome
            && refusal.message == OPAQUE_RETURN_PENDING
            && let Some(assertions) = opaque_assertions
        {
            if deferred >= opaque_first.len() {
                return Err(Diagnostic::new("W0401", refusal.span.clone(),
                    "cannot resolve this opaque return: its hidden type depends on an unresolved opaque return"));
            }
            effects.truncate(effects_before);
            assertion_sites = assertions;
            opaque_first.push_back((slot, declaration));
            deferred += 1;
            continue;
        }
        deferred = 0;
        if outcome.is_ok() && let Some(opaque) = resolved_opaque {
            Rc::make_mut(&mut signatures).get_mut(&f.name).expect("checked signature").result = opaque;
        }
        if let Some((started, (loans, spans))) = timing {
            let (now, counted) = crate::compiler::loan_time::spent();
            crate::compiler::loan_time::function(&f.name, (now - loans, counted - spans), started.elapsed().as_nanos() as u64);
        }
        if super::core_emit::recording() { super::core_emit::record_outcome(&f.name, &outcome); }
        if needs_contract.get() && f.name!="main" && f.ensures.is_empty() {
            required.insert(f.name.clone());
        }
        if let Err(mut e) = outcome {
            if e.span == (0..0) && let Some(span) = span { e.span = span; }
            if collecting { super::generators::refused(&f.name, &e); }
            // The same refusal at the same place, made again in another function (a type's
            // invariant outside the clauses' vocabulary is resolved for each function that
            // receives the type), is said once.
            let said = first.as_ref().is_some_and(|f: &Diagnostic| f.span == e.span && f.message == e.message)
                || LATER.with(|later| later.borrow().iter().any(|l| l.span == e.span && l.message == e.message));
            if said {}
            else if first.is_none() { first = Some(e); }
            else { LATER.with(|later| later.borrow_mut().push(e)); }
            // `emit-core` takes every function's verdict, past the twenty a build reports.
            if LATER.with(|later| later.borrow().len()) >= 20 && !super::core_emit::recording() { break; }
        }
    }
    *at = None;
    if let Some(first) = first { return Err(first); }
    if let Some(waiting) = &waiting {
        for (function, facts) in waiting.left(program, &signatures) { functions.push(function); effects.push(facts); }
    }
    if has_opaque_returns || waiting.is_some() {
        // Library bodies are visited in demand order. A complete
        // declaration table assigns dense ids, so each swap places
        // one body and its facts permanently at their destination.
        if effects.len() != functions.len() { return Err(error("missing effect facts for a checked function")); }
        if functions.len() == signatures.len() {
            for slot in 0..functions.len() {
                loop {
                    let dest = functions[slot].definition.0 as usize;
                    if dest == slot { break; }
                    if dest >= functions.len() || functions[dest].definition.0 as usize == dest {
                        return Err(error("inconsistent definition ids in checked functions"));
                    }
                    functions.swap(slot, dest);
                    effects.swap(slot, dest);
                }
            }
        } else {
            // A partial check can leave holes in the declaration order.
            let mut checked = functions.into_iter().zip(effects).collect::<Vec<_>>();
            checked.sort_by_key(|(function, _)| function.definition.0);
            (functions, effects) = checked.into_iter().unzip();
        }
    }
    // Capture before projecting, then rerun cross-function validation even
    // on a hit. Never install a partial, refused or deferred checkpoint.
    if required.is_empty() && let (Some(saved), Some(entry)) = (&mut pending, boundary) {
        saved.tail = Some(Box::new(Tail {
            functions: functions[entry.functions..].to_vec(),
            effects: effects[entry.functions..].to_vec(),
            layouts: layouts.clone(), sites: assertion_sites.clone(), entry,
        }));
    }
    super::invariants::prove_projections(&layouts, &mut functions);
    for (&id,span) in &program.proof_views {
        crate::compiler::scalar_vc::view_projection(&functions,id).map_err(|mut e|{e.span=span.clone();e})?;
    }
    layouts.validate_reference_storage()?;
    if required.is_empty() {
        if let Some(cache) = cache {
            cache.reused = reused;
            if let Some(pending) = pending { cache.saved = Some(Box::new(pending)); }
        } else if let Some(pending) = pending {
            BODY_CHECKPOINT.with_borrow_mut(|saved| *saved = Some(pending));
        }
    }
    Ok(Program { assertion_sites, constants: Default::default(),
        functions,
        main,
        types: layouts,
        effects,
        impls,
        secret_slots,
        main_parameters: crate::compiler::caps::main_grant(program),
    })
}

/// Whose type parameters stand for any type where two impl headers are compared: the
/// associated types an impl's own bounds give, which its header may name.
const ANY: FunctionId = FunctionId(u32::MAX - 1);

/// Whether some type and trait argument list fits both impls' headers. An impl is for a type
/// applied to its own parameters, so two for one type name share them by position, or for one
/// instance, which has none; an impl for every type has the other's type as its one parameter.
fn overlap(layouts: &mut Types, earlier: &Impl, later: &Impl) -> Result<bool> {
    let real = |i: &Impl| i.parameters.iter().take_while(|p| !p.contains('.')).count();
    if earlier.mapped != 0 || later.mapped != 0 ||
        (!earlier.blanket && !later.blanket && (earlier.instance(layouts) || later.instance(layouts))) {
        // Grid<N, 1> and Grid<2, N> meet at Grid<2, 1>. Their
        // parameters are independent even if both are slot zero.
        let separate = |layouts: &mut Types, i: &Impl, offset: usize| -> Result<Vec<Ty>> {
            let args = (0..i.parameters.len()).map(|n| {
                if n < real(i) { Ty::Param { owner: IMPL, index: (n+offset) as u32 } }
                else { Ty::Param { owner: ANY, index: n as u32 } }
            }).collect::<Vec<_>>();
            let mut inputs = Vec::new();
            if !earlier.blanket && !later.blanket { inputs.extend(layouts.impl_arguments(i.this)); }
            inputs.extend_from_slice(&i.arguments);
            inputs.into_iter().map(|t| {
                if offset == 0 && i.parameters.len() == real(i) { Ok(t) }
                else { layouts.substitute(t, IMPL, &args) }
            }).collect()
        };
        let first = separate(layouts, earlier, 0)?;
        let second = separate(layouts, later, real(earlier))?;
        return Ok(first.len() == second.len() && layouts.unifiable(&first, &second, IMPL, real(earlier) + real(later), ANY));
    }
    let one = earlier.instance(layouts) || later.instance(layouts);
    // The type both are for, over the parameters the comparison shares.
    let (count, shared) = match (earlier.blanket, later.blanket) {
        (true, false) => (real(later), later),
        (false, false) if earlier.instance(layouts) => (real(later), later),
        _ => (real(earlier), earlier),
    };
    let read = |layouts: &mut Types, i: &Impl| -> Result<Vec<Ty>> {
        let own = if i.blanket && !shared.blanket { vec![shared.this] } else { (0..real(i)).map(|index| Ty::Param { owner: IMPL, index: index as u32 }).collect::<Vec<_>>() };
        let given: Vec<Ty> = own.into_iter().chain((0..i.parameters.len()).map(|index| Ty::Param { owner: ANY, index: index as u32 })).take(i.parameters.len().max(1)).collect();
        one.then_some(&i.this).into_iter().chain(&i.arguments).map(|t| layouts.substitute(*t, IMPL, &given)).collect()
    };
    let (first, second) = (read(layouts, earlier)?, read(layouts, later)?);
    Ok(first.len() == second.len() && layouts.unifiable(&first, &second, IMPL, count, ANY))
}

/// The first `return` in these statements whose value is not a literal of `record` (a `!Move`
/// result, OWNERSHIP-DESIGN §8, case 3), with where.
fn immovable_return(body: &[a::Statement], record: &str) -> Option<std::ops::Range<usize>> {
    for statement in body {
        let found = match statement {
            a::Statement::Return(Some(value), keyword) => {
                let made = matches!(&value.kind, a::Expression::Call(..));
                if made { None } else { Some(if value.span != (0..0) { value.span.clone() } else { keyword.clone() }) }
            }
            a::Statement::If { yes, no, .. } => immovable_return(yes, record).or_else(|| immovable_return(no, record)),
            a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Using { body, .. } | a::Statement::Block(body) => immovable_return(body, record),
            a::Statement::Match { arms, .. } => arms.iter().find_map(|arm| immovable_return(&arm.body, record)),
            a::Statement::Guard { failure, .. } => immovable_return(&failure.body, record),
            a::Statement::Choose { inner, .. } => immovable_return(std::slice::from_ref(&**inner), record),
            _ => None,
        };
        if found.is_some() { return found; }
    }
    None
}

fn wrap_opaque_returns(body: &mut [Stmt], opaque: Ty) {
    for statement in body {
        match statement {
            Stmt::Return(value, ..) => {
                let hidden = std::mem::replace(value, Expr { ty: Ty::Unit, kind: Value::Unit });
                *value = Expr { ty: opaque, kind: Value::Aggregate(vec![hidden]) };
            }
            Stmt::If(_, yes, no) => {
                wrap_opaque_returns(yes, opaque);
                wrap_opaque_returns(no, opaque);
            }
            Stmt::While(_, body, _) => wrap_opaque_returns(body, opaque),
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    wrap_opaque_returns(&mut arm.body, opaque);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    use crate::compiler::parse;
    use crate::parser::Target;

    #[test]
    fn alternating_edits_after_inferred_constants_restore_only_checked_results() {
        let source = "const fn first(text: &str) -> U8:
    let bytes = text.as_bytes()
    return bytes[0]
const N = first(\"a\")
const M = N + 1

fn before() -> U8:
    return N + 2

fn middle() -> U8:
    return M

fn after() -> U8:
    return M + 3

fn main():
    let a: U8 = before()
    let b: U8 = middle()
    let c: U8 = after()
";
        let mut cache = BodyCache::default();
        let mut check = |text: &str| {
            let program = parse(text).unwrap();
            let fresh = program_for_target(&program, Target::Wasm, None);
            let total = fresh.as_ref().map_or(0, |p| p.functions.len());
            let cached = program_for_target(&program, Target::Wasm, Some(&mut cache)).err();
            assert_eq!(cached, fresh.err());
            (cached, cache.reused(), total)
        };
        let left = source.replace("N + 2", "N + 4");
        let both = left.replace("M + 3", "M + 5");
        let right = source.replace("M + 3", "M + 5");
        for text in [source, &left, &both, &right] {
            assert_eq!(check(text).0, None);
        }
        // The two endpoints are rechecked. The prefix, gap and tail are unchanged.
        let (error, reused, total) = check(source);
        assert_eq!(error, None);
        assert_eq!(reused + 2, total);
        assert!(check(&source.replace("N + 2", "false")).0.is_some());
        assert!(check(&source.replace("N + 1", "false")).0.is_some());
        assert!(check(&source.replace("first(\"a\")", "first(\"\")")).0.is_some());
        assert_eq!(check(&source.replace("first(\"a\")", "first(\"b\")")).0, None);
        assert_eq!(check(source).0, None);
    }

    #[test]
    fn edit_first_helper_rechecks_changed_headers_and_recovers_after_refusal() {
        let source = "fn choose(v: U64) -> U64:
    return v + 1

fn twice(v: U64) -> U64:
    return choose(choose(v))

fn main(out: Console<Write>):
    out.print_int(twice(40))
";
        let mut cache = BodyCache::default();
        let mut check = |text: &str| {
            let input = parse(text).unwrap();
            let fresh = program_for_target(&input, Target::Wasm, None);
            let live = program_for_target(&input, Target::Wasm, Some(&mut cache));
            assert_eq!(fresh.as_ref().err(), live.as_ref().err());
            (live.is_ok(), fresh.ok().map(|p| p.functions.len() - cache.reused()))
        };
        assert!(check(source).0);
        assert!(check(&source.replace("+ 1", "+ 2")).0);
        // Empty prefix, reusable tail. A signature change invalidates the
        // tail even though the source of the two callers stays identical.
        assert_eq!(check(&source.replace("+ 1", "+ 3")), (true, Some(1)));
        let changed = source.replace("choose(v: U64) -> U64", "choose(v: U64) -> Bool")
            .replace("v + 1", "v > 1");
        assert!(!check(&changed).0);
        assert_eq!(check(&source.replace("+ 1", "+ 4")), (true, Some(1)));
    }

    #[test]
    fn exact_entry_edits_reuse_headers_and_still_check_the_body() {
        let source = "fn earlier(v: U64) -> U64:\n    return v\n\nfn main(out: Console<Write>):\n    out.print_int(earlier(7))\n";
        let mut cache = BodyCache::default();
        program_for_target(&parse(source).unwrap(), Target::Wasm, Some(&mut cache)).unwrap();
        let edited = parse(&source.replace("earlier(7)", "earlier(9)")).unwrap();
        let saved = cache.saved.as_ref().unwrap();
        assert!(saved.entry_edit(&prepare(&edited).unwrap(), Target::Wasm).is_some());
        assert!(saved.entry_edit(&prepare(&edited).unwrap(), Target::Linux).is_none());
        let changed = parse(&source.replace("return v", "return 1")).unwrap();
        assert!(saved.entry_edit(&prepare(&changed).unwrap(), Target::Wasm).is_none());
        let bad = parse(&source.replace("earlier(7)", "earlier(false)")).unwrap();
        let fresh = program_for_target(&bad, Target::Wasm, None).err().unwrap();
        assert_eq!(program_for_target(&bad, Target::Wasm, Some(&mut cache)).err(), Some(fresh));
        program_for_target(&edited, Target::Wasm, Some(&mut cache)).unwrap();
    }
}
