# Standalone AGILANG native I/O

Build the native CLI from this branch and run `agilang run examples/native/native_io.agi` with that binary. The installed 0.8.0 binary will not gain these calls automatically. This change targets the existing standalone C backend. It adds no AMI application code or external AI service.

| Calls | Contract |
|---|---|
| to_i64(x), to_f64(i) | Truncate finite doubles toward zero within signed range. Integers beyond 2^53 may round on conversion to double. |
| str_len_bytes(s), str_bytes(s), str_from_bytes(xs) | UTF-8 byte count and conversions. Embedded zero is unsupported in text. Use binary arrays for arbitrary bytes. |
| read_line(), stdin_eof() | Read a line without CRLF. Test EOF after the read. An empty line is distinct from EOF. |
| arg_count(), arg(i), env(key, fallback), env_int(key, fallback) | Index zero is the executable. Integer environment parsing falls back on invalid or overflowing input. |
| monotonic_ns() | Elapsed-time counter only. Compare differences within one process. |
| sys_memory(field) | Memory in bytes: 0 installed physical memory, 1 physical memory available now, 2 this process's resident memory, 3 its peak resident memory, 4 its private memory (committed on Windows, anonymous resident on Linux, physical footprint on macOS). Returns -1 for any other field or when the system does not report it. Use it to keep a program under a memory ceiling. |
| sleep_ms(ms) | Suspend the current thread without busy waiting; preserves the PR15 void API. Negative duration or OS failure terminates with status 2. Windows uses a high-resolution waitable timer when available, falling back to Sleep. |
| sleep_ms_checked(ms) | Recoverable variant: 0 to 4294967294 ms; returns 0 on completion, -1 on invalid duration or OS failure. |
| numeric.to_string() | Numeric formatting returns independent immutable text (G-19), including across other conversions and function returns. Bool formatting uses immutable literals. |
| file_exists(path), file_read_bytes(path) | Readable file check and exact whole-file read. |
| file_read_f32le(path, byte_offset, count) | Read a window of little-endian float32 values into a numeric list. Count is in floats. |
| file_size(path) | Size in bytes, or -1 if the file cannot be opened. |
| file_read_bytes_at(path, byte_offset, count) | Exactly count bytes from byte_offset, uncached. A window outside the file terminates with status 2: check file_size first. Use it to read and checksum large files in pieces. |
| list_new(n, value) | A numeric list of exactly n copies of value in one allocation. Appending grows by doubling and keeps every old block until the function returns, so prefer list_new for large buffers. Negative n terminates with status 2. |
| net_listen(host, port) | A TCP listener on a dotted IPv4 address (use 127.0.0.1 for local-only services; host names are refused) and port 0..65535, where 0 picks a free port. Returns a handle, or -1 if the address cannot be bound. The port is never shared with another live listener. At most 127 sockets are open at once. |
| net_port(handle) | The bound local port, or -1. |
| net_accept(listener) | Waits for the next connection and returns its handle, or -1. |
| net_connect(host, port) | A TCP connection to a dotted IPv4 address, or -1 (refused, unreachable, or port 0). |
| net_timeout_ms(handle, ms) | Read and write timeout in milliseconds (0 waits forever). Returns 0, or -1 for an invalid handle. ms outside 0..86400000 terminates with status 2. |
| net_recv(handle, max) | Up to max received bytes as text, or "" when the read timed out, the peer closed or the read failed (see net_status). Bytes that are not valid UTF-8, and NUL, become ?; a character split across reads is completed by the next read. max outside 1..16777216 terminates with status 2. |
| net_send(handle, text) | Sends all of text and returns its byte length, or -1. |
| net_status(handle) | 0 open, 1 the last read or write timed out, 2 the peer closed, 3 error, -1 invalid handle. |
| net_wait(handles, timeout_ms) | Waits until one of the sockets in the list (handles as numbers; 0 or less is an empty place) has data to read, a connection to accept, or has closed or failed. Returns its place in the list, -1 when timeout_ms passed first (-1 waits for ever), -2 for an empty or too long list (more than 4096), an unknown handle or a failed wait. Uses poll on Linux and macOS and WSAPoll on Windows. |
| net_wait_many(handles, ready, timeout_ms) | The same, and every ready place gets 1 in ready (others 0), which must be as long as handles. Returns how many are ready, 0 after the timeout, or -2. |
| net_close(handle) | Finishes sending, closes the socket and returns 0, or -1 for an invalid or already closed handle. A closed handle is never reused. Do not close a handle while another task is blocked on it. |
| http_download(url, path) | Streams an https URL to disk without holding it in memory and returns the file size in bytes. The body goes to `path.part`. It is renamed to `path` only when the byte count matches the server's length, replacing any old `path`. If a `.part` exists, the call resumes it with an HTTP range request. A server that ignores the range restarts from zero, and a resumed reply must start at the `.part` size and name the full length. A 416 reply finishes the `.part` only when its `bytes */TOTAL` equals the `.part` size; another total means the remote file changed, so the `.part` is discarded and the download starts again once. A 416 without a total is refused (-1416). Redirects are followed up to 10 times, and only to https URLs. Failures return -1 invalid URL, non-https scheme, redirect to http or bad path; -2 connection, TLS or read failure; -3 file error; -4 file not complete yet (the body ended early, or the server sent only part of the remaining range); -(1000 + status) for any other HTTP status (-1404 for 404). Every failure after the request is sent keeps the `.part`, so calling again resumes. Connect timeout 30 s; each read may wait 120 s. Native programs use `std_http_download` of `std.http`, written in AGILANG with its own TLS (trusted roots from `SSL_CERT_FILE`, the system bundle or the built-in Mozilla list, and the proxy from `HTTPS_PROXY`), so they need no runtime library for it; a directory as `path` gives -3 there. The C backend uses the Rust runtime library. Checked by `bench/download` in CI. |
| gz_decompress(src, dst), bz2_decompress(src, dst) | Stream-decompress a gzip or bzip2 file to `dst` and return the decompressed size. Every member or stream is read, so concatenated `.gz` files and multistream `.bz2` dumps decode completely. Output goes to `dst.part` and is renamed only on success. Returns -1 when an argument is empty, `src` is not a file, or `src` is `dst` or `dst.part`, -3 on a file error, and -5 when `src` is corrupt, truncated or not that format (gzip CRC-32 and length, and every bzip2 block and stream CRC, are checked). On failure the `.part` is removed and an existing `dst` is left as it was. Written in AGILANG (`std/compress.agi`, part of every program): no library and no system zlib are needed. Randomised bzip2 blocks (bzip2 0.9.0 and earlier) are refused with -5. |
| file_write_bytes(path, xs), file_append_bytes(path, xs), file_rename(src, dst) | Return 0 on success or 1 on I/O failure. Writing truncates; appending creates or extends a file without rewriting previous content. Both validate all bytes before modifying the file. For checkpoints write a separate temporary file in the destination directory, check write status, then replace via rename. |

