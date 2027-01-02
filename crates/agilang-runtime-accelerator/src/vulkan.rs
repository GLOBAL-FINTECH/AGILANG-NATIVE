//! Vulkan-only backend implemented with wgpu's native Vulkan HAL.
//! Deliberately rejects software (CPU) Vulkan adapters.
use agilang_runtime_core::{AgilangError, ErrorCode, RuntimeResult};
use wgpu::util::DeviceExt;

use super::{multi::plan_rows, AdamW, DeviceInfo, DeviceKind};

mod block;
pub(crate) use block::tensor_kernel;

const NVIDIA_VENDOR: u32 = 0x10de;

const SHADER: &str = r#"
struct Dimensions {
    m: u32,
    k: u32,
    n: u32,
    // Bit 0: A is stored transposed ([k,m]). Bit 1: B is stored transposed ([n,k]).
    flags: u32,
    // Element offsets of A, B and the output within their buffers.
    a_offset: u32,
    b_offset: u32,
    out_offset: u32,
    padding: u32,
};
@group(0) @binding(0) var<storage, read> lhs: array<f32>;
@group(0) @binding(1) var<storage, read> rhs: array<f32>;
@group(0) @binding(2) var<storage, read_write> output: array<f32>;
@group(0) @binding(3) var<uniform> dims: Dimensions;

// 64x64 output tiles per workgroup of 16x16 invocations, 4x4 values each,
// stepping through k 16 at a time with both input tiles in workgroup memory.
var<workgroup> tile_a: array<f32, 1024>;
var<workgroup> tile_b: array<f32, 1024>;

fn a_at(row: u32, p: u32) -> f32 {
    if (row >= dims.m || p >= dims.k) {
        return 0.0;
    }
    if ((dims.flags & 1u) != 0u) {
        return lhs[dims.a_offset + p * dims.m + row];
    }
    return lhs[dims.a_offset + row * dims.k + p];
}

fn b_at(p: u32, col: u32) -> f32 {
    if (p >= dims.k || col >= dims.n) {
        return 0.0;
    }
    if ((dims.flags & 2u) != 0u) {
        return rhs[dims.b_offset + col * dims.k + p];
    }
    return rhs[dims.b_offset + p * dims.n + col];
}

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let row0 = wg.y * 64u;
    let col0 = wg.x * 64u;
    let tid = lid.y * 16u + lid.x;
    var acc0 = vec4<f32>(0.0);
    var acc1 = vec4<f32>(0.0);
    var acc2 = vec4<f32>(0.0);
    var acc3 = vec4<f32>(0.0);
    for (var k0: u32 = 0u; k0 < dims.k; k0 = k0 + 16u) {
        for (var q: u32 = 0u; q < 4u; q = q + 1u) {
            let e = tid + q * 256u;
            // A tile: 64 rows by 16 k; B tile: 16 k by 64 columns.
            tile_a[(e % 16u) * 64u + e / 16u] = a_at(row0 + e / 16u, k0 + e % 16u);
            tile_b[(e / 64u) * 64u + e % 64u] = b_at(k0 + e / 64u, col0 + e % 64u);
        }
        workgroupBarrier();
        for (var kk: u32 = 0u; kk < 16u; kk = kk + 1u) {
            let ai = kk * 64u + lid.y * 4u;
            let bi = kk * 64u + lid.x * 4u;
            let a = vec4<f32>(tile_a[ai], tile_a[ai + 1u], tile_a[ai + 2u], tile_a[ai + 3u]);
            let b = vec4<f32>(tile_b[bi], tile_b[bi + 1u], tile_b[bi + 2u], tile_b[bi + 3u]);
            acc0 = fma(vec4<f32>(a.x), b, acc0);
            acc1 = fma(vec4<f32>(a.y), b, acc1);
            acc2 = fma(vec4<f32>(a.z), b, acc2);
            acc3 = fma(vec4<f32>(a.w), b, acc3);
        }
        workgroupBarrier();
    }
    let rows = array<vec4<f32>, 4>(acc0, acc1, acc2, acc3);
    for (var i: u32 = 0u; i < 4u; i = i + 1u) {
        let row = row0 + lid.y * 4u + i;
        if (row < dims.m) {
            let v = rows[i];
            for (var j: u32 = 0u; j < 4u; j = j + 1u) {
                let col = col0 + lid.x * 4u + j;
                if (col < dims.n) {
                    output[dims.out_offset + row * dims.n + col] = v[j];
                }
            }
        }
    }
}
"#;

fn unavailable(detail: impl std::fmt::Display) -> AgilangError {
    AgilangError::new(
        ErrorCode::Unsupported,
        format!("Vulkan GPU unavailable: {detail}"),
    )
}
fn failed(detail: impl std::fmt::Display) -> AgilangError {
    AgilangError::new(
        ErrorCode::Internal,
        format!("Vulkan compute failed: {detail}"),
    )
}

fn adapters() -> Vec<wgpu::Adapter> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..Default::default()
    });
    let mut found = instance.enumerate_adapters(wgpu::Backends::VULKAN);
    found.retain(|adapter| {
        let info = adapter.get_info();
        info.backend == wgpu::Backend::Vulkan
            && matches!(
                info.device_type,
                wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
            )
            // A device in software shows whether programs are right, not how
            // fast they are. Tests on machines without a GPU ask for it.
            || info.backend == wgpu::Backend::Vulkan
                && info.device_type == wgpu::DeviceType::Cpu
                && std::env::var_os("AGILANG_SOFTWARE_VULKAN").is_some_and(|v| v == "1")
    });
    // Prefer discrete GPUs over integrated hardware.
    found.sort_by_key(|adapter| adapter.get_info().device_type != wgpu::DeviceType::DiscreteGpu);
    found
}

fn adapter_id(ordinal: usize, info: &wgpu::AdapterInfo) -> String {
    format!("vulkan:{:04x}:{:04x}:{ordinal}", info.vendor, info.device)
}

// Downlevel defaults, raised to what the adapter offers for storage buffers per
// shader stage (up to 8, for the block kernels) and for buffer sizes.
fn requested_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    let offered = adapter.limits();
    let base = wgpu::Limits::downlevel_defaults();
    wgpu::Limits {
        max_storage_buffers_per_shader_stage: offered
            .max_storage_buffers_per_shader_stage
            .clamp(base.max_storage_buffers_per_shader_stage, 8),
        max_storage_buffer_binding_size: offered
            .max_storage_buffer_binding_size
            .max(base.max_storage_buffer_binding_size),
        max_buffer_size: offered.max_buffer_size.max(base.max_buffer_size),
        ..base
    }
}

