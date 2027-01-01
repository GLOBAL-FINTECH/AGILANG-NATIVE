# AGIDB in AGILANG

`agidb_*` is a key-value store with transactions, written in AGILANG
(`crates/agilang-compiler/src/std/agidb.agi`). A program that calls these
functions gets the module without an import; native programs need no runtime
library for it, and the C backend uses the same code, so both write the same
files.

| Call | Result |
|---|---|
| `agidb_open(path)` | A handle (1 or more), or -1. The folder must exist. |
| `agidb_put(h, key, value)`, `agidb_delete(h, key)` | 0, or -1 |
| `agidb_get(h, key)` | The value, or "" when missing |
| `agidb_found(h, key)` | Whether the key is there (tells "" from missing) |
| `agidb_scan_prefix(h, prefix)` | The keys that start with prefix, sorted by bytes, as JSON text |
| `agidb_txn_begin(h)`, `agidb_txn_commit(h)`, `agidb_txn_abort(h)` | 0, or -1 |
| `agidb_count(h)` | The number of keys, or -1 |
| `agidb_compact(h)` | Rewrites the file now (0, or -1) |
| `agidb_scan_from(h, start, prefix, limit)`, `agidb_key_list(...)` | Keys from `start` on, in order, at most `limit` (JSON text or a list): pages through keys |
| `agidb_close(h)` | 0, or -1 |

## What a call promises

- **Durable**: a put, a delete or a commit returns after its record is on the
  disk (fsync).
- **Atomic**: a transaction is one record with a CRC-32. After a crash it is
  there whole or not at all. A torn or damaged last record is dropped when the
  file is opened next, and the file is rewritten without it.
- **Isolated**: a transaction's writes are seen only by its handle until it
  commits. A commit fails (-1) if any other write reached the file since the
  transaction began, so what a committed transaction read was consistent.
- **Removed from the file**: replaced and deleted values are left out when the
  file is rewritten: when the last handle closes, on the next open after a
  crash, or at once with `agidb_compact`. Until then they are still in the
  file. This is not secure erasure of the storage: the old file's blocks are
  freed, not overwritten, and SSD wear levelling, file-system snapshots,
  journals and backups can keep copies. For secrets, use disk encryption or
  store them encrypted.
- Handles of one program that open the same path share the data; tasks may use
  them at the same time (each handle in one task at a time). Use one spelling
  of the path. Other programs must not write the file while it is open.

## Keys in order

Besides its hash table, AGIDB keeps every key in a B+ tree of 64 keys a
node, so scans and pages of keys are read in order instead of being sorted.
The tree lives in memory and is rebuilt from the file when it opens (the keys
themselves are in the file). Deleting leaves nodes smaller and does not merge
them. `examples/native/agidb_order_probe.agi` checks 30,000 random puts and
deletes against a full scan and pages of 97, before and after reopening.

## Speed of the table

Entries come into the table in another table's slot order when a transaction
commits and when a file opens. Into a smaller table that is still growing,
that order fills runs of neighbouring slots, and a lookup then took hundreds
of steps (10,000 SQL inserts: 2 billion instructions, a third of them in that
search). The table now makes room for all of a commit's or a record's keys
first, and a rewritten file keeps its keys in key order. Keys are compared
eight bytes at a time.

## Reading in place

`agidb_same(handle, key, bytes, n)` says whether a value is exactly these
bytes, and `agidb_peek(handle, key)` gives the address of a value (followed
by a 0), both without copying it. What `agidb_peek` gives stays valid only
until the next write, commit, rollback or close on any handle of the file.
The table's hash and its key comparisons read eight bytes at a time.

## The file

AGIDB002: the 8 bytes `AGIDB002`, then records `[u32 size][u32 CRC-32][payload]`
(little-endian), a payload being operations `[u8 1 put | 2 delete][u32 key
length][key][u32 value length][value]`. When old records take more than half
of a file above 1 MiB, it is rewritten with only the live entries into
`FILE.agidb-new`, which then replaces it (rename).

Files of the earlier format (AGIDB001, the JSON that the Rust engine wrote on
every change) are read and converted on the first open; the original is kept
as `FILE.agidb001`. Files that also hold SQL tables of the Rust driver are
refused (-1) rather than converted, so nothing is lost. Programs built before
this change cannot read AGIDB002 files.

## Checked

`examples/native/agidb_probe.agi` (both backends, x86-64, ARM64, macOS in CI):
values, transactions, conflicts, two handles, reopening, a torn record, a
damaged record, erasure, compaction, AGIDB001 conversion and refusal. A writer
killed with SIGKILL at random moments in the middle of transactions, eight
times on each backend, always left a file with every committed transaction and
none half applied (that is a process crash; a power cut also depends on the
disk honouring fsync).

## Speed

20,000 puts, each on the disk before it returns, then 20,000 gets (same
machine, ext4):

| | puts | gets |
|---|---:|---:|
| AGIDB in AGILANG | 2.5 s | 5 ms |
| The Rust engine before (rewrote the whole file each time) | 31.5 s | 20 ms |

20,000 puts in one transaction take 37 ms with both.

## Memory (AGMEM)

`agidb_memory(handle)` gives, as JSON, what the live database's memory is:
its entries (keys and values, and the blocks that hold them), the hash
table's slots, the B+ tree's nodes and leaves (with how full the leaves are)
and the keys copied into inner nodes. bench/memory/footprint.agi prints it
with the process's memory and the allocator's (`mem_stats`) after inserting
rows through std.sql, deleting half, compacting, closing and opening again.

1,000,000 rows with one index (2,000,002 entries), Linux x86-64:

| | bytes |
| --- | --- |
| keys and values themselves | 126 MB |
| the blocks that hold them (header and size class) | 208 MB (256 MB with power-of-two classes) |
| hash table slots (4,194,304, half full) | 34 MB |
| B+ tree nodes (25,781 of 2 KiB; leaves 63% full) | 53 MB (99 MB with nodes of 64 keys) |
| inner node key copies | 2 MB |
| the process | 285 MiB resident (378 MiB before these changes) |

The lines are decimal megabytes (10^6 bytes) and the process's memory is
MiB (2^20 bytes): the lines add up to 297 MB, which is 283 MiB, against 285
MiB resident (the rest is the program and its stack). Everything the
process holds after the inserts is in those lines: nothing unreachable. After deleting half the rows, compacting, closing and opening
again, the database holds 104 MB of entries, 17 MB of slots and 17 MB of
tree (leaves 99% full after a reopen, which inserts keys in order), and the
process holds 160 MiB: the allocator gives the pages of empty spans back to
the system (see "The allocator" in NATIVE_BACKEND.md; before it, 633 MiB).
Just after the DELETE it holds 310 MiB: spans that still have a live block
keep their pages (121 MB free inside such spans). Memory-mapped storage and databases larger than memory
are not there yet.

Nodes hold 125 keys (2,032 bytes, one block of 2 KiB); a leaf that gets a key
at its end (row numbers, or the rows of one index value, in order) stays
full and the new key starts the next leaf, instead of two half-full leaves.
Opening, closing, committing and compacting run in regions, so the memory
they use to read and write the file goes when they return.
