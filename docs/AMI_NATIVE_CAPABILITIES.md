# Native capabilities for local AGILANG applications

This branch adds language bindings and compiler infrastructure. It provides no speech recognizer, voice model, trained weights or assistant. Applications and executable examples are written in AGILANG. See [native I/O](NATIVE_IO.md) for file, text, input and clock behavior.

## Build and run in an isolated directory

From a checkout of this branch, with a Rust toolchain and MSVC or a Linux C compiler, use the following commands. They do not replace a global installation. Start from a clean target directory. If an old runtime is on the search path, set AGILANG_RUNTIME_LIB to the absolute path of the newly built static library.

```
cargo build --locked --release -p agilang-native-cli -p agilang-runtime-abi
target/release/agilang run examples/native/tasks_probe.agi
target/release/agilang run examples/native/packed_probe.agi
target/release/agilang run examples/native/memory_probe.agi build/unused-test-path.db
target/release/agilang run examples/native/voice_probe.agi
```

Use a fresh test database path on each run. On Windows, invoke the executable as `.\target\release\agilang.exe`. The voice probe uses synthetic bytes and an invalid audio rate. It does not record audio. Only run `examples/native/audio_device_probe.agi` when you want to open the default microphone and play a low-level 440 Hz test tone. The device test discards the captured samples.

## Worker tasks and channels

- Define a named AGILANG function with one i64 input and an i64 return. Pass its name to `task_spawn(worker, context)`. Check for a positive handle. Join once with `task_join(handle)` to collect the return value. Reserve -1 for failure. A task runs on a native thread. Do not form join cycles. The 64 slots become reusable on join.
- `chan_new(capacity, width)` reserves storage for complete numeric messages of exactly width elements. It returns a positive ID or -1. Total capacity is limited to 16,777,216 doubles per channel, and 64 channels per process. Keep audio queues small.
- `chan_try_send(id, src)` copies a message. `chan_try_recv(id, dst)` copies into an existing numeric list of the same length. False can mean contention, a full or empty queue, a closed handle or the wrong width. Neither function waits for the shared lock. Retain a bounded retry budget and handle overload. Close with `chan_close(id)` after joining producers and consumers.
- Each channel has a synchronized i64 counter initialized to zero. `atomic_load(id)`, `atomic_store(id, value)` and `atomic_add(id, delta)` return the current or updated counter. These use a lock. Workers may poll a flag to cooperate with cancellation. Joining does not forcibly interrupt a worker. Native task/channel/tensor/audio IDs use a shared process-wide generation counter to prevent handle collisions across threads and resource kinds. A worker attempts cleanup of owned tensors, audio streams and scoped allocations on exit. Shared channels and AGIDB sessions still require explicit close.

## Database memory

`agidb_open(path)` returns a positive handle to the in-repository AGIDB001 store, or -1. This is separate from any independently installed AGIDB server. The parent directory must already exist. Opening a bare filename in the current directory is supported. Use a dedicated database file. Older readers may not preserve the new memory field. Do not share a file with other processes or older writers.

- Use string keys and values. `agidb_put(h,key,value)`, `agidb_delete(h,key)`, `agidb_close(h)`, `agidb_txn_begin(h)`, `agidb_txn_commit(h)` and `agidb_txn_abort(h)` return zero on success and -1 on failure. Always check the result.
- `agidb_get(h,key)` reads a value or returns an empty string for a missing key. Use `agidb_found(h,key)` to distinguish an empty value. `agidb_scan_prefix(h,prefix)` returns sorted matching keys as JSON text. Failed text reads terminate the standalone program. A failed existence check returns false.
- A transaction keeps staged values private to its handle. A conflicting memory snapshot causes commit to fail. Abort and retry. Closing discards pending edits.
- Each handle caches the parsed store. It re-reads the file only when an in-process write has changed the file's generation, or when the file's size or modification time differs (a backstop for outside writers, which remain unsupported). Reads therefore cost about the same at any store size. Every committed write still rewrites the whole file, and beginning a transaction copies the key map, so this suits small records, not large tensors or real-time audio callbacks.

## Packed weight tensors

`tensor_pack(values,bits)` takes a flat numeric array and returns a positive thread-local handle, or -1. Use 32 for FP32, 8 for signed INT8 or 4 for two signed INT4 values per byte. Quantization is symmetric using a single scale per tensor. The original array remains allocated. Packing lowers payload size but does not guarantee lower peak memory or faster inference.

