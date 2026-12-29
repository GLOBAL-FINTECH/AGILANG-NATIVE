//! Per-thread CPU autograd. Handles are unique across resets and threads.
use agilang_runtime_compute::{AdamState, AutogradTape, Pointwise, Tensor};
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};

#[derive(Default)]
struct Session {
    tape: AutogradTape,
    nodes: HashMap<i64, usize>,
    optimizers: HashMap<i64, AdamState>,
}

thread_local! {
    static SESSION: RefCell<Session> = RefCell::new(Session::default());
}

fn handle() -> Option<i64> {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    let order = Ordering::Relaxed;
    let mut n = NEXT.load(order);
    loop {
        match NEXT.compare_exchange_weak(n, n.checked_add(1)?, order, order) {
            Ok(id) => return Some(id),
            Err(actual) => n = actual,
        }
    }
}

fn call(f: impl FnOnce(&mut Session) -> Option<i64>) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        SESSION.with(|s| f(&mut s.borrow_mut()))
    }))
    .ok()
    .flatten()
    .unwrap_or(-1)
}

impl Session {
    fn save(&mut self, id: usize) -> Option<i64> {
        let key = handle()?;
        self.nodes.insert(key, id);
        Some(key)
    }
}

unsafe fn copy_input(p: *const f64, n: usize) -> Option<Vec<f64>> {
    if p.is_null() || n == 0 || n > isize::MAX as usize / 8 {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(p, n) }.to_vec())
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_variable(
    data: *const f64,
    len: usize,
    dims: *const f64,
    rank: usize,
    trainable: i64,
) -> i64 {
    call(|s| {
        let mut shape = Vec::new();
        for d in unsafe { copy_input(dims, rank)? } {
            if d < 1.0 || d > len as f64 || d.fract() != 0.0 {
                return None;
            }
            shape.push(d as usize);
        }
        let value = Tensor::new(shape, unsafe { copy_input(data, len)? }).ok()?;
        let id = s.tape.variable(value, trainable != 0);
        s.save(id)
    })
}

#[no_mangle]
pub extern "C" fn agi_ad_op(op: i64, x: i64, y: i64, z: i64) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&x)?;
        let t = &mut s.tape;
        let id = match op {
            1 => t.add(a, *s.nodes.get(&y)?),
            2 => t.sub(a, *s.nodes.get(&y)?),
            3 => t.mul(a, *s.nodes.get(&y)?),
            4 => t.matmul(a, *s.nodes.get(&y)?),
            5 => t.relu(a),
            6 => t.mean(a),
            7 => t.transpose_last(a),
            8 => t.softmax_dim(a, y.try_into().ok()?),
            9 => t.log_softmax_dim(a, y.try_into().ok()?),
            10 => t.pointwise(a, Pointwise::Sigmoid),
            11 => t.pointwise(a, Pointwise::Tanh),
            12 => t.pointwise(a, Pointwise::Silu),
            13 => t.pointwise(a, Pointwise::GeluTanh),
            14 => t.pointwise(a, Pointwise::Exp),
            15 => t.pointwise(a, Pointwise::Log),
            16 => t.pointwise(a, Pointwise::Reciprocal),
            17 => t.pointwise(a, Pointwise::Rsqrt),
            18 => t.linear(a, *s.nodes.get(&y)?, *s.nodes.get(&z)?),
            19 => t.mean_last(a),
            20 => t.normalize_last(a, true, 1e-5),
            21 => t.normalize_last(a, false, 1e-5),
            22 => t.causal_attention(a, *s.nodes.get(&y)?, *s.nodes.get(&z)?),
            23 => t.embedding(a, *s.nodes.get(&y)?),
            _ => return None,
        }
        .ok()?;
        s.save(id)
    })
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_loss(x: i64, p: *const f64, n: usize) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&x)?;
        let mut targets = Vec::new();
        for v in unsafe { copy_input(p, n)? } {
            if v.fract() != 0.0 || v.abs() > 9_007_199_254_740_991.0 {
                return None;
            }
            targets.push(v as i64);
        }
        let id = s.tape.cross_entropy(a, &targets, -100).ok()?;
        s.save(id)
    })
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_read(x: i64, p: *mut f64, n: usize, grad: i64) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&x)?;
        let value = if grad == 0 {
            s.tape.value(a).ok()?
        } else {
            s.tape.gradient(a).ok()??
        };
        if p.is_null() || n != value.len() {
            return None;
        }
        unsafe { p.copy_from_nonoverlapping(value.data().as_ptr(), n) };
        Some(0)
    })
}

#[no_mangle]
pub extern "C" fn agi_ad_control(op: i64, key: i64) -> i64 {
    call(|s| {
        match op {
            1 => s.tape.backward(*s.nodes.get(&key)?).ok()?,
            2 => s.tape.zero_grad(),
            3 => {
                s.nodes.clear();
                s.tape = AutogradTape::default();
            }
            4 => {
                let id = handle()?;
                let len = s.tape.value(*s.nodes.get(&key)?).ok()?.len();
                s.optimizers.insert(id, AdamState::new(len));
                return Some(id);
            }
            5 => {
                s.optimizers.remove(&key)?;
            }
            _ => return None,
        }
        Some(0)
    })
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_update(
    key: i64,
    x: i64,
    p: *mut f64,
    n: usize,
    lr: f64,
    decay: f64,
) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&x)?;
        let g = s.tape.gradient(a).ok()??;
        if p.is_null() || n != g.len() {
            return None;
        }
        let params = unsafe { std::slice::from_raw_parts_mut(p, n) };
        if params != s.tape.value(a).ok()?.data() {
            return None;
        }
        let state = s.optimizers.get_mut(&key)?;
        state.update_adamw(params, g.data(), lr, decay).ok()?;
        Some(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_lifetime_and_training() {
        let mut w = [0.0; 4];
        let x = [1., 0., 0., 1.];
        let shape = [2., 2.];
        let labels = [1., 0.];
        let mut loss = [0.0];
        let mut optimizer = 0;
        let var = |data: &[f64]| unsafe {
            agi_ad_variable(data.as_ptr(), data.len(), shape.as_ptr(), 2, 1)
        };
        for _ in 0..40 {
            let a = var(&x);
            let b = var(&w);
            if optimizer == 0 {
                optimizer = agi_ad_control(4, b);
            }
            let c = agi_ad_op(4, a, b, 0);
            let y = unsafe { agi_ad_loss(c, labels.as_ptr(), 2) };
            assert_eq!(unsafe { agi_ad_read(y, loss.as_mut_ptr(), 1, 0) }, 0);
            assert_eq!(agi_ad_control(1, y), 0);
            let rc = unsafe { agi_ad_update(optimizer, b, w.as_mut_ptr(), 4, 0.1, 0.01) };
            assert_eq!(rc, 0);
            assert_eq!(agi_ad_control(2, 0), 0);
            assert_eq!(unsafe { agi_ad_read(b, w.as_mut_ptr(), 4, 1) }, -1);
            assert_eq!(agi_ad_control(3, 0), 0);
            assert_eq!(agi_ad_op(4, a, b, 0), -1);
        }
        assert!(loss[0] < 0.05);
        assert_eq!(agi_ad_control(5, optimizer), 0);
        assert_eq!(agi_ad_control(5, optimizer), -1);
    }
}
