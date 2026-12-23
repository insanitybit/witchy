//! Give all producers of a named opaque alias one nominal identity.
//! The layout seed is only a proposed representation. Each producer is
//! checked by the ordinary opaque body path before any client may run.
use super::{Diagnostic, a, refuse};

mod layout;

const DEFAULT: &str = "#OpaqueDefault#";

pub(super) fn prepare(
    program: &mut a::Program,
    traits: &super::Traits,
) -> Result<(), Diagnostic> {
    let aliases = program
        .declarations
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            let a::Declaration::Alias { name, generics, lifetimes, ty: a::Type::Named(marker, bounds) } = d else {
                return None;
            };
            (marker == "#OpaqueResult").then(|| (i, name.clone(), generics.clone(), lifetimes.clone(), bounds.clone()))
        })
        .collect::<Vec<_>>();
    for (slot, name, parameters, lifetimes, bounds) in aliases {
        let (module, at) = program.type_homes.get(&name).copied().unwrap_or_default();
        let span = at..at + name.len();
        if bounds.iter().any(|b| !matches!(b, a::Type::Lifetime(_)) && b.names_lifetime()) {
            return Err(refuse(&span, "give a named opaque alias explicit lifetime captures after its trait bounds"));
        }
        let is_alias = |ty: &a::Type| matches!(ty, a::Type::Named(n, _) if *n == name);
        let mut producers = Vec::new();
        let mut seed = None;
        for (index, d) in program.declarations.iter().enumerate() {
            let a::Declaration::Function(f) = d else { continue };
            if !is_alias(&f.result)
                || f.module != module
                || f.required
                || name.strip_prefix(DEFAULT).is_some_and(|producer| producer != f.name)
                || f.parameters.iter().any(|(_, t)| is_alias(t))
            {
                continue;
            }
            let a::Type::Named(_, args) = &f.result else { unreachable!() };
            let Some((regions, args)) = args.split_at_checked(lifetimes.len()) else {
                return Err(refuse(&f.span, "name each captured lifetime on the opaque result"));
            };
            if !regions.iter().all(|r| matches!(r, a::Type::Lifetime(l) if f.lifetimes.names.contains(l))) {
                return Err(refuse(&f.span, "name each captured lifetime on the opaque result"));
            }
            // Projection witnesses follow the declared inputs. They are
            // determined by the inputs and do not bind new alias arguments.
            if f.generics.len() < parameters.len()
                || f.generics[parameters.len()..].iter().any(|n| {
                    !n.contains('.')
                        || !f
                            .projections
                            .iter()
                            .any(|p| matches!(&p.ty, a::Type::Named(witness, args) if witness == n && args.is_empty()))
                })
                || args.len() != parameters.len()
                || !args.iter().zip(&f.generics).all(|(arg, n)| *arg == a::Type::Named(n.clone(), vec![]))
            {
                return Err(refuse(&f.span, "an opaque producer must capture exactly the alias parameters in order"));
            }
            if producers.is_empty()
                && name.starts_with("#Opaque")
                && f.bounds[..parameters.len()]
                    .iter()
                    .any(|bs| crate::parser::const_generics::scalar_bound(bs).is_some())
            {
                // Unlike a source alias the private family never passed
                // through the parser's collection of const binders. Keep
                // the producer's scalar kinds for layout and formation.
                let mut bounds = vec![Vec::new(); parameters.len()];
                for (output, bs) in bounds.iter_mut().zip(&f.bounds) {
                    if let Some(kind) = crate::parser::const_generics::scalar_bound(bs) {
                        output.push(format!("Witchy#Const{kind}"));
                    }
                }
                program.data_bounds.push(a::DataBounds {
                    name: name.clone(),
                    arity: parameters.len(),
                    parameters: parameters.clone(),
                    any: f.any[..parameters.len()].to_vec(),
                    bounds,
                    type_defaults: Vec::new(),
                    projections: Vec::new(),
                    predicates: Vec::new(),
                    span: span.clone(),
                });
            }
            producers.push((index, regions.to_vec(), parameters.iter().cloned().zip(args.iter().cloned()).collect()));
            if seed.is_none() {
                seed = layout::candidate(program, f, &parameters, &name);
            }
        }
        let Some(seed) = seed else {
            return Err(refuse(
                &span,
                "an opaque alias needs a producer with a known result representation in its defining module",
            ));
        };
        // Keep the alias declaration in place. Layout reads the seed and
        // producer names. Loan checking reads only the public capture list.
        let mut parts = vec![seed, a::Type::Named("#OpaqueResult".into(), bounds.clone())];
        for (i, regions, names) in producers {
            let a::Declaration::Function(f) = &mut program.declarations[i] else { unreachable!() };
            parts.push(a::Type::Named(f.name.clone(), Vec::new()));
            let mut exposed = bounds.clone();
            for bound in &mut exposed {
                if let a::Type::Lifetime(l) = bound {
                    let index = lifetimes
                        .iter()
                        .position(|n| n == l)
                        .ok_or_else(|| refuse(&span, "undeclared opaque capture"))?;
                    *bound = regions[index].clone();
                }
            }
            f.result = super::for_type(&a::Type::Named("#OpaqueResult".into(), exposed), &names);
            super::widen_opaque(f, traits)?;
        }
        let a::Declaration::Alias { ty, .. } = &mut program.declarations[slot] else { unreachable!() };
        *ty = a::Type::Named("#OpaqueAlias".into(), parts);
    }
    Ok(())
}

