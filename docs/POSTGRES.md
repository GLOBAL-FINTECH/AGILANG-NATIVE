# PostgreSQL from AGILANG

`import std.postgres` speaks PostgreSQL's wire protocol (version 3) directly:
no libpq, no C, no Rust library. Passwords use SCRAM-SHA-256 (the server must
prove it knows the password too); TLS is AGILANG's own, and certificates are
always checked.

```
import std.postgres

let db: Pg = pg_connect("postgres://app:secret@db.example.com:5432/shop?sslmode=verify-full")
if not db.ok:
    print(db.error)
let r: PgResult = pg_query_params(db, "select id, name from users where city = $1", ["Lusaka"])
if r.ok:
    for row in range(r.rows):
        print(pg_value(r, row, 0) + " " + pg_value(r, row, 1))
else:
    print(r.code + " " + r.error)       # SQLSTATE, such as 23505
pg_close(db)
```

| Call | |
|---|---|
| `pg_connect(text)` | A URL or `key=value` pairs (`host port user password dbname sslmode connect_timeout`). `db.ok`, `db.error`, `db.settings` (what the server reported, such as `server_version`). |
| `pg_query(db, sql)` | Runs SQL text, one statement or several. Use it for SQL without outside values. |
| `pg_query_params(db, sql, params)` | One statement with `$1`, `$2`, ... The values travel apart from the SQL (the extended protocol), so they cannot change it. |
| `pg_value(r, row, column)`, `pg_is_null(r, row, column)`, `pg_column(r, name)`, `pg_affected(r)` | Values are text as PostgreSQL writes them. |
| `pg_close(db)` | |

A result holds the rows of the last statement, or the first error (`r.ok`
false, `r.code` the SQLSTATE, `r.error` "SQLSTATE: message"); the connection
stays usable after an error. Transactions are SQL (`begin`, `commit`).

`sslmode`: `prefer` (default) uses TLS when the server offers it, `require` and
`verify-full` insist on it, `disable` never uses it. With TLS the certificate
must lead to a trusted root (`SSL_CERT_FILE` or the system's) and name the host;
unlike libpq, `prefer` and `require` check this too, and a server whose
certificate fails is refused rather than used without TLS. Plain-text passwords
are sent only over TLS; MD5 passwords are refused.

## Pools

`pg_pool(text, size)` opens `size` connections that tasks share:
`pg_pool_query(pool, wait_ms, sql)`, `pg_pool_query_params(...)` and
`pg_pool_transaction(pool, wait_ms, work)` (0 committed, 1 rolled back by
work, 2 no connection in time, 3 failed). A lease waits at most `wait_ms`;
when none came free the result is `53300: pool busy`. A connection that fails
is left out (`pg_pool_usable` counts the rest); the pool does not open new
ones, so make a new pool when too few are left. A pooled query that leaves a
transaction open is rolled back. Checked by `examples/native/db_pool_probe.agi`:
eight tasks on four connections, exhaustion, waiting, transactions, and a
connection the server ends.

Not there yet: binary values, COPY, LISTEN/NOTIFY, cancelling a running query,
channel binding (SCRAM-SHA-256-PLUS) and macOS (no sockets there yet).

Checked by `examples/native/postgres_probe.agi` against PostgreSQL 16 (both
backends, x86-64 and ARM64; TLS with verify-full), and in CI on Linux.
