# Native training from AGILANG

Use the compiler and runtime ABI from the same revision. See
[autograd_probe.agi](../examples/native/autograd_probe.agi) for a complete
40-step classifier and [decoder_probe.agi](../examples/native/decoder_probe.agi)
for a tiny masked next-token example.

Run the native examples after building the native compiler and runtime.

```sh
agilang run examples/native/autograd_probe.agi
agilang run examples/native/decoder_probe.agi
agilang run examples/native/minibatch_probe.agi
agilang run examples/native/resume_training.agi
```

## Lifetime and errors

Each thread owns a single graph and an independent set of optimizers.
Node constructors and ad_adamw return positive integer handles. Loader and GPU model constructors also return positive handles.
Batch, gather and GPU step calls return counts. Most other calls return zero on success. Every call returns -1 on failure. Check errors before
consuming output. Discard a failed graph with ad_reset. Do not share handles
between threads. Keep parameters in your own arrays.

1. Create a trainable node with ad_variable and one ad_adamw handle per parameter.
2. Build a fresh graph for each step. Array values are copied into the graph.
3. Run ad_backward on a scalar loss. Leaf gradients accumulate across calls.
4. Read gradients or call ad_step with the same parameter array. Do not perform
   another forward pass on stale nodes. For tied weights, reuse the same node.
5. Call ad_reset to release the graph. Optimizer moments survive. Recreate
   parameter nodes from updated arrays for the next step.
6. Call ad_release on each optimizer at the end. Thread exit also drops state.

## Builtins

All handles and axes use i64. Input and output arrays are flat row-major f64.
Use exact nonnegative integers in token arrays and positive integers in shapes.

| Call | Result or effect |
|---|---|
| ad_variable(data, shape, trainable) | Copy data. Use 1 for parameters and 0 for constants |
| ad_add(a,b), ad_sub(a,b), ad_mul(a,b) | Elementwise arithmetic with broadcast gradients |
| ad_matmul(a,b), ad_transpose(a) | Batched products and last-two-axis transpose |
| ad_linear(x,w,b) | x times transposed w plus b. Weights use [output,input] |
| ad_mean(x), ad_mean_last(x) | Global scalar or final-axis mean retaining a singleton dimension |
| ad_relu, ad_sigmoid, ad_tanh, ad_silu, ad_gelu_tanh | Unary activations. GELU uses the tanh approximation |
| ad_exp, ad_log, ad_reciprocal, ad_rsqrt | Unary math. Nonfinite values or derivatives fail |
| ad_softmax(x,axis), ad_log_softmax(x,axis) | Axis normalization. -1 selects the last axis |
| ad_embedding(table,ids) | Gather rows of a 2D table using a constant ID node |
| ad_layer_norm(x), ad_rms_norm(x) | Normalize the final axis with epsilon 1e-5. Apply affine weights separately |
| ad_causal_attention(q,k,v) | Dense scaled dot-product attention with equal sequence lengths and no dropout |
| ad_cross_entropy(x,labels) | Last-axis classes, one flat label per position. Mask -100. All ignored returns -1 |
| ad_read(x,out), ad_grad(x,out) | Copy values or gradients to an exact-length array |
| ad_backward(loss), ad_zero_grad() | Reverse pass or clear stored gradients |
| ad_adamw(x), ad_step(opt,x,data,lr,decay) | Allocate moments or update the matching parameter array |
| ad_reset(), ad_release(opt) | Discard nodes or release one optimizer |

## Layout operations and grouped-query attention

See [layout_probe.agi](../examples/native/layout_probe.agi). All of these
calls return node handles and support reverse differentiation. Axis numbers
start at zero. Negative axes count from the end. Shape and axis lists are
arrays of exact integers stored as f64. Outputs are materialized copies,
so memory use can grow with the number of heads and sequence length.

| Call | Contract |
|---|---|
| ad_reshape(x, shape) | Positive dimensions with the same element count. No inferred dimensions |
| ad_permute(x, axes) | Each axis appears exactly once |
| ad_unsqueeze(x, dim) | Insert a singleton axis |
| ad_squeeze(x, dim) | Remove a singleton axis, retaining native scalar shape [1] |
| ad_narrow(x, dim, start, length) | Nonnegative start and positive contiguous length |
| ad_expand(x, shape) | Broadcast singleton or new leading axes to explicit positive sizes |
| ad_repeat_interleave(x, dim, copies) | Repeat each slice consecutively. Backward sums gradients |
| ad_cat(a, b, dim) | Concatenate two inputs along an existing axis |
| ad_stack(a, b, dim) | Stack two equal-shaped inputs along a new axis |
| ad_gqa(q, k, v) | Causal grouped-query self-attention with equal sequence lengths |

For ad_gqa, arrange q as [batch, query_heads, sequence, width] and k as
[batch, kv_heads, sequence, width]. The first three axes of v must match k.
The query head count must be divisible by the key/value head count. With
eight queries and four key/value heads, query heads 0 and 1 share KV head
0, heads 2 and 3 share KV head 1, and so on. The reference implementation
repeats keys and values before causal attention. It has no KV cache, fused
kernel, custom mask or attention dropout. Layout operations run on the host.
The selected matrix backend still handles the attention products.

