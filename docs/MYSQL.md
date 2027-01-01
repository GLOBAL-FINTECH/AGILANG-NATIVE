# MySQL and MariaDB from AGILANG

`import std.mysql` speaks the MySQL client/server protocol (4.1) directly: no
libmysqlclient, no C, no Rust library. It logs in with caching_sha2_password
(MySQL 8's default) or mysql_native_password (MariaDB's and older MySQL's), uses
AGILANG's own TLS with checked certificates, and sends values through
server-side prepared statements.

```
import std.mysql

let db: My = my_connect("mysql://app:secret@db.example.com:3306/shop?ssl-mode=VERIFY_IDENTITY")
if not db.ok:
    print(db.error)
let r: MyResult = my_query_params(db, "select id, name from users where city = ?", ["Lusaka"])
if r.ok:
    for row in range(r.rows):
        print(my_value(r, row, 0) + " " + my_value(r, row, 1))
else:
    print(r.code + " " + r.error)       # SQLSTATE, such as 23000
my_close(db)
```

| Call | |
|---|---|
| `my_connect(text)` | A URL or `key=value` pairs (`host port user password database ssl-mode connect_timeout`). `db.ok`, `db.error`, `db.version`. |
| `my_query(db, sql)` | SQL text, one statement or several. For SQL without outside values. |
| `my_query_params(db, sql, params)` | One statement with `?`, prepared on the server; the values travel apart from the SQL, so they cannot change it. |
| `my_value`, `my_is_null`, `my_column_of`, `r.affected`, `r.insert_id` | Values are text as MySQL writes them (prepared statements' binary values are written the same way). |
| `my_close(db)` | |

`ssl-mode`: `PREFERRED` (default) uses TLS when the server offers it,
`REQUIRED` and `VERIFY_IDENTITY` insist on it, `DISABLED` never uses it. With
TLS the certificate must lead to a trusted root (`SSL_CERT_FILE` or the
system's) and name the host; a server whose certificate fails is refused
rather than used without TLS. MySQL makes its own certificate when it first
starts, which nothing trusts: give its CA in `SSL_CERT_FILE`, install your own
certificate, or choose `DISABLED` knowingly.

caching_sha2_password sends the password itself only over TLS. Without TLS it
works only once the server has cached the password from an earlier login (RSA
key exchange is not there yet). The client never sends local files (`LOAD DATA
LOCAL` is refused).

## Pools

`my_pool`, `my_pool_query`, `my_pool_query_params`, `my_pool_transaction`,
`my_pool_usable` and `my_pool_close` work as PostgreSQL's pools do (docs/
POSTGRES.md), with "pool busy" when no connection came free in time.

Not there yet: RSA password exchange, COM_STMT_SEND_LONG_DATA, binary values
as bytes, cancelling a query, compression and macOS (no sockets there yet).
MariaDB servers (which end lists with EOF packets) follow a separate path that
is written but was not run against a MariaDB server here.

Checked by `examples/native/mysql_probe.agi` against MySQL 8.0 (both backends,
x86-64 and ARM64; both password methods; TLS with VERIFY_IDENTITY), and in CI
on Linux.
