# Native backend

AGILANG can turn a program into an executable by itself. No C compiler,
assembler, linker or runtime library is needed on the computer that builds it
or on the one that runs it.

```sh
agilang build app.agi --backend native
agilang run --backend native app.agi
agilang build app.agi --target x86_64-windows   # from any supported system
```

## Choosing a backend

| `--backend` | Meaning |
|---|---|
| `auto` (default) | Native; the C backend for programs that native cannot build |
| `native` | Machine code directly from AGILANG |
| `c` | Generated C, compiled and linked by the system's C compiler |

When `auto` uses the C backend it says which feature made it do so. That needs a
C compiler and the runtime library; without them the build stops and lists the
unsupported lines. On macOS `auto` still uses C; `--backend native` (or
`--target aarch64-macos`) builds a native macOS program.

`AGILANG_BACKEND` sets the default. `--target` always uses the native backend.

Targets: `x86_64-linux`, `aarch64-linux`, `x86_64-windows` and
`aarch64-macos` (new, see below), plus
`x86_64-kernel` and `x86_64-agi` for operating system kernels and the programs
they run; see `kernel/native/README.md`. Programs need
Linux 3.17 or Windows 10, and on x86-64 a CPU with SSE4.1 (2008 or later).
`--cpu native` (or `AGILANG_CPU=native`) also uses the extensions of the
processor that builds (AVX2, BMI2, POPCNT and others on x86-64); the program
then needs such a processor. The default runs on any x86-64 with SSE4.1.

Loops that only move elements (`a[i + p] = b[i + q]` counting up, or down as
in `a[k] = a[k - 1]`) become one memory move when that gives exactly the same
result; when the ranges overlap the other way, the loop runs as written.

## What it supports

The whole core language: functions, numbers, text, `if`, `while`, `for`,
`match`, structs, enums, numeric and nested lists. Of the builtins: `print`,
`to_string`, mathematics, statistics, lists, text and bytes, files, arguments,
environment variables, standard input, clock and sleep, tasks, channels and
counters, TCP networking, and objects as JSON text.

On Linux and Windows, everything in the language works. `json_encode` and
`json_decode` do not exist in either backend; the prelude has `json_parse` instead.

## Libraries that programs open while they run

Three groups of functions stand on code outside of the program. It is opened at
the first call, so building needs no C compiler and no linker, and a program that
never gets there needs nothing.

- `gpu_tensor_*`, `gpu_matmul` on a GPU and `ad_*` (`agidb_*`, `http_download`, `gz_decompress` and `bz2_decompress` are now AGILANG code)
  use the AGILANG runtime library, which is
  written in Rust. A program looks for `libagilang_runtime_abi.so` or
  `agilang_runtime_abi.dll` beside itself, then in `../lib`, then where the
  compiler had it. `AGILANG_RUNTIME_LIBRARY` names another file. Without the
  library, tensors report status 13, as without a GPU, and `gpu_matmul` with
  policy 0 or 1 uses the processor; the others stop with a message.
- `audio_*` use the sound of the system: winmm on Windows and `libasound.so.2` on
  Linux, which passes it to PipeWire or PulseAudio. `AGILANG_SOUND_DEVICE` names
  an ALSA device. Without sound, opening gives -1. `voice_seal` needs Windows.
- `extern fn` opens the C library that it names.

A Linux program that can do any of this has the GNU C library as its loader. All
others stay static, with no file but themselves.

GPU programs need a runtime library that was built with
`cargo build --release -p agilang-runtime-abi --features vulkan`. For tests on a
machine without a GPU, `AGILANG_SOFTWARE_VULKAN=1` accepts a device in software.

## Speed

Loops over lists and pointers in which every round does the same with the next
numbers run on four numbers at a time, with the results of one by one. Products
on the processor use all cores. `std.cpu` has parallel loops, matrices and the
optimizers `Sgd`, `Adam` (also AdamW) and `RmsProp`:

