//! Evaluate constants on the same checked, specialized logical bodies as target code.
//! A source initializer is a private, zero-argument function. Only a successful
//! evaluation supplies a typed target value. No evaluator handles cross that boundary.
use super::{
    instances,
    logical_body::*,
    logical_place::{Place, Projection},
    logical_visit::Visit,
    operations::BoxOp,
    semantic_types::Types,
};
use crate::{
    ast,
    diagnostic::Diagnostic,
    image::{Image, Writer},
    parser::Target,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    sync::Arc,
};

mod cost;
mod data;
mod diagnostics;
mod memory;
mod numbers;
mod run;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message: impl Into<std::borrow::Cow<'static, str>>) -> Diagnostic {
    Diagnostic::new("W0401", 0..0, message)
}

/// A closed size guard. Use the ordinary checked scalar evaluator at
/// each operation. A runtime condition that could trap stays in place.
pub(super) fn closed_guard(e: &Expr) -> Option<bool> {
    fn number(e: &Expr) -> Option<u64> {
        match &e.kind {
            Value::U64(n) => Some(*n),
            Value::Bool(b) => Some(u64::from(*b)),
            Value::Binary(_, op @ (Binary::Add | Binary::Sub | Binary::Mul |
                Binary::Eq | Binary::Ne | Binary::Lt | Binary::Le | Binary::Gt | Binary::Ge), a, b) => {
                let Data::Number(n) = numbers::binary(*op, number(a)?, number(b)?, e.ty).ok()? else { return None };
                Some(n)
            }
            _ => None,
        }
    }
    if e.ty != Ty::Bool { return None; }
    number(e).map(|n| n != 0)
}

pub(super) fn constant(name: &str) -> Option<&str> {
    name.strip_prefix("#constant")?
        .split_once('_')
        .map(|(_, name)| name)
}

/// Only the descriptor of a frozen object is copied at a use.
pub(super) fn nodes(e: &Expr) -> usize {
    match &e.kind {
        Value::Aggregate(fields) | Value::Signed(_, fields) => {
            1 + fields.iter().map(nodes).sum::<usize>()
        }
        Value::Sum { payload, .. } => 1 + nodes(payload),
        _ => 1,
    }
}

pub(super) fn check_element(types: &Types, ty: Ty) -> Result<()> {
    data::storable(types, ty)
}

/// Static eligibility follows resolved calls, including operations that this
/// particular input won't execute. For a trait call, inspect its selected impl.
#[derive(Default)]
struct Reach {
    calls: Vec<(usize, (u32, u32))>,
    unsupported: Option<&'static str>,
}

impl Visit for Reach {
    fn call(&mut self, c: &InstanceCall, _: bool) {
        self.calls
            .push((c.instance.unwrap_or(c.definition.0) as usize, c.at));
        for arg in &c.args {
            self.expr(arg);
        }
    }
    fn operation(&mut self, e: &Expr) {
        use Value::*;
        let why = match &e.kind {
            StaticStr(_)
            | Frozen(_)
            | Unit
            | U64(_)
            | Bool(_)
            | Call(_)
            | Compile(..)
            | ReadPlace(_)
            | EntryAllocator
            | TryAlloc { .. }
            | EmptyAlloc { .. }
            | Storage { .. }
            | Move { .. }
            | Extract { .. }
            | Discard(_)
            | Address(_)
            | Stored(..)
            | Aggregate(_)
            | Sum { .. }
            | Repeat(..)
            | Retag(..)
            | Project(..)
            | Index(..)
            | SliceOf(..)
            | Deref(..)
            | Part(..)
            | SliceWhole(..)
            | SliceLen(_)
            | SliceAt(..)
            | SliceIndex(..)
            | SliceReadLe64(..)
            | SlicePart(..)
            | SliceWithin(..)
            | SliceCopy(..)
            | Widen(_)
            | ProofUtf8(_)
            | Signed(..)
            | Float(..)
            | Not(_)
            | Binary(..)
            | Exchange(..)
            | BoxOp(super::operations::BoxOp::TryGrow, ..) => return,
            Bits(_, super::operations::Bits::Packed(_), _) => "packed operations",
            Bits(..) => return,
            BoxOp(..) => "pointer, token or box operation",
            _ => "host, console or task operation",
        };
        self.unsupported.get_or_insert(why);
    }
}

