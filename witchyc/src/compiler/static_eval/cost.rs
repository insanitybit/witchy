//! Costs are in target bytes, initialized slots and interpreter operations.
//! Allocation failure belongs to the program. Crossing a limit always ends
//! compilation, independently of its error handling.
use super::*;

const TEMPORARY: usize = 8 * 1024 * 1024;
const CUMULATIVE: usize = 16 * 1024 * 1024;
const CELLS: usize = 256 * 1024;
const ALLOCATIONS: usize = 65_536;
const OUTPUT: usize = 4 * 1024 * 1024;
const WORK: usize = 50_000_000;

#[derive(Clone, Copy, Default)]
pub(super) struct Cost {
    steps: usize,
    peak_bytes: usize,
    peak_cells: usize,
    allocations: usize,
    allocated: usize,
    deepest: usize,
    written: usize,
}

impl Cost {
    pub(super) fn check(&self) -> Result<()> {
        let limits = [
            (self.steps, WORK, "work limit (steps)"),
            (self.deepest, DEPTH, "call depth limit"),
            (self.peak_bytes, TEMPORARY, "temporary memory limit (bytes)"),
            (self.peak_cells, CELLS, "temporary memory limit (cells)"),
            (self.allocations, ALLOCATIONS, "allocation count limit"),
            (
                self.allocated,
                CUMULATIVE,
                "cumulative allocation limit (bytes)",
            ),
            (self.written, OUTPUT, "frozen byte limit"),
        ];
        for (used, limit, label) in limits {
            if used > limit {
                return Err(error(format!(
                    "constant evaluation exceeds its {label}, {used} requested, {limit} allowed"
                )));
            }
        }
        Ok(())
    }

    #[inline]
    pub(super) fn charge(&mut self, n: usize) -> Result<()> {
        self.steps = self.steps.saturating_add(n);
        if self.steps > WORK {
            self.check()?;
        }
        Ok(())
    }

    pub(super) fn push(&mut self, depth: usize) -> Result<()> {
        self.deepest = self.deepest.max(depth);
        if depth > DEPTH {
            self.check()?;
        }
        Ok(())
    }

    pub(super) fn allocate(&mut self, bytes: usize, peak: usize, cells: usize) -> Result<()> {
        self.peak_bytes = self.peak_bytes.max(peak);
        self.peak_cells = self.peak_cells.max(cells);
        self.allocations += 1;
        self.allocated = self.allocated.saturating_add(bytes);
        self.check()
    }

    pub(super) fn output(&mut self, n: usize) -> Result<()> {
        self.written = self.written.saturating_add(n);
        self.check()?;
        self.charge(n.div_ceil(8))
    }
}

fn object(data: &Frozen) -> usize {
    data.reach as usize + data.name.len() + std::mem::size_of::<Frozen>()
}

pub(super) fn size(e: &Expr) -> usize {
    std::mem::size_of::<Expr>()
        + match &e.kind {
            Value::StaticStr(text) => text.len(),
            Value::Frozen(data) => object(data),
            Value::Aggregate(fields) | Value::Signed(_, fields) => fields.iter().map(size).sum(),
            Value::Sum { payload, .. } => size(payload),
            _ => 0,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use counters, avoiding the actual allocation and loop work on every test run.
    #[test]
    fn costs_are_inclusive_and_rechecked_on_hits() {
        let at_limit = Cost {
            steps: WORK,
            deepest: DEPTH,
            peak_bytes: TEMPORARY,
            peak_cells: CELLS,
            allocations: ALLOCATIONS,
            allocated: CUMULATIVE,
            written: OUTPUT,
        };
        at_limit.check().unwrap();
        for (invalid, counter) in [
            (
                Cost {
                    steps: WORK + 1,
                    ..at_limit
                },
                "steps",
            ),
            (
                Cost {
                    deepest: DEPTH + 1,
                    ..at_limit
                },
                "call depth",
            ),
            (
                Cost {
                    peak_bytes: TEMPORARY + 1,
                    ..at_limit
                },
                "memory limit (bytes)",
            ),
            (
                Cost {
                    peak_cells: CELLS + 1,
                    ..at_limit
                },
                "cells",
            ),
            (
                Cost {
                    allocations: ALLOCATIONS + 1,
                    ..at_limit
                },
                "count limit",
            ),
            (
                Cost {
                    allocated: CUMULATIVE + 1,
                    ..at_limit
                },
                "cumulative",
            ),
            (
                Cost {
                    written: OUTPUT + 1,
                    ..at_limit
                },
                "frozen",
            ),
        ] {
            let message = invalid.check().unwrap_err().message;
            assert!(
                message.contains(counter) && message.contains("allowed"),
                "{message}"
            );
        }
        let mut cost = Cost::default();
        cost.allocate(TEMPORARY, TEMPORARY, 1).unwrap();
        cost.allocate(TEMPORARY, TEMPORARY, 1).unwrap();
        assert!(
            cost.allocate(1, 1, 1)
                .unwrap_err()
                .message
                .contains("cumulative")
        );
        assert!(Cost::default().output(usize::MAX).is_err());
        assert!(Cost::default().charge(usize::MAX).is_err());
    }
}