## Matrix execution modes

Call `ad_matmul_backend(mode)` on an empty graph. Read the active setting
with `ad_matmul_mode()`. Modes survive ad_reset on the current thread.
A rejected change returns -1 and preserves the current mode.

| Mode | Matrix products during forward and backward |
|---|---|
| 0 | Default CPU f64 |
| 1 | CPU f32 through the accelerator interface |
| 2 | Vulkan f32 required, with no fallback on errors |
| 10 | Single NVIDIA Vulkan f32, including new resident linear models |
| 11 | Strict NVIDIA multi-GPU f32 row sharding for matrix products |
| 12 | Native CUDA and cuBLAS f32 on the current CUDA device |

Modes 2, 10 and 11 need the runtime ABI built with Vulkan and a working driver.
Always check operation results, including backward. On failure discard
the graph and skip the update. A failed reverse pass clears all gradients,
including earlier accumulated gradients. Matrix operands are converted from f64
to f32 for each batch slice, and results return to host f64. Non-matrix
operations, gradient accumulation and AdamW stay on the CPU. Attention
materializes dense score matrices. This path prioritizes correctness.
It can be slower than CPU execution for short or numerous transfers.
Rust tape serialization omits kernel pointers and restores CPU f64.

Run `agilang run examples/native/matmul_backend_probe.agi` to exercise
broadcast products, gradients and backend selection. The probe reports
whether Vulkan ran. For strict hardware acceptance, from the repository
root run the following on a machine with Vulkan support.

```sh
cargo test --release -p agilang-runtime-abi --features vulkan attention_vulkan_512x64 -- --ignored --nocapture
```

Require one passing test. The test fails when no device is available.
It compares a single 512-position, width-64 attention head, mean token
loss and input gradients against CPU f64 at absolute tolerance 1e-6 plus
relative tolerance 1e-4. It does not exercise a full 81M checkpoint.

## Reproducible minibatches

[resume_training.agi](../examples/native/resume_training.agi) learns y = 2x
from shuffled pairs. It replaces the optimizer after step 60 and verifies
the final step count and learned slope after step 120.

Use `ad_loader(rows, batch_size, seed, drop_last)` to create an index sampler.
Use positive dimensions and either 0 or 1 for drop_last. Seed 0 means
sequential access. Positive seeds shuffle without replacement. The exact
sequence is native to AGILANG. Use a new seed per epoch, or reuse a seed
to replay the same order with `ad_rewind(loader, seed)`.

1. Allocate an array of batch_size values. Call `ad_next(loader, ids)` once
   per batch. It returns the valid row count, zero at end or -1 on error.
2. Use the same ids for every input and label array. Call
   `ad_gather(source, ids, row_width, destination)`. The destination length
   must equal batch_size times row_width. The return value is the number
   of valid rows. Gathering stages only the requested rows.
3. Short batches use -1 for unused indices. Gather fills those rows with
   zeroes. Exclude them from the loss. For token loss set their labels
   to -100, since zero is a real class. For fixed-size MSE use drop_last.
4. Call `ad_release(loader)` when finished. Graph resets preserve loaders.

This sampler works on in-memory arrays. It does not provide file streaming,
parallel workers, pinned memory or distributed sampling.

## Training operations and optimizer snapshots

- `ad_div(a,b)` broadcasts inputs. Zero divisors fail if they produce
  nonfinite reciprocals or derivatives.
- `ad_mse(a,b)` computes the mean of all squared broadcast differences.
- `ad_dropout(x,p,seed,train)` applies inverted dropout when train is 1.
  Supply a new seed for each independent mask. A probability of 1 drops
  everything. With train set to 0 or p set to 0 the original handle is
  returned. The same mask is used for the reverse pass.
- `ad_state_save(opt,out)` and `ad_state_load(opt,data)` exchange a flat
  f64 array of exactly 5 + 2N values for a CPU AdamW optimizer with N
  parameters. Fields are version 1, step, beta1, beta2, epsilon, N first
  moments and N second moments. Invalid input leaves the optimizer intact.
  Save weights, row order, current batch, seeds and schedule separately.
  This is a native array format, not a PyTorch checkpoint file.

## Persistent Vulkan linear regression

`ad_gpu_linear(x, weights, targets, rows)` creates a device model for one
fixed batch. Arrays are flattened in row-major order. Shapes are [rows,in],
[out,in] and [rows,out]. There is no bias. Creation uploads the arrays
and a scaled copy of x, allocates residuals, gradients and AdamW moments,
and returns a handle. This path always requires Vulkan regardless of the
autograd matrix execution mode.

`ad_gpu_step(model, lr, decay)` queues a mean-squared-error update and
returns the one-based step count. Each step performs two products, residual
subtraction and AdamW without staging the arrays through host memory.
The learning rate must be positive and decay nonnegative. Use
`ad_gpu_weights(model,out)` to synchronize and copy weights back. A failed
dispatch invalidates the model. Always call `ad_release(model)` after use.

