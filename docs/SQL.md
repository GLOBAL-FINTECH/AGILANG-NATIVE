# SQL in AGILANG

`import std.sql` is a SQL database written in AGILANG and stored in an AGIDB
file: no server, no C, no Rust library. Native programs that use it are one
file.

```
import std.sql

let db: SqlDb = sql_open("shop.agidb")
sql_exec(db, "create table users(id integer primary key, name text not null unique, city text)")
sql_query(db, "insert into users(name, city) values (?, ?)", ["Ann", "Lusaka"])
let r: SqlResult = sql_query(db, "select id, name from users where city = ? order by name", ["Lusaka"])
if r.ok:
    for row in range(r.rows):
        print(sql_value(r, row, 0) + " " + sql_value(r, row, 1))
else:
    print(r.code + " " + r.error)       # SQLSTATE, such as 23505
sql_close(db)
```

| Call | |
|---|---|
| `sql_open(path)`, `sql_close(db)` | `db.ok`, `db.error` |
| `sql_exec(db, sql)`, `sql_query(db, sql, params)` | One statement. Parameters (`?` or `$1`) arrive as text and are never read as SQL. |
| `sql_prepare(sql)`, `sql_run(db, statement, params)` | Read once, run many times. A prepared INSERT runs from a compiled plan (below). |
| `sql_finalize(statement)` | Gives back a prepared statement's plan; running it (or a copy) afterwards gives `08003`. |
| `sql_value`, `sql_is_null`, `sql_column`; `r.rows`, `r.columns`, `r.affected`, `r.last_id`, `r.read`, `r.micros` | Values come back as text. `read` is the rows read from storage, `micros` the time taken. |

## What it understands

- **Tables**: `CREATE TABLE [IF NOT EXISTS]` with `INTEGER`, `REAL`, `TEXT`
  (and the usual names for them: `VARCHAR(40)`, `BIGINT`, `DOUBLE`, `BOOLEAN`
  as 0/1, dates as text), `PRIMARY KEY` (of one column or several), `NOT NULL`,
  `UNIQUE` (of one column or several), `DEFAULT`, `REFERENCES t(c)` and
  `FOREIGN KEY (c) REFERENCES t(c)`. `DROP TABLE [IF EXISTS]`. `ALTER TABLE`
  `ADD COLUMN`, `DROP COLUMN`, `RENAME TO`, `RENAME COLUMN a TO b`.
- **Indexes**: `CREATE [UNIQUE] INDEX [IF NOT EXISTS] name ON t(columns)`,
  `DROP INDEX`. `UNIQUE` columns, multi-column primary keys and foreign-key
  columns get indexes by themselves. An `INTEGER PRIMARY KEY` is the row's
  number.
- **Rows**: `INSERT INTO t [(columns)] VALUES (...), (...)`, `UPDATE t SET ...
  [WHERE]`, `DELETE FROM t [WHERE]`. A statement sees the rows as they were
  before it.
- **Queries**: `SELECT [DISTINCT] ... FROM t [AS a] [JOIN | LEFT JOIN | CROSS
  JOIN | , u ON ...] [WHERE] [GROUP BY] [HAVING] [ORDER BY expr|alias|number
  [ASC|DESC]] [LIMIT n [OFFSET m]]`; `SELECT` without `FROM`.
