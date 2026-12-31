# What native programs still take from the Rust runtime library

Native AGILANG programs are machine code written by AGILANG's own compiler,
with AGILANG's own runtime (`crates/agilang-codegen-native/src/runtime.agi`)
inside them: memory, text, lists, files, sockets, TLS, HTTPS, threads, tasks,
channels, sound (through the system's sound library), C libraries and the
standard library. A hello-world is 13 KiB and needs no other file.

A few built-ins are still implemented in Rust, in `crates/agilang-runtime-abi`,
which a program loads at run time only if it uses them (`libagilang_runtime_abi`,
7.3 MB, 13.7 MB with Vulkan). This file lists them, what they pull in, and how
each can move into AGILANG. Audited 2026-12-31 with
`cargo tree -p agilang-runtime-abi --features vulkan -e normal`: 176 crates in
all, 150 of them from outside this repository.

| Built-ins | Rust code | Crates outside the repository it pulls in | Move to AGILANG |
|---|---|---|---|
| `gpu_tensor_*`, `gpu_matmul`, the block kernels | agilang-runtime-accelerator (wgpu, Vulkan through ash) | wgpu, wgpu-core, wgpu-hal, naga, ash, glow, khronos-egl, gpu-alloc, gpu-descriptor, spirv, renderdoc-sys and ~20 small ones | Last. Needs a Vulkan loader binding written in AGILANG (the native backend can already call C libraries: `libvulkan.so.1`, `vulkan-1.dll`) and the compute shaders as SPIR-V. The shaders are WGSL today and naga translates them; precompiled SPIR-V removes naga. Large job; keep Rust until it is done and checked against the same kernel tests. |
| `http_download` | agilang-runtime-http, fetch.rs | reqwest, hyper, h2, tokio, rustls, ring, webpki-roots, tower, url, idna, icu_* (~60 crates) | **Done for native programs.** `std_http_download` in `std.http` streams to the file with AGILANG TLS; native programs no longer call the Rust one. It stays for the C backend. |
| `gz_decompress`, `bz2_decompress` | — | — | **Done** (AGN-014): `std/compress.agi`, part of every program, for both backends. 50 MB file: gzip native 0.34–0.37 s (Rust 0.30 s), bzip2 native 2.6–3.0 s (Rust 1.9 s); through the C backend the same AGILANG code takes 0.31 s and 1.4 s. The Rust functions stay in the library, unused. |
| `agidb_*` | agilang-database-agidb | serde_json | **Third.** A key-value store with transactions; the file format AGIDB001 is documented in that crate. Port to `std.agidb`, keep reading old files, and test both against each other. |
| `ad_*` autograd tape | autograd.rs | — | **Fourth.** AMI Nano's fast engine (`training/fast.agi`) shows that the arithmetic runs as fast in AGILANG. Port the tape operations to `std.autograd` with the same results bit for bit (`examples/native/autograd_probe.agi`). |
| tensors, resource and system information | agilang-runtime-compute, agilang-runtime-resource | rayon, sysinfo, tempfile | With the GPU work; `cpu_count` and `sys_memory` are already in runtime.agi. |
| async runtime, WebRTC report | agilang-runtime-async (`block_on` for the Rust HTTP calls and `http_download`), agilang-runtime-webrtc (a capability report in JSON) | tokio, uuid | Goes with step 1: once downloads are AGILANG, nothing native needs tokio. The capability report can be a constant. |

## Order and rule

1. ~~`http_download` in AGILANG~~ (done); then tokio, reqwest and the WebRTC report
   leave the library used by native programs.
2. ~~`gz_decompress` and `bz2_decompress` in AGILANG~~ (done).
3. AGIDB in AGILANG, reading the files the Rust version writes.
4. The autograd tape in AGILANG.
5. The GPU last.

Each step keeps the Rust version until the AGILANG one passes the same tests,
gives the same results on the same inputs (bit for bit where the Rust one is
exact), and is at least as fast; then the built-in switches. The C backend
keeps using the Rust library, so C fallback is unchanged.

## The compiler itself

The compiler is Rust (lexer, parser, checker, Cranelift for machine code).
Writing it in AGILANG is a separate, long project: Cranelift alone is about
200,000 lines. The realistic path is to compile AGILANG's front end first
(lexer and parser) as an AGILANG program and compare its output with the Rust
one on every example, and to keep Cranelift until an AGILANG code generator
can pass the same native tests.