This specialized loop does not keep arbitrary transformer graphs on the
device. Run the following test on a Vulkan machine to compare 20 updates
against CPU AdamW. Require one executed and passing test.

```sh
cargo test --release -p agilang-runtime-abi --features vulkan resident_linear_matches_cpu_adamw -- --ignored --nocapture
```

## NVIDIA verification

Use a hardware Vulkan driver and a matching compiler and ABI build. The
NVIDIA modes 10 and 11 use wgpu's Vulkan backend. Mode 12 uses CUDA.

```sh
cargo build --release -p agilang-runtime-abi --features vulkan
cargo build --release -p agilang-native-cli
```

Point AGILANG_RUNTIME_LIB to the Vulkan-enabled release archive before
running the compiler. For example, in Windows PowerShell at the project root

```powershell
$env:AGILANG_RUNTIME_LIB = "$PWD\target\release\agilang_runtime_abi.lib"
& .\target\release\agilang.exe run examples/native/nvidia_autograd_probe.agi
```

On Linux use

```sh
AGILANG_RUNTIME_LIB="$PWD/target/release/libagilang_runtime_abi.a" ./target/release/agilang run examples/native/nvidia_autograd_probe.agi
```

Call `ad_nvidia_count()` to count available hardware NVIDIA adapters.
Selection checks PCI vendor 0x10de. A successful probe with zero devices
only verifies rejection. Require the NVIDIA forward and backward pass
message for a hardware result. To test without the compiler use

```sh
cargo test --release -p agilang-runtime-abi --features vulkan attention_nvidia_512x64 -- --ignored --nocapture
cargo test --release -p agilang-runtime-abi --features vulkan resident_nvidia_matches_cpu_adamw -- --ignored --nocapture
```

Require one passing test per command. On two or more NVIDIA cards also run

```sh
cargo test --release -p agilang-runtime-abi --features vulkan attention_multi_nvidia_512x64 -- --ignored --nocapture
```

Mode 11 requires at least two usable NVIDIA devices and enough rows for
each participating device in each forward and backward product. Small
matrices can fail. It does not distribute the entire model. Mode 11 rejects
new single-device resident models. Select mode 10 before ad_gpu_linear
for a resident NVIDIA model. Changing mode never migrates existing buffers.
The default mode remains 0. Mode 2 continues to support other Vulkan cards.

## CUDA mode 12

Use a matching native compiler and runtime, a compatible NVIDIA driver and
the CUDA runtime and cuBLAS from a trusted toolkit installation. No CUDA
headers, nvcc or Vulkan feature are needed to build this backend. The loader
looks for matching major versions 13 or 12 in the same directory. On Windows
it looks for cudart64_12.dll and cublas64_12.dll (or the 13 pair). Linux
uses libcudart.so.12 and libcublas.so.12 (or the 13 pair).

Set AGILANG_CUDA_LIB_DIR to the absolute directory containing the
libraries if automatic discovery fails. CUDA_PATH and CUDA_HOME are
also checked under lib64, bin/x64 and bin. Include dependencies in the OS
library search path. Use only trusted installation directories. Restart the
program after changing paths because library discovery is cached.

From Windows PowerShell in the repository root with CUDA_PATH set

```powershell
cargo build --release -p agilang-runtime-abi -p agilang-native-cli
$env:AGILANG_RUNTIME_LIB = "$PWD\target\release\agilang_runtime_abi.lib"
& .\target\release\agilang.exe run examples/native/cuda_autograd_probe.agi
```

From Linux

```sh
cargo build --release -p agilang-runtime-abi -p agilang-native-cli
AGILANG_RUNTIME_LIB="$PWD/target/release/libagilang_runtime_abi.a" ./target/release/agilang run examples/native/cuda_autograd_probe.agi
```

`ad_cuda_count()` counts devices visible to the loaded runtime when the
cuBLAS symbols are available. Zero also covers missing libraries or a
driver error. Set CUDA_VISIBLE_DEVICES before process startup to control
visibility. Call `ad_matmul_backend(12)` on an empty graph. It runs a
one-element SGEMM and returns -1 without changing the mode if unavailable.
Check the return code before training. A probe reporting unavailable is
a rejection test only. Require the CUDA cuBLAS forward and backward pass
message and run both strict hardware tests below. Each must run one test.

```sh
cargo test --release -p agilang-runtime-accelerator cuda_rectangular_gemm -- --ignored --nocapture
cargo test --release -p agilang-runtime-abi attention_cuda_512x64 -- --ignored --nocapture
```

This version creates a cuBLAS handle and device buffers per matrix product.
Batched forward and reverse passes use the same backend for every slice.
The tape, non-matrix operations and optimizer stay on the CPU. No mixed
precision or Tensor Core execution is requested. The Vulkan-only resident
linear constructor rejects mode 12. Previously created Vulkan models
remain Vulkan models. Existing AMI checkpoints are unchanged.
