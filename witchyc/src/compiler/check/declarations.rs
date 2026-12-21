use super::*;

// Read an impl or function's requirements before forming the receiver
// and result. Scalar equations use the same scoped terms in both.
pub(in crate::compiler) fn requirements(
    layouts: &mut Types,
    definition: FunctionId,
    names: &[String],
    bounds: &[Vec<String>],
    clauses: &[(a::Type, Vec<String>)],
) -> Result<Vec<Predicate>> {
    let mut predicates = Vec::new();
    let require = |predicates: &mut Vec<Predicate>, layouts: &mut Types, receiver: Ty, bounds: &[String], universal: bool| -> Result<()> {
        for bound in bounds {
            if bound == "?Move" { continue; }
            let mut premise = Predicate::read(layouts, definition, names, receiver, bound)?;
            premise.universal = universal;
            predicates.push(premise);
        }
        Ok(())
    };
    for (index, bounds) in bounds.iter().enumerate() {
        require(&mut predicates, layouts, Ty::Param { owner: definition, index: index as u32 }, bounds, bounds.iter().any(|b| b == super::LENT))?;
    }
    let direct = predicates.len();
    for (receiver, bounds) in clauses {
        if let [name] = bounds.as_slice() && name.starts_with("Witchy#Compare#")
            && let a::Type::Named(head, terms) = receiver && head == "Witchy#Operands"
            && let [x, y] = terms.as_slice() {
            let receiver = layouts.ty_in(x, definition, names)?;
            let right = layouts.ty_in(y, definition, names)?;
            predicates.push(Predicate { receiver, arguments: vec![right], name: name.clone(),
                interval: None, universal: false });
            continue;
        }
        let ty = layouts.ty_in(receiver, definition, names)?;
        require(&mut predicates, layouts, ty, bounds, matches!(receiver, a::Type::Borrow { lifetime: Some(l), .. } if l == "'#bound"))?;
    }
    if !predicates.is_empty() { layouts.remember_predicates(definition, &predicates, direct); }
    Ok(predicates)
}