fn open_device(adapter: &wgpu::Adapter) -> RuntimeResult<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("AGILANG Vulkan compute"),
            required_features: wgpu::Features::empty(),
            required_limits: requested_limits(adapter),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .map_err(unavailable)
}

pub(super) fn discover() -> Vec<DeviceInfo> {
    adapters()
        .into_iter()
        .enumerate()
        .map(|(ordinal, adapter)| {
            let info = adapter.get_info();
            let result = open_device(&adapter);
            DeviceInfo {
                id: adapter_id(ordinal, &info),
                kind: DeviceKind::Vulkan,
                name: info.name,
                available: result.is_ok(),
                native: true,
                // wgpu's adapter limits do not reliably expose physical VRAM.
                memory_bytes: None,
                features: vec!["compute-f32".into(), "matmul-f32".into()],
                reason_unavailable: result.err().map(|e| e.message),
            }
        })
        .collect()
}

fn as_bytes(values: &[f32]) -> RuntimeResult<Vec<u8>> {
    let bytes = values
        .len()
        .checked_mul(4)
        .ok_or_else(|| unavailable("input byte size overflow"))?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(bytes)
        .map_err(|e| failed(format!("input allocation failed: {e}")))?;
    for value in values {
        output.extend_from_slice(&value.to_le_bytes());
    }
    Ok(output)
}

// Each adapter has an independent device, pipeline and most recently used shape.
// The pool lock prevents callers from overwriting pending GPU buffers.
struct Buffers {
    dims: [u32; 4],
    a: wgpu::Buffer,
    b: wgpu::Buffer,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    group: wgpu::BindGroup,
}

struct Context {
    device: wgpu::Device,
    queue: wgpu::Queue,
    bindings: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    buffers: Option<Buffers>,
    // Device tensors created on this adapter, by handle. They are dropped with the context.
    tensors: std::collections::HashMap<u64, DeviceTensor>,
    // Dimensions for device-tensor matmuls; rewritten before each submission.
    tensor_dims: Option<wgpu::Buffer>,
    // Elementwise kernels, built on first use.
    kernels: std::collections::HashMap<KernelKind, Kernel>,
    // Submissions not yet known to be finished, oldest first (see submit_bounded).
    in_flight: std::collections::VecDeque<wgpu::SubmissionIndex>,
    // Kernel dispatches recorded but not yet submitted (see run_dispatch).
    batch: Option<wgpu::CommandEncoder>,
    // Dispatches in `batch`; each owns slot `batch_len` of `ring`.
    batch_len: u64,
    // One uniform slot per batched dispatch, BATCH_SLOTS of RING_SLOT bytes.
    ring: Option<wgpu::Buffer>,
    // Host copy of the ring slots used by `batch`, uploaded by flush_batch.
    ring_data: Vec<u8>,
    // Submitted batches not yet known to be finished, oldest first.
    batches: std::collections::VecDeque<wgpu::SubmissionIndex>,
}

fn init(adapter: &wgpu::Adapter) -> RuntimeResult<Context> {
    let (device, queue) = open_device(adapter)?;
    let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("AGILANG Vulkan matmul bindings"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("AGILANG Vulkan f32 matmul WGSL"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("AGILANG Vulkan pipeline layout"),
        bind_group_layouts: &[&bindings],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("AGILANG Vulkan matmul"),
        layout: Some(&layout),
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    Ok(Context {
        device,
        queue,
        bindings,
        pipeline,
        buffers: None,
        tensors: std::collections::HashMap::new(),
        tensor_dims: None,
        kernels: std::collections::HashMap::new(),
        in_flight: std::collections::VecDeque::new(),
        batch: None,
        batch_len: 0,
        ring: None,
        ring_data: Vec::new(),
        batches: std::collections::VecDeque::new(),
    })
}

struct CachedAdapter {
    id: String,
    adapter: wgpu::Adapter,
    ctx: Option<Context>,
}

type AdapterPool = Option<Vec<CachedAdapter>>;

static GPU_POOL: std::sync::Mutex<AdapterPool> = std::sync::Mutex::new(None);

fn pool() -> RuntimeResult<std::sync::MutexGuard<'static, AdapterPool>> {
    let mut cached = GPU_POOL
        .lock()
        .map_err(|_| failed("GPU pool mutex poisoned"))?;
    if cached.is_none() {
        *cached = Some(
            adapters()
                .into_iter()
                .enumerate()
                .map(|(ordinal, adapter)| CachedAdapter {
                    id: adapter_id(ordinal, &adapter.get_info()),
                    adapter,
                    ctx: None,
                })
                .collect(),
        );
    }
    Ok(cached)
}

pub(super) fn matmul(
    lhs: &[f32],
    rhs: &[f32],
    m: usize,
    k: usize,
    n: usize,
    nvidia_only: bool,
) -> RuntimeResult<Vec<f32>> {
    let mut cached = pool()?;
    for card in cached.as_mut().ok_or_else(|| failed("missing GPU pool"))? {
        if nvidia_only && card.adapter.get_info().vendor != NVIDIA_VENDOR {
            continue;
        }
        if card.ctx.is_none() {
            card.ctx = init(&card.adapter).ok();
        }
        if let Some(ctx) = &mut card.ctx {
            let result = run_matmul(ctx, lhs, rhs, m, k, n);
            if result.is_err() {
                card.ctx = None;
            }
            return result;
        }
    }
    Err(unavailable(
        "no hardware Vulkan adapter with a working compute device",
    ))
}

#[derive(Debug)]
pub(super) struct ShardReport {
    pub(super) device_id: String,
    pub(super) vendor: u32,
    pub(super) rows: std::ops::Range<usize>,
}

fn row_capacity(ctx: &Context, k: usize, n: usize) -> usize {
    let limits = ctx.device.limits();
    let max_bytes = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    let elements = (max_bytes / 4).min(u64::from(u32::MAX)) as usize;
    let grid = (u64::from(limits.max_compute_workgroups_per_dimension) * 8)
        .min(u64::from(u32::MAX - 7)) as usize;
    if k == 0 || n == 0 || n > grid || k > elements / n {
        return 0;
    }
    (elements / k).min(elements / n).min(grid)
}

pub(super) fn matmul_multi(
    lhs: &[f32],
    rhs: &[f32],
    m: usize,
    k: usize,
    n: usize,
    nvidia_only: bool,
) -> RuntimeResult<(Vec<f32>, Vec<ShardReport>)> {
    let mut cached = pool()?;
    let cards = cached.as_mut().ok_or_else(|| failed("missing GPU pool"))?;
    let mut selected = Vec::new();
    let mut capacities = Vec::new();
    for card in cards.iter_mut() {
        let info = card.adapter.get_info();
        if nvidia_only && info.vendor != NVIDIA_VENDOR {
            continue;
        }
        if card.ctx.is_none() {
            card.ctx = init(&card.adapter).ok();
        }
        if let Some(ctx) = &mut card.ctx {
            let capacity = row_capacity(ctx, k, n);
            if capacity > 0 {
                selected.push((card.id.clone(), info.vendor, ctx));
                capacities.push(capacity);
            }
        }
    }
    if selected.len() < 2 {
        return Err(unavailable(if nvidia_only {
            "strict NVIDIA multi-GPU matmul requires at least two usable NVIDIA Vulkan GPUs"
        } else {
            "strict multi-GPU matmul requires at least two usable Vulkan GPUs"
        }));
    }
    let shards = plan_rows(m, &capacities)?;
    let mut output = Vec::new();
    output.try_reserve_exact(m * n).map_err(failed)?;
    let mut reports = Vec::with_capacity(shards.len());

    // Start one independent submission/readback worker per physical adapter.
    // Join every worker before returning any results, in original row order.
    let results = std::thread::scope(|scope| {
        let mut pending = Vec::new();
        for ((id, vendor, ctx), rows) in selected.into_iter().zip(shards) {
            let input = &lhs[rows.start * k..rows.end * k];
            let count = rows.len();
            reports.push(ShardReport {
                device_id: id,
                vendor,
                rows,
            });
            pending.push(
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || run_matmul(ctx, input, rhs, count, k, n))
                    .map_err(failed),
            );
        }
        pending
            .into_iter()
            .map(|job| match job {
                Ok(thread) => thread.join().map_err(|_| failed("GPU worker panicked"))?,
                Err(error) => Err(error),
            })
            .collect::<Vec<_>>()
    });
    for result in results {
        match result {
            Ok(values) => output.extend(values),
            Err(error) => {
                // Reset cached contexts after a failed submission/readback.
                for card in cards.iter_mut() {
                    card.ctx = None;
                }
                return Err(error);
            }
        }
    }
    if std::env::var("AGILANG_TRACE_MULTI_GPU").ok().as_deref() == Some("1") {
        for report in &reports {
            eprintln!(
                "AGILANG multi-GPU: {} vendor={:04x} rows={:?}",
                report.device_id, report.vendor, report.rows
            );
        }
    }
    Ok((output, reports))
}

