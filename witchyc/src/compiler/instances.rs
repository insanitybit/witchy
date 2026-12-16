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
        let name = written.split('@').next().unwrap_or("").replace('#', "");
        let args: Vec<_> = instance.arguments.iter().filter_map(|t| self.types.type_name(*t).ok())
            .map(|name| name.split('@').next().unwrap_or("").to_string()).collect();
        if args.is_empty() { format!("{name}{header}") } else { format!("{name}<{}>{header}", args.join(", ")) }
    }
}

fn constraints(functions:&mut[Function],types:&mut Types)->Result<()> {
    let edges:Vec<Vec<usize>>=functions.iter().map(|f|f.calls.iter().map(|e|e.definition.0 as usize).collect()).collect();
    // A call is recursive exactly when caller and callee are in one strongly connected component.
    let component=super::call_graph::components(&edges);
    for (i,f)in functions.iter().enumerate(){for edge in &f.calls{let callee=&functions[edge.definition.0 as usize];
        if component[edge.definition.0 as usize]==component[i]&&(!f.type_parameters.is_empty()||!callee.type_parameters.is_empty()) {
            if edge.substitutions.len()!=f.type_parameters.len()||edge.substitutions.iter().zip(&f.type_parameters).any(|(a,p)|*a!=p.ty){
                let shown=|name:&str|name.split('@').next().unwrap_or(name).to_string();
                return Err(Diagnostic::new("W0401",f.span.0..f.span.1,format!("polymorphic recursion requires identical type substitutions: `{}` reaches `{}` again with other type arguments than its own type parameters",shown(&f.name),shown(&callee.name))));
            }
        }
    }}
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
    if !source.type_parameters.is_empty() {
        return source.clone();
    }
    use std::mem::take;
    Function {
        definition: source.definition,
        type_parameters: Vec::new(),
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
        required: source.required,
        nopanic: source.nopanic.clone(),
        module: source.module,
        pure: source.pure,
        suspends: source.suspends,
        steps: take(&mut source.steps),
        overwrites: take(&mut source.overwrites),
        call_spans: take(&mut source.call_spans),
        span: source.span,
    }
}
struct Builder {workers:Vec<u32>,functions:Vec<Function>,types:Types,pending:Vec<Pending>,limit:usize,by_name:std::collections::BTreeMap<String,FunctionId>,impls:super::impls::Impls,
    foreign: bool,
    opens_pool: bool,
    latest: Vec<Option<u32>>,
    byte_input: bool,
    sets_clock: bool,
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

