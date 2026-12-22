//! Complete the premises for one receiver. A node is one resolved trait
//! and its substituted inputs. Multiple edges to it can supply different
//! outputs. Keep all the equations, even on paths that reach a known node.
use super::{a::Type, bound_name, constants, defaults, for_type, refuse, refused, Diagnostic, Trait};
use std::collections::BTreeMap;
use std::ops::Range;
use super::synonyms::Keep;

struct Node<'a> {
    name: &'a str,
    declaration: &'a Trait,
    inputs: Vec<Type>,
    parents: Vec<usize>,
    slot: usize,
    outputs: Vec<(String, Type)>,
}

impl Node<'_> {
    fn shown(&self) -> String {
        defaults::shown(&Type::Named(self.name.into(), self.inputs.clone()))
    }
}

struct Closure<'a> {
    receiver: &'a Type,
    traits: &'a super::Traits,
    at: &'a Range<usize>,
    nodes: Vec<Node<'a>>,
    equations: Vec<(usize, String, Type)>,
    // Retain the order of first occurrence. A generated supertrait
    // witness relies on the requested trait being first.
    written: Vec<String>,
}

impl<'a> Closure<'a> {
    fn add(&mut self, bound: &str, scope: Option<&BTreeMap<String, Type>>) -> Result<Option<usize>, Diagnostic> {
        let Some((name, declaration)) = self.traits.get_key_value(bound_name(bound)) else {
            // Includes markers for predicates on associated constants.
            self.written.push(bound.to_owned());
            return Ok(None);
        };
        let (mut inputs, mut equations) = if bound.contains('<') {
            let (_, args, outputs) = crate::parser::parse_bound(bound).map_err(|e| Diagnostic::new("W0401", self.at.clone(), e.message))?;
            (args, outputs)
        } else { (Vec::new(), Vec::new()) };
        if let Some(scope) = scope {
            for ty in inputs.iter_mut().chain(equations.iter_mut().map(|(_, ty)| ty)) {
                *ty = for_type(ty, scope);
            }
        }
        defaults::complete(&declaration.generics, &declaration.type_defaults, &mut inputs, Some(self.receiver), self.at)?;
        if declaration.alias {
            if inputs.len() != declaration.generics.len() {
                return Err(refused(self.at, format!("wrong number of arguments for trait alias `{bound}`")));
            }
            if !equations.is_empty() {
                return Err(refuse(self.at, "bind associated types in the trait alias definition or a where clause"));
            }
        }
        for (i, (output, _)) in equations.iter().enumerate() {
            if equations[..i].iter().any(|(key, _)| key == output) {
                return Err(refused(self.at, format!("a bound binds each associated type once: `{output}` is bound twice in `{bound}`")));
            }
        }
        let index = if let Some(i) = self.nodes.iter_mut().position(|n|
            n.name == name && self.traits.synonyms.combine(&mut n.inputs, &inputs)) {
            i
        } else {
            if self.nodes.len() >= 4096 { return Err(refuse(self.at, "trait expansion exceeds 4096 bounds")); }
            let i = self.nodes.len();
            let slot = self.written.len();
            self.written.push(String::new());
            self.nodes.push(Node { name, declaration, inputs, parents: Vec::new(), slot, outputs: Vec::new() });
            i
        };
        self.equations.extend(equations.into_iter().map(|(name, ty)| (index, name, ty)));
        Ok(Some(index))
    }

    fn expand(&mut self) -> Result<(), Diagnostic> {
        let mut i = 0;
        while i < self.nodes.len() {
            let node = &self.nodes[i];
            let declaration = node.declaration;
            if !declaration.supers.is_empty() && node.inputs.len() == declaration.generics.len() {
                let mut scope = BTreeMap::from([("Self".to_owned(), self.receiver.clone())]);
                scope.extend(declaration.generics.iter().cloned().zip(node.inputs.iter().cloned()));
                for parent in &declaration.supers {
                    if let Some(j) = self.add(parent, Some(&scope))? {
                        self.nodes[i].parents.push(j);
                    }
                }
            }
            i += 1;
        }
        Ok(())
    }

    // An explicit binding on the declaring trait is already qualified.
    // For an inherited item search only the ancestors of this application.
    fn owner(&self, origin: usize, output: &str) -> Result<usize, Diagnostic> {
        let declares = |i: usize| self.nodes[i].declaration.outputs.iter().any(|o| o.name == output);
        let node = &self.nodes[origin];
        if declares(origin) { return Ok(origin); }
        let mut seen = vec![false; self.nodes.len()];
        let mut pending = node.parents.clone();
        let mut choices: Vec<usize> = Vec::new();
        while let Some(i) = pending.pop() {
            if std::mem::replace(&mut seen[i], true) { continue; }
            if declares(i) && !choices.iter().any(|&j| self.nodes[i].name == self.nodes[j].name &&
                self.traits.synonyms.same_inputs(&self.nodes[i].inputs, &self.nodes[j].inputs)) {
                choices.push(i);
            }
            pending.extend(&self.nodes[i].parents);
        }
        match choices.as_slice() {
            [one] => Ok(*one),
            [] => {
                let shown = node.name.split('@').next().unwrap_or(node.name);
                Err(refused(self.at, format!("`{shown}` has no associated type `{output}`: a bound binds the types its trait declares with `type Name`")))
            }
            _ => {
                let root = self.receiver.render();
                let mut candidates: Vec<_> = choices.iter().map(|&i| format!("({root} as {}).{output}", self.nodes[i].shown())).collect();
                candidates.sort();
                Err(refused(self.at, format!("ambiguous inherited associated type `{output}` in `{}`: bind the declaring trait for {}", node.shown(), candidates.join(" or "))))
            }
        }
    }

