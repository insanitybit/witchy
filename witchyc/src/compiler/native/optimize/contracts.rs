//! Potential changes for each reported pass. A concrete edit may affect
//! only a subset. Logical inputs remain immutable during native lowering.
//! Invalidations name facts that must be refreshed or discarded before reuse.
pub(super) struct Contract {
    pub name: &'static str,
    pub requires: &'static str,
    pub reads: &'static str,
    pub writes: &'static str,
    pub invalidates: &'static str,
    pub charges: &'static str,
    pub consumers: &'static str,
}

pub(super) const STDIO: Contract = Contract {
    name: "stdio",
    requires: "admitted plan,worker call closure",
    reads: "stream uses,foreign calls,grants",
    writes: "runtime entry points,private input cursor",
    invalidates: "none",
    charges: "one reader per module,ordinary inline budget",
    consumers: "lower,inline",
};

pub(super) const FILTERED: Contract = Contract {
    name: "filtered",
    requires: "guarded byte pair,scalar induction,private append",
    reads: "initialized input,branch outcomes,stack descriptor",
    writes: "packed copy,descriptor length,loop backedge",
    invalidates: "control,arguments,definitions,uses",
    charges: "function visits,walk length,expansion",
    consumers: "late counts,frames,Cranelift",
};

pub(super) const TABLE_SEARCH: Contract = Contract {
    name: "tablesearch",
    requires: "bounded search,initialized integer or binary64 table,read-only comparison",
    reads: "incoming arguments,loop updates,loan extent,range",
    writes: "packed comparisons,first match,loop exit",
    invalidates: "control,arguments,definitions,uses",
    charges: "function visits,table length,expansion",
    consumers: "late counts,frames,Cranelift",
};

pub(super) const THRESHOLDS: Contract = Contract {
    name: "thresholds",
    requires: "bounded integer,monotone binary64 division,invariant threshold",
    reads: "value ranges,loan extents,dominance,loop nesting",
    writes: "integer predicate,optional private cutoff table",
    invalidates: "control,arguments,definitions,uses",
    charges: "body size,frame bytes,setup growth",
    consumers: "induction,alias,scalar,Cranelift",
};

pub(super) const WORD_STATE: Contract = Contract {
    name: "wordstate",
    requires: "initialized exclusive scalar loan,complete write set",
    reads: "post-inline control,addresses,call effects",
    writes: "initial load,block arguments,forwarded loads",
    invalidates: "arguments,definitions,uses",
    charges: "body size,edge arguments",
    consumers: "ranges,alias,scalar,Cranelift",
};

pub(super) const CALLEE_ORDER: Contract = Contract {
    name: "calleeorder",
    requires: "complete ordinary call graph,selective inlining",
    reads: "specialized calls,priority groups",
    writes: "remaining lowering order",
    invalidates: "none",
    charges: "instances and ordinary calls",
    consumers: "inline,loanvalues",
};

pub(super) const FIELD_LOADS: Contract = Contract {
    name: "fieldloads",
    requires: "initialized aggregate element or admitted direct loan",
    reads: "field byte offsets,element stride,original bounds site,loan extent",
    writes: "deletable loads at the original address",
    invalidates: "none",
    charges: "element cells",
    consumers: "inline,regions,Cranelift",
};

pub(super) const TRAVERSALS: Contract = Contract {
    name: "traversals",
    requires: "finite unsigned induction,acyclic interior,one advancing cursor",
    reads: "reachable joins,step,all path effects,load flags",
    writes: "exit edge,final cursor",
    invalidates: "flow,uses,loops",
    charges: "instructions,interior blocks",
    consumers: "Cranelift",
};

pub(super) const PAYLOADS: Contract = Contract {
    name: "payloads",
    requires: "accessible ordinary loads,one consuming arm,no intervening observer or clobber",
    reads: "typed take,descriptor projection,uses,unique incoming edges",
    writes: "load placement",
    invalidates: "instruction order",
    charges: "take groups,instructions,edge operands,placement walks",
    consumers: "inline,Cranelift",
};

pub(super) const FIELD_CYCLE: Contract = Contract {
    name: "fieldcycle",
    requires: "direct mutable loan,unchanged field address,complete write set",
    reads: "entry loop,access widths,call effects",
    writes: "initial load,field arguments,forwarded loads",
    invalidates: "arguments,definitions,uses",
    charges: "reachable body,edge arguments",
    consumers: "induction,lateedges,selects,Cranelift",
};

