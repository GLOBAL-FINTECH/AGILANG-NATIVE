# Benchmarks

Equivalent programs in AGILANG, C, Rust, Go, Node.js and Python, with the
commands to repeat them. Results below: Linux x86-64, 2 processor cores,
2026-12-31, the compiler at the commit that added this file. Every number is
one run on a shared cloud machine, so differences under about 10 % are noise.

## Startup (`startup/`)

`hello` printed once; median of 300 runs: `go run run.go -runs 300 -quiet PROGRAM`.
The Python and Node programs are one line each: `print("hello")` and
`console.log("hello")`.

| Program | Median | File |
|---|---:|---:|
| AGILANG native | 0.21 ms | 13 KiB |
| AGILANG through C | 1.76 ms | 17.3 MiB |
| C (gcc -O2, dynamic libc) | 1.32 ms | 15 KiB |
| Rust (rustc -O) | 1.47 ms | 4.3 MiB |
| Go | 1.06 ms | 2.2 MiB |
| Node.js 22 | 23.2 ms | |
| Python 3.13 | 14.7 ms | |

Native AGILANG programs are static: no dynamic loader and no library to load.

## HTTP (`http/`)

`GET /hello` answered with `hello world`. The same load tester (`load.go`, raw
HTTP/1.1, 8 connections, client and server on the same 2 cores) for every
server. `bash http/run.sh NAME COMMAND` starts a server and runs both modes.

| Server | Kept-open connections, requests/s | Median | New connection each request, requests/s | Peak memory |
|---|---:|---:|---:|---:|
| AGILANG native, `http_serve_parallel` 4 workers | 57,000 | 0.049 ms | 24,000 | 5 MiB |
| AGILANG native, `http_serve_async` (one thread) | 43,600 | 0.15 ms | 22,300 | 7 MiB |
| AGILANG native, `http_serve` (one at a time) | — | — | 25,500 | 2.7 MiB |
| Go net/http | 51,000–59,000 | 0.10 ms | 20,000–21,000 | 14 MiB |
| Node.js http | 33,000–35,000 | 0.18 ms | 10,500–11,000 | 56 MiB |
| Python ThreadingHTTPServer | 174 | 44 ms | 1,950 | 18 MiB |

With 500 idle connections held open during the test: `http_serve_async`
29,200 requests/s, Go 52,900. `http_serve_parallel` with 4 workers stalls,
because each idle connection holds a worker (as documented); before
`net_wait` and the larger socket table, AGILANG could hold 128 sockets.

Before this change AGILANG served one request per connection, one connection
at a time: 27,000 requests/s with new connections, no kept-open mode.

## JSON (`json/`)

20,000 records written as text (1.2 MB) and read back, five rounds
(`go run run.go PROGRAM` reports peak memory).

| Program | ms per round | Peak memory |
|---|---:|---:|
| AGILANG native | 33–35 (68–71 before batch A, 48–51 after it) | 35 MiB (was 55; 353 before loop turns gave memory back) |
| AGILANG through C | 26–30 (was 45–48, then 32–34) | 172 MiB (was 211) |
| Go encoding/json | 79 | 25 MiB |
| Node.js | 13 | 71 MiB |
| Python json (written in C) | 34 | 27 MiB |

Native programs now give a loop turn's memory back at the end of the turn
when nothing made in it is kept (the C backend still keeps it until the
function returns).

What made it faster (measured side by side on the same machine; the
instruction count of one round fell from 498 to 334 million): text without
escapes is read and written as one piece, whole numbers are read and written
without a text in between, and `TextBuilder` adds single bytes and short
pieces without a call. About a third of the remaining time is memory
allocation; the native build is still about 1.5 times slower than through C
and Node.js is faster than both.

## Processor training (Ami Nano)

See AMI-NANO `docs/ANI-FAST-TRAIN.md`: the fast engine without C is 3–10×
faster than Ami's earlier training built with C, and the same engine built
with C or natively runs at the same speed at real model sizes. On a tiny model
the native build is 13 % slower than C (27 % before this change).

## Python comparison programs

The repository has no Python files (scripts/verify-zero-python.sh), so the
Python programs used above are here as text.

