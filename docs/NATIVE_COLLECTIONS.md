# AGILANG Native Collections — UCE 1.0 (development)

The modules are embedded in the compiler and written in AGILANG, using the
existing manual-memory primitives. They do not change the old numeric-array
ABI, do not introduce a new runtime dependency, and do not remove C fallback.

| Import | API |
|---|---|
| std.memory | checked_bytes, alloc_items, zero_items, resize_items |
| std.vector | vector_new, vector_reserve, vector_len, vector_get/set, vector_insert/push/remove/pop, vector_next, vector_clear/free, i64_vector_new/push/get |
| std.map | map_new, map_len, map_put/get/has/remove, map_next, map_free |
| std.queue | queue_new, queue_len, queue_push/peek/pop, queue_free |
| std.set | set_new/add/has/remove/len/free (owned string keys) |
| std.list | linked_list_new/append/pop_front/len/free (i64 values) |
| std.stringlist | string_list_new/push/get/remove/free (owned copies) |
| std.collections | convenience import of collection modules |

## Example

```agi
import std.collections

fn main() -> i32:
    let xs: ptr<AgiVector> = i64_vector_new()
    if xs == null:
        return 1
    if i64_vector_push(xs, 9007199254740993) == false:
        vector_free(xs)
        return 2
    let n: i64 = 0
    if i64_vector_get(xs, 0, &n):
        print(n)
    vector_free(xs)
    return 0
```

The integer above is preserved without a double conversion. For plain structs
or other fixed-layout values, use vector_new(size_of(T)), map_new(size_of(T))
or queue_new(size_of(T)) and pass addresses of initialized values and output
objects. A vector also works as a LIFO stack via vector_push and vector_pop.

## Ownership and limitations

- Explicit free is mandatory. Collection pointers are single-owner handles by
  convention; copying the pointer does not make a second owner.
- Low-level vector, map, and queue values are byte copies of fixed-width
  unmanaged values; referenced heap objects are not automatically cloned,
  retained or destroyed. Do not store scoped text or owning handles as raw
  bytes unless their lifetime is independently guaranteed.
- String list elements and map keys are independently allocated, NUL-terminated
  byte strings; borrowed access becomes invalid after removal/free. Use the
  string-list-specific API; using raw vector operations on it bypasses ownership.
- No mutation during iteration; no concurrent use without external
  synchronization. Do not directly modify internal struct fields or use
  collection-owned memory as an output destination.
- Null handles, out-of-range indices, missing keys and failed allocations are
  reported with false/null. The size helper rejects signed overflow. Raw
  pointers from callers must still be valid for the supplied size.
- These are library APIs, not language syntax for generic types, dictionaries,
  closures, exceptions, ownership enforcement or arbitrary list literals.
  Those compiler modules remain subsequent milestones.

## Validation

`examples/native/collections_probe.agi` checks exact 64-bit integers and struct
copies, vector growth/insert/remove/bounds/iteration, owned strings, map
insertion and lookup through rehash and tombstones, key updates, set semantics,
linked-list reuse, FIFO wrap and growth, and checked-size failure.

Run both backends on a supported host:

```sh
agilang run --backend native examples/native/collections_probe.agi
agilang run --backend c examples/native/collections_probe.agi
```

The native regression suite and C code generation test also cover this fixture.
CI runs both backends where supported; macOS currently uses the C backend.

## Memory hardening

Public manual allocations return null on failed page or kernel-heap allocation;
automatic scoped allocations still terminate with a diagnostic. File-open
allocation failures release acquired resources. File read/write, sort and search
guard signed size arithmetic. This is not a complete memory-safety audit.
