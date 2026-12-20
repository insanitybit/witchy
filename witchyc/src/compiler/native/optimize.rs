//! Per-module work budgets and effects of finalized private functions.
mod contracts;

use super::{Diagnostic, error, induction::{ColumnChanges, Columns}, inline::Candidates};
use cranelift_codegen::Context;
use cranelift_module::FuncId;
use std::{fs::File, io::{BufWriter, Write}, time::Instant};

// Pending invalidations within a scalar wave. Changed successors invalidate
// both control and incoming values. Column edits invalidate only the latter.
// Multiple edits before the next consumer incur a single refresh per fact.
#[derive(Default)]
struct PendingFlow {
    control: bool,
    arguments: bool,
    // Refreshing equivalences for a scalar or loop query does not
    // discharge the separate obligation to reconsider predicates.
    guards: bool,
}

impl PendingFlow {
    fn edges(&mut self, changed: bool) {
        self.control |= changed;
        self.equivalences(changed);
    }

    fn equivalences(&mut self, changed: bool) {
        self.arguments |= changed;
        self.guards |= changed;
    }

    fn take_guards(&mut self) -> bool {
        std::mem::take(&mut self.guards)
    }

    fn scalar(&mut self, changes: &super::scalar::Counts) {
        self.edges(changes.branches != 0);
        self.equivalences(changes.converged);
        // Dropping unused arguments cannot change a live predicate.
        self.arguments |= changes.pruned != 0;
    }

    fn before_columns(&mut self, f: &cranelift_codegen::ir::Function, flow: &mut super::alias::Flow) {
        if std::mem::take(&mut self.control) {
            flow.refresh_control(f);
        }
    }

    fn before_values(&mut self, f: &cranelift_codegen::ir::Function, flow: &mut super::alias::Flow, reachable: bool) {
        if std::mem::take(&mut self.arguments) {
            let edges = std::mem::take(&mut self.control);
            if reachable {
                flow.refresh_scalar(f, edges);
            } else {
                flow.refresh(f, edges, false);
            }
        }
    }
}

// Allocate names and format site decisions only for a requested report.
// Keep the numeric instance column for direct joins with existing tools.
struct Report {
    // Formatting emits many small writes. Buffer a row, then surface
    // any write error to the pass that produced it, even on the last row.
    file: BufWriter<File>,
    names: Vec<(String, String)>,
}

impl Report {
    fn new(file: File, plan: &crate::compiler::instances::Plan) -> Self {
        let names = plan.instances.iter().enumerate().map(|(i, instance)| {
            let name = &instance.function.name;
            let symbol = if i == plan.main as usize {
                "witchy_entry_status".to_owned()
            } else {
                super::private_symbol(i, name)
            };
            let key = format!("{}@{}:{}:{:?}", name.escape_default(), instance.function.span.0,
                instance.definition.0, instance.arguments);
            (key, symbol)
        }).collect();
        Self { file: BufWriter::new(file), names }
    }

    fn region_refresh(&mut self, index: usize, wave: usize, kind: &str, outcome: &str,
                      cost: usize, start: Instant) -> std::io::Result<()> {
        let details = format!("wave={wave},{kind}={outcome}");
        self.row(contracts::REGIONS, index, "revisit", &details, format_args!(
            "{index}\t{outcome}\t{cost}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
            start.elapsed().as_nanos()))
    }