```agilang
import std.cpu

fn main() -> i32:
    let weights = cpu_zeros(3)
    let slope = cpu_zeros(3)
    let adam = Adam(3, 0.05)
    for step in range(500):
        for i in range(3):
            slope[i] = 2.0 * (weights[i] - to_f64(i))
        adam.step(weights, slope)
    print(weights[2])
    return 0
```

### What the compiler does for every program

- **Lists in place.** `x[i]`, `x[i] = v`, `x.push(v)`, `x.size()`,
  `x.is_empty()` and `for v in x` on a `List<T>` are made in place instead of
  calling the prelude's methods: a bounds check and a load or store. The
  method is still called for what is unusual (a negative or wrong index, a
  full list that must grow, elements that are not numbers or true/false), so
  every case does what it did. Only methods whose body is the prelude's are
  made in place (checked by their shape). `AGILANG_NO_INLINE_LISTS=1` turns
  this off, to compare. `examples/native/list_fast_probe.agi` checks the
  edges on both backends.
- **Cheaper arithmetic.** `x * c` for `c` = 2^k + 1 or 2^k - 1 is a shift and
  an add or subtract (2 cycles instead of 3 on the path that waits for it);
  `x & 0xff`, `& 0xffff` and `& 0xffffffff` are zero extensions, without a
  constant loaded from memory. The bits are the same.
- **Vectors (lower/simd.rs).** A loop that does the same to the next
  elements runs 16 bytes at a time, two vectors a turn: `f64`, `f32` and
  whole numbers of 8 to 64 bits, in `ptr<T>`, lists of numbers and the
  prelude's `List<T>`, in `while i < n: ... i += 1` and `for i in range(n)`,
  with values from the counter (`buf[i] = (i * 31 + 7) & 255`) and sums of
  whole numbers. Each element gets exactly the bits of the plain loop:
  decimals in their own type with the same operations in the same order (no
  fused multiply-add; decimal sums stay one by one), whole numbers only with
  operations whose low bits depend on low bits alone (`+ - * & | ^`, `<<` by
  a constant). Before the vectors run, every list place is checked to be in
  its list for all turns and written places not to overlap others; if not,
  the plain loop does everything and fails where it always did. What is
  left after the whole vectors runs one by one. Four vectors a turn.
