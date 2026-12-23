//! Sole logical-body -> concrete layout/register/frame boundary. No AST or ownership recheck.
use crate::compiler::{logical_body as s, logical_place, semantic_types::{Types, LayoutEntry, MOST_SLOTS, byte_words, Kind as SemanticKind}};
use super::{ir::{self as c, StorageOp}, layout::{Layouts, Kind}, place::{Place,Projection}, frame::Frame, match_arm::Arm, borrow::Pointee};
use crate::diagnostic::Diagnostic;
use std::collections::{BTreeMap, HashMap};
type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message:&'static str)->Diagnostic { Diagnostic::new("W0403",0..0,message) }
struct Lower<'a> { types:&'a Types, layouts:Layouts, mapping:HashMap<s::Ty,c::Ty>,
    pointee_layouts: HashMap<u32, u32>,
    /// Finish recursive pointees after the types containing their pointers are known.
    waiting:Vec<(u32,s::Ty)>, depth:usize,
    /// The direct allocation layout used for task stacks.
    tasks:Option<u32>,
    /// The locals of the function being lowered that are indexed in place (`a[i]`): they live
    /// in the frame, so an element is reached at its address instead of chosen among locals.
    indexed:std::collections::BTreeSet<u32>,
    /// The records and sums being laid out, outermost first, and the layouts taken ahead for
    /// those of them a reference inside them points back at (`Layouts::reserve_aggregate`).
    building:Vec<s::Ty>, forward:HashMap<s::Ty,c::Ty> }
