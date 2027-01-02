# Ownership and lifetime types (AGMEM-016I): design

Status: **016I batches 1 to 3 (01 to 09) implemented for `handle<T>`**:
moves, use after move or release, release twice, shared and mutable
borrows, borrow lifetimes, leaks and overwrites are compile-time errors
(see below). Borrows
are written `&handle<T>` and `&mut handle<T>`; the design's
`borrowed<T>`/`borrowed_mut<T>` are the same types (the parser writes `&` as
them). `owned<T>`, `slice<T>` and `region<T>` are still design.

## Batch 3 (016I-07 to 09)

- **07A, value semantics on both backends.** Structs and lists are values.
  - A callee gets its own copy of a struct. Assigning its fields, or growing
    or shrinking its lists, is not seen by the caller. Element writes reach
    the elements both copies share. A method works on its object itself.
  - This was not true on native before: a struct the callee did not assign
    to was passed without a copy, so `append(b.items, x)` in the callee
    changed the caller's list. It now copies such a struct, as the C backend
    does.
  - `examples/native/value_semantics_probe.agi` prints the same on native,
    C and ARM64.
- **07B, unique variables.** Before the check, every declaration gets a name
  of its own (`ownership_names.rs`). A variable that shadows another inside
  a block no longer hides the outer one's state.
- **07C, the analysis.** The check is a forward data-flow analysis over the
  structured code: no `goto`, so the statements are the control-flow graph.
  - Each variable has a state in a finite lattice, and each statement is a
    transfer function.
  - At a join point (after `if`, `match`, a loop head, `catch`), states are
    joined. The states are: empty, owned, possibly moved, possibly released,
    moved and released. Borrows join by the union of their owners; a borrow
    ended on either side stays ended.
- **07D, loops.** The loop head is recomputed until it stops changing. This
  always ends, because joins only go up the finite lattice. A guard of
  100,000 passes reports an internal error (E2499) rather than stopping
  silently; before, there was a fixed limit of 8 passes.
- **08A, errors.**
  - The `catch` entry is the join of every state the `try` body went
    through.
  - `finally` is checked on every exit.
  - A handle still owned when `throw` leaves the function, outside `try`,
    is a leak (E2414).
  - Not covered: errors thrown by called functions. Cleanup on those paths
    needs `finally`.
- **08B, signatures.** Parameters say what happens to a handle: `handle<T>`
  (taken over), `&handle<T>` (read), `&mut handle<T>` (changed). Results say
  whether a function gives a new owner (`handle<T>`) or a borrow
  (`&handle<T>`, `&mut handle<T>`).
- **08C, release outcomes.** After `let s = gpu_tensor_release(h)`, or in
  `if gpu_tensor_release(h) != 0:`:
  - where the status is non-zero, the release failed and `h` still owns the
    tensor, so it may be released again or kept;
  - where it is 0, `h` is released.
  - `s != 0 and s != 2` is understood (status 2: the tensor was already
    gone).
- **Empty handles.** Where `h <= 0`, `h < 0` or `h == 0` is true (or
  `h > 0` false) after `gpu_tensor_new`, `h` holds no resource: nothing to
  release there. A handle written as a number (`let h: handle<T> = 7`) is
  empty too; the check cannot follow it.
- **09A, leaks (E2414).** A handle still owned, or possibly owned, is an
  error in each of these places:
  - where the function returns or ends (parameters included);
  - where its block ends;
  - where `break` or `continue` leaves its loop;
  - where `throw` leaves the function.
- **09B, cleanup.** Cleanup is deterministic because it is explicit: the
  compiler proves a release, move or return on every normal path. It does
  not insert hidden releases. A handle may also have been converted to a
  plain number that is still in use, so an automatic release could free a
  tensor in use. Automatic release where a handle's scope ends is not
  implemented.
- **09C, overwrites (E2415).** Giving an owner a new value while it still
  owns, or may own, a resource is refused.

## Borrowing (016I-04/05/06)