```python
# json
import json, time
rounds = 5; t0 = time.perf_counter(); total = 0; size = 0
for r in range(rounds):
    lst = [{"id": i, "name": "user " + str(i), "score": i * 0.5, "active": i % 2 == 0} for i in range(20000)]
    text = json.dumps(lst, separators=(",", ":")); size = len(text)
    for item in json.loads(text): total += item["id"]
print("bytes", size, "sum", total, "ms per round", int((time.perf_counter() - t0) * 1000 / rounds))
```

```python
# http (PORT from the environment)
import os
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        body = b"hello world" if self.path == "/hello" else b"not found"
        self.send_response(200 if self.path == "/hello" else 404)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass

ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), H).serve_forever()
```

## Attack tests (`attack/`)

`go run attack/attack.go -port PORT` against `http/server.agi`: a request sent
one byte every 200 ms, a 70 KB header block, a 9 MB body, duplicate
Content-Length, Content-Length with Transfer-Encoding, a space before a
header colon, 1000 pipelined requests on one connection, more connections
than the capacity, 200 clients that leave in the middle of a request, binary
garbage and a line break injected into the path. After each one an ordinary
request must still be answered.

| Server | Result |
|---|---|
| `http_serve_async` (native and C backend, capacity 1024 and 16) | all pass |
| `http_serve_parallel`, 4 workers | all pass |
| `http_serve` (one connection at a time) | all pass but the slow request, which holds up everyone else; use one of the two above for a public server |

The GitHub checks run them on Linux for the async and parallel servers.

## Decompression

A 50 MB file (text and binary), gzip -6 and bzip2 -9. Times in seconds, on
the same 2-core machine; its speed changed over the day, so each row was
measured in one run.

| Decoder | gzip | bzip2 |
|---|---:|---:|
| AGILANG native, batch B (`gz_decompress`, `bz2_decompress`, written in AGILANG) | 0.38 | 2.1–2.3 |
| AGILANG native, batch A, measured beside it | 0.38 | 3.0–3.1 |
| The same AGILANG code through the C backend | 0.33 | 1.75–1.85 |
| Rust (miniz_oxide, bzip2 crate; the earlier built-ins) | 0.29–0.30 | 1.9–2.1 |
| gzip -d, bzip2 -d (system tools) | 0.30 | 2.0 |

2027-01-01, another 50 MB file (this repository's sources, repeated; gzip
-6 to 15.3 MB, bzip2 -9 to 14.1 MB), best of 3: native 0.34 s and 1.46 s,
the C backend 0.31 s and 1.19 s, the system tools 0.32 s and 1.62 s. This
batch did not change either decoder; the earlier numbers are for other data.

Batch B: bzip2 is 25–30% faster. Its move-to-front step shifts up to 255
entries per symbol; the native backend now turns such element-moving loops
into one memory move, and memory moves go 64 bytes at a time through vector
registers. gzip did not change: its matches are mostly a few bytes long and
overlap, where a loop is right. The C build still needs about 0.6 times the
instructions in the same functions (bzip2 441 against 666 million for a 9 MB
file); the rest is register use that Cranelift decides.

What else changed in batch B for JSON: making a text is one allocation and one
copy (`text_span`), a map's entries and slots are one block that starts with
room for 4, and `put` computes the key's hash once. Allocations per round fell
from 26 to 21 per record.

## Small loops (`loops/`)

`KERNEL=name ./program` runs one kernel; best of 5 runs each, in ms, the same
2-core machine, 2027-01-01, one after the other. "Before" is the compiler at
commit 6839554. Instructions counted with valgrind (callgrind).

| Kernel | Native before | Native now | C backend | Instructions now / C |
|---|---:|---:|---:|---:|
| `sum`: counting loop, 200 M turns | 102 | 101–107 | 82 | 2.0 |
| `sieve`: `List<bool>` of 20 M | 442 | 145–157 | 217 | 0.40 |
| `matmul`: `List<f64>`, 300 × 300 | 476 | 48 | 183 | 0.33 |
| `fib(32)`: calls | 11–12 | 11–12 | 6 | |
| `points`: list of structs | 65 | 45–48 | 0 (clang removes the loop) | |
| `bytes`: fill and hash 100 MB | 224 | 187–192 | 99 | 3.7 |

