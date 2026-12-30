//! Device-resident linear regression. No staging copies in the update loop.
use super::{call, copy_input, handle};
use agilang_runtime_accelerator::{
    device_tensor_adamw, device_tensor_axpy, device_tensor_matmul, device_tensor_new,
    device_tensor_read, device_tensor_release, device_tensor_write, nvidia_tensor_new, AdamW,
};

struct Buffer(u64);

impl Buffer {
    fn new(n: usize, nvidia: bool) -> Option<Self> {
        let id = if nvidia {
            nvidia_tensor_new(n)
        } else {
            device_tensor_new(n)
        };
        Some(Self(id.ok()?))
    }

    fn upload(values: &[f32], nvidia: bool) -> Option<Self> {
        let buf = Self::new(values.len(), nvidia)?;
        device_tensor_write(buf.0, 0, values).ok()?;
        Some(buf)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        let _ = device_tensor_release(self.0);
    }
}

pub(super) struct Linear {
    x: Buffer,
    target: Buffer,
    scaled_x: Buffer,
    weights: Buffer,
    residual: Buffer,
    gradient: Buffer,
    first: Buffer,
    second: Buffer,
    dims: [usize; 3],
    step: u64,
    failed: bool,
}

fn narrow(values: &[f64]) -> Option<Vec<f32>> {
    let data: Vec<f32> = values.iter().map(|&v| v as f32).collect();
    data.iter().all(|v| v.is_finite()).then_some(data)
}

// x [batch,in], weights [out,in], targets [batch,out].
fn dimensions(x: usize, w: usize, y: usize, rows: usize) -> Option<[usize; 3]> {
    if rows == 0 || x == 0 || y == 0 || x.checked_rem(rows)? != 0 || y.checked_rem(rows)? != 0 {
        return None;
    }
    let (k, n) = (x / rows, y / rows);
    (k.checked_mul(n)? == w).then_some([rows, k, n])
}

impl Linear {
    fn new(x: &[f64], w: &[f64], y: &[f64], rows: usize, nvidia: bool) -> Option<Self> {
        let dims = dimensions(x.len(), w.len(), y.len(), rows)?;
        let (a, b, c) = (narrow(x)?, narrow(w)?, narrow(y)?);
        let factor = 2.0 / y.len() as f32;
        let scaled: Vec<f32> = a.iter().map(|v| v * factor).collect();
        Some(Self {
            x: Buffer::upload(&a, nvidia)?,
            scaled_x: Buffer::upload(&scaled, nvidia)?,
            weights: Buffer::upload(&b, nvidia)?,
            target: Buffer::upload(&c, nvidia)?,
            residual: Buffer::new(y.len(), nvidia)?,
            gradient: Buffer::new(w.len(), nvidia)?,
            first: Buffer::new(w.len(), nvidia)?,
            second: Buffer::new(w.len(), nvidia)?,
            dims,
            step: 0,
            failed: false,
        })
    }

    fn update(&mut self, lr: f64, decay: f64) -> Option<i64> {
        if self.failed || !lr.is_finite() || !decay.is_finite() || lr <= 0.0 || decay < 0.0 {
            return None;
        }
        let [m, k, n] = self.dims;
        let step = self.step.checked_add(1)?;
        let completed = i64::try_from(step).ok()?;
        let (x, w, r, g) = (self.x.0, self.weights.0, self.residual.0, self.gradient.0);
        // Poison on dispatch failure. A partial step must never be retried.
        self.failed = true;
        device_tensor_matmul(r, 0, x, 0, w, 0, m, k, n, 2).ok()?;
        device_tensor_axpy(r, 0, self.target.0, 0, m * n, -1.0).ok()?;
        // d(mean squared error)/dW = 2 * residual^T X / (m*n).
        let scaled = self.scaled_x.0;
        device_tensor_matmul(g, 0, r, 0, scaled, 0, n, m, k, 1).ok()?;
        let hyper = AdamW {
            step,
            lr,
            beta1: 0.9,
            beta2: 0.999,
            eps: 1e-8,
            weight_decay: decay,
        };
        device_tensor_adamw(w, g, self.first.0, self.second.0, 0, n * k, hyper).ok()?;
        self.step = step;
        self.failed = false;
        Some(completed)
    }
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_gpu_linear(
    x: *const f64,
    nx: usize,
    w: *const f64,
    nw: usize,
    y: *const f64,
    ny: usize,
    rows: i64,
) -> i64 {
    call(|s| {
        let x = unsafe { copy_input(x, nx)? };
        let w = unsafe { copy_input(w, nw)? };
        let y = unsafe { copy_input(y, ny)? };
        // A resident model owns one device, never silently downgrade multi-GPU.
        if matches!(s.mode, 11 | 12) {
            return None;
        }
        let model = Linear::new(&x, &w, &y, rows.try_into().ok()?, s.mode == 10)?;
        let id = handle()?;
        s.models.insert(id, model);
        Some(id)
    })
}

#[no_mangle]
pub extern "C" fn agi_ad_gpu_step(id: i64, lr: f64, decay: f64) -> i64 {
    call(|s| s.models.get_mut(&id)?.update(lr, decay))
}

#[no_mangle]
pub unsafe extern "C" fn agi_ad_gpu_weights(id: i64, p: *mut f64, len: usize) -> i64 {
    call(|s| {
        let model = s.models.get_mut(&id)?;
        let [_, k, n] = model.dims;
        if model.failed || p.is_null() || len != k * n {
            return None;
        }
        model.failed = true;
        let data = device_tensor_read(model.weights.0, 0, len).ok()?;
        if data.len() != len || !data.iter().all(|v| v.is_finite()) {
            return None;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(p, len) };
        for (dst, v) in out.iter_mut().zip(data) {
            *dst = f64::from(v);
        }
        model.failed = false;
        Some(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_bad_shapes_and_nonfinite_weights() {
        assert_eq!(dimensions(6, 12, 8, 2), Some([2, 3, 4]));
        assert_eq!(dimensions(6, 12, 8, 0), None);
        assert_eq!(dimensions(6, 11, 8, 2), None);
        assert!(narrow(&[f64::MAX]).is_none());
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn resident_linear_matches_cpu_adamw() {
        compare_linear(false);
    }

    #[test]
    #[ignore = "requires an NVIDIA Vulkan device"]
    fn resident_nvidia_matches_cpu_adamw() {
        compare_linear(true);
    }

    fn compare_linear(nvidia: bool) {
        use agilang_runtime_compute::AdamState;
        let x = [1., 0., 0., 1., 1., 1.];
        let y = [1., 2., -1., 1., 0., 3.];
        let mut w = [0.; 4];
        let mut model = Linear::new(&x, &w, &y, 3, nvidia).unwrap();
        let mut cpu = AdamState::new(4);
        for step in 1..=20 {
            let mut g = [0.; 4];
            for row in 0..3 {
                for j in 0..2 {
                    let a = x[2 * row];
                    let b = x[2 * row + 1];
                    let r = a * w[2 * j] + b * w[2 * j + 1] - y[2 * row + j];
                    g[2 * j] += r * a / 3.;
                    g[2 * j + 1] += r * b / 3.;
                }
            }
            cpu.update_adamw(&mut w, &g, 0.02, 0.01).unwrap();
            assert_eq!(model.update(0.02, 0.01), Some(step));
        }
        let actual = device_tensor_read(model.weights.0, 0, 4).unwrap();
        for (a, b) in actual.iter().zip(w) {
            assert!((f64::from(*a) - b).abs() < 1e-4);
        }
    }
}
