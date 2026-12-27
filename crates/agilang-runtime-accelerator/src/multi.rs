//! Contiguous, nonempty row shards bounded by each device's capacity.
use agilang_runtime_core::{AgilangError, RuntimeResult};
use std::ops::Range;

pub(super) fn plan_rows(rows: usize, capacities: &[usize]) -> RuntimeResult<Vec<Range<usize>>> {
    if capacities.len() < 2 || rows < capacities.len() || capacities.contains(&0) {
        return Err(AgilangError::invalid_argument(
            "multi-GPU matmul requires at least two devices and one row per device",
        ));
    }
    let total = capacities
        .iter()
        .fold(0usize, |sum, &cap| sum.saturating_add(cap));
    if total < rows {
        return Err(AgilangError::invalid_argument(
            "matrix rows exceed combined GPU shard limits",
        ));
    }
    let mut start = 0;
    let mut shards = Vec::with_capacity(capacities.len());
    for (i, &cap) in capacities.iter().enumerate() {
        let left = capacities.len() - i;
        let remaining = rows - start;
        let later = capacities[i + 1..]
            .iter()
            .fold(0usize, |sum, &c| sum.saturating_add(c));
        let min = remaining.saturating_sub(later).max(1);
        let max = cap.min(remaining - (left - 1));
        let balanced = remaining.div_ceil(left);
        let count = balanced.clamp(min, max);
        shards.push(start..start + count);
        start += count;
    }
    Ok(shards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_uneven_and_heterogeneous_rows() {
        assert_eq!(plan_rows(9, &[9, 9]).unwrap(), vec![0..5, 5..9]);
        assert_eq!(plan_rows(10, &[2, 10, 3]).unwrap(), vec![0..2, 2..7, 7..10]);
    }

    #[test]
    fn rejects_impossible_shards() {
        assert!(plan_rows(2, &[10]).is_err());
        assert!(plan_rows(1, &[10, 10]).is_err());
        assert!(plan_rows(5, &[2, 2]).is_err());
        assert!(plan_rows(2, &[0, 2]).is_err());
    }

    #[test]
    fn exhaustive_small_plans_cover_every_row_once() {
        for a in 1..=6 {
            for b in 1..=6 {
                for c in 1..=6 {
                    for rows in 3..=a + b + c {
                        let caps = [a, b, c];
                        let shards = plan_rows(rows, &caps).unwrap();
                        let mut end = 0;
                        for (range, cap) in shards.iter().zip(caps) {
                            assert_eq!(range.start, end);
                            assert!(!range.is_empty() && range.len() <= cap);
                            end = range.end;
                        }
                        assert_eq!(end, rows);
                    }
                }
            }
        }
    }
}