Invalid input, unavailable clocks, failed reads and short weight windows terminate with status 2. This first version does not provide recoverable read errors. Lists expand to eight bytes per item. Keep windows small. Generated numeric arrays, nested numeric arrays and dynamic strings use call-scoped storage. Scalar, string, numeric-list and void function returns reclaim temporary allocations; returned strings and numeric arrays survive in the caller, and composite-returning functions inherit the caller's scope. Text including HTTP responses is copied before the runtime response buffer can be reused. This is not a tracing garbage collector or general ownership model: use short helper functions for long-running loops and do not rely on automatic reclamation within a single long-lived call. Avoid unbounded loops allocating new buffers until reclamation is available. Windows paths and arguments use the current narrow system encoding. Use ASCII paths and UTF-8 redirected input for portable tests.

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

## Numeric operations used by byte tokenizers

- G-32. Arithmetic with inferred i64 literals uses 64-bit operands in generated C. The expression `65535 * 65537` evaluates to `4294967295`. This does not add arbitrary precision or overflow checking beyond the selected integer type.
- G-33. Decimal floats accept an exponent with optional sign, including `1.0e300`, `1E+3` and `25e-2`. Missing exponent digits and non-finite f64 literals produce a diagnostic.
- G-11. Integer `%` has the precedence and left associativity of multiplication and division. Operands must have matching integer types. The remainder follows truncation toward zero, so `-17 % 5` yields `-2`. Remainder by zero exits with status 2. The minimum signed integer modulo -1 yields zero.

