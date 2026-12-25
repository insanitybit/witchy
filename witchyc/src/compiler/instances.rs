//! Constraint convergence and concrete instance inventory over the ONE checked body.
use super::{logical_body::*, logical_place::{Place,Projection}, semantic_types::Types};
use crate::diagnostic::Diagnostic;
type Result<T> = std::result::Result<T,Diagnostic>;
fn error(message:&'static str)->Diagnostic{Diagnostic::new("W0401",0..0,message)}
#[derive(Clone, Debug)]
pub(super) struct Definition {pub name:String,pub checked_nodes:usize,pub checks:u32}
#[derive(Clone, Debug)]
pub(super) struct Instance {pub definition:FunctionId,pub arguments:Vec<Ty>,pub function:Function}
/// May a worker access the process-wide stream? Include task entries and
/// cleanup calls in the same traversal used to validate worker calls.
#[derive(Clone, Copy, Default)]
pub(super) struct SharedStreams {
    pub input: bool,
    pub output: bool,
    /// Even workers with no console grant can exit and drain stdout.
    pub workers: bool,
}
impl SharedStreams {
    const BOTH: Self = Self { input: true, output: true, workers: true };
}
pub(super) struct Plan {pub definitions:Vec<Definition>,pub instances:Vec<Instance>,pub types:Types,pub main:u32,pub constant_limits:Vec<Ty>,
    pub shared_streams: SharedStreams,
    /// Every emitted input operation is a single byte read.
    pub byte_input_only: bool,
    /// An emitted function moves the clock, as only a package test's may.
    pub sets_clock: bool,
    /// Route calls through the test adapter only in images that use it.
    pub test_directories: bool,
    pub test_streams: bool,
    /// Per method of an impl of a trait with type parameters (`Limit.clamp#1`): the impl's header.
    pub headers:std::collections::BTreeMap<String,String>,
    /// Bodies nothing reaches: not emitted, but held to the limits their types decide (concrete.rs).
    pub unreached:Vec<Instance>}
impl Plan {
    pub(super) fn instance_name(&self, instance: &Instance) -> String {
        // A method of one of a type's impls of a trait: named with the impl, not its number.
        let written = &self.definitions[instance.definition.0 as usize].name;
        let (written, header) = match self.headers.get(written) { Some(header) => (written.rsplit_once('#').map_or(written.as_str(), |(method, _)| method), format!(" ({header})")), 
            // A closure's, which is one impl: its method as written.
            None => (match written.rsplit_once('#') { Some((method, number)) if method.contains('.') && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => method, _ => written.as_str() }, String::new()) };
        let (name, header) = match super::methods::default_name(written) {
            Some(method) => (method, " (default)".to_string()),
            None => (written.split('@').next().unwrap_or("").replace('#', ""), header),
        };
        let args: Vec<_> = instance.arguments.iter().filter_map(|t| self.types.type_name(*t).ok())
            .map(|name| name.split('@').next().unwrap_or("").to_string()).collect();
        if args.is_empty() { format!("{name}{header}") } else { format!("{name}<{}>{header}", args.join(", ")) }
    }
}

// Check recursive substitutions before any fixed point over instantiated
// calls. Effect summaries for a generic method include its arguments. A
// recursive edge that wraps one of them would grow the summary on every pass.
fn check_recursion(functions: &[Function]) -> Result<()> {
    let edges: Vec<Vec<usize>> = functions.iter().map(|f|
        f.calls.iter().map(|e| e.definition.0 as usize).collect()).collect();
    let component = super::call_graph::components(&edges);
    for (i, f) in functions.iter().enumerate() {
        for edge in &f.calls {
            let j = edge.definition.0 as usize;
            if component[j] != component[i] { continue; }
            let callee = &functions[j];
            if f.type_parameters.is_empty() && callee.type_parameters.is_empty() { continue; }
            if edge.substitutions.len() != f.type_parameters.len()
                || edge.substitutions.iter().zip(&f.type_parameters).any(|(a, p)| *a != p.ty)
            {
                let shown = |name: &str| super::methods::default_name(name)
                    .unwrap_or_else(|| name.split('@').next().unwrap_or(name).to_string());
                return Err(Diagnostic::new("W0401", f.span.0..f.span.1, format!(
                    "polymorphic recursion requires identical type substitutions: `{}` reaches `{}` again with other type arguments than its own type parameters",
                    shown(&f.name), shown(&callee.name))));
            }
        }
    }
    Ok(())
}

fn constraints(functions:&mut[Function],types:&mut Types)->Result<()> {
    for f in functions.iter_mut(){let mut unique=vec![];for t in &f.element_limits{if !unique.contains(t){unique.push(*t);}}f.element_limits=unique;if f.element_limits.len()+f.type_parameters.len()>4096{return Err(error("generic constraint state limit"));}}
    // A callee's requirements only grow. Each call edge has already substituted
    // the ones before its cursor. Keep declaration and call order for diagnostics.
    let mut carried: Vec<Vec<usize>> = functions.iter().map(|f| vec![0; f.calls.len()]).collect();
    loop {
        let mut changed = false;
        for (caller, calls) in carried.iter_mut().enumerate() {
            for (call, propagated) in calls.iter_mut().enumerate() {
                let callee = functions[caller].calls[call].definition;
                let end = functions[callee.0 as usize].element_limits.len();
                for requirement in *propagated..end {
                    let ty = functions[callee.0 as usize].element_limits[requirement];
                    let args = &functions[caller].calls[call].substitutions;
                    let ty = types.substitute(ty, callee, args)?;
                    let limits = &mut functions[caller].element_limits;
                    if !limits.contains(&ty) {
                        limits.push(ty);
                        changed = true;
                    }
                }
                *propagated = end;
                let function = &functions[caller];
                if function.element_limits.len() + function.type_parameters.len() > 4096 {
                    return Err(error("generic constraint state limit"));
                }
            }
        }
        if !changed { return Ok(()); }
    }
}
mod movable;
struct Pending {
    definition: FunctionId,
    arguments: Vec<Ty>,
    body: Option<Function>,
    active: bool,
    // Older instance of this definition. Never changes expansion order.
    previous: Option<u32>,
}

// Once effects and call constraints have been checked, registration
// needs only the declaration. A nongeneric definition has one instance,
// including recursive calls and required-but-unreached bodies. Transfer
// its body and proof data instead of cloning the entire checked tree.
// Keep the original signature for opaque dispatch, suspension checking,
// type substitution and recursive references until planning finishes.
fn instance_body(source: &mut Function) -> Function {
    // Specialization writes types and call targets into the body. A
    // generic definition and a session checkpoint must retain the
    // unmodified tree. A unique nongeneric body needs no copy.
    let mut instance = if source.type_parameters.is_empty() {
        take_instance(source)
    } else {
        source.clone()
    };
    std::sync::Arc::make_mut(&mut instance.body);
    instance
}

fn take_instance(source: &mut Function) -> Function {
    use std::mem::take;
    Function {
        const_fn: source.const_fn, derived: source.derived,
        definition: source.definition,
        unchecked: source.unchecked,
        type_parameters: Vec::new(),
        outputs: None,
        scalar_premises: None,
        calls: Vec::new(),
        contract: source.contract.take(),
        name: source.name.clone(),
        checked_nodes: source.checked_nodes,
        checks: source.checks,
        params: source.params.clone(),
        result: source.result,
        locals: take(&mut source.locals),
        local_names: take(&mut source.local_names),
        body: take(&mut source.body),
        addressed: take(&mut source.addressed),
        element_limits: take(&mut source.element_limits),
        layout_arms: take(&mut source.layout_arms),
        required: source.required,
        nopanic: source.nopanic.clone(),
        tailrec: source.tailrec.clone(),
        module: source.module,
        pure: source.pure,
        suspends: source.suspends,
        steps: take(&mut source.steps),
        overwrites: take(&mut source.overwrites),
        call_spans: take(&mut source.call_spans),
        span: source.span,
    }
}
mod cases;
mod views;
mod rows;
// None for an ordinary operand. Otherwise indicate whether the term
// contains a substituted constant, so literal-only tests stay unchanged.
fn constant_operand(e: &Expr, functions: &[Function]) -> Option<bool> {
    match &e.kind {
        Value::U64(_) => Some(false),
        Value::Call(c) if functions[c.definition.0 as usize].name.contains(".#const#") => Some(true),
        Value::Binary(_, Binary::Add | Binary::Sub | Binary::Mul, a, b) =>
            Some(constant_operand(a, functions)? | constant_operand(b, functions)?),
        _ => None,
    }
}

struct Builder {workers:Vec<u32>,functions:Vec<Function>,types:Types,pending:Vec<Pending>,limit:usize,by_name:std::collections::BTreeMap<String,FunctionId>,impls:super::impls::Impls,
    cases: cases::Cases,
    constants: std::collections::BTreeMap<u32, Expr>,
    constant_nodes: usize,
    foreign: bool,
    opens_pool: bool,
    movable: Vec<FunctionId>,
    latest: Vec<Option<u32>>,
    byte_input: bool,
    sets_clock: bool,
    test_directories: bool,
    test_streams: bool,
    other_input: bool,
    /// What `nosuspend` type parameters ask of each instance (effects.rs).
    quiet:super::effects::Quiet}
impl Builder {
    fn require_worker_type(&self, ty: Ty, shared: bool, role: &str) -> Result<()> {
        if let Some((failed, why)) = self.types.worker_refusal(ty, shared) {
            let name = self.types.type_name(failed).unwrap_or_else(|_| format!("{failed:?}"));
            return Err(Diagnostic::new("W0401", 0..0, format!("thread {role} contains `{name}`: {why}")));
        }
        Ok(())
    }

    fn check_thread_entry(&mut self, entry: &Expr) -> Result<()> {
        let Value::Call(call) = &entry.kind else { return Err(error("expected a worker call")); };
        let Some(capture) = call.args.first() else { return Err(error("missing worker input")); };
        self.require_worker_type(capture.ty, false, "capture")?;
        self.require_worker_type(entry.ty, false, "result")?;
        // Only the shipped scoped operations supply another argument.
        // It is a separate parameter, never part of the owned closure.
        match &call.args[1..] {
            [] => {}
            [Expr { ty: Ty::Borrow { mutable, pointee: Pointee::Slice(id) }, .. }] => {
                let element = self.types.slice_element(*id);
                self.require_worker_type(element, !mutable, "slice")?;
                if !self.types.properties(element).copy || self.types.immovable_type(element) {
                    return Err(error("parallel slices require movable, copied elements"));
                }
            }
            _ => return Err(error("only a scoped slice may be lent to a worker")),
        }
        self.workers.push(call.instance.ok_or_else(|| error("unresolved worker entry"))?);
        Ok(())
    }

    // A trusted C declaration says nothing about concurrent access to
    // foreign state. Check specialized callees too, including destructors
    // and task entry points. Programs without workers pay no traversal.
    fn check_worker_calls(&mut self) -> Result<SharedStreams> {
        use super::logical_visit::Visit;
        // Foreign code can introduce threads outside this call graph.
        let mut streams = if self.foreign { SharedStreams::BOTH } else { SharedStreams::default() };
        // A pool starts its native team even before the first submission.
        streams.workers |= self.opens_pool;
        if self.workers.is_empty() { return Ok(streams); }
        streams.workers = true;
        struct Calls<'a> {
            pending: &'a mut Vec<u32>,
            streams: &'a mut SharedStreams,
            foreign: bool,
            box_word: bool,
        }
        impl Visit for Calls<'_> {
            fn operation(&mut self, e: &Expr) {
                use super::operations::BoxOp;
                match &e.kind {
                    Value::Foreign(..) => self.foreign = true,
                    Value::Read(..) | Value::Host(super::host::HostOp::InputBulk, ..) => self.streams.input = true,
                    Value::Print(..) => self.streams.output = true,
                    _ => {}
                }
                self.box_word |= matches!(e.kind, Value::BoxOp(BoxOp::IntoWord | BoxOp::FromWord, ..));
            }
            fn call(&mut self, call: &InstanceCall, _: bool) {
                if let Some(id) = call.instance {
                    self.pending.push(id);
                } else {
                    *self.streams = SharedStreams::BOTH;
                }
                for arg in &call.args { self.expr(arg); }
            }
        }
        let mut seen = vec![false; self.pending.len()];
        while let Some(id) = self.workers.pop() {
            if std::mem::replace(&mut seen[id as usize], true) { continue; }
            let function = self.pending[id as usize].body.as_ref().ok_or_else(|| error("missing worker body"))?;
            let mut calls = Calls { pending: &mut self.workers, streams: &mut streams, foreign: false, box_word: false };
            calls.block(&function.body);
            // A word could otherwise hide a pointer to the caller's local
            // state. Only the library can use its private ownership protocol.
            if calls.box_word && (function.module >= 64 || (self.types.standard_files >> function.module) & 1 == 0) {
                return Err(Diagnostic::new("W0401", function.span.0..function.span.1,
                    "a worker cannot exchange ownership of a box through an unchecked address"));
            }
            if calls.foreign {
                return Err(Diagnostic::new("W0401", function.span.0..function.span.1,
                    "a worker cannot call a trusted extern function without a thread-safety contract"));
            }
        }
        Ok(streams)
    }

    fn validate_arguments(&mut self, definition: FunctionId, arguments: &[Ty]) -> Result<()> {
        if arguments.len()!=self.functions[definition.0 as usize].type_parameters.len(){return Err(error("incomplete concrete type arguments"));}
        let name=&self.functions[definition.0 as usize].name;
        let call_trait=name.strip_prefix("WitchyFn").and_then(|rest|rest.strip_suffix(".call")).is_some_and(|n|n.parse::<usize>().is_ok())
            // Work that is lent something: `WitchyOnce1<&T, R>`'s methods take the reference too.
            ||name.strip_prefix("WitchyOnce").and_then(|rest|rest.split_once('.')).is_some_and(|(n,_)|n.parse::<usize>().is_ok_and(|n|n>0));
        let count=self.functions[definition.0 as usize].type_parameters.len();
        for (at,(parameter,t)) in self.functions[definition.0 as usize].type_parameters.iter().zip(arguments).enumerate(){
            if !self.types.concrete(*t){return Err(error("unbound function type parameter has no concrete layout"));}
            let kind = match parameter.family {
                ParameterFamily::ConstU64 => Some("U64"),
                ParameterFamily::ConstBool => Some("Bool"),
                _ => None,
            };
            if kind != self.types.constant(*t).map(|c| c.kind()) { return Err(error("wrong argument kind at instantiation")); }
            if kind.is_some() { continue; }
            let any=matches!(parameter.family,ParameterFamily::AnyStorage);
            // A `!Move` type for a parameter that says `?Move` (checked where it is called).
            if self.types.immovable_type(*t)&&self.types.unmoved_param(definition,at as u32){continue;}
            // Any type parameter may be given a reference or a value that holds one; one bounded
            // `'static` is given only values that borrow nothing, which the call's loans show
            // (lifetimes.rs `statics`), so a text literal is one. Work to run once that is
            // bounded `'static` holds no reference at all: a task keeps it past every frame.
            // As in check.rs: a function type's parameter, or `Self` of a call trait's `call`.
            if parameter.work{self.types.work_argument(*t,any,self.types.may_borrow(parameter.ty))?;continue;}
            let callable=parameter.name.starts_with("#F")||(call_trait&&at+1<count);
            // As in check.rs: an associated type.
            if !callable&&parameter.name.contains('.'){self.types.associated_argument(*t,any,true)?;continue;}
            let (params,result)=(self.functions[definition.0 as usize].params.clone(),self.functions[definition.0 as usize].result);
            if !callable&&any&&self.types.unsized_str(*t)&&self.types.only_lent(&params,result,definition,at as u32){continue;}
            if !callable&&any&&parameter.calls&&self.types.authority_in(*t,0){self.types.held_call_argument(*t,self.types.may_borrow(parameter.ty))?;continue;}
            if call_trait&&at>0&&at+1<count&&name.starts_with("WitchyFn"){self.types.call_argument(*t,any)?}
            else if callable{self.types.callable_argument(*t,any,self.types.may_borrow(parameter.ty))?}else{self.types.function_argument(*t,any,true)?}
        }
        // A `nosuspend` type parameter is given only a type whose methods never pause, however
        // this instance was reached (through a trait, from code that names no impl).
        if self.quiet.asked(definition){
            let mut program=super::effects::Concrete{functions:&self.functions,types:&mut self.types,impls:&self.impls,by_name:&self.by_name};
            self.quiet.instance(&mut program,definition,arguments)?;
        }
        Ok(())
    }
    fn register(&mut self,definition:FunctionId,arguments:Vec<Ty>)->Result<u32>{
        debug_assert_eq!(self.functions[definition.0 as usize].definition,definition);
        if self.functions[definition.0 as usize].unchecked { return Err(super::check::unchecked_body(&self.functions[definition.0 as usize])); }
        // Brands are erased here (docs/design-brands.md): checking is done, a brand is a type
        // argument only and never a value, and a body generic over one was checked once with it
        // abstract, so every brand shares one instance.
        let arguments:Vec<Ty>=arguments.into_iter().map(|t|self.types.erased_brand(t)).collect::<Result<_>>()?;
        let previous = self.latest[definition.0 as usize];
        let mut candidate = previous;
        while let Some(i) = candidate {
            let entry = &self.pending[i as usize];
            debug_assert_eq!(entry.definition, definition);
            if entry.arguments == arguments {
                return Ok(i);
            }
            candidate = entry.previous;
        }
        if self.pending.len()>=self.limit{return Err(Diagnostic::new("W0403",0..0,"the program needs more than 4096 reachable function instances"));}
        self.validate_arguments(definition, &arguments)?;
        let i = self.pending.len() as u32;
        self.pending.push(Pending { definition, arguments, body: None, active: false, previous });
        self.latest[definition.0 as usize] = Some(i);
        Ok(i)
    }
    fn expand(&mut self,i:u32)->Result<()> {
        if self.pending[i as usize].body.is_some()||self.pending[i as usize].active{return Ok(());}
        let owner=self.pending[i as usize].definition;let args=self.pending[i as usize].arguments.clone();
        let mut f = instance_body(&mut self.functions[owner.0 as usize]);
        // Register active recursion before traversing callees, without cloning another body.
        self.pending[i as usize].active=true;
        for t in &mut f.params{*t=self.types.substitute(*t,owner,&args)?;}f.result=self.types.substitute(f.result,owner,&args)?;
        if let Some(arms) = f.layout_arms.take() {
            self.select_layouts(&mut f, &arms, owner, &args)?;
        }
        for l in &mut f.locals{l.ty=self.types.substitute(l.ty,owner,&args)?;}
        for t in &mut f.element_limits{*t=self.types.substitute(*t,owner,&args)?;}
        let body = std::sync::Arc::get_mut(&mut f.body).expect("private instance body");
        self.block(body, owner, &args)?;
        f.type_parameters.clear();
        f.outputs = None;
        f.scalar_premises = None;
        f.calls.clear();
        self.pending[i as usize].body=Some(f);Ok(())
    }
    // Close just the pure scalar test before demanding the layouts it
    // guards. No user function is called here. A local from a discarded
    // arm keeps its index, with no storage or initialization obligation.
    fn select_layouts(&mut self, f: &mut Function, arms: &[LayoutArm], owner: FunctionId, args: &[Ty]) -> Result<()> {
        let mut end = arms.len();
        while end > 0 {
            end -= 1;
            let arm = &arms[end];
            let mut test = arm.test.clone();
            self.expr(&mut test, owner, args)?;
            let Some(selected) = super::static_eval::closed_guard(&test) else {
                return Err(error("a scalar layout guard did not close"));
            };
            if selected == arm.taken && arm.impossible {
                return Err(error("instance contradicts the declared scalar bounds"));
            }
            if selected != arm.taken {
                for local in &mut f.locals[arm.locals.clone()] {
                    local.ty = Ty::Unit;
                    f.addressed.remove(&local.id);
                }
                // Postorder, last range first. Removing a later range
                // never changes the lower endpoints of an earlier one.
                f.element_limits.drain(arm.limits.clone());
                end = arm.nested_from;
            }
        }
        Ok(())
    }

    // Each instance already owns its body. Keep the boxes, argument lists
    // and nested blocks in place as we resolve their types and call targets.
    // Visit children in the original order so the first refusal and instance
    // numbering remain stable.
    fn close_length(&mut self, n: &mut Extent, owner: FunctionId, args: &[Ty]) -> Result<()> {
        if let Extent::Open(_) = n {
            *n = self.types.sub_extent(*n, owner, args)?;
            if !matches!(n, Extent::Fixed(_)) {
                return Err(Diagnostic::new("W0401", 0..0, "array length still open in a concrete instance"));
            }
        }
        Ok(())
    }

    fn place(&mut self, p: &mut Place, owner: FunctionId, args: &[Ty]) -> Result<()> {
        let original=p.root_ty;
        p.root_ty = self.types.substitute(p.root_ty, owner, args)?;
        if !p.projections.is_empty() && self.has_rows(owner) {
            let mut pair=(original,p.root_ty);
            for step in &mut p.projections {
                match step {
                    Projection::Field{ordinal} => self.field_step(&mut pair,ordinal)?,
                    Projection::Index{..} => {
                        let element = |ty| match self.types.get(ty).map(|a| &a.kind) {
                            Some(super::semantic_types::Kind::Array(t, _)) => Ok(*t),
                            _ => Err(Diagnostic::new("W0401", 0..0, "expected array at an index in a row")),
                        };
                        pair = (element(pair.0)?, element(pair.1)?);
                    }
                }
            }
        }
        p.ty = self.types.substitute(p.ty, owner, args)?;
        for projection in &mut p.projections {
            if let Projection::Index { value, length, .. } = projection {
                self.close_length(length, owner, args)?;
                self.expr(value, owner, args)?;
            }
        }
        Ok(())
    }

    fn buffer(&mut self, id: u32, owner: FunctionId, args: &[Ty]) -> Result<u32> {
        let Ty::Allocation(i) = self.types.substitute(Ty::Allocation(id), owner, args)? else { unreachable!() };
        Ok(i)
    }

    fn operands(&mut self, values: &mut [Expr], owner: FunctionId, args: &[Ty]) -> Result<()> {
        for value in values { self.expr(value, owner, args)?; }
        Ok(())
    }

    fn expr(&mut self, e: &mut Expr, owner: FunctionId, args: &[Ty]) -> Result<()> {
        let original=e.ty;
        e.ty = self.types.substitute(e.ty, owner, args)?;
        if let Value::Repeat(_, n) | Value::Index(_, _, n, _) | Value::SliceOf(_, n)
            | Value::SliceWhole(_, n) = &mut e.kind {
            self.close_length(n, owner, args)?;
        }
        if !args.is_empty() && matches!(e.kind, Value::Retag(..) | Value::Sum{..} | Value::Part(..) | Value::Deref(..) | Value::Project(..))
            && self.has_rows(owner) {
            self.row_expr(original,e,owner,args)?;
        }
        match &mut e.kind {
            Value::ReadPlace(p) | Value::SliceOf(p, _) | Value::Move { place: p, .. }
            | Value::Extract { place: p, .. } => self.place(p, owner, args)?,
            // `&*key` of `key: &Q` with `Q = str`: the reference holds both
            // address and length. Lending it on reads the reference itself.
            Value::Address(p) => {
                self.place(p, owner, args)?;
                if p.pointer && p.projections.is_empty() && matches!(p.ty, Ty::Slice(_))
                    && matches!(e.ty, Ty::Borrow { mutable: false, .. })
                {
                    e.kind = Value::ReadPlace(Place { pointer: false, root_ty: e.ty, ty: e.ty, ..p.clone() });
                }
            }
            Value::Stored(p, value) => {
                self.expr(value, owner, args)?;
                self.place(p, owner, args)?;
            }
            Value::Compile(_, v) | Value::Discard(v) | Value::Sum { payload: v, .. } | Value::Retag(v, _) | Value::Repeat(v, _)
            | Value::Project(v, _) | Value::SliceLen(v) | Value::Deref(v, _) | Value::Part(v, _) | Value::SliceWhole(v, _) | Value::Widen(v) | Value::ProofUtf8(v)
            | Value::Not(v) | Value::TaskStatus(v) | Value::TaskFinish(v) | Value::ThreadJoin(v)
            | Value::Pause(v) => self.expr(v, owner, args)?,
            Value::Aggregate(values) | Value::Float(_, values) | Value::Bits(_, _, values)
            | Value::Signed(_, values) => self.operands(values, owner, args)?,
            Value::BoxOp(op, id, values) => {
                // Minting a position does not name a storage element, nor does a pause's token.
                *id = if matches!(op, super::operations::BoxOp::FreshPosition | super::operations::BoxOp::PauseToken) {
                    0
                } else {
                    self.buffer(*id, owner, args)?
                };
                self.operands(values, owner, args)?;
            }
            Value::Index(a, b, ..) | Value::SliceAt(a, b, _) | Value::SliceIndex(a, b, _)
            | Value::SliceCopy(a, b) | Value::SliceReadLe64(a, b, _) | Value::Binary(_, _, a, b)
            | Value::TaskStep(a, b) => {
                self.expr(a, owner, args)?;
                self.expr(b, owner, args)?;
            }
            // The entry call is planned like any call. Its instance starts the task.
            Value::SlicePart(a, b, c, _) | Value::SliceWithin(a, b, c, _)
            | Value::TaskSpawn { allocator: a, bytes: b, entry: c } => {
                self.expr(a, owner, args)?;
                self.expr(b, owner, args)?;
                self.expr(c, owner, args)?;
            }
            Value::Read(p, run) => {
                self.byte_input |= !*run;
                self.other_input |= *run;
                self.place(p, owner, args)?;
            }
            Value::Host(op, p, values) => {
                self.other_input |= *op == super::host::HostOp::InputBulk;
                self.sets_clock |= *op == super::host::HostOp::ClockSet;
                self.test_directories |= op.test_directory();
                self.test_streams |= op.test_stream();
                if let Some(p) = p { self.place(p, owner, args)?; }
                self.operands(values, owner, args)?;
            }
            Value::Print(p, v, _) => {
                self.place(p, owner, args)?;
                self.expr(v, owner, args)?;
            }
            Value::Exchange(a, b) => {
                self.place(a, owner, args)?;
                self.place(b, owner, args)?;
            }
            Value::ThreadSpawn { target, entry } => {
                self.expr(entry, owner, args)?;
                self.check_thread_entry(entry)?;
                match target {
                    WorkerTarget::Dedicated(grant) => self.expr(grant, owner, args)?,
                    WorkerTarget::Pool(values) => self.operands(values.as_mut_slice(), owner, args)?,
                }
            }
            Value::Worker(op, values) => {
                self.operands(values, owner, args)?;
                // Only the shipped generic wrappers can introduce these
                // witnesses. Their type arguments include the payload even
                // when a channel end has a word-only representation.
                if matches!(op, WorkerOp::Transfer | WorkerOp::Movable) {
                    if args.is_empty() { return Err(error("missing transfer type")); }
                    for &ty in args {
                        self.require_worker_type(ty, false, "transfer")?;
                    }
                    if *op == WorkerOp::Movable { self.movable.push(owner); }
                }
                self.opens_pool |= *op == WorkerOp::Open;
                if *op == WorkerOp::Inline { self.check_thread_entry(&values[0])?; }
            }
            Value::Foreign(_, values) => {
                self.foreign = true;
                self.operands(values, owner, args)?;
            }
            Value::Call(call) => {
                if let Some(constant) = self.constants.get(&call.definition.0) {
                    debug_assert!(call.args.is_empty() && constant.ty == e.ty);
                    self.constant_nodes = self.constant_nodes.checked_sub(super::static_eval::nodes(constant))
                        .ok_or_else(|| error("too many aggregate constant uses, use a frozen slice for large tables"))?;
                    if matches!(&constant.kind, Value::Call(_)) {
                        let mut value = constant.clone();
                        for t in &mut call.substitutions { *t = self.types.substitute(*t, owner, args)?; }
                        self.expr(&mut value, call.definition, &call.substitutions)?;
                        e.kind = value.kind;
                    } else { e.kind = constant.kind.clone(); }
                    return Ok(());
                }
                call.result = self.types.substitute(call.result, owner, args)?;
                self.operands(&mut call.args, owner, args)?;
                // A reference given as a type argument here, or a call written in code that is not generic.
                let gave=args.is_empty()||call.substitutions.iter().any(|t|matches!(t,Ty::Borrow{..})||(matches!(t,Ty::Sum(_))&&self.types.concrete(*t)&&self.types.lends(*t)));
                for ty in &mut call.substitutions {
                    *ty = self.types.substitute(*ty, owner, args)?;
                }
                let mut opaque_result = None;
                if self.functions[call.definition.0 as usize].required {
                    // A trait method: `Self` and the trait's arguments are known now, so the call is
                    // to the method of the impl they name, with that impl's own parameters: the
                    // type's arguments, and the associated types its bounds give.
                    let (trait_name,method)=self.functions[call.definition.0 as usize].name.split_once('.').map(|(t,m)|(t.to_string(),m.to_string())).expect("a trait method name");
                    let this=call.substitutions[0];
                    if let Some(c) = self.types.constant(this) {
                        use super::semantic_types::Constant;
                        if method != "#const#VALUE" || trait_name.strip_prefix("Witchy#Const") != Some(c.kind())
                            || !call.args.is_empty() || call.substitutions.len() != 1 {
                            return Err(error("invalid operation on a scalar argument"));
                        }
                        e.kind = match c {
                            Constant::Number(n) if e.ty == Ty::U64 => Value::U64(*n),
                            Constant::Flag(b) if e.ty == Ty::Bool => Value::Bool(*b),
                            _ => return Err(error("a scalar read needs a closed argument of its declared kind")),
                        };
                        return Ok(());
                    }
                    let inputs=self.impls.inputs(&trait_name).unwrap_or(0);
                    let arguments=call.substitutions.get(1..1+inputs).ok_or_else(||error("a trait method was called with too few type arguments"))?;
                    let Some((found,mut given))=self.impls.select(&mut self.types,&trait_name,this,arguments,None,0)? else { return Err(error("a trait method was called on a type with no implementation")) };
                    // The impl substitutes the receiver, trait inputs and outputs.
                    // The method's own arguments travel with this particular call.
                    given.extend_from_slice(found.method_arguments(&self.functions[call.definition.0 as usize], &call.substitutions[1..])?);
                    let implementation=*self.by_name.get(&found.method(&method)).ok_or_else(||error("a trait method was called on a type with no implementation"))?;
                    self.impls.method_outputs(&mut self.types, &self.functions[implementation.0 as usize], &mut given, None)?;
                    if self.types.opaque_return_parts(this).is_some() {
                        let defining = &self.functions[implementation.0 as usize];
                        let parameters = defining.params.iter().map(|ty| {
                            self.types.substitute(*ty, implementation, &given)
                        }).collect::<Result<Vec<_>>>()?;
                        let result = self.types.substitute(defining.result, implementation, &given)?;
                        if parameters.len() != call.args.len() {
                            return Err(error("opaque trait dispatch argument count mismatch"));
                        }
                        if call.result != result {
                            if !self.types.same_opaque_representation(call.result, result, this) {
                                return Err(error("opaque trait dispatch cannot adapt this result type"));
                            }
                            opaque_result = Some(call.result);
                            call.result = result;
                        }
                        for (operand, parameter) in call.args.iter_mut().zip(parameters) {
                            if operand.ty == parameter { continue; }
                            if !self.types.same_opaque_representation(operand.ty, parameter, this) {
                                return Err(error("opaque trait dispatch argument type mismatch"));
                            }
                            if matches!(operand.kind, Value::Address(_)) {
                                // An address also records which typed place the pointer refers to.
                                // Preserve that projection when stripping an outer wrapper.
                                if let Ok(projected) = self.opaque_argument(operand.clone(), parameter) {
                                    *operand = projected;
                                    continue;
                                }
                            }
                            let public = std::mem::replace(operand, Expr { ty: Ty::Unit, kind: Value::Unit });
                            *operand = Expr { ty: parameter, kind: Value::Widen(Box::new(public)) };
                        }
                    }
                    call.substitutions=given;call.definition=implementation;call.contract_site=None;
                    if method.starts_with("#const#") {
                        let literal=self.constants.get(&implementation.0).ok_or_else(||error("missing selected associated constant"))?;
                        if literal.ty != e.ty || !call.args.is_empty() { return Err(error("associated constant kind mismatch")); }
                        let mut value = literal.clone();
                        if matches!(&value.kind, Value::Call(_)) {
                            self.expr(&mut value, implementation, &call.substitutions)?;
                        }
                        e.kind = value.kind;
                        return Ok(());
                    }
                } else if let Some((declaration, _, _)) =
                    self.types.opaque_return_parts(self.functions[call.definition.0 as usize].result)
                    && declaration == owner
                {
                    // During checking a recursive call may have read the hidden return
                    // directly. The emitted call follows the same ABI as external callers.
                    let published = self.types.substitute(
                        self.functions[call.definition.0 as usize].result,
                        call.definition,
                        &call.substitutions,
                    )?;
                    if published != call.result {
                        if !self.types.same_opaque_representation(published, call.result, published) {
                            return Err(error("recursive opaque return representation mismatch"));
                        }
                        opaque_result = Some(call.result);
                        call.result = published;
                    }
                }
                // A body that cannot be made for these type arguments is refused at the call that gave
                // them; any other refusal of an instance (one a `nosuspend` parameter refuses, a
                // record it would make of a value no record holds), at the nearest call written in
                // code that is not generic. A limit of the whole program has no call.
                let placed=|mut refusal:Diagnostic|{
                    let given=refusal.message==super::semantic_types::REFERENCE_TO_REFERENCE;
                    let here=if given{gave}else{args.is_empty()&&!refusal.message.starts_with("the program needs")};
                    if here&&refusal.span==(0..0){if given||refusal.message.contains(super::effects::NEVER_PAUSES){refusal.code="W0401";}refusal.span=call.at.0 as usize..call.at.1 as usize;}refusal};
                if !call.substitutions.is_empty()
                    && let Some((target, given)) = self.cases.select(&self.types, call.definition, &call.substitutions)
                {
                    self.validate_arguments(call.definition, &call.substitutions).map_err(placed)?;
                    call.definition = target;
                    call.substitutions = given;
                }
                let instance=self.register(call.definition,call.substitutions.clone()).map_err(placed)?;call.instance=Some(instance);
                self.expand(instance).map_err(placed)?;
                // A type this instance made that no value may have, at the call written in code that is not generic.
                if args.is_empty(){self.types.made_at(&(call.at.0 as usize..call.at.1 as usize))?;}
                if let Some(ty) = opaque_result {
                    // The wrapper has the same carriers and storage as its sole field,
                    // so the logical type changes while the emitted value passes through.
                    let value = Expr { ty: call.result, kind: std::mem::replace(&mut e.kind, Value::Unit) };
                    *e = Expr { ty, kind: Value::Widen(Box::new(value)) };
                }
            }
            Value::TryAlloc { allocator, capacity, type_id } => {
                self.expr(allocator, owner, args)?;
                self.expr(capacity, owner, args)?;
                *type_id = self.buffer(*type_id - 1, owner, args)? + 1;
            }
            Value::EmptyAlloc { type_id } => *type_id = self.buffer(*type_id - 1, owner, args)? + 1,
            Value::Storage { receiver, index, value, buffer, .. } => {
                self.expr(receiver, owner, args)?;
                self.expr(index, owner, args)?;
                if let Some(v) = value { self.expr(v, owner, args)?; }
                *buffer = self.buffer(*buffer, owner, args)?;
            }
            // Exhaustive so a new expression or place cannot miss substitution.
            Value::Frozen(_) | Value::StaticStr(_) | Value::Unit | Value::U64(_) | Value::Bool(_)
            | Value::EntryConsole | Value::EntryInput | Value::EntryAllocator | Value::TaskWord
            | Value::InTask | Value::EntryHost(..) | Value::HostArgument(_) => {}
        }
        Ok(())
    }

    fn opaque_argument(&self, mut value: Expr, expected: Ty) -> Result<Expr> {
        while value.ty != expected {
            match value.ty {
                Ty::Borrow { mutable, pointee } => {
                    let Some((_, _, hidden)) = self.types.opaque_return_parts(pointee.ty()) else {
                        return Err(error("opaque trait dispatch argument type mismatch"));
                    };
                    let pointee = Pointee::from_ty(hidden)
                        .ok_or_else(|| error("opaque trait dispatch cannot borrow the hidden value"))?;
                    value.ty = Ty::Borrow { mutable, pointee };
                    // The sole field is at offset zero. For address expressions preserve the
                    // projection as well, so the backend sees the exact addressed place.
                    if let Value::Address(place) = &mut value.kind {
                        place.projections.push(Projection::Field { ordinal: 0 });
                        place.ty = hidden;
                    }
                }
                other => {
                    let Some((_, _, hidden)) = self.types.opaque_return_parts(other) else {
                        return Err(error("opaque trait dispatch argument type mismatch"));
                    };
                    value = Expr { ty: hidden, kind: Value::Project(Box::new(value), 0) };
                }
            }
        }
        Ok(value)
    }

    // Return whether control leaves the block on every path. A static
    // branch becomes just its chosen statements. If they leave, no call
    // in the following suffix is reachable in this instance.
    fn block(&mut self, body: &mut Vec<Stmt>, owner: FunctionId, args: &[Ty]) -> Result<bool> {
        let mut selected = Vec::new();
        let mut end = None;
        for (i, statement) in body.iter_mut().enumerate() {
            let mut leaves = matches!(statement, Stmt::Return(..) | Stmt::Break | Stmt::Continue | Stmt::Trap(_));
            match statement {
                Stmt::Set(_, e) | Stmt::Eval(e) | Stmt::Return(e, ..) => self.expr(e, owner, args)?,
                Stmt::StorePlace(_, p, _, e) | Stmt::Replace(_, p, e) => {
                    self.place(p, owner, args)?;
                    self.expr(e, owner, args)?;
                }
                Stmt::If(condition, yes, no) => {
                    // Recognize a guard before substituting its constant
                    // reads. Avoid evaluating ordinary run-time branches.
                    let associated = match &condition.kind {
                        Value::Call(c) => self.functions[c.definition.0 as usize].name.contains(".#const#"),
                        Value::Binary(_, Binary::Eq | Binary::Ne | Binary::Lt | Binary::Le | Binary::Gt | Binary::Ge, a, b) =>
                            matches!((constant_operand(a, &self.functions), constant_operand(b, &self.functions)),
                                (Some(true), Some(_)) | (Some(_), Some(true))),
                        _ => false,
                    };
                    self.expr(condition, owner, args)?;
                    if associated && let Some(test) = super::static_eval::closed_guard(condition) {
                        let chosen = if test { yes } else { no };
                        leaves = self.block(chosen, owner, args)?;
                        selected.push((i, std::mem::take(chosen)));
                    } else {
                        let left = self.block(yes, owner, args)?;
                        let right = self.block(no, owner, args)?;
                        leaves = left && right;
                    }
                }
                Stmt::While(condition, body, _) => {
                    self.expr(condition, owner, args)?;
                    self.block(body, owner, args)?;
                }
                Stmt::Match { value, arms } => {
                    self.expr(value, owner, args)?;
                    leaves = !arms.is_empty();
                    for arm in arms {
                        arm.payload = self.types.substitute(arm.payload, owner, args)?;
                        leaves &= self.block(&mut arm.body, owner, args)?;
                    }
                }
                Stmt::Break | Stmt::Continue | Stmt::Expire(_) | Stmt::Trap(_) => {}
            }
            if leaves { end = Some(i + 1); break; }
        }
        if let Some(len) = end { body.truncate(len); }
        if !selected.is_empty() { flatten(body, selected); }
        Ok(end.is_some())
    }
}

