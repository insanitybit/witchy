//! Give all producers of a named opaque alias one nominal identity.
//! The layout seed is only a proposed representation. Each producer is
//! checked by the ordinary opaque body path before any client may run.
use super::{Diagnostic, a, refuse, refused};

pub(super) fn prepare(
    program: &mut a::Program,
    traits: &super::BTreeMap<String, super::Trait>,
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
            if !is_alias(&f.result) || f.module != module || f.required || f.parameters.iter().any(|(_, t)| is_alias(t))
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
                    !n.contains('.') || !f.projections.iter().any(|p| {
                        matches!(&p.ty, a::Type::Named(witness, args) if witness == n && args.is_empty())
                    })
                })
                || args.len() != parameters.len()
                || !args.iter().zip(&f.generics).all(|(arg, n)| *arg == a::Type::Named(n.clone(), vec![]))
            {
                return Err(refuse(&f.span, "an opaque producer must capture exactly the alias parameters in order"));
            }
            producers.push((index, regions.to_vec(), parameters.iter().cloned().zip(args.iter().cloned()).collect()));
            // Only a closed constructor or an explicit result type can
            // supply the initial layout. Never pick by proof success.
            let Some(a::Statement::Return(Some(value), _) | a::Statement::Expr(value)) = f.body.last() else {
                continue;
            };
            let a::Expression::Call(callee, _) = &value.kind else { continue };
            let a::Expression::Name(head) = &callee.kind else { continue };
            let ty = program.declarations.iter().find_map(|d| match d {
                a::Declaration::Record { name, generics, .. }
                    if name == head && (generics.is_empty() || generics.len() == parameters.len()) =>
                {
                    Some(a::Type::Named(
                        name.clone(),
                        parameters.iter().take(generics.len()).map(|n| a::Type::Named(n.clone(), vec![])).collect(),
                    ))
                }
                a::Declaration::Function(g)
                    if g.name == *head
                        && g.generics.is_empty()
                        && !is_alias(&g.result)
                        && !matches!(&g.result, a::Type::Named(marker, _) if marker.starts_with('#')) =>
                {
                    Some(g.result.clone())
                }
                _ => None,
            });
            if let Some(ty) = ty {
                if seed.as_ref().is_some_and(|prior| *prior != ty) {
                    return Err(refused(&f.span, format!("producers of `{name}` disagree on its hidden type")));
                }
                seed = Some(ty);
            }
        }
        let Some(seed) = seed else {
            return Err(refuse(
                &span,
                "an opaque alias needs a producer returning a concrete constructor or a function with a concrete result",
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
            super::widen_opaque(&mut f.result, traits, &f.span)?;
        }
        let a::Declaration::Alias { ty, .. } = &mut program.declarations[slot] else { unreachable!() };
        *ty = a::Type::Named("#OpaqueAlias".into(), parts);
    }
    Ok(())
}

fn captures(bounds: &[a::Type]) -> Vec<String> {
    bounds.iter().filter_map(|b| if let a::Type::Lifetime(l) = b { Some(l.clone()) } else { None }).collect()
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

/// A static trait method with an opaque result introduces an unspellable
/// associated output. Each implementation supplies a distinct opaque alias.
/// This shares the usual projection, output witness, and impl checks.
pub(super) fn lower(program: &mut a::Program) -> Result<bool, Diagnostic> {
    let mut named = false;
    let mut associated = false;
    let mut required = std::collections::BTreeMap::new();
    for d in &mut program.declarations {
        let a::Declaration::Trait { name, methods, outputs, defaults, .. } = d else {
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
            if !method.generics.is_empty() || defaults.contains(&method.name) {
                return Err(refuse(
                    at,
                    "an opaque trait result currently needs a required method without method type parameters",
                ));
            }
            let item = format!("#return#{}", method.name);
            required.insert((name.clone(), method.name.clone()), (item.clone(), bounds.clone()));
            outputs.push(a::AssociatedType {
                parameters: Vec::new(),
                name: item.clone(),
                default: None,
                any: true,
                lifetimes: captures(bounds),
                bounds: bounds.iter().filter(|b| !matches!(b, a::Type::Lifetime(_))).map(a::Type::render).collect(),
                span: at.clone(),
            });
            method.result = application(format!("Self.{item}"), bounds, &[]);
        }
    }
    if !associated && required.is_empty() {
        return Ok(named);
    }
    let mut aliases = Vec::new();
    for d in &mut program.declarations {
        let a::Declaration::Impl { implements: Some(head), generics, methods, outputs, .. } = d else { continue };
        for (method, at) in methods.iter_mut() {
            let a::Type::Named(marker, bounds) = &method.result else { continue };
            if marker != "#OpaqueResult" {
                continue;
            }
            let Some((item, expected)) = required.get(&(head.clone(), method.name.clone())) else { continue };
            if expected != bounds {
                return Err(refuse(at, "an opaque method must expose exactly its trait's bounds"));
            }
            let ty = application(format!("#Opaque{}", at.start), bounds, generics);
            outputs.push((item.clone(), method.result.clone(), at.clone()));
            method.result = ty;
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