pub(super) fn declarations(
    program: &a::Program,
    at: &mut Option<std::ops::Range<usize>>,
    target: crate::parser::Target,
) -> Result<CheckedDeclarations> {
    for declaration in &program.declarations {
        let name = match declaration {
            a::Declaration::Function(f) => Some(&f.name),
            a::Declaration::Record { name, .. } | a::Declaration::Alias { name, .. } | a::Declaration::Sum { name, .. } => Some(name),
            a::Declaration::Lemma(lemma) => Some(&lemma.name),
            _ => None,
        };
        if name.is_some_and(|name| crate::compiler::semantic_types::reserved_intrinsic_name(name)) {
            return Err(error("Result, Ok, Err, discard, Allocation and Allocator are reserved selected declaration names"));
        }
    }
    let mut layouts = Types::new(program)?;
    let shapes = super::lifetimes::Shapes::of(program, &layouts.interior_names)?;
    layouts.positional = shapes.positional();
    // A brand that holds no authority would be a capability in name only.
    for name in &program.capabilities {
        let ty = layouts.named_record(name).ok_or_else(|| error("capability type missing"))?;
        if !layouts.authority_in(ty, 0) {
            return Err(Diagnostic::new("W0401", 0..0, format!("`{name}` is declared a capability, but what it is made from holds no authority")));
        }
    }
    // A grantable capability is policy data the run hands in: it may hold no authority
    // (granting it can never be a disguised `Net`), and in this first version its fields are
    // numbers and Bools, which the run can give by value.
    // A generator keeps its arguments between steps and can be handed on: it holds no
    // authority, not even a reference to some (docs/wasm-generators.md).
    for (name, at) in &program.generators {
        layouts.generators.insert(name.clone());
        // A generic generator (`gen fn all<G: Brand>`) has no concrete record to look at: its
        // fields are read as written with each type parameter `U64`, which lays out wherever a
        // type parameter may stand. A type argument never holds authority (semantic_types,
        // `argument`), so what could is in the fields themselves. A field that still has no
        // layout is refused, not passed (review: `Wrap<()>` failed to lay out and was let by).
        let declared = program.declarations.iter().find_map(|d| match d { a::Declaration::Record { name: n, generics, fields, .. } if n == name && !generics.is_empty() => Some((generics.clone(), fields.clone())), _ => None });
        if let Some((generics, fields)) = declared {
            fn unit(t: &a::Type, generics: &[String]) -> a::Type {
                match t {
                    a::Type::Named(n, args) if args.is_empty() && generics.contains(n) => a::Type::Named("U64".into(), Vec::new()),
                    a::Type::Named(n, args) => a::Type::Named(n.clone(), args.iter().map(|t| unit(t, generics)).collect()),
                    a::Type::Borrow { mutable, inner, lifetime } => a::Type::Borrow { mutable: *mutable, inner: Box::new(unit(inner, generics)), lifetime: lifetime.clone() },
                    a::Type::Slice(inner) => a::Type::Slice(Box::new(unit(inner, generics))),
                    a::Type::Array { element, length } => a::Type::Array { element: Box::new(unit(element, generics)), length: *length },
                    a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), unit(t, generics))).collect()),
                    a::Type::Union(tags) => a::Type::Union(tags.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| unit(t, generics)))).collect()),
                    a::Type::Unit | a::Type::Lifetime(_) => t.clone(),
                }
            }
            for (_, t) in &fields {
                let concrete = layouts.ty(&unit(t, &generics));
                if concrete.as_ref().map_or(true, |ty| layouts.authority_in(*ty, 0)) {
                    let shown = name.split('@').next().unwrap_or(name);
                    return Err(Diagnostic::new("W0401", at.clone(), format!("the generator type `{shown}` would hold authority: a `gen fn` takes no capability, nor a reference to one")));
                }
            }
            continue;
        }
        let ty = layouts.named_record(name).ok_or_else(|| error("generator type missing"))?;
        if layouts.authority_in(ty, 0) {
            let shown = name.split('@').next().unwrap_or(name);
            return Err(Diagnostic::new("W0401", at.clone(), format!("the generator type `{shown}` would hold authority: a `gen fn` takes no capability, nor a reference to one")));
        }
    }
    for name in &program.grantable {
        let shown = name.split('@').next().unwrap_or(name);
        let refuse = |why: &str| Diagnostic::new("W0401", 0..0, format!("grantable capability `{shown}` {why}"));
        let ty = layouts.named_record(name).ok_or_else(|| error("capability type missing"))?;
        if layouts.authority_in(ty, 0) { return Err(refuse("holds host authority: a grantable capability carries policy data only, and one that wraps authority is built inside the program from an explicit capability")); }
        let fields = program.declarations.iter().find_map(|d| match d { a::Declaration::Record { name: n, fields, .. } if n == name => Some(fields), _ => None }).ok_or_else(|| error("capability type missing"))?;
        if fields.is_empty() || !fields.iter().all(|(_, t)| matches!(t, a::Type::Named(n, args) if args.is_empty() && matches!(n.as_str(), "U64" | "Bool"))) {
            return Err(refuse("has fields the run cannot grant: in this first version each is a U64 or a Bool"));
        }
        layouts.grantable.insert(name.clone());
    }
    let mut opaque_traits = None;
    let mut signatures = BTreeMap::new();
    let mut main = None;
    let mut secret_slots = Vec::new();
    // Each file's function names and sum variants, read once for the type parameter names
    // below (a scan of every declaration for each type parameter was the dearest part).
    let mut named_in_file: Option<(Vec<(u32, &str)>, Vec<(u32, &str)>)> = None;
    // Scan every selected declaration before lowering any function. No proof,
    // contract, predicate or type declaration is silently eliminated.
    for declaration in &program.declarations {
        if matches!(declaration, a::Declaration::Record { .. } | a::Declaration::Alias { .. } | a::Declaration::Sum { .. } | a::Declaration::Lemma(_)) {
            continue;
        }
        let index = signatures.len();
        let a::Declaration::Function(f) = declaration else {
            return Err(error(
                "cannot check obligations for this unresolved declaration",
            ));
        };
        layouts.formation_module(Some(f.module));
        // A refusal of this signature with no place of its own is placed at the function.
        *at = (f.span != (0..0)).then(|| f.span.clone());
        let contracted=!f.requires.is_empty()||!f.ensures.is_empty();
        if contracted&&f.name=="main"{
            return Err(error("function contracts require nongeneric private pure U64 functions"));
        }
        if layouts.has_variant(&f.name) || layouts.has_sum(&f.name) {
            return Err(error("function conflicts with a sum type or variant"));
        }
        if layouts.has_record(&f.name) {
            return Err(error("function conflicts with record constructor"));
        }
        if layouts.has_alias(&f.name) {
            return Err(error("function conflicts with a type alias"));
        }
        if f.name=="main" && !f.generics.is_empty(){return Err(error("main cannot be generic"));}
        // Most signatures have zero to three binders. Keep a tree only
        // for long lists, where a repeated prefix scan would be quadratic.
        let mut type_names = (f.generics.len() > 16).then(BTreeSet::new);
        // A variant of another file's sum does not take a type parameter's name (review of a
        // program: `type Op: E` broke the library's `Result<T, E>`); one of this file's does.
        if !f.generics.is_empty() && named_in_file.is_none() {
            let (mut functions, mut variants) = (Vec::with_capacity(program.declarations.len()), Vec::new());
            for d in &program.declarations {
                match d {
                    a::Declaration::Function(other) => { functions.push((other.module, other.name.as_str())); }
                    a::Declaration::Sum { variants: each, module, .. } => variants.extend(each.iter().map(|(v, _)| (*module, v.as_str()))),
                    _ => {}
                }
            }
            functions.sort_unstable();
            variants.sort_unstable();
            named_in_file = Some((functions, variants));
        }
        let own_variant=|name:&str| named_in_file.as_ref().is_some_and(|(_, variants)| variants.binary_search(&(f.module, name)).is_ok());
        for (position, name) in f.generics.iter().enumerate() {
            let available=layouts.parameter_name_free_of_types(name)&&(!layouts.has_variant(name)||!own_variant(name));
            let duplicate = match &mut type_names {
                Some(seen) => !seen.insert(name),
                None => f.generics[..position].contains(name),
            };
            // A derive's method takes its type parameters from the deriving file (they are the
            // derive's words), so a private type of the recipe's file does not take the name.
            let home=program.derived.iter().find(|d| d.recipe.contains(&f.span.start) && d.recipe_module==f.module && f.name.split('.').next()==Some(d.target.as_str())).map_or(f.module,|d|d.module);
            if (!available&&!program.private.get(name).is_some_and(|file|*file!=home))||name==&f.name||duplicate||f.parameters.iter().any(|(n,_)|n==name)
                // A function of the parameter's own file: another file's `fn T()` does not take the name.
                ||named_in_file.as_ref().is_some_and(|(functions, _)| functions.binary_search(&(f.module, name.as_str())).is_ok()) {
                return Err(error("duplicate or conflicting function type parameter"));
            }
        }
        let definition=FunctionId(index as u32);
        for (i,any) in f.any.iter().enumerate(){if *any{layouts.declare_any(definition,i as u32);}}
        for (i,bounds) in f.bounds.iter().enumerate(){
            // A function value taken by value (`f: fn(U64) -> U64`) may be a closure that
            // captured a reference, held as a view; so is a generic associated type's value,
            // which may borrow what gave it. Work to run once holds none.
            let function=f.generics[i].starts_with("#F")&&!f.any[i]&&!bounds.iter().any(|b|crate::compiler::methods::once_bound(b));
            if bounds.iter().any(|b|b==super::LENT)||function{layouts.declare_borrowed(definition,i as u32);}
            if super::static_bound(bounds){layouts.declare_static(definition,i as u32);}
            if bounds.iter().any(|b|b=="?Move"){layouts.declare_unmoved(definition,i as u32);}
        }
        let mut projections = Vec::with_capacity(f.projections.len());
        for projection in &f.projections {
            projections.push(Associated {
                lengths: projection.lengths.clone(), parameter: projection.parameter, trait_name: projection.trait_name.clone(), name: projection.name.clone(),
                arguments: projection.arguments.iter().map(|t| layouts.ty_in(t, definition, &f.generics)).collect::<Result<_>>()?,
                ty: layouts.ty_in(&projection.ty, definition, &f.generics)?,
            });
        }
        layouts.remember_bounds(definition, &f.generics, &f.bounds, &projections);
        let predicates = requirements(&mut layouts, definition, &f.generics, &f.bounds, &f.predicates)?;
        let opaque_bounds = if let a::Type::Named(marker, bounds) = &f.result && marker == "#OpaqueResult" {
            let traits = opaque_traits.get_or_insert_with(|| {
                program.declarations.iter().filter_map(|declaration| match declaration {
                    a::Declaration::Function(function) if function.required =>
                        function.name.split_once('.').map(|(trait_name, _)| trait_name),
                    _ => None,
                }).chain(program.implements.iter().map(|implementation| implementation.trait_name.as_str()))
                    .collect::<BTreeSet<_>>()
            });
            let mut seen = BTreeSet::new();
            // `+ 'a`: a lifetime the hidden value may borrow at (check/lifetimes.rs `read`).
            let traits_named: Vec<&a::Type> = bounds.iter().filter(|bound| !matches!(bound, a::Type::Lifetime(_))).collect();
            if traits_named.is_empty() { return Err(error("an opaque return names a trait its hidden type implements (`impl Trait + 'a`)")); }
            for bound in traits_named.iter().copied() {
                let a::Type::Named(name, arguments) = bound else {
                    return Err(error("an opaque return bound names a trait"));
                };
                if !traits.contains(name.as_str()) {
                    let shown = name.split('@').next().unwrap_or(name);
                    return Err(error(format!("opaque return bound `{shown}` must name a declared trait")));
                }
                if !seen.insert(bound.render()) {
                    return Err(error(format!("duplicate opaque return bound `{}`", bound.render())));
                }
                let mut associated = BTreeSet::new();
                for argument in arguments {
                    let ty = match argument {
                        a::Type::Named(name, values) if name.starts_with('=') && values.len() == 1 => {
                            if !associated.insert(name) {
                                return Err(error(format!("duplicate binding for associated type `{}`", &name[1..])));
                            }
                            &values[0]
                        }
                        _ => argument,
                    };
                    layouts.ty_in(ty, definition, &f.generics)?;
                }
            }
            if f.required || f.name == "main" {
                return Err(error("this declaration cannot define an opaque return type"));
            }
            traits_named.iter().map(|bound| bound.render()).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let result = if opaque_bounds.is_empty() {
            layouts.ty_in(&f.result, definition, &f.generics)?
        } else {
            // Only used while checking the hidden return expressions. Calls to this
            // signature remain unavailable until its opaque result is resolved.
            Ty::Unit
        };
        let params = if f.name == "main" {
            if result != Ty::Unit {
                if !layouts.result_sum(result).is_some_and(|sum| sum.arms == [Ty::Unit, Ty::U64]) {
                    return Err(error("main returns nothing or `Result<(), U64>`: `Err(code)` ends the run as a failure, with `code` as the exit status when it is 1 to 255 and 1 otherwise"));
                }
            }
            if f.parameters.len() > 12 { return Err(error("main accepts at most twelve distinct capabilities")); }
            let mut requested = Vec::new();
            for (name, source_ty) in &f.parameters {
                let ty = layouts.ty(source_ty)?;
                if target == crate::parser::Target::Wasm && ty == Ty::Host(crate::compiler::host::Host::Stderr) {
                    return Err(error("Stderr requires a native target"));
                }
                let root = matches!(ty, Ty::Host(host) if host.root());
                // A fixed secret is a slot of its own, named by its parameter: two `Secret<Seal>`
                // parameters are two keys, each bound by name (docs/wasm-capabilities.md).
                let slot = matches!(ty, Ty::Host(host) if host.slot_kind().is_some());
                let named_dir = program.test_adapter == Some(f.module) && matches!(ty, Ty::Host(crate::compiler::host::Host::Dir(_)));
                if !(matches!(ty, Ty::Console | Ty::Input | Ty::Allocator) || root) || (!slot && !named_dir && requested.contains(&ty)) {
                    return Err(error("main accepts only distinct Console<Write>, Console<Read>, Allocator, Dir, Dir<Read>, Dir<Write>, File<Read>, File<Write>, Clock, Rand, Env, Args, Net, Listener, Exec and SecretStore parameters, and any number of Secret<Seal>, Secret<Reveal>, Signer, TlsSigner and Mldsa87Signer ones"));
                }
                // A program accepts its own connections: `main` takes the `Listener`, and a
                // `Socket` is what `accept` gives it (docs/decisions.md, "No supervisor").
                if ty == Ty::Host(crate::compiler::host::Host::Socket) {
                    return Err(error("main does not take a Socket: take the `Listener` and accept connections from it, one at a time (`listener.accept_blocking()`) or in a task (`listener.accept()`)"));
                }
                if let Ty::Host(host) = ty && let Some(kind) = host.slot_kind() {
                    // The name reaches the module's slot section and the host's flags: a plain one.
                    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                        return Err(error("a secret parameter of main has a plain name of at most 64 letters, digits and `_`"));
                    }
                    secret_slots.push((name.clone(), kind));
                }
                requested.push(ty);
            }
            // One exchange for each connection the program accepts.
            if requested.contains(&Ty::Host(crate::compiler::host::Host::LocalService))
                && !requested.contains(&Ty::Host(crate::compiler::host::Host::Listener)) {
                return Err(error("a LocalService requires a Listener entry parameter"));
            }
            main = Some(FunctionId(index as u32));
            vec![]
        } else {
            f.parameters
                .iter()
                .map(|(_, t)| {
                    let t = layouts.ty_in(t, definition, &f.generics)?;
                    // A task is stepped through `&mut`: it holds no authority to swap or replace.
                    if let Ty::Borrow { mutable: true, pointee } = t
                        && matches!(pointee.ty(), Ty::Console | Ty::Input | Ty::Allocator | Ty::Host(_))
                        && pointee.ty() != Ty::Host(crate::compiler::host::Host::Task)
                    {
                        return Err(error("mutable Console/Allocator/Dir/File references are unsupported"));
                    }
                    // The receiver of a trait's method for the unit type is the one unit
                    // parameter: `impl Discard for ()`, `fn discard(self: ())`.
                    if t == Ty::Unit && !f.name.starts_with("().") {
                        Err(error("unit parameters are unsupported"))
                    } else {
                        Ok(t)
                    }
                })
                .collect::<Result<Vec<_>>>()?
        };
        // A `!Move` value is never passed by value (OWNERSHIP-DESIGN §8, case 3): a parameter takes
        // it lent. One is returned only as made in the caller's place (`return Waiter(...)`), which
        // a type parameter's value cannot be.
        if layouts.any_immovable() {
            for ((name, written), t) in f.parameters.iter().zip(&params) {
                if layouts.immovable_type(*t) {
                    let shown = written.render();
                    if f.name.rsplit_once('.').is_some_and(|(_, method)| method == "discard") {
                        return Err(error(format!("`{shown}` is `!Move`, so it is disposed of in place: its `discard` takes it lent, `fn discard(self: &mut {shown})`, and the fields are disposed of after it")));
                    }
                    return Err(error(format!("the parameter `{name}` takes a `{shown}` by value, and `{shown}` is `!Move`: it stays where it was made; take it lent (`{name}: &{shown}` or `&mut {shown}`)")));
                }
            }
            if matches!(result, Ty::Param { .. }) && layouts.immovable_type(result) {
                return Err(error(format!("`{}` returns a value of a `?Move` type parameter: a `!Move` value is returned only as made in the caller's place (`return Waiter(...)`), which generic code cannot write", f.name.split('@').next().unwrap_or(&f.name))));
            }
        }
        for (index, default) in f.defaults.iter().enumerate() {
            if let Some(d) = default && matches!(d.kind, a::Expression::SourceSite(_)) && params.get(index) != Some(&Ty::U64) {
                return Err(Diagnostic::new("W0401", d.span.clone(), "a source-site parameter has type U64"));
            }
        }
        // `pure fn`: given no capability, so a call has no effect but its result (or a trap).
        if f.pure {
            if f.name == "main" { return Err(error("`main` is given the program's capabilities; it cannot be `pure`")); }
            // A lent callback (`&fn(...)`) may hold authority its maker gave it.
            if f.generics.iter().zip(&f.any).any(|(g, any)| g.starts_with("#F") && *any) {
                return Err(error("a `pure fn` takes no lent callback (`&fn(...)`): it may hold authority, and calling it would have an effect"));
            }
            // Nor a function value handed over (`F: Any + fn(...)`), which may too.
            if f.generics.iter().zip(&f.any).zip(&f.bounds).any(|((g, any), bounds)| !g.starts_with("#F") && *any && bounds.iter().any(|b| crate::compiler::methods::call_bound(b))) {
                return Err(error("a `pure fn` takes no function value handed over (`F: Any + fn(...)`): it may hold authority, and calling it would have an effect"));
            }
            // Nor work to run once (`W: WitchyOnce0<R>`), which may hold authority by value.
            if f.bounds.iter().flatten().any(|bound| crate::compiler::methods::once_bound(bound)) {
                return Err(error("a `pure fn` takes no work to run once (`W: once fn() -> R`): it may hold authority, and running it would have an effect"));
            }
            for ((name, _), ty) in f.parameters.iter().zip(&params) {
                let mut held = std::collections::BTreeSet::new();
                crate::compiler::caps::held(&layouts, *ty, &mut held, &mut Default::default(), 0);
                if let Some(capability) = held.first() {
                    return Err(Diagnostic::new("W0401", 0..0, format!("`{}` is a `pure fn`, but its parameter `{name}` holds {capability}: a pure function is given no capability", f.name)));
                }
            }
        }
        layouts.made_at(&f.span)?;
        let reading = super::lifetimes::read(f, &params, result, &shapes, &layouts)?;
        let keeps = kept_parameters(f, &params)?;
        let record=contracted&&crate::compiler::record_contract::eligible(definition,f.generics.len(),&params,result,&layouts);
        let memory=contracted&&{let plain=layouts.plain(result)?;crate::compiler::memory_contract::eligible(definition,f.generics.len(),&params,plain,&layouts)};
        // A proof over numbers follows a record that holds references as a function with no contract
        // does. The memory and record proofs take one of `&`s: what it points at stays as it is while
        // it is in use, so a write they do not see can change nothing they know.
        if (record || memory) && (layouts.changing_views(result) || params.iter().any(|t| layouts.changing_views(*t))) {
            return Err(error("a proof about an `Allocation` or a record's buffers follows a record of `&` references, and this one holds a `&mut`, or a reference to what changes through `&`: pass that reference as its own parameter"));
        }
        // Only the memory proof knows what a returned `&mut` reference lets its holder change.
        // A slot claimed from a pool or an arena's chunks given `&` is the exception (an
        // arena's `alloc`): with no parameter lent `&mut`, the reference can only be a claimed
        // slot, which no proof follows (scalar_vc/tokens.rs).
        let claims = params.iter().any(|t| matches!(t, Ty::Borrow { mutable: false, .. }) && layouts.holds_pool(*t))
            && !params.iter().any(|t| layouts.lends_unique(*t));
        if contracted && !memory && layouts.lends_unique(result) && !claims {
            return Err(error("a function with a contract returns a `&mut` reference only when its proof is about an Allocation"));
        }
        // Any other contract, generic or not, is a claim about numbers (`scalar_vc`).
        // A method call is resolved by the receiver's type, after labels and defaults are put in
        // place, so a method's default could never be used.
        let has_defaults = f.defaults.iter().any(Option::is_some);
        if has_defaults && f.name.contains('.') {
            return Err(error("a method's parameters have no defaults yet: only a function called by its name fills them"));
        }
        if signatures
            .insert(
                f.name.clone(),
                Signature {
                    associated_value: if f.name.contains(".#const#") {
                        match f.body.first() {
                            Some(a::Statement::Return(Some(e),_)) => match &e.kind {
                                a::Expression::Integer(n) => Some(AssociatedValue::Literal(*n)),
                                a::Expression::Bool(b) => Some(AssociatedValue::Literal(u64::from(*b))),
                                a::Expression::Call(c, args) if args.is_empty()
                                    && let a::Expression::Field(root, key) = &c.kind && key == "#const#VALUE"
                                    && let a::Expression::Name(n) = &root.kind =>
                                    f.generics.iter().position(|p| p == n)
                                        .filter(|&slot| crate::parser::const_generics::scalar_bound(&f.bounds[slot]).is_some())
                                        .map(AssociatedValue::Parameter),
                                _ => None,
                            },
                            _ => None,
                        }
                    } else { None },
                    predicates,
                    definition,
                    generics: f.generics.clone(),
                    inherited: f.inherited,
                    any: f.any.clone(),
                    bounds: f.bounds.clone(),
                    contracted,
                    requires: !f.requires.is_empty(),
                    params,
                    result,
                    opaque_bounds,
                    module: f.module,
                    public: f.public,
                    sealed: f.sealed,
                    home: program.derived.iter().find(|d| d.recipe.contains(&f.span.start) && d.recipe_module == f.module && f.name.split('.').next() == Some(d.target.as_str())).map_or(f.module, |d| d.module),
                    at: f.span.start,
                    names: f.parameters.iter().map(|(n, _)| n.clone()).collect(),
                    defaults: if has_defaults { f.defaults.clone() } else { Vec::new() },
                    view: f.parameters.iter().map_while(|(n, t)| n.strip_prefix("self#").map(|field| (field.to_string(), matches!(t, a::Type::Borrow { mutable: true, .. })))).collect(),
                    reading,
                    keeps,
                    pure: f.pure,
                    shape: super::Shape::of(f),
                    projections,
                    required: f.required,
                },
            )
            .is_some()
        {
            return Err(error("duplicate function"));
        }
    }
    *at = None;
    layouts.validate_reference_storage()?;
    super::lifetimes::conforms(program, &signatures, &shapes, &layouts)?;
    layouts.formation_module(None);
    Ok(CheckedDeclarations { layouts, signatures, main, secret_slots })
}