fn run_matmul(
    ctx: &mut Context,
    lhs: &[f32],
    rhs: &[f32],
    m: usize,
    k: usize,
    n: usize,
) -> RuntimeResult<Vec<f32>> {
    let device = &ctx.device;
    let queue = &ctx.queue;
    let limits = device.limits();

    let m32 = u32::try_from(m).map_err(|_| unavailable("matrix dimension exceeds u32"))?;
    let k32 = u32::try_from(k).map_err(|_| unavailable("matrix dimension exceeds u32"))?;
    let n32 = u32::try_from(n).map_err(|_| unavailable("matrix dimension exceeds u32"))?;
    let output_len = m
        .checked_mul(n)
        .and_then(|len| len.checked_mul(4))
        .ok_or_else(|| unavailable("output size overflow"))?;
    let input_bytes = |values: &[f32]| -> RuntimeResult<u64> {
        values
            .len()
            .checked_mul(4)
            .and_then(|len| u64::try_from(len).ok())
            .ok_or_else(|| unavailable("input too large"))
    };
    let bytes_a = input_bytes(lhs)?;
    let bytes_b = input_bytes(rhs)?;
    let bytes_out = u64::try_from(output_len).map_err(|_| unavailable("output too large"))?;
    if [bytes_a, bytes_b, bytes_out].iter().any(|&len| {
        len > u64::from(limits.max_storage_buffer_binding_size) || len > limits.max_buffer_size
    }) {
        return Err(unavailable(
            "matrix exceeds one storage-buffer allocation limit; tiling is not yet implemented",
        ));
    }
    let grid_x = n32
        .checked_add(63)
        .ok_or_else(|| unavailable("column dimension overflow"))?
        / 64;
    let grid_y = m32
        .checked_add(63)
        .ok_or_else(|| unavailable("row dimension overflow"))?
        / 64;
    if grid_x > limits.max_compute_workgroups_per_dimension
        || grid_y > limits.max_compute_workgroups_per_dimension
    {
        return Err(unavailable(
            "compute workgroup dimensions exceed adapter limits",
        ));
    }

    let input_a = as_bytes(lhs)?;
    let input_b = as_bytes(rhs)?;
    let shape = [m32, k32, n32, 0];
    if ctx.buffers.as_ref().map(|b| b.dims) != Some(shape) {
        ctx.buffers = None;
        let a = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("AGILANG matmul A"),
            contents: &input_a,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        let b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("AGILANG matmul B"),
            contents: &input_b,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("AGILANG matmul output"),
            size: bytes_out,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("AGILANG matmul readback"),
            size: bytes_out,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dims = [m32, k32, n32, 0u32];
        // No transposes and zero offsets (see Dimensions in the shader).
        let dimension_bytes: Vec<u8> = dims
            .iter()
            .chain(&[0u32; 4])
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let parameters = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("AGILANG matrix dimensions"),
            contents: &dimension_bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("AGILANG Vulkan matmul resources"),
            layout: &ctx.bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: a.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: b.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: parameters.as_entire_binding(),
                },
            ],
        });
        ctx.buffers = Some(Buffers {
            dims,
            a,
            b,
            output,
            readback,
            group,
        });
    } else if let Some(buffers) = &ctx.buffers {
        queue.write_buffer(&buffers.a, 0, &input_a);
        queue.write_buffer(&buffers.b, 0, &input_b);
    }
    let buffers = ctx.buffers.as_ref().ok_or_else(|| failed("no buffers"))?;
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("AGILANG Vulkan matmul encoder"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("AGILANG matmul dispatch"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&ctx.pipeline);
        pass.set_bind_group(0, &buffers.group, &[]);
        pass.dispatch_workgroups(grid_x, grid_y, 1);
    }
    encoder.copy_buffer_to_buffer(&buffers.output, 0, &buffers.readback, 0, bytes_out);
    queue.submit(Some(encoder.finish()));

    let slice = buffers.readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |status| {
        let _ = sender.send(status);
    });
    device.poll(wgpu::Maintain::Wait);
    // Every earlier submission has finished.
    ctx.in_flight.clear();
    receiver.recv().map_err(failed)?.map_err(failed)?;
    let mapped = slice.get_mapped_range();
    let complete_bytes = mapped.len() - mapped.len() % 4;
    let result = mapped[..complete_bytes]
        .chunks(4)
        .map(|part| f32::from_le_bytes([part[0], part[1], part[2], part[3]]))
        .collect::<Vec<_>>();
    drop(mapped);
    buffers.readback.unmap();
    if result.iter().any(|v| !v.is_finite()) {
        return Err(failed("matrix output contains non-finite values"));
    }
    Ok(result)
}

