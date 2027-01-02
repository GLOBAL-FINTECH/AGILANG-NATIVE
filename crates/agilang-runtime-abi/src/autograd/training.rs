//! Inverted dropout and versioned native AdamW state exchange.
use super::call;
use agilang_runtime_compute::{AdamState, AutogradTape, Pointwise, Tensor};

fn mask(len: usize, p: f64, seed: i64) -> Option<Vec<f64>> {
    if !(0.0..=1.0).contains(&p) {
        return None;
    }
    if p == 1.0 {
        return Some(vec![0.0; len]);
    }
    let mut state = seed as u64;
    let scale = (1.0 - p).recip();
    let mut data = Vec::with_capacity(len);
    for _ in 0..len {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = state;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        let u = ((x ^ (x >> 31)) >> 11) as f64 / 9007199254740992.0;
        data.push(if u < p { 0.0 } else { scale });
    }
    Some(data)
}

fn dropout(t: &mut AutogradTape, a: usize, p: f64, seed: i64) -> Option<usize> {
    let x = t.value(a).ok()?;
    let values = mask(x.len(), p, seed)?;
    let weights = Tensor::new(x.shape().to_vec(), values).ok()?;
    let m = t.variable(weights, false);
    t.mul(a, m).ok()
}

#[no_mangle]
pub extern "C" fn agi_ad_dropout(id: i64, p: f64, seed: i64, train: i64) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&id)?;
        if !(0.0..=1.0).contains(&p) || !(0..=1).contains(&train) {
            return None;
        }
        if train == 0 || p == 0.0 {
            return Some(id);
        }
        let y = dropout(&mut s.tape, a, p, seed)?;
        s.save(y)
    })
}

pub(super) fn loss_or_div(t: &mut AutogradTape, a: usize, b: usize, op: i64) -> Option<usize> {
    if op == 24 {
        let diff = t.sub(a, b).ok()?;
        let square = t.mul(diff, diff).ok()?;
        t.mean(square).ok()
    } else {
        let inv = t.pointwise(b, Pointwise::Reciprocal).ok()?;
        t.mul(a, inv).ok()
    }
}

fn export(state: &AdamState, out: &mut [f64]) -> Option<i64> {
    let n = state.first.len();
    if out.len() != 5 + 2 * n || state.step > (1 << 53) {
        return None;
    }
    out[0] = 1.0;
    out[1] = state.step as f64;
    out[2] = state.beta1;
    out[3] = state.beta2;
    out[4] = state.epsilon;
    out[5..5 + n].copy_from_slice(&state.first);
    out[5 + n..].copy_from_slice(&state.second);
    Some(0)
}

fn restore(state: &mut AdamState, data: &[f64]) -> Option<i64> {
    let n = state.first.len();
    if data.len() != 5 + 2 * n
        || data[0] != 1.0
        || !data.iter().all(|v| v.is_finite())
        || !(0.0..=9007199254740992.0).contains(&data[1])
        || data[1].fract() != 0.0
        || !(0.0..1.0).contains(&data[2])
        || !(0.0..1.0).contains(&data[3])
        || data[4] <= 0.0
        || data[5 + n..].iter().any(|&v| v < 0.0)
    {
        return None;
    }
    state.step = data[1] as u64;
    state.beta1 = data[2];
    state.beta2 = data[3];
    state.epsilon = data[4];
    state.first.copy_from_slice(&data[5..5 + n]);
    state.second.copy_from_slice(&data[5 + n..]);
    Some(0)
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_state(id: i64, ptr: *mut f64, len: usize, write: i64) -> i64 {
    call(|s| {
        let state = s.optimizers.get_mut(&id)?;
        if ptr.is_null() || len > isize::MAX as usize / 8 {
            return None;
        }
        match write {
            0 => export(state, unsafe { std::slice::from_raw_parts_mut(ptr, len) }),
            1 => restore(state, unsafe { std::slice::from_raw_parts(ptr, len) }),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropout_backward_uses_the_forward_mask() {
        let mut tape = AutogradTape::default();
        let a = tape.variable(Tensor::ones(vec![64]).unwrap(), true);
        let b = dropout(&mut tape, a, 0.5, 1).unwrap();
        let loss = tape.mean(b).unwrap();
        tape.backward(loss).unwrap();
        let g = tape.gradient(a).unwrap().unwrap();
        let y = tape.value(b).unwrap();
        assert!(y.data().contains(&0.0) && y.data().contains(&2.0));
        assert_eq!(g.scale(64.0).unwrap(), *y);
        assert_eq!(y.data(), mask(64, 0.5, 1).unwrap());
        assert_ne!(y.data(), mask(64, 0.5, 2).unwrap());
    }

    #[test]
    fn adam_resume_matches_uninterrupted_update() {
        let mut adam = AdamState::new(2);
        let mut p = [0.5, -0.8];
        adam.update(&mut p, &[2., -1.], 0.01).unwrap();
        let mut snapshot = [0.; 9];
        export(&adam, &mut snapshot).unwrap();
        let mut other = AdamState::new(2);
        restore(&mut other, &snapshot).unwrap();
        snapshot[8] = -1.;
        assert!(restore(&mut other, &snapshot).is_none());
        let mut q = p;
        adam.update_adamw(&mut p, &[-3., 2.], 0.1, 0.01).unwrap();
        other.update_adamw(&mut q, &[-3., 2.], 0.1, 0.01).unwrap();
        assert_eq!(p, q);
    }
}