impl Lower<'_> {
    fn ty(&mut self, ty:s::Ty)->Result<c::Ty> {
        self.depth+=1; let concrete=self.shape(ty); self.depth-=1; let concrete=concrete?;
        self.finish_pointees()?;
        Ok(concrete)
    }
    fn finish_pointees(&mut self) -> Result<()> {
        while self.depth == 0 {
            let Some((id, element)) = self.waiting.pop() else { break; };
            self.depth += 1;
            let element = self.shape(element);
            self.depth -= 1;
            self.layouts.finish_pointee(id, element?)?;
        }
        Ok(())
    }
    fn shape(&mut self, ty:s::Ty)->Result<c::Ty> {
        if let Some(t)=self.mapping.get(&ty) { return Ok(*t); }
        let concrete=match ty {
            s::Ty::Const(_)=>return Err(error("a const argument has no run-time layout")),
            s::Ty::Param{..}=>return Err(error("unbound function type parameter has no concrete layout")),
            s::Ty::Unit=>c::Ty::Unit,s::Ty::Bool=>c::Ty::Bool,s::Ty::Unsigned(s)=>c::Ty::Unsigned(s),s::Ty::I64=>c::Ty::I64,s::Ty::F64=>c::Ty::F64,
            s::Ty::Host(crate::compiler::host::Host::Stderr)=>return Err(error("Stderr requires a native target")),
            s::Ty::Console=>c::Ty::Console,s::Ty::Input=>c::Ty::Input,s::Ty::Host(h)=>c::Ty::Host(h),s::Ty::Allocator=>c::Ty::Allocator,
            // A permission token, and a reference to one, are erased: nothing at run time.
            s::Ty::Token(..) | s::Ty::Borrow{pointee:s::Pointee::Token(..),..}=>c::Ty::Unit,
            s::Ty::Borrow{mutable,pointee}=>{
                // A reference back to a record or sum being laid out (`prev: Option<&'a Node<'a>>`
                // in `Node`): its layout's place is taken now and written when it is known.
                let target=pointee.ty();
                if self.building.contains(&target) && !self.mapping.contains_key(&target) {
                    let reserved=match target { s::Ty::Sum(_)=>self.layouts.reserve_sum()?, _=>self.layouts.reserve_aggregate()? };
                    self.forward.insert(target,reserved); self.mapping.insert(target,reserved);
                }
                let t=self.ty(target)?;
                c::Ty::Borrow{mutable,pointee:Pointee::from_ty(t).ok_or_else(|| error("unsupported concrete borrow pointee"))?} },
            s::Ty::Slice(i)=>{ let element=self.ty(self.types.slice_element(i))?; self.layouts.slice(element)? },
            s::Ty::Pointer(_, _)=>c::Ty::Unsigned(crate::compiler::scalar::Scalar::U32),
            s::Ty::OwnedBox(_)=>c::Ty::OwnedBox,
            s::Ty::Allocation(id) => c::Ty::Allocation(self.element_layout(id)?),
            s::Ty::Aggregate(_)=>{ let a=self.types.get(ty).expect("semantic aggregate");
                if let SemanticKind::Array(element, n) = a.kind
                    && let Some(words) = byte_words(element, n.fixed().into()) {
                    // The program may never name the word type. Register its
                    // properties before checking the physical array fields.
                    let word = self.ty(s::Ty::U64)?;
                    let fields = (0..words).map(|i| (i.to_string(), word)).collect();
                    self.layouts.aggregate_into(Kind::Array(word, words), fields, None)?
                } else {
                    let kind=a.kind.clone(); let fields=a.fields.clone();
                    let kind=match kind { SemanticKind::Record(_)=>Kind::Record(self.types.type_name(ty)?),SemanticKind::Array(t,n)=>Kind::Array(self.ty(t)?,n.fixed()) };
                    // A unit field is refused; an erased token's field is unit too, and is kept
                    // (layout.rs `aggregate`).
                    if fields.iter().any(|f| f.ty==s::Ty::Unit) { return Err(error("unit or duplicate aggregate field")); }
                    self.building.push(ty);
                    let fields=fields.into_iter().map(|f| Ok((f.name,self.ty(f.ty)?))).collect::<Result<Vec<_>>>();
                    self.building.pop();
                    let into=self.forward.remove(&ty).map(|t| match t { c::Ty::Aggregate(i)=>i, _=>unreachable!() });
                    self.layouts.aggregate_into(kind,fields?,into)?
                }
            },
            s::Ty::Sum(_)=>{ let sum=self.types.sum(ty).expect("semantic sum"); let arms=sum.arms.clone(); let names=sum.names.clone(); let name=self.types.type_name(ty)?;
                self.building.push(ty);
                let arms=arms.into_iter().map(|t| self.ty(t)).collect::<Result<Vec<_>>>();
                self.building.pop();
                let into=self.forward.remove(&ty).map(|t| match t { c::Ty::Sum(i)=>i, _=>unreachable!() });
                self.layouts.sum_layout_into(name,arms?,names,into)? },
        };
        // An erased token is unit: what unit is (copied, dropped freely) does not change.
        let erased = matches!(ty, s::Ty::Token(..) | s::Ty::Borrow{pointee:s::Pointee::Token(..),..});
        self.layouts.remember(concrete,self.types.properties(if erased { s::Ty::Unit } else { ty }));
        self.mapping.entry(ty).or_insert(concrete); Ok(concrete)
    }
    /// The byte stride of a slice's elements, from the slice reference's type.
    fn stride(&mut self,slice:s::Ty)->Result<u32> {
        let c::Ty::Borrow{pointee:Pointee::Slice(id),..}=self.ty(slice)? else { return Err(error("a slice operation takes a slice")) };
        u32::try_from(self.layouts.slice_element(id).1).map_err(|_| error("slice element stride limit"))
    }
    /// The private word layout for the task header and stack.
    fn task_buffer(&mut self)->Result<u32> {
        if let Some(id) = self.tasks { return Ok(id); }
        self.layouts.allocation_operations = true;
        let index = self.layouts.reserve_pointee("#Task".into(), true)?;
        self.layouts.finish_pointee(index, c::Ty::U64)?;
        let id = index + 1;
        self.tasks = Some(id);
        Ok(id)
    }
    fn element_layout(&mut self, id: u32) -> Result<u32> {
        if let Some(layout) = self.pointee_layouts.get(&id) { return Ok(*layout); }
        let pointee = &self.types.element_layouts()[id as usize];
        let name = self.types.type_name(pointee.element)?;
        let layout = self.layouts.reserve_pointee(name, pointee.direct)?;
        self.pointee_layouts.insert(id, layout);
        self.waiting.push((layout, pointee.element));
        self.finish_pointees()?;
        Ok(layout)
    }
    /// A permission token operation: tokens are erased, so only its run-time operands are
    /// evaluated (each token operand is a place, check/calls/memory.rs `token_operand`, and is
    /// dropped here). An allocation's owner and the raw pointer `into_parts` gives are one word.
    fn token(&mut self, op: crate::compiler::operations::BoxOp, id: u32, vs: Vec<s::Expr>, locals: &[u32], ty: c::Ty) -> Result<c::Value> {
        use crate::compiler::operations::BoxOp;
        let element = self.element_layout(id)?;
        let unit = || c::Expr { ty: c::Ty::Unit, kind: c::Value::Unit };
        let word = |value: c::Expr| c::Expr { ty: c::Ty::Unsigned(crate::compiler::scalar::Scalar::U32), kind: c::Value::BoxOp(BoxOp::PointerAddress, element, vec![value]) };
        // A token operand is a place with no index (check/calls/memory.rs): nothing to evaluate,
        // and it is never lowered. Only these operands are.
        let runtime: &[usize] = match op {
            BoxOp::IntoParts | BoxOp::FromParts | BoxOp::TokenTake | BoxOp::TokenBorrow | BoxOp::TokenBorrowMut => &[0],
            BoxOp::Release => &[0, 3],
            BoxOp::TokenInit | BoxOp::TokenSlice | BoxOp::TokenSliceMut => &[0, 2],
            BoxOp::Split | BoxOp::Cell => &[1],
            BoxOp::PoolClaim | BoxOp::ChunkClaim => &[1, 2],
            BoxOp::ChunkHeader => &[1],
            _ => &[],
        };
        let mut lowered = Vec::new();
        for (at, value) in vs.into_iter().enumerate() { if runtime.contains(&at) { lowered.push(self.expr(value, locals)?); } }
        let mut lowered = lowered.into_iter();
        let mut next = || lowered.next().expect("a checked run-time operand");
        Ok(match op {
            BoxOp::IntoParts => c::Value::Aggregate(vec![word(next()), unit(), unit()]),
            BoxOp::FromParts => c::Value::BoxOp(BoxOp::PointerAddress, element, vec![next()]),
            BoxOp::Release => {
                let (raw, capacity) = (next(), next());
                c::Value::Storage { op: StorageOp::ReleaseAllocation, receiver: Box::new(raw), index: Box::new(capacity), value: None, buffer: self.buffer(id)? }
            }
            BoxOp::Split | BoxOp::Cell => {
                let at = c::Expr { ty: c::Ty::Unit, kind: c::Value::Discard(Box::new(next())) };
                let mut parts = vec![at, unit()];
                if op == BoxOp::Cell { parts.push(unit()); }
                c::Value::Aggregate(parts)
            }
            BoxOp::Join | BoxOp::Unsplit | BoxOp::PoolNew | BoxOp::PoolAdd | BoxOp::ChunksNew | BoxOp::ChunkPush | BoxOp::ChunksEnd => c::Value::Unit,
            BoxOp::ChunkPop => c::Value::Aggregate((0..7).map(|_| unit()).collect()),
            // The slot is claimed as a pool's is; the header is lent as a token's cell is.
            BoxOp::ChunkClaim => { let (pointer, value) = (next(), next()); c::Value::BoxOp(BoxOp::PoolClaim, element, vec![pointer, value]) }
            BoxOp::ChunkHeader => c::Value::BoxOp(BoxOp::TokenBorrow, element, vec![next()]),
            BoxOp::PoolParts => c::Value::Aggregate(vec![unit(), unit()]),
            BoxOp::PoolClaim => { let (pointer, value) = (next(), next()); c::Value::BoxOp(op, element, vec![pointer, value]) }
            BoxOp::TokenInit => { let (pointer, value) = (next(), next()); c::Value::BoxOp(op, element, vec![pointer, value]) }
            // `&[T]` is two words: a reference to the first cell, as `borrow` gives one, then
            // the count (as `SliceOf` above).
            BoxOp::TokenSlice | BoxOp::TokenSliceMut => {
                let (pointer, length) = (next(), next());
                let first = self.layouts.flat(ty)[0];
                let lend = if op == BoxOp::TokenSlice { BoxOp::TokenBorrow } else { BoxOp::TokenBorrowMut };
                c::Value::Aggregate(vec![c::Expr { ty: first, kind: c::Value::BoxOp(lend, element, vec![pointer]) }, length])
            }
            _ => c::Value::BoxOp(op, element, vec![next()]),
        })
    }
    fn buffer(&mut self, id: u32) -> Result<u32> {
        if !self.types.element_layouts()[id as usize].direct {
            return Err(error("storage operations require Allocation<T>"));
        }
        self.layouts.allocation_operations = true;
        self.element_layout(id)
    }
    fn place(&mut self,p:logical_place::Place,locals:&[u32])->Result<Place> {
        let root_ty=self.ty(p.root_ty)?; let ty=self.ty(p.ty)?; let mut current=p.root_ty; let mut projections=vec![];
        for projection in p.projections { match projection {
            logical_place::Projection::Field{ordinal}=>{
                let t=self.ty(current)?; let field=&self.layouts.get(t).expect("concrete field").fields[ordinal as usize];
                let slot=field.slot;let byte_offset=u32::try_from(field.byte_offset).map_err(|_|error("field offset exceeds memory32"))?;
                projections.push(Projection::Field{slot,byte_offset});
                current=self.types.get(current).expect("semantic field").fields[ordinal as usize].ty;
            },
            logical_place::Projection::Index{value,length,site}=>{
                if !p.pointer { self.indexed.insert(p.root); }
                let SemanticKind::Array(element,_)=self.types.get(current).expect("semantic array").kind else { unreachable!() };
                let t=self.ty(element)?; let stride=u32::try_from(self.layouts.storage(t)?.0).map_err(|_|error("array stride exceeds memory32"))?;
                let slots=self.layouts.flat(t).len() as u32;
                projections.push(Projection::Index{array:self.ty(current)?,value:self.expr(value,locals)?,length:length.fixed(),slots,stride,site}); current=element;
            },
        }}
        Ok(Place{root:locals[p.root as usize],root_ty,ty,pointer:p.pointer,projections})
    }
    /// Keep place addressing through the quiet prefix. The remaining
    /// indices apply to a value. This uses the ordinary packed-byte
    /// selection and lets pause lowering save the array before a call.
    fn read_place(&mut self, mut p: logical_place::Place, locals: &[u32]) -> Result<c::Value> {
        let Some(first) = p.first_effectful_index() else {
            return Ok(c::Value::ReadPlace(self.place(p, locals)?));
        };
        if !p.pointer { self.indexed.insert(p.root); }
        let suffix = p.projections.split_off(first);
        let mut current = p.root_ty;
        for step in &p.projections {
            current = step.result_type(self.types.get(current).expect("projection base"));
        }
        p.ty = current;
        let base = self.place(p, locals)?;
        let mut value = c::Expr { ty: base.ty, kind: c::Value::ReadPlace(base) };
        for step in suffix {
            let next = step.result_type(self.types.get(current).expect("projection base"));
            let kind = match step {
                logical_place::Projection::Field { ordinal } => {
                    let field = &self.layouts.get(value.ty).expect("concrete field").fields[ordinal as usize];
                    c::Value::Project(Box::new(value), field.slot)
                }
                logical_place::Projection::Index { value: index, length, site } => {
                    c::Value::Index(Box::new(value), Box::new(self.expr(index, locals)?), length.fixed(), site)
                }
            };
            current = next;
            value = c::Expr { ty: self.ty(next)?, kind };
        }
        Ok(value.kind)
    }

    fn expr(&mut self,e:s::Expr,locals:&[u32])->Result<c::Expr> {
        let ty=self.ty(e.ty)?;
        // A permission token, or a reference to one, read or lent from a place: erased. Such a
        // place has no storage (its type is unit), and reaching it evaluates nothing.
        if matches!(e.ty, s::Ty::Token(..) | s::Ty::Borrow { pointee: s::Pointee::Token(..), .. })
            && matches!(&e.kind, s::Value::ReadPlace(p) | s::Value::Move { place: p, .. } | s::Value::Address(p)
                if p.projections.iter().all(|step| matches!(step, logical_place::Projection::Field { .. }))) {
            return Ok(c::Expr { ty, kind: c::Value::Unit });
        }
        let part=matches!(e.kind,s::Value::Part(..));
        let kind=match e.kind {
            s::Value::Compile(..) => return Err(error("unevaluated static operation")),
            s::Value::Frozen(data) => { self.layouts.static_text = true; c::Value::Frozen(data) }
            s::Value::StaticStr(bytes)=>{self.layouts.static_text=true; c::Value::StaticStr(bytes)},
            s::Value::Unit=>c::Value::Unit,s::Value::U64(n)=>c::Value::U64(n),s::Value::Bool(b)=>c::Value::Bool(b),
            s::Value::EntryConsole=>c::Value::EntryConsole,s::Value::TaskWord=>c::Value::TaskWord,s::Value::InTask=>c::Value::InTask,s::Value::EntryInput=>c::Value::EntryInput,s::Value::EntryHost(host,grant)=>c::Value::EntryHost(host,host.authorizer_operand(grant)),s::Value::EntryAllocator=>c::Value::EntryAllocator,
            s::Value::ReadPlace(p)=>self.read_place(p,locals)?,
            s::Value::Address(p)=>c::Value::Address(self.place(p,locals)?),
            s::Value::Stored(p,v)=>{let v=self.expr(*v,locals)?;c::Value::Stored(self.place(p,locals)?,Box::new(v))},
            s::Value::Move{slot,place}=>c::Value::Move{slot,place:self.place(place,locals)?},
            s::Value::Extract{wrapper,place}=>c::Value::Extract{wrapper,place:self.place(place,locals)?},
            s::Value::Discard(v)=>c::Value::Discard(Box::new(self.expr(*v,locals)?)),
            s::Value::Aggregate(fields) if fields.len() > MOST_SLOTS => {
                let words = crate::compiler::semantic_types::byte_literals(&fields)?;
                c::Value::Aggregate(words.into_iter().map(|n| c::Expr { ty: c::Ty::U64, kind: c::Value::U64(n) }).collect())
            }
            s::Value::Aggregate(values)=>c::Value::Aggregate(values.into_iter().map(|v|self.expr(v,locals)).collect::<Result<_>>()?),
            s::Value::Sum{arm,payload}=>c::Value::Sum{arm,payload:Box::new(self.expr(*payload,locals)?)},
            s::Value::Repeat(v,n)=>{
                let n = n.fixed();
                let packed = byte_words(v.ty, n.into());
                let scalar = self.expr(*v,locals)?;
                if let Some(words) = packed {
                    let wide = c::Expr { ty: c::Ty::U64, kind: c::Value::Widen(Box::new(scalar)) };
                    let factor = c::Expr { ty: c::Ty::U64, kind: c::Value::U64(0x0101010101010101) };
                    let word = c::Expr { ty: c::Ty::U64, kind: c::Value::Bits(c::Bits::WrapMul, vec![wide, factor]) };
                    c::Value::Repeat(Box::new(word),words)
                } else { c::Value::Repeat(Box::new(scalar),n) }
            },
            s::Value::Retag(v,map)=>c::Value::Retag(Box::new(self.expr(*v,locals)?),map),
            s::Value::Project(v,ordinal)=>{let t=self.ty(v.ty)?;let slot=self.layouts.get(t).expect("projected record").fields[ordinal as usize].slot;
                c::Value::Project(Box::new(self.expr(*v,locals)?),slot)},
            s::Value::Index(v,i,n,id)=>c::Value::Index(Box::new(self.expr(*v,locals)?),Box::new(self.expr(*i,locals)?),n.fixed(),id),
            // `&[T]` is two words: a reference to the first element, then the count.
            s::Value::SliceOf(p,n)=>{ let first=self.layouts.flat(ty)[0];
                c::Value::Aggregate(vec![c::Expr{ty:first,kind:c::Value::Address(self.place(p,locals)?)},c::Expr{ty:c::Ty::U64,kind:c::Value::U64(n.fixed() as u64)}]) },
            s::Value::SliceWhole(v,n)=>{ let first=self.layouts.flat(ty)[0];
                c::Value::Aggregate(vec![c::Expr{ty:first,kind:c::Value::Part(Box::new(self.expr(*v,locals)?),0)},c::Expr{ty:c::Ty::U64,kind:c::Value::U64(n.fixed() as u64)}]) },
            s::Value::Deref(v,path)|s::Value::Part(v,path)=>{
                let s::Ty::Borrow{pointee,..}=v.ty else { return Err(error("a read through a value that is no reference")) };
                let mut at=self.ty(pointee.ty())?; let mut offset=0u64;
                for ordinal in path { let field=self.layouts.get(at).expect("referent record").fields[ordinal as usize].clone(); offset+=field.byte_offset; at=field.ty; }
                let offset=u32::try_from(offset).map_err(|_|error("field offset exceeds memory32"))?;
                let v=Box::new(self.expr(*v,locals)?);
                if part { c::Value::Part(v,offset) } else { c::Value::Deref(v,offset) }
            }
            s::Value::SliceLen(v)=>c::Value::Project(Box::new(self.expr(*v,locals)?),1),
            s::Value::SliceIndex(v,i,tested)=>{ let stride=self.stride(v.ty)?; c::Value::SliceIndex(Box::new(self.expr(*v,locals)?),Box::new(self.expr(*i,locals)?),stride,tested) },
            s::Value::SliceAt(v,i,r)=>{ let stride=self.stride(v.ty)?; c::Value::SliceAt(Box::new(self.expr(*v,locals)?),Box::new(self.expr(*i,locals)?),stride,r) },
            s::Value::SliceCopy(t,v)=>{ let stride=self.stride(v.ty)?; c::Value::SliceCopy(Box::new(self.expr(*t,locals)?),Box::new(self.expr(*v,locals)?),stride) },
            s::Value::SliceReadLe64(v,i,site)=>c::Value::SliceReadLe64(Box::new(self.expr(*v,locals)?),Box::new(self.expr(*i,locals)?),site),
            s::Value::SlicePart(v,f,t,site)=>{
                let stride=self.stride(v.ty)?;
                let utf8=matches!(v.ty, s::Ty::Borrow { pointee: s::Pointee::Slice(id), .. } if self.types.is_str(id));
                c::Value::SlicePart(Box::new(self.expr(*v,locals)?),Box::new(self.expr(*f,locals)?),Box::new(self.expr(*t,locals)?),stride,utf8,site)
            },
            s::Value::SliceWithin(v,f,t,site)=>{
                let stride=self.stride(v.ty)?;
                let utf8=matches!(v.ty, s::Ty::Borrow { pointee: s::Pointee::Slice(id), .. } if self.types.is_str(id));
                c::Value::SliceWithin(Box::new(self.expr(*v,locals)?),Box::new(self.expr(*f,locals)?),Box::new(self.expr(*t,locals)?),stride,utf8,site)
            },
            s::Value::Widen(v) | s::Value::ProofUtf8(v) => c::Value::Widen(Box::new(self.expr(*v, locals)?)),
            s::Value::Float(op,vs)=>c::Value::Float(op,vs.into_iter().map(|v|self.expr(v,locals)).collect::<Result<_>>()?),
            s::Value::BoxOp(op, id, vs) if op.token() => self.token(op, id, vs, locals, ty)?,
            s::Value::BoxOp(op, id, vs) => {
                use crate::compiler::operations::BoxOp;
                self.layouts.allocation_operations |= matches!(op, BoxOp::AllocateOwned | BoxOp::AllocateWith | BoxOp::IntoInner | BoxOp::TryGrow);
                let element = if op == BoxOp::FreshPosition {
                    self.layouts.position_ids = true;
                    0
                } else if op == BoxOp::PauseToken {
                    0
                } else { self.element_layout(id)? };
                let args = vs.into_iter().map(|v| self.expr(v, locals)).collect::<Result<_>>()?;
                c::Value::BoxOp(op, element, args)
            },
            s::Value::Bits(_,op,vs)=>c::Value::Bits(op,vs.into_iter().map(|v|self.expr(v,locals)).collect::<Result<_>>()?),
            s::Value::Signed(op,vs)=>c::Value::Signed(op,vs.into_iter().map(|v|self.expr(v,locals)).collect::<Result<_>>()?),
            s::Value::Not(v)=>c::Value::Not(Box::new(self.expr(*v,locals)?)),
            s::Value::Binary(site, op,a,b)=>c::Value::Binary(site, op,Box::new(self.expr(*a,locals)?),Box::new(self.expr(*b,locals)?)),
            s::Value::Call(call)=>{
                // The call's own result, or a `&mut T` it returns given where a `&T` is expected
                // (check.rs `argument` passes it on as shared: red-team review 35, a debug panic).
                debug_assert!(call.result==e.ty || matches!((call.result,e.ty),(s::Ty::Borrow{mutable:true,pointee:given},s::Ty::Borrow{mutable:false,pointee:wanted}) if given==wanted), "{:?} as {:?}", call.result, e.ty);
                c::Value::Call(call.instance.expect("registered concrete call instance"),call.args.into_iter().map(|a|self.expr(a,locals)).collect::<Result<_>>()?)},
            s::Value::Read(p,r)=>c::Value::Read(self.place(p,locals)?,r),
            s::Value::HostArgument(argument)=>c::Value::U64(super::imports::argument(argument)),
            s::Value::Host(crate::compiler::host::HostOp::NetOnlyBytes | crate::compiler::host::HostOp::NetConnectBytes, ..) =>
                return Err(error("a whole network address requires a native target")),
            s::Value::Host(crate::compiler::host::HostOp::NetStartConnect, ..) =>
                return Err(error("nonblocking connect requires a native target")),
            s::Value::Host(crate::compiler::host::HostOp::InputBulk, ..) =>
                return Err(error("next_bytes requires a native target")),
            s::Value::Host(crate::compiler::host::HostOp::ReadSmall, ..) =>
                return Err(error("read_small requires a native target")),
            s::Value::Host(crate::compiler::host::HostOp::PathBytes, ..) =>
                return Err(error("staging a whole path requires a native target")),
            s::Value::Host(crate::compiler::host::HostOp::OpenPlainList | crate::compiler::host::HostOp::OpenEntries, ..) =>
                return Err(error("plain directory listings require a native target")),
            s::Value::Host(crate::compiler::host::HostOp::RemoveEmptyDir | crate::compiler::host::HostOp::RenameNew, ..) =>
                return Err(error("exclusive entry moves and empty directory removal require a native target")),
            s::Value::Host(crate::compiler::host::HostOp::Confine, ..) =>
                return Err(error("confining a directory of user paths requires a native target")),
            s::Value::Host(op,p,vs)=>c::Value::Host(op,p.map(|p|self.place(p,locals)).transpose()?,vs.into_iter().map(|v|self.expr(v,locals)).collect::<Result<_>>()?),
            s::Value::Print(_,ref v,_) if matches!(v.ty, s::Ty::Borrow { .. }) =>
                return Err(error("print_bytes requires a native target")),
            s::Value::Print(p,v,w)=>c::Value::Print(self.place(p,locals)?,Box::new(self.expr(*v,locals)?),w),
            s::Value::Exchange(a,b)=>c::Value::Exchange(self.place(a,locals)?,self.place(*b,locals)?),
            s::Value::TaskSpawn{allocator,bytes,entry}=>{ let buffer=self.task_buffer()?;
                c::Value::TaskSpawn{allocator:Box::new(self.expr(*allocator,locals)?),bytes:Box::new(self.expr(*bytes,locals)?),entry:Box::new(self.expr(*entry,locals)?),buffer} },
            s::Value::TaskStatus(task)=>c::Value::TaskStatus(Box::new(self.expr(*task,locals)?)),
            s::Value::TaskStep(task,word)=>c::Value::TaskStep(Box::new(self.expr(*task,locals)?),Box::new(self.expr(*word,locals)?)),
            s::Value::TaskFinish(task) => {
                self.layouts.allocation_operations = true;
                c::Value::TaskFinish(Box::new(self.expr(*task, locals)?))
            },
            s::Value::Pause(token)=>c::Value::Pause(Box::new(self.expr(*token,locals)?)),
            // Wasm runs one thread: no thread starts, and the work comes back to run in place
            // (library/wasm-thread.wy), so there is never a handle to join.
            s::Value::ThreadSpawn{entry,..}=>{
                let s::Value::Call(call)=entry.kind else { return Err(error("a thread's work is a call")) };
                // A scoped argument is a named loan in the wrapper. It
                // stays there on refusal. Only the owned input comes back.
                let input=call.args.into_iter().next().ok_or_else(|| error("missing worker input"))?;
                c::Value::Sum{arm:1,payload:Box::new(self.expr(input,locals)?)}
            },
            s::Value::ThreadJoin(_)=>c::Value::Unreachable,
            s::Value::Worker(op,mut args)=>match op {
                s::WorkerOp::Supported | s::WorkerOp::Cancelled => c::Value::Bool(false),
                s::WorkerOp::Team | s::WorkerOp::TestOrder | s::WorkerOp::Open | s::WorkerOp::Stat => c::Value::U64(0),
                s::WorkerOp::Attach | s::WorkerOp::Close | s::WorkerOp::Movable | s::WorkerOp::Transfer => c::Value::Unit,
                s::WorkerOp::Coordinated | s::WorkerOp::WasmPark => return self.expr(args.remove(0), locals),
                s::WorkerOp::GateNew | s::WorkerOp::Gate => c::Value::Unreachable,
                s::WorkerOp::Cancel | s::WorkerOp::Ready | s::WorkerOp::Token => c::Value::Unreachable,
                s::WorkerOp::Inline => c::Value::Worker(Box::new(self.expr(args.remove(0),locals)?)),
            },
            s::Value::Foreign(symbol,_)=>return Err(Diagnostic::new("W0403", 0..0, format!("`{symbol}` is a C function (`trusted extern fn`), which requires a native target"))),
            s::Value::EmptyAlloc{type_id}=>c::Value::EmptyAlloc{type_id:self.buffer(type_id-1)?+1},
            s::Value::TryAlloc{allocator,capacity,type_id}=>c::Value::TryAlloc{allocator:Box::new(self.expr(*allocator,locals)?),capacity:Box::new(self.expr(*capacity,locals)?),type_id:self.buffer(type_id-1)?+1},
            s::Value::Storage{op,receiver,index,value,buffer}=>c::Value::Storage{op,receiver:Box::new(self.expr(*receiver,locals)?),index:Box::new(self.expr(*index,locals)?),
                value:value.map(|v|self.expr(*v,locals).map(Box::new)).transpose()?,buffer:self.buffer(buffer)?},
        };
        Ok(c::Expr{ty,kind})
    }
    fn arm(&mut self,a:s::Arm,locals:&[u32])->Result<Arm> {
        Ok(Arm{payload:self.ty(a.payload)?,binding:a.binding.map(|id|locals[id as usize]),body:self.block(a.body,locals)?})
    }
    fn block(&mut self,body:Vec<s::Stmt>,locals:&[u32])->Result<Vec<c::Stmt>> {
        body.into_iter().map(|stmt| Ok(match stmt {
            s::Stmt::Set(id,e)=>c::Stmt::Set(locals[id as usize],self.expr(e,locals)?),
            s::Stmt::StorePlace(site, p,op,e)=>c::Stmt::StorePlace(site, self.place(p,locals)?,op,self.expr(e,locals)?),
            s::Stmt::Eval(e)=>c::Stmt::Eval(self.expr(e,locals)?),
            s::Stmt::Return(e,expired,_)=>c::Stmt::Return(self.expr(e,locals)?,expired),
            s::Stmt::Expire(ids)=>c::Stmt::Expire(ids),
            s::Stmt::Replace(id,p,e)=>c::Stmt::Replace(id,self.place(p,locals)?,self.expr(e,locals)?),
            s::Stmt::If(c,a,b)=>c::Stmt::If(self.expr(c,locals)?,self.block(a,locals)?,self.block(b,locals)?),
            s::Stmt::While(c,b,_)=>c::Stmt::While(self.expr(c,locals)?,self.block(b,locals)?),
            s::Stmt::Break=>c::Stmt::Break,s::Stmt::Trap(_)=>c::Stmt::Trap,s::Stmt::Continue=>c::Stmt::Continue,
            s::Stmt::Match{value,arms} if matches!(value.ty,s::Ty::Borrow{..})=>{
                let s::Ty::Borrow{pointee,..}=value.ty else { unreachable!() };
                let sum=self.ty(pointee.ty())?;
                let offsets=self.layouts.sum(sum).filter(|sum|sum.stored.is_some()).ok_or_else(||error("a match through a reference needs a sum that can be stored"))?
                    .arm_offsets.iter().map(|offset|u32::try_from(*offset).map_err(|_|error("variant offset exceeds memory32"))).collect::<Result<Vec<_>>>()?;
                c::Stmt::MatchRef{value:self.expr(value,locals)?,offsets,arms:arms.into_iter().map(|a|self.arm(a,locals)).collect::<Result<_>>()?,tag:None} },
            s::Stmt::Match{value,arms}=>c::Stmt::Match{value:self.expr(value,locals)?,arms:arms.into_iter().map(|a|self.arm(a,locals)).collect::<Result<_>>()?},
        })).collect()
    }
    fn function(&mut self,f:s::Function)->Result<c::Function> {
        let mut ranges=Vec::new();let mut locals=Vec::new();
        for local in &f.locals {
            debug_assert_eq!(local.id as usize,ranges.len());
            let _=local.span; // semantic source position never becomes physical identity
            ranges.push(locals.len() as u32); let t=self.ty(local.ty)?;locals.extend(self.layouts.flat(t));
        }
        let mut params=Vec::new(); for t in f.params {let t=self.ty(t)?;params.extend(self.layouts.flat(t));}
        if params.len()>MOST_SLOTS {return Err(Diagnostic::new("W0401",0..0,"at most 256 scalar parameters"));}
        let result=self.ty(f.result)?;
        if self.layouts.flat(result).len()>MOST_SLOTS {return Err(Diagnostic::new("W0401",0..0,"a result holds at most 256 numbers: return more through `&mut`"));}
        self.indexed.clear();
        let body=self.block(std::sync::Arc::unwrap_or_clone(f.body),&ranges)?;
        // Arrays indexed in place join the addressed locals in the frame (benchmark: `a[i]` on a
        // [U64; 16] chose among 16 locals, 4.6x slower than the same array through a slice).
        let indexed=std::mem::take(&mut self.indexed);
        let addressed=f.addressed.into_iter().chain(indexed).collect::<std::collections::BTreeSet<_>>().into_iter()
            .map(|id|Ok((ranges[id as usize],self.ty(f.locals[id as usize].ty)?))).collect::<Result<BTreeMap<_,_>>>()?;
        let frame=Frame::plan(&addressed,&self.layouts)?;
        // A frame larger than the whole stack could never be entered: say so here rather than trap
        // at the call (a [U64; 256] is 2 KiB; the default stack is 1 KiB). A function that may pause
        // runs only on a task's stack, chosen when the task is spawned, and is checked as it runs.
        let stack=super::allocator::heap().stack as u64;
        if frame.bytes as u64>stack && !f.suspends {return Err(Diagnostic::new("W0401",0..0,format!("a function's frame needs {} bytes, more than the {stack}-byte stack: build with a larger `--stack-bytes`",frame.bytes)));}
        // What lives in the frame is read and written there, not in its locals: only the others
        // count (an indexed [U8; 256] is one place in memory, not 256 locals).
        if (0..locals.len() as u32).filter(|slot|!frame.slots.contains_key(slot)).count()>1024 {return Err(Diagnostic::new("W0401",0..0,"at most 1024 scalar locals outside the frame: index a large array in place, or keep it in a Vec"));}
        let steps=f.steps.iter().map(|id|ranges[*id as usize]).collect();
        // A marked local keeps its mark only where its first slot is its own: a local with no
        // slots would share its number with the next one, which a source local could be.
        let overwrites=f.overwrites.iter().map(|id|ranges[*id as usize]).filter(|start|ranges.iter().filter(|other|*other==start).count()==1).collect();
        Ok(c::Function{params,result,locals,body,frame,steps,overwrites})
    }
}
pub(super) fn program(mut program:s::Program)->Result<c::Program> {
    let main_parameters=program.main_parameters;
    let secret_slots=std::mem::take(&mut program.secret_slots);
    lower_plan(crate::compiler::instances::prepare(program)?,main_parameters,secret_slots,true)
}