The list loops gained most: each element was a call of the prelude's method
and is now a check and a load (docs/NATIVE_BACKEND.md). `bytes` is two loops:
the hash (`h * 33 + b`, kept to 32 bits) went from 174 to 103 ms against C's
78; the fill loop stays at 67 ms against C's 24, because clang stores 16
bytes at a time there. The counting loop keeps a copy and a jump per turn
that Cranelift's register allocator adds. fib is as fast as before only
because functions now start on 64-byte lines: its instructions did not
change, and at its old address it took 14–15 ms.

## SQL (`sql/`, and the program in docs/SQL.md)

10,000 rows, native, best of 3, ms:

| | Before (6839554) | Now | SQLite (Python) |
|---|---:|---:|---:|
| 10,000 inserts in one transaction | 284–301 | 104–108 | 24 |
| 10,000 key lookups | 158–199 | 89–92 | 43 |
| 200 index lookups of 200 rows | 79–98 | 69–71 | 2 |
| GROUP BY over 10,000 rows | 15–19 | 13–14 | 2.2 |
| Scan of 10,000 rows | 10–14 | 10 | 0.4 |

Instructions for the inserts fell from 1.96 to 0.61 billion. Three changes:
a table's counters are a record of their own, so inserting no longer rewrites
its definition as JSON; definitions in the usual form are read without
building JSON values; and AGIDB no longer copies a transaction into its
table in an order that made lookups take hundreds of steps. SQLite is still
4 to 35 times faster.

## Against other languages (`compare/`)

`bash bench/compare/run.sh` builds the kernels of `loops/` in AGILANG (both
backends), C and C++ (gcc/g++ -O2), Rust (rustc -O), Go and plain Python
(stored as text, `python.txt`: the repository has no .py files), and the
JSON round of `json/`, and prints median times. It fails if any language
gives another checksum. CI runs it once on Linux after every push
(without Python). Median of 5 runs (Python: 1), ms, 2027-01-01, 2 cores:

| Kernel | AGILANG native | AGILANG via C | C (gcc -O2) | C++ (g++ -O2) | Rust (rustc -O) | Go | Python (plain) |
|---|---:|---:|---:|---:|---:|---:|---:|
| sum | 98 | 82 | 122 | 124 | 80 | 106 | 14,092 |
| sieve | 148 | 214 | 94 | 96 | 104 | 99 | 1,727 |
| matmul | 8 | 181 | 13 | 12 | 6 | 19 | 2,486 |
| fib | 12 | 6 | 3 | 3 | 5 | 12 | 221 |
| bytes | 122 | 93 | 137 | 142 | 97 | 228 | 13,064 |
| json | 25 | 24 | | | | 64 | 25 |

What it says and does not: the native backend is ahead of C, C++ and Go on
the matrix product (its loop runs on vectors with the same results) and
level with Go on calls and the counting loop. C, C++, Rust and Go are ahead
on the sieve, where AGILANG's `List<bool>` checks every index and the
others use a plain array, and on calls. Plain Python is 12 to 310 times
slower than AGILANG native on these loops; its JSON module is written in C, which is why it matches
AGILANG there. Python with NumPy or PyTorch runs native code and is a
different comparison, not made here. These are small kernels on one
shared cloud machine: they show where the compilers differ, not how fast
whole programs are.

## Vectors (2027-01-01)

Same machine, median of 7, ms; "before" is commit 71ece38:

| | Before | Vectors | C backend |
|---|---:|---:|---:|
| `matmul` (List<f64>, 300 × 300) | 48–51 | 8 | 181–203 |
| `bytes` (fill, then a hash that stays one by one) | 187–197 | 122–133 | 93–104 |
| fill of 100 MB alone | 67 | 25 | 24 |
| length of a 1 MB text, 200 times | 71 | 10 | 0 (clang keeps the first answer) |
| JSON with two 1 MB texts, 20 times | 49 | 17 | 33 |
| bench/json (short texts) | 28 | 28–29 | 25–26 |
| 10,000 SQL inserts | 105 | 94 | |
| gzip / bzip2 of 50 MB | 338 / 1,456 | 352 / 1,490 (noise) | 319 / 1,218 |