- **Searches.** `while test(p[n]): n += 1`, where the test compares the byte
  with numbers (the 0 after text, quotes in JSON, the runtime's text length),
  reads 16 bytes at once whenever they lie in one 4096-byte page, so it never
  reads memory the plain loop could not; near a page's end it goes byte by
  byte. The counter stops where the plain loop stops it.
- `AGILANG_SIMD_REPORT=1` lists the loops that run on vectors;
  `AGILANG_NO_SIMD=1` turns them off. `examples/native/simd_probe.agi`
  checks every width, both loop forms, overlap, aliases, negative and wrong
  indexes, sums and all remainders against plain loops, on both backends.
- **Processors.** Vectors are 128 bits, the width Cranelift generates: SSE up
  to SSE4.1 on x86-64 (every x86-64 processor since 2008; `--cpu native`
  adds AVX, AVX2, FMA and others as encodings of the same 128-bit work) and
  NEON on ARM64. 256-bit AVX and AVX-512 need a code generator that this
  backend does not have yet; the processor is chosen when compiling, not
  checked when the program starts. The kernel target does not use vectors.
- **Loops that cannot change their lists (AGP-004).** In a loop with no
  calls (other than the list methods that only read, and pure number
  functions), no writes through pointers and no assignment to the lists,
  each `List<T>`'s items and length are read once before the loop instead
  of at every element; the bounds check stays. A counted loop
  (`for i in range(n)`, or `while i < n` with `i += 1` once a turn and no
  break, continue, return or inner loop) that pushes numbers to lists makes
  room for all its pushes first (at most 64 Mi elements ahead) and keeps
  each length in a register, writing it back when the loop ends and before
  anything that could fail; a push that finds no room still grows the list
  as before.
- **Self calls (lower/tail.rs).** In a function that returns a whole number,
  takes plain numbers, true/false or pointers and makes no memory,
  `return f(args)` and `return x + f(args)` outside loops become new
  parameter values and another turn (with a running total for x), and the
  one self call left is placed once in the function itself. The calls
  happen in the same order and whole numbers add to the same bits in any
  grouping. fib(32) 12 to 5 ms. `AGILANG_NO_TAIL=1` turns it off;
  `examples/native/tail_probe.agi` checks side-effect order, 32-bit
  wrapping, returns inside loops and functions it must leave alone.
- **Returns with nothing to give back.** A function that makes memory only
  on some paths (an error message, say) checks at its return whether it
  made any, or only the value it returns, before calling the runtime to
  give memory back.
- **Functions on 64-byte lines.** A recursive function ran about 20% faster
  than on 16-byte lines; files are about 5% larger.

Measured in `bench/loops` (bench/README.md): against the C backend, the list
loops (sieve, matrix product) now take 0.3–0.7 times its time, a byte hash
1.9 times and a plain counting loop 1.2–1.3 times. What is left is register
use that Cranelift decides (a copy and a jump at the end of a loop turn) and
vectorising loops that store a computed value, which clang does and this
backend does not yet.

## macOS (Apple silicon, first steps)

`--target aarch64-macos` writes a Mach-O executable with no C compiler and no
linker: `__TEXT`, `__DATA` with a table of libSystem functions that dyld fills
(`LC_DYLD_INFO_ONLY` binds), `LC_MAIN`, `LC_BUILD_VERSION` (macOS 11) and an
ad-hoc code signature (a CodeDirectory with the SHA-256 of every 4 KiB page),
without which Apple-silicon Macs stop a program at once (`macho.rs`).

macOS has no stable system calls, so the runtime's Linux calls go to
`mac_syscall` in runtime.agi, which calls libSystem and translates flags,
clock numbers and error numbers: output and input, files (open, read, write,
seek, rename, remove), memory (`mmap`), clocks, sleep, random bytes and exit.
Variadic functions such as `openat` get their extra argument on the stack, as
Apple's ABI wants.

Not there yet: threads (and so `task_spawn` and the parallel servers),
sockets and `net_wait`, loading libraries, sound and GPU; they fail with an
error instead. The CI builds and runs `system_probe` and the compute probes on
the macOS runner. `auto` keeps using C on macOS until the rest is done.

## Memory of loop turns

Memory a function makes is released when the function returns. In native
programs a loop turn also gives its memory back at the end of the turn (and
before `break` and `continue`) when nothing made in that turn can still be
reached: it is not stored in a variable or a place outside the turn, not passed
to a call together with an outside value other than text, not used by a
function that uses variables outside functions, and the turn starts no task or
coroutine and throws nothing out. `lower/release.rs` has the rule; it is
conservative, so a loop that does not match it keeps the old behaviour.
`examples/native/loop_memory_probe.agi` checks loops that keep values in
every such way. A test build that overwrote freed memory ran every example and
every AMI Nano test with the same results as the C backend.

A turn may also call a function that the ownership analysis
(`crates/agilang-ir/src/escape.rs`) finds *quiet*: it stores no new memory
and none of its arguments anywhere that outlives the call (memory of globals
does not count), starts no task, and returns only new memory. Outside
arguments cannot gain turn memory through such a call. A `try` in a turn is
allowed when its body only gives new values to the variables around it (or
to boxes of numbers). Loops of SQL statements, JSON parsing and exceptions
give back their memory this way (bench/memory).

### Ownership analysis

For each function the analysis finds which memory may be stored behind which
(its arguments, globals, memory it made) and what it returns. It is
conservative: when it cannot follow something (function values, coroutines,
functions of other languages) it assumes the worst. What makes it precise:

- a `try` body's effect is read from its function, and a new value for a
  variable around it (`box[0] = v`) is told apart from a store through that
  variable's value;
- each variable has what it points into, what was stored into that, and what
  it reaches only through text; text is never changed, so nothing is stored
  behind it;
- whole numbers from builtins that make no addresses or handles (such as
  `len`) lead nowhere; new text from a builtin leads only to itself;
- whole-number fields of structs are followed per field across the program,
  so a row number does not take on the memory of a text field in the same
  struct; number globals never assigned are plain numbers;
- a function that calls `region_free` as a statement of its own body is a
  region function: by its contract it keeps nothing it made or was given,
  and returns only memory made after `region_switch`.

`AGI_ESCAPE=1` prints the functions that keep memory and their stores
(`AGI_ESCAPE_ALL=1` also those that store only harmless memory);
`AGI_ESCAPE_FN=name` traces one function; `AGI_QUIET_REPORT=1` names the
functions whose loops give back memory because of quiet calls.

### Addresses as numbers: `uintptr` (AGMEM-016A)

`uintptr` is a whole number of 64 bits, unsigned, for addresses. It is a
type of its own, not a name for `u64`: `to_addr(p)` gives a `uintptr`; a
`uintptr` moved by an `i64` or `u64` (`a + n`, `a - n`), masked (`a & m`,
`a | m`) or shifted is a `uintptr`; the distance between two (`a - b`) is an
`i64`; `to_ptr(a)` makes it a pointer again; and, as with other whole
numbers, it becomes an `i64` where one is asked for (an assignment or an
argument). Fields, lists and arrays can be `uintptr`. Code that kept
addresses in `i64` still compiles. `examples/native/uintptr_probe.agi`.

The ownership analysis follows what an address may lead to through every
conversion (to `i64` and back included): a number made from an address is
not taken for a plain number. What the type lets it tell apart so far: the
distance between two addresses or pointers leads nowhere, and whole numbers
stored in memory are kept apart from the memory it holds, so that nothing is
taken to be written through memory that only a number leads to. std.sql and
AGIDB still keep addresses in `i64` words and arrays; until they use
`uintptr` (AGMEM-016F), whole numbers read from their arrays count as
addresses. Owned, borrowed, slice, handle and region types (AGMEM-016C) are
not there yet.

### Regions

`region_begin()` returns a mark; `region_switch(mark)` makes new scoped memory
start again from the mark and returns the region's newest block;
`region_free(inner, mark)` releases the region's blocks (it first checks that
the mark is below them). Between switch and free the function copies what it
keeps. std.sql runs every statement, and every row it reads, updates or
deletes, this way; AGIDB opens, closes, commits and compacts this way. A
region must not span a coroutine switch.

