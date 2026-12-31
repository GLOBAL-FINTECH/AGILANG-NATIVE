//! Per-thread autograd. Handles are unique across resets and threads.
pub(crate) mod loader;
pub(crate) mod resident;
pub(crate) mod training;

use agilang_runtime_accelerator::{cuda, matmul_f32, nvidia_count, select_device, DispatchPolicy};
use agilang_runtime_compute::{AdamState, AutogradTape, Pointwise, Tensor};
use agilang_runtime_core::RuntimeResult;
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};

fn product<const MODE: u8>(a: &[f64], b: &[f64], dims: [usize; 3]) -> RuntimeResult<Vec<f64>> {
    let [m, k, n] = dims;
    let lhs: Vec<f32> = a.iter().map(|&x| x as f32).collect();
    let rhs: Vec<f32> = b.iter().map(|&x| x as f32).collect();
    let values = if MODE == 12 {
        cuda::matmul(&lhs, &rhs, dims)?
    } else {
        let policy = match MODE {
            1 => DispatchPolicy::CpuOnly,
            2 => DispatchPolicy::RequireAccelerator,
            10 => DispatchPolicy::RequireNvidia,
            11 => DispatchPolicy::RequireNvidiaMultiGpu,
            _ => unreachable!(),
        };
        matmul_f32(&lhs, &rhs, m, k, n, policy)?
    };
    Ok(values.into_iter().map(f64::from).collect())
}

#[derive(Default)]
struct Session {
    tape: AutogradTape,
    mode: i64,
    nodes: HashMap<i64, usize>,
    models: HashMap<i64, resident::Linear>,
    loaders: HashMap<i64, loader::Loader>,
    optimizers: HashMap<i64, AdamState>,
}

thread_local! {
    static SESSIONS: RefCell<HashMap<i64, Session>> = RefCell::default();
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
        SESSIONS.with(|s| f(s.borrow_mut().entry(crate::native::task()).or_default()))
    }))
    .ok()
    .flatten()
    .unwrap_or(-1)
}

impl Session {
    fn reset(&mut self) {
        self.nodes.clear();
        self.tape = match self.mode {
            1 => AutogradTape::with_kernel(product::<1>),
            2 => AutogradTape::with_kernel(product::<2>),
            10 => AutogradTape::with_kernel(product::<10>),
            11 => AutogradTape::with_kernel(product::<11>),
            12 => AutogradTape::with_kernel(product::<12>),
            _ => AutogradTape::default(),
        };
    }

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
            26 => t.unsqueeze(a, y.try_into().ok()?),
            27 => t.squeeze(a, y.try_into().ok()?),
            28 => t.repeat_interleave(a, y.try_into().ok()?, z.try_into().ok()?),
            29 => t.cat(a, *s.nodes.get(&y)?, z.try_into().ok()?),
            30 => t.stack(a, *s.nodes.get(&y)?, z.try_into().ok()?),
            31 => t.grouped_attention(a, *s.nodes.get(&y)?, *s.nodes.get(&z)?),
            23 => t.embedding(a, *s.nodes.get(&y)?),
            24 | 25 => {
                let b = *s.nodes.get(&y)?;
                let result = training::loss_or_div(t, a, b, op)?;
                return s.save(result);
            }
            _ => return None,
        }
        .ok()?;
        s.save(id)
    })
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_layout(op: i64, x: i64, p: *const f64, n: usize) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&x)?;
        let mut dims = Vec::new();
        for d in unsafe { copy_input(p, n)? } {
            if d.fract() != 0.0 || d.abs() > i32::MAX as f64 {
                return None;
            }
            dims.push(d as isize);
        }
        if op == 1 {
            let result = s.tape.permute(a, &dims).ok()?;
            return s.save(result);
        }
        let sizes = dims.iter().map(|&d| usize::try_from(d).ok());
        let shape = sizes.collect::<Option<Vec<_>>>()?;
        let id = match op {
            2 => s.tape.reshape(a, shape),
            3 => s.tape.expand(a, shape),
            _ => return None,
        }
        .ok()?;
        s.save(id)
    })
}