// Device tensors: f32 buffers that stay on the GPU between calls (handles > 0).
// Writes and matmuls are queued without waiting; a read waits for all earlier work.

pub(super) struct DeviceTensor {
    len: usize,
    buffer: wgpu::Buffer,
    readback: Option<wgpu::Buffer>,
}

static NEXT_TENSOR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// The largest tensor number: 2^53, the last whole number an f64 holds exactly.
pub(crate) const MAX_TENSOR_HANDLE: u64 = 1 << 53;

fn invalid_handle(handle: u64) -> AgilangError {
    AgilangError::new(
        ErrorCode::InvalidHandle,
        format!("device tensor {handle} is unknown, released, on another GPU or lost with a reset GPU context"),
    )
}

fn tensor_bytes(len: usize) -> RuntimeResult<u64> {
    len.checked_mul(4)
        .and_then(|bytes| u64::try_from(bytes).ok())
        .ok_or_else(|| AgilangError::new(ErrorCode::Overflow, "device tensor byte size overflow"))
}

fn check_range(len: usize, offset: usize, count: usize) -> RuntimeResult<()> {
    match offset.checked_add(count) {
        Some(end) if end <= len => Ok(()),
        _ => Err(AgilangError::new(
            ErrorCode::OutOfBounds,
            format!("range {offset}+{count} is outside a device tensor of {len} values"),
        )),
    }
}

fn tensor_cards(cached: &mut AdapterPool) -> RuntimeResult<&mut Vec<CachedAdapter>> {
    cached.as_mut().ok_or_else(|| failed("missing GPU pool"))
}

// New tensors go to the first adapter with a working context, as matmul does.
fn tensor_home(cards: &mut [CachedAdapter], nvidia_only: bool) -> RuntimeResult<&mut Context> {
    for card in cards.iter_mut() {
        if nvidia_only && card.adapter.get_info().vendor != NVIDIA_VENDOR {
            continue;
        }
        if card.ctx.is_none() {
            card.ctx = init(&card.adapter).ok();
        }
        if let Some(ctx) = card.ctx.as_mut() {
            return Ok(ctx);
        }
    }
    Err(unavailable(
        "no hardware Vulkan adapter with a working compute device",
    ))
}

// Without any working GPU the answer is "unavailable" (13) for every handle, as with
// the CPU-only runtime; otherwise an unknown handle is InvalidHandle (2).
fn tensor_owner(cards: &mut [CachedAdapter], handle: u64) -> RuntimeResult<&mut Context> {
    if cards.iter().all(|card| card.ctx.is_none()) {
        tensor_home(cards, false)?;
    }
    cards
        .iter_mut()
        .filter_map(|card| card.ctx.as_mut())
        .find(|ctx| ctx.tensors.contains_key(&handle))
        .ok_or_else(|| invalid_handle(handle))
}

fn scope_error(device: &wgpu::Device) -> Option<wgpu::Error> {
    pollster::block_on(device.pop_error_scope())
}

pub(super) fn tensor_new(len: usize, nvidia_only: bool) -> RuntimeResult<u64> {
    if len == 0 {
        return Err(AgilangError::invalid_argument(
            "device tensor length must be positive",
        ));
    }
    let bytes = tensor_bytes(len)?;
    let mut cached = pool()?;
    let ctx = tensor_home(tensor_cards(&mut cached)?, nvidia_only)?;
    let limits = ctx.device.limits();
    let max = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    if bytes > max {
        return Err(unavailable(format!(
            "device tensor of {len} f32 values exceeds the adapter's {max}-byte storage-buffer limit"
        )));
    }
    ctx.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    ctx.device.push_error_scope(wgpu::ErrorFilter::Validation);
    // wgpu zero-initialises new buffers.
    let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("AGILANG device tensor"),
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let validation = scope_error(&ctx.device);
    let memory = scope_error(&ctx.device);
    if let Some(error) = memory.or(validation) {
        return Err(AgilangError::new(
            ErrorCode::Internal,
            format!("device tensor allocation of {bytes} bytes failed: {error}"),
        ));
    }
    let handle = NEXT_TENSOR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Lists of numbers keep whole numbers exactly only up to 2^53, and a
    // handle must survive being kept in one (AGMEM-016I): stop there.
    if handle > MAX_TENSOR_HANDLE {
        return Err(AgilangError::new(
            ErrorCode::Internal,
            "device tensor numbers are used up (2^53 tensors were made)",
        ));
    }
    ctx.tensors.insert(
        handle,
        DeviceTensor {
            len,
            buffer,
            readback: None,
        },
    );
    Ok(handle)
}

/// Most device submissions left pending before the next one waits for the
/// oldest. Each pending submission holds its command buffer, bind group and
/// staged uniform data in host memory; a training step queues about 1,500
/// kernels, and without a bound all of them stayed pending until the step's
/// first read (G-57: about 870 MiB of resident memory on an 81M model). Waiting
/// for the oldest of 128 leaves the GPU with work queued, so it stays busy.
pub(super) const MAX_IN_FLIGHT: usize = 128;

fn bound_in_flight(
    device: &wgpu::Device,
    in_flight: &mut std::collections::VecDeque<wgpu::SubmissionIndex>,
    index: wgpu::SubmissionIndex,
) {
    in_flight.push_back(index);
    if in_flight.len() > MAX_IN_FLIGHT {
        if let Some(oldest) = in_flight.pop_front() {
            device.poll(wgpu::Maintain::WaitForSubmissionIndex(oldest));
        }
    }
}

fn submit_bounded(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    in_flight: &mut std::collections::VecDeque<wgpu::SubmissionIndex>,
    commands: wgpu::CommandBuffer,
) {
    let index = queue.submit(Some(commands));
    bound_in_flight(device, in_flight, index);
}

/// Kernel dispatches recorded into one command buffer before it is submitted.
/// Submitting every kernel on its own paid the driver's submission cost once
/// per kernel: about 480 times per token when decoding Qwen3-1.7B. Batching
/// pays it once per batch instead.
pub(super) const BATCH_SLOTS: u64 = 1024;

/// Bytes reserved per dispatch in the uniform ring: every kernel's uniform
/// block fits, and 256 meets the uniform offset alignment of every adapter.
const RING_SLOT: u64 = 256;

