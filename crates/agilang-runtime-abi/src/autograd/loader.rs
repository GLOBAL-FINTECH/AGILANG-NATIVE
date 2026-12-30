//! Deterministic row batches shared by inputs and labels.
use super::{call, copy_input, handle};

pub(super) struct Loader {
    order: Vec<usize>,
    width: usize,
    cursor: usize,
    drop_last: bool,
}

impl Loader {
    fn new(rows: i64, batch: i64, seed: i64, drop_last: i64) -> Option<Self> {
        if rows <= 0 || batch <= 0 || seed < 0 || !(0..=1).contains(&drop_last) {
            return None;
        }
        let len = usize::try_from(rows).ok()?;
        let mut order = Vec::new();
        order.try_reserve_exact(len).ok()?;
        order.extend(0..len);
        let mut result = Self {
            order,
            width: batch.try_into().ok()?,
            cursor: 0,
            drop_last: drop_last == 1,
        };
        result.rewind(seed)?;
        Some(result)
    }

    fn rewind(&mut self, seed: i64) -> Option<i64> {
        let mut state = u64::try_from(seed).ok()?;
        self.cursor = 0;
        for (i, v) in self.order.iter_mut().enumerate() {
            *v = i;
        }
        if seed != 0 {
            for i in (1..self.order.len()).rev() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let j = (state % (i as u64 + 1)) as usize;
                self.order.swap(i, j);
            }
        }
        Some(0)
    }

    fn next(&mut self, out: &mut [f64]) -> Option<i64> {
        if out.len() != self.width {
            return None;
        }
        let count = self.width.min(self.order.len() - self.cursor);
        out.fill(-1.0);
        if self.drop_last && count < self.width {
            self.cursor = self.order.len();
            return Some(0);
        }
        for (slot, &row) in out.iter_mut().zip(&self.order[self.cursor..]) {
            *slot = row as f64;
        }
        self.cursor += count;
        Some(count as i64)
    }
}

#[no_mangle]
pub extern "C" fn agi_ad_loader(rows: i64, batch: i64, seed: i64, drop_last: i64) -> i64 {
    call(|s| {
        let id = handle()?;
        s.loaders
            .insert(id, Loader::new(rows, batch, seed, drop_last)?);
        Some(id)
    })
}

#[no_mangle]
pub extern "C" fn agi_ad_rewind(id: i64, seed: i64) -> i64 {
    call(|s| s.loaders.get_mut(&id)?.rewind(seed))
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_next(id: i64, p: *mut f64, n: usize) -> i64 {
    call(|s| {
        if p.is_null() || n == 0 || n > isize::MAX as usize / 8 {
            return None;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(p, n) };
        s.loaders.get_mut(&id)?.next(out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_gather(
    src: *const f64,
    len: usize,
    ids: *const f64,
    count: usize,
    width: i64,
    dst: *mut f64,
    size: usize,
) -> i64 {
    call(|_| {
        let stride = usize::try_from(width).ok()?;
        if len.checked_rem(stride)? != 0 || count.checked_mul(stride)? != size {
            return None;
        }
        if src.is_null() || dst.is_null() || len.max(size) > isize::MAX as usize / 8 {
            return None;
        }
        let rows = unsafe { copy_input(ids, count)? };
        let data = unsafe { std::slice::from_raw_parts(src, len) };
        let mut batch = Vec::new();
        batch.try_reserve_exact(size).ok()?;
        let mut valid = 0;
        for row in rows {
            if row == -1.0 {
                batch.resize(batch.len() + stride, 0.0);
                continue;
            }
            if row.fract() != 0.0 || row < 0.0 || row >= (len / stride) as f64 {
                return None;
            }
            let start = row as usize * stride;
            batch.extend_from_slice(&data[start..start + stride]);
            valid += 1;
        }
        unsafe { dst.copy_from_nonoverlapping(batch.as_ptr(), size) };
        Some(valid)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_complete_epochs() {
        let mut loader = Loader::new(103, 16, 42, 0).unwrap();
        let first = loader.order.clone();
        assert_ne!(first, (0..103).collect::<Vec<_>>());
        let mut seen = Vec::new();
        let mut batch = [0.; 16];
        assert!(loader.next(&mut batch[..8]).is_none());
        loop {
            let count = loader.next(&mut batch).unwrap() as usize;
            if count == 0 {
                break;
            }
            seen.extend(batch[..count].iter().map(|x| *x as usize));
        }
        assert_eq!(seen, first);
        seen.sort_unstable();
        assert_eq!(seen, (0..103).collect::<Vec<_>>());
        loader.rewind(41).unwrap();
        assert_ne!(first, loader.order);
        loader.rewind(42).unwrap();
        assert_eq!(first, loader.order);
        let mut short = Loader::new(3, 16, 0, 1).unwrap();
        assert_eq!(short.next(&mut batch), Some(0));
    }
}
