//! Hardware discovery, explicit dispatch policy, and native accelerator execution.
//! GPU execution is opt-in through the vulkan Cargo feature and is never simulated.

use agilang_runtime_core::{AgilangError, ErrorCode, RuntimeResult};
use serde::{Deserialize, Serialize};

#[cfg(any(feature = "vulkan", test))]
mod multi;
#[cfg(feature = "vulkan")]
mod vulkan;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DeviceKind {
    Cpu,
    Cuda,
    DirectMl,
    Vulkan,
    Metal,
    OpenCl,
    Npu,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub kind: DeviceKind,
    pub name: String,
    pub available: bool,
    pub native: bool,
    pub memory_bytes: Option<u64>,
    pub features: Vec<String>,
    pub reason_unavailable: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DispatchPolicy {
    CpuOnly,
    PreferAccelerator,
    RequireAccelerator,
    RequireMultiGpu,
    RequireNvidiaMultiGpu,
}

pub fn discover_devices() -> Vec<DeviceInfo> {
    let mut features = Vec::new();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("sse2") {
            features.push("sse2".into());
        }
        if std::is_x86_feature_detected!("avx") {
            features.push("avx".into());
        }
        if std::is_x86_feature_detected!("avx2") {
            features.push("avx2".into());
        }
        if std::is_x86_feature_detected!("fma") {
            features.push("fma".into());
        }
        if std::is_x86_feature_detected!("aes") {
            features.push("aes-ni".into());
        }
        if std::is_x86_feature_detected!("sha") {
            features.push("sha-ni".into());
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        features.push("neon".into());
    }

    #[cfg_attr(not(feature = "vulkan"), allow(unused_mut))] // only Vulkan adds devices
    let mut devices = vec![DeviceInfo {
        id: "cpu:0".into(),
        kind: DeviceKind::Cpu,
        name: format!("{} {}", std::env::consts::ARCH, std::env::consts::OS),
        available: true,
        native: true,
        memory_bytes: None,
        features,
        reason_unavailable: None,
    }];
    #[cfg(feature = "vulkan")]
    devices.extend(vulkan::discover());
    devices
}

pub fn select_device(policy: DispatchPolicy) -> RuntimeResult<DeviceInfo> {
    if matches!(
        policy,
        DispatchPolicy::RequireMultiGpu | DispatchPolicy::RequireNvidiaMultiGpu
    ) {
        return Err(AgilangError::invalid_argument(
            "multi-GPU policy requires multi-GPU dispatch, not single-device selection",
        ));
    }
    let devices = discover_devices();
    let cpu = devices
        .iter()
        .find(|d| d.kind == DeviceKind::Cpu)
        .cloned()
        .ok_or_else(|| {
            AgilangError::new(ErrorCode::Unsupported, "native CPU backend unavailable")
        })?;
    match policy {
        DispatchPolicy::CpuOnly => Ok(cpu),
        DispatchPolicy::PreferAccelerator => Ok(devices
            .iter()
            .find(|d| d.kind == DeviceKind::Vulkan && d.available)
            .cloned()
            .unwrap_or(cpu)),
        DispatchPolicy::RequireAccelerator => devices
            .into_iter()
            .find(|d| d.kind == DeviceKind::Vulkan && d.available)
            .ok_or_else(|| {
                AgilangError::new(
                    ErrorCode::Unsupported,
                    "no usable Vulkan GPU; enable feature vulkan and install a working Vulkan driver",
                )
            }),
        DispatchPolicy::RequireMultiGpu | DispatchPolicy::RequireNvidiaMultiGpu => {
            unreachable!("multi-GPU policies rejected above")
        }
    }
}

/// Multiplies row-major f32 matrices A[m,k] and B[k,n].
/// CpuOnly is deterministic CPU execution. PreferAccelerator may fall back to
/// CPU if GPU initialization or dispatch fails. All require policies forbid CPU fallback.
pub fn matmul_f32(
    lhs: &[f32],
    rhs: &[f32],
    m: usize,
    k: usize,
    n: usize,
    policy: DispatchPolicy,
) -> RuntimeResult<Vec<f32>> {
    if m == 0 || k == 0 || n == 0 {
        return Err(AgilangError::invalid_argument(
            "matrix dimensions must be nonzero",
        ));
    }
    let left_len = m
        .checked_mul(k)
        .ok_or_else(|| AgilangError::new(ErrorCode::Overflow, "matrix size overflow"))?;
    let right_len = k
        .checked_mul(n)
        .ok_or_else(|| AgilangError::new(ErrorCode::Overflow, "matrix size overflow"))?;
    let output_len = m
        .checked_mul(n)
        .ok_or_else(|| AgilangError::new(ErrorCode::Overflow, "matrix size overflow"))?;
    if lhs.len() != left_len || rhs.len() != right_len {
        return Err(AgilangError::invalid_argument(
            "matrix data length does not match dimensions",
        ));
    }
    if lhs.iter().chain(rhs.iter()).any(|v| !v.is_finite()) {
        return Err(AgilangError::invalid_argument(
            "matrix entries must be finite",
        ));
    }
    if m < 2
        && matches!(
            policy,
            DispatchPolicy::RequireMultiGpu | DispatchPolicy::RequireNvidiaMultiGpu
        )
    {
        return Err(AgilangError::invalid_argument(
            "multi-GPU matmul needs at least two rows",
        ));
    }
    if policy != DispatchPolicy::CpuOnly {
        #[cfg(feature = "vulkan")]
        {
            if matches!(
                policy,
                DispatchPolicy::RequireMultiGpu | DispatchPolicy::RequireNvidiaMultiGpu
            ) {
                return vulkan::matmul_multi(
                    lhs,
                    rhs,
                    m,
                    k,
                    n,
                    policy == DispatchPolicy::RequireNvidiaMultiGpu,
                )
                .map(|(values, _)| values);
            }
            match vulkan::matmul(lhs, rhs, m, k, n) {
                Ok(values) => return Ok(values),
                Err(e) if policy == DispatchPolicy::RequireAccelerator => return Err(e),
                Err(_) => {} // Explicit prefer policy permits CPU fallback.
            }
        }
        #[cfg(not(feature = "vulkan"))]
        if policy != DispatchPolicy::PreferAccelerator {
            return Err(AgilangError::new(
                ErrorCode::Unsupported,
                "Vulkan backend was not compiled; enable --features vulkan",
            ));
        }
    }
    let mut out = Vec::new();
    out.try_reserve_exact(output_len).map_err(|e| {
        AgilangError::new(
            ErrorCode::Internal,
            format!("matrix output allocation failed: {e}"),
        )
    })?;
    out.resize(output_len, 0.0f32);
    for row in 0..m {
        for p in 0..k {
            for col in 0..n {
                out[row * n + col] += lhs[row * k + p] * rhs[p * n + col];
            }
        }
    }
    if out.iter().any(|v| !v.is_finite()) {
        return Err(AgilangError::new(
            ErrorCode::Overflow,
            "matrix multiplication produced a non-finite value",
        ));
    }
    Ok(out)
}

// Device tensors: f32 buffers kept on one Vulkan GPU across calls, named by
// handles > 0. Without the `vulkan` feature every call fails with Unsupported.
// Handles are invalidated if their GPU context is reset after a failed call.

#[cfg(not(feature = "vulkan"))]
fn no_device_tensors() -> AgilangError {
    AgilangError::new(
        ErrorCode::Unsupported,
        "device tensors need the Vulkan backend; enable --features vulkan",
    )
}

/// Allocate a zero-filled device tensor of `len` f32 values.
pub fn device_tensor_new(len: usize) -> RuntimeResult<u64> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_new(len);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = len;
        Err(no_device_tensors())
    }
}