    fn row(&mut self, pass: contracts::Contract, index: usize, stage: &str, decisions: &str, row: std::fmt::Arguments<'_>) -> std::io::Result<()> {
        let (key, symbol) = &self.names[index];
        let contracts::Contract { name, requires, reads, writes, invalidates, charges, consumers } = pass;
        writeln!(self.file, "{name}\t{row}\t{stage}\t{key}\t{symbol}\t{decisions}\t{requires}\t{reads}\t{writes}\t{invalidates}\t{charges}\t{consumers}")?;
        self.file.flush()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum LoopStage {
    PostInline,
    Revisit,
    PostState,
}

pub(super) struct Pipeline {
    pub(super) arrays: usize,
    pub(super) array_abi: bool,
    pub(super) wide_returns: bool,
    pub(super) temporaries: bool,
    field_loads: bool,
    payload_budget: usize,
    traversal_budget: usize,
    field_budget: usize,
    pub(super) call_ranges: bool,
    pub(super) array_inline: bool,
    pub(super) local_streams: bool,
    pub(super) runs_budget: usize,
    filtered_budget: usize,
    pub(super) buffer_input: bool,
    output_budget: usize,
    worker_output: bool,
    output_pairs: bool,
    output_copies: bool,
    pub(super) descending_budget: usize,
    pub(super) choice_budget: usize,
    pub(super) join_budget: usize,
    pub(super) lookup_budget: usize,
    contents_budget: usize,
    pub(super) shared_tables: usize,
    pub(super) linked_tables: bool,
    table_budget: Option<usize>,
    interleaved: bool,
    effects: Option<super::effects::Queries>,
    placement: bool,
    linear: Option<usize>,
    carried: bool,
    induction: Option<usize>,
    strength: bool,
    checked_values: bool,
    joined: bool,
    read_reuse: bool,
    bitfacts: bool,
    rem_bounds: bool,
    intervals: bool,
    unrestricted: bool,
    broad_reuse: bool,
    reprice_budget: usize,
    regions: super::regions::Regions,
    regions_enabled: bool,
    callee_budget: usize,
    loan_values: bool,
    pub(super) loan_reads: super::inline::loan_reads::Readers,
    schedule_budget: Option<usize>,
    field_pairs: bool,
    field_word_budget: usize,
    store_pairs: bool,
    wide_pairs: bool,
    pub(super) field_cycle_budget: usize,
    pub(super) state_words_budget: usize,
    pub(super) descriptors: bool,
    pub(super) publish: bool,
    word_state_budget: usize,
    threshold_budget: usize,
    motion_budget: usize,
    field_motion: bool,
    pre: bool,
    unroll: Option<usize>,
    pub(super) expansion: usize,
    loop_visits: usize,
    fixed_budget: usize,
    double: bool,
    special_clones: usize,
    special_budget: usize,
    pub(super) special_leaf_budget: usize,
    pub(super) promoted_leaf_budget: usize,
    pub(super) wrapper_budget: usize,
    pub(super) lane_leaf_budget: usize,
    join_results: bool,
    pub(super) partial_budget: usize,
    pub(super) resume: bool,
    edge_budget: usize,
    late_edge_budget: usize,
    selects: bool,
    select_steps: bool,
    select_budget: usize,
    columns: bool,
    forward_joins: bool,
    column_budget: usize,
    capture_budget: usize,
    fragments: bool,
    broad_fragments: bool,
    record_temps: bool,
    local_fields: bool,
    fragment_budget: usize,
    pub(super) vector_wrappers: bool,
    bit_pair_budget: usize,
    array_moves: bool,
    pub(super) record_addresses: bool,
    record_copies: bool,
    pair_budget: usize,
    pair_fold_budget: usize,
    compact: bool,
    scan: bool,
    widen: bool,
    widen_budget: usize,
    lanes: bool,
    original_scan: bool,
    maps: bool,
    numeric_budget: usize,
    checked_sums: bool,
    fusion: bool,
    overwrite_maps: bool,
    empty_allocations: bool,
    destinations: bool,
    increments: bool,
    zipmaps: bool,
    pub(super) index_budget: usize,
    pub(super) byte_path_budget: usize,
    pub(super) prefix_keys: bool,
    pub(super) mapcall_budget: usize,
    pub(super) late_maps: bool,
    pub(super) fold: bool,
    pub(super) rangescan: bool,
    extrema: bool,
    pub(super) stream: bool,
    pub(super) stream_conditions: bool,
    unswitch: bool,
    extentguards: bool,
    entryguards: bool,
    pub(super) guard_budget_calls: usize,
    peel: bool,
    arithmetic: bool,
    arithmetic_budget: usize,
    canonical: bool,
    reductions: bool,
    pub(super) predicates: bool,
    pub(super) conditions: bool,
    condition_budget: usize,
    late_conditions: bool,
    revisit_conditions: bool,
    published_conditions: std::collections::BTreeSet<FuncId>,
    writer_budget: Option<usize>,
    order_budget: Option<usize>,
    pub(super) shifts: bool,
    pub(super) divisors: bool,
    quotient: bool,
    frame_budget: Option<usize>,
    unread: bool,
    sparse_fields: bool,
    init_budget: usize,
    quotient_budget: usize,
    carry_budget: Option<usize>,
    count_budget: Option<usize>,
    table_search_budget: usize,
    word_budget: Option<usize>,
    word_offsets: bool,
    loop_bounds_budget: Option<usize>,
    dispatch_budget: Option<usize>,
    word_chains: bool,
    aggregate_budget: usize,
    calls: bool,
    local_budget: usize,
    result_budget: usize,
    expression_budget: usize,
    returns: bool,
    aggregates: bool,
    nested: bool,
    pairs: bool,
    recurrences: bool,
    saved_seeds: bool,
    recurrence_masks: bool,
    snapshots: bool,
    captures: bool,
    specialize: bool,
    pub(super) tag_calls: bool,
    trap_tags: bool,
    arm_results: bool,
    owner_fields: bool,
    recursion: bool,
    tail_budget: Option<usize>,
    split_recursion: bool,
    relations: bool,
    residual: bool,
    edges: bool,
    shortcuts: bool,
    threading: super::edges::Threading,
    pub(super) literals: bool,
    guards: bool,
    scalar: bool,
    scalar_budget: usize,
    executable: bool,
    across_joins: bool,
    pub(super) guard_checks: bool,
    bound_inputs: bool,
    sparse: bool,
    revisit: bool,
    revisit_budget: usize,
    guard_budget: usize,
    returned: super::guards::returned::Returned,
    returned_budget: usize,
    remaining: usize,
    report: Option<Box<Report>>,
}

#[derive(Default)]
pub(super) struct Stats {
    pub visits: usize,
    pub special: super::inline::specialize::Work,
    pub capture_candidate: bool,
    pub projected: bool,
    pub moved_input: bool,
    pub takes: bool,
    pub slot_wrapper: bool,
    pub repriced_leaf: bool,
    pub copied_frame: u32,
    pub join_results: bool,
    pub result_slots: Vec<cranelift_codegen::ir::StackSlot>,
    pub result_fields: usize,
    pub fields_forwarded: bool,
    pub vector_wrapper: bool,
    pub word_pairs: bool,
    pub word_user: bool,
    pub stream: bool,
    pub loads: usize,
    pub prepared: usize,
    pub literal_sites: Option<String>,
    pub inlined: usize,
    pub expansion: usize,
}

impl Pipeline {
    pub(super) fn new(plan: &crate::compiler::instances::Plan) -> Result<Self, Diagnostic> {
        let setting = |key| match std::env::var(key) {
            Ok(s) => Ok(s),
            Err(std::env::VarError::NotPresent) => Ok(String::new()),
            Err(e) => Err(error(e)),
        };
        let mut literals = match setting("WITCHY_NATIVE_OPT")?.as_str() {
            "" | "on" => !super::checked(),
            "off" => false,
            _ => return Err(error("expected WITCHY_NATIVE_OPT=on or off")),
        };
        let mut unroll = match setting("WITCHY_NATIVE_UNROLL")?.as_str() {
            "" | "auto" => None,
            "1" => Some(1),
            "2" => Some(2),
            "4" => Some(4),
            _ => return Err(error("expected WITCHY_NATIVE_UNROLL=auto, 1, 2 or 4")),
        };
        if !literals {
            unroll = Some(1);
        }
        let mut sparse = literals;
        let mut local_streams = literals;
        let mut input_runs = literals;
        let mut filtered = literals;
        let mut buffer_input = literals;
        let mut byte_output = literals;
        let mut worker_output = literals;
        let mut output_pairs = literals;
        let mut output_copies = literals;
        let mut descending = literals;
        let mut choice_bounds = literals;
        let mut join_bounds = literals;
        let mut table_bounds = literals;
        let mut contents = literals;
        let mut shared_tables = literals;
        let mut linked_tables = literals;
        let mut bytetable = literals;
        let mut scan = literals && cfg!(any(target_arch = "aarch64", target_arch = "x86_64"));
        let mut interleaved = literals;
        let mut projections = literals;
        let mut effects = literals;
        let mut unswitch = literals;
        let mut extentguards = literals;
        let mut entryguards = literals;
        let mut peel = literals;
        let mut arithmetic = literals;
        let mut canonical = literals;
        let mut fixed = literals;
        let mut arrays = scan;
        let mut temporaries = literals;
        let mut field_loads = literals;
        let mut payloads = literals;
        let mut traversals = literals;
        let mut array_abi = scan;
        let mut wide_returns = literals && cfg!(target_arch = "aarch64");
        let mut array_inline = scan;
        let mut double = literals;
        let mut reductions = literals;
        let broad_reuse = match setting("WITCHY_NATIVE_REUSE")?.as_str() {
            "" | "auto" => false,
            "broad" => true,
            _ => return Err(error("expected WITCHY_NATIVE_REUSE=auto or broad")),
        };
        let mut carried = literals;
        let mut induction = literals;
        let mut reprice = literals;
        let mut strength = literals;
        let mut placement = literals;
        let mut linear = literals;
        let mut checked_values = literals;
        let mut joined = literals;
        let mut read_reuse = literals;
        let mut bitfacts = literals;
        let mut rem_bounds = literals;
        let mut intervals = literals;
        let mut unrestricted = false;
        let mut fields = literals;
        let mut pressure = literals;
        let mut loan_reads = literals;
        let mut callee_order = literals;
        let mut forward_words = literals;
        let mut loan_values = literals;
        let mut field_pairs = literals;
        let mut continuations = literals;
        let mut diamonds = literals;
        let mut overwrites = literals;
        let mut regions = literals && super::alias::enabled();
        let mut field_cycle = literals;
        let mut state_words = literals;
        let mut descriptors = literals;
        let mut publish = literals;
        let mut word_state = literals;
        let mut thresholds = literals;
        let mut field_motion = literals;
        let mut pre = literals;
        let mut conditions = scan;
        let mut late_conditions = true;
        let mut revisit_conditions = true;
        let mut dependencies = true;
        let mut fold = scan;
        let mut widen = scan;
        let mut original_scan = false;
        let mut lanes = cfg!(target_arch = "aarch64") && scan;
        let mut maps = scan;
        let mut numeric = scan;
        let mut checked_sums = scan;
        let mut fusion = scan;
        let mut overwrite_maps = scan;
        let mut empty_allocations = literals;
        let mut destinations = literals;
        let mut increments = literals;
        let mut zipmaps = scan;
        let mut indexes = scan;
        let mut byte_paths = scan;
        let mut prefix_keys = lanes;
        let mut mapcalls = zipmaps;
        let mut late_maps = true;
        let mut rangescan = scan;
        let mut extrema = scan;
        let mut stream = scan;
        let mut stream_conditions = true;
        let mut frames = literals;
        let mut unread = literals;
        let mut sparse_fields = literals;
        let mut quotient = literals && cfg!(any(target_arch = "aarch64", target_arch = "x86_64"));
        let mut carries = quotient;
        let mut late_counts = scan;
        let mut table_search = lanes;
        let mut field_words = lanes;
        let mut store_pairs = cfg!(all(target_arch = "aarch64", target_endian = "little"));
        let mut wide_pairs = store_pairs;
        let mut word_loops = quotient;
        let mut loop_bounds = literals;
        let mut dispatch = literals;
        let mut word_offsets = quotient;
        let mut word_chains = quotient && cfg!(target_arch = "aarch64");
        let mut shifts = literals;
        let mut divisors = literals;
        let mut predicates = scan;
        let mut executable = literals;
        let mut across_joins = literals;
        let mut guard_checks = literals;
        let mut bound_inputs = literals;
        let mut returned = literals;
        let mut owner_fields = literals;
        let mut revisit = literals;
        let mut relations = literals;
        let mut residual = literals;
        let mut specialize = literals;
        let mut partial = literals;
        let mut resume = literals;
        let mut tag_calls = literals;
        let mut trap_tags = literals;
        let mut arm_results = literals && cfg!(target_endian = "little");
        let mut recursion = literals;
        let mut tail_calls = literals;
        let mut split_recursion = literals;
        let mut edges = literals;
        let mut columns = literals;
        let mut forward_joins = literals;
        let mut selects = literals;
        let mut select_steps = literals;
        let mut shortcuts = literals;
        let mut relays = literals;
        let mut partial_edges = literals;
        let mut late_edges = literals;
        let mut captures = literals;
        let mut fragments = literals;
        let mut record_temps = literals;
        let mut local_fields = true;
        let mut promoted_leaves = literals;
        let mut leaf_wrappers = literals;
        let mut lane_leaves = literals;
        let mut join_results = literals;
        let broad_fragments = match setting("WITCHY_NATIVE_PROMOTION")?.as_str() {
            "" | "auto" => false,
            "broad" => true,
            _ => return Err(error("expected WITCHY_NATIVE_PROMOTION=auto or broad")),
        };
        let mut pairs = scan;
        let native_pairs = cfg!(all(target_arch = "aarch64", target_os = "macos"));
        let mut vector_wrappers = native_pairs;
        let mut pair_bits = native_pairs;
        let mut array_moves = native_pairs;
        let mut record_addresses = literals;
        let mut record_copies = literals;
        let mut pair_folds = native_pairs;
        let mut compact = literals;
        let mut recurrences = scan;
        let mut saved_seeds = scan;
        let mut recurrence_masks = scan;
        let mut snapshots = scan;
        let mut aggregates = literals;
        let mut nested = literals;
        let mut results = literals;
        let mut computed = literals;
        let mut returns = literals;
        let mut calls = literals;
        let mut call_ranges = literals;
        let mut guards = literals;
        let mut scalar = literals;
        for name in setting("WITCHY_NATIVE_OPT_DISABLE")?.split(',') {
            match name {
                "" => (),
                "specialize" => specialize = false,
                "partial" => partial = false,
                "resume" => resume = false,
                "tagcalls" => tag_calls = false,
                "traptags" => trap_tags = false,
                "armresults" => arm_results = false,
                "recursion" => recursion = false,
                "tailcalls" => tail_calls = false,
                "splitrecursion" => split_recursion = false,
                "edges" => edges = false,
                "columns" => columns = false,
                "forwardjoins" => forward_joins = false,
                "selects" => selects = false,
                "selectsteps" => select_steps = false,
                "shortcuts" => shortcuts = false,
                "relays" => relays = false,
                "partialedges" => partial_edges = false,
                "lateedges" => late_edges = false,
                "fragments" => fragments = false,
                "recordtemps" => record_temps = false,
                "localfields" => local_fields = false,
                "promotedleaves" => promoted_leaves = false,
                "leafwrappers" => leaf_wrappers = false,
                "laneleaves" => lane_leaves = false,
                "joinresults" => join_results = false,
                "captures" => captures = false,
                "snapshots" => snapshots = false,
                "pairs" => pairs = false,
                "vectorwrappers" => vector_wrappers = false,
                "pairbits" => pair_bits = false,
                "arraymoves" => array_moves = false,
                "recordaddresses" => record_addresses = false,
                "recordcopies" => record_copies = false,
                "pairfolds" => pair_folds = false,
                "initializers" => compact = false,
                "recurrences" => recurrences = false,
                "savedseeds" => saved_seeds = false,
                "recurrencemasks" => recurrence_masks = false,
                "stream" => stream = false,
                "stdio" => local_streams = false,
                "inputruns" => input_runs = false,
                "filtered" => filtered = false,
                "byteinput" => buffer_input = false,
                "byteoutput" => byte_output = false,
                "workeroutput" => worker_output = false,
                "outputcopies" => output_copies = false,
                "outputpairs" => output_pairs = false,
                "descending" => descending = false,
                "choicebounds" => choice_bounds = false,
                "joinbounds" => join_bounds = false,
                "tablebounds" => table_bounds = false,
                "contents" => contents = false,
                "sharedtables" => shared_tables = false,
                "linkedtables" => linked_tables = false,
                "bytetable" => bytetable = false,
                "streamconditions" => stream_conditions = false,
                "rangescan" => rangescan = false,
                "extrema" => extrema = false,
                "widen" => widen = false,
                "lanes" => lanes = false,
                "mapcalls" => mapcalls = false,
                "latemaps" => late_maps = false,
                "zipmaps" => zipmaps = false,
                "maps" => maps = false,
                "numeric" => numeric = false,
                "checkedsums" => checked_sums = false,
                "fusion" => fusion = false,
                "mapoverwrites" => overwrite_maps = false,
                "emptyalloc" => empty_allocations = false,
                "destinations" => destinations = false,
                "increments" => increments = false,
                "fold" => fold = false,
                "indexes" => indexes = false,
                "bytepaths" => byte_paths = false,
                "prefixkeys" => prefix_keys = false,
                "scan" => scan = false,
                "frames" => frames = false,
                "unread" => unread = false,
                "sparsefields" => sparse_fields = false,
                "quotient" => quotient = false,
                "carries" => carries = false,
                "latecounts" => late_counts = false,
                "tablesearch" => table_search = false,
                "fieldwords" => field_words = false,
                "storepairs" => store_pairs = false,
                "widepairs" => wide_pairs = false,
                "wordloops" => word_loops = false,
                "loopbounds" => loop_bounds = false,
                "dispatch" => dispatch = false,
                "wordoffsets" => word_offsets = false,
                "wordchains" => word_chains = false,
                "shifts" => shifts = false,
                "divisors" => divisors = false,
                "checked-values" => checked_values = false,
                "joined" => joined = false,
                "readreuse" => read_reuse = false,
                "bitfacts" => bitfacts = false,
                "rembounds" => rem_bounds = false,
                "intervals" => intervals = false,
                "interval-policy" => unrestricted = true,
                "linear" => linear = false,
                "placement" => placement = false,
                "carried" => carried = false,
                "induction" => induction = false,
                "repriceloops" => reprice = false,
                "strength" => strength = false,
                "arithmetic" => arithmetic = false,
                "canonical" => canonical = false,
                "arrays" => arrays = false,
                "temporaries" => temporaries = false,
                "fieldloads" => field_loads = false,
                "payloads" => payloads = false,
                "traversals" => traversals = false,
                "arrayabi" => array_abi = false,
                "widereturns" => wide_returns = false,
                "arrayinline" => array_inline = false,
                "fixedloops" => fixed = false,
                "double" => double = false,
                "reductions" => reductions = false,
                "peel" => peel = false,
                "entryguards" => entryguards = false,
                "unswitch" => unswitch = false,
                "extentguards" => extentguards = false,
                "interleaved" => interleaved = false,
                "projections" => projections = false,
                "effects" => effects = false,
                "sparse" => sparse = false,
                "compositional" => {
                    original_scan = true;
                    sparse = false;
                    results = false;
                    computed = false;
                    returns = false;
                    columns = false;
                    selects = false;
                    shortcuts = false;
                    relays = false;
                    nested = false;
                    snapshots = false;
                    linear = false;
                    induction = false;
                    carried = false;
                    checked_values = false;
                    intervals = false;
                    bitfacts = false;
                    joined = false;
                    effects = false;
                    interleaved = false;
                    unswitch = false;
                    peel = false;
                    arithmetic = false;
                    canonical = false;
                    reductions = false;
                    fold = false;
                    rangescan = false;
                    stream = false;
                    lanes = false;
                    maps = false;
                    zipmaps = false;
                    fragments = false;
                    shifts = false;
                    divisors = false;
                    frames = false;
                    quotient = false;
                    predicates = false;
                    relations = false;
                    fields = false;
                    continuations = false;
                    diamonds = false;
                    overwrites = false;
                    regions = false;
                    executable = false;
                    across_joins = false;
                }
                "relations" => relations = false,
                "residual" => residual = false,
                "fields" => fields = false,
                "pressure" => pressure = false,
                "loanreads" => loan_reads = false,
                "calleeorder" => callee_order = false,
                "forwardwords" => forward_words = false,
                "loanvalues" => loan_values = false,
                "fieldpairs" => field_pairs = false,
                "continuations" => continuations = false,
                "diamonds" => diamonds = false,
                "overwrites" => overwrites = false,
                "regions" => regions = false,
                "fieldcycle" => field_cycle = false,
                "statewords" => state_words = false,
                "descriptors" => descriptors = false,
                "publish" => publish = false,
                "wordstate" => word_state = false,
                "thresholds" => thresholds = false,
                "fieldmotion" => field_motion = false,
                "pre" => pre = false,
                "conditions" => conditions = false,
                "lateconditions" => late_conditions = false,
                "revisitconditions" => revisit_conditions = false,
                "dependencies" => dependencies = false,
                "predicates" => predicates = false,
                "dominators" => across_joins = false,
                "executable" => executable = false,
                "revisit" => revisit = false,
                "aggregates" => aggregates = false,
                "nested" => nested = false,
                "results" => results = false,
                "computed" => computed = false,
                "returns" => returns = false,
                "calls" => calls = false,
                "callranges" => call_ranges = false,
                "scalar" => scalar = false,
                "unroll" => unroll = Some(1),
                "guards" => guards = false,
                "guardchecks" => guard_checks = false,
                "boundinputs" => bound_inputs = false,
                "retguards" => returned = false,
                "ownerfields" => owner_fields = false,
                "literals" => literals = false,
                _ => return Err(error(format!("unknown native optimization {name}"))),
            }
        }
        // The diagnostic ceiling applies independently to each module pool.
        // Preserve each pool's units and never relax a production limit.
        let ceiling = match setting("WITCHY_NATIVE_OPT_BUDGET")?.as_str() {
            "" => usize::MAX,
            s if s.bytes().all(|b| b.is_ascii_digit()) => s.parse::<usize>()
                .map_err(|_| error("optimizer budget exceeds usize"))?,
            _ => return Err(error("expected a nonnegative integer for WITCHY_NATIVE_OPT_BUDGET")),
        };
        let cap = |n: usize| n.min(ceiling);
        let mut report = std::env::var_os("WITCHY_NATIVE_OPT_REPORT")
            .map(|path| File::create_new(path).map_err(error))
            .transpose()?;
        if let Some(file) = &mut report {
            writeln!(file,"pass\tinstance\tstatus\tvisits\tforwarded\tprepared\tinlined\texpansion_bound\tphase_ns\tbranches\tremoved\tfolded\tfull\tpartial\tdeclined\tstage\tinstance_key\tsymbol\tdecisions\trequires\treads\twrites\tinvalidates\tcharges\tconsumers").map_err(error)?;
        }
        let report = report.map(|file| Box::new(Report::new(file, plan)));
        Ok(Self {
            arrays: if arrays && pairs && aggregates && fixed && unroll.is_none() { cap(1 << 17) } else { 0 },
            wide_returns: wide_returns && calls && returns && ceiling != 0,
            array_abi: array_abi && arrays && calls && ceiling != 0,
            array_inline: array_inline && calls,
            temporaries: temporaries && aggregates && ceiling != 0,
            field_loads: field_loads && aggregates && ceiling != 0,
            payload_budget: if payloads && field_loads && aggregates { cap(65536) } else { 0 },
            traversal_budget: if traversals && induction && joined { cap(32768) } else { 0 },
            field_budget: if field_loads && aggregates { cap(32768) } else { 0 },
            call_ranges: call_ranges && calls && ceiling != 0,
            local_streams: local_streams && ceiling != 0,
            filtered_budget: if filtered && prefix_keys && scan && lanes { cap(32768) } else { 0 },
            runs_budget: if input_runs && scan { cap(32768) } else { 0 },
            buffer_input: buffer_input && ceiling >= 32,
            worker_output,
            output_pairs,
            output_copies,
            output_budget: if byte_output { cap(32768) } else { 0 },
            descending_budget: if descending { cap(1 << 16) } else { 0 },
            choice_budget: if choice_bounds { cap(1 << 16) } else { 0 },
            join_budget: if join_bounds && choice_bounds && joined { cap(1 << 16) } else { 0 },
            linked_tables,
            shared_tables: if shared_tables && contents && choice_bounds && table_bounds && joined && calls && call_ranges {
                cap(32768)
            } else { 0 },
            contents_budget: if contents && choice_bounds && table_bounds && joined { cap(1 << 16) } else { 0 },
            lookup_budget: if choice_bounds && table_bounds { cap(1 << 16) } else { 0 },
            table_budget: bytetable.then_some(cap(1 << 17)),
            checked_values,
            joined,
            read_reuse: joined && read_reuse,
            bitfacts,
            rem_bounds,
            intervals,
            unrestricted,
            broad_reuse,
            reprice_budget: if reprice && induction { cap(1 << 16) } else { 0 },
            placement,
            linear: linear.then(|| cap(1 << 20)),
            carried,
            induction: induction.then_some(cap(1 << 18)),
            strength,
            unswitch,
            extentguards: unswitch && extentguards,
            entryguards: unswitch && entryguards,
            guard_budget_calls: if unswitch || (canonical && unroll != Some(1)) { cap(4096) } else { 0 },
            peel,
            arithmetic,
            arithmetic_budget: cap(65536),
            canonical,
            reductions,
            interleaved,
            effects: effects.then(|| super::effects::Queries::new(ceiling, projections)),
            regions: super::regions::Regions::new(regions, fields, continuations, diamonds, overwrites, ceiling),
            regions_enabled: regions,
            callee_budget: if callee_order && calls { cap(32768) } else { 0 },
            loan_values,
            loan_reads: super::inline::loan_reads::Readers::new(
                if loan_reads && regions && captures && joined && effects { cap(65536) } else { 0 },
                forward_words && loan_values
            ),
            field_pairs: field_pairs && pairs && joined,
            store_pairs: store_pairs && compact && pairs && joined,
            wide_pairs,
            field_word_budget: if field_words && pairs && compact && joined && lanes && cfg!(target_endian = "little") {
                cap(32768)
            } else { 0 },
            schedule_budget: (regions && fields && pressure).then_some(cap(65536)),
            motion_budget: if regions && fields && diamonds && (field_motion || pre) { cap(1 << 17) } else { 0 },
            field_motion,
            pre,
            field_cycle_budget: if regions && field_cycle { cap(32768) } else { 0 },
            state_words_budget: if regions && field_cycle && state_words && joined { cap(65536) } else { 0 },
            descriptors,
            publish: descriptors && publish,
            word_state_budget: if regions && word_state { cap(32768) } else { 0 },
            threshold_budget: if thresholds && scalar { cap(32768) } else { 0 },
            unroll,
            expansion: cap(8192),
            loop_visits: cap(16384),
            double,
            fixed_budget: if fixed && canonical && unroll.is_none() { cap(1 << 16) } else { 0 },
            special_clones: cap(128),
            tag_calls: tag_calls && specialize && edges && joined,
            trap_tags,
            arm_results,
            owner_fields: owner_fields && cap(1) != 0,
            residual: residual && relations && specialize,
            recursion: recursion && specialize && joined,
            split_recursion,
            tail_budget: (tail_calls && recursion && specialize && joined).then_some(cap(1 << 16)),
            partial_budget: if specialize && partial { cap(8192) } else { 0 },
            resume,
            special_leaf_budget: if specialize && relations { cap(4096) } else { 0 },
            lane_leaf_budget: if lane_leaves && specialize && joined { cap(4096) } else { 0 },
            join_results: join_results && specialize && captures && joined,
            wrapper_budget: if leaf_wrappers && specialize && joined { cap(1 << 14) } else { 0 },
            promoted_leaf_budget: if promoted_leaves && join_results && specialize && captures && revisit && joined {
                cap(4096)
            } else { 0 },
            special_budget: if specialize { cap(65536) } else { 0 },
            columns: columns && scalar,
            forward_joins: forward_joins && joined,
            column_budget: cap(1 << 18),
            selects: edges && selects,
            select_steps,
            select_budget: if edges && selects { cap(1 << 18) } else { 0 },
            edge_budget: if edges { cap(1 << 20) } else { 0 },
            late_edge_budget: if late_edges && revisit && edges && relays && partial_edges && joined {
                cap(1 << 17)
            } else { 0 },
            fragments: fragments && captures,
            record_temps: record_temps && fragments && captures,
            broad_fragments,
            local_fields,
            fragment_budget: cap(1 << 16),
            capture_budget: if captures { cap(1 << 18) } else { 0 },
            recurrences: pairs && recurrences,
            saved_seeds,
            recurrence_masks,
            compact: compact && joined,
            vector_wrappers: vector_wrappers && pairs && joined && specialize && relations && ceiling != 0,
            bit_pair_budget: if pair_bits && pairs && joined { cap(32768) } else { 0 },
            array_moves: array_moves && snapshots && pairs && joined,
            record_addresses,
            record_copies,
            pair_budget: if pairs { cap(65536) } else { 0 },
            pair_fold_budget: if pair_folds && lanes && pairs { cap(32768) } else { 0 },
            scan,
            widen: widen && scan && fold,
            widen_budget: cap(4096),
            lanes: lanes && scan,
            original_scan,
            index_budget: if indexes && scan { cap(1 << 16) } else { 0 },
            prefix_keys: prefix_keys && lanes && scan,
            byte_path_budget: if byte_paths && scan { cap(1 << 17) } else { 0 },
            maps: maps && scan,
            fusion: fusion && numeric && scan && maps,
            overwrite_maps: overwrite_maps && overwrites,
            empty_allocations: empty_allocations && aggregates && ceiling != 0,
            destinations: destinations && aggregates && ceiling != 0,
            increments: increments && scalar && ceiling != 0,
            checked_sums,
            numeric_budget: if numeric && scan { cap(1 << 16) } else { 0 },
            zipmaps,
            late_maps: late_maps && late_conditions,
            mapcall_budget: if mapcalls && zipmaps && maps && scan { cap(4096) } else { 0 },
            fold,
            rangescan,
            extrema: extrema && fold && rangescan && !original_scan,
            stream,
            stream_conditions,
            predicates: scan && predicates,
            shifts,
            divisors,
            quotient,
            init_budget: if frames && compact && joined && overwrites { cap(65536) } else { 0 },
            frame_budget: frames.then(|| cap(1 << 18)),
            unread: unread && overwrites,
            sparse_fields: sparse_fields && captures && fragments,
            quotient_budget: if quotient { cap(1 << 18) } else { 0 },
            carry_budget: carries.then_some(cap(1 << 18)),
            count_budget: (late_counts && scan && predicates && conditions).then_some(cap(1 << 17)),
            table_search_budget: if table_search && scan && lanes { cap(32768) } else { 0 },
            loop_bounds_budget: (loop_bounds && induction).then_some(cap(1 << 16)),
            dispatch_budget: (dispatch && edges && joined).then_some(cap(1 << 16)),
            word_budget: (word_loops && unroll.is_none()).then_some(cap(1 << 17)),
            word_offsets,
            word_chains: word_chains && carries,
            conditions: scan && predicates && conditions,
            condition_budget: cap(4096),
            late_conditions,
            revisit_conditions,
            published_conditions: Default::default(),
            writer_budget: (dependencies && regions && effects).then(|| cap(256)),
            order_budget: (dependencies && late_conditions).then(|| cap(4096)),
            aggregate_budget: if aggregates { cap(1 << 20) } else { 0 },
            local_budget: cap(65536),
            result_budget: if calls && results { cap(8192) } else { 0 },
            returns: calls && computed && returns,
            expression_budget: if calls && computed { cap(16384) } else { 0 },
            calls, aggregates, nested, pairs, snapshots, captures, specialize, relations, edges, shortcuts,
            threading: if !relays {
                super::edges::Threading::Direct
            } else if partial_edges && joined {
                super::edges::Threading::Partial
            } else {
                super::edges::Threading::Relays
            },
            literals,
            guards,
            scalar,
            scalar_budget: cap(1 << 22),
            executable: executable && scalar,
            across_joins,
            guard_checks,
            bound_inputs: bound_inputs && joined,
            sparse: sparse && executable && revisit,
            revisit: revisit && executable && scalar,
            revisit_budget: if revisit && executable && scalar { cap(1 << 18) } else { 0 },
            guard_budget: cap(1 << 22),
            returned: Default::default(),
            returned_budget: if returned && guards && joined { cap(1 << 18) } else { 0 },
            remaining: cap(1 << 20),
            report,
        })
    }

    // A slow path elsewhere in the caller need not keep a loop from
    // sharing address arithmetic. Retain a small set of live call sites
    // and check them against the natural loops we already discover.
    fn reuse_candidate(&mut self, f: &cranelift_codegen::ir::Function, stage: LoopStage,
        stats: &mut super::induction::Counts) -> bool {
        if stage != LoopStage::PostState
            && (self.broad_reuse || f.dfg.ext_funcs.is_empty() || f.layout.blocks().nth(16).is_none())
        {
            return true;
        }
        // Removing a call does not remove its declaration. Keep the cost
        // screen for large bodies and for values live across actual calls.
        let n = f.dfg.num_insts();
        if n > self.reprice_budget.min(640) {
            return false;
        }
        self.reprice_budget -= n;
        for block in f.layout.blocks() {
            if f.layout.block_insts(block).any(|i| f.dfg.insts[i].opcode().is_call()) {
                if stage == LoopStage::PostState || stats.calls.len() == 16 {
                    return false;
                }
                stats.calls.push(block);
            }
        }
        true
    }

    pub(super) fn flow(&self, f: &cranelift_codegen::ir::Function, control: Option<super::alias::Flow>) -> super::alias::Flow {
        match control {
            Some(flow) => flow.with_arguments(f, self.joined),
            None => super::alias::Flow::with_joins(f, self.joined),
        }
    }

    pub(super) fn induction(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: Option<&super::alias::Flow>,
        index: usize,
        stage: LoopStage,
    ) -> super::Result<(bool, Vec<cranelift_codegen::ir::Inst>)> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let post_state = stage == LoopStage::PostState;
        let mut stats = super::induction::Counts {
            strength: self.strength && !post_state,
            sites: start.map(|_| String::new()),
            ..Default::default()
        };
        let before = self.reprice_budget;
        let eligible = self.induction.is_some() && flow.is_some() && self.reuse_candidate(f, stage, &mut stats);
        let status = match (&mut self.induction, flow) {
            (None, _) => "disabled",
            (_, None) => "no-flow",
            (Some(_), Some(_)) if !eligible => "cost",
            (Some(budget), Some(flow)) => super::induction::run(self.placement && !post_state, self.carried, f, flow, budget, &mut stats),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let mut decisions = if !stats.oriented.is_empty() { format!("proposed={}", stats.oriented.len()) } else { String::new() };
            if stats.forwarded != 0 {
                if !decisions.is_empty() { decisions.push(','); }
                decisions.push_str(&format!("invariants={}", stats.forwarded));
            }
            if stats.joins != 0 {
                if !decisions.is_empty() { decisions.push(','); }
                decisions.push_str(&format!("joins={}", stats.joins));
            }
            if let Some(sites) = stats.sites.filter(|s| !s.is_empty()) {
                if !decisions.is_empty() { decisions.push(','); }
                decisions.push_str(&sites);
            }
            if self.reprice_budget != before {
                if !decisions.is_empty() { decisions.push(','); }
                decisions.push_str(if !eligible { "has-call" }
                    else if stats.calls.is_empty() { "no-live-call" } else { "loop-local" });
                stats.visits += before - self.reprice_budget;
            }
            let name = match stage {
                LoopStage::PostInline => "post-inline",
                LoopStage::Revisit => "revisit",
                LoopStage::PostState => "post-state",
            };
            report.row(contracts::INDUCTION, index, name, &decisions, format_args!("{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t0\t{}\t0\t0\t0\t{}",
                stats.visits, stats.headers, start.elapsed().as_nanos(), stats.merged + stats.strides, stats.declined)).map_err(error)?;
        }
        if stage != LoopStage::PostInline {
            return Ok((stats.merged + stats.strides != 0, stats.oriented));
        }
        // Induction changes arguments only. This query needs the unchanged
        // CFG and dominance order and reads all arguments from the live DFG.
        let mode = if self.forward_joins && stats.forwarded != 0 {
            Columns::AfterInduction
        } else if self.forward_joins && self.revisit && self.record_temps
            && f.dfg.num_insts() <= self.fragment_budget.min(384)
            && (1..=4).contains(&f.sized_stack_slots.len())
            && f.sized_stack_slots.values().all(|s| s.size <= 64 && s.key.is_none())
        {
            Columns::PrivateAddresses
        } else {
            Columns::All
        };
        let changes = self.merge_columns(f, flow, index, "post-inline", None, mode)?;
        // A loop header has its own register-pressure decision. Never
        // reopen a frame it declined when cleaning up downstream joins.
        let direct = mode == Columns::PrivateAddresses && changes.exposed_frame;
        if (stats.exposed_frame || direct) && self.revisit && self.fragments && self.columns
            && let Some(flow) = flow
        {
            self.promote_exposed_frame(f, flow, index, stats.exposed_frame)?;
        }
        Ok((stats.merged + stats.strides + changes.removed != 0, stats.oriented))
    }

    // Recheck every use, including unrelated pointers, partial writes and
    // unreachable paths. The scan consumes the current instructions directly.
    // The nonempty column edit above already requires fresh argument facts
    // before range and alias queries. Promotion adds no control-flow edges.
    fn promote_exposed_frame(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: &super::alias::Flow,
        index: usize,
        prune: bool,
    ) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let (visits, pruned) = if prune {
            let Some(counts) = super::induction::prune_forwarded(f, flow, &mut self.fragment_budget)
                else { return Ok(()) };
            counts
        } else {
            // A direct join edit removed the address from every arm.
            // There are no induction variables to prune in this case.
            let n = f.dfg.num_insts();
            if n > self.fragment_budget { return Ok(()) }
            self.fragment_budget -= n;
            (n, 0)
        };
        let mut sites = self.report.as_ref().map(|_| format!("dead-arguments={pruned}"));
        let removed = super::inline::captures(f, super::inline::Fields::Typed, sites.as_mut());
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if removed != 0 { "applied" } else { "no-private-field" };
            report.row(contracts::CAPTURES, index, "post-induction", sites.as_deref().unwrap_or_default(), format_args!(
                "{index}\t{status}\t{visits}\t{removed}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn summarize_arithmetic(
        &mut self,
        plan: &crate::compiler::instances::Plan,
        index: usize,
    ) -> super::Result<Option<super::body::unroll::Arithmetic>> {
        if self.report.is_none() && (!self.arithmetic || self.arithmetic_budget == 0) {
            return Ok(None);
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.arithmetic_budget;
        let mut status = "unsupported";
        let result = if !self.arithmetic {
            status = "disabled";
            None
        } else if before == 0 {
            status = "budget";
            None
        } else {
            super::body::unroll::cost(plan, index, &mut self.arithmetic_budget, &mut status)
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.arithmetic_budget;
            let mut detail = format!("remaining={}", self.arithmetic_budget);
            if let Some(summary) = result {
                status = "applied";
                detail.push(',');
                detail.push_str(&summary.describe());
            }
            report.row(contracts::ARITHMETIC, index, "summary", &detail, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0", start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(result)
    }

    pub(super) fn summarize_widen(
        &mut self,
        plan: &crate::compiler::instances::Plan,
        index: usize,
    ) -> super::Result<Option<super::body::scan::fold::Widen>> {
        use super::body::scan::fold::{self, Widen};
        if !self.widen && self.report.is_none() {
            return Ok(None);
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.widen_budget;
        let mut refusal = "unsupported";
        let result = if self.widen {
            fold::summary(plan, index, &mut self.widen_budget, &mut refusal)
        } else {
            refusal = "disabled";
            None
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.widen_budget;
            let (status, kind) = match result {
                Some(Widen::Byte) => ("applied", "byte"),
                Some(Widen::Field) => ("applied", "field"),
                None => (refusal, "none"),
            };
            let detail = format!("summary={kind},remaining={}", self.widen_budget);
            report.row(contracts::WIDEN, index, "summary", &detail, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0", start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(result)
    }

    pub(super) fn summarize_conditions(
        &mut self,
        plan: &crate::compiler::instances::Plan,
        functions: &mut [super::Function],
    ) -> super::Result<()> {
        let measure = self.report.is_some();
        self.condition_budget = super::body::scan::condition::extend(
            plan, functions, self.rangescan, self.revisit_conditions, self.condition_budget, measure,
            |index, kind, visits, remaining, elapsed| {
                if let Some(report) = &mut self.report {
                    let status = match kind {
                        "budget" | "unsupported" => kind,
                        _ => "applied",
                    };
                    let details = format!("summary={kind},remaining={remaining}");
                    report.row(contracts::CONDITIONS, index, "summary", &details, format_args!(
                        "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{elapsed}\t0\t0\t0\t0\t0\t0"
                    )).map_err(error)?;
                }
                Ok(())
            },
        )?;
        Ok(())
    }

    pub(super) fn schedule_writers(&self) -> bool {
        self.writer_budget.is_some_and(|fuel| fuel > 0) || self.report.is_some()
    }

    // Only change availability. The physical summary still has to prove
    // noninterference separately for every use in the caller.
    pub(super) fn early_writers(
        &mut self, plan: &crate::compiler::instances::Plan, leaves: &[bool],
        indices: impl Iterator<Item = usize>, order: &mut Vec<usize>,
    ) -> super::Result<std::collections::BTreeSet<usize>> {
        let mut promoted = std::collections::BTreeSet::new();
        let mut pending = Vec::new();
        for index in indices {
            if let Some((id, ns)) = self.writer_target(plan, index)? {
                pending.push((index, id, ns));
            }
        }
        // Each charged wrapper has one dependency. Resolve at most eight
        // layers in discovery order. Cycles never become ready.
        for depth in 1..=8 {
            let first = order.len();
            let mut kept = 0;
            for pos in 0..pending.len() {
                let (index, id, ns) = pending[pos];
                if leaves[plan.instances[id].definition.0 as usize] || promoted.contains(&id) {
                    order.push(index);
                    self.writer_report(index, ns, Ok((id, depth)))?;
                } else {
                    pending[kept] = pending[pos];
                    kept += 1;
                }
            }
            pending.truncate(kept);
            if first == order.len() { break; }
            promoted.extend(order[first..].iter().copied());
            if pending.is_empty() { break; }
        }
        for (index, _, ns) in pending {
            self.writer_report(index, ns, Err("nonleaf"))?;
        }
        Ok(promoted)
    }

    fn writer_target(
        &mut self, plan: &crate::compiler::instances::Plan, index: usize,
    ) -> super::Result<Option<(usize, u128)>> {
        use crate::compiler::logical_body::{Stmt, Ty, Value};
        let f = &plan.instances[index].function;
        if f.body.len() > 4 || f.params.len() > 8
            || !f.params.iter().any(|ty| matches!(ty, Ty::Borrow { .. }))
        {
            return Ok(None);
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let decide = || {
            // A borrowed result wrapper can be discovered before its
            // caller. Make its completed read and write summaries available
            // just like a procedure forwarding a mutable argument.
            let body = match f.body.as_slice() {
                [rest @ .., Stmt::Expire(_)] => rest,
                stmts => stmts,
            };
            let expr = match body {
                [bindings @ .., Stmt::Return(e, drops, _)] if drops.is_empty() => {
                    let mut prefix = bindings;
                    let value = super::body::unbind(e, &mut prefix, f.params.len());
                    if !prefix.is_empty() {
                        return Err("body");
                    }
                    value
                }
                _ if f.params.iter().any(|ty| matches!(ty, Ty::Borrow { mutable: true, .. })) => {
                    let mut target = None;
                    for stmt in body {
                        match stmt {
                            Stmt::Eval(e) if target.is_none() => target = Some(e),
                            Stmt::Expire(_) => {}
                            _ => return Err("body"),
                        }
                    }
                    target.ok_or("no-call")?
                }
                _ => return Err("body"),
            };
            let Value::Call(call) = &expr.kind else { return Err("expression") };
            let id = call.instance.ok_or("unknown-target")? as usize;
            Ok(id)
        };
        let decision = match &mut self.writer_budget {
            None => Err("disabled"),
            Some(0) => Err("budget"),
            Some(fuel) => {
                *fuel -= 1;
                decide()
            }
        };
        let ns = start.map_or(0, |s| s.elapsed().as_nanos());
        match decision {
            Ok(id) => Ok(Some((id, ns))),
            Err(reason) => {
                self.writer_report(index, ns, Err(reason))?;
                Ok(None)
            }
        }
    }

    fn writer_report(&mut self, index: usize, ns: u128, decision: Result<(usize, usize), &str>) -> super::Result<()> {
        if let Some(report) = &mut self.report {
            let visits = usize::from(!matches!(decision, Err("budget" | "disabled")));
            let (status, detail) = match decision {
                Ok((id, 1)) => ("applied", format!("leaf={id}")),
                Ok((id, depth)) => ("applied", format!("wrapper={id},depth={depth}")),
                Err(reason) => (reason, String::new()),
            };
            report.row(contracts::WRITERS, index, "schedule", &detail, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0", ns
            )).map_err(error)?;
        }
        Ok(())
    }

    // One bounded component query for all pending predicate roots.
    pub(super) fn helper_order(
        &mut self, plan: &crate::compiler::instances::Plan, leaves: &[bool], roots: &[usize],
    ) -> super::Result<Option<Vec<usize>>> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.order_budget.unwrap_or(0);
        let order = self.order_budget.as_mut().and_then(|fuel| {
            if *fuel == 0 || roots.len() > 256 {
                return None;
            }
            super::effects::helper_order(plan, leaves, roots, fuel)
        });
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let index = roots[0];
            let visits = before - self.order_budget.unwrap_or(0);
            let status = match &order {
                None if self.order_budget.is_none() => "disabled",
                None => "budget",
                Some(ids) if ids == roots => "unchanged",
                Some(_) => "applied",
            };
            let details = format!("roots={},order={:?}", roots.len(), order.as_deref().unwrap_or_default());
            report.row(contracts::DEPENDENCIES, index, "schedule", &details, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0", start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(order)
    }

    pub(super) fn pending_condition(
        &self, source: &crate::compiler::logical_body::Function, function: &super::Function,
    ) -> bool {
        use super::demand::Input;
        self.conditions && self.late_conditions && function.predicate.is_none()
            && super::body::scan::condition::eligible(source)
            && matches!(function.inputs.as_slice(), [Input::All, Input::All])
    }

    // Inspect direct imports before inlining adds transitive targets or
    // removes calls. Only the typed interpreter needs this scheduling hint.
    pub(super) fn needs_condition_revisit(
        &self, source: &crate::compiler::logical_body::Function, function: &super::Function,
        f: &cranelift_codegen::ir::Function,
    ) -> bool {
        self.revisit_conditions && !self.published_conditions.is_empty()
            && self.condition_budget != 0 && f.dfg.ext_funcs.len() <= 48
            && self.pending_condition(source, function)
            && Candidates::calls(f).any(|id| self.published_conditions.contains(&id))
    }

    pub(super) fn filtered(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        site: super::input::filtered::Site,
        i: usize,
    ) -> super::Result<()> {
        use super::input::filtered;
        let n = f.dfg.num_insts();
        let visits = 256 + 3 * n;
        if n > 2048 || self.filtered_budget < visits || self.expansion < filtered::GROWTH {
            return Ok(());
        }
        self.filtered_budget -= visits;
        let start = self.report.as_ref().map(|_| Instant::now());
        let status = filtered::run(f, site);
        let count = usize::from(status == "applied");
        let growth = count * filtered::GROWTH;
        self.expansion -= growth;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            report.row(contracts::FILTERED, i, "post-linear", "", format_args!(
                "{i}\t{status}\t{visits}\t{count}\t0\t0\t{growth}\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn input_runs(
        &mut self,
        state: cranelift_module::DataId,
        i: usize,
        f: &mut cranelift_codegen::ir::Function,
    ) -> super::Result<bool> {
        if f.global_values.is_empty() || self.runs_budget == 0 { return Ok(false); }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.runs_budget;
        let room = self.expansion;
        let (status, count) = super::input::copy_runs(f, state, &mut self.runs_budget, &mut self.expansion);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.runs_budget;
            let growth = room - self.expansion;
            report.row(contracts::INPUT_RUNS, i, "post-inline", "", format_args!(
                "{i}\t{status}\t{visits}\t{count}\t0\t0\t{growth}\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(count != 0)
    }

    pub(super) fn output_bytes(&mut self, f: &mut cranelift_codegen::ir::Function,
        module: &mut cranelift_object::ObjectModule, print: FuncId, i: usize, workers: bool,
    ) -> super::Result<()> {
        if self.output_budget == 0 || f.dfg.ext_funcs.is_empty() || (workers && !self.worker_output) {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.output_budget;
        let room = self.expansion;
        let super::output::Counts { singles, pairs, copies, sites: count } = super::output::lower(
            f, module, print, workers, self.output_pairs, self.output_copies,
            &mut self.output_budget, &mut self.expansion,
        )?;
        if let (Some(report), Some(start)) = (&mut self.report, start)
            && before != self.output_budget {
            let visits = before - self.output_budget;
            let growth = room - self.expansion;
            let status = if count > 0 { "applied" } else { "no-loop-byte" };
            let contract = if workers { contracts::WORKER_OUTPUT } else { contracts::BYTE_OUTPUT };
            let detail = format!("bytes={singles},pairs={pairs},copies={copies}");
            report.row(contract, i, "pre-codegen", &detail, format_args!(
                "{i}\t{status}\t{visits}\t{count}\t0\t0\t{growth}\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn report_streams(
        &mut self, index: usize, grants: u64, input: super::input::Input, local_output: bool,
    ) -> super::Result<()> {
        use super::input::Input;
        let Some(report) = &mut self.report else { return Ok(()) };
        if grants & 9 == 0 { return Ok(()) }
        let input = match input {
            _ if grants & 8 == 0 => "absent",
            Input::Shared => "shared",
            Input::Local => "local",
            Input::Buffered(..) => "buffered",
        };
        let output = if grants & 1 == 0 { "absent" } else if local_output { "local" } else { "shared" };
        let status = if !self.local_streams { "disabled" }
            else if matches!(input, "local" | "buffered") || output == "local" { "applied" }
            else { "shared" };
        let details = format!("input={input},output={output}");
        report.row(contracts::STDIO, index, "plan", &details, format_args!(
            "{index}\t{status}\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0")).map_err(error)
    }

    pub(super) fn publish_byte_table(
        &mut self, index: usize, source: &crate::compiler::logical_body::Function,
        function: &mut super::Function, f: &cranelift_codegen::ir::Function,
        literals: &std::collections::BTreeMap<std::sync::Arc<str>, cranelift_module::DataId>,
    ) -> super::Result<()> {
        use crate::compiler::{logical_body::Ty, scalar::Scalar};
        let byte = Ty::Unsigned(Scalar::U8);
        // Even a classifier returning a wider unsigned type can use the
        // same byte table if every result fits without truncation.
        if source.params != [byte] || !matches!(source.result, Ty::Unsigned(_)) || source.suspends
            || source.contract.is_some() || function.inputs != [super::demand::Input::All]
            || function.indirect_result()
        {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.table_budget.unwrap_or(0);
        let status = match &mut self.table_budget {
            None => "disabled",
            Some(0) => "budget",
            Some(budget) => match super::byte_table::analyze(f, literals, budget) {
                Ok(table) => {
                    function.byte_table = Some(table);
                    "applied"
                }
                Err(reason) => reason,
            },
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.table_budget.unwrap_or(0);
            let bytes = if function.byte_table.is_some() { 256 } else { 0 };
            report.row(contracts::BYTE_TABLE, index, "summary", "inputs=256", format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t{bytes}\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn publish_condition(
        &mut self, index: usize, source: &crate::compiler::logical_body::Function,
        functions: &mut [super::Function], f: &cranelift_codegen::ir::Function,
        revisit: bool,
    ) -> super::Result<()> {
        if !self.pending_condition(source, &functions[index]) {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let cost = f.dfg.num_insts();
        let (mut status, lowered, lower_visits) = if cost > 16 {
            ("size", "size", 0)
        } else if cost > self.condition_budget {
            ("budget", "budget", 0)
        } else {
            self.condition_budget -= cost;
            match super::body::scan::condition::lowered(f) {
                Ok(cc) => {
                    functions[index].predicate = Some(cc);
                    ("applied", "applied", cost)
                }
                Err(reason) => ("unsupported", reason, cost),
            }
        };
        let mut visits = lower_visits;
        let mut lookups = start.map(|_| String::new());
        let mut retried = false;
        if functions[index].predicate.is_none() && revisit {
            let before = self.condition_budget;
            retried = before != 0;
            status = if retried {
                let lookup = |id, found| {
                    if let Some(trace) = &mut lookups {
                        use std::fmt::Write;
                        let outcome = if found { "found" } else { "missing" };
                        write!(trace, ",callee={id}:{outcome}").unwrap();
                    }
                };
                match super::body::scan::condition::revisit(source, functions, &mut self.condition_budget, lookup) {
                    Ok(Some(cc)) => {
                        functions[index].predicate = Some(cc);
                        "applied"
                    }
                    Ok(None) => "unsupported",
                    Err(()) => "budget",
                }
            } else {
                "budget"
            };
            visits += before - self.condition_budget;
        }
        if self.revisit_conditions && functions[index].predicate.is_some() {
            self.published_conditions.insert(functions[index].id);
        }
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let detail = format!(
                "relation={:?},typed-revisit={retried},remaining={},lowered={lowered},lowered-visits={lower_visits},typed-visits={}{}",
                functions[index].predicate, self.condition_budget, visits - lower_visits, lookups.as_deref().unwrap_or_default()
            );
            report.row(contracts::CONDITIONS, index, "post-inline", &detail, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0", start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn resolve_filter(
        &mut self, index: usize, pending: super::body::scan::stream::PendingFilter,
        source: &crate::compiler::logical_body::Function, functions: &mut [super::Function],
    ) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.condition_budget;
        let status = match pending.resolve(source, functions, &mut self.condition_budget) {
            Ok(Some(stream)) => {
                functions[index].stream = Some(stream);
                "applied"
            }
            Ok(None) => "unsupported",
            Err(()) => "budget",
        };
        let visits = before - self.condition_budget;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let detail = format!("filter-visits={visits},remaining={}", self.condition_budget);
            report.row(contracts::CONDITIONS, index, "stream", &detail, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0", start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(())
    }

    fn merge_columns(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: Option<&super::alias::Flow>,
        index: usize,
        stage: &str,
        candidates: Option<&[cranelift_codegen::ir::Block]>,
        mode: Columns,
    ) -> super::Result<ColumnChanges> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut trace = self.report.as_ref().map(|_| String::new());
        let changes = match flow {
            Some(flow) if self.columns => super::induction::merge_columns(f, flow, &mut self.column_budget, trace.as_mut(), candidates, mode),
            _ => ColumnChanges::default(),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let ColumnChanges { visits, removed, .. } = changes;
            let status = if !self.columns { "disabled" }
                else if flow.is_none() { "no-flow" }
                else if removed != 0 { "applied" }
                else if !(3..=2048).contains(&f.dfg.num_insts()) { "size" }
                else if visits == 0 { "budget" }
                else { "no-match" };
            report.row(contracts::COLUMNS, index, stage, trace.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t{removed}\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(changes)
    }

    pub(super) fn place(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        index: usize,
        pending: Vec<cranelift_codegen::ir::Inst>,
    ) -> super::Result<()> {
        if pending.is_empty() && self.report.is_none() {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let proposed = pending.len();
        let mut decisions = String::new();
        let mut applied = 0;
        for i in pending {
            let inverted = super::induction::invert(f, i);
            applied += usize::from(inverted);
            if self.report.is_some() {
                use std::fmt::Write as _;
                if !decisions.is_empty() { decisions.push(','); }
                match f.layout.inst_block(i) {
                    Some(b) if inverted => write!(decisions, "{b}/{i}=inverted"),
                    Some(b) => write!(decisions, "{b}/{i}=replaced"),
                    None => write!(decisions, "{i}=removed"),
                }.unwrap();
            }
        }
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if !self.placement || self.induction.is_none() { "disabled" }
                else if applied > 0 { "applied" }
                else if proposed > 0 { "simplified" }
                else { "unchanged" };
            report.row(contracts::PLACEMENT, index, "post-simplify", &decisions, format_args!("{index}\t{status}\t{proposed}\t0\t0\t0\t0\t{}\t{applied}\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn linear(
        &mut self, f: &mut cranelift_codegen::ir::Function, index: usize, stage: &str, entry_only: bool,
    ) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let mut exposed_return = false;
        let (cost, result) = self.linear.as_mut().map_or((0, None), |budget| {
            super::edges::linear(f, budget, decisions.as_mut(), &mut exposed_return, entry_only)
        });
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let merged = result.unwrap_or_default();
            let status = if self.linear.is_none() { "disabled" }
                else if merged > 0 { "applied" }
                else if f.dfg.num_blocks() < 3 { "tiny" }
                else if f.dfg.num_blocks() > 1024 { "size" }
                else if result.is_none() { "budget" }
                else { "unchanged" };
            report.row(contracts::LINEAR, index, stage, decisions.as_deref().unwrap_or_default(), format_args!("{index}\t{status}\t{cost}\t0\t0\t0\t0\t{}\t0\t{merged}\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        if exposed_return && self.revisit && self.selects {
            self.select_diamonds(f, index, "post-linear")?;
        }
        Ok(())
    }

    // Inlining returns through block arguments. Linear block merging
    // resolves those relays, exposing the defining division at its use.
    pub(super) fn quotients(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let (visits, changed) = if self.quotient_budget != 0 {
            super::scalar::remainders(f, &mut self.quotient_budget, decisions.as_mut())
        } else {
            (0, 0)
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if !self.quotient { "disabled" }
                else if changed != 0 { "applied" }
                else if !(3..=2048).contains(&f.dfg.num_insts()) { "size" }
                else if visits == 0 { "budget" }
                else { "no-match" };
            report.row(contracts::QUOTIENT, index, "post-simplify", decisions.as_deref().unwrap_or_default(), format_args!("{index}\t{status}\t{visits}\t{changed}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn carries(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let before = self.carry_budget.unwrap_or(0);
        let (status, count) = match &mut self.carry_budget {
            None => ("disabled", 0),
            Some(budget) => super::carry::combine(f, budget, decisions.as_mut()),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.carry_budget.unwrap_or(0);
            report.row(contracts::CARRIES, index, "post-simplify", decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t{count}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn tail_calls(
        &mut self,
        id: FuncId,
        f: &mut cranelift_codegen::ir::Function,
        argument_slots: &[cranelift_codegen::ir::StackSlot],
        index: usize,
    ) -> super::Result<bool> {
        if self.tail_budget.is_none() && self.report.is_none() {
            return Ok(false);
        }
        if !(1..=32).contains(&f.dfg.ext_funcs.len()) || !Candidates::calls(f).any(|target| target == id) {
            return Ok(false);
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let before = self.tail_budget.unwrap_or(0);
        let available = self.expansion;
        let (status, count) = match &mut self.tail_budget {
            None => ("disabled", 0),
            Some(budget) => super::tail_calls::run(f, id, argument_slots, budget, &mut self.expansion, decisions.as_mut()),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.tail_budget.unwrap_or(0);
            let growth = available - self.expansion;
            report.row(contracts::TAIL_CALLS, index, "pre-inline", decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t{count}\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(self.split_recursion && count > 0)
    }

    pub(super) fn branch_base(&mut self, id: FuncId, ctx: &mut Context, index: usize) -> super::Result<()> {
        if !self.split_recursion || !self.recursion || ctx.func.dfg.ext_funcs.len() > 32 ||
            Candidates::calls(&ctx.func).filter(|&target| target == id).take(2).count() != 2 {
            return Ok(());
        }
        let Some(fuel) = &mut self.tail_budget else { return Ok(()) };
        let before = *fuel;
        let room = self.expansion;
        let start = self.report.as_ref().map(|_| Instant::now());
        let applied = super::tail_calls::base::expose(ctx, id, fuel, &mut self.expansion)?;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let growth = room - self.expansion;
            let visits = before - *fuel;
            let (status, decision) = if let Some(why) = applied { ("applied", why) } else { ("no-split", "") };
            report.row(contracts::RECURSIVE_ENTRY, index, "pre-codegen", decision, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t0\t0\t0\t0\t0", start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn recursive_entry(
        &mut self,
        id: FuncId,
        f: &mut cranelift_codegen::ir::Function,
        index: usize,
        module: &mut cranelift_object::ObjectModule,
    ) -> super::Result<Option<(FuncId, Context)>> {
        let Some(fuel) = &mut self.tail_budget else { return Ok(None) };
        let before = *fuel;
        let room = self.expansion;
        let start = self.report.as_ref().map(|_| Instant::now());
        let pending = super::tail_calls::entry::split(f, id, module, index, fuel, &mut self.expansion)?;
        let mut visits = before - *fuel;
        let result = if let Some(work) = pending {
            // The caller-facing test now has a single incoming edge.
            // Fold the initial accumulator before copying it into the loop.
            if self.scalar && self.scalar_budget > 0 {
                let flow = self.flow(f, None);
                let mut counts = self.scalar_settings();
                let available = self.scalar_budget;
                super::scalar::run_with_loans(
                    f,
                    &flow,
                    &mut counts,
                    &mut self.scalar_budget,
                    self.executable,
                    self.checked_values,
                    &[],
                );
                visits += available - self.scalar_budget;
            }
            Some(work.inline(f)?)
        } else {
            None
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let growth = room - self.expansion;
            let (status, decision) = if result.is_some() {
                ("applied", format!("continuation=witchy_nonleaf_{index}"))
            } else {
                ("no-split", String::new())
            };
            report
                .row(
                    contracts::RECURSIVE_ENTRY,
                    index,
                    "pre-codegen",
                    &decision,
                    format_args!(
                        "{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t0\t0\t0\t0\t0",
                        start.elapsed().as_nanos()
                    ),
                )
                .map_err(error)?;
        }
        Ok(result)
    }

    pub(super) fn table_search(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        inputs: &super::thresholds::Inputs,
        bounds: &[(cranelift_codegen::ir::Value, u64, u64)],
        index: usize,
    ) -> super::Result<()> {
        use super::late_counts::tables;
        let visits = f.dfg.num_insts();
        if (inputs.words.is_empty() && inputs.tables.is_empty())
            || visits > self.table_search_budget || !(10..=512).contains(&visits)
            || self.expansion < tables::GROWTH
        {
            return Ok(());
        }
        self.table_search_budget -= visits;
        let start = self.report.as_ref().map(|_| Instant::now());
        let result = tables::run(f, inputs, bounds);
        let count = usize::from(result.is_some());
        let growth = count * tables::GROWTH;
        self.expansion -= growth;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if count == 0 { "no-match" } else { "applied" };
            let site = result.map(|(b, n)| format!("{b}=first({n})")).unwrap_or_default();
            report.row(contracts::TABLE_SEARCH, index, "post-linear", &site, format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t{count}\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn late_counts(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let before = self.count_budget.unwrap_or(0);
        let available = self.expansion;
        let (status, count) = match &mut self.count_budget {
            None => ("disabled", 0),
            Some(budget) => super::late_counts::run(f, budget, &mut self.expansion, self.lanes, decisions.as_mut()),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.count_budget.unwrap_or(0);
            let growth = available - self.expansion;
            report.row(contracts::LATE_COUNTS, index, "post-simplify", decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t{count}\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn schedule_reads(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)],
        index: usize,
    ) -> super::Result<()> {
        if !(1..=4).contains(&roots.len()) || f.dfg.num_insts() < 48 || f.dfg.num_blocks() > 32 {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = start.map(|_| String::new());
        let before = self.schedule_budget.unwrap_or(0);
        let (status, count) = match &mut self.schedule_budget {
            None => ("disabled", 0),
            Some(budget) => super::regions::schedule::run(f, roots, budget, decisions.as_mut(), self.field_pairs),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.schedule_budget.unwrap_or(0);
            report.row(contracts::PRESSURE, index, "placement", decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t{count}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        let Some(budget) = &mut self.dispatch_budget else { return Ok(()) };
        if f.dfg.jump_tables.is_empty() { return Ok(()) }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut detail = self.report.as_ref().map(|_| String::new());
        let before = *budget;
        let available = self.expansion;
        let (status, changed) = super::dispatch::run(f, budget, &mut self.expansion, detail.as_mut());
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - *budget;
            let growth = available - self.expansion;
            report.row(contracts::DISPATCH, index, "pre-codegen", detail.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t{changed}\t0\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn loop_bounds(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        let Some(budget) = &mut self.loop_bounds_budget else { return Ok(()) };
        if f.dfg.num_blocks() < 8 { return Ok(()); }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut detail = self.report.as_ref().map(|_| String::new());
        let before = *budget;
        let available = self.expansion;
        let (status, removed) = super::loop_bounds::run(f, budget, &mut self.expansion, detail.as_mut());
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - *budget;
            let growth = available - self.expansion;
            report.row(contracts::LOOP_BOUNDS, index, "post-simplify", detail.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t{removed}\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn word_loops(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let before = self.word_budget.unwrap_or(0);
        let available = self.expansion;
        let (status, count, folded) = match &mut self.word_budget {
            None => ("disabled", 0, 0),
            Some(budget) => super::word_loops::run(f, budget, &mut self.expansion, self.word_offsets, self.word_chains, decisions.as_mut()),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.word_budget.unwrap_or(0);
            let growth = available - self.expansion;
            report.row(contracts::WORD_LOOPS, index, "post-simplify", decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t{growth}\t{}\t0\t0\t{folded}\t0\t{count}\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn frames(&mut self, f: &mut cranelift_codegen::ir::Function, index: usize) -> super::Result<()> {
        if f.sized_stack_slots.is_empty() { return Ok(()); }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let before = self.frame_budget.unwrap_or(0) + self.init_budget;
        let (status, removed, unread) = match &mut self.frame_budget {
            Some(fuel) => super::frames::compact(f, fuel, self.unread, decisions.as_mut()),
            None => ("disabled", 0, 0),
        };
        let stores = unread + if self.init_budget != 0 {
            super::overwrites::run(f, &mut self.init_budget, decisions.as_mut())
        } else { 0 };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.frame_budget.unwrap_or(0) - self.init_budget;
            let status = if stores > 0 { "applied" } else { status };
            report.row(contracts::FRAMES, index, "post-simplify", decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t{removed}\t{stores}\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn early_fields(
        &self,
        f: &cranelift_codegen::ir::Function,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)],
    ) -> bool {
        self.regions_enabled && self.regions.before_inline(f, roots)
    }

    pub(super) fn reloads(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        index: usize,
    ) -> super::Result<()> {
        if !self.pre || self.motion_budget == 0 {
            return Ok(());
        }
        let before = self.motion_budget;
        let start = self.report.as_ref().map(|_| Instant::now());
        let n = super::regions::reload::run(f, &mut self.motion_budget, &mut self.expansion);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if n > 0 { "applied" } else { "no-match" };
            report.row(contracts::REGIONS, index, "reloads", "guarded-reload", format_args!(
                "{index}\t{status}\t{}\t{n}\t0\t0\t{n}\t{}\t0\t0\t0\t0\t0\t0",
                before - self.motion_budget, start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn motion(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: &super::alias::Flow,
        loans: &super::regions::cycle::state::Loans,
        index: usize,
    ) -> super::Result<bool> {
        if self.motion_budget == 0 {
            return Ok(false);
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.motion_budget;
        let mut stats = super::regions::motion::Counts::default();
        let status = super::regions::motion::run(f, flow, loans, &self.regions,
            &mut self.motion_budget, self.field_motion, self.pre, &mut stats);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let mut detail = format!("hoisted={},loads={},arithmetic={}", stats.hoisted, stats.loads, stats.arithmetic);
            if stats.descriptors != 0 {
                detail.push_str(&format!(",descriptors={}", stats.descriptors));
            }
            report.row(contracts::REGIONS, index, "motion", &detail, format_args!("{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                before - self.motion_budget, stats.loads + stats.arithmetic + stats.hoisted,
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(stats.loads + stats.arithmetic + stats.hoisted > 0)
    }

    pub(super) fn regions(
        &mut self,
        id: FuncId,
        f: &mut cranelift_codegen::ir::Function,
        flow: Option<&super::alias::Flow>,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)],
        index: usize,
        stage: &str,
    ) -> super::Result<bool> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut stats = super::regions::Counts {
            sites: start.map(|_| String::new()),
            ..Default::default()
        };
        let status = if let Some(flow) = flow.filter(|_| self.regions_enabled) {
            self.regions.run(id, f, flow, roots, &mut stats)
        } else {
            "disabled"
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let mut detail = if stats.merged != 0 { format!("carried={},merged={}", stats.carried, stats.merged) } else if stats.carried == 0 { String::new() } else { format!("carried={}", stats.carried) };
            if stats.parameters != 0 {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str(&format!("parameters={}", stats.parameters));
            }
            if stats.pressure != 0 {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str(&format!("pressure={}", stats.pressure));
            }
            if let Some(sites) = stats.sites.filter(|s| !s.is_empty()) {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str(&sites);
            }
            report.row(contracts::REGIONS, index, stage, &detail, format_args!("{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t0\t{}\t0\t0\t0\t{}",
                stats.visits, stats.reused, start.elapsed().as_nanos(), stats.stores, stats.barriers)).map_err(error)?;
        }
        Ok(stats.parameters != 0)
    }

    pub(super) fn order_callees<T>(
        &mut self,
        main: usize,
        count: usize,
        rest: &mut [(usize, T)],
        calls: Vec<(usize, usize)>,
    ) -> super::Result<()> {
        if calls.is_empty() || rest.len() < 2 {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let changed = super::inline::schedule::order(count, rest, &calls);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if changed == 0 { "unchanged" } else { "applied" };
            let detail = format!("instances={},edges={},moved={changed}", rest.len(), calls.len());
            report.row(contracts::CALLEE_ORDER, main, "schedule", &detail, format_args!(
                "{main}\t{status}\t{}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                count + calls.len(), start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn loan_argument(
        &mut self, i: usize, callers: &[usize], slot: u8, abi: &super::Function,
        candidates: &Candidates, f: &mut cranelift_codegen::ir::Function,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)],
    ) -> super::Result<super::inline::loan_reads::Passing> {
        use super::inline::loan_reads::Passing;
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.loan_reads.remaining;
        let removed = self.loan_reads.pass_word(f, abi, usize::from(slot), candidates, &self.regions, roots);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.loan_reads.remaining;
            let status = if removed.is_ok() { "applied" } else { "address" };
            let detail = format!("callers={callers:?},slot={slot},decision={}", removed.err().unwrap_or("word"));
            report.row(contracts::LOAN_VALUES, i, "private", &detail, format_args!(
                "{i}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t{}\t0\t0\t0\t0",
                start.elapsed().as_nanos(), removed.unwrap_or(0))).map_err(error)?;
        }
        Ok(if removed.is_ok() {
            self.regions.changed_reader(abi.id);
            Passing::Word(slot)
        } else {
            Passing::Address
        })
    }

    pub(super) fn demand(
        &mut self,
        plan: &crate::compiler::instances::Plan,
        marker: bool,
        layout: &super::layout::Layout<'_>,
        selective: bool,
    ) -> super::Result<super::demand::Private> {
        use super::demand::{Input, inputs};
        use std::fmt::Write as _;
        let tag_limit = if self.tag_calls && selective { self.special_budget.min(256) } else { 0 };

        fn describe(input: Input) -> String {
            match input {
                Input::All => "all".into(),
                Input::Omit => "omit".into(),
                Input::Constant(_) => "constant".into(),
                Input::Address => "address".into(),
                Input::Fields(bits) => format!("fields({bits:#x})"),
            }
        }
        let choose = |trace| inputs(
            plan, marker, layout, self.calls, self.local_budget, self.expression_budget,
            self.returns, self.result_budget, self.scan && (self.fold || self.rangescan),
            self.call_ranges, self.byte_path_budget.min(128), tag_limit, self.trap_tags, self.arm_results, self.compact && self.expression_budget != 0,
            if self.loan_values && self.calls && selective { self.loan_reads.remaining.min(128) } else { 0 },
            if selective { self.callee_budget } else { 0 }, trace,
        );
        let Some(report) = &mut self.report else {
            return choose(None);
        };
        let mut trace = Vec::new();
        let decisions = choose(Some(&mut trace))?;
        // Compare the two ABI plans only for a diagnostic run. A constant
        // already inferred by parameter consensus is not a new rewrite.
        let baseline = if self.calls && !trace.is_empty() {
            Some(inputs(plan, marker, layout, false, 0, 0, false, 0, false, false, 0, 0, false, false, false, 0, 0, None)?)
        } else {
            None
        };
        for (index, instance) in plan.instances.iter().enumerate() {
            let mut detail = String::new();
            let (mut nodes, mut ns, mut changed, mut projected) = (0, 0, 0, 0);
            if let Some(row) = trace.get(index) {
                nodes = row.locals;
                ns = row.elapsed;
            }
            if let Some(old) = &baseline {
                let row = &trace[index];
                let count = instance.function.locals.len();
                let locals = if count > 4096 { "body-limit" }
                    else if nodes < count { "module-limit" }
                    else { "tracked" };
                write!(detail, "locals={locals}({nodes}/{count}),expressions-left={},body-left={},results-left={}",
                    row.expressions_left, row.body_left, row.results_left).unwrap();
                // Entry demand tracks grant locals, not formal arguments.
                let prefix = if index == plan.main as usize { "local" } else { "arg" };
                for (slot, &input) in decisions.inputs[index].iter().enumerate() {
                    let previous = old.inputs[index][slot];
                    if index == plan.main as usize && input == previous {
                        continue;
                    }
                    write!(detail, ";{prefix}{slot}=").unwrap();
                    if previous != input {
                        changed += 1;
                        write!(detail, "{}->", describe(previous)).unwrap();
                    }
                    detail.push_str(&describe(input));
                }
                if let Some(mask) = decisions.short_slices.get(index) {
                    write!(detail, ";short={mask:#x}").unwrap();
                }
                if let Some(bounds) = decisions.bounds.get(&index) {
                    for b in bounds {
                        write!(detail, ";bound{}={}..={}", b.slot, b.low, b.high).unwrap();
                    }
                }
                detail.push_str(";result=");
                let result = |mask: Option<u64>| mask.map_or_else(|| "all".into(), |m| format!("fields({m:#x})"));
                if decisions.results[index] != old.results[index] {
                    projected = 1;
                    write!(detail, "{}->", result(old.results[index])).unwrap();
                }
                detail.push_str(&result(decisions.results[index]));
                if decisions.arm_results.get(index) == Some(&true) {
                    projected = 1;
                    detail.push_str(";return=active-arm");
                }
            }
            let registers = if self.wide_returns {
                let lanes = layout.lanes(instance.function.result)?;
                if decisions.register_result(plan, index, lanes) {
                    write!(detail, ";return=registers({lanes})").unwrap();
                    true
                } else { false }
            } else { false };
            let status = if !self.calls { "disabled" }
                else if trace.is_empty() { "arguments-off" }
                else if changed + projected > 0 || registers { "applied" }
                else if nodes == 0 && !instance.function.locals.is_empty() { "budget" }
                else { "unchanged" };
            report.row(contracts::CALLS, index, "signature", &detail, format_args!("{index}\t{status}\t{nodes}\t{changed}\t0\t0\t0\t{ns}\t0\t0\t{projected}\t0\t0\t0"))
                .map_err(error)?;
        }
        Ok(decisions)
    }

    pub(super) fn array_report(
        &mut self,
        index: usize,
        stats: &super::body::lanes::Stats,
    ) -> super::Result<()> {
        if let Some(report) = &mut self.report {
            let detail =
                format!("lane-maps={},lane-calls={},lane-masks={}", stats.maps, stats.calls, stats.masks);
            report
                .row(
                    contracts::AGGREGATES,
                    index,
                    "typed",
                    &detail,
                    format_args!(
                        "{index}\tapplied\t0\t0\t0\t{}\t{}\t0\t0\t0\t0\t{}\t0\t0",
                        stats.calls, stats.growth, stats.maps
                    ),
                )
                .map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn contents(
        &mut self,
        index: usize,
        f: &crate::compiler::logical_body::Function,
        plan: &crate::compiler::instances::Plan,
        layout: &super::layout::Layout<'_>,
        inputs: &[super::body::contents::shared::Argument],
    ) -> super::Result<super::body::contents::Bounds> {
        let before = self.contents_budget;
        if before == 0 { return Ok(Default::default()) }
        let start = self.report.as_ref().map(|_| Instant::now());
        let bounds = super::body::contents::analyze(f, plan, layout, &mut self.contents_budget, inputs);
        if let (Some(report), Some(start)) = (&mut self.report, start)
            && before > self.contents_budget
        {
            let (elements, fields) = bounds.linked();
            let status = if bounds.count() + elements + fields == 0 { "unproved" } else { "bounded" };
            let detail = format!("bounded-inputs={} shared={} elements={elements} fields={fields}", bounds.count(), inputs.len());
            report.row(contracts::CONTENTS, index, "typed", &detail, format_args!(
                "{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                before - self.contents_budget, start.elapsed().as_nanos()
            )).map_err(error)?;
        }
        Ok(bounds)
    }

    pub(super) fn aggregates(
        &mut self,
        index: usize,
        function: &crate::compiler::logical_body::Function,
        layout: &super::layout::Layout<'_>,
        direct_result: bool,
    ) -> Result<super::body::aggregates::Plan, Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.aggregate_budget;
        let mut sites = start.map(|_| String::new());
        let mut plan = super::body::aggregates::analyze(
            function,
            layout,
            &mut self.aggregate_budget,
            self.nested,
            self.arrays != 0,
            self.array_moves,
            self.payload_budget != 0,
            direct_result,
            sites.as_mut(),
        )?;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if plan.split + plan.reused > 0 { "applied" }
                else if !self.aggregates { "disabled" }
                else if function.locals.len() > 1024 || function.checked_nodes.saturating_add(function.locals.len()) > before.min(8192) { "budget" }
                else if plan.refused > 0 { "ineligible" }
                else { "no-candidate" };
            let mut detail = if plan.nested == 0 { String::new() } else { format!("nested={}", plan.nested) };
            if let Some(sites) = sites.filter(|s| !s.is_empty()) {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str(&sites);
            }
            report.row(contracts::AGGREGATES, index, "storage", &detail, format_args!("{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t0\t{}\t{}\t0\t0\t{}",
                plan.visits, start.elapsed().as_nanos(), plan.reused, plan.split, plan.refused)).map_err(error)?;
        }
        plan.field_loads = self.field_loads;
        plan.payloads = self.payload_budget != 0;
        Ok(plan)
    }

    pub(super) fn owner_fields(&self) -> Option<&super::regions::Regions> {
        self.owner_fields.then_some(&self.regions)
    }

    pub(super) fn returned_guards(
        &mut self, id: FuncId, f: &mut cranelift_codegen::ir::Function, index: usize,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)],
    ) -> Result<(), Diagnostic> {
        if self.returned_budget == 0 || roots.is_empty() { return Ok(()); }
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.returned_budget;
        let mut counts = super::guards::returned::Counts::default();
        let status = self.returned.run(id, f, roots, &self.regions, &mut self.returned_budget, &mut counts);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.returned_budget;
            let detail = format!("facts={},word={},byte={},loads={}", counts.facts, counts.bounds, counts.bytes, counts.loads);
            report.row(contracts::RETURNED, index, "post-simplify", &detail,
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t{}\t0\t0\t0\t0",
                    start.elapsed().as_nanos(), counts.bounds + counts.bytes)).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn entry_loads(
        &mut self, f: &mut cranelift_codegen::ir::Function, index: usize,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)],
        words: &[(cranelift_codegen::ir::Value, u64)],
    ) -> Result<(), Diagnostic> {
        if self.field_budget == 0 { return Ok(()); }
        let before = self.field_budget;
        let cells = super::regions::mark_entry_loads(f, roots, words, &mut self.field_budget);
        if cells != 0 && let Some(report) = &mut self.report {
            let visits = before - self.field_budget;
            report.row(contracts::FIELD_LOADS, index, "post-simplify", "entry", format_args!(
                "{index}\tapplied\t{visits}\t{cells}\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0"
            )).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn traversals(&mut self, index: usize, f: &mut cranelift_codegen::ir::Function) -> Result<(), Diagnostic> {
        let before = self.traversal_budget;
        if before == 0 || f.dfg.mem_flags.get(cranelift_codegen::ir::MemFlagsData::new().with_notrap()).is_none() {
            return Ok(());
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let changed = super::induction::unused::bypass(f, &mut self.traversal_budget);
        let visits = before - self.traversal_budget;
        if visits != 0 && let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if changed != 0 { "applied" } else { "no-match" };
            report.row(contracts::TRAVERSALS, index, "post-simplify", "", format_args!(
                "{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t0\t{changed}\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn payloads(
        &mut self,
        index: usize,
        f: &mut cranelift_codegen::ir::Function,
        takes: Option<&[super::regions::payload::Take]>,
    ) -> Result<(), Diagnostic> {
        let before = self.payload_budget;
        if before == 0 || takes.is_some_and(|t| t.is_empty()) { return Ok(()) }
        let start = self.report.as_ref().map(|_| Instant::now());
        let (phase, changed) = match takes {
            Some(takes) => ("lower", super::regions::payload::prepare(f, takes, &mut self.payload_budget)),
            None => ("placement", super::regions::payload::place(f, &mut self.payload_budget)),
        };
        let visits = before - self.payload_budget;
        if visits != 0 && let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if changed != 0 { "applied" } else { "no-match" };
            report.row(contracts::PAYLOADS, index, phase, "cells", format_args!(
                "{index}\t{status}\t{visits}\t{changed}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn field_loads(&mut self, index: usize, cells: usize) -> Result<(), Diagnostic> {
        if cells != 0 && let Some(report) = &mut self.report {
            report.row(contracts::FIELD_LOADS, index, "lower", "cells", format_args!(
                "{index}\tapplied\t{cells}\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0"
            )).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn pairs(&self, nodes: usize) -> super::body::pairs::Pairs {
        super::body::pairs::Pairs {
            snapshots: self.snapshots && self.pairs,
            array_moves: self.array_moves,
            records: self.record_copies,
            compact: self.compact && self.pairs,
            store_pairs: self.store_pairs,
            wide_pairs: self.wide_pairs && self.store_pairs,
            recurrences: self.recurrences,
            saved_seeds: self.saved_seeds && nodes <= 512,
            recurrence_masks: self.recurrence_masks,
            limit: self.pair_budget.min(256),
            ..Default::default()
        }
    }

    pub(super) fn finish_divisions(&mut self, index: usize, counts: super::body::divisors::Counts) -> Result<(), Diagnostic> {
        if let Some(report) = &mut self.report {
            let status = if !self.divisors { "disabled" }
                else if counts.reduced > 0 { "applied" }
                else if counts.exhausted { "budget" }
                else if counts.visits > 0 { "no-identity" }
                else { "no-proved-divisor" };
            report.row(contracts::DIVISORS, index, "lower", &counts.decisions, format_args!("{index}\t{status}\t{}\t0\t0\t0\t0\t0\t0\t{}\t0\t0\t0\t{}",
                counts.visits, counts.reduced, usize::from(counts.exhausted))).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn charge_pairs(&mut self, state: &super::body::pairs::Pairs) {
        self.pair_budget -= state.visits;
        self.expansion -= state.growth;
    }

    pub(super) fn finish_pairs(&mut self, index: usize, mut state: super::body::pairs::Pairs,
        f: &mut cranelift_codegen::ir::Function, expanded: bool,
    ) -> Result<(), Diagnostic> {
        // A helper may supply the division, the update, or both. Original
        // source-level decisions alone do not describe an inlined loop.
        if (expanded || state.packed != 0) && self.pair_fold_budget != 0 && self.expansion >= 6 {
            let start = self.report.as_ref().map(|_| Instant::now());
            let before = self.pair_fold_budget;
            let split = super::body::pairs::folds::run(f, &mut self.pair_fold_budget);
            let growth = if split.is_some() { 6 } else { 0 };
            self.expansion -= growth;
            if let (Some(report), Some(start)) = (&mut self.report, start)
                && self.pair_fold_budget != before
            {
                let (status, detail) = match split {
                    Some(site) => ("applied", format!("{site}=scalar-divide-fold")),
                    None => ("no-match", String::new()),
                };
                report.row(contracts::PAIR_FOLDS, index, "post-simplify", &detail, format_args!(
                    "{index}\t{status}\t{}\t0\t0\t0\t{growth}\t{}\t0\t{}\t0\t0\t0\t0",
                    before - self.pair_fold_budget, start.elapsed().as_nanos(), usize::from(split.is_some()))).map_err(error)?;
            }
        }
        if state.word_pairs && self.bit_pair_budget != 0 {
            let start = self.report.as_ref().map(|_| Instant::now());
            let before = self.bit_pair_budget;
            let growth = self.expansion;
            let mut sites = start.map(|_| String::new());
            let count = super::body::pairs::bits::run(
                f, &mut self.bit_pair_budget, &mut self.expansion, sites.as_mut(),
            );
            if let (Some(report), Some(start)) = (&mut self.report, start) {
                let visits = before - self.bit_pair_budget;
                let status = if count != 0 { "applied" }
                    else if visits == 0 { "budget" } else { "no-match" };
                report.row(contracts::PAIR_BITS, index, "post-simplify", sites.as_deref().unwrap_or_default(),
                    format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t{}\t{}\t0\t{count}\t0\t0\t0\t0",
                        growth - self.expansion, start.elapsed().as_nanos())).map_err(error)?;
            }
        }
        if !state.words.is_empty() {
            state.finish_words(f, self.report.is_some());
        }
        let n = f.dfg.num_insts();
        if (6..=2048).contains(&n) && n <= self.field_word_budget
            && self.expansion >= 3 && f.dfg.alias_regions.len() > 0
        {
            self.field_word_budget -= n;
            let start = self.report.as_ref().map(|_| Instant::now());
            let (loads, stores, growth) = super::body::pairs::words::indexed_words(f, self.expansion);
            self.expansion -= growth;
            if let (Some(report), Some(start)) = (&mut self.report, start) {
                let status = if loads + stores > 0 { "applied" } else { "no-match" };
                let detail = format!("loads={loads},stores={stores}");
                report.row(contracts::FIELD_WORDS, index, "post-simplify", &detail, format_args!(
                    "{index}\t{status}\t{n}\t0\t0\t0\t{growth}\t{}\t0\t{loads}\t{stores}\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
            }
        }
        if let Some(report) = &mut self.report {
            let status = if state.packed > 0 { "applied" }
                else if !self.pairs { "disabled" }
                else if state.visits == state.limit { "budget" }
                else if state.declined > 0 { "incompatible" }
                else { "no-pairs" };
            let mut detail = if state.copied == 0 { String::new() } else { format!("snapshot-bytes={}", state.copied) };
            if state.initialized > 0 {
                use std::fmt::Write as _;
                if !detail.is_empty() { detail.push(','); }
                write!(detail, "initialized={}", state.initialized).unwrap();
            }
            if !state.sites.is_empty() {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str(&state.sites);
            }
            report.row(contracts::PAIRS, index, "lower", &detail, format_args!("{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t0\t{}\t0\t0\t0\t{}",
                state.visits, state.growth, state.elapsed, state.packed, state.declined)).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn loops(&self, short_slices: u64) -> super::body::unroll::State {
        super::body::unroll::State {
            measure: self.report.is_some(),
            scan: self.scan,
            widen: self.widen,
            lanes: self.lanes,
            original_scan: self.original_scan,
            maps: self.maps,
            numeric: self.numeric_budget != 0,
            checked_sums: self.checked_sums,
            fusion: self.fusion && self.numeric_budget != 0,
            overwrite_maps: self.overwrite_maps,
            empty_allocations: self.empty_allocations,
            niches: self.edges && self.edge_budget > 0,
            token_reads: self.unread && self.scalar && self.frame_budget.is_some(),
            destinations: self.destinations,
            increments: self.increments,
            numeric_helpers: self.mapcall_budget != 0,
            numeric_fuel: self.numeric_budget.min(1024),
            zipmaps: self.zipmaps,
            fold: self.fold,
            rangescan: self.rangescan,
            extrema: self.extrema,
            stream: self.stream && self.conditions,
            short_slices,
            unswitch: self.unswitch,
            extentguards: self.extentguards,
            entryguards: self.entryguards,
            peel: self.peel,
            arithmetic: self.arithmetic,
            canonical: self.canonical,
            reductions: self.reductions,
            conditions: self.conditions,
            factor: self.unroll,
            available: self.expansion.min(256),
            visit_limit: self.loop_visits.min(128),
            double: self.double,
            fixed_budget: self.fixed_budget.min(4096),
            ..Default::default()
        }
    }

    pub(super) fn finish_loops(
        &mut self,
        index: usize,
        state: super::body::unroll::State,
    ) -> Result<(), Diagnostic> {
        self.expansion -= state.growth;
        self.numeric_budget -= state.numeric_work;
        self.loop_visits -= state.visits;
        self.fixed_budget -= state.fixed_visits;
        if let Some(report) = &mut self.report {
            if state.empty_requests + state.empty_releases > 0 {
                let detail = format!("empty-requests={},empty-releases={}", state.empty_requests, state.empty_releases);
                report.row(contracts::AGGREGATES, index, "empty", &detail, format_args!("{index}\tapplied\t0\t0\t0\t0\t0\t0\t0\t{}\t0\t0\t0\t0",
                    state.empty_requests + state.empty_releases)).map_err(error)?;
            }
            let status = if !self.shifts { "disabled" }
                else if state.shifts_removed != 0 { "applied" }
                else if state.shift_visits != 0 { "missing-proof" }
                else { "no-shift" };
            report.row(contracts::SHIFTS, index, "lower", &state.shift_sites, format_args!("{index}\t{status}\t{}\t0\t0\t0\t0\t0\t0\t{}\t0\t0\t0\t{}",
                state.shift_visits, state.shifts_removed, state.shift_visits - state.shifts_removed)).map_err(error)?;
            let e = &state.extent;
            if e.visits != 0 {
                let status = if e.versions != 0 { "applied" }
                    else if e.refused != 0 { "cost" }
                    else { "no-bounded-products" };
                report.row(contracts::EXTENTS, index, "lower", &e.detail, format_args!("{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t{}\t{}\t0\t0\t0\t{}",
                    e.visits, e.growth, e.ns, e.versions, e.checks, e.refused)).map_err(error)?;
            }
            let status = if !self.unswitch && !self.peel { "disabled" }
                else if state.unswitched + state.peeled != 0 { "applied" }
                else if state.refused != 0 { "cost" }
                else if state.considered != 0 { "variant-or-effectful" }
                else { "no-branch" };
            let mut detail = if state.guarded_versions != 0 {
                format!("entry-guarded={}", state.guarded_versions)
            } else {
                String::new()
            };
            if !state.version_sites.is_empty() {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str(&state.version_sites);
            }
            report.row(contracts::UNSWITCH, index, "lower", &detail, format_args!("{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t{}\t{}\t0\t0\t0\t{}",
                state.considered, state.unswitch_growth, state.unswitch_ns, state.unswitched, state.peeled, state.refused)).map_err(error)?;
            let status = if !self.reductions || self.unroll == Some(1) { "disabled" }
                else if self.unroll.is_some() { "forced-unroll" }
                else if state.split > 0 { "applied" }
                else if state.split_budget > 0 { "budget" }
                else if state.split_refused > 0 { "cost" }
                else if state.exhausted { "budget" }
                else if state.split_visits > 0 { "no-recurrence" }
                else { "no-candidate" };
            report.row(contracts::REDUCTIONS, index, "lower", &state.split_sites, format_args!("{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t0\t{}\t0\t0\t0\t{}",
                state.split_visits, state.split_growth, state.split_ns, state.split, state.split_refused + state.split_budget)).map_err(error)?;
            let status = if !self.fold || !self.scan { "disabled" }
                else if state.folds > 0 { "applied" }
                else if state.fold_budget != 0 { "budget" }
                else if state.fold_short > 0 { "short" }
                else if state.fold_visits == 0 { "no-candidate" }
                else { "no-recurrence" };
            report.row(contracts::FOLD, index, "lower", &state.fold_sites, format_args!("{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t0\t{}\t0\t0\t0\t{}",
                state.fold_visits, state.fold_growth, state.fold_ns, state.folds, state.fold_budget)).map_err(error)?;
            let mut detail = if state.mapped + state.map_limits > 0 {
                format!("range={},stream={},maps={},distance-guards={},map-budget={}",
                    state.ranged, state.streams, state.mapped, state.guarded_maps, state.map_limits)
            } else if state.streams + state.ranged > 0 {
                format!("range={},stream={}", state.ranged, state.streams)
            } else { String::new() };
            if state.zipped + state.copied != 0 {
                use std::fmt::Write as _;
                let _ = write!(detail, ",zipped={},copied={}", state.zipped, state.copied);
            }
            if state.lane_counts != 0 {
                use std::fmt::Write as _;
                if !detail.is_empty() { detail.push(','); }
                let _ = write!(detail, "lane-counts={}", state.lane_counts);
            }
            if state.scan_short + state.scan_budget != 0 {
                use std::fmt::Write as _;
                if !detail.is_empty() { detail.push(','); }
                let _ = write!(detail, "short={},budget={}", state.scan_short, state.scan_budget);
            }
            if !state.scan_sites.is_empty() {
                if !detail.is_empty() { detail.push(','); }
                detail.push_str("sites=");
                detail.push_str(&state.scan_sites);
            }
            if state.descriptor_guards != 0 {
                use std::fmt::Write as _;
                if !detail.is_empty() { detail.push(','); }
                let _ = write!(detail, "descriptor-guards={}", state.descriptor_guards);
            }
            let scan_growth = state.scans * 40 + state.stream_extra + state.search_extra + state.ranged * 16 + state.mapped * 40 + state.zipped * 32 + state.map_extra + state.path_growth;
            let outcome = if !self.scan { "disabled" } else if state.scans > 0 { "applied" }
                else if state.scan_budget + state.map_limits != 0 { "budget" }
                else if state.scan_short != 0 { "short" }
                else { "no-scan" };
            report.row(contracts::SCAN, index, "lower", &detail, format_args!("{index}\t{outcome}\t{}\t0\t0\t0\t{}\t{}\t0\t{}\t0\t0\t0\t0",
                state.scan_visits, scan_growth, state.scan_ns.saturating_sub(state.fold_ns), state.scans)).map_err(error)?;
            let status = if self.unroll == Some(1) {
                "disabled"
            } else if state.exhausted || state.available == 0 {
                "budget"
            } else if state.partial + state.full > 0 {
                "applied"
            } else if state.declined > 0 {
                "cost"
            } else {
                "no-counted-loop"
            };
            report.row(contracts::UNROLL, index, "lower", &state.decisions, format_args!("{index}\t{status}\t{}\t0\t0\t0\t{}\t{}\t0\t0\t0\t{}\t{}\t{}",
                state.visits + state.fixed_visits - state.scan_visits - state.considered - e.visits, state.growth - e.growth - state.fold_growth - scan_growth - state.unswitch_growth - state.split_growth, state.ns.saturating_sub(state.split_ns), state.full, state.partial, state.declined
            ))
            .map_err(error)?;
        }
        Ok(())
    }

    fn scalar_settings(&self) -> super::scalar::Counts {
        super::scalar::Counts {
            sites: self.report.as_ref().map(|_| String::new()),
            sparse: self.sparse,
            joined: self.joined,
            read_reuse: self.read_reuse,
            quotient: self.quotient,
            columns: self.columns,
            stack_reads: self.unread && self.frame_budget.is_some(),
            cycles: self.carried && self.columns && self.induction.is_some(),
            bitfacts: self.bitfacts,
            rem_bounds: self.rem_bounds,
            intervals: self.intervals,
            unrestricted: self.unrestricted,
            ..Default::default()
        }
    }

    pub(super) fn thresholds(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: &super::alias::Flow,
        inputs: &mut super::thresholds::Inputs,
        frame: u32,
        index: usize,
    ) -> Result<bool, Diagnostic> {
        let visits = f.dfg.num_insts();
        if visits > self.threshold_budget || !(4..=512).contains(&visits)
            || self.expansion < super::thresholds::GROWTH
        {
            return Ok(false);
        }
        self.threshold_budget -= visits;
        let start = self.report.as_ref().map(|_| Instant::now());
        let result = super::thresholds::run(f, flow, inputs, frame);
        let count = usize::from(result.is_some());
        let cost = count * super::thresholds::GROWTH;
        self.expansion -= cost;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if count != 0 { "applied" } else { "no-match" };
            let detail = result.as_ref().map(|r| r.description()).unwrap_or_default();
            report.row(contracts::THRESHOLDS, index, "post-inline", &detail, format_args!(
                "{index}\t{status}\t{visits}\t{count}\t0\t0\t{cost}\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(result.is_some_and(|r| r.changes_control()))
    }

    pub(super) fn word_state(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        flow: &super::alias::Flow,
        views: &[(cranelift_codegen::ir::Value, super::alias::Root)],
        print: FuncId,
        index: usize,
    ) -> Result<bool, Diagnostic> {
        let visits = f.dfg.num_insts();
        if visits > self.word_state_budget || !(8..=384).contains(&visits) || views.len() > 16
            || !views.iter().any(|(_, r)| r.mutable && r.bytes == 8)
        {
            return Ok(false);
        }
        self.word_state_budget -= visits;
        let start = self.report.as_ref().map(|_| Instant::now());
        let count = super::regions::cycle::word(f, flow, views, print).unwrap_or(0);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if count != 0 { "applied" } else { "no-match" };
            report.row(contracts::WORD_STATE, index, "post-inline", "", format_args!(
                "{index}\t{status}\t{visits}\t{count}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(count != 0)
    }

    pub(super) fn simplify(
        &mut self,
        f: &mut cranelift_codegen::ir::Function,
        mut flow: Option<super::alias::Flow>,
        index: usize,
        projected_result: bool,
        placement: &mut Vec<cranelift_codegen::ir::Inst>,
        id: FuncId,
        mutable_words: &[(cranelift_codegen::ir::Value, u64)],
        print: FuncId,
        state: super::regions::cycle::state::Loans<'_>,
    ) -> Result<(), Diagnostic> {
        let roots = state.roots;
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut values = self.scalar_settings();
        values.projected_result = projected_result;
        let loans = if self.revisit && !roots.is_empty() && roots.len() <= 32
            && f.dfg.num_insts() <= 64 && self.regions.multiple_reads(id)
        {
            roots
        } else {
            &[]
        };
        // The cost screen for loop-carried state used to disable even
        // adjacent identical checks in a function with unrelated calls.
        // Reuse both SSA results (including the overflow bit) under the
        // scalar pass's existing dominance, use and work limits.
        let checked_values = self.checked_values;
        let status = match flow.as_ref() {
            _ if !self.scalar => "disabled",
            None => "no-flow",
            Some(flow) => super::scalar::run_with_loans(f, flow, &mut values, &mut self.scalar_budget, self.executable, checked_values, loans),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let mut details = if values.queries + values.deferred > 0 {
                format!("repeated-checks={},deferred={},bounds={},proven={}",
                    values.repeated_checks, values.deferred, values.queries, values.proven)
            } else if values.repeated_checks == 0 { String::new() } else {
                format!("repeated-checks={}", values.repeated_checks)
            };
            if values.pruned != 0 {
                if !details.is_empty() { details.push(','); }
                details.push_str(&format!("dead-arguments={}", values.pruned));
            }
            if values.converged {
                if !details.is_empty() { details.push(','); }
                details.push_str("converged-inputs");
            }
            if values.comparisons != 0 {
                if !details.is_empty() { details.push(','); }
                details.push_str(&format!("bounded-comparisons={}", values.comparisons));
            }
            if values.skipped != 0 {
                if !details.is_empty() { details.push(','); }
                details.push_str(&format!("dead-blocks={}", values.skipped));
            }
            if let Some(sites) = values.sites.as_deref().filter(|s| !s.is_empty()) {
                if !details.is_empty() { details.push(','); }
                details.push_str(sites);
            }
            report.row(contracts::SCALAR, index, "simplify", &details, format_args!("{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t{}\t{}\t{}\t0\t0\t0",
                values.visits,
                values.reused,
                start.elapsed().as_nanos(),
                values.branches,
                values.dead,
                values.folded
            ))
            .map_err(error)?;
        }
        let mut pending = PendingFlow::default();
        pending.scalar(&values);
        let mut merged = false;
        let live_columns = self.revisit && self.columns && self.joined && self.across_joins;
        if let Some(current) = &mut flow {
            if self.revisit && self.columns
                && (values.repeated_checks != 0 || values.branches != 0 || !values.joins.is_empty())
            {
                let reachable = live_columns && values.branches != 0;
                if reachable {
                    pending.before_values(f, current, true);
                } else {
                    pending.before_columns(f, current);
                }
                merged = self.merge_columns(f, Some(current), index, "post-scalar",
                    (values.repeated_checks == 0 && values.branches == 0).then_some(values.joins.as_slice()),
                    if reachable { Columns::Reachable } else { Columns::All })?.removed != 0;
                pending.equivalences(merged);
            }
            // Even if guards remove nothing, they must see the new joins.
            pending.before_values(f, current, self.across_joins);
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut counts = super::guards::Counts { sites: self.report.as_ref().map(|_| String::new()), ..Default::default() };
        let status = match flow.as_ref() {
            _ if !self.guards => "disabled",
            None => "no-flow",
            Some(_) if f.dfg.num_insts() < 3 => "tiny",
            Some(flow) => super::guards::simplify(f, flow, &mut counts, &mut self.guard_budget, self.across_joins, self.guard_checks, self.bound_inputs),
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            report.row(contracts::GUARDS, index, "simplify", counts.sites.as_deref().unwrap_or_default(), format_args!("{index}\t{status}\t{}\t0\t0\t0\t0\t{}\t{}\t{}\t{}\t0\t0\t0",
                counts.visits,
                start.elapsed().as_nanos(),
                counts.branches,
                counts.removed,
                counts.checks
            ))
            .map_err(error)?;
        }
        // A value replacement can unify incoming arguments without an
        // edge edit. Consumers visited with the old join map need the
        // refreshed equivalences even if no guard or column changed. Rebuild
        // incoming-value equivalences together with the CFG after each
        // edit. The module budget and per-function limit bound cascades.
        let mut read_wave = values.removed_read.then_some(0);
        let mut result_wave = (values.reused != 0 || merged).then_some(0);
        if let Some(current) = &mut flow
            && self.revisit && (values.converged || merged || values.branches + counts.removed > 0)
        {
            const MAX_WAVES: usize = 3;
            // The first guard walk already observed initial scalar and
            // column edits. Only subsequent changes need a second walk.
            pending.take_guards();
            let mut guards_changed = counts.removed != 0;
            pending.edges(guards_changed);
            let mut candidates = counts.branches - counts.removed;
            let mut changed_edges = guards_changed || values.branches != 0;
            for wave in 1..=MAX_WAVES {
                if f.dfg.num_insts() > self.revisit_budget {
                    if let Some(report) = &mut self.report {
                        let details = format!("wave={wave},remaining={}", self.revisit_budget);
                        report.row(contracts::REVISIT, index, "revisit", &details, format_args!("{index}\tbudget\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0"))
                            .map_err(error)?;
                    }
                    break;
                }
                pending.before_values(f, current, true);
                // Initial scalar edge changes already ran the full column
                // check. A guard edit or a later wave invalidates it again.
                if live_columns && changed_edges && (wave > 1 || guards_changed) {
                    let changes = self.merge_columns(f, Some(current), index, "live-edges", None, Columns::Reachable)?;
                    pending.equivalences(changes.removed != 0);
                    pending.before_values(f, current, true);
                }
                if changed_edges && self.regions_enabled && !roots.is_empty() {
                    result_wave = Some(wave);
                    read_wave = None;
                    // A removed store can turn a writer into a getter in
                    // this same wave. Publish only complete facts, in order.
                    enum Refresh { Writes, Reads }
                    let mut write_survey = false;
                    for query in [Refresh::Writes, Refresh::Reads] {
                        let start = self.report.as_ref().map(|_| Instant::now());
                        let (kind, refresh) = match query {
                            Refresh::Writes => {
                                let result = self.regions.refresh_writes(id, f, current, roots);
                                write_survey = result.is_some();
                                ("writes", result)
                            }
                            Refresh::Reads => ("reads", self.regions.refresh_reads(id, f, current, roots, write_survey)),
                        };
                        if let Some((cost, outcome)) = refresh
                            && let (Some(report), Some(start)) = (&mut self.report, start)
                        {
                            report.region_refresh(index, wave, kind, outcome, cost, start).map_err(error)?;
                        }
                    }
                }
                // Removed arms can turn a carried update into a copy.
                // Reuse the refreshed CFG and charge the induction budget.
                if changed_edges && self.carried && self.induction.is_some() {
                    let (edited, proposals) = self.induction(f, Some(current), index, LoopStage::Revisit)?;
                    for inst in proposals {
                        if !placement.contains(&inst) {
                            placement.push(inst);
                        }
                    }
                    pending.equivalences(edited);
                    pending.before_values(f, current, true);
                }
                let start = self.report.as_ref().map(|_| Instant::now());
                let mut next = self.scalar_settings();
                next.projected_result = projected_result;
                next.prune = self.columns;
                let status = super::scalar::run_with_loans(
                    f, current, &mut next, &mut self.revisit_budget, true, checked_values, loans,
                );
                let scalar_ns = start.map(|t| t.elapsed().as_nanos());
                // A removed edge can make another comparison dominate
                // its use. Recheck only if at least two branches survive.
                candidates = candidates.saturating_sub(next.branches);
                pending.scalar(&next);
                let mut guards = super::guards::Counts { sites: self.report.as_ref().map(|_| String::new()), ..Default::default() };
                if self.guards && self.across_joins && candidates >= 2
                    && self.guard_budget.min(self.revisit_budget) >= f.dfg.num_insts()
                    && pending.take_guards()
                {
                    let guard_start = self.report.as_ref().map(|_| Instant::now());
                    pending.before_values(f, current, true);
                    let mut budget = self.guard_budget.min(self.revisit_budget);
                    let outcome = super::guards::simplify(
                        f, current, &mut guards, &mut budget, true, self.guard_checks, self.bound_inputs,
                    );
                    self.guard_budget -= guards.visits;
                    self.revisit_budget -= guards.visits;
                    candidates = guards.branches - guards.removed;
                    if let (Some(report), Some(begin)) = (&mut self.report, guard_start) {
                        let details = format!("wave={wave},{}", guards.sites.as_deref().unwrap_or_default());
                        report.row(contracts::GUARDS, index, "revisit", &details, format_args!("{index}\t{outcome}\t{}\t0\t0\t0\t0\t{}\t{}\t{}\t{}\t0\t0\t0",
                            guards.visits, begin.elapsed().as_nanos(), guards.branches, guards.removed, guards.checks)).map_err(error)?;
                    }
                }
                guards_changed = guards.removed != 0;
                changed_edges = guards_changed || next.branches != 0;
                pending.edges(guards_changed);
                // An unchanged CFG is sufficient for another exact join
                // check. After an edge edit defer to the next fresh flow.
                let joined = next.branches == 0 && !guards_changed && !next.joins.is_empty()
                    && self.merge_columns(f, Some(current), index, "revisit", Some(&next.joins), Columns::All)?.removed != 0;
                pending.equivalences(joined);
                if next.removed_read { read_wave = Some(wave); }
                if next.reused != 0 || joined || changed_edges {
                    result_wave = Some(wave);
                }
                let stable = next.branches == 0 && !next.converged && !guards_changed && !joined;
                if let (Some(report), Some(ns)) = (&mut self.report, scalar_ns) {
                    let outcome = if status == "budget" { "budget" }
                        else if stable { "stable" }
                        else if wave == MAX_WAVES { "limit" }
                        else { "changed" };
                    let mut details = format!("wave={wave},edges={outcome},bounded-comparisons={},bounds={},proven={},dead-blocks={},dead-arguments={},converged-inputs={}",
                        next.comparisons, next.queries, next.proven, next.skipped, next.pruned, next.converged);
                    if let Some(sites) = next.sites.as_deref().filter(|s| !s.is_empty()) {
                        details.push(',');
                        details.push_str(sites);
                    }
                    report.row(contracts::REVISIT, index, "revisit", &details, format_args!("{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t{}\t{}\t{}\t0\t0\t0",
                        next.visits, next.reused, ns, next.branches, next.dead, next.folded))
                        .map_err(error)?;
                }
                if stable {
                    break;
                }
            }
        }
        // A dead scalar use can remove the last read of a field without
        // an edge edit. Recheck all remaining reads, including trap inputs.
        if let Some(wave) = read_wave && let Some(current) = &mut flow {
            pending.before_values(f, current, true);
            let start = self.report.as_ref().map(|_| Instant::now());
            if let Some((cost, outcome)) = self.regions.refresh_reads(id, f, current, roots, false)
                && let (Some(report), Some(start)) = (&mut self.report, start)
            {
                report.region_refresh(index, wave, "reads", outcome, cost, start).map_err(error)?;
            }
        }
        // A scalar identity can expose a getter without changing an edge.
        // Only later callers consume this summary, so combine all edits
        // into one query after the last wave and refresh stale inputs first.
        if self.revisit && let Some(wave) = result_wave
            && !roots.is_empty() && self.regions.needs_result(id)
            && let Some(current) = &mut flow
        {
            pending.before_values(f, current, true);
            let start = self.report.as_ref().map(|_| Instant::now());
            if let Some((cost, outcome)) = self.regions.refresh_result(id, f, current, roots)
                && let (Some(report), Some(start)) = (&mut self.report, start)
            {
                report.region_refresh(index, wave, "returned-field", outcome, cost, start).map_err(error)?;
            }
        }
        let mut carried = false;
        if let Some(current) = &mut flow
            && super::regions::cycle::candidate(f, roots, self.field_cycle_budget)
        {
            let start = self.report.as_ref().map(|_| Instant::now());
            let visits = f.dfg.num_insts();
            self.field_cycle_budget -= visits;
            pending.before_values(f, current, true);
            let count = super::regions::cycle::forward(f, current, roots, mutable_words, &self.regions, print).unwrap_or(0);
            carried = count != 0;
            if let (Some(report), Some(start)) = (&mut self.report, start) {
                let status = if count != 0 { "applied" } else { "no-match" };
                report.row(contracts::FIELD_CYCLE, index, "post-simplify", "", format_args!(
                    "{index}\t{status}\t{visits}\t{count}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
            }
        }
        if !carried && state.eligible(f, self.state_words_budget)
            && let Some(current) = &mut flow
        {
            let start = self.report.as_ref().map(|_| Instant::now());
            let visits = f.dfg.num_insts();
            self.state_words_budget -= visits;
            pending.before_values(f, current, true);
            let counts = super::regions::cycle::state::forward(f, current, &state, &self.regions, print)
                .unwrap_or_default();
            carried = counts.fields != 0;
            if counts.exits != 0 {
                current.refresh(f, true, true);
            }
            if let (Some(report), Some(start)) = (&mut self.report, start) {
                let status = if counts.fields != 0 { "applied" } else { "no-match" };
                let detail = format!("fields={} refreshes={} deferred={} exits={}",
                    counts.fields, counts.refreshes, counts.deferred, counts.exits);
                report.row(contracts::STATE_WORDS, index, "post-simplify", &detail, format_args!(
                    "{index}\t{status}\t{visits}\t{}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                    counts.reads, start.elapsed().as_nanos())).map_err(error)?;
            }
        }
        // Carrying a field can introduce a second copy of an existing
        // recurrence. Recheck incoming operands directly on the unchanged
        // CFG. Do not introduce new strides or placement proposals here.
        if carried && self.revisit && self.carried && self.reprice_budget != 0 {
            self.induction(f, flow.as_ref(), index, LoopStage::PostState)?;
        }
        // Try the newly exposed pure joins once, after the last consumer
        // of incoming-value facts and before selecting diamonds.
        if self.late_edge_budget != 0
            && (carried || result_wave.is_some() || values.branches + counts.removed + values.dead != 0)
            && let Some(current) = flow
        {
            let start = self.report.as_ref().map(|_| Instant::now());
            let mut decisions = self.report.as_ref().map(|_| String::new());
            let (visits, changed) = super::edges::revisit(f, current, pending.control,
                &mut self.late_edge_budget, decisions.as_mut());
            if let (Some(report), Some(start)) = (&mut self.report, start) {
                let status = if changed != 0 { "applied" } else if visits == 0 { "budget" } else { "no-dispatch" };
                report.row(contracts::LATE_EDGES, index, "post-simplify", decisions.as_deref().unwrap_or_default(),
                    format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t{changed}\t0\t0\t0\t0\t0",
                        start.elapsed().as_nanos())).map_err(error)?;
            }
        }
        // Consume the simplified graph after all queries using the old flow.
        self.select_diamonds(f, index, "post-simplify")
    }

    fn select_diamonds(
        &mut self, f: &mut cranelift_codegen::ir::Function, index: usize, stage: &str,
    ) -> super::Result<()> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let (visits, changed) = super::edges::select_diamonds(f, &mut self.select_budget, self.select_steps, decisions.as_mut());
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if !self.selects { "disabled" }
                else if changed != 0 { "applied" }
                else if !(4..=2048).contains(&f.dfg.num_insts()) { "size" }
                else if visits == 0 { "budget" }
                else { "no-match" };
            report.row(contracts::SELECTS, index, stage, decisions.as_deref().unwrap_or_default(),
                format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t{changed}\t0\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn repeated(&mut self, plan: &crate::compiler::instances::Plan,
        functions: &[super::Function], f: &mut cranelift_codegen::ir::Function,
        roots: &[(cranelift_codegen::ir::Value, super::alias::Root)], index: usize,
    ) -> Result<(), Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let before = self.effects.as_ref().map_or(0, |q| q.remaining);
        let mut counts = super::effects::Counts::default();
        let status = match &mut self.effects {
            Some(q) => q.run(plan, functions, f, roots, &self.regions, &mut counts, start.is_some(), self.interleaved, self.joined),
            None => "disabled",
        };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let remaining = self.effects.as_ref().map_or(0, |q| q.remaining);
            if self.effects.is_some() {
                use std::fmt::Write as _;
                let _ = write!(counts.details, "remaining={remaining}");
            }
            report.row(contracts::EFFECTS, index, "pre-inline", &counts.details, format_args!("{index}\t{status}\t{}\t{}\t0\t0\t0\t{}\t0\t{}\t0\t0\t0\t{}",
                before - remaining, counts.considered, start.elapsed().as_nanos(), counts.reused,
                counts.considered - counts.reused)).map_err(error)?;
        }
        Ok(())
    }

    pub(super) fn prepare_calls(&self, candidates: &Candidates, f: &mut cranelift_codegen::ir::Function) -> Stats {
        let mut stats = Stats::default();
        stats.special.relations = self.relations;
        stats.special.residual = self.residual;
        stats.special.tag_calls = self.tag_calls;
        stats.join_results = self.join_results && candidates.selective();
        stats.special.recursion = self.recursion && candidates.selective();
        stats.special.limit = self.special_clones.min(2);
        if stats.special.limit > 0 { stats.special.budget = self.special_budget.min(1024); }
        stats.special.measure = self.specialize && self.report.is_some();
        if stats.special.budget > 0 && candidates.enabled() && !f.dfg.ext_funcs.is_empty() {
            stats.special.prepare(candidates, f);
        }
        stats
    }

    pub(super) fn inline(
        &mut self,
        candidates: &Candidates,
        context: &mut Context,
        frame: u32,
        function: FuncId,
        stats: &mut Stats,
        index: usize,
    ) -> Result<Option<super::alias::Flow>, Diagnostic> {
        let start = self.report.as_ref().map(|_| Instant::now());
        let f = &context.func;
        let skipped = if !self.literals || !candidates.enabled() {
            Some("disabled")
        } else if f.dfg.ext_funcs.is_empty() {
            Some("leaf")
        } else if !reserve(
            &mut self.remaining,
            f.dfg.num_insts(),
            f.dfg.ext_funcs.len(),
        ) {
            Some("budget")
        } else {
            None
        };
        let prepared = if skipped.is_none() {
            stats.literal_sites = self.report.as_ref().map(|_| String::new());
            candidates.prepare_literals(&mut context.func, stats, &mut self.remaining)
        } else {
            Default::default()
        };
        candidates.inline(context, frame, function, &prepared, stats)?;
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if stats.inlined > 0 {
                "applied"
            } else if stats.prepared > 0 {
                "no-eligible-call"
            } else {
                skipped.unwrap_or("no-symbol-leaf")
            };
            report.row(contracts::LITERALS, index, "inline", stats.literal_sites.as_deref().unwrap_or_default(), format_args!("{index}\t{status}\t{}\t{}\t{}\t{}\t{}\t{}\t0\t0\t0\t0\t0\t0",
                stats.visits,
                stats.loads,
                stats.prepared,
                stats.inlined,
                stats.expansion,
                start.elapsed().as_nanos()
            ))
            .map_err(error)?;
        }
        let work = &stats.special;
        self.special_budget -= work.visits;
        self.special_clones -= work.clones;
        if let Some(report) = &mut self.report {
            let status = if work.clones > 0 || stats.slot_wrapper || stats.vector_wrapper || stats.repriced_leaf || stats.result_fields != 0 { "applied" } else if !self.specialize { "disabled" } else if work.budget == 0 || work.exhausted > 0 { "budget" }
                else if work.oversized_arguments > 0 { "argument-limit" }
                else if work.attempts > 0 { "unknown-or-large" } else { "no-large-call" };
            report.row(contracts::SPECIALIZE, index, "inline", &work.decisions, format_args!("{index}\t{status}\t{}\t{}\t{}\t{}\t{}\t{}\t0\t0\t0\t0\t0\t{}",
                work.visits, stats.result_fields, work.attempts, work.clones, work.growth, work.elapsed, work.attempts - work.clones + work.exhausted + work.oversized_arguments)).map_err(error)?;
        }
        let f = &mut context.func;
        let cost = f.dfg.num_insts();
        // A verified array take may arrive through an inlined helper.
        // Join its straight-line setup before deciding that a private
        // cursor lacks an entry definition.
        let private_cursor = self.payload_budget != 0 && stats.capture_candidate
            && cost <= 256 && (4..=48).contains(&f.dfg.num_blocks())
            && f.dfg.mem_flags.get(cranelift_codegen::ir::MemFlagsData::new().with_notrap()).is_some();
        // Unpacking a moved argument can introduce private copies even
        // when each input word is read only once. Forward those copies
        // in a straight line if no load must be kept live across a call.
        let transfer = stats.moved_input && cost <= 128 && f.sized_stack_slots.len() <= 4
            && f.layout.blocks().nth(1).is_none()
            && f.layout.entry_block().is_some_and(|b| {
                f.layout.block_insts(b).skip_while(|&i| !f.dfg.insts[i].opcode().is_call())
                    .all(|i| !f.dfg.insts[i].opcode().can_load())
            });
        let token_fields = (stats.takes && cost <= 128 && f.sized_stack_slots.len() <= 8 || private_cursor || transfer)
            && self.fragments && cost <= self.fragment_budget
            && (1..=16).contains(&f.sized_stack_slots.len());
        // An inlined constructor can split a single straight-line setup into
        // several blocks before the first branch. Expose those stores to
        // entry-field promotion while the ordinary scan budgets allow it.
        let small_capture = stats.capture_candidate && cost <= self.capture_budget && cost <= 512
            && f.sized_stack_slots.len() <= 4
            && f.layout.entry_block().and_then(|b| f.layout.last_inst(b))
                .is_some_and(|i| f.dfg.insts[i].opcode() == cranelift_codegen::ir::Opcode::Jump)
            && f.sized_stack_slots.values().any(|slot| (16..=64).contains(&slot.size) && slot.size % 8 == 0);
        if self.revisit && (token_fields || small_capture) {
            // A take also needs to expose the loop latch after inlining
            // a destructor. Otherwise leave loop continuations intact.
            self.linear(f, index, "post-inline", !token_fields)?;
        }
        // Linear cleanup has its own row. Exclude its work and report I/O.
        let start = self.report.as_ref().map(|_| Instant::now());
        // A borrowed word can be initialized after entry. Check the
        // incoming definitions on every path before promoting it.
        let promote_word = (stats.word_user || self.trap_tags && stats.projected)
            && cost <= 512 && f.sized_stack_slots.len() <= 16;
        stats.capture_candidate |= promote_word;
        // Avoid expanding lifetimes in large frames or revisiting
        // one-word carriers with no subword or aggregate fields.
        // Inlined record constructors inside a loop initialize their
        // fields after entry. Small private records need the typed walk
        // even when every field is a whole machine word.
        use super::inline::Fields;
        let local_record = self.record_temps && stats.capture_candidate && cost <= 768
            && (1..=4).contains(&f.sized_stack_slots.len())
            && f.sized_stack_slots.values().any(|slot| (16..=64).contains(&slot.size) && slot.key.is_none());
        let fragments = self.fragments && (self.broad_fragments || promote_word || local_record
            || (stats.slot_wrapper && cost <= 256 && f.sized_stack_slots.len() <= 16)
            || (f.sized_stack_slots.len() <= 4 && f.sized_stack_slots.values().any(|slot| {
                let partial_word = slot.size > 1 && slot.size % 8 != 0;
                // A captured byte next to a slice is padded to whole words.
                // Inspect typed accesses in small stream bodies so the tail
                // can reuse the same descriptor and byte as the vector loop.
                // A copied result wrapper initializes the caller's slot
                // on each return arm, often inside a loop after entry.
                let aggregate = slot.size > 8
                    && (!stats.capture_candidate || ((stats.stream || stats.slot_wrapper) && cost <= 512));
                slot.size <= 64 && (partial_word || aggregate)
            })));
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let (status, visits, removed) = if self.capture_budget == 0 {
            (if self.captures { "budget" } else { "disabled" }, 0, 0)
        } else if token_fields {
            // A verified take can use its own temporary pointer, then
            // pass the payload through another local to a destructor.
            // Promote both before liveness and finite-loop elimination.
            self.fragment_budget -= cost;
            let removed = super::inline::captures(f, super::inline::Fields::Typed, decisions.as_mut());
            (if removed > 0 { "applied" } else { "no-private-field" }, cost, removed)
        } else if self.sparse_fields && cost <= self.fragment_budget && super::inline::sparse_candidate(f) {
            self.fragment_budget -= cost;
            let removed = super::inline::sparse_fields(f, decisions.as_mut());
            (if removed > 0 { "applied" } else { "no-private-field" }, cost, removed)
        } else if !stats.capture_candidate && fragments && cost <= 512
            && cost <= self.fragment_budget && f.sized_stack_slots.values().any(|slot| slot.size <= 64)
        {
            self.fragment_budget -= cost;
            let fields = if self.broad_fragments { Fields::Typed } else { Fields::Reused { local: self.local_fields } };
            let removed = super::inline::captures(f, fields, decisions.as_mut());
            (if removed > 0 { "applied" } else { "no-private-field" }, cost, removed)
        } else if !stats.capture_candidate || f.sized_stack_slots.is_empty() {
            ("no-environment", 0, 0)
        } else if cost > 2048 || cost > self.capture_budget {
            ("budget", 0, 0)
        } else {
            self.capture_budget -= cost;
            let fields = if local_record { Fields::Temporaries } else if fragments { Fields::Typed } else { Fields::Words };
            let removed = super::inline::captures(f, fields, decisions.as_mut());
            (if removed > 0 { "applied" } else { "no-private-word" }, cost, removed)
        };
        stats.fields_forwarded = removed != 0;
        let before = self.loan_reads.remaining;
        let carried = if before >= cost {
            self.loan_reads.carry(f, decisions.as_mut())
        } else { 0 };
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if carried > 0 { "applied" } else { status };
            let visits = visits + before - self.loan_reads.remaining;
            let removed = removed + carried;
            report.row(contracts::CAPTURES, index, "post-inline", decisions.as_deref().unwrap_or_default(), format_args!("{index}\t{status}\t{visits}\t{removed}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        let start = self.report.as_ref().map(|_| Instant::now());
        let mut decisions = self.report.as_ref().map(|_| String::new());
        let (visits, changed, mut control) = super::edges::run(f, &mut self.edge_budget, self.shortcuts, self.threading, decisions.as_mut());
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let status = if changed > 0 { "applied" } else if !self.edges { "disabled" } else if cost < 5 { "tiny" } else if visits == 0 { "budget" } else { "no-dispatch" };
            report.row(contracts::EDGES, index, "post-inline", decisions.as_deref().unwrap_or_default(), format_args!("{index}\t{status}\t{visits}\t0\t0\t0\t0\t{}\t{changed}\t0\t0\t0\t0\t0",
                start.elapsed().as_nanos())).map_err(error)?;
        }
        // Reuse the updated control flow before computing argument
        // equivalences, which depend on the loads we may replace.
        if changed != 0 && stats.result_fields != 0 && self.arm_results && self.revisit
            && f.dfg.num_insts() <= 768 && 2 * f.dfg.num_insts() <= self.fragment_budget
        {
            let flow = control.get_or_insert_with(|| super::alias::Flow::control_only(f));
            self.result_fields(f, flow, &stats.result_slots, index)?;
        }
        Ok(control)
    }

    fn result_fields(
        &mut self, f: &mut cranelift_codegen::ir::Function, flow: &super::alias::Flow,
        slots: &[cranelift_codegen::ir::StackSlot], index: usize,
    ) -> Result<(), Diagnostic> {
        let before = self.fragment_budget;
        let start = self.report.as_ref().map(|_| Instant::now());
        let removed = super::inline::forward_arm_fields(f, flow, slots, &mut self.fragment_budget);
        if let (Some(report), Some(start)) = (&mut self.report, start) {
            let visits = before - self.fragment_budget;
            let status = if removed != 0 { "applied" } else { "no-match" };
            report.row(contracts::CAPTURES, index, "post-edges", "active-fields",
                format_args!("{index}\t{status}\t{visits}\t{removed}\t0\t0\t0\t{}\t0\t0\t0\t0\t0\t0",
                    start.elapsed().as_nanos())).map_err(error)?;
        }
        Ok(())
    }
}

// Charge the worst case before modifying either namespace or any SSA value.
// The existing inliner separately caps total expansion at 512 per caller.
fn reserve(left: &mut usize, instructions: usize, calls: usize) -> bool {
    if instructions > 2048 || calls > 64 {
        return false;
    }
    let Some(next) = left.checked_sub(instructions + calls + 4 * 64) else {
        return false;
    };
    *left = next;
    true
}

#[test]
fn exhaustion_is_atomic() {
    let mut left = 2048 + 64 + 256;
    assert!(!reserve(&mut left, 2049, 1));
    assert!(!reserve(&mut left, 1, 65));
    assert!(reserve(&mut left, 2048, 64));
    assert!(!reserve(&mut left, 1, 1));
    assert_eq!(left, 0);
}

#[test]
fn pending_flow_defers_equivalences_until_after_column_edits() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use cranelift_codegen::ir::{Function, InstBuilder, InstructionData, Opcode, types::I64};

    let mut f = Function::new();
    let entry = f.dfg.make_block();
    let join = f.dfg.make_block();
    f.layout.append_block(entry);
    f.layout.append_block(join);
    let x = f.dfg.append_block_param(entry, I64);
    let y = f.dfg.append_block_param(entry, I64);
    let arg = f.dfg.append_block_param(join, I64);
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let jump = pos.ins().jump(join, &[x.into()]);
    pos.goto_bottom(join);
    pos.ins().return_(&[arg]);
    let mut flow = super::alias::Flow::new(&f);
    assert_eq!(flow.invariant(arg), x);

    let mut pending = PendingFlow::default();
    pending.edges(true);
    pending.scalar(&super::scalar::Counts { converged: true, ..Default::default() });
    pending.before_columns(&f, &mut flow);
    assert!(!pending.control && pending.arguments);
    assert_eq!(flow.invariant(arg), arg);
    assert_eq!(flow.cfg.pred_iter(join).count(), 1);

    let destination = f.dfg.block_call(join, &[y.into()]);
    f.dfg.insts[jump] = InstructionData::Jump { opcode: Opcode::Jump, destination };
    pending.scalar(&super::scalar::Counts { pruned: 1, ..Default::default() });
    pending.before_values(&f, &mut flow, true);
    assert_eq!(flow.invariant(arg), y);
    assert!(!pending.control && !pending.arguments);
    assert!(pending.take_guards());
    assert!(!pending.take_guards());

    // A column merge after the guard walk is enough on its own, even
    // when the next scalar walk sees no new executable edges or joins.
    pending.equivalences(true);
    pending.before_values(&f, &mut flow, true);
    pending.scalar(&super::scalar::Counts::default());
    assert!(pending.take_guards());
    pending.scalar(&super::scalar::Counts { pruned: 1, ..Default::default() });
    assert!(!pending.take_guards());
}