/// Dispatches per submitted batch: AGILANG_GPU_BATCH (1 to BATCH_SLOTS),
/// default DEFAULT_BATCH. Smaller batches let the GPU start while the host is
/// still recording; larger ones pay the submission cost less often.
pub(super) fn batch_limit() -> u64 {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("AGILANG_GPU_BATCH")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_BATCH)
            .clamp(1, BATCH_SLOTS)
    })
}

// Measured on Qwen3-1.7B decoding (Quadro T1000, 128 tokens): 1024 gave 10.8
// tok/s, 64 gave 12.6 and 16 gave 12.1.
const DEFAULT_BATCH: u64 = 64;

/// Submitted batches left pending before the next one waits for the oldest.
const MAX_BATCHES: usize = 3;

/// Submits the dispatches recorded so far. Called before anything that must
/// observe or order against them: host writes and reads, releases, the other
/// submission paths, sync, and a full batch.
fn flush_batch(ctx: &mut Context) {
    let Some(encoder) = ctx.batch.take() else {
        return;
    };
    ctx.batch_len = 0;
    if let Some(ring) = &ctx.ring {
        ctx.queue.write_buffer(ring, 0, &ctx.ring_data);
    }
    ctx.ring_data.clear();
    let index = ctx.queue.submit(Some(encoder.finish()));
    // A pending batch holds up to BATCH_SLOTS bind groups; keep at most
    // MAX_BATCHES of them queued so host memory stays bounded (G-57).
    ctx.batches.push_back(index.clone());
    if ctx.batches.len() > MAX_BATCHES {
        if let Some(oldest) = ctx.batches.pop_front() {
            ctx.device
                .poll(wgpu::Maintain::WaitForSubmissionIndex(oldest));
        }
    }
    bound_in_flight(&ctx.device, &mut ctx.in_flight, index);
}

/// Dispatches recorded but not yet submitted, for tests.
#[cfg(test)]
pub(super) fn batched_dispatches(handle: u64) -> RuntimeResult<u64> {
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, handle)?;
    Ok(ctx.batch_len)
}

/// Opt-in kernel profiler, AGILANG_GPU_PROFILE=N (N > 0): every dispatch is
/// submitted and waited for on its own, its wall time (submission plus GPU
/// work) is added to its kernel's total, and the totals go to stderr after
/// every N device reads. It disables batching, so it is for measuring only.
fn profile_every() -> u64 {
    static EVERY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| {
        std::env::var("AGILANG_GPU_PROFILE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    })
}

// (label, calls, nanoseconds) per kernel, plus the number of device reads.
type ProfileRows = (Vec<(&'static str, u64, u128)>, u64);
static PROFILE: std::sync::Mutex<ProfileRows> = std::sync::Mutex::new((Vec::new(), 0));

fn profile_add(label: &'static str, ns: u128) {
    let Ok(mut p) = PROFILE.lock() else { return };
    if let Some(row) = p.0.iter_mut().find(|r| r.0 == label) {
        row.1 += 1;
        row.2 += ns;
    } else {
        p.0.push((label, 1, ns));
    }
}

fn profile_report() {
    let Ok(mut p) = PROFILE.lock() else { return };
    p.1 += 1;
    if p.1 % profile_every() != 0 {
        return;
    }
    let mut rows = p.0.clone();
    rows.sort_by_key(|r| std::cmp::Reverse(r.2));
    let total: u128 = rows.iter().map(|r| r.2).sum();
    eprintln!(
        "gpu profile after {} reads: {:.1} ms in all",
        p.1,
        total as f64 / 1e6
    );
    for (label, calls, ns) in rows {
        eprintln!(
            "  {:>9.1} ms {:>5.1}% {:>8} calls  {label}",
            ns as f64 / 1e6,
            ns as f64 * 100.0 / total.max(1) as f64,
            calls
        );
    }
}
/// Submissions currently pending, for tests.
#[cfg(test)]
pub(super) fn pending_submissions(handle: u64) -> RuntimeResult<usize> {
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, handle)?;
    Ok(ctx.in_flight.len())
}

pub(super) fn tensor_write(handle: u64, offset: usize, values: &[f32]) -> RuntimeResult<()> {
    if values.iter().any(|v| !v.is_finite()) {
        return Err(AgilangError::invalid_argument(
            "device tensor values must be finite f32",
        ));
    }
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, handle)?;
    // A staged write runs before the next submission, so recorded kernels
    // must go first or they would see the new values.
    flush_batch(ctx);
    let tensor = ctx
        .tensors
        .get(&handle)
        .ok_or_else(|| invalid_handle(handle))?;
    check_range(tensor.len, offset, values.len())?;
    if values.is_empty() {
        return Ok(());
    }
    let bytes = as_bytes(values)?;
    ctx.queue
        .write_buffer(&tensor.buffer, tensor_bytes(offset)?, &bytes);
    // Flush the staged write now so repeated writes do not pile up host memory.
    let index = ctx.queue.submit(std::iter::empty());
    bound_in_flight(&ctx.device, &mut ctx.in_flight, index);
    Ok(())
}

/// Largest readback buffer a device tensor keeps between reads (4 MiB).
const READBACK_KEEP_BYTES: u64 = 4 << 20;

fn readback_buffer(device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("AGILANG device tensor readback"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Bytes of the readback buffer a tensor keeps (0 when none), for tests.
#[cfg(test)]
pub(super) fn tensor_readback_bytes(handle: u64) -> RuntimeResult<u64> {
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, handle)?;
    let tensor = ctx
        .tensors
        .get(&handle)
        .ok_or_else(|| invalid_handle(handle))?;
    Ok(tensor.readback.as_ref().map_or(0, |buffer| buffer.size()))
}

pub(super) fn tensor_read(handle: u64, offset: usize, count: usize) -> RuntimeResult<Vec<f32>> {
    if profile_every() == 0 {
        return tensor_read_now(handle, offset, count);
    }
    let start = std::time::Instant::now();
    let values = tensor_read_now(handle, offset, count);
    profile_add("host read", start.elapsed().as_nanos());
    profile_report();
    values
}

fn tensor_read_now(handle: u64, offset: usize, count: usize) -> RuntimeResult<Vec<f32>> {
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, handle)?;
    flush_batch(ctx);
    let Context {
        device,
        queue,
        tensors,
        in_flight,
        batches,
        ..
    } = ctx;
    let tensor = tensors
        .get_mut(&handle)
        .ok_or_else(|| invalid_handle(handle))?;
    check_range(tensor.len, offset, count)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = tensor_bytes(count)?;
    // Small reads (losses, partial sums, checkpoint chunks) reuse a buffer sized
    // to the largest such read; larger ones use a buffer freed on return, so a
    // read never leaves a host-side copy of a whole large tensor behind.
    let keep = bytes <= READBACK_KEEP_BYTES;
    let too_small = tensor
        .readback
        .as_ref()
        .map_or(true, |buffer| buffer.size() < bytes);
    if keep && too_small {
        tensor.readback = Some(readback_buffer(device, bytes));
    }
    let temporary;
    let readback = if keep {
        tensor
            .readback
            .as_ref()
            .ok_or_else(|| failed("no readback buffer"))?
    } else {
        temporary = readback_buffer(device, bytes);
        &temporary
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("AGILANG device tensor read"),
    });
    encoder.copy_buffer_to_buffer(&tensor.buffer, tensor_bytes(offset)?, readback, 0, bytes);
    queue.submit(Some(encoder.finish()));
    let slice = readback.slice(..bytes);
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |status| {
        let _ = sender.send(status);
    });
    device.poll(wgpu::Maintain::Wait);
    // Every earlier submission has finished.
    in_flight.clear();
    batches.clear();
    receiver.recv().map_err(failed)?.map_err(failed)?;
    let mapped = slice.get_mapped_range();
    let values = mapped
        .chunks_exact(4)
        .map(|part| f32::from_le_bytes([part[0], part[1], part[2], part[3]]))
        .collect::<Vec<_>>();
    drop(mapped);
    readback.unmap();
    if values.iter().any(|v| !v.is_finite()) {
        return Err(AgilangError::new(
            ErrorCode::Overflow,
            "device tensor holds non-finite values",
        ));
    }
    Ok(values)
}