- `tensor_bytes(h)` counts packed payload bytes, excluding metadata. `tensor_get(h,index)` decodes one value. Invalid reads terminate the program.
- `tensor_matvec(h,x,y)` uses the lengths of x and y as the number of columns and rows, respectively. Supply non-overlapping arrays with compatible dimensions. It returns false without writing output on incompatible dimensions or overlapping input/output. It overwrites y and returns true on success. The generated-C runtime dispatches once per matrix to INT4, INT8 or FP32 kernels. INT4 consumes both nibbles of each byte, including odd-width rows, without creating a dense copy. The packed layout, quantization scale and accumulation order are unchanged.
- `tensor_release(h)` frees packed storage. Explicitly release every handle when finished; worker-exit cleanup is a fallback. Do not pass these thread-local IDs to workers. The initial implementation limits each thread to 128 live tensors.

### Packed inference acceptance

The standalone C regression covers 588 combinations of matrix shape and format, three input passes each, odd row boundaries, output-view alias rejection and special values. Run it without Rust or a GPU:

```sh
cc -std=c11 -O2 crates/agilang-codegen-c/tests/c_runtime/packed_inference.c -lm -o /tmp/ami-packed
/tmp/ami-packed
/tmp/ami-packed --bench
```

The optional benchmark times 1024×1024 synthetic matvecs, not model tokens per second. Compare identical compiler flags and machine conditions against the base revision. The existing AGILANG `packed_probe.agi` also checks all three precisions through the public API. Full compiler CI, model output parity, end-to-end decode speed, and GPU validation remain separate. This optimization affects the packed CPU runtime only; it does not add GGUF loading, GPU quantized kernels, or a persistent KV cache.

## Windows audio and profile protection

`audio_open_input(rate,channels,frames)` and `audio_open_output(rate,channels,frames)` use the default Windows devices. Positive IDs are local to the current thread. Use one input and one output per thread. The four-slot queues use signed 16-bit PCM. For 20 ms mono at 16 kHz use 320 numbers. Stereo is interleaved.

- `audio_read_frames(id,dst)` returns immediately for a completed block; otherwise it waits on a WinMM completion event with a requested 1 ms timeout. This prevents legacy busy loops starving the audio worker (G-31). Windows timer rounding and scheduling can make the wait longer (up to approximately 16.2 ms in the reported hardware experiment, not a guaranteed bound). PR15 reported 98.8–100% real-time capture on physical devices; rerun its audio_capture_rate.agi with the new code to verify.
- `audio_read_nonblocking(id,dst)` never waits; avoid tight polling. `audio_wait_frames(id,dst,timeout_ms)` waits for a block for up to the requested timeout, subject to OS scheduling and timer rounding. Zero means poll. Accepted timeout range: 0 to 4294967294 ms. Each read returns frames transferred, zero when not ready, or -1 on failure. Capture may return a partial block. Process only the returned frames.
- `audio_write_frames(id,src)` continues to return frames transferred, zero when not ready, or -1 on failure. Output requires one complete block.
- `audio_position(id)` reads the driver sample counter. `audio_stop(id)` resets the device. Close it with `audio_close(id)` and reopen for a new session. If the driver reports an error during reset/unprepare/close, retain the handle and retry close rather than releasing an event still used by the driver. Check stop and close for a zero result. Driver latency and audible stop latency require real hardware measurement.
- `voice_storage_available()` indicates compiled Windows support. `voice_seal(scope,bytes)` and `voice_unseal(scope,blob)` use Windows user-scoped DPAPI and the identical nonempty UTF-8 scope for both calls. Use an application and profile identifier. Scope is public metadata, not an access control. Reject untrusted profiles and require user permission separately. Persist only the sealed bytes. DPAPI errors terminate the process. There is no plaintext fallback, and no separate application key lifecycle. The caller still owns cleartext input/output arrays. Do not enable durable enrollment without deletion, consent and retention controls.
- Non-Windows targets report unavailable devices and protection. No audio is emulated.
- Run `examples/native/runtime_followup.agi` in ordinary CI without opening a device. On a Windows workstation with permission to open the microphone, explicitly run `examples/native/audio_capture_stress.agi`: eight 5-second rate/block combinations (98% target), 50 open/read/close cycles and a 30-second full-duplex test with silent playback. The probe does not save samples. A passing build or synthetic test does not prove actual hardware performance or handle counts. Device disconnection requires a separate manual test.

For an explicit real-device handle-count test, build and run the C probe in a Windows MSVC developer PowerShell prompt (it opens the microphone; no audio is saved):

```powershell
New-Item -ItemType Directory -Force build | Out-Null
cl.exe /nologo /std:c11 /O2 /Fe:build/audio-handles.exe /Fo:build/audio-handles.obj crates/agilang-codegen-c/tests/c_runtime/windows_audio_handles.c
if ($LASTEXITCODE -ne 0) { throw "Audio handle probe build failed" }
.\build\audio-handles.exe
```