/// Overwrite values `offset..offset+values.len()` of a device tensor.
pub fn device_tensor_write(handle: u64, offset: usize, values: &[f32]) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_write(handle, offset, values);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = (handle, offset, values);
        Err(no_device_tensors())
    }
}

/// Copy values `offset..offset+count` back to the host, after all queued work.
pub fn device_tensor_read(handle: u64, offset: usize, count: usize) -> RuntimeResult<Vec<f32>> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_read(handle, offset, count);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = (handle, offset, count);
        Err(no_device_tensors())
    }
}

/// Queue out[m,n] = op(A)·op(B) on the GPU. Each matrix starts at an element
/// offset in its tensor. flags bit 0: A is stored as [k,m]; bit 1: B is stored
/// as [n,k]. The output tensor must differ from both input tensors.
#[allow(clippy::too_many_arguments)]
pub fn device_tensor_matmul(
    out: u64,
    out_offset: usize,
    a: u64,
    a_offset: usize,
    b: u64,
    b_offset: usize,
    m: usize,
    k: usize,
    n: usize,
    flags: u32,
) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_matmul(out, out_offset, a, a_offset, b, b_offset, m, k, n, flags);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = (out, out_offset, a, a_offset, b, b_offset, m, k, n, flags);
        Err(no_device_tensors())
    }
}