// Move each statement at most once, including for many consecutive
// static conditions. Keep already-checked expirations and cleanup in order.
fn flatten(body: &mut Vec<Stmt>, selected: Vec<(usize, Vec<Stmt>)>) {
    let count = body.len() - selected.len() + selected.iter().map(|(_, arm)| arm.len()).sum::<usize>();
    let mut out = Vec::with_capacity(count);
    let mut original = std::mem::take(body).into_iter();
    let mut start = 0;
    for (at, mut arm) in selected {
        out.extend(original.by_ref().take(at - start));
        original.next();
        out.append(&mut arm);
        start = at + 1;
    }
    out.extend(original);
    *body = out;
}
/// Shared suspension validation and concrete instance selection for both targets.
pub(super) fn prepare(mut p:Program)->Result<Plan>{
    check_recursion(&p.functions)?;
    let quiet=super::effects::check(&mut p)?;
    plan(p,quiet)
}
fn plan(mut p:Program,quiet:super::effects::Quiet)->Result<Plan>{
    // Selection and type equality have finished. Only this private
    // instance plan needs the layouts hidden by opaque guarantees.
    p.types.reveal_constants();
    constraints(&mut p.functions,&mut p.types)?;
    let trait_methods:Vec<String>=p.functions.iter().filter(|f|f.required).map(|f|f.name.clone()).collect();
    let definitions:Vec<Definition>=p.functions.iter().map(|f|Definition{name:f.name.clone(),checked_nodes:f.checked_nodes,checks:f.checks}).collect();
    let constant_limits=p.functions.iter().flat_map(|f|f.element_limits.iter().copied()).filter(|t|p.types.concrete(*t)).collect();
    let by_name: std::collections::BTreeMap<_,_>=p.functions.iter().map(|f|(f.name.clone(),f.definition)).collect();
    let cases = cases::Cases::collect(&mut p, &by_name)?;
    for f in &p.functions {
        if !f.required && f.name.contains(".#const#") {
            let [Stmt::Return(value,..)] = f.body.as_slice() else { return Err(error("expected one checked associated constant")); };
            // The only open expression admitted here is a compiler
            // scalar read. It closes with the selected impl's inputs.
            if !matches!(value.kind,Value::Bool(_) | Value::U64(_))
                && !matches!(&value.kind, Value::Call(c) if c.args.is_empty() && c.substitutions.len() == 1
                    && matches!(p.functions[c.definition.0 as usize].name.as_str(),
                        "Witchy#ConstU64.#const#VALUE" | "Witchy#ConstBool.#const#VALUE")) {
                return Err(error("expected scalar associated constant"));
            }
            p.constants.insert(f.definition.0,value.clone());
        }
    }
    views::restrict(&mut p);
    let mut b=Builder{cases,constants:p.constants,constant_nodes:1_000_000,latest:vec![None; p.functions.len()],workers:vec![],movable:vec![],foreign:false,opens_pool:false,byte_input:false,sets_clock:false,test_directories:false,test_streams:false,other_input:false,functions:p.functions,types:p.types,pending:vec![],limit:4096,by_name,impls:p.impls,quiet};
    // Initializers were checked on their original bodies, including all
    // proof sites. A published value has no runtime function or ABI limits.
    let nongeneric=b.functions.iter().enumerate()
        .filter(|(_,f)| f.type_parameters.is_empty() && !f.unchecked && !b.constants.contains_key(&f.definition.0))
        .map(|(i,_)|FunctionId(i as u32)).collect::<Vec<_>>();
    // Only what `main` reaches is emitted. Every other nongeneric body is still expanded once, so
    // its layout and storage refusals do not depend on whether something calls it; those
    // instances are then dropped and do not count toward the function limit.
    let main=b.register(p.main,vec![])?;b.expand(main)?;
    // A `nopanic fn` is checked against what is emitted for it, so one `main` does not reach is
    // emitted too (with what it calls): its promise holds whoever calls it later.
    let promised=b.functions.iter().enumerate().filter(|(_,f)|f.type_parameters.is_empty()&&f.nopanic.is_some()).map(|(i,_)|FunctionId(i as u32)).collect::<Vec<_>>();
    for d in promised{let i=b.register(d,vec![])?;b.expand(i)?;}
    let reached=b.pending.len();b.limit=usize::MAX;
    let byte_input_only = b.byte_input && !b.other_input;
    let sets_clock = b.sets_clock;
    let test_directories = b.test_directories;
    let test_streams = b.test_streams;
    for d in nongeneric{let i=b.register(d,vec![])?;b.expand(i)?;}
    if !b.movable.is_empty() {
        b.check_movable()?;
    }
    let shared_streams = b.check_worker_calls()?;
    b.types.validate_reference_storage()?;
    b.types.validate_brand_values(b.pending.iter().filter_map(|instance| instance.body.as_ref()).flat_map(|function| {
        function.locals.iter().map(|local| local.ty).chain(std::iter::once(function.result))
    }))?;
    super::execution::check_selected(&b.types, b.pending.iter().map(|i| i.body.as_ref().expect("expanded body")), &p.effects)?;
    let unreached=b.pending.split_off(reached).into_iter().map(|i|Instance{definition:i.definition,arguments:i.arguments,function:i.body.expect("expanded concrete instance")}).collect();
    let instances=b.pending.into_iter().map(|i|Instance{definition:i.definition,arguments:i.arguments,function:i.body.expect("expanded concrete instance")}).collect();
    // Closures are named by where they are written, as before.
    let mut headers=std::collections::BTreeMap::new();
    for found in b.impls.all().filter(|i|i.number.is_some()&&!i.owner.starts_with("Closure#")) {
        let required=format!("{}.",found.trait_name);
        for name in &trait_methods { if let Some(method)=name.strip_prefix(&required) { headers.insert(found.method(method),found.header.clone()); } }
    }
    let mut plan = Plan{definitions,instances,types:b.types,main,constant_limits,unreached,headers,shared_streams,byte_input_only,sets_clock,test_directories,test_streams};
    super::tailrec::lower_mutual(&mut plan)?;
    Ok(plan)
}