    fn finish(mut self) -> Result<Vec<String>, Diagnostic> {
        for (origin, output, value) in std::mem::take(&mut self.equations) {
            let owner = self.owner(origin, &output)?;
            let node = &mut self.nodes[owner];
            if let Some((_, prior)) = node.outputs.iter_mut().find(|(name, _)| *name == output) {
                match self.traits.synonyms.keep(prior, &value) {
                    Some(Keep::Right) => *prior = value,
                    Some(Keep::Left) => {}
                    Some(Keep::Both) => {
                        // Neither spelling carries the other's obligations.
                        // Leave the second one visible to formation too.
                        let mut args = node.inputs.clone();
                        args.push(Type::Named(format!("={output}"), vec![value]));
                        let extra = Type::Named(node.name.to_owned(), args).render();
                        if !self.written.contains(&extra) { self.written.push(extra); }
                    }
                    None => return Err(refused(self.at, format!("conflicting bindings for `({} as {}).{}`", self.receiver.render(), node.shown(), output))),
                }
            } else {
                node.outputs.push((output, value));
            }
        }
        for mut node in self.nodes {
            // Expansion can erase a type argument. Keep the application
            // until its arguments have been passed on to formation.
            if node.declaration.alias && node.declaration.constraints.is_empty() && node.inputs.is_empty() { continue; }
            node.outputs.sort_by(|a, b| a.0.cmp(&b.0));
            node.inputs.extend(node.outputs.into_iter().map(|(key, ty)| Type::Named(format!("={key}"), vec![ty])));
            let applied = Type::Named(node.name.into(), node.inputs).render();
            self.written[node.slot] = if node.declaration.alias { format!("{}{applied}", constants::ALIAS) } else { applied };
        }
        self.written.retain(|b| !b.is_empty());
        Ok(self.written)
    }
}

pub(super) fn widen_on(receiver: &Type, bounds: &mut Vec<String>, traits: &super::Traits, at: &Range<usize>) -> Result<(), Diagnostic> {
    if !bounds.iter().any(|b| traits.get(bound_name(b)).is_some_and(|t|
        !t.supers.is_empty() || !t.type_defaults.is_empty() || b.contains(" = "))) { return Ok(()); }
    let mut closure = Closure { receiver, traits, at, nodes: Vec::new(), equations: Vec::new(), written: Vec::with_capacity(bounds.len()) };
    for bound in bounds.iter() { closure.add(bound, None)?; }
    closure.expand()?;
    *bounds = closure.finish()?;
    Ok(())
}

/// Compare contracts in the implementation's scope. Only the arguments
/// of a trait can expand as type aliases. The head itself is resolved
/// and a constant predicate or other internal marker stays indivisible.
fn fact(text: &str, traits: &super::Traits) -> Result<Type, Diagnostic> {
    if !text.contains('<') || !traits.contains_key(bound_name(text)) {
        return Ok(Type::Named(text.into(), Vec::new()));
    }
    let (name, mut inputs, outputs) = crate::parser::parse_bound(text)?;
    inputs.extend(outputs.into_iter().map(|(key, ty)| Type::Named(format!("={key}"), vec![ty])));
    Ok(Type::Named(name, inputs))
}

// Both directions use the signature as the source of evidence. In
// particular a bounded alias in an impl cannot silently introduce a
// formation requirement when its spelling is replaced by the signature.
fn same_conjunction<T>(expected: &[T], actual: &[T], matches: impl Fn(&T, &T) -> bool) -> bool {
    expected.iter().all(|x| actual.iter().any(|y| matches(x, y)))
        && actual.iter().all(|y| expected.iter().any(|x| matches(x, y)))
}

pub(super) fn same_bounds(expected: &[String], actual: &[String], traits: &super::Traits) -> Result<bool, Diagnostic> {
    if expected == actual { return Ok(true); }
    let terms = |bounds: &[String]| bounds.iter().map(|b| fact(b, traits)).collect::<Result<Vec<_>, _>>();
    Ok(same_conjunction(&terms(expected)?, &terms(actual)?, |x, y| traits.synonyms.covers(x, y)))
}

pub(super) fn same_predicates(
    expected: &mut Vec<(Type, Vec<String>)>,
    actual: &mut Vec<(Type, Vec<String>)>,
    traits: &super::Traits,
    at: &Range<usize>,
) -> Result<bool, Diagnostic> {
    fn terms<'a>(clauses: &'a mut Vec<(Type, Vec<String>)>, traits: &super::Traits, at: &Range<usize>)
        -> Result<Vec<(&'a Type, Type)>, Diagnostic> {
        let mut additional = Vec::new();
        for (receiver, bounds) in clauses.iter_mut() {
            if !bounds.first().is_some_and(|s| s.starts_with("#test:") || s.starts_with("#range:") || s.starts_with("Witchy#Compare#")) {
                widen_on(receiver, bounds, traits, at)?;
                if bounds.iter().any(|b| b.starts_with(constants::ALIAS)) {
                    constants::attach(receiver, bounds, &mut additional, at, traits)?;
                }
            }
        }
        clauses.extend(additional);
        let mut terms = Vec::new();
        for (receiver, bounds) in clauses {
            for bound in bounds { terms.push((&*receiver, fact(bound, traits)?)); }
        }
        Ok(terms)
    }
    let required = terms(expected, traits, at)?;
    let given = terms(actual, traits, at)?;
    Ok(same_conjunction(&required, &given, |(x, a), (y, b)|
        traits.synonyms.keep(x, y) == Some(Keep::Left) && traits.synonyms.covers(a, b)))
}
