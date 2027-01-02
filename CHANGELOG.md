# Next

- Ownership batch 3 (AGMEM-016I-07 to 09):
  - Value semantics on native and C: a callee that grows a list in a struct parameter now gets its own copy, as on C. Before, native changed the caller's list. examples/native/value_semantics_probe.agi checks this.
  - Every declaration gets a unique name before the check, so shadowing no longer hides state.
  - Loops are checked to a fixed point; a guard reports E2499 instead of stopping after 8 passes.
  - Leaks (E2414) are reported at returns, function and block ends, break/continue and throw.
  - Overwrites of owned handles are refused (E2415).
  - Release outcomes are tracked: after a failed release the handle still owns its tensor and can be retried.
  - `h <= 0` after `gpu_tensor_new` means the handle holds no resource.
  - tests/ownership.rs now has 44 refused and 15 accepted programs.
  - Fixed: library_probe leaked a tensor on its failure paths.
- Borrowing (AGMEM-016I-04/05/06):
  - New borrow types: `&handle<T>` (read) and `&mut handle<T>` (read and change). The parser writes them as `borrowed<T>` and `borrowed_mut<T>`, which are the same type as T underneath.
  - Borrows cannot move or release (E2405), and a shared borrow cannot change the tensor (E2408).
  - Conflicting uses end earlier borrows, and using an ended borrow is E2407. So a borrow never outlives its owner or its container.
  - Giving one owner to one call twice when one of the two changes, takes or releases it is E2406.
  - A borrow of a local can't be returned or kept (E2409). Taking ownership out of a list or field is E2410, and borrowing a new handle nobody owns is E2412.
  - An inner function that escapes keeps what it captures: releasing or moving those handles afterwards is E2411.
  - Tests: tests/ownership.rs now has 35 refused and 10 accepted programs; ownership_probe covers borrows.
- Fixed (native): a list held in a parameter's memory (a struct field) that grew inside a call was freed when the call ended, so the caller read released memory. The memory check at level 3 found it, and bench/memory/boundary/clean_growth.agi now covers it. The C backend does not show the growth to the caller at all; that is a separate difference between the backends.
- AMI Nano:
  - The GPU kernel wrappers take `&handle<GpuTensor>` (inputs) and `&mut handle<GpuTensor>` (outputs) instead of plain i64.
  - Accessors return `&mut handle<GpuTensor>`.
  - The embedding wrapper is split, so gather and scatter each say which tensor they change.
- Ownership of handles (AGMEM-016I-01/02/03):
  - The compiler follows every `handle<T>` variable through branches, loops, `try`, inner functions and generators.
  - New errors: use after move (E2401), use after release and release twice (E2402), possibly moved or released (E2403), moved inside an inner function (E2404).
  - Handles can no longer be stored as floats (E2036). `gpu_tensor_kernel` takes a typed handle list; older f64 lists still compile.
  - Tensor numbers stop at 2^53, so they stay exact in lists.
  - Tests: tests/ownership.rs (17 refused, 8 accepted) and examples/native/ownership_probe.agi (in CI, both backends, ARM64).
- Fixed: a function that appended to a global list freed the list's new storage when it returned (use after free, found by ASan). This happened on the C backend; on native the AMI GPU training tests failed with it. Growing a global list now keeps its storage.
- Fixed (C backend): `print` and `str` of a handle.
- AMI Nano, in its own repository:
  - GPU handles no longer go through f64 descriptors. They are kept in typed lists and structs: training tensor sets, kernel handle lists, KV pages, paged KV, decode and paged attention workspaces, Qwen GPU, layerwise, and a typed registry for the training workspace.
  - Leaks fixed on failed fills.
  - `train_gpu_release` no longer releases ws[20] and ws[22], which are an offset and a size, as tensors.