pub(super) fn apply_proofs(program: &mut c::Program, proved: &std::collections::BTreeSet<u32>) {
    use crate::compiler::scalar_vc::{INDEX_PROVED, SLICE_PROVED, UNREACHABLE_PROVED};
    let flags = |bit| program.definitions.iter().map(|d| proved.contains(&(d | bit))).collect();
    program.proved_arithmetic = flags(0);
    program.proved_index = flags(INDEX_PROVED);
    program.proved_slices = flags(SLICE_PROVED);
    program.proved_unreachable = flags(UNREACHABLE_PROVED);
}

/// Keep interpolation labels stable when a preceding edit shifts source offsets.
fn interpolation_backtrace_name(definition: &str, display_name: &str) -> Option<String> {
    let definition = definition.split('@').next()?.strip_prefix("Format#")?;
    let (_, operation) = definition.split_once('.')?;
    let mut name = format!("interpolation.{operation}");
    if let Some(arguments) = display_name.find('<') {
        name.push_str(&display_name[arguments..]);
    }
    Some(name)
}

#[cfg(test)]
#[test]
fn interpolation_backtrace_labels_keep_types_and_ignore_offsets() {
    for offset in [11, 243] {
        let definition = format!("Format#{offset}.push_onto@main");
        let display_name = format!("Format{offset}.push_onto<U64, U8>");
        assert_eq!(interpolation_backtrace_name(&definition, &display_name).as_deref(),
            Some("interpolation.push_onto<U64, U8>"));
    }
    assert_eq!(interpolation_backtrace_name("Format11.push_onto", "Format11.push_onto"), None);
}