pub(super) const STATE_WORDS: Contract = Contract {
    name: "statewords",
    requires: "initialized exclusive fields,known store roots,synchronous calls",
    reads: "post-inline control,loan projections,owner offsets,call effects,liveness",
    writes: "field arguments,entry loads,live refreshes,forwarded loads,stores at observers",
    invalidates: "arguments,definitions,uses,control after trap splitting",
    charges: "body size,fields,edges,refresh sites,conditional exits",
    consumers: "induction,lateedges,selects,Cranelift",
};

pub(super) const BYTE_OUTPUT: Contract = Contract {
    name: "byteoutput",
    requires: "no workers or foreign code,stdout grant",
    reads: "backward branches,runtime call,buffer bounds",
    writes: "guarded byte or slice,length,combined call",
    invalidates: "flow,uses,memory",
    charges: "blocks,body size,growth",
    consumers: "Cranelift",
};

pub(super) const WORKER_OUTPUT: Contract = Contract {
    name: "workeroutput",
    requires: "sole output producer,no foreign code,stdout grant",
    writes: "guarded byte or slice,atomic length,combined call",
    ..BYTE_OUTPUT
};

pub(super) const INPUT_RUNS: Contract = Contract {
    name: "inputruns",
    requires: "private byte input,inlining",
    reads: "buffer state,neutral path,append extent",
    writes: "vector prefix,cursor,append length",
    invalidates: "control flow,definitions,memory",
    charges: "paths,body size,growth",
    consumers: "induction,scalar",
};

pub(super) const BYTE_TABLE: Contract = Contract {
    name: "bytetable",
    requires: "private byte argument,finalized body",
    reads: "control,operands,immutable literals",
    writes: "byte conversion summary",
    invalidates: "none",
    charges: "instructions,literal lookups,evaluated instructions and arguments",
    consumers: "caller lowering",
};

pub(super) const CALLS: Contract = Contract {
    name: "calls",
    requires: "admitted plan",
    reads: "arguments,uses,layout",
    writes: "private signatures",
    invalidates: "physical demand,call costs",
    charges: "local nodes,expressions,result edges",
    consumers: "storage,lower,inline,scan",
};

pub(super) const WRITERS: Contract = Contract {
    name: "writers",
    requires: "private signatures,source leaves",
    reads: "borrowed parameters,wrapper statements,call targets",
    writes: "lowering order",
    invalidates: "candidate availability",
    charges: "candidate bodies and up to eight dependency checks each",
    consumers: "regions,effects,inline",
};

pub(super) const DEPENDENCIES: Contract = Contract {
    name: "dependencies",
    requires: "private signatures,unresolved predicates",
    reads: "specialized scalar calls",
    writes: "lowering order",
    invalidates: "candidate availability",
    charges: "instances,logical nodes",
    consumers: "inline,conditions",
};

pub(super) const ARITHMETIC: Contract = Contract {
    name: "arithmetic",
    requires: "verified functions",
    reads: "bindings,operands,callee bodies",
    writes: "argument latency,division counts,product factors",
    invalidates: "loop costs,reduction recipes",
    charges: "expressions,bindings",
    consumers: "unroll,reductions",
};

pub(super) const WIDEN: Contract = Contract {
    name: "widen",
    requires: "verified functions",
    reads: "private targets,bindings,fields,conversions",
    writes: "unsigned extension summaries",
    invalidates: "dependent predicates,fold recipes",
    charges: "wrapper bodies",
    consumers: "conditions,fold,stream",
};

pub(super) const CONDITIONS: Contract = Contract {
    name: "conditions",
    requires: "verified functions",
    reads: "predicates,callees,private inputs,unsigned extension summaries,final private CLIF",
    writes: "predicate summaries,filter summaries",
    invalidates: "dependent predicate summaries",
    charges: "summary visits,lowered instructions,typed visits",
    consumers: "conditions,scan,fold,unswitch,stream,mapcalls",
};

pub(super) const AGGREGATES: Contract = Contract {
    name: "aggregates",
    requires: "private layout",
    reads: "places,loans,lifetimes",
    writes: "storage plan",
    invalidates: "physical roots,escape",
    charges: "place visits",
    consumers: "lower,regions",
};

pub(super) const DIVISORS: Contract = Contract {
    name: "divisors",
    requires: "proved operation",
    reads: "operands,proof sites",
    writes: "division sequence",
    invalidates: "definitions,ranges",
    charges: "expression visits",
    consumers: "scalar,quotient",
};

pub(super) const SHIFTS: Contract = Contract {
    name: "shifts",
    requires: "typed operands",
    reads: "width,shift count",
    writes: "shift sequence",
    invalidates: "definitions,ranges",
    charges: "expression visits",
    consumers: "scalar",
};