fn captures(bounds: &[a::Type]) -> Vec<String> {
    bounds.iter().filter_map(|b| if let a::Type::Lifetime(l) = b { Some(l.clone()) } else { None }).collect()
}

fn parameters(f: &a::Function) -> Vec<(String, a::FamilyKind)> {
    f.generics
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let kind = match crate::parser::const_generics::scalar_bound(&f.bounds[i]) {
                Some("U64") => a::FamilyKind::Length,
                Some("Bool") => a::FamilyKind::Flag,
                _ if f.any[i] => a::FamilyKind::Any,
                _ => a::FamilyKind::Copy,
            };
            (name.clone(), kind)
        })
        .collect()
}

fn application(name: String, bounds: &[a::Type], parameters: &[String]) -> a::Type {
    a::Type::Named(
        name,
        captures(bounds)
            .into_iter()
            .map(a::Type::Lifetime)
            .chain(parameters.iter().map(|n| a::Type::Named(n.clone(), Vec::new())))
            .collect(),
    )
}

struct Required {
    item: String,
    bounds: Vec<a::Type>,
    inputs: Vec<String>,
    defaults: Vec<a::Type>,
    parameters: Vec<String>,
    regions: Vec<String>,
}

/// A static trait method with an opaque result introduces an unspellable
/// associated output. Each implementation supplies a distinct opaque alias.
/// This shares the usual projection, output witness, and impl checks.
pub(super) fn lower(program: &mut a::Program) -> Result<bool, Diagnostic> {
    let mut named = false;
    let mut associated = false;
    let mut required = std::collections::BTreeMap::new();
    let mut provided = std::collections::BTreeMap::new();
    for d in &mut program.declarations {
        let a::Declaration::Trait { name, generics, type_defaults, methods, outputs, defaults, .. } = d else {
            match d {
                a::Declaration::Alias { ty: a::Type::Named(marker, _), .. } => named |= marker == "#OpaqueResult",
                a::Declaration::Impl { outputs, .. } => {
                    associated |=
                        outputs.iter().any(|(_, ty, _)| matches!(ty, a::Type::Named(m, _) if m == "#OpaqueResult"))
                }
                _ => {}
            }
            continue;
        };
        for (method, at) in methods {
            let a::Type::Named(marker, bounds) = &method.result else { continue };
            if marker != "#OpaqueResult" {
                continue;
            }
            let item = format!("#return#{}", method.name);
            required.insert(
                (name.clone(), method.name.clone()),
                Required {
                    item: item.clone(),
                    bounds: bounds.clone(),
                    inputs: generics.clone(),
                    defaults: type_defaults.clone(),
                    parameters: method.generics.clone(),
                    regions: method.lifetimes.names.clone(),
                },
            );
            let default = if defaults.contains(&method.name) {
                // One representation per substitution of the checked
                // default body. Only implementations that inherit the
                // method get this equation.
                let key = crate::parser::default_function(name, &method.name);
                let alias = format!("{DEFAULT}{key}");
                let mut params = vec!["Self".into()];
                params.extend(generics.iter().chain(&method.generics).cloned());
                provided.insert(key, (alias.clone(), at.start));
                Some(application(alias, bounds, &params))
            } else {
                None
            };
            outputs.push(a::AssociatedType {
                parameters: parameters(method),
                name: item.clone(),
                default,
                any: true,
                lifetimes: captures(bounds),
                bounds: bounds.iter().filter(|b| !matches!(b, a::Type::Lifetime(_))).map(a::Type::render).collect(),
                span: at.clone(),
            });
            method.result = application(format!("Self.{item}"), bounds, &method.generics);
        }
    }
    if !associated && required.is_empty() {
        return Ok(named);
    }
    let mut aliases = Vec::new();
    if !provided.is_empty() {
        for d in &mut program.declarations {
            let a::Declaration::Function(f) = d else { continue };
            let Some((name, at)) = provided.remove(&f.name) else { continue };
            let a::Type::Named(_, bounds) = &f.result else {
                return Err(refuse(&f.span, "missing opaque default result"));
            };
            let alias = application(name.clone(), bounds, &f.generics);
            program.type_homes.insert(name.clone(), (f.module, at));
            aliases.push(a::Declaration::Alias {
                name,
                lifetimes: captures(bounds),
                generics: f.generics.clone(),
                ty: std::mem::replace(&mut f.result, alias),
            });
        }
        if let Some((_, at)) = provided.into_values().next() {
            return Err(refuse(&(at..at), "missing opaque default body"));
        }
    }
    for d in &mut program.declarations {
        let a::Declaration::Impl {
            implements: Some(head), target, trait_arguments, generics, methods, outputs, output_lifetimes, ..
        } = d
        else {
            continue;
        };
        for (method, at) in methods.iter_mut() {
            let a::Type::Named(marker, bounds) = &method.result else { continue };
            if marker != "#OpaqueResult" {
                continue;
            }
            let Some(sig) = required.get(&(head.clone(), method.name.clone())) else { continue };
            let mut names = super::BTreeMap::from([("Self".to_string(), target.clone())]);
            super::defaults::complete(&sig.inputs, &sig.defaults, trait_arguments, Some(target), at)?;
            names.extend(sig.inputs.iter().cloned().zip(trait_arguments.iter().cloned()));
            for (old, new) in sig.parameters.iter().zip(&method.generics) {
                names.insert(old.clone(), a::Type::Named(new.clone(), Vec::new()));
            }
            // Lifetime captures are positional binders, like the type
            // parameters. Do not erase them when comparing results.
            let aligns = |wanted: &a::Type, given: &a::Type| {
                if let a::Type::Lifetime(l) = wanted
                    && let Some(index) = sig.regions.iter().position(|name| name == l)
                {
                    return matches!(given, a::Type::Lifetime(actual)
                        if Some(actual) == method.lifetimes.names.get(index));
                }
                super::for_type(wanted, &names) == *given
            };
            if sig.bounds.len() != bounds.len() || !sig.bounds.iter().zip(bounds).all(|(b, g)| aligns(b, g)) {
                return Err(refuse(at, "an opaque method must expose exactly its trait's bounds"));
            }
            let name = format!("#Opaque{}", at.start);
            let mut captured = generics.clone();
            captured.extend(method.generics.iter().cloned());
            let alias = application(name.clone(), bounds, &captured);
            let params = parameters(method);
            if params.is_empty() {
                let names = captures(bounds);
                if !names.is_empty() { output_lifetimes.push((sig.item.clone(), names)); }
            }
            outputs.push((sig.item.clone(), a::family_equation(alias.clone(), &[], params), at.clone()));
            program.type_homes.insert(name.clone(), (method.module, at.start));
            aliases.push(a::Declaration::Alias {
                name,
                lifetimes: captures(bounds),
                generics: captured,
                ty: std::mem::replace(&mut method.result, alias),
            });
        }
        for (_, value, at) in outputs {
            let a::Type::Named(marker, bounds) = value else { continue };
            if marker != "#OpaqueResult" {
                continue;
            }
            let name = format!("#Opaque{}", at.start);
            let module = program.starts.partition_point(|first| *first <= at.start).saturating_sub(1) as u32;
            program.type_homes.insert(name.clone(), (module, at.start));
            let alias = application(name.clone(), bounds, generics);
            aliases.push(a::Declaration::Alias {
                name,
                lifetimes: captures(bounds),
                generics: generics.clone(),
                ty: std::mem::replace(value, alias),
            });
        }
    }
    program.declarations.extend(aliases);
    Ok(true)
}