- **Shared borrow:** `&handle<T>` reads the resource.
- **Mutable borrow:** `&mut handle<T>` may also change it, through the
  `gpu_tensor_*` calls that write (write, fill, matmul output, axpy, AdamW).
- **Neither** may move or release the resource (E2405). Changing it through
  a shared borrow is E2408.
- **Where they come from:** borrows are parameters or local variables
  (`let r: &handle<T> = a`). An inner function bound to a variable borrows
  what it captures.
- **Containers keep ownership:** an element or field read out of a list or
  struct is a borrow. Taking ownership out of a container
  (`let h: handle<T> = ts[0]`, or returning it as `handle<T>`) is E2410.
  Accessors return `&mut handle<T>`.
- **Conflicts end earlier borrows:**
  - moving or releasing the owner, or replacing the container, ends every
    borrow of it;
  - changing the owner, or lending it to change, ends the other borrows;
  - using the owner ends a mutable borrow.

  Using an ended borrow afterwards is E2407, so a borrow never outlives its
  owner. This holds through branches, loops, `try` and inner functions,
  because the states are joined as above.
- **One call:** the same owner given to a call twice, where one of the two
  changes, takes or releases it, is E2406 (two `&mut`, or `&mut` with `&`).
- **Returns:** a function may return a borrow only if it comes from a
  parameter, from a list or struct it was given, or from a global
  (otherwise E2409).
- **Local lists:** a local list may hold borrows, such as the tensors of one
  kernel call. Returning such a list is allowed only if every borrow in it
  came from a parameter (otherwise E2409).
- **Escaping inner functions:** an inner function that is not bound to a
  variable (passed to a call, stored) keeps what it captures. The function
  that made it may no longer move or release those handles (E2411), and a
  borrow it captures is E2409.
- **Not checked:** leaks (016I-09), threads and tasks (016I-10), and async
  GPU lifetimes (016I-13). A list may still hold copies of a handle that
  another owner has (016I-12).

## What the compiler checks now (016I-01/02/03)

`crates/agilang-semantic/src/ownership.rs`, per function, following the code
as it runs.

- **States:** uninitialized (not declared yet), owned, borrowed (captured by
  an inner function), moved, released, possibly moved, possibly released.
- **Moves:** a `handle<T>` variable moves when it is given to another
  variable, to a parameter of type `handle<T>`, to a field, an element or a
  list (`append`, a list literal), or when it is returned or yielded. The
  number is passed on; nothing is copied or reallocated.
- **Borrows:** reading it for a comparison, for a `gpu_tensor_*` call other
  than release, or for a plain `i64` keeps the owner.
- **Releases:** `gpu_tensor_release` ends it.
- **Errors:**
  - use or move after a move: E2401;
  - use after release, or release twice: E2402;
  - use where only some paths moved or released it: E2403;
  - move or release inside an inner function that captured it: E2404.
- **Flow:** the check follows branches, `match`, loops (until the states stop
  changing, so a release in one iteration is seen by the next), `break` and
  `continue`, early returns and `throw`. After `try`, the state is what any
  point of the body could have left (the error may come from anywhere);
  `finally` is checked on every exit. Generators follow `yield`, and inner
  functions get what they capture as borrowed. A new value makes a moved
  variable usable again.
- **Storage:** a handle may not become a floating-point number: `to_f64(h)`,
  an `f64` variable, or an `array` element give E2036. Keep it in a
  `handle<T>` variable, field or `list<handle<T>>`.
- **Precision:** lists of numbers hold f64 values on both backends, exact up
  to 2^53, so the Vulkan runtime never gives out a tensor number above 2^53.
- **Kernel calls:** `gpu_tensor_kernel` takes a `list<handle<GpuTensor>>`;
  f64 lists from earlier programs are still accepted, and the runtime checks
  them.
- **Not yet checked:**
  - handles read back out of fields and lists (a second owner can be made
    that way; 016I-09/12);
  - leaks (016I-09);
  - borrowed parameters (016I-04: helper parameters stay plain `i64` until
    then);
  - async GPU lifetimes (016I-13).
