# AGILANG Native Vulkan Compute — Initial Backend

## Goal

Execute real f32 matrix multiplication on a Vulkan GPU such as the
AMD Radeon RX 6800 XT (16 GB). This is a **first vertical slice**, not yet
full tensor/autograd/LLM GPU acceleration.

The implementation uses the native Vulkan backend of wgpu 23.0.1 to
compile and dispatch a WGSL compute shader. It does not use NVIDIA CUDA
or pretend a CPU is a GPU. Software Vulkan adapters are rejected.

## Windows setup

1. Install current AMD Radeon or NVIDIA drivers with Vulkan support for each card.
2. Install Rust (stable, minimum AGILANG workspace Rust version 1.81)
   and the Visual Studio C++ build tools/MSVC target if needed.
3. From the repository root run:

```powershell
cargo test -p agilang-runtime-accelerator
cargo test -p agilang-runtime-accelerator --features vulkan
$env:AGILANG_TEST_VULKAN = "1"
cargo test -p agilang-runtime-accelerator --features vulkan hardware_gpu_matmul_opt_in -- --nocapture
cargo build -p agilang-runtime-abi --features vulkan --release
```

The first two test commands do not require a GPU. The third invokes the real
GPU test and must fail, rather than fake success, when no physical Vulkan GPU
is available. The Cargo.lock file needs to be updated and committed using a
Rust-equipped development machine when pulling new optional dependencies.

## Hardware verification

First confirmed GPU execution, 2026-10-18, on the reference workstation:

| Item | Value |
| --- | --- |
| GPU | AMD Radeon RX 6800 XT (discrete), Vulkan API 1.4.315 |
| Driver | AMD proprietary 26.8.1 (Windows driver 32.0.21045.5002) |
| OS / toolchain | Windows 11 Pro 10.0.26200, cargo 1.97.1, MSVC 2022 Build Tools |

| Check | Result |
| --- | --- |
| `cargo test -p agilang-runtime-accelerator --features vulkan` | 4 passed |
| `AGILANG_TEST_VULKAN=1` strict `hardware_gpu_matmul_opt_in` | passed (`RequireAccelerator`, no CPU fallback) |
| `cargo build -p agilang-runtime-abi --features vulkan --release` | built |
| `examples/vulkan_matmul_smoke.c` via MSVC + release DLL, policy `2` | `58 64 139 154` — GPU verification PASSED |
| `examples/native/gpu_matmul.agi` compiled by `agilang run`, policy `2` | `58 64 139 154` — `AGILANG GPU matmul: PASSED` |
| Same program linked against a runtime built without `--features vulkan` | fails with `Unsupported: Vulkan backend was not compiled`, exit 13 (no CPU fallback) |

This verifies correctness only; no performance measurement has been made yet.

## Exposed Rust API

```rust
use agilang_runtime_accelerator::{matmul_f32, DispatchPolicy};

let c = matmul_f32(
    &[1., 2., 3., 4., 5., 6.],
    &[7., 8., 9., 10., 11., 12.],
    2, 3, 2,
    DispatchPolicy::RequireAccelerator,
)?;
assert_eq!(c, vec![58., 64., 139., 154.]);
```

## C ABI

`agi_accelerator_matmul_f32(left, left_len, right, right_len, m, k, n, policy, out, out_capacity)`

- `0` = CPU only; `1` = prefer Vulkan with CPU fallback;
  `2` = require Vulkan GPU; `3` = require multiple usable hardware Vulkan GPUs;
  `4` = require multiple NVIDIA Vulkan GPUs. Policies 2–4 never fall back to CPU.
- Matrix buffers are row-major, `float` / IEEE 754 f32.
- Output must hold at least `m * n` floats; function returns AGILANG's
  standard status code. Use `agi_runtime_last_error_json` on failure.
- Physical GPU VRAM is not invented from wgpu's allocation limits.

## `.agi` language builtin

Ordinary AGILANG programs call the GPU through the compiler builtin
`gpu_matmul`, with no Rust or C required:

```text
let c: array = gpu_matmul(a, b, m, k, n, policy)
```

- `a` and `b` are numeric lists holding row-major `A[m,k]` and `B[k,n]`;
  the result is a new numeric list holding `C[m,n]`.
- `m`, `k`, `n` and `policy` must be integers. A literal policy outside
  `0..=4` is a compile-time error.
