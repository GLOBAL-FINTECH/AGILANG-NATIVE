//! Hardware discovery, explicit dispatch policy, and native accelerator execution.
//! Vulkan is feature-gated. CUDA loads its runtime and cuBLAS on demand.

pub mod cuda;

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
    RequireNvidia,
}

fn usable_nvidia(d: &DeviceInfo) -> bool {
    d.kind == DeviceKind::Vulkan && d.available && d.native && d.id.starts_with("vulkan:10de:")
}

/// Hardware Vulkan adapters with NVIDIA's PCI vendor ID and working device creation.
pub fn nvidia_count() -> usize {
    discover_devices().into_iter().filter(usable_nvidia).count()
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

    let devices = vec![DeviceInfo {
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
    let devices = {
        let mut devices = devices;
        devices.extend(vulkan::discover());
        devices
    };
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
        DispatchPolicy::RequireNvidia => devices
            .into_iter()
            .find(usable_nvidia)
            .ok_or_else(|| {
                AgilangError::new(ErrorCode::Unsupported, "no usable NVIDIA Vulkan GPU")
            }),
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
            let nvidia = policy == DispatchPolicy::RequireNvidia;
            match vulkan::matmul(lhs, rhs, m, k, n, nvidia) {
                Ok(values) => return Ok(values),
                Err(e) if policy != DispatchPolicy::PreferAccelerator => return Err(e),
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
    return vulkan::tensor_new(len, false);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = len;
        Err(no_device_tensors())
    }
}

/// Strict NVIDIA allocation for persistent models on mixed-vendor hosts.
pub fn nvidia_tensor_new(len: usize) -> RuntimeResult<u64> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_new(len, true);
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

/// Set values `offset..offset+count` of a device tensor to `value` (queued).
pub fn device_tensor_fill(
    handle: u64,
    offset: usize,
    count: usize,
    value: f32,
) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_fill(handle, offset, count, value);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = (handle, offset, count, value);
        Err(no_device_tensors())
    }
}

/// y[y_offset..][..count] += alpha · x[x_offset..][..count] (queued). y and x must differ.
pub fn device_tensor_axpy(
    y: u64,
    y_offset: usize,
    x: u64,
    x_offset: usize,
    count: usize,
    alpha: f32,
) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_axpy(y, y_offset, x, x_offset, count, alpha);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = (y, y_offset, x, x_offset, count, alpha);
        Err(no_device_tensors())
    }
}

/// One AdamW step (queued) on values `offset..offset+count` of four distinct
/// tensors: params, grads, first moment m and second moment v. Weight decay is
/// decoupled (applied to the parameter before the Adam step); 0 gives Adam.
pub fn device_tensor_adamw(
    params: u64,
    grads: u64,
    m: u64,
    v: u64,
    offset: usize,
    count: usize,
    hyper: AdamW,
) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_adamw(params, grads, m, v, offset, count, hyper);
    #[cfg(not(feature = "vulkan"))]
    {
        hyper.corrections()?;
        let _ = (params, grads, m, v, offset, count);
        Err(no_device_tensors())
    }
}

/// Queue one transformer-block kernel on device tensors (see vulkan/block.rs
/// for the operation numbers, tensors and arguments of each).
pub fn device_tensor_kernel(op: u32, handles: &[u64], args: &[f64]) -> RuntimeResult<()> {
    #[cfg(feature = "vulkan")]
    return vulkan::tensor_kernel(op, handles, args);
    #[cfg(not(feature = "vulkan"))]
    {
        let _ = (op, handles, args);
        Err(no_device_tensors())
    }
}

/// AdamW hyperparameters. `step` counts from 1 and sets the bias corrections.
#[derive(Debug, Clone, Copy)]
pub struct AdamW {
    pub step: u64,
    pub lr: f64,
    pub beta1: f64,
    pub beta2: f64,
    pub eps: f64,
    pub weight_decay: f64,
}

