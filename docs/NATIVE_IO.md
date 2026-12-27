# Standalone AGILANG native I/O

Build the native CLI from this branch and run `agilang run examples/native/native_io.agi` with that binary. The installed 0.8.0 binary will not gain these calls automatically. This change targets the existing standalone C backend. It adds no AMI application code or external AI service.

| Calls | Contract |
|---|---|
| to_i64(x), to_f64(i) | Truncate finite doubles toward zero within signed range. Integers beyond 2^53 may round on conversion to double. |
| str_len_bytes(s), str_bytes(s), str_from_bytes(xs) | UTF-8 byte count and conversions. Embedded zero is unsupported in text. Use binary arrays for arbitrary bytes. |
| read_line(), stdin_eof() | Read a line without CRLF. Test EOF after the read. An empty line is distinct from EOF. |
| arg_count(), arg(i), env(key, fallback), env_int(key, fallback) | Index zero is the executable. Integer environment parsing falls back on invalid or overflowing input. |
| monotonic_ns() | Elapsed-time counter only. Compare differences within one process. |
| sleep_ms(ms) | Suspends the calling thread for at least ms milliseconds without busy waiting. On Windows a high-resolution waitable timer keeps short sleeps near 1 ms rather than the 15.6 ms tick. A negative duration terminates with status 2. |
| n.to_string() | Returns owned text. Earlier results keep their value after later calls and across worker threads. Like concatenation results, strings are not reclaimed yet. |
| file_exists(path), file_read_bytes(path) | Readable file check and exact whole-file read. |
| file_read_f32le(path, byte_offset, count) | Read a window of little-endian float32 values into a numeric list. Count is in floats. |
| file_write_bytes(path, xs), file_rename(src, dst) | Return 0 on success or 1 on I/O failure. Writing truncates. For checkpoints write a separate temporary file in the destination directory, check write status, then replace via rename. |

Invalid input, unavailable clocks, failed reads and short weight windows terminate with status 2. This first version does not provide recoverable read errors. Lists expand to eight bytes per item. Keep windows small. Generated strings and arrays still use the existing backend lifetime model. Avoid unbounded loops allocating new buffers until reclamation is available. Windows paths and arguments use the current narrow system encoding. Use ASCII paths and UTF-8 redirected input for portable tests.

`agilang build entry.agi -o build/custom.exe` also accepts `--output`. The run command forwards arguments after the filename and returns the child's numeric exit status.

For worker tasks, AGIDB, tensor storage, device audio and protected profiles, see [native capabilities](AMI_NATIVE_CAPABILITIES.md). Validate those independently.

## Isolated Windows toolchain verification

From this checkout on a Windows machine with MSVC and Rust installed, run these commands in PowerShell. They use a session-local library path and do not replace a system installation.

```powershell
cargo build --release -p agilang-native-cli -p agilang-runtime-abi
$env:AGILANG_RUNTIME_LIB = (Resolve-Path target\release\agilang_runtime_abi.lib).Path
.\target\release\agilang.exe run examples\native\native_io.agi
```

For a machine with a Vulkan-capable driver, build the existing optional accelerator in a separate target directory and test strict policy 2. Keep the CPU runtime available. Check each command's exit status before proceeding.

```powershell
cargo build --release -p agilang-runtime-abi --features vulkan --target-dir target-vulkan
$env:AGILANG_RUNTIME_LIB = (Resolve-Path target-vulkan\release\agilang_runtime_abi.lib).Path
.\target\release\agilang.exe run examples\native\gpu_matmul.agi
```

A passing CPU probe does not establish GPU support. Record the device and driver along with the strict probe result.