- **Tests:** `crates/agilang-compiler/tests/ownership.rs` has 17 refused
  programs and 8 accepted ones. `examples/native/ownership_probe.agi` runs on
  both backends and on ARM64.

## Goals

- Deterministic memory management without a garbage collector: every
  allocation has one owner, and memory is released when its owner's scope
  ends, a region is freed or the owner is destroyed explicitly.
- Mistakes found by the compiler in safe code: use after free, double free,
  keeping region memory past the region, writes through a shared reference.
- Explicit unsafe operations stay available for kernels, drivers and the
  runtime (`ptr<T>`, `uintptr`, `mem_alloc`, `hw_*`).
- Existing programs keep compiling. The new types are opt-in; the safety
  analysis that exists today (escape analysis, region checks) keeps running
  on code that does not use them.

## The types

| Type | Meaning | Who releases it |
|---|---|---|
| `owned<T>` | The one owner of a T in memory of its own | The owner, when its scope ends (or on `drop`) |
| `borrowed<T>` | A reference to a T that someone else owns, for a lifetime the compiler checks | Nobody: it cannot outlive the owner |
| `borrowed_mut<T>` | A reference through which the T may be changed; no other reference to it is used meanwhile | Nobody |
| `slice<T>` | A pointer and a length: `count` elements of T that the slice may read (and, if taken from an owner mutably, write) | Nobody (a view) |
| `handle<T>` | A number naming a resource in a table (a file, a statement, a GPU buffer), with a generation so a stale handle is refused | The resource's `close`/`end` |
| `region<T>` | Memory made inside a region (`region_begin`/`region_free`), valid only until its `region_free` | `region_free` |
| `ptr<T>` | A raw typed pointer: no checks (unsafe tier) | The program |
| `uintptr` | An address as a number: arithmetic and masks (unsafe tier) | — |

*Today:* `ptr<T>` and `uintptr` exist, and the compiler keeps addresses
apart from plain numbers (AGMEM-016A–H). Statement handles already behave
like `handle<T>` (generation-checked, `08003` when stale) but are plain
`i64` in the type system. Regions exist as functions with a checked shape.

## Rules

### Ownership transfer (moves)

- Giving an `owned<T>` to a variable, a field, an argument or a return moves
  it: the source may not be used afterwards (error at compile time), until
  it gets a new value.
- A move inside one branch of an `if` or inside a loop makes the source
  unusable after the branch or loop unless every path gives it a new value.
- `copy(x)` makes a new owner with a deep copy; structs of plain values and
  text copy as they do today (text is shared and never changed, so sharing
  it is safe).
- Moving an owner twice, or using it after a move, is refused ("transfer an
  owned allocation twice" must be rejected).

### Borrowing and aliasing

- `&x` of an owner gives a `borrowed<T>`; `&mut x` a `borrowed_mut<T>`.
- While a `borrowed_mut<T>` is in use, no other borrow of the same owner is
  used, and the owner is not used directly. Any number of `borrowed<T>` may
  be used together.
- A borrow may not be stored anywhere that outlives the owner: not in a
  global, not in memory the owner does not outlive, not returned unless it
  came from an argument (the result then lives as long as that argument).
  This is the same question the escape analysis answers today for regions,
  asked with the owner's scope instead of the region.
- Struct copies keep today's meaning (the copy has its own storage and
  shares what its fields point to). A struct with an `owned<T>` field cannot
  be copied implicitly: it is moved, or `copy` is called.

### Slices

- Indexing a `slice<T>` is checked against its length; outside it is a
  compile-time error when the index is known, otherwise a trap with the
  index and length (not undefined behaviour). `slice[a:b]` gives a narrower
  slice, checked the same way.
- A slice borrows from its owner and follows the borrow rules.

### Handles

