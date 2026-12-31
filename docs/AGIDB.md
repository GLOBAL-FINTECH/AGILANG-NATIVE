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
- **Erased**: replaced and deleted values are removed from the disk when the
  last handle of the file closes, on the next open after a crash, or at once
  with `agidb_compact`. Until then they are still in the file.
- Handles of one program that open the same path share the data; tasks may use
  them at the same time (each handle in one task at a time). Use one spelling
  of the path. Other programs must not write the file while it is open.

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