- **Precision:** AGILANG lists hold f64. Inputs are narrowed to f32 for
  the device and the result is widened back to f64, so values carry f32
  precision (about 7 significant digits).
- **Errors:** there is no recoverable error path yet. If the runtime
  rejects the call (no Vulkan GPU under policies `2`–`4`, dimensions that do not
  match the list lengths, buffers beyond device limits), the program prints
  `gpu_matmul failed: <runtime error JSON>` to stderr and exits with the
  runtime status code.
- The C helper is only emitted for programs that call `gpu_matmul`, so
  other programs still link against runtime libraries built before it existed.

Run the example on a Vulkan GPU from the repository root:

```powershell
cargo build --release -p agilang-runtime-abi --features vulkan
cargo build --release -p agilang-native-cli
$env:AGILANG_RUNTIME_LIB = (Resolve-Path target\release\agilang_runtime_abi.lib).Path
.\target\release\agilang.exe run examples\native\gpu_matmul.agi
```

On Windows, wgpu always builds its WGL/OpenGL fallback alongside Vulkan, so
the AGILANG linker passes `user32`, `gdi32`, `opengl32` and `runtimeobject`
when linking compiled programs.

## Device tensors (data kept on the GPU)

`gpu_matmul` uploads both inputs and reads the result back on every call.
Device tensors are f32 buffers that stay on the GPU, so data used by
several multiplies is uploaded once:

```text
let w: i64 = gpu_tensor_new(len)                  # handle > 0, or -status
let s: i64 = gpu_tensor_write(w, dst, xs, src, count)  # xs[src..src+count) -> w[dst..]
let s: i64 = gpu_tensor_matmul(out, out_off, a, a_off, b, b_off, m, k, n, flags)
let ys: array = gpu_tensor_read(out, offset, count)    # empty list on failure
let s: i64 = gpu_tensor_release(w)
gpu_tensor_count()    # live tensors
gpu_tensor_status()   # last status on this thread
```

- **Matmul:** `out[m,n] = op(A)·op(B)`, where A starts at value `a_off` of
  tensor `a`, B at `b_off` of `b` and the result is written from `out_off`
  of `out`, so one tensor can hold many matrices (all of a model's
  parameters, say). Flags bit 0 means A is stored as `[k,m]`, bit 1 means
  B is stored as `[n,k]`, so a backward pass can use a stored weight matrix
  directly as `Wᵀ`. The output tensor must differ from both input tensors.
- **Ordering:** writes and matmuls are queued and return without waiting
  for the GPU. A read waits for all earlier work. Each queued call sees the
  writes made before it and none made after it.
- **Errors return a status code and never exit:** `1` invalid argument
  (non-finite or out-of-range f32 values, bad flags, output aliasing an
  input), `2` unknown or released handle, `4` range outside a tensor,
  `13` no usable Vulkan GPU, `14` a read found non-finite values (f32
  overflow). A program can fall back to the CPU when `gpu_tensor_new`
  returns `-13`.
- **Lifetime:** tensors live until released or the process exits. Handles
  are never reused. If a failed GPU call resets the device context, its
  tensors are lost and their handles report status `2`.
- New tensors start zero-filled, on the first working Vulkan adapter.
- Rust API: `device_tensor_new/write/read/matmul/release/count` in
  `agilang-runtime-accelerator`. C ABI: `agi_gpu_tensor_*` in
  `include/agilang_runtime.h`.

Examples: `examples/native/gpu_tensor_probe.agi` needs a GPU and checks
values, transposes, ordering and refusals. `examples/native/gpu_tensor_status.agi`
passes with or without a GPU. The Rust hardware test is
`AGILANG_TEST_VULKAN=1 cargo test -p agilang-runtime-accelerator --features vulkan hardware_device_tensors_opt_in`.

### Elementwise kernels and AdamW

```text
gpu_tensor_fill(h, off, count, value)                  # h[off..off+count) = value
gpu_tensor_axpy(y, y_off, x, x_off, count, alpha)      # y[..] += alpha·x[..]
gpu_tensor_adamw(p, g, m, v, off, count, step, lr, beta1, beta2, eps, weight_decay)
gpu_tensor_write_strided(h, dst, xs, src, stride, count)  # xs[src], xs[src+stride], ...
gpu_tensor_read_into(h, offset, count, xs, dst)            # into xs[dst..] in place
```

