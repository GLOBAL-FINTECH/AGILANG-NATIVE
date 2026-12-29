//! Native CUDA runtime and cuBLAS FP32 dispatch, loaded only on demand.
//! The libraries stay loaded for the lifetime of the process.
use agilang_runtime_core::{AgilangError, ErrorCode, RuntimeResult};
use libloading::Library;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

type Raw = *mut c_void;
type Count = unsafe extern "system" fn(*mut i32) -> i32;
type Allocate = unsafe extern "system" fn(*mut Raw, usize) -> i32;
type Release = unsafe extern "system" fn(Raw) -> i32;
type CopyBytes = unsafe extern "system" fn(Raw, *const c_void, usize, i32) -> i32;
type Create = unsafe extern "system" fn(*mut Raw) -> i32;
type Gemm = unsafe extern "system" fn(
    Raw,
    i32,
    i32,
    i32,
    i32,
    i32,
    *const f32,
    *const f32,
    i32,
    *const f32,
    i32,
    *const f32,
    *mut f32,
    i32,
) -> i32;

struct Api {
    count: Count,
    allocate: Allocate,
    free: Release,
    copy: CopyBytes,
    create: Create,
    destroy: Release,
    gemm: Gemm,
    _blas: Library,
    _runtime: Library,
}

fn roots() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for name in ["AGILANG_CUDA_LIB_DIR", "CUDA_PATH", "CUDA_HOME"] {
        if let Some(path) = std::env::var_os(name).map(PathBuf::from) {
            if path.is_absolute() {
                if name == "AGILANG_CUDA_LIB_DIR" {
                    dirs.push(path);
                } else {
                    dirs.push(path.join("lib64"));
                    dirs.push(path.join("bin/x64"));
                    dirs.push(path.join("bin"));
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    for dir in [
        "/usr/local/cuda/lib64",
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
    ] {
        dirs.push(PathBuf::from(dir));
    }
    dirs
}

fn names(major: u8) -> (String, String) {
    if cfg!(windows) {
        let rt = format!("cudart64_{major}.dll");
        (rt, format!("cublas64_{major}.dll"))
    } else {
        let rt = format!("libcudart.so.{major}");
        (rt, format!("libcublas.so.{major}"))
    }
}

impl Api {
    fn load(dir: &Path, major: u8) -> Option<Self> {
        let (rt, blas) = names(major);
        // Only load paired, absolute paths from a trusted toolkit directory.
        // Function types match the CUDA runtime and cuBLAS v2 C ABI.
        unsafe {
            let runtime = Library::new(dir.join(rt)).ok()?;
            let blas = Library::new(dir.join(blas)).ok()?;
            Some(Self {
                count: *runtime.get(b"cudaGetDeviceCount\0").ok()?,
                allocate: *runtime.get(b"cudaMalloc\0").ok()?,
                free: *runtime.get(b"cudaFree\0").ok()?,
                copy: *runtime.get(b"cudaMemcpy\0").ok()?,
                create: *blas.get(b"cublasCreate_v2\0").ok()?,
                destroy: *blas.get(b"cublasDestroy_v2\0").ok()?,
                gemm: *blas.get(b"cublasSgemm_v2\0").ok()?,
                _blas: blas,
                _runtime: runtime,
            })
        }
    }

    fn devices(&self) -> i32 {
        let mut n = 0;
        if unsafe { (self.count)(&mut n) } == 0 {
            n.max(0)
        } else {
            0
        }
    }
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        for dir in roots() {
            for major in [13, 12] {
                if let Some(api) = Api::load(&dir, major) {
                    if api.devices() > 0 {
                        return Some(api);
                    }
                }
            }
        }
        None
    })
    .as_ref()
}

pub fn device_count() -> i64 {
    api().map_or(0, |a| i64::from(a.devices()))
}

fn check(status: i32, op: &str) -> RuntimeResult<()> {
    if status != 0 {
        return Err(AgilangError::new(
            ErrorCode::Internal,
            format!("{op} failed with status {status}"),
        ));
    }
    Ok(())
}

struct Owned(Raw, Release);

impl Drop for Owned {
    fn drop(&mut self) {
        // Each successful allocation/creation has exactly one matching release.
        unsafe { (self.1)(self.0) };
    }
}

fn bytes(elements: usize) -> RuntimeResult<usize> {
    elements
        .checked_mul(std::mem::size_of::<f32>())
        .filter(|&n| n <= isize::MAX as usize)
        .ok_or_else(|| AgilangError::invalid_argument("CUDA buffer too large"))
}

fn buffer(api: &Api, len: usize) -> RuntimeResult<Owned> {
    let mut p = ptr::null_mut();
    check(unsafe { (api.allocate)(&mut p, bytes(len)?) }, "cudaMalloc")?;
    Ok(Owned(p, api.free))
}

fn upload(api: &Api, input: &[f32]) -> RuntimeResult<Owned> {
    let b = buffer(api, input.len())?;
    let src = input.as_ptr().cast();
    let n = bytes(input.len())?;
    check(unsafe { (api.copy)(b.0, src, n, 1) }, "cudaMemcpy H2D")?;
    Ok(b)
}

// Reinterpret the row-major buffers as column-major transposes.
fn column_major<T>(a: T, b: T, [m, k, n]: [usize; 3]) -> (T, T, [i32; 3]) {
    (b, a, [n as i32, m as i32, k as i32])
}

/// Compute A[m,k] B[k,n] on the current CUDA device. Never fall back.
pub fn matmul(a: &[f32], b: &[f32], dims: [usize; 3]) -> RuntimeResult<Vec<f32>> {
    let [m, k, n] = dims;
    if dims.iter().any(|&d| d == 0 || d > i32::MAX as usize)
        || m.checked_mul(k) != Some(a.len())
        || k.checked_mul(n) != Some(b.len())
        || !a.iter().chain(b).all(|v| v.is_finite())
    {
        return Err(AgilangError::invalid_argument("invalid CUDA matrix input"));
    }
    let len = m
        .checked_mul(n)
        .ok_or_else(|| AgilangError::invalid_argument("CUDA output overflow"))?;
    let size = bytes(len)?;
    let api = api().ok_or_else(|| {
        AgilangError::new(ErrorCode::Unsupported, "CUDA runtime or cuBLAS unavailable")
    })?;
    let mut raw = ptr::null_mut();
    check(unsafe { (api.create)(&mut raw) }, "cublasCreate")?;
    let handle = Owned(raw, api.destroy);
    let x = upload(api, a)?;
    let y = upload(api, b)?;
    let z = buffer(api, len)?;
    let mut out = Vec::<f32>::new();
    out.try_reserve_exact(len)
        .map_err(|_| AgilangError::invalid_argument("CUDA host allocation failed"))?;
    out.resize(len, 0.0);
    let (left, right, [rows, cols, inner]) = column_major(x.0, y.0, dims);
    // cuBLAS is column-major. Compute C^T = B^T A^T in the same storage.
    let status = unsafe {
        (api.gemm)(
            handle.0,
            0,
            0,
            rows,
            cols,
            inner,
            &1.0,
            left.cast(),
            rows,
            right.cast(),
            inner,
            &0.0,
            z.0.cast(),
            rows,
        )
    };
    check(status, "cublasSgemm")?;
    let dst = out.as_mut_ptr().cast();
    check(unsafe { (api.copy)(dst, z.0, size, 2) }, "cudaMemcpy D2H")?;
    if !out.iter().all(|v| v.is_finite()) {
        return Err(AgilangError::invalid_argument("nonfinite CUDA output"));
    }
    Ok(out)
}

pub fn ready() -> bool {
    matches!(matmul(&[2.0], &[3.0], [1, 1, 1]), Ok(v) if v == [6.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_column_major_contract() {
        let x = [1., 2., 3., 4., 5., 6.];
        let y = [1., 0., 2., 1., 0., 1., 3., 2., 1., 2., 4., 3.];
        let (a, b, dims) = column_major(&x[..], &y[..], [2, 3, 4]);
        assert_eq!(dims, [4, 2, 3]);
        let [rows, cols, inner] = dims.map(|v| v as usize);
        let mut out = vec![0.; rows * cols];
        for j in 0..cols {
            for i in 0..rows {
                for k in 0..inner {
                    out[i + j * rows] += a[i + k * rows] * b[k + j * inner];
                }
            }
        }
        assert_eq!(out, [4., 8., 20., 14., 10., 17., 47., 32.]);
    }

    #[test]
    fn early_error_releases_owned_resources() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static FREED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn release(_: Raw) -> i32 {
            FREED.fetch_add(1, Ordering::Relaxed);
            0
        }
        fn fail() -> RuntimeResult<()> {
            let _handle = Owned(ptr::null_mut(), release);
            let _buffer = Owned(ptr::null_mut(), release);
            check(7, "test failure")?;
            Ok(())
        }
        assert!(fail().is_err());
        assert_eq!(FREED.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn invalid_gemm_is_rejected_before_loading() {
        assert!(matmul(&[1.], &[1.], [1, 0, 1]).is_err());
        assert!(matmul(&[1.], &[1.], [1, 2, 1]).is_err());
        assert!(matmul(&[f32::NAN], &[1.], [1, 1, 1]).is_err());
        assert!(matmul(&[], &[], [usize::MAX, 2, 1]).is_err());
    }

    #[test]
    #[ignore = "requires NVIDIA CUDA and cuBLAS"]
    fn cuda_rectangular_gemm() -> RuntimeResult<()> {
        let a = [1., 2., 3., 4., 5., 6.];
        let b = [1., 0., 2., 1., 0., 1., 3., 2., 1., 2., 4., 3.];
        let c = matmul(&a, &b, [2, 3, 4])?;
        assert_eq!(c, [4., 8., 20., 14., 10., 17., 47., 32.]);
        Ok(())
    }
}