The test warms up the device, performs 50 additional capture cycles and compares process handle counts. A growth greater than two fails the test. Repeat on the target driver; this is not a comprehensive leak detector. The device-free C smoke suite (`bash scripts/test-native-runtime-c.sh` on Linux) independently checks mocked close/error paths and counts simulated WinMM handles.

## Vulkan

The optional backend caches a context, pipeline and last matrix shape per participating hardware GPU. Repeated equal shapes refresh input buffers. Switching shapes reallocates bindings and buffers. GPU calls are serialized and synchronous at the caller; strict multi-GPU calls dispatch row shards concurrently on independent devices and still copy input/output. This is a bounded single-shape cache, not a general allocation pool. Build with the explicit Vulkan feature as described in [native I/O](NATIVE_IO.md). Strict policies 2 (single GPU), 3 (multi-GPU), and 4 (NVIDIA-only multi-GPU) require physical hardware acceptance.

Use `examples/native/vulkan_cache_probe.agi` to test repeated equal shapes with changed inputs, then a different shape. For strict multi-GPU hardware acceptance run `pwsh scripts/validate-multi-gpu.ps1 -NvidiaOnly` on a machine with at least two NVIDIA GPUs, or without the switch for mixed-vendor Vulkan devices. See [Vulkan backend](VULKAN_GPU_BACKEND.md) for sharding and remaining limitations.

## Regression checks and numeric array lifetime

Run `examples/native/sdk_names.agi` and `examples/native/ami_regression.agi` on Windows and Linux to check Windows SDK name collisions, UTF-8 source literals, float division and user-defined conversions. The memory probe includes a missing-parent rejection case.

Numeric buffers, nested list descriptors and dynamic strings allocated inside scalar, string, void and numeric-list functions are scoped to that call. Returned numeric lists and strings survive in the caller. Composite-returning functions inherit caller allocation scope. List literals use scoped heap storage rather than C stack-backed views, so values can survive inner blocks. Invalid index reads/writes fail with exit 2 rather than returning NaN or dropping the write. Growing a list keeps its previous backing buffer alive until the owner returns, so an active iterator or caller alias still has valid storage. Append changes the local length. To share the new length, return the list.

The compiler retains PR17’s conservative call-graph optimization: pure functions skip scope guards, while dynamic text formatting/concatenation, nested list allocation, GPU results and callers of allocating helpers retain cleanup. The original PR17 benchmark measured the benefit for numeric training loops; performance of the integrated branch must be measured again.

For large workloads, put each batch in a function that returns a scalar or void. Allocations in a single long-running call can accumulate until that call returns. This is not general garbage collection for arbitrary long-lived graphs or application handles; repeated allocations inside a single long-running function may still accumulate. Close external resources and release packed tensors separately. The list lifetime probe runs 10,000 batches.

## Production-readiness acceptance

The following gates are required before publishing a production release:
- Windows and Linux compiler build and full workspace tests; formatting and static analysis.
- Device-free runtime smoke tests (`bash scripts/test-native-runtime-c.sh`), runtime lifetime and strict CPU computation probes; real Windows and Linux execution of generated AGILANG programs.
- Explicit Windows microphone/speaker, capture throughput, full duplex, real handle count and strict Vulkan validation. From an MSVC developer PowerShell prompt, run:
  ```powershell
  .\scripts\validate-ami-hardware.ps1 -ConfirmDevices
  ```
  This builds in `target-ami-hardware`, runs the probes and records the actual Git revision and device/driver in a transcript under `build/ami-hardware-*`. It never installs over an existing AGILANG toolchain. Confirm that the intended RX 6800 XT is the Vulkan device; strict policy rejects CPU fallback but does not force a particular GPU when multiple adapters exist.
- Manual device unplug/recovery and sustained workload tests on the deployment machines. Headless CI builds hardware probes without executing them. A synthetic WinMM or accelerator ABI test is never a substitute for hardware evidence.

Known remaining design boundaries: no general tracing GC or fully audited escape analysis, no automatic reclamation within a long-lived call, Windows-only WinMM/DPAPI, no cross-process AGIDB concurrency in this memory interface, a per-device single-shape Vulkan cache with adapter buffer limits (matmul row sharding only; no CUDA/NCCL or tiled/distributed training), and language extensions such as generics/closures/Result semantics. The existing broader v0.8 and v0.9 release gates still apply. See [v0.8 hardening](V0.8_PRODUCTION_HARDENING.md). The fixes in this follow-up must pass CI and hardware tests before a production-ready claim.