impl Reach {
    fn inspect(f: &Function) -> Result<Self> {
        let mut reach = Self::default();
        reach.block(&f.body);
        if let Some(why) = reach.unsupported {
            let name = constant(&f.name).unwrap_or(&f.name);
            return Err(Diagnostic::new(
                "W0401",
                f.span.0..f.span.1,
                format!("{why} is unavailable during constant evaluation in `{name}`"),
            ));
        }
        Ok(reach)
    }
}

fn permitted(f: &Function, (start, end): (u32, u32)) -> Result<()> {
    if !f.const_fn && !f.derived && constant(&f.name).is_none() {
        return Err(Diagnostic::new(
            "W0401",
            start as usize..end as usize,
            format!(
                "constant evaluation requires a const fn, but `{}` is a runtime function",
                f.name
            ),
        ));
    }
    Ok(())
}

fn dependencies(
    root: usize,
    functions: &[&Function],
    calls: &mut [Option<Reach>],
) -> Result<BTreeSet<usize>> {
    let mut todo = vec![root];
    let mut seen = BTreeSet::new();
    let mut parents = std::collections::BTreeMap::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        if calls[id].is_none() {
            calls[id] = Some(Reach::inspect(functions[id])?);
        }
        for &(callee, site) in &calls[id].as_ref().unwrap().calls {
            let next = functions[callee];
            permitted(next, site)?;
            if callee == root
                && let Some(name) = constant(&next.name)
            {
                let mut chain = vec![name];
                let mut at = id;
                while at != root {
                    let step = &functions[at].name;
                    chain.push(constant(step).unwrap_or(step));
                    at = parents[&at];
                }
                chain.push(name);
                chain.reverse();
                return Err(Diagnostic::new(
                    "W0401",
                    site.0 as usize..site.1 as usize,
                    format!("cyclic constant initializer through {}", chain.join(" -> ")),
                ));
            }
            if !seen.contains(&callee) {
                parents.entry(callee).or_insert(id);
                todo.push(callee);
            }
        }
    }
    Ok(seen)
}