impl AdamW {
    // Bias corrections 1 - beta^step, computed in f64 and narrowed once.
    pub(crate) fn corrections(&self) -> RuntimeResult<(f32, f32)> {
        let finite = [self.lr, self.beta1, self.beta2, self.eps, self.weight_decay]
            .iter()
            .all(|v| v.is_finite() && v.abs() <= f32::MAX as f64);
        if !finite
            || self.step == 0
            || self.lr < 0.0
            || self.eps <= 0.0
            || self.weight_decay < 0.0
            || !(0.0..1.0).contains(&self.beta1)
            || !(0.0..1.0).contains(&self.beta2)
        {
            return Err(AgilangError::invalid_argument(
                "AdamW needs step >= 1, lr >= 0, 0 <= beta1, beta2 < 1, eps > 0 and weight_decay >= 0, all finite",
            ));
        }
        let exponent = i32::try_from(self.step).unwrap_or(i32::MAX);
        let c1 = 1.0 - self.beta1.powi(exponent);
        let c2 = 1.0 - self.beta2.powi(exponent);
        if c1 <= 0.0 || c2 <= 0.0 {
            return Err(AgilangError::invalid_argument(
                "AdamW bias correction is zero (beta1 or beta2 is 0 to f64 precision?)",
            ));
        }
        Ok((c1 as f32, c2 as f32))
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

#[cfg(all(test, feature = "vulkan"))]
mod block_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // Hardware tests share one GPU pool and count live tensors, so they run one at a time.
    #[cfg(feature = "vulkan")]
    pub(crate) static GPU_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn nvidia_filter_uses_vendor_and_device_status() {
        let mut card = DeviceInfo {
            id: "vulkan:1002:1234:0".into(),
            name: "NVIDIA".into(),
            kind: DeviceKind::Vulkan,
            available: true,
            native: true,
            memory_bytes: None,
            features: vec![],
            reason_unavailable: None,
        };
        assert!(!usable_nvidia(&card));
        card.id = "vulkan:10de:abcd:1".into();
        assert!(usable_nvidia(&card));
        card.available = false;
        assert!(!usable_nvidia(&card));
        card.available = true;
        card.kind = DeviceKind::Cpu;
        assert!(!usable_nvidia(&card));
    }

    #[test]
    fn strict_nvidia_matmul_never_falls_back() {
        if nvidia_count() == 0 {
            let policy = DispatchPolicy::RequireNvidia;
            assert!(matmul_f32(&[2.], &[3.], 1, 1, 1, policy).is_err());
            assert!(nvidia_tensor_new(1).is_err());
        }
    }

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

    /// Reading a large tensor keeps no host copy of it: small reads reuse a
    /// buffer sized to the largest small read; reads above 4 MiB use a buffer
    /// that is freed on return. Values are right either way.
    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_readback_buffers_stay_small_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        let _gpu = GPU_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let len = 3 << 20; // 12 MiB of f32
        let values: Vec<f32> = (0..len).map(|i| (i % 1000) as f32 - 500.).collect();
        let t = device_tensor_new(len).unwrap();
        assert_eq!(vulkan::tensor_readback_bytes(t).unwrap(), 0);
        device_tensor_write(t, 0, &values).unwrap();
        assert_eq!(
            device_tensor_read(t, 10, 256).unwrap(),
            values[10..266].to_vec()
        );
        assert_eq!(vulkan::tensor_readback_bytes(t).unwrap(), 1024);
        assert_eq!(
            device_tensor_read(t, 1 << 20, 65536).unwrap(),
            values[1 << 20..(1 << 20) + 65536].to_vec()
        );
        assert_eq!(vulkan::tensor_readback_bytes(t).unwrap(), 262144);
        // A smaller read reuses the larger buffer.
        assert_eq!(device_tensor_read(t, 0, 4).unwrap(), values[0..4].to_vec());
        assert_eq!(vulkan::tensor_readback_bytes(t).unwrap(), 262144);
        // The whole tensor: right values, and the kept buffer is unchanged.
        assert_eq!(device_tensor_read(t, 0, len).unwrap(), values);
        assert_eq!(vulkan::tensor_readback_bytes(t).unwrap(), 262144);
        // Exactly 4 MiB is still kept.
        assert_eq!(
            device_tensor_read(t, 7, 1 << 20).unwrap(),
            values[7..7 + (1 << 20)].to_vec()
        );
        assert_eq!(vulkan::tensor_readback_bytes(t).unwrap(), 4 << 20);
        device_tensor_release(t).unwrap();
    }

