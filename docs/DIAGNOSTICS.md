# std.diag: diagnostics that do not stop the program

`import std.diag` gives a program a log of problems and slow spots that cannot
block, crash or slow the work it watches.

```
import std.diag

fn main() -> i32:
    diag_open("app.diag.log", 1024)   # once, before tasks start
    diag_background(200)              # optional: a task writes every 200 ms
    diag("info", "started")
    diag_missing("gpu", "using the processor")
    diag_unsupported("libasound.so.2", "no sound on this machine")
    let t: i64 = diag_start()
    serve_page()
    diag_done("serve page", t, 50)    # noted only if it took over 50 ms
    diag_close()                      # writes what is left, returns the counts
    return 0
```

| Function | What it does |
|---|---|
| `diag_open(path, capacity = 1024)` | Makes the queue of `capacity` messages and remembers the file. False if already open. |
| `diag(kind, message)` | Queues one message. Never waits, never throws. |
| `diag_missing(feature, fallback)` | `missing` message: a feature the program did without. |
| `diag_unsupported(dependency, why)` | `unsupported` message: a library or service that is not there. |
| `diag_start()` / `diag_done(name, start, limit_ms)` | `slow` message when the work took longer than the limit. Returns its milliseconds. |
| `diag_flush()` | Writes queued messages to the file; returns how many. |
| `diag_background(every_ms = 200)` | Starts a task that calls `diag_flush` every `every_ms`. |
| `diag_stats()` | `[queued, dropped, written, write failures]`. |
| `diag_close()` | Stops the task, writes the rest, closes the queue, returns the counts. |
| `redact(text)` | The text with secret values replaced by `[hidden]`. |

Each line of the file is: unix milliseconds, tab, kind, tab, message.

## Guarantees

- **Bounded.** The queue holds `capacity` messages of up to 276 bytes; longer
  messages are cut. When the queue is full, or another thread is using it at
  that moment, the message is dropped and counted. `diag` never waits for it.
- **Redacted before it is queued.** Secret values never reach the queue or the
  file:
  - `name=value`, `name: value` and `"name": "value"`, where the name contains
    pass, secret, token, auth, cookie, session, credential or pwd; or a part of
    it (split at `_` and `-`) is key, pin, ssn, cvv or card; or it ends in
    apikey or privatekey;
  - the credential after `Bearer` or `Basic`;
  - runs of 12 or more digits, with spaces or dashes between them (card and
    account numbers).

  Redaction works from patterns. A secret in free text without a name, such as
  `my code is hunter2`, is not recognised, so never pass secrets to `diag`.
- **Isolated.** A failed write is counted in `diag_stats` and the program goes
  on. The writer task catches its own errors. No `diag` function throws.
- **Report only.** Diagnostics never allow, retry or skip anything. They cannot
  change an authentication, authorization, encryption or transaction decision.
- The counters use the runtime's synchronized channel counters, which hold a
  lock for a few instructions.

## Cost

Measured on Linux x86-64 for a 40-byte message with one `name=value` pair: 2.4 µs
per `diag` call built natively (1.4 µs built with C), and 0.25 µs per line
written. At 4,000 messages a second, one core spends under 1 % on them. Without
`diag_open`, a call returns at once.

`examples/native/diag_probe.agi` checks the redaction rules, dropping when the
queue is full, slow-work reports, the writer task and a file that cannot be
written.

## Symbols for profilers

Native Linux programs now carry a symbol table (`.symtab`) that names every
function, so `perf`, `valgrind`, `gdb` and crash reports show names instead of
addresses. It is not loaded and changes nothing the program does. Functions
placed in their callers by the optimizer have no symbol of their own.
