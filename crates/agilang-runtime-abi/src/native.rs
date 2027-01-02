//! One entry for programs that the native backend has compiled. They load this
//! library while they run and need no C compiler, no headers and no linker.

use super::*;
use std::ffi::CStr;

thread_local! {
    /// The AGILANG task that calls. All tasks of a program can share one
    /// thread of the C library, so the thread itself does not tell.
    static TASK: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn task() -> i64 {
    TASK.with(|t| t.get())
}

/// Raised when arguments or results of a function change.
const VERSION: i64 = 1;

struct Args(*const i64);

impl Args {
    unsafe fn int(&self, i: usize) -> i64 {
        *self.0.add(i)
    }
    unsafe fn real(&self, i: usize) -> f64 {
        f64::from_bits(*self.0.add(i) as u64)
    }
    unsafe fn text(&self, i: usize) -> *const c_char {
        self.int(i) as *const c_char
    }
    /// A list takes two words: its address and its length.
    unsafe fn list(&self, i: usize) -> (*mut f64, usize) {
        (self.int(i) as *mut f64, self.int(i + 1) as usize)
    }
    unsafe fn values<'a>(&self, i: usize) -> &'a [f64] {
        let (data, len) = self.list(i);
        if len == 0 {
            &[]
        } else {
            slice::from_raw_parts(data, len)
        }
    }
}

const INVALID: i64 = ErrorCode::InvalidArgument as i64;
const OUTSIDE: i64 = 4;

fn single(value: f64) -> Option<f32> {
    (value.is_finite() && value.abs() <= f64::from(f32::MAX)).then_some(value as f32)
}

unsafe fn gpu(name: &[u8], a: &Args) -> i64 {
    // Negative places and sizes never reach the device.
    let negative = |from: usize, to: usize| (from..to).any(|i| a.int(i) < 0);
    let handles = |from: usize, to: usize| (from..to).all(|i| a.int(i) > 0);
    let at = |i: usize| a.int(i) as usize;
    let id = |i: usize| a.int(i) as u64;
    let status = match name {
        b"new" => {
            if a.int(0) <= 0 {
                return -INVALID;
            }
            let mut handle = 0u64;
            let status = agi_gpu_tensor_new(at(0), &mut handle);
            return if status == 0 {
                handle as i64
            } else {
                -i64::from(status)
            };
        }
        // handle, offset, list, source, stride, count
        b"write" => {
            let (source, stride, count) = (a.int(4), a.int(5), a.int(6));
            if !handles(0, 1) || a.int(1) < 0 || source < 0 || stride <= 0 || count < 0 {
                return INVALID;
            }
            let list = a.values(2);
            let (source, stride, count) = (source as usize, stride as usize, count as usize);
            if count > 0 && (source >= list.len() || count - 1 > (list.len() - 1 - source) / stride)
                || source > list.len() && stride == 1
            {
                return OUTSIDE;
            }
            let values = list.get(source..).unwrap_or(&[]).iter().step_by(stride);
            let Some(values) = values
                .take(count)
                .map(|&x| single(x))
                .collect::<Option<Vec<f32>>>()
            else {
                return INVALID;
            };
            agi_gpu_tensor_write(id(0), at(1), values.as_ptr(), values.len())
        }
        // handle, offset, count, list, target
        b"read" => {
            if !handles(0, 1) || negative(1, 3) || a.int(5) < 0 {
                return INVALID;
            }
            let (data, len) = a.list(3);
            let (count, target) = (at(2), at(5));
            if target > len || count > len - target {
                return OUTSIDE;
            }
            if count == 0 {
                return 0;
            }
            let mut values = vec![0f32; count];
            let status = agi_gpu_tensor_read(id(0), at(1), count, values.as_mut_ptr(), count);
            if status == 0 {
                for (i, value) in values.iter().enumerate() {
                    *data.add(target + i) = f64::from(*value);
                }
            }
            status
        }
        b"matmul" => {
            let sizes = (6..9).all(|i| a.int(i) > 0);
            let places = [1, 3, 5].iter().any(|&i| a.int(i) < 0);
            let tensors = [0, 2, 4].iter().all(|&i| a.int(i) > 0);
            if !sizes || places || !tensors || !(0..=3).contains(&a.int(9)) {
                return INVALID;
            }
            agi_gpu_tensor_matmul(
                id(0),
                at(1),
                id(2),
                at(3),
                id(4),
                at(5),
                at(6),
                at(7),
                at(8),
                a.int(9) as u32,
            )
        }
        b"release" => {
            if a.int(0) <= 0 {
                return INVALID;
            }
            agi_gpu_tensor_release(id(0))
        }
        b"count" => return agi_gpu_tensor_count() as i64,
        b"fill" => {
            if !handles(0, 1) || negative(1, 3) {
                return INVALID;
            }
            agi_gpu_tensor_fill(id(0), at(1), at(2), a.real(3))
        }
        b"axpy" => {
            if a.int(0) <= 0 || a.int(2) <= 0 || a.int(1) < 0 || negative(3, 5) {
                return INVALID;
            }
            agi_gpu_tensor_axpy(id(0), at(1), id(2), at(3), at(4), a.real(5))
        }
        b"adamw" => {
            if !handles(0, 4) || negative(4, 6) || a.int(6) <= 0 {
                return INVALID;
            }
            agi_gpu_tensor_adamw(
                id(0),
                id(1),
                id(2),
                id(3),
                at(4),
                at(5),
                id(6),
                a.real(7),
                a.real(8),
                a.real(9),
                a.real(10),
                a.real(11),
            )
        }
        // op, handles, numbers
        b"kernel" => {
            let (tensors, numbers) = (a.values(1), a.values(3));
            if !(1..=255).contains(&a.int(0))
                || tensors.is_empty()
                || tensors.len() > 16
                || numbers.len() > 32
            {
                return INVALID;
            }
            let mut ids = Vec::with_capacity(16);
            for &h in tensors {
                if !(1.0..=9007199254740992.0).contains(&h) || h.fract() != 0.0 {
                    return INVALID;
                }
                ids.push(h as u64);
            }
            agi_gpu_tensor_kernel(
                a.int(0) as u32,
                ids.as_ptr(),
                ids.len(),
                if numbers.is_empty() {
                    ptr::null()
                } else {
                    numbers.as_ptr()
                },
                numbers.len(),
            )
        }
        _ => return INVALID,
    };
    i64::from(status)
}

unsafe fn training(name: &[u8], a: &Args) -> i64 {
    use autograd::{loader::*, resident::*, training::*, *};
    let list = |i: usize| a.list(i);
    match name {
        // number of the operation, up to three values
        b"op" => agi_ad_op(a.int(0), a.int(1), a.int(2), a.int(3)),
        b"control" => agi_ad_control(a.int(0), a.int(1)),
        b"variable" => {
            let ((x, n), (d, rank)) = (list(0), list(2));
            agi_ad_variable(x, n, d, rank, a.int(4))
        }
        b"loss" => agi_ad_loss(a.int(0), list(1).0, list(1).1),
        b"read" => agi_ad_read(a.int(0), list(1).0, list(1).1, a.int(3)),
        b"update" => agi_ad_update(
            a.int(0),
            a.int(1),
            list(2).0,
            list(2).1,
            a.real(4),
            a.real(5),
        ),
        b"gpu_linear" => {
            let ((x, n), (y, m), (z, k)) = (list(0), list(2), list(4));
            agi_ad_gpu_linear(x, n, y, m, z, k, a.int(6))
        }
        b"gpu_step" => agi_ad_gpu_step(a.int(0), a.real(1), a.real(2)),
        b"gpu_weights" => agi_ad_gpu_weights(a.int(0), list(1).0, list(1).1),
        b"loader" => agi_ad_loader(a.int(0), a.int(1), a.int(2), a.int(3)),
        b"next" => agi_ad_next(a.int(0), list(1).0, list(1).1),
        b"rewind" => agi_ad_rewind(a.int(0), a.int(1)),
        b"gather" => {
            let ((x, n), (y, m), (out, k)) = (list(0), list(2), list(5));
            agi_ad_gather(x, n, y, m, a.int(4), out, k)
        }
        b"dropout" => agi_ad_dropout(a.int(0), a.real(1), a.int(2), a.int(3)),
        b"state" => agi_ad_state(a.int(0), list(1).0, list(1).1, a.int(3)),
        b"layout" => agi_ad_layout(a.int(0), a.int(1), list(2).0, list(2).1),
        b"narrow" => agi_ad_narrow(a.int(0), a.int(1), a.int(2), a.int(3)),
        _ => -1,
    }
}

/// Runs one function. `task` is the calling AGILANG task and `args` points to
/// one word for each number, address or text, and two for each list.
///
/// # Safety
/// The arguments must fit the function, as those of the C backend do.
#[no_mangle]
pub unsafe extern "C" fn agi_native_call(name: *const c_char, args: *const i64, task: i64) -> i64 {
    TASK.with(|t| t.set(task));
    let a = Args(args);
    let name = CStr::from_ptr(name).to_bytes();
    let run = AssertUnwindSafe(|| {
        if let Some(name) = name.strip_prefix(b"gpu_") {
            return gpu(name, &a);
        }
        if let Some(name) = name.strip_prefix(b"ad_") {
            return training(name, &a);
        }
        match name {
            b"version" => VERSION,
            // operation, handle, key, value, address of an AgiBuffer or 0
            b"db" => memory::agi_memory_call(
                a.int(0),
                a.int(1),
                a.text(2),
                a.text(3),
                a.int(4) as *mut AgiBuffer,
            ),
            b"free" => {
                agi_buffer_free(a.int(0) as *mut AgiBuffer);
                0
            }
            b"http_download" => fetch::agi_http_download(a.text(0), a.text(1)),
            b"gz_decompress" => fetch::agi_gz_decompress(a.text(0), a.text(1)),
            b"bz2_decompress" => fetch::agi_bz2_decompress(a.text(0), a.text(1)),
            // left, right, m, k, n, policy, out: f64 lists, f32 inside
            b"matmul" => {
                let narrow = |v: &[f64]| v.iter().map(|&x| single(x)).collect::<Option<Vec<f32>>>();
                let (Some(left), Some(right)) = (narrow(a.values(0)), narrow(a.values(2))) else {
                    return -1;
                };
                let size = |i: usize| a.int(i) as usize;
                let (out, len) = a.list(8);
                let mut result = vec![0f32; len];
                let status = agi_accelerator_matmul_f32(
                    left.as_ptr(),
                    left.len(),
                    right.as_ptr(),
                    right.len(),
                    size(4),
                    size(5),
                    size(6),
                    a.int(7) as u32,
                    result.as_mut_ptr(),
                    len,
                );
                if status == 0 {
                    for (i, value) in result.iter().enumerate() {
                        *out.add(i) = f64::from(*value);
                    }
                }
                i64::from(status)
            }
            b"error" => i64::from(agi_runtime_last_error_json(a.int(0) as *mut AgiBuffer)),
            _ => -1,
        }
    });
    catch_unwind(run).unwrap_or(ErrorCode::Internal as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &[u8], args: &[i64]) -> i64 {
        let name = CStr::from_bytes_with_nul(name).unwrap();
        unsafe { agi_native_call(name.as_ptr(), args.as_ptr(), 0) }
    }

    #[test]
    fn matmul_and_versions() {
        let (left, right) = ([1.0, 2.0, 3.0, 4.0f64], [5.0, 6.0f64]);
        let mut out = [0.0f64; 2];
        let args = [
            left.as_ptr() as i64,
            4,
            right.as_ptr() as i64,
            2,
            2,
            2,
            1,
            0,
            out.as_mut_ptr() as i64,
            2,
        ];
        assert_eq!(call(b"version\0", &[]), VERSION);
        assert_eq!(call(b"matmul\0", &args), 0);
        assert_eq!(out, [17.0, 39.0]);
        assert_eq!(call(b"nothing\0", &[]), -1);
    }

    #[test]
    fn device_places_are_checked_before_the_device() {
        let list = [1.0f64, f64::NAN];
        let at = list.as_ptr() as i64;
        assert_eq!(call(b"gpu_new\0", &[0]), -INVALID);
        assert_eq!(call(b"gpu_write\0", &[1, 0, at, 2, 1, 1, 2]), OUTSIDE);
        assert_eq!(call(b"gpu_write\0", &[1, 0, at, 2, 1, 1, 1]), INVALID);
        assert_eq!(call(b"gpu_write\0", &[0, 0, at, 2, 0, 1, 1]), INVALID);
        assert_eq!(call(b"gpu_kernel\0", &[1, at, 2, at, 1]), INVALID);
    }

    #[test]
    fn tasks_have_their_own_tapes() {
        let (data, shape) = ([2.0f64], [1.0f64]);
        let args = [data.as_ptr() as i64, 1, shape.as_ptr() as i64, 1, 1];
        let name = CStr::from_bytes_with_nul(b"ad_variable\0").unwrap();
        let control = CStr::from_bytes_with_nul(b"ad_control\0").unwrap();
        let op = CStr::from_bytes_with_nul(b"ad_op\0").unwrap();
        unsafe {
            let x = agi_native_call(name.as_ptr(), args.as_ptr(), 1);
            assert!(x > 0);
            // Another task clears only its own.
            agi_native_call(control.as_ptr(), [3, 0].as_ptr(), 2);
            assert_eq!(agi_native_call(op.as_ptr(), [6, x, 0, 0].as_ptr(), 2), -1);
            assert!(agi_native_call(op.as_ptr(), [6, x, 0, 0].as_ptr(), 1) > 0);
        }
    }
}