    /// Queued kernels are recorded into batches of at most BATCH_SLOTS
    /// dispatches; never more than MAX_IN_FLIGHT submissions stay pending
    /// (each holds host memory until it finishes), a read leaves none, and
    /// every kernel's effect stays in order across batch boundaries.
    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_pending_submissions_stay_bounded_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        let _gpu = GPU_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let t = device_tensor_new(4096).unwrap();
        let fills = 3 * vulkan::BATCH_SLOTS as usize + 17;
        let (mut most, mut most_batched) = (0, 0);
        for i in 0..fills {
            device_tensor_fill(t, i % 4096, 4096 - i % 4096, i as f32).unwrap();
            most = most.max(vulkan::pending_submissions(t).unwrap());
            most_batched = most_batched.max(vulkan::batched_dispatches(t).unwrap());
        }
        assert!(most <= vulkan::MAX_IN_FLIGHT, "{most} pending");
        assert_eq!(
            most_batched,
            vulkan::batch_limit(),
            "batches fill up before they are submitted"
        );
        assert!(most >= 1, "full batches were submitted");
        let back = device_tensor_read(t, 0, 4096).unwrap();
        assert_eq!(vulkan::pending_submissions(t).unwrap(), 0);
        assert_eq!(vulkan::batched_dispatches(t).unwrap(), 0);
        for (j, v) in back.iter().enumerate() {
            // Value j was last written by the latest fill starting at or before j.
            let want = (0..fills).filter(|i| i % 4096 <= j).max();
            assert_eq!(*v, want.map_or(0.0, |i| i as f32), "value {j}");
        }
        device_tensor_release(t).unwrap();
    }

    /// Batched kernels each keep their own settings, run in the order they were
    /// queued, and are ordered against host writes, matmuls and releases.
    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_batched_kernels_keep_order_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        let _gpu = GPU_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let scale = |h: u64, alpha: f64| device_tensor_kernel(2, &[h], &[0.0, 1.0, alpha]).unwrap();
        // Three scales in one batch: 2·3·5 = 30. Shared settings would give 125.
        let x = device_tensor_new(1).unwrap();
        device_tensor_write(x, 0, &[1.0]).unwrap();
        for alpha in [2.0, 3.0, 5.0] {
            scale(x, alpha);
        }
        if vulkan::batch_limit() >= 3 {
            assert_eq!(vulkan::batched_dispatches(x).unwrap(), 3);
        }
        assert_eq!(device_tensor_read(x, 0, 1).unwrap(), vec![30.0]);
        // A write after a queued kernel lands after it: 10, not 20.
        device_tensor_write(x, 0, &[1.0]).unwrap();
        scale(x, 2.0);
        device_tensor_write(x, 0, &[10.0]).unwrap();
        assert_eq!(device_tensor_read(x, 0, 1).unwrap(), vec![10.0]);
        // A device matmul sees the queued kernels' results: [3]·[4] = 12.
        let (a, b, y) = (
            device_tensor_new(1).unwrap(),
            device_tensor_new(1).unwrap(),
            device_tensor_new(1).unwrap(),
        );
        device_tensor_write(a, 0, &[1.0]).unwrap();
        device_tensor_write(b, 0, &[4.0]).unwrap();
        scale(a, 3.0);
        device_tensor_matmul(y, 0, a, 0, b, 0, 1, 1, 1, 0).unwrap();
        assert_eq!(device_tensor_read(y, 0, 1).unwrap(), vec![12.0]);
        // Releasing a tensor with queued kernels still runs them first.
        let gone = device_tensor_new(1).unwrap();
        scale(gone, 2.0);
        device_tensor_release(gone).unwrap();
        assert_eq!(vulkan::batched_dispatches(x).unwrap(), 0);
        // Sync submits the batch.
        scale(x, 0.5);
        device_tensor_kernel(15, &[x], &[]).unwrap();
        assert_eq!(vulkan::batched_dispatches(x).unwrap(), 0);
        assert_eq!(device_tensor_read(x, 0, 1).unwrap(), vec![5.0]);
        for h in [x, a, b, y] {
            device_tensor_release(h).unwrap();
        }
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_device_tensors_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        let _gpu = GPU_TESTS.lock().unwrap_or_else(|e| e.into_inner());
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
    #[cfg(not(feature = "vulkan"))]
    #[test]
    fn elementwise_ops_need_vulkan() {
        let code = |r: RuntimeResult<()>| r.unwrap_err().code;
        let hyper = AdamW {
            step: 1,
            lr: 0.01,
            beta1: 0.9,
            beta2: 0.999,
            eps: 1e-8,
            weight_decay: 0.0,
        };
        assert_eq!(
            code(device_tensor_fill(1, 0, 1, 0.0)),
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(device_tensor_axpy(1, 0, 2, 0, 1, 1.0)),
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(device_tensor_adamw(1, 2, 3, 4, 0, 1, hyper)),
            ErrorCode::Unsupported
        );
        // Bad hyperparameters are refused before the backend is consulted.
        let bad = AdamW { step: 0, ..hyper };
        assert_eq!(
            code(device_tensor_adamw(1, 2, 3, 4, 0, 1, bad)),
            ErrorCode::InvalidArgument
        );
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn hardware_elementwise_and_adamw_opt_in() {
        if std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() != Some("1") {
            return;
        }
        let _gpu = GPU_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let code = |r: RuntimeResult<()>| r.unwrap_err().code;
        let n = 1000;
        let new = |values: &[f32]| {
            let h = device_tensor_new(values.len()).unwrap();
            device_tensor_write(h, 0, values).unwrap();
            h
        };
        // Fill and axpy over sub-ranges.
        let y = new(&vec![1.0; n]);
        let x = new(&(0..n).map(|i| i as f32).collect::<Vec<_>>());
        device_tensor_fill(y, 10, 5, 7.5).unwrap();
        device_tensor_axpy(y, 100, x, 3, 50, -2.0).unwrap();
        let got = device_tensor_read(y, 0, n).unwrap();
        for (i, value) in got.iter().enumerate() {
            let expected = if (10..15).contains(&i) {
                7.5
            } else if (100..150).contains(&i) {
                1.0 - 2.0 * (i - 100 + 3) as f32
            } else {
                1.0
            };
            assert_eq!(*value, expected, "index {i}");
        }
        assert_eq!(
            code(device_tensor_fill(y, n - 2, 3, 0.0)),
            ErrorCode::OutOfBounds
        );
        assert_eq!(
            code(device_tensor_fill(y, 0, 1, f32::NAN)),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            code(device_tensor_axpy(y, 0, y, 0, 1, 1.0)),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            code(device_tensor_axpy(y, 0, x, n - 1, 2, 1.0)),
            ErrorCode::OutOfBounds
        );
        device_tensor_fill(y, 0, 0, 3.0).unwrap();

        // AdamW against an f64 reference for 5 steps (weight decay on).
        let w0: Vec<f32> = (0..n)
            .map(|i| ((i * 37) % 101) as f32 / 50.0 - 1.0)
            .collect();
        let grads: Vec<Vec<f32>> = (0..5)
            .map(|s| {
                (0..n)
                    .map(|i| (((i * 13 + s * 7) % 29) as f32 - 14.0) / 9.0)
                    .collect()
            })
            .collect();
        let (p, g, m, v) = (
            new(&w0),
            new(&vec![0.0; n]),
            new(&vec![0.0; n]),
            new(&vec![0.0; n]),
        );
        let (mut rw, mut rm, mut rv): (Vec<f64>, Vec<f64>, Vec<f64>) = (
            w0.iter().map(|&w| w as f64).collect(),
            vec![0.0; n],
            vec![0.0; n],
        );
        let base = AdamW {
            step: 1,
            lr: 0.01,
            beta1: 0.9,
            beta2: 0.999,
            eps: 1e-8,
            weight_decay: 0.1,
        };
        for (s, grad) in grads.iter().enumerate() {
            let hyper = AdamW {
                step: s as u64 + 1,
                ..base
            };
            device_tensor_write(g, 0, grad).unwrap();
            device_tensor_adamw(p, g, m, v, 0, n, hyper).unwrap();
            let c1 = 1.0 - hyper.beta1.powi(s as i32 + 1);
            let c2 = 1.0 - hyper.beta2.powi(s as i32 + 1);
            for i in 0..n {
                let gi = grad[i] as f64;
                rm[i] = hyper.beta1 * rm[i] + (1.0 - hyper.beta1) * gi;
                rv[i] = hyper.beta2 * rv[i] + (1.0 - hyper.beta2) * gi * gi;
                rw[i] -= hyper.lr * hyper.weight_decay * rw[i];
                rw[i] -= hyper.lr * (rm[i] / c1) / ((rv[i] / c2).sqrt() + hyper.eps);
            }
        }
        let close = |gpu: Vec<f32>, cpu: &[f64], what: &str| {
            let worst = gpu
                .iter()
                .zip(cpu)
                .map(|(a, b)| (*a as f64 - b).abs())
                .fold(0.0, f64::max);
            assert!(
                worst < 2e-6,
                "{what} differs from the f64 reference by {worst}"
            );
        };
        close(device_tensor_read(p, 0, n).unwrap(), &rw, "params");
        close(device_tensor_read(m, 0, n).unwrap(), &rm, "m");
        close(device_tensor_read(v, 0, n).unwrap(), &rv, "v");
        // Only the given range changes.
        let before = device_tensor_read(p, 0, n).unwrap();
        device_tensor_adamw(p, g, m, v, 200, 10, AdamW { step: 6, ..base }).unwrap();
        let after = device_tensor_read(p, 0, n).unwrap();
        for i in 0..n {
            assert_eq!(before[i] == after[i], !(200..210).contains(&i), "index {i}");
        }
        // Refusals.
        assert_eq!(
            code(device_tensor_adamw(p, p, m, v, 0, n, base)),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            code(device_tensor_adamw(p, g, m, v, 1, n, base)),
            ErrorCode::OutOfBounds
        );
        for bad in [
            AdamW { step: 0, ..base },
            AdamW { beta1: 1.0, ..base },
            AdamW { eps: 0.0, ..base },
            AdamW {
                lr: f64::NAN,
                ..base
            },
            AdamW {
                weight_decay: -1.0,
                ..base
            },
        ] {
            assert_eq!(
                code(device_tensor_adamw(p, g, m, v, 0, n, bad)),
                ErrorCode::InvalidArgument
            );
        }
        assert_eq!(
            code(device_tensor_adamw(p, g, m, 0, 0, n, base)),
            ErrorCode::InvalidHandle
        );

        // More values than one dispatch dimension holds (65535 workgroups x 256).
        let big = 65_535 * 256 + 1000;
        let h = device_tensor_new(big).unwrap();
        device_tensor_fill(h, 0, big, 2.5).unwrap();
        let tail = device_tensor_read(h, big - 2000, 2000).unwrap();
        assert!(tail.iter().all(|&t| t == 2.5));
        for handle in [y, x, p, g, m, v, h] {
            device_tensor_release(handle).unwrap();
        }
    }
}