/// out[m,n] = op(A)·op(B), each matrix starting at an element offset in its tensor.
/// flags bit 0: A is stored [k,m]; bit 1: B is stored [n,k].
#[allow(clippy::too_many_arguments)]
pub(super) fn tensor_matmul(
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
    if flags > 3 {
        return Err(AgilangError::invalid_argument(
            "device matmul flags must be 0 to 3 (bit 0 transposes A, bit 1 transposes B)",
        ));
    }
    if m == 0 || k == 0 || n == 0 {
        return Err(AgilangError::invalid_argument(
            "matrix dimensions must be nonzero",
        ));
    }
    if out == a || out == b {
        return Err(AgilangError::invalid_argument(
            "device matmul output must be a different tensor from both inputs",
        ));
    }
    let size = |rows: usize, cols: usize| {
        rows.checked_mul(cols)
            .ok_or_else(|| AgilangError::new(ErrorCode::Overflow, "matrix size overflow"))
    };
    let (need_a, need_b, need_out) = (size(m, k)?, size(k, n)?, size(m, n)?);
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, out)?;
    flush_batch(ctx);
    let len_of = |handle: u64| {
        ctx.tensors
            .get(&handle)
            .map(|tensor| tensor.len)
            .ok_or_else(|| invalid_handle(handle))
    };
    for (handle, offset, need, name) in [
        (a, a_offset, need_a, "A"),
        (b, b_offset, need_b, "B"),
        (out, out_offset, need_out, "output"),
    ] {
        let len = len_of(handle)?;
        if offset.checked_add(need).map_or(true, |end| end > len) {
            return Err(AgilangError::new(
                ErrorCode::OutOfBounds,
                format!("device tensor {name} holds {len} values; the matmul needs {need} from offset {offset}"),
            ));
        }
    }
    let to_u32 = |value: usize| {
        u32::try_from(value).map_err(|_| unavailable("matrix dimension exceeds u32"))
    };
    let dims = [
        to_u32(m)?,
        to_u32(k)?,
        to_u32(n)?,
        flags,
        to_u32(a_offset)?,
        to_u32(b_offset)?,
        to_u32(out_offset)?,
        0,
    ];
    let limits = ctx.device.limits();
    let grid_x = dims[2].div_ceil(64);
    let grid_y = dims[0].div_ceil(64);
    if grid_x > limits.max_compute_workgroups_per_dimension
        || grid_y > limits.max_compute_workgroups_per_dimension
    {
        return Err(unavailable(
            "compute workgroup dimensions exceed adapter limits",
        ));
    }
    let Context {
        device,
        queue,
        bindings,
        pipeline,
        tensors,
        tensor_dims,
        in_flight,
        ..
    } = ctx;
    let dims_buffer = tensor_dims.get_or_insert_with(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("AGILANG device matmul dimensions"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    });
    let dimension_bytes: Vec<u8> = dims.iter().flat_map(|x| x.to_le_bytes()).collect();
    // Staged writes run before the next submission and after every earlier one.
    queue.write_buffer(dims_buffer, 0, &dimension_bytes);
    let buffer = |handle: u64| {
        tensors
            .get(&handle)
            .map(|t| &t.buffer)
            .ok_or_else(|| invalid_handle(handle))
    };
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("AGILANG device matmul resources"),
        layout: bindings,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer(a)?.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: buffer(b)?.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: buffer(out)?.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: dims_buffer.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("AGILANG device matmul encoder"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("AGILANG device matmul dispatch"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(grid_x, grid_y, 1);
    }
    submit_bounded(device, queue, in_flight, encoder.finish());
    Ok(())
}

// ---------- Elementwise kernels on device tensors (fill, axpy, AdamW) ----------
// Each runs one invocation per value, 256 per workgroup, on a 2-D grid when the
// count needs more workgroups than one dimension allows. Like matmuls they are
// queued without waiting; their uniforms are rewritten before each submission.

const FILL_SHADER: &str = r#"
struct Params { offset: u32, count: u32, row: u32, pad: u32, value: f32, p1: f32, p2: f32, p3: f32 };
@group(0) @binding(0) var<storage, read_write> y: array<f32>;
@group(0) @binding(1) var<uniform> p: Params;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.row;
    if (i >= p.count) {
        return;
    }
    y[p.offset + i] = p.value;
}
"#;

const AXPY_SHADER: &str = r#"
struct Params { y_offset: u32, x_offset: u32, count: u32, row: u32, alpha: f32, p1: f32, p2: f32, p3: f32 };
@group(0) @binding(0) var<storage, read_write> y: array<f32>;
@group(0) @binding(1) var<storage, read> x: array<f32>;
@group(0) @binding(2) var<uniform> p: Params;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.row;
    if (i >= p.count) {
        return;
    }
    y[p.y_offset + i] = y[p.y_offset + i] + p.alpha * x[p.x_offset + i];
}
"#;