pub(super) const FIELD_WORDS: Contract = Contract {
    name: "fieldwords",
    requires: "adjacent plain fields in one indexed word,little endian",
    reads: "access widths,addresses,alias regions,evaluation order",
    writes: "word loads and stores,field packing and extraction",
    invalidates: "definitions,uses,access widths",
    charges: "function visits,expansion",
    consumers: "recursion splitting,Cranelift",
};

pub(super) const PAIR_BITS: Contract = Contract {
    name: "pairbits",
    requires: "corresponding integer lanes,matching shifts and constants",
    reads: "post-inline word definitions,vector producers,bit masks",
    writes: "packed integer expressions",
    invalidates: "definitions,uses",
    charges: "function visits,bounded expression trees,expansion",
    consumers: "Cranelift",
};

pub(super) const PAIR_FOLDS: Contract = Contract {
    name: "pairfolds",
    requires: "scalar operands,independent sums,two incoming jumps",
    reads: "lane definitions,all uses,loop arguments",
    writes: "block parameters,jump arguments,scalar arithmetic,projections",
    invalidates: "arguments,definitions,uses",
    charges: "instruction and operand visits,expansion",
    consumers: "Cranelift",
};

pub(super) const PAIRS: Contract = Contract {
    name: "pairs",
    requires: "private carriers,scalar recurrence,dense stack arrays,constant layout or fresh cell",
    reads: "lane dependencies,types,loop inputs,exits,storage cells",
    writes: "packed values,guarded loop prefix,store width,fill stride",
    invalidates: "definitions,uses,flow",
    charges: "tree visits,growth",
    consumers: "scalar,codegen",
};

pub(super) const DISPATCH: Contract = Contract {
    name: "dispatch",
    requires: "final branch targets",
    reads: "table index,default,guard,scalar exits",
    writes: "unsigned range branches,packed constant results",
    invalidates: "definitions,flow,uses",
    charges: "body visits,table entries,exit comparisons,growth",
    consumers: "codegen",
};

pub(super) const LOOP_BOUNDS: Contract = Contract {
    name: "loopbounds",
    requires: "single entry,loop arguments",
    reads: "checked relations,backedges,forwarding joins",
    writes: "validated header,cold iteration,conditional traps",
    invalidates: "definitions,flow,loop facts,uses",
    charges: "body visits,growth",
    consumers: "codegen",
};

pub(super) const EXTENTS: Contract = Contract {
    name: "extentguards",
    requires: "typed loop,scalar storage",
    reads: "invariant extent,induction,ordered branches,checked sites",
    writes: "guarded arithmetic,original checked fallback",
    invalidates: "flow,loop facts,uses",
    charges: "loop visits,growth",
    consumers: "lower,induction",
};

pub(super) const UNSWITCH: Contract = Contract {
    name: "unswitch",
    requires: "typed loop",
    reads: "conditions,writes,exits",
    writes: "versioned control",
    invalidates: "flow,loop facts,uses",
    charges: "loop visits,growth",
    consumers: "lower,induction",
};

pub(super) const REDUCTIONS: Contract = Contract {
    name: "reductions",
    requires: "typed recurrence",
    reads: "bounds,dependencies,trip",
    writes: "partial accumulators",
    invalidates: "induction,ranges,uses",
    charges: "loop visits,growth",
    consumers: "induction,scalar",
};

pub(super) const FOLD: Contract = Contract {
    name: "fold",
    requires: "typed loop",
    reads: "extent,accesses,recurrence",
    writes: "vector prefix,tail",
    invalidates: "loop facts,definitions,memory",
    charges: "loop visits,growth",
    consumers: "induction,scalar",
};

pub(super) const SCAN: Contract = Contract {
    name: "scan",
    requires: "typed loop",
    reads: "extent,predicates,accesses,shared parameters,adapter inventory",
    writes: "vector prefix,tail,private position mask",
    invalidates: "loop facts,definitions,memory",
    charges: "private signature planning,loop visits,growth",
    consumers: "private calls,induction,scalar",
};

pub(super) const UNROLL: Contract = Contract {
    name: "unroll",
    requires: "typed loop",
    reads: "trip,exits,local pressure,constant control values,array indices",
    writes: "loop copies",
    invalidates: "loop facts,definitions,memory",
    charges: "loop visits,growth",
    consumers: "induction,scalar",
};

