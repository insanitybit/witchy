//! Specialize a repeated helper on a small literal passed to its caller.
//! Direct callers can supply a word. Returned literals use a descriptor
//! guard at entry. Unknown values keep the original call.
use super::{
    BTreeMap, Body, I8, I64, Index, Input, InstBuilder, InstanceCall, IntCC, Layout, Logical,
    MemFlagsData, Plan, Private, Scalar, Stmt, Ty, Value, argument,
    evaluate::{self, Filter, Outcome},
    loan, repeated,
};
use cranelift_codegen::ir::FuncRef;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Site {
    source: usize,
    target: usize,
    literal: usize,
    base_lane: usize,
    cursor_lane: usize,
}

// A mixed site reserves bit 63 of its private argument for the hash
// selector. The corresponding bucket always takes the original path.
const PAIR: u64 = 1 << 63;

pub(super) struct Masks {
    site: Site,
    outcome: Outcome,
    guarded: bool,
    has_pair: bool,
    packed: bool,
    log_width: usize,
    table: BTreeMap<Arc<str>, [Filter; 3]>,
}

impl Masks {
    fn mixed(&self) -> bool {
        !self.guarded && self.log_width == 0 && self.has_pair
    }

    fn selected(&self, masks: &[Filter; 3]) -> Filter {
        if self.mixed() && masks[1].buckets != 0 {
            masks[1]
        } else {
            masks[self.log_width]
        }
    }

    fn encode(&self, masks: &[Filter; 3]) -> u64 {
        let selected = self.selected(masks);
        if self.packed {
            selected.keys
        } else if !self.mixed() {
            selected.buckets
        } else if masks[1].buckets != 0 {
            selected.buckets | PAIR
        } else {
            selected.buckets & !PAIR
        }
    }
}

fn scalar(ty: &Ty) -> bool {
    matches!(*ty, Ty::Bool | Ty::U64 | Ty::Unsigned(Scalar::U8))
}

// Every input is a full ABI argument. The only dynamic load in the
// specialized path is a window at the supplied cursor. The literal can
// reach the helper through an identity widening to a shared byte slice.
fn site(
    plan: &Plan,
    private: &Private,
    layout: &Layout<'_>,
    call: &InstanceCall,
    source: usize,
) -> Option<(Site, usize)> {
    let target = call.instance? as usize;
    let f = &plan.instances[target].function;
    if f.params.len() != 3
        || private.adapters.as_ref()?.contains(&target)
        || private.inputs[target].iter().any(|p| *p != Input::All)
        || private.results[target].is_some()
    {
        return None;
    }
    if !scalar(&f.result) {
        if !matches!(f.result, Ty::Sum(_)) {
            return None;
        }
        let arms = &layout.sum(f.result).ok()?.arms;
        if arms.len() > 16 || !arms.iter().all(scalar) {
            return None;
        }
    }
    let (mut cursor, mut input, mut literal) = (None, None, None);
    let mut lane = 0;
    for (i, ty) in f.params.iter().enumerate() {
        if *ty == Ty::U64 {
            cursor = Some(lane);
            lane += 1;
        } else {
            if !loan(plan, f, i as u32) {
                return None;
            }
            if argument(call, i) == Some(source as u32) {
                literal = Some(i);
            } else {
                input = Some((i, lane));
            }
            lane += 2;
        }
    }
    let (id, base_lane) = input?;
    Some((
        Site {
            source,
            target,
            literal: literal?,
            base_lane,
            cursor_lane: cursor?,
        },
        id,
    ))
}