- **AdamW** updates parameters `p` and moments `m`, `v` from gradients `g`, over the same range of four distinct tensors. The order is:
  - `m = β1·m + (1-β1)·g` and `v = β2·v + (1-β2)·g²`
  - decoupled weight decay: `p -= lr·weight_decay·p`
  - then `p -= lr·(m/c1)/(sqrt(v/c2)+eps)`

  The bias corrections `c1 = 1-β1^step` and `c2 = 1-β2^step` are computed in f64. `step` counts from 1, and `weight_decay = 0` gives plain Adam. Values are f32, so optimizer state kept on the GPU is f32.
- **Queued:** all four kernels are queued like matmuls. One invocation handles one value; large counts use a 2-D grid, so a single call can cover more than 65,535 × 256 values.
- **Refusals** return status 1 for:
  - the same tensor in two positions
  - a non-finite or out-of-range f32 scalar
  - `step < 1`, `beta` outside `[0, 1)`, `eps <= 0` or `weight_decay < 0`

  A range outside a tensor returns status 4.
- **`gpu_tensor_read_into`** reads into an existing list in place (for example the parameter part of a training-state list), with no new list and no copy loop. The list is left unchanged on failure.
- **Strided write:** `gpu_tensor_write_strided` gathers one field of every record from a strided list (for example the gradient slot of each tape node) and uploads it with one write.
- **Tests:**
  - `examples/native/gpu_adamw_probe.agi` (needs a GPU)
  - `AGILANG_TEST_VULKAN=1 cargo test -p agilang-runtime-accelerator --features vulkan hardware_elementwise_and_adamw_opt_in`, which checks 5 AdamW steps against an f64 reference to 2e-6

### Transformer block kernels

```text
gpu_tensor_kernel(op, handles, args) -> status
```

One builtin queues the operations a decoder layer needs for training,
without leaving the GPU:
- `handles` is a list of device-tensor handles, all different and on one GPU.
- `args` is a list of numbers: element offsets and sizes as whole numbers, then any op-specific floats.
- Each operation overwrites its outputs, except `dw` in op 5 and `dtable` in op 12, which accumulate (`+=`).
- All values are f32.

| op | name | handles | args |
|---|---|---|---|
| 1 | copy | dst, src | dst_off, src_off, count |
| 2 | scale | x | off, count, alpha |
| 3 | add (`y = a + b`) | y, a, b | y_off, a_off, b_off, count |
| 4 | rmsnorm_forward | x, w, y, rinv | x_off, w_off, y_off, rinv_off, rows, d, eps |
| 5 | rmsnorm_backward | x, w, rinv, dy, dx, dw | x_off, w_off, rinv_off, dy_off, dx_off, dw_off, rows, d |
| 6 | rope | x, table, y | x_off, table_off, y_off, seq, heads, head_dim, sign (1 or -1) |
| 7 | attention_forward | q, k, v, probs, out | q_off, k_off, v_off, probs_off, out_off, seq, heads, kv_heads, head_dim, scale, optional first (only query rows first..seq are computed; for decoding) |
| 8 | attention_backward | q, k, v, probs, dout, ds, dq, dk, dv | nine offsets, seq, heads, kv_heads, head_dim, scale |
| 9 | swiglu_forward | gate, up, y | gate_off, up_off, y_off, count |
| 10 | swiglu_backward | gate, up, dy, dgate, dup | five offsets, count |
| 11 | embed_gather | table, ids, out | table_off, ids_off, out_off, rows, d, vocab |
| 12 | embed_scatter_add | dtable, ids, dy | dtable_off, ids_off, dy_off, rows, d, vocab |
| 13 | cross_entropy | logits, targets, loss, dlogits | four offsets, rows, vocab, grad_scale |
| 14 | sum_squares | x, out | x_off, count, out_off, groups |
| 15 | sync | any tensor | (none) |
| 16 | q8_quantize | src (f32), dst (Q8) | src_off, dst_off (words), rows, k |
| 17 | q8_matmul | x (f32), w (Q8), y (f32) | x_off, w_off (words), y_off, m, k, n |
| 18 | q8_gather | table (Q8), ids, out | table_off (words), ids_off, out_off, rows, d, vocab |
| 19 | argmax | x, out | x_off, count (below 2^24), out_off: out[out_off] = index of the largest value, lowest index on ties |
| 20 | KV pack | x, packed | x_off, packed_off (words), rows, width, format: 4 = Q4 (width a multiple of 32), 16 = FP16, 17 = BF16 (even width) |
| 21 | KV unpack | packed, y | packed_off (words), y_off, rows, width, format |