pub(super) fn lower_plan(plan:crate::compiler::instances::Plan, main_parameters:usize, secret_slots:Vec<(String,crate::compiler::host::SlotKind)>, executable:bool)->Result<c::Program> {
    let main_params=plan.instances.get(plan.main as usize).map(|i|i.function.locals.iter().take(main_parameters).map(|l|l.ty).collect::<Vec<_>>()).unwrap_or_default();
    // What each emitted function holds, by name: a refusal below says which one imports it.
    let holders=plan.instances.iter().map(|i|(i.function.name.split('#').next().unwrap_or("").split('@').next().unwrap_or("").to_string(),
        i.function.locals.iter().find_map(|l|l.span).map(|(s,e)|s..e).unwrap_or(0..0),i.function.locals.iter().map(|l|l.ty).collect::<Vec<_>>())).collect::<Vec<_>>();
    let n=plan.definitions.len();let m=plan.instances.len();let total=plan.definitions.iter().map(|f|f.checks).sum::<u32>();
    let checks=plan.definitions.iter().enumerate().map(|(id,f)|{
        let count=plan.instances.iter().filter(|i|i.definition.0 as usize==id).count();
        format!("{{\"name\":\"{}\",\"checks\":{},\"instances\":{count}}}",f.name,f.checks)
    }).collect::<Vec<_>>().join(",");
    let receipt=format!("{{\"contract\":\"witchy.logical-body.v2\",\"selected_definitions\":{n},\"checked_bodies\":{total},\"concrete_instances\":{m},\"body_checks\":[{checks}]}}");
    let instance_receipt=plan.instances.iter().enumerate().map(|(ordinal,i)|{
        let name=&plan.definitions[i.definition.0 as usize].name;
        let args=i.arguments.iter().map(|t|Ok(format!("\"{}\"",plan.types.type_name(*t)?))).collect::<Result<Vec<_>>>()?.join(",");
        Ok(format!("{{\"definition\":\"{name}\",\"type_arguments\":[{args}],\"ordinal\":{ordinal}}}"))
    }).collect::<Result<Vec<_>>>()?.join(",");
    let selected=plan.definitions.iter().map(|f|(f.name.clone(),f.checked_nodes)).collect();
    let definitions=plan.instances.iter().map(|i|i.definition.0).collect::<Vec<_>>();
    let (names, backtrace_names) = plan.instances.iter().map(|instance| {
        let name = plan.instance_name(instance);
        let definition = &plan.definitions[instance.definition.0 as usize].name;
        let backtrace = interpolation_backtrace_name(definition, &name);
        (name, backtrace)
    }).unzip();
    let mut lower=Lower{types:&plan.types,layouts:Layouts::default(),mapping:HashMap::new(),pointee_layouts:HashMap::new(),waiting:vec![],depth:0,tasks:None,indexed:Default::default(),building:vec![],forward:HashMap::new()};lower.layouts.initialize(&plan.types);
    // A library may name `Console<Read>` in functions the program never reaches: the module
    // imports the input function only when an emitted function holds the grant or a reference to it.
    let input=plan.instances.iter().any(|i|i.function.locals.iter().any(|l|matches!(l.ty,s::Ty::Input|s::Ty::Borrow{pointee:s::Pointee::Input,..})));
    lower.layouts.input(input);
    // Likewise output (2026-11-22: `import net` names `Console<Write>` in functions a program
    // with no Console never reaches, and its module imported the print functions, which a run
    // that grants no output refuses at launch).
    let output=plan.instances.iter().any(|i|i.function.locals.iter().any(|l|matches!(l.ty,s::Ty::Console|s::Ty::Borrow{pointee:s::Pointee::Console,..})));
    lower.layouts.output(output);
    // Likewise the file imports: present when an emitted function holds a directory or file.
    let mut host=[false;super::imports::Family::ALL.len()];
    for local in plan.instances.iter().flat_map(|i|i.function.locals.iter()) {
        if let s::Ty::Host(h)|s::Ty::Borrow{pointee:s::Pointee::Host(h),..}=local.ty && h.imported() { host[h.family().ordinal()]=true; }
    }
    // A refusal found while laying out a declared type has no position: it names the type.
    // It is placed where the type was first written, when that is known.
    let in_type=|t:s::Ty,at:Option<std::ops::Range<usize>>,e:Diagnostic| match plan.types.type_name(t) {
        Ok(name) if e.span==(0..0) && !e.message.starts_with("the whole program") && !e.message.starts_with("in type `") =>
            Diagnostic::new(e.code,at.unwrap_or(0..0),format!("in type `{name}`: {}",e.message)),
        _=>e };
    for entry in &plan.types.order {
        match *entry {
            LayoutEntry::Value(t) if plan.types.concrete(t) && !matches!(t, s::Ty::Sum(_)) => {
                lower.ty(t).map_err(|e| in_type(t, plan.types.site(t), e))?;
            }
            LayoutEntry::Element(id) if plan.types.concrete(plan.types.element_layouts()[id as usize].element) => {
                let element = plan.types.element_layouts()[id as usize].element;
                lower.element_layout(id).map_err(|e| in_type(element, plan.types.element_site(id).or_else(|| plan.types.site(element)), e))?;
            }
            _ => {}
        }
    }
    for t in plan.constant_limits.iter().chain(plan.instances.iter().flat_map(|i|i.function.element_limits.iter())) {let t=lower.ty(*t)?;
        if lower.layouts.flat(t).len()>super::allocator::ELEMENT_CARRIERS {
            return Err(Diagnostic::new("W0401",0..0,"initialized allocation operations require at most 254 element carriers"));
        }
    }
    for entry in &plan.types.order {
        if let LayoutEntry::Value(t) = *entry && plan.types.concrete(t) {
            lower.ty(t).map_err(|e| in_type(t, plan.types.site(t), e))?;
        }
    }
    // Likewise the allocator and the heap: a library may name `Allocator` or an Allocation in
    // functions the program never reaches (`Show.push_on`), and a program that never holds one
    // must run without an allocator grant.
    let holds=|wanted:&dyn Fn(s::Ty)->bool| plan.instances.iter().any(|i|i.function.locals.iter().any(|l| wanted(l.ty) || matches!(l.ty,s::Ty::Borrow{pointee,..} if wanted(pointee.ty()))));
    let allocator=holds(&|t| t==s::Ty::Allocator);
    let heap=allocator || holds(&|t| matches!(t,s::Ty::Allocation(_)) || plan.types.get(t).is_some_and(|a| a.fields.iter().any(|f| matches!(f.ty,s::Ty::Allocation(_)))));
    // A body nothing reaches is not emitted, but the limits its types decide hold for it as for
    // any other, so a function is not refused only once something calls it: 256 numbers of
    // parameters and of result, and 1024 locals outside the frame. Arrays are left out of that
    // count here, since one indexed in place lives in the frame and only lowering says which:
    // the count never refuses what lowering would accept. Laid out apart, so nothing about these
    // bodies reaches the module (an Allocation one names must not make it import the allocator).
    let mut probe=Lower{types:&plan.types,layouts:Layouts::default(),mapping:HashMap::new(),pointee_layouts:HashMap::new(),waiting:vec![],depth:0,tasks:None,indexed:Default::default(),building:vec![],forward:HashMap::new()};
    for i in &plan.unreached {
        let name=i.function.name.split('#').next().unwrap_or("").split('@').next().unwrap_or("").to_string();
        let at=i.function.locals.iter().find_map(|l| l.span).or(Some(i.function.span).filter(|span| *span!=(0,0))).map(|(s,e)| s..e).unwrap_or(0..0);
        let refuse=|message:&str| Diagnostic::new("W0401",at.clone(),format!("in `{name}`: {message}"));
        let mut params=0;
        for t in &i.function.params { let t=probe.ty(*t)?; params+=probe.layouts.flat(t).len(); }
        if params>MOST_SLOTS { return Err(refuse("at most 256 scalar parameters")); }
        let result=probe.ty(i.function.result)?;
        if probe.layouts.flat(result).len()>MOST_SLOTS { return Err(refuse("a result holds at most 256 numbers: return more through `&mut`")); }
        let mut locals=0;
        for local in &i.function.locals {
            if matches!(local.ty, s::Ty::Aggregate(_)) && plan.types.get(local.ty).is_some_and(|a| matches!(a.kind, crate::compiler::semantic_types::Kind::Array(..))) { continue; }
            let t=probe.ty(local.ty)?; locals+=probe.layouts.flat(t).len();
        }
        if locals>1024 { return Err(refuse("at most 1024 scalar locals outside the frame: index a large array in place, or keep it in a Vec")); }
    }
    // A refusal found while laying out one function's instance has no position of its own:
    // it names the function, at its first parameter (from adversarial review round 12).
    let spans=plan.instances.iter().map(|i|i.function.span).collect::<Vec<_>>();
    let functions: Vec<c::Function>=plan.instances.into_iter().map(|i| {
        let name=i.function.name.split('#').next().unwrap_or("").to_string();
        let at=i.function.locals.iter().find_map(|l| l.span).or(Some(i.function.span).filter(|span| *span!=(0,0))).map(|(s,e)| s..e);
        lower.function(i.function).map_err(|e| if e.span==(0..0) && !name.is_empty() {
            let message=format!("in `{name}`: {}",e.message);
            Diagnostic::new(e.code,at.unwrap_or(0..0),message)
        } else { e })
    }).collect::<Result<_>>()?;
    // Reading storage needs no heap: with no allocator and nothing that makes or ends storage, what
    // is read was frozen into the module (docs/wasm-constants.md).
    let heap=allocator || lower.layouts.position_ids || (heap || lower.layouts.allocation_operations)
        && functions.iter().any(|f| super::pause::any_expr(&f.body, &|e| match &e.kind {
            c::Value::TryAlloc{..} | c::Value::EmptyAlloc{..} | c::Value::BoxOp(..) => true,
            c::Value::Storage{op,..} => !matches!(op, StorageOp::GetUnchecked | StorageOp::RefUnchecked | StorageOp::SliceUnchecked | StorageOp::ReadWordUnchecked),
            _ => false,
        }));
    lower.layouts.heap(allocator, heap);
    let mut program=c::Program{functions,main:plan.main,output,input,host,layouts:lower.layouts,semantic_receipt:receipt,
        selected_definitions:selected,instance_receipt:format!("[{instance_receipt}]"),names,backtrace_names,tasks:Default::default(),definitions,secret_slots,proved_index:Vec::new(),proved_sites:Default::default(),proved_slices:Vec::new(),proved_unreachable:Vec::new(),proved_arithmetic:Vec::new()};
    // These families have no root of their own. Import them when a function uses them.
    use super::imports::Family;
    for family in [Family::FileSnapshot, Family::FileSeek, Family::ClockSteady, Family::EnvNames, Family::NetDatagrams, Family::TestClock, Family::Crypto, Family::Reactor] {
        if program.functions.iter().any(|f| super::pause::any_expr(&f.body, &|e| matches!(e.kind, c::Value::Host(op, ..) if op.family() == family))) {
            program.host[family.ordinal()] = true;
        }
    }
    // Functions that may pause are made resumable (pause.rs).
    super::pause::lower(&mut program,&spans)?;
    super::indices::Indices::new(&program).check_function_limit(&program)?;
    if executable { granted_by_main(&plan.types,&main_params,&holders,&program)?; }
    Ok(program)
}