pub(super) fn plan(
    plan: &Plan,
    private: &Private,
    layout: &Layout<'_>,
    indexes: &mut BTreeMap<usize, Box<Index>>,
    limit: usize,
    prefix_keys: bool,
) {
    let Some(adapters) = &private.adapters else {
        return;
    };
    let mut fuel = evaluate::Fuel::new(limit);
    let direct = private.literals.iter().map(|site| (site, false));
    let returned = private.returned_literals.iter().map(|site| (site, true));
    for ((id, source, text), guarded) in direct.chain(returned) {
        let i = *id;
        if !fuel.admit() {
            break;
        }
        let caller = &plan.instances[i].function;
        if i == plan.main as usize
            || adapters.contains(&i)
            || caller.suspends
            || caller.params.len() > 32
            || !loan(plan, caller, *source as u32)
            || private.inputs[i][*source] != Input::All
            || indexes.get(&i).is_some_and(|index| {
                index.paths.as_ref().is_some_and(|paths| {
                    paths.site.source != *source
                        || paths.table.contains_key(text)
                        || paths.guarded != guarded
                        || (guarded && paths.table.len() >= 24)
                })
            })
        {
            continue;
        }
        let lanes = caller
            .params
            .iter()
            .try_fold(3_u32, |n, &ty| n.checked_add(layout.lanes(ty).ok()?));
        if lanes.is_none_or(|n| n > super::MAX_FRAME_BYTES / super::LANE_BYTES) {
            continue;
        }
        for stmt in caller.body.iter().take(12) {
            let Stmt::While(_, body, _) = stmt else {
                continue;
            };
            let Some(call) = repeated(body) else { continue };
            let Some((site, input)) = site(plan, private, layout, call, *source) else {
                continue;
            };
            // Keep trying pairs even after one literal needed a byte.
            let max_log = indexes
                .get(&i)
                .and_then(|x| x.paths.as_ref())
                .map_or(2, |m| m.log_width.max(1));
            let Some((outcome, masks)) = evaluate::classify(
                plan,
                site.target,
                input,
                site.literal,
                text.as_bytes(),
                max_log,
                &mut fuel,
            ) else {
                break;
            };
            let paths = indexes
                .entry(i)
                .or_default()
                .paths
                .get_or_insert_with(|| Masks {
                    site,
                    outcome,
                    guarded,
                    has_pair: false,
                    packed: false,
                    log_width: 2,
                    table: BTreeMap::new(),
                });
            if paths.site == site && paths.outcome == outcome {
                // Share one guard across all literal inputs at this site.
                while !guarded && paths.log_width > 0 && masks[paths.log_width].buckets == 0 {
                    paths.log_width -= 1;
                }
                paths.table.insert(text.clone(), masks);
                paths.has_pair |= masks[1].buckets != 0;
            }
            break;
        }
    }
    for index in indexes.values_mut() {
        let Some(paths) = &mut index.paths else {
            continue;
        };
        if paths.guarded {
            // Prefer wide discriminating prefixes when they cover enough
            // alternatives. Every excluded literal falls back on a zero mask.
            let width = (0..3)
                .max_by_key(|&log| {
                    paths
                        .table
                        .values()
                        .map(|m| m[log].buckets.count_ones() << log)
                        .sum::<u32>()
                })
                .unwrap();
            paths.log_width = width;
            paths.table.retain(|_, masks| masks[width].buckets != 0);
        }
        paths.packed = prefix_keys
            && (paths.mixed() || paths.log_width > 0)
            && paths.table.values().all(|m| paths.selected(m).keys != 0);
    }
}

impl Index {
    pub(in crate::compiler::native) fn takes_path_mask(&self) -> bool {
        self.paths.as_ref().is_some_and(|p| !p.guarded)
    }

    pub(in crate::compiler::native::body) fn path_argument(
        &self,
        call: &InstanceCall,
    ) -> Option<u64> {
        let paths = self.paths.as_ref()?;
        if paths.guarded {
            return None;
        }
        Some(match &call.args[paths.site.source].kind {
            Logical::StaticStr(text) if text.len() <= 64 => {
                paths.table.get(text).map_or(0, |masks| paths.encode(masks))
            }
            _ => 0,
        })
    }
}

impl Body<'_, '_> {
    // The producer and every argument have already run. Compare both
    // address and length. A subslice can start at the literal's address
    // without exposing all the bytes used in partial evaluation.
    pub(in crate::compiler::native::body) fn returned_mask(
        &mut self,
        index: &Index,
    ) -> crate::compiler::native::Result<Option<Value>> {
        let Some(paths) = &index.paths else {
            return Ok(None);
        };
        let super::Local::Words(first, end) = self.locals[paths.site.source] else {
            return Ok(None);
        };
        let n = paths.table.len();
        let growth = 1 + n * 7;
        if !paths.guarded
            || end - first != 2
            || n == 0
            || self.loops.growth + growth + 40 > self.loops.available
            || self.loops.visits + n + 1 > self.loops.visit_limit
        {
            return Ok(None);
        }
        let timer = self.loops.measure.then(std::time::Instant::now);
        let data = self.fb.use_var(self.words[first]);
        let len = self.fb.use_var(self.words[first + 1]);
        let mut mask = self.constant(0);
        for (text, choices) in &paths.table {
            let address = self.literal_address(text)?;
            let same = self.fb.ins().icmp(IntCC::Equal, data, address);
            let full = self
                .fb
                .ins()
                .icmp_imm_s(IntCC::Equal, len, text.len() as i64);
            let matches = self.fb.ins().band(same, full);
            let bits = self.constant(paths.encode(choices));
            mask = self.fb.ins().select(matches, bits, mask);
        }
        self.loops.visits += n;
        self.loops.scan_visits += n;
        self.loops.growth += growth;
        self.loops.path_growth += growth;
        self.loops.descriptor_guards += n;
        if let Some(t) = timer {
            self.loops.scan_ns += t.elapsed().as_nanos();
        }
        Ok(Some(mask))
    }