Run `agilang run examples/native/tokenizer_numbers.agi` to check the generated executable.

## Bounded data-loading cache

Enable the cache in each training worker that repeatedly reads immutable
corpus files or model-weight windows.

```agi
let status = file_cache_configure(67108864)
let weights = file_read_f32le("weights.bin", 0, 4096)
let again = file_read_f32le("weights.bin", 0, 4096)
print(file_cache_hits())
file_cache_clear()
```

- `file_cache_configure(max_bytes)` returns 0 on success or -1 for an invalid
  budget. Zero disables caching (the default). Configuration clears entries
  and resets the hit counter.
- `file_cache_clear()` releases retained entries and keeps the current budget
  and cumulative hit counter. `file_cache_bytes()` reports retained allocation
  bytes and `file_cache_hits()` counts successful read hits.
- Both file read builtins reuse matching path strings, byte offsets, counts
  and data formats. Float32 reads also reuse fully contained ranges of a
  cached float32 window at the same four-byte alignment. The cache stores decoded doubles and copies returned
  arrays into the caller's existing allocation scope, so edits to a returned
  array never change the cache or another returned array.
- Each thread has its own byte budget, limited to 64 entries, evicting the
  least recently used entry when space is needed. Oversized entries and
  cache allocation failures use the normal read path. Main and worker exit
  reclaim retained cache allocations. Caller-owned arrays and allocator
  overhead are outside this cache budget.
- This is an opt-in snapshot cache for immutable or versioned data. Native
  file writes and successful renames invalidate cached entries across threads
  on the next lookup; writes with partial output also invalidate. External
  changes, working-directory changes and writes through other APIs require
  explicit clearing in each reader. Coordinate concurrent writers/readers
  separately. Use uncached reads for mutable data requiring external freshness.
- Cache hits avoid file open, seek, read and decoding, but still copy the
  decoded data. Benefits depend on repeated ranges and memory bandwidth.
  Sequential one-pass scans generally do not benefit.

The device-free C regression reports a timing comparison for 200 repeated
512 KiB float32 reads after a warm-up. It also checks mutation isolation,
range keys, eviction, byte limits, disabled caching and write/rename
invalidation across threads. Windows and Linux CI run the language-level
`file_cache_probe.agi` with an expendable scratch filename.


## Incremental data entry and write-through caching

With caching enabled, a successful whole-file byte write warms the writer's
cache for subsequent whole-file byte reads if the snapshot fits its budget.
This avoids reopening and decoding the file. A successful read returns an
independent copy; negative-zero byte inputs use the ordinary read path so
the decoded byte always has a positive zero representation. Files must still
be immutable between native writes or explicitly cleared after external changes.

For append-only corpus ingestion, batch records before calling
`file_append_bytes(path, xs)`. The function validates the whole list first,
creates the file if absent and appends to the end if present. It returns 0
on success or 1 on an I/O error; invalid bytes terminate with status 2.
As with file_write_bytes, concurrent readers and writers need coordination,
a failure may leave partial output, and fclose does not guarantee
power-loss durability. Appends invalidate read caches instead of retaining
an unbounded in-memory log. Do not use this as a transactional database or
replace atomic checkpoint saves with appends.

For overlapping training windows, read a larger aligned float32 window
within the cache budget before requesting contained slices. The smaller
requests avoid repeated decoding and disk access. Requested data is still
copied into caller-owned arrays.

The C regression benchmarks 200 overlapping windows and 200 incremental
256-byte batches, comparing appending with rewriting the growing file.
These are synthetic workload measurements, not an end-to-end training
speed guarantee. For transactional key/value entry use AGIDB transactions
to stage several puts and commit once.