    fn register(&mut self,definition:FunctionId,arguments:Vec<Ty>)->Result<u32>{
        debug_assert_eq!(self.functions[definition.0 as usize].definition,definition);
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
        if arguments.len()!=self.functions[definition.0 as usize].type_parameters.len(){return Err(error("incomplete concrete type arguments"));}
        let name=&self.functions[definition.0 as usize].name;
        let call_trait=name.strip_prefix("WitchyFn").and_then(|rest|rest.strip_suffix(".call")).is_some_and(|n|n.parse::<usize>().is_ok())
            // Work that is lent something: `WitchyOnce1<&T, R>`'s methods take the reference too.
            ||name.strip_prefix("WitchyOnce").and_then(|rest|rest.split_once('.')).is_some_and(|(n,_)|n.parse::<usize>().is_ok_and(|n|n>0));
        let count=self.functions[definition.0 as usize].type_parameters.len();
        for (at,(parameter,t)) in self.functions[definition.0 as usize].type_parameters.iter().zip(&arguments).enumerate(){
            if !self.types.concrete(*t){return Err(error("unbound function type parameter has no concrete layout"));}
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
            self.quiet.instance(&mut program,definition,&arguments)?;
        }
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
        for l in &mut f.locals{l.ty=self.types.substitute(l.ty,owner,&args)?;}
        for t in &mut f.element_limits{*t=self.types.substitute(*t,owner,&args)?;}
        f.body=self.block(f.body,owner,&args)?;f.type_parameters.clear();f.calls.clear();
        self.pending[i as usize].body=Some(f);Ok(())
    }
    fn place(&mut self,mut p:Place,owner:FunctionId,args:&[Ty])->Result<Place>{
        p.root_ty=self.types.substitute(p.root_ty,owner,args)?;p.ty=self.types.substitute(p.ty,owner,args)?;
        p.projections = p.projections.into_iter().map(|projection| Ok(match projection {
            Projection::Index { value, site, length } => Projection::Index {
                value: self.expr(value, owner, args)?, site, length,
            },
            field => field,
        })).collect::<Result<_>>()?;
        Ok(p)
    }
    fn buffer(&mut self,id:u32,owner:FunctionId,args:&[Ty])->Result<u32>{let Ty::Allocation(i)=self.types.substitute(Ty::Allocation(id),owner,args)? else{unreachable!()};Ok(i)}
    fn expr(&mut self,mut e:Expr,owner:FunctionId,args:&[Ty])->Result<Expr>{
        e.ty=self.types.substitute(e.ty,owner,args)?;
        e.kind=match e.kind {
            Value::ReadPlace(p)=>Value::ReadPlace(self.place(p,owner,args)?),
            // `&*key` of `key: &Q` with `Q = str`: the reference is the address and the length,
            // so lending it on is reading `key` itself, not taking an address.
            Value::Address(p)=>{let p=self.place(p,owner,args)?;
                if p.pointer&&p.projections.is_empty()&&matches!(p.ty,Ty::Slice(_))&&matches!(e.ty,Ty::Borrow{mutable:false,..}){Value::ReadPlace(Place{pointer:false,root_ty:e.ty,ty:e.ty,..p})}else{Value::Address(p)}},
            Value::Stored(p,v)=>{let v=self.expr(*v,owner,args)?;Value::Stored(self.place(p,owner,args)?,Box::new(v))},
            Value::Move{slot,place}=>Value::Move{slot,place:self.place(place,owner,args)?},Value::Extract{wrapper,place}=>Value::Extract{wrapper,place:self.place(place,owner,args)?},
            Value::Discard(v)=>Value::Discard(Box::new(self.expr(*v,owner,args)?)),
            Value::Aggregate(v)=>Value::Aggregate(v.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?),
            Value::Float(op,v)=>Value::Float(op,v.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?),
            Value::BoxOp(op, id, operands) => {
                // Minting a position does not name a storage element, nor does a pause's token.
                let id = if matches!(op, super::operations::BoxOp::FreshPosition | super::operations::BoxOp::PauseToken) { 0 } else { self.buffer(id, owner, args)? };
                Value::BoxOp(op, id, operands.into_iter().map(|value| self.expr(value, owner, args)).collect::<Result<_>>()?)
            },
            Value::Bits(site,op,v)=>Value::Bits(site,op,v.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?),
            Value::Signed(op,v)=>Value::Signed(op,v.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?),
            Value::Sum{arm,payload}=>Value::Sum{arm,payload:Box::new(self.expr(*payload,owner,args)?)},
            Value::Retag(v,map)=>Value::Retag(Box::new(self.expr(*v,owner,args)?),map),
            Value::Repeat(v,n)=>Value::Repeat(Box::new(self.expr(*v,owner,args)?),n),Value::Project(v,n)=>Value::Project(Box::new(self.expr(*v,owner,args)?),n),
            Value::Index(v,j,n,id)=>Value::Index(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*j,owner,args)?),n,id),
            Value::SliceOf(p,n)=>Value::SliceOf(self.place(p,owner,args)?,n),
            Value::SliceLen(v)=>Value::SliceLen(Box::new(self.expr(*v,owner,args)?)),
            Value::SliceAt(v,j,r)=>Value::SliceAt(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*j,owner,args)?),r),
            Value::SliceIndex(v,j,tested)=>Value::SliceIndex(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*j,owner,args)?),tested),
            Value::SliceCopy(t,v)=>Value::SliceCopy(Box::new(self.expr(*t,owner,args)?),Box::new(self.expr(*v,owner,args)?)),
            Value::SliceReadLe64(v,i,site)=>Value::SliceReadLe64(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*i,owner,args)?),site),
            Value::SlicePart(v,f,t,site)=>Value::SlicePart(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*f,owner,args)?),Box::new(self.expr(*t,owner,args)?),site),
            Value::SliceWithin(v,f,t,site)=>Value::SliceWithin(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*f,owner,args)?),Box::new(self.expr(*t,owner,args)?),site),
            Value::Widen(v)=>Value::Widen(Box::new(self.expr(*v,owner,args)?)),
            Value::ProofUtf8(v) => Value::ProofUtf8(Box::new(self.expr(*v, owner, args)?)),Value::Not(v)=>Value::Not(Box::new(self.expr(*v,owner,args)?)),
            Value::Binary(site, op,a,b)=>Value::Binary(site, op,Box::new(self.expr(*a,owner,args)?),Box::new(self.expr(*b,owner,args)?)),
            Value::Read(p,run)=>{
                self.byte_input |= !run;
                self.other_input |= run;
                Value::Read(self.place(p,owner,args)?,run)
            },
            Value::Host(op,p,vs)=>{
                self.other_input |= op == super::host::HostOp::InputBulk;
                self.sets_clock |= op == super::host::HostOp::ClockSet;
                Value::Host(op,p.map(|p|self.place(p,owner,args)).transpose()?,vs.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?)
            },
            Value::Print(p,v,w)=>Value::Print(self.place(p,owner,args)?,Box::new(self.expr(*v,owner,args)?),w),
            Value::Exchange(a,b)=>Value::Exchange(self.place(a,owner,args)?,self.place(b,owner,args)?),
            // The entry call is planned like any call: its instance is the task's first function.
            Value::TaskSpawn{allocator,bytes,entry}=>Value::TaskSpawn{allocator:Box::new(self.expr(*allocator,owner,args)?),bytes:Box::new(self.expr(*bytes,owner,args)?),entry:Box::new(self.expr(*entry,owner,args)?)},
            Value::TaskStatus(v)=>Value::TaskStatus(Box::new(self.expr(*v,owner,args)?)),
            Value::TaskStep(v,w)=>Value::TaskStep(Box::new(self.expr(*v,owner,args)?),Box::new(self.expr(*w,owner,args)?)),Value::TaskFinish(v)=>Value::TaskFinish(Box::new(self.expr(*v,owner,args)?)),Value::ThreadSpawn{target,entry}=>{
                let entry=self.expr(*entry,owner,args)?;
                self.check_thread_entry(&entry)?;
                let target = match target {
                    WorkerTarget::Dedicated(grant) => WorkerTarget::Dedicated(Box::new(self.expr(*grant, owner, args)?)),
                    WorkerTarget::Pool(values) => {
                        let [id, retained] = *values;
                        WorkerTarget::Pool(Box::new([self.expr(id, owner, args)?, self.expr(retained, owner, args)?]))
                    }
                };
                Value::ThreadSpawn { target, entry:Box::new(entry) }
            },
            Value::Worker(op,vs)=>{
                let vs=vs.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<Vec<_>>>()?;
                self.opens_pool |= op == WorkerOp::Open;
                if op == WorkerOp::Inline {
                    self.check_thread_entry(&vs[0])?;
                }
                Value::Worker(op,vs)
            },
            Value::ThreadJoin(v)=>Value::ThreadJoin(Box::new(self.expr(*v,owner,args)?)),
            Value::Foreign(symbol,vs)=>{
                self.foreign = true;
                Value::Foreign(symbol,vs.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?)
            },
            Value::Pause(v)=>Value::Pause(Box::new(self.expr(*v,owner,args)?)),
            Value::Call(mut call)=>{
                call.result=self.types.substitute(call.result,owner,args)?;
                call.args=call.args.into_iter().map(|v|self.expr(v,owner,args)).collect::<Result<_>>()?;
                // A reference given as a type argument here, or a call written in code that is not generic.
                let gave=args.is_empty()||call.substitutions.iter().any(|t|matches!(t,Ty::Borrow{..})||(matches!(t,Ty::Sum(_))&&self.types.concrete(*t)&&self.types.lends(*t)));
                call.substitutions=call.substitutions.into_iter().map(|t|self.types.substitute(t,owner,args)).collect::<Result<_>>()?;
                let mut opaque_result = None;
                if self.functions[call.definition.0 as usize].required {
                    // A trait method: `Self` and the trait's arguments are known now, so the call is
                    // to the method of the impl they name, with that impl's own parameters: the
                    // type's arguments, and the associated types its bounds give.
                    let (trait_name,method)=self.functions[call.definition.0 as usize].name.split_once('.').map(|(t,m)|(t.to_string(),m.to_string())).expect("a trait method name");
                    let this=call.substitutions[0];
                    let inputs=self.impls.inputs(&trait_name).unwrap_or(0);
                    let arguments=call.substitutions.get(1..1+inputs).ok_or_else(||error("a trait method was called with too few type arguments"))?;
                    let Some((found,given))=self.impls.select(&mut self.types,&trait_name,this,arguments,None,0)? else { return Err(error("a trait method was called on a type with no implementation")) };
                    let implementation=*self.by_name.get(&found.method(&method)).ok_or_else(||error("a trait method was called on a type with no implementation"))?;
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
                let instance=self.register(call.definition,call.substitutions.clone()).map_err(placed)?;call.instance=Some(instance);
                self.expand(instance).map_err(placed)?;
                // A type this instance made that no value may have, at the call written in code that is not generic.
                if args.is_empty(){self.types.made_at(&(call.at.0 as usize..call.at.1 as usize))?;}
                if let Some(ty) = opaque_result {
                    // The wrapper has the same carriers and storage as its sole field,
                    // so the logical type changes while the emitted value passes through.
                    let value = Expr { ty: call.result, kind: Value::Call(call) };
                    return Ok(Expr { ty, kind: Value::Widen(Box::new(value)) });
                }
                Value::Call(call)
            },
            Value::TryAlloc{allocator,capacity,type_id}=>Value::TryAlloc{allocator:Box::new(self.expr(*allocator,owner,args)?),capacity:Box::new(self.expr(*capacity,owner,args)?),type_id:self.buffer(type_id-1,owner,args)?+1},
            Value::EmptyAlloc{type_id}=>Value::EmptyAlloc{type_id:self.buffer(type_id-1,owner,args)?+1},
            Value::Storage{op,receiver,index,value,buffer}=>Value::Storage{op,receiver:Box::new(self.expr(*receiver,owner,args)?),index:Box::new(self.expr(*index,owner,args)?),value:value.map(|v|self.expr(*v,owner,args).map(Box::new)).transpose()?,buffer:self.buffer(buffer,owner,args)?},
            // Leaves only, named one by one: a new kind of value that holds expressions or places
            // must say how its types are made concrete (a catch-all once skipped slices).
            leaf @ (Value::StaticStr(_)|Value::Unit|Value::U64(_)|Value::Bool(_)|Value::EntryConsole|Value::EntryInput|Value::EntryAllocator|Value::TaskWord|Value::InTask|Value::EntryHost(..) | Value::HostArgument(_))=>leaf,
        };Ok(e)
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

    fn block(&mut self,body:Vec<Stmt>,owner:FunctionId,args:&[Ty])->Result<Vec<Stmt>>{body.into_iter().map(|s|Ok(match s{
        Stmt::Set(id,e)=>Stmt::Set(id,self.expr(e,owner,args)?),Stmt::StorePlace(site, p,op,e)=>Stmt::StorePlace(site, self.place(p,owner,args)?,op,self.expr(e,owner,args)?),
        Stmt::Eval(e)=>Stmt::Eval(self.expr(e,owner,args)?),Stmt::Return(e,x,at)=>Stmt::Return(self.expr(e,owner,args)?,x,at),
        Stmt::Replace(id,p,e)=>Stmt::Replace(id,self.place(p,owner,args)?,self.expr(e,owner,args)?),Stmt::If(c,a,b)=>Stmt::If(self.expr(c,owner,args)?,self.block(a,owner,args)?,self.block(b,owner,args)?),
        Stmt::While(c,b,invariants)=>Stmt::While(self.expr(c,owner,args)?,self.block(b,owner,args)?,invariants),
        Stmt::Break=>Stmt::Break,Stmt::Continue=>Stmt::Continue,
        Stmt::Match{value,arms}=>Stmt::Match{value:self.expr(value,owner,args)?,arms:arms.into_iter().map(|a|self.arm(a,owner,args)).collect::<Result<_>>()?},other=>other,
    })).collect()}
    fn arm(&mut self,mut a:Arm,owner:FunctionId,args:&[Ty])->Result<Arm>{a.payload=self.types.substitute(a.payload,owner,args)?;a.body=self.block(a.body,owner,args)?;Ok(a)}
}
/// Shared suspension validation and concrete instance selection for both targets.
pub(super) fn prepare(mut p:Program)->Result<Plan>{
    let quiet=super::effects::check(&mut p)?;
    plan(p,quiet)
}
fn plan(mut p:Program,quiet:super::effects::Quiet)->Result<Plan>{
    constraints(&mut p.functions,&mut p.types)?;
    let trait_methods:Vec<String>=p.functions.iter().filter(|f|f.required).map(|f|f.name.clone()).collect();
    let definitions:Vec<Definition>=p.functions.iter().map(|f|Definition{name:f.name.clone(),checked_nodes:f.checked_nodes,checks:f.checks}).collect();
    let constant_limits=p.functions.iter().flat_map(|f|f.element_limits.iter().copied()).filter(|t|p.types.concrete(*t)).collect();
    let by_name=p.functions.iter().map(|f|(f.name.clone(),f.definition)).collect();
    let mut b=Builder{latest:vec![None; p.functions.len()],workers:vec![],foreign:false,opens_pool:false,byte_input:false,sets_clock:false,other_input:false,functions:p.functions,types:p.types,pending:vec![],limit:4096,by_name,impls:p.impls,quiet};
    let nongeneric=b.functions.iter().enumerate().filter(|(_,f)|f.type_parameters.is_empty()).map(|(i,_)|FunctionId(i as u32)).collect::<Vec<_>>();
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
    for d in nongeneric{let i=b.register(d,vec![])?;b.expand(i)?;}
    let shared_streams = b.check_worker_calls()?;
    b.types.validate_reference_storage()?;
    b.types.validate_brand_values(b.pending.iter().filter_map(|instance| instance.body.as_ref()).flat_map(|function| {
        function.locals.iter().map(|local| local.ty).chain(std::iter::once(function.result))
    }))?;
    let unreached=b.pending.split_off(reached).into_iter().map(|i|Instance{definition:i.definition,arguments:i.arguments,function:i.body.expect("expanded concrete instance")}).collect();
    let instances=b.pending.into_iter().map(|i|Instance{definition:i.definition,arguments:i.arguments,function:i.body.expect("expanded concrete instance")}).collect();
    // Closures are named by where they are written, as before.
    let mut headers=std::collections::BTreeMap::new();
    for found in b.impls.all().filter(|i|i.number.is_some()&&!i.owner.starts_with("Closure#")) {
        let required=format!("{}.",found.trait_name);
        for name in &trait_methods { if let Some(method)=name.strip_prefix(&required) { headers.insert(found.method(method),found.header.clone()); } }
    }
    Ok(Plan{definitions,instances,types:b.types,main,constant_limits,unreached,headers,shared_streams,byte_input_only,sets_clock})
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