**8-bit weights (ops 16-18)** keep a matrix resident at 1.125 bytes a weight, for inference with models that do not fit the GPU in f32:
- A Q8 matrix of `rows × k` (`k` a multiple of 32) is stored in an ordinary device tensor used as raw 32-bit words. Each row has `k/32` blocks of 9 words: word 0 holds the block's f32 scale as bits, and words 1–8 hold its 32 signed bytes, little-endian. Value = scale · byte. A matrix takes `rows·(k/32)·9` words, and Q8 offsets count words.
- `q8_quantize` uses scale = max|v|/127 per block and byte = round(v/scale). An all-zero block gets scale 0.
- `q8_matmul` computes `y[i,j] = Σ x[i,k]·W[j,k]`, so `W` is stored `[n,k]` like matmul flags bit 1. It overwrites `y`. With at most 16 rows of `x` (decoding), a matrix-vector kernel computes 8 outputs per 256-thread workgroup, 32 threads each; with more rows, one workgroup computes each output value. The test covers 1, 3, 16, 17 and 20 rows.
- `q8_gather` is `embed_gather` on a Q8 table.
- Tested by `hardware_q8_kernels_match_cpu_reference_opt_in`: odd shapes, nonzero offsets, a zero block and an outlier. The matmul's worst relative error against an f64 product of the dequantized weights is 3.2e-7. Every weight is within half a step of its f32 value, and five planted shader bugs were all caught.

**Submission, decoding and profiling**
- Kernels are recorded into one command buffer and submitted in batches of 64 dispatches by default (`AGILANG_GPU_BATCH`, 1 to 1024; on Qwen3-1.7B decoding 64 gave 12.6 tok/s, 1024 gave 10.8 and 16 gave 12.1, because small batches let the GPU start while the host is still recording). Each dispatch has its own 256-byte uniform slot in a shared ring, uploaded in one write per batch. A batch is submitted before any host write, read, release, device matmul or sync, so results and ordering are as if each kernel were submitted alone. At most 3 submitted batches stay pending. Tested by `hardware_batched_kernels_keep_order_opt_in` and `hardware_pending_submissions_stay_bounded_opt_in`.
- `attention_forward` with the optional `first` argument computes query rows `first..seq` only. Keys and values for all positions must already be in `k` and `v` (a KV cache); rows below `first` in `out` and `probs` are left as they were.
- `argmax` lets greedy decoding read back one value instead of a whole logit vector.
- `AGILANG_GPU_PROFILE=N` submits and waits for every dispatch on its own, adds its wall time to its kernel's total, and prints the totals to stderr after every N device reads. It turns batching off, so it is for finding bottlenecks, not for timing the whole run.

**Layouts**
- Rows are row-major, `[rows, width]`.
- Attention is causal and grouped-query:
  - Head `h` reads key/value head `h / (heads / kv_heads)`.
  - `q` and `out` are `[seq, heads·head_dim]`; `k` and `v` are `[seq, kv_heads·head_dim]`.
  - `probs` (kept for the backward pass) and the scratch `ds` are `[heads, seq, seq]`, zero above the diagonal.
- RoPE rotates pairs `(2i, 2i+1)` of every head by a table filled on the host:
  - `table[(t·head_dim/2 + i)·2]` holds the cosine and `+1` the sine.
  - `sign = -1` applies the backward rotation.
- Token ids and targets are f32 tensors.
  - A negative target masks its row: loss 0, gradient 0.
  - An id or target outside the vocabulary gives NaN, so a bad batch fails loudly.

**Results**
- `cross_entropy` writes the per-row loss (`logsumexp − logit[target]`) and `grad_scale·(softmax − onehot)`.
- `sum_squares` writes one partial sum per workgroup to `out[out_off ..][..groups]`; the host adds them.
- `sync` waits for all queued work, for timing.

**Matmul:** `gpu_tensor_matmul` now uses a tiled kernel:
- 64×64 output tiles, each invocation computing 4×4 values, with 16-wide k steps in workgroup memory.
- The same flags and offsets as before.