pub(super) const CARRIES: Contract = Contract {
    name: "carries",
    requires: "simplified scalar operations",
    reads: "wrapping arithmetic,unsigned comparisons,operand order",
    writes: "double-width arithmetic",
    invalidates: "definitions,uses",
    charges: "instructions,word pairs",
    consumers: "Cranelift",
};

pub(super) const TAIL_CALLS: Contract = Contract {
    name: "tailcalls",
    requires: "lowered direct calls,ordinary stack,no indirect result",
    reads: "signature,entry arguments,return suffixes,storage",
    writes: "self edges,header arguments,deferred sum or integer fold",
    invalidates: "flow,definitions,uses,call sites",
    charges: "instructions,values,growth",
    consumers: "inline,ranges,regions,scalar",
};

pub(super) const RECURSIVE_ENTRY: Contract = Contract {
    name: "splitrecursion",
    requires: "folded read-only self recursion or storage-free branching recursion with a total entry",
    reads: "entry,test,base,live values,self call",
    writes: "private continuation,inline base path",
    invalidates: "flow,definitions,uses,call sites",
    charges: "instructions,values,clone growth",
    consumers: "Cranelift",
};

pub(super) const LATE_COUNTS: Contract = Contract {
    name: "latecounts",
    requires: "simplified inlined body",
    reads: "byte access,induction,conditional increment,loop invariants",
    writes: "guarded vector prefix",
    invalidates: "flow,definitions,uses,memory",
    charges: "instructions,growth",
    consumers: "Cranelift",
};

pub(super) const WORD_LOOPS: Contract = Contract {
    name: "wordloops",
    requires: "simplified control flow",
    reads: "unsigned bounds,induction,word operations,one-bit carry,shift recurrences",
    writes: "loop prefix,shift counts",
    invalidates: "flow,definitions,uses,memory",
    charges: "instructions,growth",
    consumers: "Cranelift",
};

pub(super) const EFFECTS: Contract = Contract {
    name: "effects",
    requires: "verified summaries",
    reads: "arguments,clobbers,roots",
    writes: "call results",
    invalidates: "uses,call costs",
    charges: "call analysis visits",
    consumers: "regions,inline",
};

pub(super) const PRESSURE: Contract = Contract {
    name: "pressure",
    requires: "block-local update,plain loans with exclusive writes",
    reads: "live instructions,field extents,uses,store order,live read intervals",
    writes: "instruction order,paired fields",
    invalidates: "instruction positions,definitions,uses",
    charges: "instructions",
    consumers: "Cranelift",
};

pub(super) const REGIONS: Contract = Contract {
    name: "regions",
    requires: "fresh flow",
    reads: "roots,offsets,writes",
    writes: "memory operations,write summaries",
    invalidates: "forwarding,uses,caller clobbers",
    charges: "region visits",
    consumers: "scalar,callers",
};

pub(super) const LITERALS: Contract = Contract {
    name: "literals",
    requires: "lowered calls",
    reads: "symbols,arguments",
    writes: "inlined definitions",
    invalidates: "flow,uses,roots",
    charges: "instructions,calls,expansion",
    consumers: "captures,edges",
};

pub(super) const SPECIALIZE: Contract = Contract {
    name: "specialize",
    requires: "private callee",
    reads: "arguments,reachable blocks,result tests,recursive edges,promoted fields,live calls",
    writes: "inlined residual,entry continuation,wrapper or recursive step,joined return values",
    invalidates: "flow,uses,call costs,roots",
    charges: "callee visits,clones,growth,nested logical frames",
    consumers: "captures,edges",
};

pub(super) const LOAN_VALUES: Contract = Contract {
    name: "loanvalues",
    requires: "one pending caller,private direct call,plain initialized local",
    reads: "checked loan,uses after inlining,physical parameters",
    writes: "shared word argument,callee loads",
    invalidates: "reader column,definitions,uses",
    charges: "reader budget",
    consumers: "call lowering,stack forwarding,Cranelift",
};

pub(super) const CAPTURES: Contract = Contract {
    name: "captures",
    requires: "inlined body",
    reads: "slots,accesses,escapes,shared word readers",
    writes: "SSA fields,arguments",
    invalidates: "flow,definitions,memory",
    charges: "instructions,edge arguments",
    consumers: "edges,regions",
};

pub(super) const EDGES: Contract = Contract {
    name: "edges",
    requires: "lowered control",
    reads: "tags,dispatch targets",
    writes: "successors,arguments",
    invalidates: "flow,joins,loops",
    charges: "instruction visits",
    consumers: "induction,columns",
};