    pub(in crate::compiler::native::body) fn guarded_path(
        &mut self,
        call: &InstanceCall,
        reference: FuncRef,
        args: &[Value],
    ) -> Option<Vec<Value>> {
        let mask = self.path_mask?;
        let paths = self.abi.index.as_ref()?.paths.as_ref()?;
        let (site, outcome, mixed) = (paths.site, paths.outcome, paths.mixed());
        let packed = paths.packed;
        // Read a whole pair on the mixed path. Always leave a possible
        // one-byte tail to the callee, including for a single-byte mask.
        let width = if mixed { 2 } else { 1 << paths.log_width };
        if call.instance? as usize != site.target
            || argument(call, site.literal)? as usize != site.source
            || !self.charge_index(
                &call.args[site.literal],
                match width {
                    2 if mixed => "byte-path-mixed",
                    4 => "byte-path4",
                    2 => "byte-path2",
                    _ => "byte-path",
                },
            )
        {
            return None;
        }
        let (base, len, cursor) = (
            args[site.base_lane],
            args[site.base_lane + 1],
            args[site.cursor_lane],
        );
        let read = self.fb.create_block();
        let fallback = self.fb.create_block();
        let done = self.fb.create_block();
        let known = match outcome {
            Outcome::Scalar(n) => vec![self.constant(n).into()],
            Outcome::Tagged(tag, n) => vec![
                self.constant(u64::from(tag)).into(),
                self.constant(n).into(),
            ],
        };
        for _ in &known {
            self.fb.append_block_param(done, I64);
        }
        let enabled = self.fb.ins().icmp_imm_s(IntCC::NotEqual, mask, 0);
        let in_range = self.fb.ins().icmp(IntCC::UnsignedLessThan, cursor, len);
        let mut eligible = self.fb.ins().band(enabled, in_range);
        if width > 1 {
            let remaining = self.fb.ins().isub(len, cursor);
            let room = self
                .fb
                .ins()
                .icmp_imm_s(IntCC::UnsignedGreaterThan, remaining, width - 1);
            eligible = self.fb.ins().band(eligible, room);
        }
        let guard = self.fb.ins().brif(eligible, read, &[], fallback, &[]);
        self.switch_to(read);
        let address = self.fb.ins().iadd(base, cursor);
        use cranelift_codegen::ir::{
            Endianness,
            types::{I16, I32},
        };
        let ty = match width {
            4 => I32,
            2 => I16,
            _ => I8,
        };
        let flags = MemFlagsData::new().with_endianness(Endianness::Little);
        let bytes = self.fb.ins().load(ty, flags, address, 0);
        let mut n = self.fb.ins().uextend(I64, bytes);
        let skip = if packed {
            use cranelift_codegen::ir::types::{I16X8, I64X2};
            if mixed {
                // A high byte in any lane selects pairs. If every
                // exception ends in zero, testing only the first byte
                // admits a superset of calls to the original helper.
                let high = self
                    .fb
                    .ins()
                    .band_imm_s(mask, 0xff00_ff00_ff00_ff00_u64 as i64);
                let short = self.constant(255);
                let full = self.constant(65535);
                let limit = self.fb.ins().select(high, full, short);
                n = self.fb.ins().band(n, limit);
            } else if width == 4 {
                let product = self.fb.ins().imul_imm_s(n, i64::from(evaluate::MULTIPLIER));
                n = self.fb.ins().ushr_imm_s(product, 16);
            }
            let doubled = self.fb.ins().splat(I64X2, mask);
            let keys = self.fb.ins().bitcast(I16X8, flags, doubled);
            let query = self.fb.ins().ireduce(I16, n);
            let target = self.fb.ins().splat(I16X8, query);
            let hits = self.fb.ins().icmp(IntCC::Equal, keys, target);
            let any = self.fb.ins().vany_true(hits);
            self.fb.ins().icmp_imm_s(IntCC::Equal, any, 0)
        } else {
            if width == 2 {
                let mut high = self.fb.ins().ushr_imm_s(n, 6);
                if mixed {
                    // A zero selector leaves the low six bits of the first
                    // byte intact. A one selector uses the regular pair hash.
                    let use_pair = self.fb.ins().sshr_imm_s(mask, 63);
                    high = self.fb.ins().band(high, use_pair);
                }
                n = self.fb.ins().bxor(n, high);
            } else if width == 4 {
                let product = self.fb.ins().imul_imm_s(n, i64::from(evaluate::MULTIPLIER));
                n = self.fb.ins().ushr_imm_s(product, 26);
            }
            // CLIF masks an i64 shift to the low six bits. For four bytes
            // these are bits 26 through 31 of the product, as in mask().
            let bits = if mixed {
                self.fb.ins().band_imm_s(mask, i64::MAX)
            } else {
                mask
            };
            let bit = self.fb.ins().ushr(bits, n);
            self.fb.ins().band_imm_s(bit, 1)
        };
        let branch = self.fb.ins().brif(skip, done, &known, fallback, &[]);
        if packed && width == 2 && self.filtered.is_none() {
            self.filtered = Some(crate::compiler::native::input::filtered::Site {
                base, len, cursor, mask, mixed, guard, eligible, bytes, branch, skip,
            });
        }
        self.switch_to(fallback);
        // All arguments have already run in their original order.
        let inst = self.fb.ins().call(reference, args);
        let result = self
            .fb
            .inst_results(inst)
            .iter()
            .map(|&a| a.into())
            .collect::<Vec<_>>();
        self.fb.ins().jump(done, &result);
        self.switch_to(done);
        Some(self.fb.block_params(done).to_vec())
    }
}