**Device limits:** the device is opened with the adapter's own limits for:
- storage buffers per shader stage, up to 8 (the attention backward pass binds 6);
- the largest buffer and binding size.

Everything else stays at downlevel defaults.

**Refusals**
- Status 1 for:
  - an unknown op;
  - the wrong number of handles or arguments;
  - a repeated tensor;
  - a non-integral or negative size;
  - a non-finite float;
  - heads not a multiple of kv_heads;
  - head_dim above 256;
  - an odd head_dim for RoPE.
- Status 4 for any range outside a tensor.
- Status 2 for an unknown handle.

**Tests**
- `AGILANG_TEST_VULKAN=1 cargo test -p agilang-runtime-accelerator --features vulkan block_tests` runs every operation against an f64 CPU reference to 2e-4 relative. The worst error seen on a Quadro T1000 was 4e-7.
  - The shapes are odd sizes with offsets: 37 tokens, 4 heads over 2 kv heads, head_dim 16, and a 3,001-word vocabulary for cross-entropy.
  - The references' own backward passes are checked against finite differences.
  - The tiled matmul is checked in all four layouts.
  - Eight planted kernel bugs were all caught.
- `examples/native/gpu_kernel_probe.agi` needs a GPU.

## Multi-GPU (NVIDIA and other Vulkan devices)

Policies 3 and 4 split the rows of A into nonempty contiguous shards and
replicate B onto each selected GPU. Each selected device runs an independent
compute submission and readback. Results are assembled in row order only
after all devices succeed. No CPU or single-GPU fallback is permitted.
Policy 4 filters by NVIDIA PCI vendor ID `0x10de`; AMD and software
adapters cannot satisfy it. Policy 3 accepts usable physical discrete and
integrated Vulkan adapters, including mixed-vendor systems. The runtime uses
all matching adapters that initialize successfully and can fit B and at least
one row; there must be at least two such adapters and sufficient input rows.
Shards respect each device's buffer and workgroup limits. Device IDs include
an enumeration ordinal to distinguish identical cards; these are not stable
PCI bus IDs across processes. Adapters are enumerated on first GPU dispatch;
restart after changing the hardware/driver configuration.

```text
let result = gpu_matmul(a, b, m, k, n, 4)
```

On Windows, from a developer PowerShell terminal:

```powershell
pwsh scripts/validate-multi-gpu.ps1 -NvidiaOnly
pwsh scripts/validate-multi-gpu.ps1
```

The NVIDIA-only test requires at least two Vulkan-capable NVIDIA cards. It
checks unique device IDs, vendor IDs, complete shard coverage, exact CPU
reference results, changed inputs with a cached shape, and an AGILANG
language probe. Set `AGILANG_TRACE_MULTI_GPU=1` to log participating device
IDs and row ranges after successful dispatch. On Linux, run the same Rust
hardware test with `AGILANG_TEST_NVIDIA_MULTI_GPU=1 cargo test -p
agilang-runtime-accelerator --features vulkan hardware_nvidia_multi_gpu_opt_in
-- --nocapture`. CI builds the GPU examples and runs hardware-independent
tests; physical multi-card acceptance and performance measurement are pending.

This is Vulkan-based multi-GPU f32 matrix multiplication, not CUDA, cuBLAS,
NCCL, unified/pooled VRAM, multi-node execution, or distributed AI-model
training. Matrix B must fit independently on each participating device.

## Known limitations

- f32 tensors, plus 8-bit Q8 weight storage for inference (no Q8 gradients). The tiled matmul is a portable WGSL kernel, not a vendor-tuned one.
- Each participating GPU caches its own context, pipeline and latest matrix shape.
  A multi-GPU call schedules independent workers concurrently, then waits for all.
  Calls are serialized by the process-wide cache lock.
- Buffers larger than device binding limits return an explicit error.
- Device tensors live on one GPU. Attention keeps the full [heads, seq, seq]
  probabilities per layer, so memory grows with the square of the sequence
  (a tiled, recomputing attention is still to come for long contexts).
- CPU tensor operations and autograd currently use f64 and are unaffected.
- CI without Vulkan hardware can only validate compilation and CPU tests;
  GPU runs must be repeated on physical hardware (see Hardware verification).
- No guarantee of speedup until measured on the RX 6800 XT.