The compiler checks region functions (error E2301): `let r =
region_begin()`, `let inner = region_switch(r)` and `region_free(inner, r)`
must be statements of the function's body, each once and in that order, with
the mark and value passed on, and nothing may return before `region_free`.
`AGILANG_REGION_STRICT=1` also follows memory through every call with the
analysis above: memory made in the region must not be stored in arguments or
globals, must not be stored there or returned after the switch, and must not
be used after `region_free`. That stricter check found a real use-after-free
in std.sql (a prepared `SELECT *` added its columns to the statement's
expressions inside the region; statements now run on a copy of them), but
std.sql, AGIDB and every example now pass it (0 errors; it gave 23 at
9ffbe39). Each of the 23 was a precision gap of the analysis, closed by a
rule of its own (below), not silenced. It is still opt-in until the typed
address arrays (AGMEM-016H) and the owned/borrowed types (016I) are in; the
full suite, AMI Nano included, passes with it on. None of the 23 was a store
of region memory that the AddressSanitizer runs and `AGILANG_MEMCHECK`
found; the one real case (the SELECT * above) is fixed.

How the analysis follows memory now (AGMEM-016, crates/agilang-ir/src/escape.rs):

- Numbers and memory are apart. A number read out of memory gives the
  numbers stored there, not that memory; for a parameter that is the marker
  `READ + i` ("numbers reached through argument i"), which a call maps to
  the numbers stored in what the caller passed. Stores of numbers are marked
  as such in a function's summary.