/// Every import a module makes is one a run grants by `main`'s parameters, or one granted to
/// every run: a module the engine would refuse at launch for an import its grants do not cover
/// is refused here instead (2026-11-22: `import net` with no Console built, passed review, and
/// was then rejected at launch). Authority enters only through `main`'s parameters (caps.rs),
/// so what they hold, at any depth, is what a run of this program can be granted.
fn granted_by_main(types:&Types, params:&[s::Ty], holders:&[(String,std::ops::Range<usize>,Vec<s::Ty>)], program:&c::Program)->Result<()> {
    fn walk(types:&Types, ty:s::Ty, out:&mut Vec<s::Ty>, seen:&mut std::collections::BTreeSet<u32>, depth:usize) {
        if depth>256 { return; }
        match ty {
            s::Ty::Console|s::Ty::Input|s::Ty::Allocator|s::Ty::Host(_) => out.push(ty),
            s::Ty::Borrow{pointee,..} => if !matches!(pointee,s::Pointee::Param(..)) { walk(types,pointee.ty(),out,seen,depth+1) },
            s::Ty::Aggregate(id) => if seen.insert(id) { for field in types.get(ty).map(|a| a.fields.as_slice()).unwrap_or_default() { walk(types,field.ty,out,seen,depth+1); } },
            s::Ty::Sum(id) => if seen.insert(u32::MAX-id) { for arm in types.sum(ty).map(|s| s.arms.as_slice()).unwrap_or_default() { walk(types,*arm,out,seen,depth+1); } },
            _ => {}
        }
    }
    let mut held=Vec::new(); let mut seen=Default::default();
    for p in params { walk(types,*p,&mut held,&mut seen,0); }
    // Named at the first emitted function holding it (a `nopanic fn` is emitted though `main`
    // does not reach it).
    let refuse=|what:&str, wanted:&dyn Fn(s::Ty)->bool| {
        let mut held_by=Vec::new();
        let found=holders.iter().find(|(_,_,locals)| locals.iter().any(|t| { held_by.clear(); walk(types,*t,&mut held_by,&mut Default::default(),0); held_by.iter().any(|t| wanted(*t)) }));
        let (at,who)=found.map_or((0..0,String::new()),|(name,at,_)|(at.clone(),format!(" (`{name}` holds it)")));
        Err(Diagnostic::new("W0401",at,format!("the module would import {what}{who}, which no parameter of `main` grants, so every run would refuse it at launch: give `main` that capability, or leave out what uses it")))
    };
    if program.output && !held.contains(&s::Ty::Console) { return refuse("the output functions (`Console<Write>`)",&|t| t==s::Ty::Console); }
    if program.input && !held.contains(&s::Ty::Input) { return refuse("the input functions (`Console<Read>`)",&|t| t==s::Ty::Input); }
    if program.layouts.uses_heap() && !held.contains(&s::Ty::Allocator) { return refuse("the allocator (`Allocator`)",&|t| t==s::Ty::Allocator); }
    for family in super::imports::Family::ALL {
        // Public crypto needs no grant. The snapshot query shares the checked Files grant.
        if family.authorize().is_none() || !program.host[family.ordinal()] { continue; }
        if !held.iter().any(|t| matches!(t,s::Ty::Host(h) if h.imported() && h.family()==family)) { return refuse(&format!("the {family:?} host functions"),&|t| matches!(t,s::Ty::Host(h) if h.imported() && h.family()==family)); }
    }
    Ok(())
}