- `handle<T>` is a number with a generation; `close(h)` ends it. Using an
  ended handle is refused at run time (as statement handles are now) and,
  where the compiler can see the `close` on every path, at compile time.

### Regions

- Memory made between `region_begin` and `region_switch` has type
  `region<T>` for that region: it may be read and changed, copied out after
  `region_switch`, and not kept (today's checks, which std.sql passes in
  strict mode). After `region_free`, every `region<T>` of that region is
  dead.

### Destruction

- An owner's memory is released when its scope ends, in reverse order of
  creation, or at `drop(x)`; a struct owner releases its owned fields first.
- Destruction runs no user code in the first version (no destructors with
  side effects); resources with close actions (files, sockets, handles) keep
  their explicit `close`, and the compiler warns when an owner of one goes
  out of scope unclosed.

### Exceptions

- A `throw` releases the owners of every scope it leaves, as a return does.
- A value moved into a call that throws is released by that call (it was the
  owner when it threw); the caller's variable stays moved.
- In `catch`, variables moved or ended inside the `try` are treated as
  possibly moved (the compiler cannot know how far the `try` body got).

### Unsafe tier

- `ptr<T>`, `uintptr`, `mem_alloc`/`mem_free`, `to_ptr`, `to_addr` and `hw_*`
  stay as they are. An `unsafe:` block (to be added) marks code that uses
  them where ownership types are expected; outside such a block, turning a
  `uintptr` into an owner or a borrow is refused.
- Kernel code distinguishes physical and virtual addresses (done, AGMEM-016H):
  `physaddr` and `virtaddr` are 64-bit numbers of their own. `hw_read*` and
  `hw_write*` take a `virtaddr`, `hw_write_cr3` a `physaddr`, and
  `hw_read_cr2` gives a `virtaddr`. A physical address never becomes a
  virtual one, a `uintptr` or a pointer without `phys_to_virt`; the reverse
  needs `virt_to_phys`. Both are the identity today, because the kernel maps
  memory one to one. A `virtaddr` mixes with `uintptr`. Arithmetic keeps the
  kind, and the distance between two addresses of one kind is an `i64`.
  Plain numbers still convert to and from either kind, so the boundary with
  untyped hardware words (multiboot fields, page table entries) stays
  explicit in a `let`.
- Handles (done for GPU tensors, AGMEM-016H): `handle<T>` is a number
  naming a resource of kind T in a runtime table. `gpu_tensor_new` gives a
  `handle<GpuTensor>`, and the `gpu_tensor_*` calls take one. A handle may be
  compared and passed on, but arithmetic on it is refused (E2035). It never
  becomes a pointer or an address, and handles of other kinds do not mix.
  Plain numbers are still accepted, for existing code and for the negative
  status that `gpu_tensor_new` returns on failure. The runtime never reuses a
  tensor number, so a stale handle fails instead of reaching another tensor.
  Rejecting use after release at compile time is 016I-03/09.
- The allocator boundary (AGMEM-016H-05): `mem_alloc`, `mem_resize` and
  `mem_free` are outside the ownership checks. `bench/memory/boundary.sh`
  misuses them once per program: a double free, a write after release (also
  to the block's first word), a write past the end, a write before the
  start, and the release of an interior pointer. Each check level must stop
  on the misuses it claims to find, with exit 70. Level 1 does not claim
  writes past the end.

## Implementation order

1. Parse and type-check the new types; `owned<T>` and `borrowed<T>` as
   pointers underneath (no layout change, so the C backend and existing
   files are unaffected).
2. Moves: use-after-move and double-move errors (flow-sensitive, per
   function).
3. Borrows: the escape analysis asked with owner scopes; `borrowed_mut`
   exclusivity.
4. `slice<T>` with checked indexing on both backends.
5. `handle<T>` over the existing generation tables.
6. `region<T>` from the region checker; then strict regions on by default.
7. Exceptions and destruction order; the `unsafe:` block.

Each step gets positive and negative test programs in
crates/agilang-compiler/tests, run on both backends and on ARM64.
