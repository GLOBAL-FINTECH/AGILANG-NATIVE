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
- Each channel has a synchronized i64 counter initialized to zero. `atomic_load(id)`, `atomic_store(id, value)` and `atomic_add(id, delta)` return the current or updated counter. These use a lock. Workers may poll a flag to cooperate with cancellation. Joining does not forcibly interrupt a worker.

## Database memory

`agidb_open(path)` returns a positive handle to the in-repository AGIDB001 store, or -1. This is separate from any independently installed AGIDB server. The parent directory must already exist. Opening a bare filename in the current directory is supported. Use a dedicated database file. Older readers may not preserve the new memory field. Do not share a file with other processes or older writers.

- Use string keys and values. `agidb_put(h,key,value)`, `agidb_delete(h,key)`, `agidb_close(h)`, `agidb_txn_begin(h)`, `agidb_txn_commit(h)` and `agidb_txn_abort(h)` return zero on success and -1 on failure. Always check the result.
- `agidb_get(h,key)` reads a value or returns an empty string for a missing key. Use `agidb_found(h,key)` to distinguish an empty value. `agidb_scan_prefix(h,prefix)` returns sorted matching keys as JSON text. Failed text reads terminate the standalone program. A failed existence check returns false.
- A transaction keeps staged values private to its handle. A conflicting memory snapshot causes commit to fail. Abort and retry. Closing discards pending edits.
- Each handle caches the parsed store. It re-reads the file only when an in-process write has changed the file's generation, or when the file's size or modification time differs (a backstop for outside writers, which remain unsupported). Reads therefore cost about the same at any store size. Every committed write still rewrites the whole file, and beginning a transaction copies the key map, so this suits small records, not large tensors or real-time audio callbacks.

## Packed weight tensors

`tensor_pack(values,bits)` takes a flat numeric array and returns a positive thread-local handle, or -1. Use 32 for FP32, 8 for signed INT8 or 4 for two signed INT4 values per byte. Quantization is symmetric using a single scale per tensor. The original array remains allocated. Packing lowers payload size but does not guarantee lower peak memory or faster inference.

- `tensor_bytes(h)` counts packed payload bytes, excluding metadata. `tensor_get(h,index)` decodes one value. Invalid reads terminate the program.
- `tensor_matvec(h,x,y)` uses the lengths of x and y as the number of columns and rows, respectively. Supply distinct arrays with compatible dimensions. It overwrites y and returns true on success. It decodes weights during accumulation without creating a dense copy.
- `tensor_release(h)` frees packed storage. Release every handle before the owning thread exits. Do not pass these thread-local IDs to workers. The initial implementation limits each thread to 128 live tensors.

## Windows audio and profile protection

`audio_open_input(rate,channels,frames)` and `audio_open_output(rate,channels,frames)` use the default Windows devices. Positive IDs are local to the current thread. Use one input and one output per thread. The four-slot queues use signed 16-bit PCM. For 20 ms mono at 16 kHz use 320 numbers. Stereo is interleaved.

- `audio_read_frames(id,dst)` and `audio_write_frames(id,src)` return frames transferred, zero when not ready, or -1 on failure. Output requires one complete block. Capture may return a partial block. Process only the returned frames.
- Capture is event driven. When no block is ready, `audio_read_frames` waits for the driver for up to 1 ms before returning zero. Windows rounds that wait up to the system timer tick, so an empty read can take about 16 ms. Polling in a loop is supported and keeps up with real time: busy polling without ever blocking used to starve the WinMM worker and lose most input. Verified on hardware at 98.8–100 % of real time from 8 kHz × 80 to 48 kHz × 960. `examples/native/audio_capture_rate.agi` checks this on a real microphone without playing sound.
- `audio_position(id)` reads the driver sample counter. `audio_stop(id)` resets the device. Close it with `audio_close(id)` and reopen for a new session. Check stop and close for a zero result. Driver latency and audible stop latency require real hardware measurement.
- `voice_storage_available()` indicates compiled Windows support. `voice_seal(scope,bytes)` and `voice_unseal(scope,blob)` use Windows user-scoped DPAPI and the identical nonempty UTF-8 scope for both calls. Use an application and profile identifier. Scope is public metadata, not an access control. Reject untrusted profiles and require user permission separately. Persist only the sealed bytes. DPAPI errors terminate the process. There is no plaintext fallback, and no separate application key lifecycle. The caller still owns cleartext input/output arrays. Do not enable durable enrollment without deletion, consent and retention controls.
- Non-Windows targets report unavailable devices and protection. No audio is emulated.

## Vulkan

The optional backend caches one physical device, pipeline and last matrix shape per process. Repeated equal shapes refresh input buffers. Switching shapes reallocates bindings and buffers. GPU calls are serialized, synchronous and still copy input/output. This is a bounded single-shape cache, not a general allocation pool. Build with the explicit Vulkan feature as described in [native I/O](NATIVE_IO.md). Strict policy 2 must pass on actual hardware before reporting GPU acceleration.

Use `examples/native/vulkan_cache_probe.agi` to test repeated equal shapes with changed inputs, then a different shape. It deliberately requires a GPU.

## Regression checks and numeric array lifetime

Run `examples/native/sdk_names.agi` and `examples/native/ami_regression.agi` on Windows and Linux to check Windows SDK name collisions, UTF-8 source literals, float division and user-defined conversions. The memory probe includes a missing-parent rejection case.

Numeric buffers allocated inside scalar, void and numeric-list functions are scoped to that call. The returned numeric list survives in the caller. Growing a list keeps its previous backing buffer alive until the owner returns, so an active iterator or caller alias still has valid storage. Append changes the local length. To share the new length, return the list.

For large workloads, put each batch in a function that returns a scalar or void. Allocations in a single long-running call can accumulate until that call returns. This is not general garbage collection for strings, nested containers or application handles. Close external resources and release packed tensors separately. The list lifetime probe runs 10,000 batches.