- Address kinds and handles (AGMEM-016H-01/02/03/05):
  - New types: `physaddr`, `virtaddr` and `handle<T>`.
  - Hardware builtins take virtual addresses; CR3 takes a physical one. `phys_to_virt` and `virt_to_phys` convert between them.
  - GPU tensors are `handle<GpuTensor>`. Arithmetic on a handle is refused (E2035), and handles of other kinds do not mix.
  - Both kernels type their multiboot, framebuffer, memory map and page table addresses. Both still boot.
  - Tests: crates/agilang-compiler/tests/address_kinds.rs (11 refused, 3 accepted).
  - Allocator boundary: bench/memory/boundary.sh, in CI. It covers double free, write after release, write past the end, write before the start, and interior release.
  - Memory checks, levels 1 and 2: writes after release were found only with a quarantine limit. They are now found at exit and when a block leaves the ring.
  - Fixed: at level 1, a write to a released block's first word changed its size class unnoticed; the class is now mixed with the poison. A fault found at exit no longer crashes (it exits 70).
  - Handles are signed 64-bit numbers in both backends, so a failed `gpu_tensor_new` (negative status) still compares below 0; addresses stay unsigned.
  - AMI Nano (its own repository) types its GPU tensors as handles. docs/TENSOR-OWNERSHIP.md there describes owned, borrowed, view, GPU and shared storage.