// Exact same-build keys. Never share handles or skip checking the current
// program. Evict oldest entries under both a size and an entry count limit.
struct Cached {
    key: Vec<u8>,
    result: Expr,
    charge: usize,
    cost: cost::Cost,
}
// A process can serve multiple requests. Share the bounded cache and allow
// one private interpreter heap at a time. No process state enters a result.
static EVALUATIONS: std::sync::Mutex<Vec<Cached>> = std::sync::Mutex::new(Vec::new());
thread_local! {
    #[cfg(test)]
    static FAIL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    #[cfg(test)]
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn evaluate(
    syntax: &ast::Program,
    program: &mut Program,
    target: Target,
    source: Option<&str>,
) -> Result<()> {
    evaluate_with_cache(syntax, program, target, source, &EVALUATIONS)
}

fn evaluate_with_cache(
    syntax: &ast::Program,
    program: &mut Program,
    target: Target,
    source: Option<&str>,
    cache: &std::sync::Mutex<Vec<Cached>>,
) -> Result<()> {
    // Standard library methods are certified when a user selects them. The
    // common path with no user const code needs no additional instance plan.
    let is_root = |f: &Function| {
        constant(&f.name).is_some()
            || (f.const_fn && !syntax.packages.get(f.module as usize).is_some_and(|p| p.1))
    };
    // A leaf (including a generated scalar discard) has no call graph to
    // specialize. Check its operations directly. Even an uninstantiated user
    // generic must validate direct calls. Check trait requirements on selection.
    let mut specialize = false;
    for f in program.functions.iter().filter(|f| is_root(f)) {
        if constant(&f.name).is_some() {
            specialize = true;
        } else if !specialize || !f.type_parameters.is_empty() {
            for (id, site) in Reach::inspect(f)?.calls {
                specialize |= f.type_parameters.is_empty();
                let callee = &program.functions[id];
                if !callee.required {
                    permitted(callee, site)?;
                }
            }
        }
    }
    if !specialize {
        return Ok(());
    }
    let mut entries = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut plan = instances::prepare(program.clone())?;
    let functions = plan
        .instances
        .iter()
        .chain(&plan.unreached)
        .map(|i| &i.function)
        .collect::<Vec<_>>();
    let mut calls = (0..functions.len()).map(|_| None).collect::<Vec<_>>();
    let mut initializers = Vec::new();
    for (root, &f) in functions.iter().enumerate() {
        // A generic body can also have purely runtime instances. For
        // example, Vec<String>.discard selects a runtime String.discard.
        // Check the selected implementation only on paths reached from a
        // concrete const declaration, including its untaken branches.
        if is_root(f)
            && program.functions[f.definition.0 as usize]
                .type_parameters
                .is_empty()
        {
            let selected = dependencies(root, &functions, &mut calls)?;
            if let Some(name) = constant(&f.name) {
                initializers.push((root, f, name, selected));
            }
        }
    }
    if initializers.is_empty() {
        return Ok(());
    }
    let mut layouts = Writer::default();
    target.encode(&mut layouts);
    crate::parser::debug_build().encode(&mut layouts);
    plan.types.library_key(&mut layouts);
    // A dependency has a strictly smaller transitive closure. Cycles were
    // rejected above. Read its finished value from a new private machine.
    initializers.sort_by_key(|(_, _, _, selected)| selected.len());
    let mut ready = BTreeMap::new();
    let mut retained = 0;
    for (root, f, name, selected) in initializers {
        data::publishable(&plan.types, f.result, 0).map_err(|mut e| {
            e.span = f.span.0..f.span.1;
            e
        })?;
        let mut key = Writer::comparison();
        key.extend_from_slice(&layouts);
        root.encode(&mut key);
        for id in selected {
            id.encode(&mut key);
            functions[id].encode(&mut key);
        }
        let reusable = !key.invalid && !layouts.invalid && key.len() < 2 * 1024 * 1024;
        #[cfg(test)]
        let reusable = reusable && FAIL_AFTER.get().is_none();
        let cached = if reusable {
            entries
                .iter()
                .find(|entry| entry.key.as_slice() == key.as_slice())
        } else {
            None
        };
        let result = if let Some(entry) = cached {
            entry.cost.check()?;
            entry.result.clone()
        } else {
            let mut machine = Machine::new(name, &functions, &plan.types, target, &ready);
            let result = machine.run(root, f.result).map_err(|mut e| {
                if let Some(offset) = machine.diagnostic_offset {
                    e.span = source
                        .and_then(|text| diagnostics::input_byte(text, syntax, f, &e.span, offset))
                        .unwrap_or(f.span.0..f.span.1);
                } else if e.span == (0..0) {
                    e.span = f.span.0..f.span.1;
                }
                e.message = format!("while evaluating constant `{name}`: {}", e.message).into();
                e
            })?;
            let charge = key.len() + cost::size(&result);
            if reusable && charge <= 4 * 1024 * 1024 {
                while entries.len() >= 16
                    || entries.iter().map(|e| e.charge).sum::<usize>() + charge > 8 * 1024 * 1024
                {
                    entries.remove(0);
                }
                entries.push(Cached {
                    key: key.bytes(),
                    result: result.clone(),
                    charge,
                    cost: machine.cost,
                });
            }
            result
        };
        retained += cost::size(&result);
        if retained > 32 * 1024 * 1024 {
            return Err(Diagnostic::new(
                "W0401",
                f.span.0..f.span.1,
                format!("constant `{name}` exceeds the program's 32 MiB static result limit"),
            ));
        }
        ready.insert(f.definition.0, result);
    }

    program.constants.extend(ready);
    Ok(())
}

const DEPTH: usize = 64;

#[derive(Clone)]
enum Data {
    Vacant,
    Unit,
    Grant,
    Number(u64),
    Fields(Rc<Vec<Data>>),
    Arm(u8, Rc<Data>),
    Owner(usize),
    Ref(Address),
    Slice(View, usize, usize),
}

impl Data {
    fn number(&self) -> Result<u64> {
        match self {
            Self::Number(n) => Ok(*n),
            _ => Err(error("expected a scalar during constant evaluation")),
        }
    }
    fn index(&self) -> Result<usize> {
        self.number()?
            .try_into()
            .map_err(|_| error("static index is too large"))
    }
    fn field(&self, i: usize) -> Result<&Self> {
        if let Self::Fields(values) = self
            && let Some(v) = values.get(i)
        {
            return Ok(v);
        }
        Err(error("invalid constant field or array index"))
    }
    fn arm(tag: u8, payload: Self) -> Self {
        Self::Arm(tag, Rc::new(payload))
    }
    fn view(self) -> Result<(View, usize, usize)> {
        if let Self::Slice(v, start, len) = self {
            Ok((v, start, len))
        } else {
            Err(error("expected a slice in constant evaluation"))
        }
    }
}

#[derive(Clone)]
enum View {
    Text(Arc<str>),
    Array(Address),
    Buffer(usize),
    Frozen(Arc<Frozen>, Rc<data::Format>),
}

#[derive(Clone)]
struct Address {
    root: Root,
    fields: Vec<usize>,
}
#[derive(Clone)]
enum Root {
    Local(usize, u64),
    Cell(usize, usize),
    Immutable(Rc<Data>),
}

struct Allocation {
    elements: Vec<Data>,
    bytes: usize,
    element: Ty,
    /// Owned by a value that was frozen: only read from then on, and never released.
    frozen: bool,
    /// Cells before this one are known to hold values, so that a slice of them is not looked
    /// over again each time one is made.
    full: usize,
}

struct Machine<'a> {
    name: &'a str,
    functions: &'a [&'a Function],
    types: &'a Types,
    constants: &'a BTreeMap<u32, Expr>,
    layouts: HashMap<Ty, Rc<data::Layout>>,
    formats: HashMap<Ty, Rc<data::Format>>,
    target: Target,
    locals: Vec<(u64, Data)>,
    base: usize,
    depth: usize,
    generation: u64,
    heap: Vec<Option<Allocation>>,
    live_bytes: usize,
    live_cells: usize,
    cost: cost::Cost,
    diagnostic_offset: Option<u64>,
    /// The published form of each frozen allocation, so that an object reached twice is one.
    sealed: HashMap<usize, Arc<Frozen>>,
    /// What an earlier constant's object is here, by its address, which `constants` keeps.
    imported: HashMap<(*const Frozen, Ty), usize>,
    #[cfg(test)]
    fail_after: Option<usize>,
}

impl<'a> Machine<'a> {
    fn new(
        name: &'a str,
        functions: &'a [&'a Function],
        types: &'a Types,
        target: Target,
        constants: &'a BTreeMap<u32, Expr>,
    ) -> Self {
        Self {
            name,
            functions,
            types,
            constants,
            layouts: Default::default(),
            formats: Default::default(),
            target,
            locals: vec![],
            base: 0,
            depth: 0,
            generation: 0,
            heap: vec![],
            live_bytes: 0,
            live_cells: 0,
            cost: cost::Cost::default(),
            diagnostic_offset: None,
            sealed: Default::default(),
            imported: Default::default(),
            #[cfg(test)]
            fail_after: FAIL_AFTER.get(),
        }
    }
    fn charge(&mut self, n: usize) -> Result<()> {
        self.cost.charge(n)
    }
    fn run(&mut self, root: usize, ty: Ty) -> Result<Expr> {
        let result = self.call(root, vec![])?;
        if self.heap.iter().flatten().any(|held| !held.frozen) {
            return Err(error(
                "constant evaluation left a live allocation, discard or freeze its owner",
            ));
        }
        self.publish(result, ty)
    }
}