/// The evaluator uses the backend's offsets, including the overlapping arms
/// of a stored sum. Each returned cell is one logical carrier.
/// The arm of a sum that is a null address, when the other is only an address.
pub(in crate::compiler) fn frozen_zero_arm(types: &Types, ty: s::Ty) -> Result<Option<u8>> {
    let (layouts, ty) = lowered_alone(types, ty)?;
    Ok(layouts.sum(ty).and_then(|sum| sum.zero_arm))
}

pub(in crate::compiler) fn frozen_layout(types: &Types, element: s::Ty) -> Result<(usize, Vec<(usize, usize)>)> {
    let (layouts, ty) = lowered_alone(types, element)?;
    let (size, _) = layouts.storage(ty)?;
    let cells = layouts.cells(ty)?.into_iter().map(|cell| {
        Ok((cell.byte_offset as usize, layouts.storage(cell.ty)?.0 as usize))
    }).collect::<Result<Vec<_>>>()?;
    Ok((size as usize, cells))
}

fn lowered_alone(types: &Types, element: s::Ty) -> Result<(Layouts, c::Ty)> {
    let mut lower = Lower { types, layouts: Layouts::default(), mapping: HashMap::new(),
        pointee_layouts: HashMap::new(), waiting: vec![], depth: 0, tasks: None,
        indexed: Default::default(), building: vec![], forward: HashMap::new() };
    lower.layouts.initialize(types);
    let ty = lower.ty(element)?;
    Ok((lower.layouts, ty))
}

