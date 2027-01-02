# PyTorch parity and AGILANG's native advantages

This page tracks two goals and is updated with each batch:

1. **PyTorch 1:1**: everything a PyTorch user needs to train and run a model
   such as AMI Nano, in AGILANG natively.
2. **Ten native advantages**: things AGILANG should do that a Python and
   PyTorch stack does not, each with the evidence that it holds.

Status words: **Done** (in the tree, tested as described), **Partial** (some
of it works; the gap is named), **Missing**, **Unverified** (built but not
yet measured or compared). Nothing here is marked Done without a test or
measurement behind it.

Last updated: 2027-01-02 (after AGMEM-016H part 1), branch `feature/native-backend`.

## 1. PyTorch 1:1

| Area | PyTorch | AGILANG today | Status |
|---|---|---|---|
| Tensors | Any dtype, any device, strided views | Flat row-major f64 arrays with shapes; f32 on the GPU paths | Partial: no f16/bf16, no int tensors in autograd, no strided views |
| Autograd | Dynamic graph, every op | Native tape: arithmetic, matmul, linear, activations, softmax, embedding, layer/RMS norm, causal and grouped-query attention, cross entropy, dropout, layout ops (reshape, permute, narrow, expand, cat, stack ...) ([NATIVE_AUTOGRAD.md](NATIVE_AUTOGRAD.md)) | Partial: no convolution, pooling, RNN/LSTM, custom autograd functions, higher-order gradients |
| Layers (`nn`) | Modules with parameters | Built from the ops above by hand; parameters are the program's own arrays | Partial: no module system or `state_dict` |
| Losses | Dozens | Cross entropy (with ignore index), mean squared error (GPU path) | Partial |
| Optimizers | SGD, Adam, AdamW, ... | AdamW with snapshots | Partial: no SGD/momentum, no parameter groups |
| LR schedulers | Many | None | Missing |
| Data loading | `DataLoader`, workers, pinned memory | Seeded index sampler (`ad_loader`), rewind, drop_last | Partial: no worker processes, no pinned memory |
| Checkpoints | `torch.save`/`load`, `.pt`, safetensors | Native array format; AMI Nano checkpoints kept compatible | Partial: cannot read `.pt` or safetensors |
| GPU | CUDA/ROCm/MPS for every op | Vulkan linear regression model, CUDA matmul mode, f32 multi-GPU row sharding for matrix products | Partial: autograd runs on the host; no full GPU training loop |
| Mixed precision | `autocast`, GradScaler | None | Missing |
| Distributed | DDP, FSDP | None (multi-GPU only for matrix products) | Missing |
| Pretrained models | Hub, Hugging Face | Qwen tokenizer and GPU tests exist and fail (known AMI failures) | Missing |
| Numerical conformance | — | Analytic fixtures and central differences; no side-by-side run against PyTorch with identical weights | Unverified |
| Deployment | TorchScript, ONNX, a Python runtime | A native executable, no Python runtime needed | Done (CPU path) |
| Long training run | — | 10k-step AMI training not yet run | Missing |

What would move each Partial or Missing row is in the backlog below; the
order follows the roadmap (memory safety and the database come first).

## 2. Ten native advantages