JSON with short texts and the decompressors did not change: their loops are
short or wait on the previous result.

## Batch 2, compiler part (AGP-004), 2027-01-01

bench/compare, median of 7 (Python: 1), ms. The machine ran about 10%
slower than for the table above (compare the C columns), so read the
columns against each other:

| Kernel | AGILANG native | AGILANG via C | C (gcc -O2) | C++ (g++ -O2) | Rust (rustc -O) | Go | Python (plain) |
|---|---:|---:|---:|---:|---:|---:|---:|
| sum | 113 | 91 | 139 | 140 | 91 | 117 | 16,099 |
| sieve | 118 | 246 | 102 | 103 | 112 | 108 | 1,903 |
| matmul | 7 | 204 | 14 | 14 | 7 | 22 | 2,791 |
| fib | 6 | 6 | 4 | 4 | 5 | 14 | 252 |
| bytes | 134 | 108 | 153 | 153 | 105 | 251 | 14,042 |
| json | 30 | 27 | | | | 74 | 29 |

Against C: the sieve went from 1.57 times C's time to 1.16 (filling the list
14 ms instead of 53: room made once and the length in a register; marking:
the list's items and length read once per loop), fib from 4 times to 1.5
(self calls made a loop, the rest placed once in itself), the matrix product
is level with Rust (four vectors a turn: a 600 × 600 product about 5%
faster). SQL and JSON did not change in this part.

## Batch 2, data part (AGP-005, AGP-006), 2027-01-01

bench/compare, median of 7, ms (without Python):

| Kernel | AGILANG native | AGILANG via C | C (gcc -O2) | C++ (g++ -O2) | Rust (rustc -O) | Go |
|---|---:|---:|---:|---:|---:|---:|
| sum | 107 | 86 | 134 | 133 | 87 | 112 |
| sieve | 113 | 242 | 100 | 100 | 107 | 105 |
| matmul | 7 | 195 | 14 | 14 | 6 | 20 |
| fib | 5 | 6 | 3 | 3 | 5 | 13 |
| bytes | 129 | 102 | 148 | 148 | 104 | 235 |
| json | 23 | 21 | | | | 72 |

10,000 prepared SQL inserts in one transaction: 95 to 63 ms (instructions 595
to 363 million, allocations 2.83 to 0.74 million). bench/json: 25 to 22–23
ms (instructions 1.39 to 1.15 billion, allocations 2.40 to 1.35 million).
Neither reaches its target (24 and 13 ms).

## Memory stress (bench/memory)

`bash bench/memory/run.sh` builds each program natively and reports time and
peak resident memory; `LIMITS=1` fails over a limit, and the programs run
again with `AGILANG_MEMCHECK=1`. Linux x86-64, 2027-01-01:

| Program | Size | Time | Peak |
| --- | --- | --- | --- |
| inserts.agi | 150,000 prepared inserts | 906 ms | 61 MB (728 MB at f3b0485), now 46 MB |
| inserts.agi | 1,000,000 prepared inserts | 6.6 s | 379 MB, the database in memory |
| statements.agi | 1,000,000 prepare/finalize | 4.0 s | under 1 MB (4 GB at f3b0485) |
| errors.agi | 1,000,000 exceptions | 106 ms | under 1 MB (96 MB before) |
| structs.agi | 10,000,000 structs with text and a list | 832 ms | under 1 MB |
| json.agi | 1,024 documents of 1 MB | 8.8 s | 50 MB (2.6 GB for 64 before), now 38 MB |

A 24-hour server run and 10,000 AMI Nano training steps have not been
measured yet.

`footprint.agi` prints where a database's memory goes after inserting,
deleting, compacting and reopening (docs/AGIDB.md, "Memory"). 1,000,000 rows,
2027-01-01: 286 MiB after the inserts, 495 MiB at most while deleting half
of them (897 before streaming), 310 MiB after the DELETE and 160 MiB after
reopening (633 before the span allocator).