pub(super) const LATE_EDGES: Contract = Contract {
    name: "lateedges",
    requires: "simplified joins,refreshed dominance",
    charges: "instruction visits,control refreshes",
    consumers: "selects,codegen",
    ..EDGES
};

pub(super) const INDUCTION: Contract = Contract {
    name: "induction",
    requires: "current flow",
    reads: "latches,updates,exits,live calls",
    writes: "arguments,definitions,proposals",
    invalidates: "equivalences,uses,loop facts",
    charges: "call checks,loop visits",
    consumers: "columns,scalar,guards,placement,lateedges,Cranelift",
};

pub(super) const COLUMNS: Contract = Contract {
    name: "columns",
    requires: "current predecessors and dominance",
    reads: "incoming arguments,types,dominating definitions",
    writes: "arguments,aliases",
    invalidates: "equivalences,uses",
    charges: "instructions,column comparisons,forwarded arguments",
    consumers: "ranges,alias,scalar,guards",
};

pub(super) const SCALAR: Contract = Contract {
    name: "scalar",
    requires: "current flow",
    reads: "definitions,joins,ranges,loads,intervening effects,alias regions,plain loan and stack extents",
    writes: "definitions,arguments,successors",
    invalidates: "uses,flow,ranges,forwarding,read sets",
    charges: "instruction visits,read paths",
    consumers: "columns,guards,revisit,regions,selects",
};

pub(super) const REVISIT: Contract = Contract {
    name: "revisit",
    requires: "changed facts",
    reads: "definitions,joins,ranges,loads,intervening effects,alias regions,plain loan and stack extents",
    writes: "definitions,arguments,successors",
    invalidates: "uses,flow,ranges,forwarding,read sets",
    charges: "instruction visits,read paths,waves",
    consumers: "columns,guards,revisit,regions,selects",
};

pub(super) const CONTENTS: Contract = Contract {
    name: "contents",
    requires: "verified specialized bodies,private initialized storage",
    reads: "typed places,allocation operations,all stores,callee bodies,incoming calls,check sites",
    writes: "private slice extent bounds,typed input ranges at array and slice accesses",
    invalidates: "none before lowering",
    charges: "local slots,statements,expressions,projections,call edges",
    consumers: "lower,ranges",
};

pub(super) const RETURNED: Contract = Contract {
    name: "retguards",
    requires: "final private arguments,borrowed storage,stable callee effects",
    reads: "returns,field loads,tag edges,dominance,callee facts",
    writes: "successors,returned predicates,dead repeated loads",
    invalidates: "flow,joins,loops,reachable writes,uses",
    charges: "instructions,return edges,call continuations",
    consumers: "private callers,Cranelift",
};

pub(super) const GUARDS: Contract = Contract {
    name: "guards",
    requires: "current flow",
    reads: "dominance,predicates,barriers,alias regions,edge arguments",
    writes: "successors,conditional traps",
    invalidates: "flow,joins,loops,reachable writes,uses",
    charges: "instructions,dominance predecessor visits,bound inputs",
    consumers: "regions,induction,columns,revisit",
};

pub(super) const SELECTS: Contract = Contract {
    name: "selects",
    requires: "finished flow queries",
    reads: "diamonds,total integer steps,arguments,return signature",
    writes: "selects,successors,returns",
    invalidates: "flow,definitions",
    charges: "instruction visits",
    consumers: "placement,linear,quotient,codegen",
};

pub(super) const PLACEMENT: Contract = Contract {
    name: "placement",
    requires: "surviving proposal",
    reads: "branch operands,targets",
    writes: "branch orientation",
    invalidates: "edge ordering",
    charges: "induction proposals",
    consumers: "linear,codegen",
};

pub(super) const LINEAR: Contract = Contract {
    name: "linear",
    requires: "simplified control",
    reads: "predecessors,arguments",
    writes: "merged blocks",
    invalidates: "flow,definitions",
    charges: "instruction visits",
    consumers: "selects,quotient,codegen",
};

pub(super) const QUOTIENT: Contract = Contract {
    name: "quotient",
    requires: "final definitions",
    reads: "division,remainder operands",
    writes: "arithmetic values",
    invalidates: "uses,ranges",
    charges: "instruction visits",
    consumers: "codegen",
};

pub(super) const FRAMES: Contract = Contract {
    name: "frames",
    requires: "final physical body",
    reads: "stack addresses,operands,stack maps",
    writes: "physical slots,stack addresses,covered and unread stack stores",
    invalidates: "slot indices,frame layout,uses",
    charges: "slots,instructions,operands",
    consumers: "codegen",
};
