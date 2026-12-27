//! Vulkan-only backend implemented with wgpu's native Vulkan HAL.
//! Deliberately rejects software (CPU) Vulkan adapters.
use agilang_runtime_core::{AgilangError, ErrorCode, RuntimeResult};
use wgpu::util::DeviceExt;

use super::{multi::plan_rows, DeviceInfo, DeviceKind};

const NVIDIA_VENDOR: u32 = 0x10de;

const SHADER: &str = r#"
struct Dimensions {
    m: u32,
    k: u32,
    n: u32,
    padding: u32,
};
@group(0) @binding(0) var<storage, read> lhs: array<f32>;
@group(0) @binding(1) var<storage, read> rhs: array<f32>;
@group(0) @binding(2) var<storage, read_write> output: array<f32>;
@group(0) @binding(3) var<uniform> dims: Dimensions;

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let col = id.x;
    let row = id.y;
    if (row >= dims.m || col >= dims.n) {
        return;
    }
    var total: f32 = 0.0;
    for (var p: u32 = 0u; p < dims.k; p = p + 1u) {
        total = fma(lhs[row * dims.k + p], rhs[p * dims.n + col], total);
    }
    output[row * dims.n + col] = total;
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
    });
    // Prefer discrete GPUs over integrated hardware.
    found.sort_by_key(|adapter| adapter.get_info().device_type != wgpu::DeviceType::DiscreteGpu);
    found
}

fn adapter_id(ordinal: usize, info: &wgpu::AdapterInfo) -> String {
    format!("vulkan:{:04x}:{:04x}:{ordinal}", info.vendor, info.device)
}

fn open_device(adapter: &wgpu::Adapter) -> RuntimeResult<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("AGILANG Vulkan compute"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults(),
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
) -> RuntimeResult<Vec<f32>> {
    let mut cached = pool()?;
    for card in cached.as_mut().ok_or_else(|| failed("missing GPU pool"))? {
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
        .checked_add(7)
        .ok_or_else(|| unavailable("column dimension overflow"))?
        / 8;
    let grid_y = m32
        .checked_add(7)
        .ok_or_else(|| unavailable("row dimension overflow"))?
        / 8;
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
        let dimension_bytes: Vec<u8> = dims.iter().flat_map(|x| x.to_le_bytes()).collect();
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