// Decoupled weight decay (AdamW), then the bias-corrected Adam step. With
// weight_decay = 0 this is plain Adam in the order m, v, then the parameter.
const ADAMW_SHADER: &str = r#"
struct Params {
    offset: u32, count: u32, row: u32, pad: u32,
    lr: f32, beta1: f32, beta2: f32, eps: f32,
    weight_decay: f32, c1: f32, c2: f32, p1: f32,
};
@group(0) @binding(0) var<storage, read_write> params: array<f32>;
@group(0) @binding(1) var<storage, read> grads: array<f32>;
@group(0) @binding(2) var<storage, read_write> m: array<f32>;
@group(0) @binding(3) var<storage, read_write> v: array<f32>;
@group(0) @binding(4) var<uniform> p: Params;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.row;
    if (i >= p.count) {
        return;
    }
    let j = p.offset + i;
    let g = grads[j];
    let mj = p.beta1 * m[j] + (1.0 - p.beta1) * g;
    let vj = p.beta2 * v[j] + (1.0 - p.beta2) * g * g;
    m[j] = mj;
    v[j] = vj;
    var w = params[j];
    w = w - p.lr * p.weight_decay * w;
    w = w - p.lr * (mj / p.c1) / (sqrt(vj / p.c2) + p.eps);
    params[j] = w;
}
"#;

struct Kernel {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    label: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum KernelKind {
    Fill,
    Axpy,
    AdamW,
    // Transformer block kernels (vulkan/block.rs), by id.
    Block(u8),
}

// Storage bindings (read_only flag each) followed by one uniform binding.
fn make_kernel(device: &wgpu::Device, kind: KernelKind) -> Kernel {
    let (source, storage, uniform_bytes, label): (String, &[bool], u64, &'static str) = match kind {
        KernelKind::Fill => (FILL_SHADER.into(), &[false], 32, "AGILANG fill"),
        KernelKind::Axpy => (AXPY_SHADER.into(), &[false, true], 32, "AGILANG axpy"),
        KernelKind::AdamW => (
            ADAMW_SHADER.into(),
            &[false, true, false, false],
            48,
            "AGILANG AdamW",
        ),
        KernelKind::Block(id) => block::spec(id),
    };
    let mut entries: Vec<wgpu::BindGroupLayoutEntry> = storage
        .iter()
        .enumerate()
        .map(|(binding, &read_only)| wgpu::BindGroupLayoutEntry {
            binding: binding as u32,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        })
        .collect();
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: storage.len() as u32,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[&layout],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    // Uniform blocks live in the batch ring (run_dispatch), one slot each.
    debug_assert!(
        uniform_bytes <= RING_SLOT,
        "{label} uniform exceeds a ring slot"
    );
    Kernel {
        layout,
        pipeline,
        label,
    }
}

// Workgroup grid for `count` values: (x groups, y groups, values per grid row).
fn element_grid(ctx: &Context, count: usize) -> RuntimeResult<(u32, u32, u32)> {
    let max = ctx
        .device
        .limits()
        .max_compute_workgroups_per_dimension
        .max(1);
    let groups =
        u32::try_from(count.div_ceil(256)).map_err(|_| unavailable("element count exceeds u32"))?;
    let x = groups.min(max);
    let y = groups.div_ceil(x);
    if y > max {
        return Err(unavailable(
            "element count exceeds the adapter's dispatch limits",
        ));
    }
    let row = x
        .checked_mul(256)
        .ok_or_else(|| unavailable("element grid overflow"))?;
    Ok((x, y, row))
}

// The context holding every handle; all must live on the same GPU.
fn tensors_owner<'a>(
    cards: &'a mut [CachedAdapter],
    handles: &[u64],
) -> RuntimeResult<&'a mut Context> {
    let ctx = tensor_owner(cards, handles[0])?;
    for &handle in &handles[1..] {
        if !ctx.tensors.contains_key(&handle) {
            return Err(invalid_handle(handle));
        }
    }
    Ok(ctx)
}

fn check_distinct(handles: &[u64]) -> RuntimeResult<()> {
    for (i, a) in handles.iter().enumerate() {
        if handles[i + 1..].contains(a) {
            return Err(AgilangError::invalid_argument(
                "elementwise kernels need a different tensor in every position",
            ));
        }
    }
    Ok(())
}

fn as_u32(value: usize) -> RuntimeResult<u32> {
    u32::try_from(value).map_err(|_| unavailable("tensor offset or count exceeds u32"))
}

fn words(values: &[[u8; 4]]) -> Vec<u8> {
    values.iter().flatten().copied().collect()
}

// Queues one elementwise dispatch over `count` values with the given buffers.
fn run_elementwise(
    ctx: &mut Context,
    kind: KernelKind,
    handles: &[u64],
    count: usize,
    uniform: impl FnOnce(u32) -> Vec<u8>,
) -> RuntimeResult<()> {
    let (gx, gy, row) = element_grid(ctx, count)?;
    let bytes = uniform(row);
    run_dispatch(ctx, kind, handles, (gx, gy), &bytes)
}

// Queues one dispatch of a cached kernel over a (x, y) workgroup grid; the
// storage bindings follow `handles` in order, then the uniform `bytes`.
fn run_dispatch(
    ctx: &mut Context,
    kind: KernelKind,
    handles: &[u64],
    grid: (u32, u32),
    bytes: &[u8],
) -> RuntimeResult<()> {
    let (gx, gy) = grid;
    if bytes.len() as u64 > RING_SLOT {
        return Err(failed("kernel uniform block exceeds its ring slot"));
    }
    if ctx.batch_len >= batch_limit() {
        flush_batch(ctx);
    }
    let Context {
        device,
        tensors,
        kernels,
        batch,
        batch_len,
        ring,
        ring_data,
        ..
    } = ctx;
    let kernel = kernels
        .entry(kind)
        .or_insert_with(|| make_kernel(device, kind));
    let ring = ring.get_or_insert_with(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("AGILANG kernel uniform ring"),
            size: BATCH_SLOTS * RING_SLOT,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    });
    let slot = *batch_len * RING_SLOT;
    let mut entries = Vec::with_capacity(handles.len() + 1);
    for (binding, handle) in handles.iter().enumerate() {
        let tensor = tensors.get(handle).ok_or_else(|| invalid_handle(*handle))?;
        entries.push(wgpu::BindGroupEntry {
            binding: binding as u32,
            resource: tensor.buffer.as_entire_binding(),
        });
    }
    entries.push(wgpu::BindGroupEntry {
        binding: handles.len() as u32,
        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: ring,
            offset: slot,
            size: std::num::NonZeroU64::new(bytes.len() as u64),
        }),
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("AGILANG kernel resources"),
        layout: &kernel.layout,
        entries: &entries,
    });
    // The uniform block goes to this dispatch's ring slot; flush_batch
    // uploads the slots in one write just before it submits the batch.
    let at = slot as usize;
    ring_data.resize(at + RING_SLOT as usize, 0);
    ring_data[at..at + bytes.len()].copy_from_slice(bytes);
    let encoder = batch.get_or_insert_with(|| {
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("AGILANG kernel batch"),
        })
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("AGILANG kernel dispatch"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&kernel.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(gx, gy, 1);
    }
    *batch_len += 1;
    let label = kernel.label;
    if profile_every() > 0 {
        let start = std::time::Instant::now();
        flush_batch(ctx);
        ctx.device.poll(wgpu::Maintain::Wait);
        ctx.batches.clear();
        ctx.in_flight.clear();
        profile_add(label, start.elapsed().as_nanos());
    }
    Ok(())
}