#[cfg(test)]
pub(super) fn test_layouts(source:&str, requests:&[crate::ast::Type])->Result<(Layouts,Vec<c::Ty>)> {
    let syntax=crate::compiler::parse(source)?; let mut types=Types::new(&syntax)?;
    let ids=requests.iter().map(|t|types.ty(t)).collect::<Result<Vec<_>>>()?;
    let mut lower=Lower{types:&types,layouts:Layouts::default(),mapping:HashMap::new(),pointee_layouts:HashMap::new(),waiting:vec![],depth:0,tasks:None,indexed:Default::default(),building:vec![],forward:HashMap::new()};lower.layouts.initialize(&types);
    for entry in &types.order {
        match *entry {
            LayoutEntry::Value(t) => { lower.ty(t)?; }
            LayoutEntry::Element(id) => { lower.element_layout(id)?; }
        }
    }
    let ids=ids.into_iter().map(|t|lower.ty(t)).collect::<Result<_>>()?;
    Ok((lower.layouts,ids))
}

#[cfg(test)]
mod granted_tests {
    fn lowered(source:&str)->Result<super::c::Program,crate::diagnostic::Diagnostic> {
        let syntax=crate::compiler::parse(source)?; super::program(crate::compiler::check::program(&syntax)?)
    }
    /// A function that prints, which `main` never reaches, does not make the module import the
    /// output functions (2026-11-22: `import net` with no Console was rejected at launch).
    #[test]
    fn output_is_imported_only_when_a_reached_function_holds_the_console() {
        let unreached="fn shout(console: &Console<Write>):\n    console.print_int(1)\n\nfn main(clock: Clock):\n    let now = clock.now_ms()\n";
        let program=lowered(unreached).expect("lowers");
        assert!(!program.output, "no reached function holds a Console");
        let reached="fn shout(console: &Console<Write>):\n    console.print_int(1)\n\nfn main(console: Console<Write>):\n    shout(&console)\n";
        assert!(lowered(reached).expect("lowers").output);
    }
    /// A module importing what no parameter of `main` grants is refused at build, not at launch:
    /// a `nopanic fn` is emitted though `main` does not reach it, and it holds a Clock.
    #[test]
    fn an_import_main_cannot_be_granted_is_refused_at_build() {
        let source="nopanic fn tick(clock: &Clock) -> U64:\n    return clock.now_ms()\n\nfn main():\n    return\n";
        let refusal=lowered(source).err().map(|e| e.message.to_string()).unwrap_or_default();
        assert!(refusal.contains("which no parameter of `main` grants"), "{refusal}");
        assert!(lowered("nopanic fn tick(clock: &Clock) -> U64:\n    return clock.now_ms()\n\nfn main(clock: Clock):\n    let n = tick(&clock)\n").is_ok());
    }
}
