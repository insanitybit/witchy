//! Specialize a repeated helper on a small literal passed to its caller.
//! Direct callers can supply a word. Returned literals use a descriptor
//! guard at entry. Unknown values keep the original call.
use super::{
    BTreeMap, Body, I8, I64, Index, Input, InstBuilder, InstanceCall, IntCC, Layout, Logical,
    MemFlagsData, Plan, Private, Scalar, Stmt, Ty, Value, argument,
    evaluate::{self, Outcome},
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

pub(super) struct Masks {
    site: Site,
    outcome: Outcome,
    guarded: bool,
    log_width: usize,
    table: BTreeMap<Arc<str>, [u64; 3]>,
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
            // All incoming masks use the same width. Once it narrows
            // there is no reason to evaluate a wider window again.
            let max_log = indexes
                .get(&i)
                .and_then(|x| x.paths.as_ref())
                .map_or(2, |m| m.log_width);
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
                    log_width: 2,
                    table: BTreeMap::new(),
                });
            if paths.site == site && paths.outcome == outcome {
                // Share one guard across all literal inputs at this site.
                while !guarded && paths.log_width > 0 && masks[paths.log_width] == 0 {
                    paths.log_width -= 1;
                }
                paths.table.insert(text.clone(), masks);
            }
            break;
        }
    }
    if private.returned_literals.is_empty() {
        return;
    }
    for index in indexes.values_mut() {
        let Some(paths) = &mut index.paths else {
            continue;
        };
        if !paths.guarded {
            continue;
        }
        // Prefer wide discriminating prefixes when they cover enough
        // alternatives. Every excluded literal falls back on a zero mask.
        let width = (0..3)
            .max_by_key(|&log| {
                paths
                    .table
                    .values()
                    .map(|m| m[log].count_ones() << log)
                    .sum::<u32>()
            })
            .unwrap();
        paths.log_width = width;
        paths.table.retain(|_, masks| masks[width] != 0);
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
            Logical::StaticStr(text) if text.len() <= 64 => paths
                .table
                .get(text)
                .map_or(0, |masks| masks[paths.log_width]),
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
            let bits = self.constant(choices[paths.log_width]);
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
        let (site, outcome, width) = (paths.site, paths.outcome, 1 << paths.log_width);
        if call.instance? as usize != site.target
            || argument(call, site.literal)? as usize != site.source
            || !self.charge_index(
                &call.args[site.literal],
                match width {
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
        self.fb.ins().brif(eligible, read, &[], fallback, &[]);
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
        if width == 2 {
            let high = self.fb.ins().ushr_imm_s(n, 6);
            n = self.fb.ins().bxor(n, high);
        } else if width == 4 {
            let product = self.fb.ins().imul_imm_s(n, i64::from(evaluate::MULTIPLIER));
            n = self.fb.ins().ushr_imm_s(product, 26);
        }
        // CLIF masks an i64 shift to the low six bits. For four bytes
        // these are bits 26 through 31 of the product, as in mask().
        let bit = self.fb.ins().ushr(mask, n);
        let skip = self.fb.ins().band_imm_s(bit, 1);
        self.fb.ins().brif(skip, done, &known, fallback, &[]);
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