#[no_mangle]
pub extern "C" fn agi_ad_narrow(x: i64, dim: i64, start: i64, len: i64) -> i64 {
    call(|s| {
        let a = *s.nodes.get(&x)?;
        let axis = isize::try_from(dim).ok()?;
        let first = usize::try_from(start).ok()?;
        let count = usize::try_from(len).ok()?;
        let id = s.tape.narrow(a, axis, first, count).ok()?;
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
            1 => {
                let loss = *s.nodes.get(&key)?;
                if s.tape.backward(loss).is_err() {
                    // A later dispatch may fail after a branch has accumulated
                    // leaf gradients. Never let an optimizer use a partial pass.
                    s.tape.zero_grad();
                    return None;
                }
            }
            2 => s.tape.zero_grad(),
            3 => s.reset(),
            6 => {
                if !s.nodes.is_empty() || !matches!(key, 0..=2 | 10..=12) {
                    return None;
                }
                if key == 2 {
                    select_device(DispatchPolicy::RequireAccelerator).ok()?;
                }
                if key == 10 {
                    select_device(DispatchPolicy::RequireNvidia).ok()?;
                }
                if key == 11 && nvidia_count() < 2 {
                    return None;
                }
                if key == 12 && !cuda::ready() {
                    return None;
                }
                s.mode = key;
                s.reset();
            }
            7 => return Some(s.mode),
            9 => return Some(cuda::device_count()),
            8 => return i64::try_from(nvidia_count()).ok(),
            4 => {
                let id = handle()?;
                let len = s.tape.value(*s.nodes.get(&key)?).ok()?.len();
                s.optimizers.insert(id, AdamState::new(len));
                return Some(id);
            }
            5 => {
                if s.models.remove(&key).is_none() && s.loaders.remove(&key).is_none() {
                    s.optimizers.remove(&key)?;
                }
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

    fn attention_pass(mut t: AutogradTape, seq: usize, width: usize) -> RuntimeResult<Vec<f64>> {
        let data = (0..seq * width)
            .map(|i| (i as f64 * 0.37).sin() * 0.3)
            .collect();
        let x = t.variable(Tensor::new(vec![1, seq, width], data)?, true);
        let y = t.causal_attention(x, x, x)?;
        let labels: Vec<i64> = (0..seq).map(|i| (i % width) as i64).collect();
        let loss = t.cross_entropy(y, &labels, -100)?;
        t.backward(loss)?;
        let mut values = t.value(loss)?.data().to_vec();
        values.extend_from_slice(t.value(y)?.data());
        values.extend_from_slice(t.gradient(x)?.unwrap().data());
        Ok(values)
    }

    fn compare_attention(t: AutogradTape, seq: usize, width: usize) -> RuntimeResult<()> {
        let reference = attention_pass(AutogradTape::default(), seq, width)?;
        let actual = attention_pass(t, seq, width)?;
        assert_eq!(reference.len(), actual.len());
        for (i, (a, b)) in actual.iter().zip(&reference).enumerate() {
            let tolerance = 1e-6 + 1e-4 * b.abs();
            assert!((a - b).abs() <= tolerance, "index {i}: {a} versus {b}");
        }
        Ok(())
    }

    #[test]
    fn attention_fp32_matches_reference() -> RuntimeResult<()> {
        compare_attention(AutogradTape::with_kernel(product::<1>), 17, 11)
    }

    #[test]
    #[ignore = "requires Vulkan hardware and the vulkan feature"]
    fn attention_vulkan_512x64() -> RuntimeResult<()> {
        select_device(DispatchPolicy::RequireAccelerator)?;
        compare_attention(AutogradTape::with_kernel(product::<2>), 512, 64)
    }

    #[test]
    #[ignore = "requires an NVIDIA Vulkan device"]
    fn attention_nvidia_512x64() -> RuntimeResult<()> {
        let device = select_device(DispatchPolicy::RequireNvidia)?;
        assert!(device.id.starts_with("vulkan:10de:"));
        eprintln!("NVIDIA {} {}", device.id, device.name);
        compare_attention(AutogradTape::with_kernel(product::<10>), 512, 64)
    }

    #[test]
    #[ignore = "requires two or more NVIDIA Vulkan devices"]
    fn attention_multi_nvidia_512x64() -> RuntimeResult<()> {
        assert!(nvidia_count() >= 2);
        compare_attention(AutogradTape::with_kernel(product::<11>), 512, 64)
    }

    #[test]
    #[ignore = "requires NVIDIA CUDA and cuBLAS"]
    fn attention_cuda_512x64() -> RuntimeResult<()> {
        assert_eq!(agi_ad_control(6, 12), 0);
        assert_eq!(agi_ad_control(7, 0), 12);
        compare_attention(AutogradTape::with_kernel(product::<12>), 512, 64)
    }

    #[test]
    fn cuda_selection_is_strict() {
        assert_eq!(agi_ad_control(6, 1), 0);
        if agi_ad_control(9, 0) == 0 {
            assert_eq!(agi_ad_control(6, 12), -1);
            assert_eq!(agi_ad_control(7, 0), 1);
            assert!(product::<12>(&[2.0], &[3.0], [1, 1, 1]).is_err());
        }
        assert_eq!(agi_ad_control(6, 0), 0);
    }

    #[test]
    fn backend_rejection_preserves_mode() {
        assert_eq!(agi_ad_control(6, 1), 0);
        assert_eq!(agi_ad_control(6, 99), -1);
        let count = agi_ad_control(8, 0);
        if count < 1 {
            assert_eq!(agi_ad_control(6, 10), -1);
        }
        if count < 2 {
            assert_eq!(agi_ad_control(6, 11), -1);
        }
        assert_eq!(agi_ad_control(7, 0), 1);
        if select_device(DispatchPolicy::RequireAccelerator).is_err() {
            assert_eq!(agi_ad_control(6, 2), -1);
            assert_eq!(agi_ad_control(7, 0), 1);
        }
        assert_eq!(agi_ad_control(6, 0), 0);
    }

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
