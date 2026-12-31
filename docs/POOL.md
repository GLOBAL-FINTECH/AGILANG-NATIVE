# std.pool: shared connections for tasks

`import std.pool` lets several tasks (for example the workers of
`http_serve_parallel`) share database or other connections safely. A task
leases a connection, uses it alone and gives it back. A lease waits only as
long as the caller allows.

```
import std.pool

let db: Pool = agidb_pool("app.agidb")

fn add_order(h: i64) -> bool:
    return agidb_put(h, "order:42", "{...}") == 0

fn main() -> i32:
    let r = agidb_transaction(db, 500, add_order)
    # 0 committed, 1 rolled back (add_order returned false),
    # 2 busy (no connection within 500 ms), 3 failed (or add_order threw)
    pool_close(db, pool_agidb_close)
    return r
```

| Function | What it does |
|---|---|
| `pool_new(size, open, close)` | Opens `size` connections with `open()` (0 or less is a failure; then the ones opened are closed). |
| `pool_ok(p)` | Whether the pool was made. |
| `pool_take(p, timeout_ms)` | A connection, or -1 if none came free in time. |
| `pool_give(p, h)` | Gives a connection back; false if it is not the pool's. |
| `pool_free(p)` | How many are not leased at this moment. |
| `pool_close(p, close)` | Closes all; call it after every lease is back. Returns the number of failed closes. |
| `agidb_pool(path, size = 1)` | A pool of AGIDB connections to one file. |
| `agidb_transaction(p, timeout_ms, work)` | Leases a connection, begins a transaction, runs `work(h)`, commits on true, rolls back on false or a throw, and always gives the connection back with no transaction open. |

Why a pool for AGIDB: its calls are safe from several threads, but a
transaction belongs to the connection. Two workers that share one handle
without leasing it can put their writes into each other's transactions.
Keep one connection per file you write (each connection has its own view of
the file); several make sense only for files that are only read.

Leases go through a channel, so taking and giving never block other tasks. A
task that finds the pool empty sleeps 1 ms and tries again until its time is
up.

`examples/native/pool_probe.agi` checks leases and timeouts, four tasks adding
1 a hundred times each in transactions on one connection (the total is 400),
rollback when the work says no or throws, and a busy pool.

AGIDB needs the AGILANG runtime library at run time (see NATIVE_BACKEND.md).
The `agilang-database-postgres` and `agilang-database-mysql` crates are
placeholders without a network client; there is no Postgres or MySQL
connection to pool yet.