- Typed storage (AGMEM-016H, part): SQL prepared plans and the statement handle table are typed structs (SqlPlan, SqlPlanColumn, SqlPlanIndex, SqlHandleSlot) instead of mixed i64 words; AGIDB entries, hash slots, B+ tree nodes, files and sessions are typed (StdDbEntry, StdBtNode, typed pointer tables; removed keys marked by a sentinel entry, not the number 1); the HTTP visit table holds typed pointers; number narrowing in stdio, hash and regex no longer passes through pointers. The AGIDB002 file format is unchanged (files written by the previous and new compilers read the same either way). docs/OWNERSHIP_TYPES.md sets the rules for owned/borrowed/slice/handle/region types (016I) before they are implemented.
- Struct-copy ownership (AGMEM-016G): a struct copy gets storage of its own and shares what its fields lead to (as both backends do), followed field by field for copies, parameters, loop elements, values read from memory and `try` boxes; field paths for stores into parameters; a list's own memory kept apart from what its elements lead to. The strict region check now passes std.sql, AGIDB and every example (0 errors, from 5; 23 at 9ffbe39); it stays opt-in until AGMEM-016H/I. Five more region test programs (shallow copies refused, independent copies accepted). docs/PYTORCH_PARITY_AND_ADVANTAGES.md tracks PyTorch parity and AGILANG's native advantages.
- Ownership analysis (AGMEM-016B/D/E, part): numbers read through memory are kept apart from that memory (`READ` markers, number-only stores in summaries); number fields record where addresses are written, so an address kept in a `uintptr` or `i64` field is checked like a pointer; struct variables and returned structs are followed field by field; stores carry the kind of memory they write, and parameters that cannot reach it are not written; punned pointers (memory seen as another type) read and write anything. The strict region check now gives 5 errors in std.sql (from 23), all from one cause in `sql_run_region` (docs/NATIVE_BACKEND.md); it stays off by default. New tests: crates/agilang-compiler/tests/regions.rs (7 programs refused, 1 accepted); bench/memory limits tightened (1M prepare/finalize cycles, 1M exceptions, 10M struct operations under 1 MB in use, by the allocator's count; CI runs the full 1M cycles).
- `uintptr` (AGMEM-016A): a type of its own for addresses as numbers; `to_addr` gives it; address arithmetic with `i64`/`u64` offsets and masks keeps it, the distance between two addresses is an `i64`; it converts to and from other whole numbers where asked, so existing code compiles (examples/native/uintptr_probe.agi). The ownership analysis keeps following addresses through conversions; distances lead nowhere; whole numbers stored in memory are kept apart from the memory it holds; region functions return what they compute (a handle from `agidb_open` no longer counts as memory). The strict region check still refuses std.sql (23 errors, causes in docs/NATIVE_BACKEND.md) until std moves its address arrays to `uintptr`.
- Native allocator (AGMEM-014): blocks of up to 16 KiB from per-class spans of 256 KiB owned by one thread, with a per-thread cache of released blocks; empty spans beyond 16 MiB give their pages back to the system (madvise, VirtualFree), `mem_trim()` at once; blocks released by other threads go to their span's own list; large blocks in whole pages, a few kept for reuse; `AGILANG_MEM_TRIM=0`. After deleting half of 1,000,000 rows and reopening: 633 to 160 MiB. 150,000 prepared inserts in one loop 59 to 44 MB. Speed within noise (10,000 inserts 56 to 57 ms, JSON 22 to 23 ms, best of 15).
- Streaming UPDATE and DELETE (AGMEM-015): row numbers listed first (8 bytes a row), then 64 rows at a time, each read, judged, changed, checked and written in a region; same rows and values as before, and an error in any row still undoes the statement. DELETE of 500,000 of 1,000,000 rows: 897 to 495 MB peak.
- Memory checks (AGMEM-013): level 2 red zones before and after every block, block numbers in errors, `AGILANG_MEMCHECK_STOP=n`; `AGILANG_MEMCHECK_QUARANTINE=MB` for levels 1 and 2 (released blocks reused after a check that they were not written); memory faults reported on Linux x86-64 and ARM64 (exit 70).
- AGIDB memory breakdown: the lines are MB, the process MiB (297 MB = 283 MiB of 285 MiB resident).
- Fixed: in 333b5f5 a prepared `SELECT *` run through `sql_run` added its columns to the statement inside the statement's region, so a second run read freed memory (AddressSanitizer; found by the new region check). Statements now run on their own copy of their expressions, which also stops a prepared `SELECT *` growing every run.
- SQL streaming (AGMEM-011): `count(*)` of a table from its kept row count; one-table aggregates folded 64 rows at a time in regions; scans, UPDATE and DELETE keep only the rows that pass, and write each row in a region; DELETE and UPDATE read the referencing tables once per statement (a DELETE of 20,000 rows in a transaction 1.3 s to 60 ms). 150,000 rows: `count(*)` 406 ms to under 1 ms, `sum` 379 to 128 ms and 315 to 48 MB (examples/native/sql_stream_probe.agi).
- Region checks (AGMEM-012, E2301): region functions must use region_begin, region_switch and region_free as statements, once, in order, and not return before releasing; `AGILANG_REGION_STRICT=1` also follows region memory through calls (not on by default yet: it still refuses std.sql).
- Native memory checks (AGMEM-013): `AGILANG_MEMCHECK=2` checks writes past the end of blocks, `=3` (Linux) gives every block a guard page and unmaps it when released; errors exit with 70; tasks inherit the level; `AGILANG_MEMPROFILE=1` prints blocks given out, released and live at exit; `mem_stats`. examples/native/memory_random_probe.agi: randomized lifetimes, also in tasks, at every level.
- Native allocator: size classes of 32, 48 and four a doubling (at most a fifth wasted, not half). AGIDB: B+ tree nodes of 125 keys (2 KiB blocks) and full leaves for keys that come in order; `agidb_memory`. 1,000,000 rows 378 to 285 MB, 150,000 prepared inserts in one loop 60 to 46 MB (bench/memory/footprint.agi accounts for every byte).
- Memory (AGMEM-001): std.sql runs each statement in a region of memory of its own (`region_begin`, `region_switch`, `region_free`, `text_copy`), released when it ends, also after errors and rollbacks; the caller gets a copy of the result. 150,000 prepared inserts in one loop peaked at 728 MB, now 60 MB; 10,000 inserts 60 to 53 ms.
- Memory (AGMEM-005): prepared statements hold generation-tagged handles in a bounded, reusable table instead of a 16-byte cell kept forever; finalized statements and copies are refused (08003), finalizing twice does nothing, a slot at the last generation is retired (examples/native/sql_handle_probe.agi). 1,000,000 prepare/finalize cycles: 4 GB to under 1 MB, one slot.
- Ownership analysis (AGMEM-002/004, escape.rs): `try` bodies are read precisely (a new value for a variable apart from a store through it); text, numbers from builtins, never-assigned number globals and whole-number struct fields (per field, program-wide) no longer count as memory; coroutine resumes keep their memory. Loop turns give back memory around calls that store nothing (quiet functions) and around such `try`s. 1,000,000 exceptions 96 MB to under 1 MB; 1 GB of JSON in 1 MB documents 2.6 GB (at 64 MB) to 50 MB, parsing about twice as fast.
- `AGILANG_MEMCHECK=1`: native programs poison released memory, never reuse it and stop on a second release. bench/memory/run.sh: stress tests with peak memory limits, run in CI.
- Native programs on Linux and Windows now have the whole language: GPU tensors, `ad_*`, AGIDB, sound, packed tensors, the file cache, `sys_memory`, downloads and `extern fn`, without a C compiler. See `docs/NATIVE_BACKEND.md`.
- Sound works on Linux, through ALSA.
- Native programs are faster: automatic vector loops, lists kept in registers, short functions in place, a faster `exp` and matrix products on all cores.
- Added `std.cpu` (parallel loops, matrices, SGD, Adam, AdamW, RMSProp) and the builtins `vec_dot`, `vec_add`, `cpu_count` and `list_ptr`.
- std.sql (AGP-005): prepared INSERTs run from a compiled plan kept in memory of their own (`sql_finalize` gives it back), checked against the stored definition without copying it; the same results, errors and files as the general path (examples/native/sql_plan_probe.agi). 10,000 prepared inserts 95 to 63 ms, allocations 2.83 to 0.74 million.
- JSON (AGP-006): null, true/false, numbers and text live in the value itself; only arrays and objects have a body. Decimals of up to 15 digits are read without making text (Clinger's fast path, exact). bench/json 25 to 23 ms, allocations 2.40 to 1.35 million (examples/native/json_compact_probe.agi).
- AGIDB: `agidb_same` and `agidb_peek` read values in place; the table's hash and key comparisons go eight bytes at a time.
- Native compiler: a return checks inline whether anything needs giving back before calling the runtime.
- C backend: compiled with `-fwrapv`, so whole numbers wrap on overflow as in the native backend (a generator that relied on wrapping gave other numbers through C).
- Native compiler (AGP-004): loops that cannot change their `List<T>`s read items and length once; counted loops that push numbers make room once and keep the length in a register (the sieve's fill 53 to 14 ms); `return f(..)` and `return x + f(..)` become loops in functions that return whole numbers and make no memory, with the remaining self call placed once in itself (fib(32) 12 to 5 ms, examples/native/tail_probe.agi); vector loops do four vectors a turn.
- Native compiler (AGP-003): loops that do the same to the next elements run on 128-bit vectors (SSE on x86-64, NEON on ARM64) for f64, f32 and 8- to 64-bit whole numbers, in pointers, number lists and `List<T>`, in `while` and `for range` loops, with counter values and whole-number sums; each element gets the plain loop's bits (examples/native/simd_probe.agi). Byte searches (text length, JSON text) read 16 bytes at once within a memory page. A List<f64> matrix product 48 to 8 ms, filling 100 MB 67 to 25 ms, the length of a 1 MB text 71 to 10 ms. `AGILANG_SIMD_REPORT=1`, `AGILANG_NO_SIMD=1`.
- bench/compare: the same kernels in AGILANG, C, C++, Rust, Go and plain Python, with matching checksums; CI runs it after every push.
- std.sql: the next row number comes from whichever record is newer, the counters record or the definition, so rows added by a writer from before 71ece38 keep their numbers; ADD COLUMN ... NOT NULL checks the rows themselves instead of the counter.
- Native compiler: `x[i]`, `x.push(v)`, `x.size()`, `x.is_empty()` and `for v in x` of `List<T>` are made in place, calling the method only for negative or wrong indexes, full lists and non-number elements; the same results (examples/native/list_fast_probe.agi). A sieve over `List<bool>` 442 to 150 ms, a `List<f64>` matrix product 476 to 48 ms (bench/loops).
- Native compiler: multiplication by 2^k ± 1 is a shift and an add; `& 0xff`, `& 0xffff`, `& 0xffffffff` are zero extensions; functions start on 64-byte lines (about 5% larger files). A byte hash 174 to 103 ms.
- std.sql: a table's counters have their own record (`sql:n:TABLE`), so writing rows no longer rewrites its definition; definitions are read without JSON when in the usual form. 10,000 inserts 290 to about 105 ms, 10,000 key lookups about 175 to 90 ms. Older files still open (their counters come from the definition).
- AGIDB: a commit or a file being opened makes room in the table for all its keys first; before, their slot order made lookups take hundreds of steps. Rewritten files are in key order. Opening a 20,000-key file 32 to 16 ms.
- `std.sql` (docs/SQL.md): SQL in AGILANG over AGIDB: tables, indexes, NOT NULL, PRIMARY KEY, UNIQUE and FOREIGN KEY, JOIN and LEFT JOIN, GROUP BY, HAVING, ORDER BY, LIMIT, DISTINCT, transactions, prepared statements, ALTER TABLE and EXPLAIN. It gives SQLite's answers to the 22 queries of bench/sql.
- AGIDB keeps its keys in a B+ tree: ordered scans and `agidb_scan_from` / `agidb_key_list` for pages of keys.
- Fixed: after a transaction of more than 1 MiB, AGIDB could rewrite its file before the transaction reached the table, leaving a file without it until the last handle closed. The rewrite now comes after.
- Fixed: AGIDB's record checks and gzip's bit reader read 8-byte words at any address; they use the new `load_le64(pointer, offset)`, which is defined for every alignment (UndefinedBehaviorSanitizer found it in the C build).
- Pools for PostgreSQL and MySQL connections (`pg_pool`, `my_pool`): leases with a time limit, transactions, failed connections left out.
- AGIDB in AGILANG (docs/AGIDB.md): `agidb_*` no longer needs the Rust library on either backend. Records with CRC-32 appended and synced per write or transaction, crash recovery, conflict-checked transactions, replaced and deleted values left out of the file (not secure erasure of the storage), compaction, AGIDB001 conversion; `agidb_count` and `agidb_compact` are new. 20,000 durable puts: 31.5 s before, 2.5 s now.
- `std.postgres` (docs/POSTGRES.md): PostgreSQL's wire protocol with SCRAM-SHA-256 and verified TLS, parameters sent apart from the SQL, SQLSTATE errors; no client library.
- `std.mysql` (docs/MYSQL.md): MySQL's protocol with caching_sha2_password and mysql_native_password (SHA-1 written in AGILANG), verified TLS, server-side prepared statements with binary rows; no client library.
- `stream_sync(stream)` puts written data on the disk (fsync, FlushFileBuffers).
- Batch B (native compiler): loops that only move elements become one memory move when the result is the same; memory moves use 64-byte vector steps; allocation finds its size class with one instruction; `--cpu native` uses the build machine's processor extensions. bzip2 decompression 3.0 s to 2.1–2.3 s for 50 MB.
- JSON and text: `text_span(pointer, count)` makes a text in one allocation and one copy; maps keep entries and slots in one block starting with room for 4 and hash a key once per `put`. The JSON benchmark: 48–51 to 33–35 ms native, 55 to 35 MiB.
- `--target aarch64-macos`: signed Mach-O executables that call libSystem, with no C compiler (output, files, memory, clocks, random, exit; no threads or sockets yet). `auto` still uses C on macOS.
- JSON is faster: plain text and whole numbers are read and written in one piece, and `TextBuilder` adds bytes without a call (`add_int` and `reserve` are new). The JSON benchmark went from 68–71 to 48–51 ms per round native and from 45–48 to 32–34 ms through C, with less memory (bench/README.md).
- `http_download` in native programs is written in AGILANG (`std_http_download` in std.http): it streams to the file over AGILANG TLS, with the same resume, 416, redirect and error rules, and needs no runtime library. `std.http`'s own `http_download` is now this streaming one and returns the same codes instead of throwing. Checked in CI by bench/download.
- `gz_decompress` and `bz2_decompress` are written in AGILANG (std/compress.agi, in every program) instead of Rust: native programs no longer need the runtime library for them. Same results and error codes; see bench/README.md for speed.
- Native backend: number constants that are never changed are used as immediate values; structs that a function only reads are read in place; small functions that read fields through pointers or call functions that make no memory are placed in their callers.
- Added `std.pool`: connection leases with timeouts, and `agidb_transaction` that always commits or rolls back and gives the connection back (docs/POOL.md).
- `net_wait` and `net_wait_many`: wait for several sockets at once (poll, WSAPoll). A program can hold 4095 sockets instead of 128.
- `std.http`: `http_serve_async(server, count, handler, keep_alive = true, capacity = 1024)` serves many connections on one thread; idle and half-sent connections no longer hold up others.
- Native backend: a loop turn gives its memory back at its end when nothing made in it is kept (lower/release.rs). The JSON benchmark's peak memory fell from 353 MiB to 70 MiB.
- `std.http`: `http_serve_parallel(server, workers, count, handler, keep_alive = true)` serves on several workers and keeps connections open (up to 100 requests, 2 s idle). `http_serve` is unchanged. Benchmarks in bench/README.md.
- Added `std.diag`: bounded, redacted diagnostics that never block or throw (docs/DIAGNOSTICS.md).
- Native Linux programs carry a symbol table for profilers and debuggers.
- Native backend: `vec_dot` and `vec_add`/`vec_axpy` with 1 or 4 rows are generated in place; functions of the form `let x = e; return x`, void one-liners and small branching functions without loops are placed in their callers. The tape training benchmark went from 2.9 s to 2.14 s (C: 2.1 s).
- Added `vec_axpy`, the same as `vec_add` under a name programs rarely define themselves (Ami Nano has its own `vec_add`).
- The Vulkan runtime packs KV caches as Q4, FP16 and BF16 (kernels 20 and 21).
- Fixed C code for programs that use both `try` or tasks and `gpu_matmul`.
- Added https in AGILANG, without C, OpenSSL or packages: `std.http` has a client and a server for http and https, and `http.get` and its relatives work in native programs. Names are looked up natively. See `docs/SECURITY_AND_HTTPS.md`.
- Added `std.security` (passwords, encryption, signed tokens, login codes, safe web pages), `std.crypto`, `std.curves`, `std.x509`, `std.tls` and `std.roots`. `std.hash` is faster and has SHA-384, SHA-512 and `sha256_file`.
- Added the builtins `net_lookup`, `net_read`, `net_write`, `random_fill`, `co_drop` and `fn_keeps`.
- Functions now release their memory in many more cases, so that long loops and servers do not grow.
- A comma may follow the last value of a list or object, `", ".join(names)` works, and a function may end with a `while true` that never breaks.
- Added a native backend that writes Linux (x86-64, ARM64) and Windows executables without a C compiler, assembler or linker, with a runtime written in AGILANG. It is the default; programs that need a feature it lacks use the C backend automatically. `--backend` or `AGILANG_BACKEND` chooses one. See `docs/NATIVE_BACKEND.md`.
- Kernels build with the compiler alone: targets `x86_64-kernel` and `x86_64-agi`, and `--with` to put programs inside a kernel. The standalone build lives under `kernel/native/`. The disk loader and branded boot remain in `kernel/`.
- The native backend supports tasks, channels, TCP networking and JSON objects on Linux and Windows.
- Classes with typed fields now compile to machine code: fields with defaults, methods, `init`, single inheritance, overriding and `super`. Classes without typed fields keep their framework meaning. See `docs/CLASSES_AND_NUMBERS.md`.
- Added the number types `i8`, `i16`, `u8` and `u16`. Arithmetic wraps to the type, and a constant that does not fit is a compile error.
- Added generic classes, structs and functions (`class Box<T>`), and `List<T>`, `Map<K, V>` and `Set<T>` for values of any type.
- Added functions inside functions, `fn(x) => x + 1`, and closures that share their variables. A value of type `fn(...)` is now the address of a closure instead of a machine code address.
- Added `try`, `catch`, `finally` and `throw` to compiled programs. Failures of the runtime, such as an index outside a list, can be caught.
- Added `async fn` and `await`: tasks that take turns on one thread.
- Added methods of text (`split`, `replace`, `trim`, ...), `f"{x}"`, JSON (`json_parse`) and `std.http`, a web server and client for plain HTTP. All of them are written in AGILANG and work in both backends. See `docs/PYTHON_AND_JAVASCRIPT.md`.
- Added enums that hold values and have methods, `match` on numbers, text and `bool` with `|` and `if`, tuples, optional values (`T?`), interfaces, `static fn`, classes that extend generic ones, and generators with `yield`.
- Added default values, named arguments and `...values` for functions, slices, `in`, `a if c else b`, list comprehensions, `//`, `**`, chained comparisons, `"""` text, `assert`, `pass` and calls over several lines. `not a == b` now means `not (a == b)`.
- Added `std.regex`, `std.dates`, `std.files`, `std.csv`, `std.random` and `std.hash`, written in AGILANG.
- Added unions, arrays inside structs, `scanf`, `sscanf` and `fscanf`, and `extern fn` for functions of C libraries.
- Merged the native collections, scanning, special mathematics and kernel work. `lgamma` is now exact to the last digits next to 1 and 2.
- Fixed the C backend: `print` with several calls in one line did not compile, text with `??(` was changed, and field names such as `float` were refused. Kernels built through C stop on a failed check instead of needing `fprintf`.
- The C backend now evaluates operands and arguments from left to right, and reports a division by zero of whole numbers. Both were undefined in C before.
- Fixed `append` to a list inside an object, which could release the list too early.
- Fixed the product of two `u16` values in C, object keys with control characters in native JSON, native programs that took a failing standard input for its end, and lines above 1024 bytes in kernel programs.
- Added pointers (`ptr<T>`, `&x`, `null`, pointer arithmetic, `size_of`), memory the program manages itself, functions as values (`fn(i64) -> i64`) and variables outside functions.
- Added `std.ctype`, `std.string`, `std.stdlib`, `std.stdio`, `std.math` and `std.time`: the C standard library written in AGILANG, with the same names and results, for both backends. `printf` checks its arguments when compiling. See `docs/C_IN_AGILANG.md`.
- Structs in native programs now have the same layout in memory as in C.
- Fixed `sleep_ms` in native Windows programs, which rounded short sleeps up to the 15.6 ms system tick.
- The C backend now accepts structs that use an enum or a struct declared later.
- Added `agilang build --target` for building for another supported system.
- Added an explicit production-readiness gate covering formatting, Clippy, compatibility audit, native-only policy, full workspace tests, release build, runtime diagnostics, and an actual `.agi` compile-and-execute smoke test.
- Added macOS x86_64 and Apple Silicon native toolchain target support in the build/runtime manifest layer.
- Updated the native hello-world smoke example to the current 0.7.0 runtime version.
- Fixed native codegen for strings: `+` now concatenates (`agi_string_concat`) and `==`, `!=`, `<`, `<=`, `>`, `>=` compare contents (`agi_string_compare`) instead of emitting C pointer arithmetic and pointer comparison.
- Fixed diagnostics from imported modules being rendered against the entry file (wrong path, line and caret). Spans now carry a file id and imported sources are registered for rendering.
- Framework projects (an `agilang.toml` with a `[routes]` section, as created by `agilang new`) no longer try to compile `bootstrap/app.agi` as a standalone native program: `agilang check` and `agilang build` validate routes and views, and `agilang run` starts `agilang serve`. Passing an explicit file (`agilang build src/main.agi`) still compiles natively.
- Fixed `agilang-package` failing to compile (missing semicolon), which broke `cargo test --workspace`.
- Fixed Linux build of `agilang-build` (`installed_runtime_candidates` mutated a non-`mut` vector).
- Health endpoint and LSP `serverInfo` now report the real toolchain version instead of a hardcoded `0.5.0`; the generated `ApplicationServiceTest` no longer asserts a version that contradicts its own service.
- Synchronized `Cargo.lock` with the 0.8.0 workspace manifests.
- Implemented native `for x in xs` and `for i, x in xs` loops. Codegen previously emitted `/* unsupported for-in loop */` and silently skipped the loop body, so `examples/native/arrays.agi` and `bootstrap-features.agi` computed wrong results. Loop variables are now typed (element type; `i64` index).
- Added unary operators: `-x` (negative literals and negation) and `not x`. Previously `let x: i64 = -1` failed to parse.
- Unsupported native codegen constructs (assignment targets, list literals, for-in iterables) now fail the build with a C `#error` instead of silently compiling to a no-op.
- Bare `array` declarations keep the element type inferred from their initializer.
- Framework server: enforce the per-user session cap with typed AGIDB user IDs, evict same-second sessions deterministically, and isolate integration tests that share global auth state.
- WebRTC capability tests now assert the correct state for both default and `full-webrtc` builds, so `cargo test --all-features` passes.
- Fixed `examples/native/bootstrap-tests.agi` using `//` comments (AGILANG comments use `#`).
- Workspace is clean under `cargo clippy --all-targets --all-features -D warnings` (Rust 1.96).
- Production-readiness gate now runs every self-checking `examples/native` program and a freshly generated framework project.

# Changelog

## 0.8.0 - Native production hardening

- Added deterministic package manifest/lock tooling via agilang-pkg.
- Added native REPL, negative compiler tests and reproducible-build gates.
- Added debugger launch configuration and tagged multi-platform release workflow.
- Expanded production CI gates for package and compiler rejection tests.


## 0.6.0 — Native-only stack and permanent language identity

- Declared Python prohibited from the production runtime, backend, compiler host, model training, model inference, project generation and generated applications.
- Defined AGI as backend/application logic and AGS as the reactive frontend source surface.
- Allowed JavaScript only as generated browser output where the browser requires it.
- Added a Rust-native compatibility audit executable.
- Added the official AGILANG logo to the toolchain and every generated project.
- Added `.agi` and `.ags` language identifiers, TextMate syntax grammars, VS Code package metadata, file associations and editor recommendations.
- Updated the native project generator to emit branding and syntax-highlighting assets automatically.

## 0.2.0 - 2026-07-19

### Added
- Generation-safe opaque handle registry with stale-handle rejection
- Versioned ABI 1.0.0 encoding
- Panic containment at FFI boundaries
- Thread-local structured last-error JSON
- Full primitive constructors/readers
- UTF-8 string and byte-buffer ABI
- Persistent arrays and maps
- Structural equality and tagged JSON conversion
- Bounded asynchronous channels
- Cancellation tokens and cancellable operations
- Sandboxed filesystem policy
- Platform diagnostics and runtime doctor command
- C integration smoke test
- Windows/Linux/macOS CI and release workflows

### Changed
- Rust edition standardized to 2021 for broad stable-toolchain compatibility
- Runtime package version advanced from 0.1.0 to 0.2.0
- ABI type numbering now reserves zero for invalid handles/types

### Security
- Released handles cannot become valid after registry slot reuse
- Rust panics are converted to AGI_PANIC
- Filesystem reads support size limits and configured roots

## 0.6.0-native-compute
- Expanded native tensor operations: reshape, subtraction, Hadamard product,
  transpose, sigmoid, softmax, sum, mean, and checked element access.
- Added reusable native `DenseLayer` and trainable multivariate `LinearModel`.
- Added C ABI v1.1 tensor/model handle registries with deterministic release.
- Added native compute capability reporting with zero Python/WASM requirement.
- Added generated-C list reserve/free/pop/insert/remove and nested-list cleanup.
- Added zero-Python production dependency enforcement script.

## 0.6.0

- Added native hardware discovery and accelerator dispatch policy.
- Added portable native SHA-256, HMAC-SHA256, OS CSPRNG, and constant-time comparison.
- Added reverse-mode tensor autograd and Adam optimizer foundations.
- Added cryptographic and accelerator functions to ABI 1.2.
- Added machine-compute provider/security standard and intrinsic manifest.