| # | Advantage | Evidence now | Status |
|---|---|---|---|
| 1 | One native executable: no Python, no C compiler needed to build or run | Cranelift native backend; `scripts/verify-zero-python.sh` passes; native vs C output identical on 89 examples (the 6 differences are GPU and network programs that need hardware or network) | Done on Linux x86-64 and ARM64; Partial on macOS (no tasks) |
| 2 | Memory safety checked by the compiler, including addresses kept as numbers | Region check: std.sql, AGIDB and every example pass the strict mode; 11 deliberately unsafe programs refused, 2 safe programs accepted (`crates/agilang-compiler/tests/regions`) | Partial: strict mode is opt-in until AGMEM-016H/I |
| 3 | Deterministic memory reclamation without a garbage collector | Allocator count, at most in use at once: 4,336 bytes for 1M prepared statements, 256 bytes for 1M exceptions, 416 bytes for 10M struct operations; CI fails above 1 MB | Done for these workloads |
| 4 | A database in the language itself | AGIDB and SQL in std; streaming UPDATE/DELETE; atomic statements | Partial: disk-backed transactions beyond RAM (AGMEM-017) and compact storage (018) pending |
| 5 | Runs below an operating system | AGI Kernel boot tests pass | Done (boot tests) |
| 6 | One compiler for several targets | x86-64 and ARM64 Linux (ARM64 run under emulation), Windows, macOS executables | Partial: macOS lacks tasks and memory reclamation |
| 7 | Memory checking built into the runtime | `AGILANG_MEMCHECK` levels 1–3 (poison, red zones, guard pages), quarantine, fault reports | Done |
| 8 | Typed addresses with an explicit unsafe tier for hardware | `uintptr`, address arithmetic, numbers and addresses kept apart by the compiler; SQL plans, handle tables, AGIDB tables and B+ trees use typed structs and pointers (016H) and `physaddr`/`virtaddr` in both kernels, and `handle<GpuTensor>` for GPU tensors, also in AMI Nano (016H; `tests/address_kinds.rs`: 11 refused, 3 accepted) | Partial: owned, borrowed, slice and region types designed (docs/OWNERSHIP_TYPES.md), not implemented (016I); handles lose their kind when stored in f64 descriptors |
| 9 | GPU without Python | Vulkan and CUDA paths | Partial (see the GPU row above) |
| 10 | Reproducible training | Seeded sampler, optimizer snapshots, native checkpoints | Unverified: no bit-for-bit rerun check yet |

Speed: AGILANG is not claimed to be faster than C, Rust or PyTorch. The
current measurements (median and p95 over 21 runs) are 10k SQL inserts
57/58 ms (target 24 ms) and the JSON benchmark 24/26 ms (target 13 ms), with
780,632 and 1,350,235 allocations (targets 200,000 and 500,000). These are
open targets, not results.

## Backlog toward the two goals

Memory and language (current): AGMEM-016H done (typed std tables,
address kinds, GPU handles, allocator boundary); 016I batches 1 to 3
(moves, releases, borrowing, leaks, backend value semantics) done; next
016I-10 to 12, then strict regions on by default after the release gates,
then AGMEM-017 (memory optimization) and 018 (concurrent memory safety).

### ANI-301 to ANI-310 (tracked one by one)

| Item | What | Status |
|---|---|---|
| ANI-301 | FP16/BF16 mixed precision | Not started |
| ANI-302 | Dynamic loss scaling | Not started |
| ANI-303 | Learning-rate scheduling | Not started |
| ANI-304 | Pretrained model loading | Not started (Qwen tests are among the 3 known AMI failures) |
| ANI-305 | Multi-GPU training | Not started (multi-GPU exists only for matrix products) |
| ANI-306 | Numerical comparison against PyTorch | Not started |
| ANI-307 | Reproducible training (bit-for-bit rerun) | Not started |
| ANI-308 | 10,000-step training run | Not started |
| ANI-309 | GPU tensor ownership | Partial. Done: typed `handle<GpuTensor>`; arithmetic, wrong kinds and float storage refused; use after move or release and double release refused at compile time (016I-03); borrows checked (016I-04/05/06), and AMI kernel wrappers take borrowed handles; taking ownership out of a list or field refused; AMI descriptors typed, with AMI tests passing on both backends. leaks and overwrites refused at compile time, with failed releases retried safely (016I-09/08C). Not yet checked: async lifetimes, threads (016I-10/13) |
| ANI-310 | Training performance | Not started |

PyTorch parity, in the order that unblocks AMI Nano: a side-by-side
conformance run against PyTorch with identical weights (logits, loss,
gradients, optimizer moments); SGD and LR schedules; convolution and
pooling; f32/bf16 tensors with mixed precision; GPU autograd for the
training loop; loading safetensors; the 10k-step AMI training run.
