# ANI Phase 1 — compiler and AMI integration

Pinned parents:
- Native compiler: 4e16abe7c25969a323788423f5081ae841fab41d
- AMI training parity: f25cd9f55f7a87ac950eccaa69549d7a1b1f1edb
- Prior unified branch: 4fc1ffa127c06ead9520a9947dc18074d0ad0ad4

The native compiler is a descendant of the prior unified branch and contains
the multiline CRLF regression fix and Windows C math linking fix. This merge
preserves all native compiler work while adding the AMI training APIs, CPU
autograd, layouts and GQA, optimizer snapshot/resume, optional Vulkan, NVIDIA
and dynamically loaded CUDA/cuBLAS providers. The three overlapping files
(Cargo.lock, semantic builtin registrations and C code generation) were
merged against their common ancestor.

Training builtins still require the hosted C-generation/runtime ABI path.
Auto selects it when the direct backend cannot support a program; forced
native should reject that operation rather than silently switch. Existing
checkpoint/model formats are not modified by this integration. The included
resume fixture verifies optimizer state restoration after 60 updates and
continues to 120; it is not a full AMI Nano .amick checkpoint migration test.
No user model weights or external datasets are included.

CI runs forced-C training, decoder, token-loss, layout, minibatch, optimizer
resume, backend selection, packed weights, and AMI regression fixtures. CUDA
and NVIDIA probes explicitly check the unavailable-device contract on hosts
without hardware; physical GPU training and local AMI Nano checkpoint loading
remain separate hardware acceptance gates. The older AMI smoke workflow also
runs on review PRs targeting feature/agi-kernel.