/// Free a device tensor. Its handle is never reused.
pub fn device_tensor_release(handle: u64) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_release(handle);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = handle;
        Err(no_device_tensors())
    }
}

/// Number of live device tensors.
pub fn device_tensor_count() -> usize {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_count();
    #[cfg(not(feature = "vulkan"))]
    0
}

pub fn capabilities_json() -> RuntimeResult<Vec<u8>> {
    serde_json::to_vec(&discover_devices())
        .map_err(|e| AgilangError::new(ErrorCode::Serialization, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_matmul_matches_expected() {
        let out = matmul_f32(
            &[1., 2., 3., 4., 5., 6.],
            &[7., 8., 9., 10., 11., 12.],
            2,
            3,
            2,
            DispatchPolicy::CpuOnly,
        )
        .unwrap();
        assert_eq!(out, vec![58., 64., 139., 154.]);
    }

    #[test]
    fn rejects_bad_dimensions() {
        assert!(matmul_f32(&[1.], &[1.], 2, 1, 1, DispatchPolicy::CpuOnly).is_err());
        assert!(matmul_f32(&[1.], &[1.], 0, 1, 1, DispatchPolicy::CpuOnly).is_err());
        assert!(matmul_f32(&[1.], &[1.], usize::MAX, 2, 1, DispatchPolicy::CpuOnly).is_err());
    }

    #[test]
    fn cpu_rejects_nonfinite_result() {
        assert!(matmul_f32(&[f32::MAX], &[2.0], 1, 1, 1, DispatchPolicy::CpuOnly).is_err());
    }

    #[test]
    fn cpu_always_discoverable() {
        assert_eq!(
            select_device(DispatchPolicy::CpuOnly).unwrap().kind,
            DeviceKind::Cpu
        );
    }

    #[cfg(not(feature = "vulkan"))]
    #[test]
    fn require_accelerator_is_not_silent_cpu_fallback() {
        assert!(select_device(DispatchPolicy::RequireAccelerator).is_err());
        assert!(matmul_f32(&[1.], &[2.], 1, 1, 1, DispatchPolicy::RequireAccelerator).is_err());
    }

    #[test]
    fn strict_multi_gpu_never_runs_a_single_row() {
        for policy in [
            DispatchPolicy::RequireMultiGpu,
            DispatchPolicy::RequireNvidiaMultiGpu,
        ] {
            assert!(select_device(policy).is_err());
            assert!(matmul_f32(&[1.], &[2.], 1, 1, 1, policy).is_err());
        }
    }

    #[cfg(not(feature = "vulkan"))]
    #[test]
    fn strict_multi_gpu_without_backend_fails() {
        for policy in [
            DispatchPolicy::RequireMultiGpu,
            DispatchPolicy::RequireNvidiaMultiGpu,
        ] {
            assert!(matmul_f32(&[1., 2.], &[2.], 2, 1, 1, policy).is_err());
        }
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_gpu_matmul_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        assert_eq!(
            select_device(DispatchPolicy::RequireAccelerator)
                .unwrap()
                .kind,
            DeviceKind::Vulkan
        );
        let lhs = [1., 2., 3., 4., 5., 6.];
        let rhs = [7., 8., 9., 10., 11., 12.];
        let out = matmul_f32(&lhs, &rhs, 2, 3, 2, DispatchPolicy::RequireAccelerator).unwrap();
        for (got, expected) in out.iter().zip([58., 64., 139., 154.]) {
            assert!(
                (got - expected).abs() < 0.001,
                "GPU result {got} != {expected}"
            );
        }
    }
    #[cfg(not(feature = "vulkan"))]
    #[test]
    fn device_tensors_need_vulkan() {
        let code = |r: RuntimeResult<()>| r.unwrap_err().code;
        assert_eq!(
            device_tensor_new(4).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(device_tensor_write(1, 0, &[1.])),
            ErrorCode::Unsupported
        );
        assert_eq!(
            device_tensor_read(1, 0, 1).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(device_tensor_matmul(1, 0, 2, 0, 3, 0, 1, 1, 1, 0)),
            ErrorCode::Unsupported
        );
        assert_eq!(code(device_tensor_release(1)), ErrorCode::Unsupported);
        assert_eq!(device_tensor_count(), 0);
    }

    // Vulkan compiled in but no usable GPU (run with VK_LOADER_DRIVERS_DISABLE=*):
    // every call reports Unsupported, as the CPU-only runtime does.
    #[cfg(feature = "vulkan")]
    #[test]
    fn no_gpu_device_tensors_report_unsupported_opt_in() {
        if std::env::var("AGILANG_TEST_NO_GPU").ok().as_deref() != Some("1") {
            return;
        }
        let code = |r: RuntimeResult<()>| r.unwrap_err().code;
        assert_eq!(
            device_tensor_new(4).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(device_tensor_write(1, 0, &[1.])),
            ErrorCode::Unsupported
        );
        assert_eq!(
            device_tensor_read(1, 0, 1).unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(device_tensor_matmul(1, 0, 2, 0, 3, 0, 1, 1, 1, 0)),
            ErrorCode::Unsupported
        );
        assert_eq!(code(device_tensor_release(1)), ErrorCode::Unsupported);
        assert_eq!(device_tensor_count(), 0);
    }

    // Reference op(A)·op(B) with the same storage conventions as the shader.
    #[cfg(feature = "vulkan")]
    fn reference(a: &[f32], b: &[f32], m: usize, k: usize, n: usize, flags: u32) -> Vec<f32> {
        let mut out = vec![0.0; m * n];
        for row in 0..m {
            for col in 0..n {
                for p in 0..k {
                    let x = if flags & 1 == 0 {
                        a[row * k + p]
                    } else {
                        a[p * m + row]
                    };
                    let y = if flags & 2 == 0 {
                        b[p * n + col]
                    } else {
                        b[col * k + p]
                    };
                    out[row * n + col] += x * y;
                }
            }
        }
        out
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_device_tensors_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        let before = device_tensor_count();
        let (m, k, n) = (5, 7, 3);
        let a_values: Vec<f32> = (0..m * k).map(|i| ((i * 7) % 11) as f32 - 5.).collect();
        let b_values: Vec<f32> = (0..k * n).map(|i| ((i * 5) % 9) as f32 - 4.).collect();
        // Longer than needed: matmuls use the leading values.
        let a = device_tensor_new(m * k + 4).unwrap();
        let b = device_tensor_new(k * n).unwrap();
        let out = device_tensor_new(m * n).unwrap();
        assert_eq!(device_tensor_count(), before + 3);
        assert_eq!(
            device_tensor_read(a, 0, m * k + 4).unwrap(),
            vec![0.0; m * k + 4]
        );
        device_tensor_write(a, 0, &a_values).unwrap();
        device_tensor_write(b, 0, &b_values).unwrap();
        for flags in 0..4 {
            device_tensor_matmul(out, 0, a, 0, b, 0, m, k, n, flags).unwrap();
            assert_eq!(
                device_tensor_read(out, 0, m * n).unwrap(),
                reference(&a_values, &b_values, m, k, n, flags),
                "flags {flags}"
            );
        }
        // Queued work sees writes made before it, never writes made after it.
        device_tensor_matmul(out, 0, a, 0, b, 0, m, k, n, 0).unwrap();
        device_tensor_write(a, 0, &vec![0.0; m * k]).unwrap();
        assert_eq!(
            device_tensor_read(out, 0, m * n).unwrap(),
            reference(&a_values, &b_values, m, k, n, 0)
        );
        // Two queued matmuls of different shapes, read afterwards.
        device_tensor_write(a, 0, &a_values).unwrap();
        let small = device_tensor_new(4).unwrap();
        device_tensor_matmul(out, 0, a, 0, b, 0, m, k, n, 0).unwrap();
        device_tensor_matmul(small, 0, a, 0, b, 0, 2, 2, 2, 0).unwrap();
        assert_eq!(
            device_tensor_read(out, 0, m * n).unwrap(),
            reference(&a_values, &b_values, m, k, n, 0)
        );
        assert_eq!(
            device_tensor_read(small, 0, 4).unwrap(),
            reference(&a_values[..4], &b_values[..4], 2, 2, 2, 0)
        );
        let code = |r: RuntimeResult<()>| r.unwrap_err().code;
        // Matrices at offsets: A and B packed in one tensor, C written mid-tensor.
        let packed = device_tensor_new(3 + m * k + k * n).unwrap();
        device_tensor_write(packed, 3, &a_values).unwrap();
        device_tensor_write(packed, 3 + m * k, &b_values).unwrap();
        let wide = device_tensor_new(m * n + 9).unwrap();
        device_tensor_matmul(wide, 5, packed, 3, packed, 3 + m * k, m, k, n, 0).unwrap();
        let got = device_tensor_read(wide, 0, m * n + 9).unwrap();
        assert_eq!(got[..5], [0.0; 5]);
        assert_eq!(
            got[5..5 + m * n],
            reference(&a_values, &b_values, m, k, n, 0)[..]
        );
        assert_eq!(got[5 + m * n..], [0.0; 4]);
        assert_eq!(
            code(device_tensor_matmul(
                wide,
                10,
                packed,
                3,
                packed,
                3 + m * k,
                m,
                k,
                n,
                0
            )),
            ErrorCode::OutOfBounds
        );
        assert_eq!(
            code(device_tensor_matmul(
                wide,
                0,
                packed,
                4 + k * n,
                packed,
                0,
                m,
                k,
                n,
                0
            )),
            ErrorCode::OutOfBounds
        );
        device_tensor_release(packed).unwrap();
        device_tensor_release(wide).unwrap();
        // Partial writes and reads.
        device_tensor_write(small, 1, &[9.0, 8.0]).unwrap();
        assert_eq!(device_tensor_read(small, 1, 3).unwrap()[..2], [9.0, 8.0]);
        assert_eq!(device_tensor_read(small, 4, 0).unwrap(), Vec::<f32>::new());
        // Refusals leave the tensors usable.
        assert_eq!(
            code(device_tensor_write(small, 3, &[1.0, 2.0])),
            ErrorCode::OutOfBounds
        );
        assert_eq!(
            code(device_tensor_write(small, 0, &[f32::NAN])),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            device_tensor_read(small, 2, 3).unwrap_err().code,
            ErrorCode::OutOfBounds
        );
        assert_eq!(
            code(device_tensor_matmul(a, 0, a, 0, b, 0, m, k, n, 0)),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            code(device_tensor_matmul(out, 0, a, 0, b, 0, m, k, n, 4)),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            code(device_tensor_matmul(out, 0, a, 0, b, 0, 0, k, n, 0)),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            code(device_tensor_matmul(small, 0, a, 0, b, 0, m, k, n, 0)),
            ErrorCode::OutOfBounds
        );
        assert_eq!(
            code(device_tensor_matmul(out, 0, a, 0, small, 0, m, k, n, 0)),
            ErrorCode::OutOfBounds
        );
        assert_eq!(
            device_tensor_new(0).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(device_tensor_read(small, 0, 4).unwrap()[1], 9.0);
        // f32 overflow is reported on read.
        device_tensor_write(a, 0, &[f32::MAX; 4]).unwrap();
        device_tensor_write(b, 0, &[2.0; 4]).unwrap();
        device_tensor_matmul(small, 0, a, 0, b, 0, 2, 2, 2, 0).unwrap();
        assert_eq!(
            device_tensor_read(small, 0, 4).unwrap_err().code,
            ErrorCode::Overflow
        );
        // Release.
        for handle in [a, b, out, small] {
            device_tensor_release(handle).unwrap();
        }
        assert_eq!(device_tensor_count(), before);
        assert_eq!(code(device_tensor_release(a)), ErrorCode::InvalidHandle);
        assert_eq!(
            device_tensor_read(out, 0, 1).unwrap_err().code,
            ErrorCode::InvalidHandle
        );
        assert_eq!(
            code(device_tensor_matmul(out, 0, a, 0, b, 0, 1, 1, 1, 0)),
            ErrorCode::InvalidHandle
        );
        let fresh = device_tensor_new(1).unwrap();
        assert!(fresh > small, "handles are never reused");
        device_tensor_release(fresh).unwrap();
    }
}