- **Expressions**: `+ - * / %` (whole numbers divide as whole numbers), `||`,
  comparisons, `AND OR NOT` with SQL's NULL logic, `IS [NOT] NULL`, `[NOT] IN
  (list)`, `[NOT] BETWEEN`, `[NOT] LIKE` (`%`, `_`; case matters), `CASE`,
  `CAST(x AS type)`; `count(*)`, `count([DISTINCT] x)`, `sum`, `total`, `avg`,
  `min`, `max`, `group_concat`; `lower upper length trim abs round substr
  replace instr coalesce ifnull nullif typeof`. Sums of decimals are
  compensated (Neumaier), as SQLite's are.
- **Constraints**: NOT NULL (`23502`), PRIMARY KEY and UNIQUE (`23505`),
  FOREIGN KEY on insert and update, and refusing to delete or change a row
  that others point to (`23503`, RESTRICT). Types are checked (`22P02`): an
  INTEGER column takes whole numbers (text such as '42' is read as one).
- **Transactions**: every statement that writes is atomic (one AGIDB record:
  all its rows and index entries or none). `BEGIN` ... `COMMIT` / `ROLLBACK`
  group statements; an error inside rolls the whole transaction back (the
  error says so), as PostgreSQL does. A commit fails with `40001` if another
  handle wrote since `BEGIN` (AGIDB's rule), so committed transactions are
  serializable among the handles of one program.
- **Plans**: `EXPLAIN SELECT ...` shows how each table is read: `SCAN`,
  `SEARCH ... USING PRIMARY KEY`, `USING INDEX name (c = ?)` or `RANGE OF c`,
  with an estimate of the rows. For each table of a join the cheapest of these
  is chosen from the conditions that hold once the tables before it are known
  (estimates from the table's row count: 1 for a unique key, a tenth for
  another index, a quarter for a range). Joins run in the order written,
  nested, using an index of the inner table when the join condition fits one.

## Compiled INSERT

A prepared INSERT keeps a plan in memory of its own (not scoped; it lives
until `sql_finalize`): the table definition's text, for each column its
type, flags, name and default, for each index its columns and key prefix,
and which column each value goes to. Each run compares the stored definition
with that text where AGIDB keeps it (`agidb_same`, no copy); when they are the
same, the rows are written without reading the definition, and the counters
are read where AGIDB keeps them (`agidb_peek`). Any change of the
definition, by this program, another handle or another program, gives a new
plan on the next run. Tables with FOREIGN KEY columns, and statements that
name columns wrongly, take the general path, which gives their errors. The
results, errors and file contents are the same as the general path's
(`examples/native/sql_plan_probe.agi` runs 3,000 random statements both ways
and compares every key and value). A prepared statement is for one task at a
time, as in SQLite.

## Storage

In the AGIDB file: `sql:t:TABLE` holds a table's definition (JSON),
`sql:n:TABLE` its next row number and number of rows ("next rows"). Files
written before this record (before commit 71ece38) have them only in the
definition. The larger next row number of the two is used, so a file that
an older std.sql writes to afterwards stays right; the number of rows only
guides the planner. An older std.sql reading a newer file can pick a row
number that is taken and then refuses that insert (23505); it cannot
overwrite a row. (std.sql was added in commit 6839554, one commit before
the record.) The rest: `sql:r:TABLE:N`
a row, and `sql:i:TABLE:INDEX:...` index entries, whose keys sort in the
values' order. AGIDB keeps its keys in a B+ tree (rebuilt in memory when the
file opens; the entries themselves are in the file), so index lookups and
ranges read only the rows they need.

## Checked

- `bench/sql/compare.agi`: the same 430 statements and 22 queries as SQLite
  3.55, giving the same 314 lines of answers (in CI, both backends). Five
  other random data sets gave the same answers as SQLite too.
- `examples/native/sql_probe.agi`: constraints, joins, plans, index upkeep,
  transactions, prepared statements, ALTER TABLE, errors, reopening.
- Both backends, x86-64 and ARM64; the C build under AddressSanitizer and
  UndefinedBehaviorSanitizer without a finding.

## Speed

On the same machine, 10,000 rows (median of 7):

| | std.sql native | SQLite (through Python) |
|---|---:|---:|
| 10,000 prepared inserts in one transaction | 63 ms | 24 ms |

Inserts were 290 ms at first, 95 ms before the compiled plan. What is left:
the B+ tree and the table at commit (a quarter), turning values into text
for the row and its keys, and about 74 allocations a row. SQLite is still
2.6 times faster here, and much faster at index lookups and scans.

### Memory of many statements

Functions that return a struct (such as `SqlResult`) or a pointer keep what
they make until their caller returns, and the compiler's ownership analysis
treats a `try` as keeping memory behind every variable it captures, so most
functions of std.sql keep their temporaries. A loop of 150,000 prepared
inserts in one function peaked at 5 GB before the compiled plan and at
0.7 GB now. Making that analysis follow what a `try` body writes is the next
step; until then, long-running programs should run batches of statements in a
function that returns a plain number, or in separate calls.

## Not there yet

Subqueries, `UNION`, `INSERT ... SELECT`, `ON CONFLICT`, views, triggers,
window functions, `CHECK` constraints, `ON DELETE CASCADE`, join reordering,
savepoints, binary values and other processes sharing the file.
