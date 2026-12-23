//! Match borrowed interfaces after application of defaults. A key
//! identifies a dispatch table. It cannot discharge the conditions
//! for forming any alias on the way to that table.
use super::super::{
    a::{DefaultScope, ViewUse, view_suffix},
    defaults,
    synonyms::Synonyms,
};
use super::{Diagnostic, Type, mentions_self};
use std::collections::{BTreeMap, BTreeSet};

/// Each completed key has an ordered set of spellings for each
/// requested permission. The arm order depends only on the key.
pub(super) type Names = BTreeMap<String, BTreeMap<bool, BTreeSet<String>>>;

pub(super) fn key(aliases: &Synonyms, args: &[Type]) -> Option<String> {
    view_suffix(&aliases.fixed(args)?, &[]).ok()
}

fn equation(ty: &Type) -> bool {
    matches!(ty, Type::Named(n, args) if n.starts_with('=') && args.len() == 1)
}

pub(super) fn requested(
    aliases: &Synonyms,
    uses: Vec<ViewUse>,
    inputs: &[String],
    trailing: &[Type],
    scopes: &mut Vec<DefaultScope>,
) -> Result<Names, Diagnostic> {
    let mut names = Names::new();
    for ViewUse {
        mutable,
        spelling,
        mut arguments,
        span,
        ..
    } in uses
    {
        // Named equations never fill positional slots. An omitted
        // default must give the same result for every hidden Self.
        let supplied = arguments
            .iter()
            .position(equation)
            .unwrap_or(arguments.len());
        let Some(omitted) = inputs.len().checked_sub(supplied) else {
            continue;
        };
        let Some(start) = trailing.len().checked_sub(omitted) else {
            continue;
        };
        if trailing[start..].iter().any(|t| mentions_self(t, &[])) {
            continue;
        }
        let equations = arguments.split_off(supplied);
        defaults::complete(inputs, trailing, &mut arguments, None, &span)?;
        arguments.extend(equations);
        let Some(fixed) = aliases.fixed(&arguments) else {
            continue;
        };
        let Ok(full) = view_suffix(&fixed, &[]) else {
            continue;
        };
        let alternate = full != spelling;
        let requested = names.entry(full).or_default().entry(mutable).or_default();
        if alternate {
            requested.insert(spelling);
        }
        // Even an unused argument of an alias can be ill-formed.
        // Check changed terms in the module where the view occurs.
        // A named equation carries its type under a label.
        let terms: Vec<_> = arguments
            .into_iter()
            .zip(fixed)
            .filter(|(written, value)| written != value)
            .map(|(ty, _)| match ty {
                Type::Named(n, mut args) if n.starts_with('=') && args.len() == 1 => args.remove(0),
                _ => ty,
            })
            .collect();
        if !terms.is_empty() {
            scopes.push(DefaultScope {
                names: vec![],
                terms,
                span,
            });
        }
    }
    Ok(names)
}