- Fields. A number field of a struct (`S.f`) holds what any function stored
  there; where the number is an address of memory of some function, the
  write itself counts as a store of that memory into the struct (so an
  address kept in an `i64` or `uintptr` field is checked like a pointer).
  Struct variables made from a literal, or from a call whose every return
  is one, are followed field by field, and so are the structs functions
  return.
- Kinds of memory. A store says what it writes (a field of struct S, or
  elements of T behind a pointer); memory of a parameter whose type cannot
  reach that kind is not written.
- Memory seen as another type (`to_ptr` of a pointer or number, with a
  different element type) is "punned": reads through it give everything
  stored there, and stores through it may be of any kind. New memory, null
  and the bytes of text are not punned; the bytes of text hold no addresses.
- Fewer bits than an address (u8 ... i32) hold none. An address put
  together from bytes is memory nobody tracks, like `mem_alloc` memory: the
  explicit, unsafe path for kernel and hardware code.
- A struct of numbers may hold an address (a 64-bit field), so stores into
  it are followed.
- Struct copies (AGMEM-016G). Assigning, passing, returning or reading a
  struct copies its storage, not what its fields lead to: after
  `let c: Bag = b`, `c.items.push(x)` writes into the same list as
  `b.items` (both backends do this; see the test programs). So a copy gets
  storage of its own and, field by field, what the original's fields lead
  to. Setting a field of a copy in straight-line code replaces what that
  field leads to (so a copy whose list was replaced by a new one no longer
  reaches the original's); in branches and loops it adds to it. Struct
  parameters, loop elements, values read out of memory and values boxed for
  a `try` are followed the same way.
- Depth. What a field leads to is kept apart from what was stored into that
  memory later (the elements of a list and what they lead to); a store that
  writes a list's buffer (elements) does not reach what the elements' own
  fields lead to, unless that memory is of the kind written.
- Field paths. A store into a parameter's memory records the parameter's
  field it is under (`s.exprs...`); at a call, a struct followed field by
  field receives it in that field only.
- Text reach stays text through calls, fields, boxes and pointers: nothing
  is written into text.

Programs the strict check must refuse, and ones it must accept, are in
crates/agilang-compiler/tests/regions/: refused are region memory kept in a
global, an argument, a `uintptr` field, an `i64` field, through a callee,
through a shallow struct copy (directly, in a `try`, and through a loop
element), returned in a copy, used after region_free, and its address used
after region_free; accepted are copies made after region_switch, a copy
whose list was replaced, and a copy of numbers only. `cargo test` runs
them. bench/memory/run.sh keeps the memory limits (1M prepare/finalize
cycles, 1M exceptions and 10M struct operations under 1 MB in use at once
(the allocator's count, the same on every machine), 150k
inserts under 50 MB, 1 GB of JSON under 50 MB), so an analysis change that
stops loops releasing their memory fails CI. `AGI_REGION_UNCHECKED=1` skips the check (for
debugging the analysis).

### The allocator (AGMEM-014)

Blocks of up to 16 KiB (header included) come from size classes of 32, 48,
then four a doubling (64, 80, 96, 112, 128, 160, ...), all multiples of 16,
so a block wastes at most a fifth of itself. Each class's blocks are cut from
spans of 256 KiB that belong to one thread, taken from arenas of 8 MiB mapped
from the system. A thread keeps up to 32 recently released blocks of each
class for its next blocks of that class (the quickest path); other releases
go back to their span. A span none of whose blocks is in use stays ready, up
to 64 of them (16 MiB) a thread; past that, a span that empties gives its
pages but the header's back to the system (`madvise(MADV_DONTNEED)` on
Linux, `VirtualFree(MEM_DECOMMIT)` on Windows; on macOS they stay) and is
used again later. `mem_trim()` does that at once for every empty span and
the thread's cached blocks, and unmaps the large blocks kept for reuse.
Blocks released by another thread go on their span's own list, under the
span's lock, and its owner takes them back when it needs room. Larger blocks
are mapped from the system in whole pages; up to 8 of at most 4 MiB are kept
for the next of about their size, the others are unmapped.
`AGILANG_MEM_TRIM=0` keeps every page.

`mem_stats(field)`: 0 bytes free in spans and thread caches, 1 bytes of
arenas, 2 bytes of large blocks, 3 and 4 scoped blocks and their bytes, 5
bytes of arenas holding nothing (never cut, or given back). The C backend
uses the C library's allocator (-1, and `mem_trim` does nothing).

### Checking native memory (AGILANG_MEMCHECK)

Programs for Linux, Windows and macOS (not kernels) check their memory when
`AGILANG_MEMCHECK` is set; each level adds to the one before:

| Level | What it finds | Cost |
| --- | --- | --- |
| 1 | a second release, the release of an address that was not given out, and writes after release: released memory is filled with 0xDB (a pointer read from it cannot be followed), not given out again, and checked when it leaves the ring of the last million released blocks and at exit | memory is not reused |
| 2 | writes past the end or before the start of a block, when it is released (red zones filled with 0xA5 on both sides and checked); faults name the block's number | 48 bytes a block |
| 3 (Linux) | any read or write past the end, or after release, at once (SIGSEGV): every block ends at a page that cannot be used and is unmapped when released | 8 KiB and two mappings a block; past 25,000 live blocks new ones get level 2 |

Errors stop the program with exit code 70 and a line starting
`AGILANG_MEMCHECK:` (they cannot be caught with `try`). On Linux, with any
level, a memory fault (SIGSEGV, SIGBUS: level 3's guard pages, or any bad
address) prints such a line too instead of only dying; the faulting address
is not given yet. Level 2 numbers blocks in the order they are given out and
names the number in its errors; `AGILANG_MEMCHECK_STOP=n` stops the program
when block n is given out, so that a debugger (a breakpoint on `mem_fault`)
shows where it was made. `AGILANG_MEMCHECK_QUARANTINE=MB` (levels 1 and 2)
keeps released blocks poisoned only until they take that much, then checks
that each oldest one is still poisoned ("memory written after it was
released") and lets it be used again; without it, released memory is never
reused. Tasks check their
memory as the program does. `AGILANG_MEMPROFILE=1` prints at exit how many
blocks were given out and released, the bytes still live, the most that were
live, and the allocator's pages: for growth profiling, and to tell live data
from leaks (blocks still live at exit that do not grow with the work).
examples/native/memory_random_probe.agi gives out, resizes and releases
blocks of random sizes in random order, with text, lists, regions and
exceptions, also in four tasks at once, and checks every byte; CI runs it at
levels 1 to 3. Every example gives the same output at every level. What is
not there yet: recording where each block was given out (the number and
AGILANG_MEMCHECK_STOP stand in for it), the faulting address in fault
reports, and checks for the C backend's own allocator (use AddressSanitizer
there).

## Differences from the C backend

- Results of `sin`, `exp` and similar functions can differ in the last of 17
  digits. In tests both were within one unit in the last place.
- Dividing a whole number by zero prints an error and exits with status 2.
- Whole numbers wrap on overflow. The C backend compiles with `-fwrapv`, so
  they wrap there too (before 2027-01-01 the C compiler could assume that
  they never overflow, and a program that relied on wrapping could give
  other results through C).
- Programs are tens of kilobytes. Loops run at similar speed; programs with
  many small calls or heavy use of functions such as `exp` can be 2-4 times
  slower.

## How it works

`agilang-codegen-native` has four parts:

- `lower.rs` translates typed HIR to Cranelift's intermediate form. Cranelift is
  a code generation library compiled into `agilang`, not a separate tool.
- `runtime.agi` is the runtime, written in AGILANG: memory, text, exact decimal
  output, lists, mathematics, files and program start. It talks to the Linux
  kernel or to `kernel32.dll` directly. Only the functions a program reaches
  are included.
- `link.rs` places the functions and writes the ELF or PE file.
- `kernel.rs` adds the entry and interrupt code of kernels, and lays out kernels
  and their programs.