#[cfg(test)]
mod planning_tests {
    use super::*;
    use crate::compiler::{check, parse};

    fn program() -> Program {
        let syntax = parse("fn bounded(n: U64) -> U64:
    requires n < 100
    ensures result == n + 1
    proof:
        auto
    let next = n + 1
    return next

fn keep<T>(value: T) -> T:
    return value

fn loop_back(n: U64) -> U64:
    if n == 0:
        return 0
    return loop_back(n - 1)

fn main():
    let first: U64 = keep(1)
    let flag = keep(true)
    let second: U64 = keep(first)
    let answer = loop_back(second)
").unwrap();
        check::program(&syntax).unwrap()
    }

    #[test]
    fn scalar_comparison_closes_before_scheduling_the_arms() {
        let syntax = parse("fn larger() -> U64:
    return 1
fn smaller() -> U64:
    return 0
fn choose<const N: U64, const M: U64>() -> U64 where N <= 20:
    static if 2 * (N + 1) > M:
        return larger()
    else:
        return smaller()
fn forward<const W: U64>() -> U64 where W <= 19:
    return choose<W + 1, 41>()
fn main():
    let a = forward<19>()
    let b = choose<20, 41>()
").unwrap();
        let p = check::program(&syntax).unwrap();
        assert_eq!(p.functions.iter().filter(|f| f.name == "choose").count(), 1);
        let plan = prepare(p).unwrap();
        let count = |name: &str| plan.instances.iter().filter(|i| i.function.name == name).count();
        assert_eq!(count("choose"), 1);
        assert_eq!(count("larger"), 1);
        assert_eq!(count("smaller"), 0);
    }

    #[test]
    #[ignore = "offline size guard comparison"]
    fn guard_grid() {
        for op in ["==", "!=", "<", "<=", ">", ">="] {
            for n in [0, 1, 2, 20, u64::MAX / 2 - 1, u64::MAX / 2, u64::MAX] {
                for m in [0, 2, 4, 41, 42, u64::MAX] {
                    let source = format!("fn first() -> U64:
    return 1
fn second() -> U64:
    return 0
fn choose<const N: U64, const M: U64>() -> U64 where N <= 9223372036854775806:
    static if 2 * (N + 1) {op} M:
        return first()
    return second()
fn main():
    let result = choose<{n}, {m}>()
");
                    let outcome = match parse(&source) {
                        Err(e) if e.message.contains("does not meet the size bounds") => "reject",
                        Err(e) => panic!("unexpected refusal for {n} {op} {m}: {e:?}"),
                        Ok(syntax) => {
                            let plan = prepare(check::program(&syntax).unwrap()).unwrap();
                            let called = |name: &str| plan.instances.iter().any(|i| i.function.name == name);
                            match (called("first"), called("second")) {
                                (true, false) => "first",
                                (false, true) => "second",
                                _ => panic!("expected exactly one selected callee for {n} {op} {m}"),
                            }
                        }
                    };
                    println!("guard-v1 {op} {n} {m} {outcome}");
                }
            }
        }
    }

    #[test]
    fn a_single_instance_owns_the_checked_body_and_contract() {
        let mut p = program();
        let f = &mut p.functions[0];
        assert!(!f.body.is_empty() && f.contract.is_some());
        let (body, locals) = (f.body.as_ptr(), f.locals.as_ptr());
        let owned = instance_body(f);
        assert_eq!((body, locals), (owned.body.as_ptr(), owned.locals.as_ptr()));
        assert!(owned.contract.is_some() && f.contract.is_none());
        assert!(f.body.is_empty() && f.locals.is_empty());
        assert_eq!(owned.definition, f.definition);
        assert_eq!((owned.params, owned.result), (f.params.clone(), f.result));
        let generic = &mut p.functions[1];
        let first = instance_body(generic);
        assert!(!generic.body.is_empty());
        assert_ne!(first.body.as_ptr(), generic.body.as_ptr());
    }

    #[test]
    fn expansion_keeps_existing_operands_and_check_sites() {
        fn addition(f: &Function) -> (u32, *const Expr, *const Expr) {
            f.body.iter().find_map(|s| match s {
                Stmt::Set(_, Expr { kind: Value::Binary(site, Binary::Add, a, b), .. }) =>
                    Some((*site, &**a as *const _, &**b as *const _)),
                _ => None,
            }).expect("checked addition")
        }
        let input = program();
        let original = addition(&input.functions[0]);
        let plan = prepare(input).unwrap();
        let bounded = plan.unreached.iter().find(|i| i.function.name == "bounded").unwrap();
        assert_eq!(addition(&bounded.function), original);
    }

    #[test]
    fn reuse_an_older_specialization_and_a_recursive_body() {
        let plan = prepare(program()).unwrap();
        let named = |name: &str| plan.instances.iter()
            .filter(|i| i.function.name == name).map(|i| i.arguments.clone()).collect::<Vec<_>>();
        assert_eq!(named("keep"), vec![vec![Ty::U64], vec![Ty::Bool]]);
        assert_eq!(named("loop_back"), vec![Vec::<Ty>::new()]);
        assert!(plan.instances.iter().all(|i| !i.function.body.is_empty()));
        assert!(named("bounded").is_empty());
        assert_eq!(plan.unreached.len(), 1);
        assert!(plan.unreached[0].function.contract.is_some());
        assert!(!plan.unreached[0].function.body.is_empty());
    }
}