pub(super) fn tensor_fill(
    handle: u64,
    offset: usize,
    count: usize,
    value: f32,
) -> RuntimeResult<()> {
    if !value.is_finite() {
        return Err(AgilangError::invalid_argument(
            "fill value must be finite f32",
        ));
    }
    let mut cached = pool()?;
    let ctx = tensors_owner(tensor_cards(&mut cached)?, &[handle])?;
    check_range(ctx.tensors[&handle].len, offset, count)?;
    if count == 0 {
        return Ok(());
    }
    let (o, c) = (as_u32(offset)?, as_u32(count)?);
    run_elementwise(ctx, KernelKind::Fill, &[handle], count, |row| {
        words(&[
            o.to_le_bytes(),
            c.to_le_bytes(),
            row.to_le_bytes(),
            [0; 4],
            value.to_le_bytes(),
            [0; 4],
            [0; 4],
            [0; 4],
        ])
    })
}

/// y[y_offset ..][..count] += alpha · x[x_offset ..][..count]; y and x must differ.
pub(super) fn tensor_axpy(
    y: u64,
    y_offset: usize,
    x: u64,
    x_offset: usize,
    count: usize,
    alpha: f32,
) -> RuntimeResult<()> {
    if !alpha.is_finite() {
        return Err(AgilangError::invalid_argument(
            "axpy alpha must be finite f32",
        ));
    }
    check_distinct(&[y, x])?;
    let mut cached = pool()?;
    let ctx = tensors_owner(tensor_cards(&mut cached)?, &[y, x])?;
    check_range(ctx.tensors[&y].len, y_offset, count)?;
    check_range(ctx.tensors[&x].len, x_offset, count)?;
    if count == 0 {
        return Ok(());
    }
    let (yo, xo, c) = (as_u32(y_offset)?, as_u32(x_offset)?, as_u32(count)?);
    run_elementwise(ctx, KernelKind::Axpy, &[y, x], count, |row| {
        words(&[
            yo.to_le_bytes(),
            xo.to_le_bytes(),
            c.to_le_bytes(),
            row.to_le_bytes(),
            alpha.to_le_bytes(),
            [0; 4],
            [0; 4],
            [0; 4],
        ])
    })
}

/// One AdamW update of params, m and v at [offset, offset+count) from grads.
pub(super) fn tensor_adamw(
    params: u64,
    grads: u64,
    m: u64,
    v: u64,
    offset: usize,
    count: usize,
    hyper: AdamW,
) -> RuntimeResult<()> {
    let (c1, c2) = hyper.corrections()?;
    let handles = [params, grads, m, v];
    check_distinct(&handles)?;
    let mut cached = pool()?;
    let ctx = tensors_owner(tensor_cards(&mut cached)?, &handles)?;
    for handle in handles {
        check_range(ctx.tensors[&handle].len, offset, count)?;
    }
    if count == 0 {
        return Ok(());
    }
    let (o, c) = (as_u32(offset)?, as_u32(count)?);
    let f = |x: f64| (x as f32).to_le_bytes();
    run_elementwise(ctx, KernelKind::AdamW, &handles, count, |row| {
        words(&[
            o.to_le_bytes(),
            c.to_le_bytes(),
            row.to_le_bytes(),
            [0; 4],
            f(hyper.lr),
            f(hyper.beta1),
            f(hyper.beta2),
            f(hyper.eps),
            f(hyper.weight_decay),
            c1.to_le_bytes(),
            c2.to_le_bytes(),
            [0; 4],
        ])
    })
}

pub(super) fn tensor_release(handle: u64) -> RuntimeResult<()> {
    let mut cached = pool()?;
    let ctx = tensor_owner(tensor_cards(&mut cached)?, handle)?;
    flush_batch(ctx);
    ctx.tensors.remove(&handle);
    Ok(())
}

pub(super) fn tensor_count() -> usize {
    match GPU_POOL.lock() {
        Ok(cached) => cached
            .iter()
            .flatten()
            .filter_map(|card| card.ctx.as_ref())
            .map(|ctx| ctx.tensors.len())
            .sum(),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_multi(nvidia_only: bool) {
        let m = 257;
        let k = 13;
        let n = 17;
        let mut a: Vec<f32> = (0..m * k).map(|i| ((i % 17) as f32) - 8.).collect();
        let b: Vec<f32> = (0..k * n).map(|i| ((i % 13) as f32) - 6.).collect();
        for _ in 0..2 {
            let (actual, reports) = matmul_multi(&a, &b, m, k, n, nvidia_only).unwrap();
            let expected =
                super::super::matmul_f32(&a, &b, m, k, n, super::super::DispatchPolicy::CpuOnly)
                    .unwrap();
            assert_eq!(actual, expected);
            assert!(reports.len() >= 2);
            let mut ids = std::collections::HashSet::new();
            let mut end = 0;
            for report in reports {
                println!("{report:?}");
                assert!(ids.insert(report.device_id));
                if nvidia_only {
                    assert_eq!(report.vendor, NVIDIA_VENDOR);
                }
                assert_eq!(report.rows.start, end);
                assert!(!report.rows.is_empty());
                end = report.rows.end;
            }
            assert_eq!(end, m);
            a[0] += 1.;
        }
    }

    #[test]
    fn hardware_multi_gpu_opt_in() {
        if std::env::var("AGILANG_TEST_MULTI_GPU").ok().as_deref() == Some("1") {
            verify_multi(false);
        }
    }

    #[test]
    fn hardware_nvidia_multi_gpu_opt_in() {
        if std::env::var("AGILANG_TEST_NVIDIA_MULTI_GPU")
            .ok()
            .as_deref()
            == Some("1")
        {
            verify_multi(true);
        }
    }
}
