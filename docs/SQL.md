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

Each `sql_run`, `sql_query` and `sql_exec` runs in a region of memory of its
own (`region_begin`, `region_switch`, `region_free`): the rows it decodes,
keys, text and errors are released when it ends, also when it fails or rolls
back, and the caller gets a copy of the result (`sql_result_copy`). What must
last lives outside scoped memory: pages and transactions in AGIDB, prepared
plans in `mem_alloc` memory behind a statement handle. So a statement must
never keep scoped memory in the database, the statement or its values; the
probes check this under AddressSanitizer (C backend) and `AGILANG_MEMCHECK=1`
(native).

A loop that runs statements also gives its turn's memory back (the parameter
list, the copy of the result), because these functions store nothing where it
outlives the call (see "Loop turns" in NATIVE_BACKEND.md).

Measured on Linux x86-64, native backend (bench/memory, medians where
timed):

| | f3b0485 | now |
| --- | --- | --- |
| 150,000 prepared inserts in one loop, peak | 728 MB | 60 MB |
| 1,000,000 prepared inserts, peak | | 379 MB (the database in memory) |
| 10,000 prepared inserts | 60 ms | 53 ms |
| 1,000,000 prepare/finalize cycles, peak | 4,055 MB | under 1 MB, 1 slot |

Memory that grows with a million rows is AGIDB's own (its tree, keys and
values are in memory), not statements: 150,000 rows in one transaction peak
at 36 MB. A `SELECT count(*)` over 150,000 rows still takes about 265 MB
while it runs (it decodes every row; the memory goes when it ends). Rows are
not streamed yet.

### Streaming (AGMEM-011)

- `SELECT count(*) FROM t` (no WHERE, GROUP BY, ORDER BY, LIMIT or OFFSET)
  is the table's row count, which every write keeps, in the session's own
  transaction too: it reads no rows.
- Aggregates of one table without GROUP BY, where each output is `count`,
  `sum`, `total`, `avg`, `min` or `max` of a value (not DISTINCT), are folded
  row by row, 64 rows at a time in a region: the rows are not kept. The
  values are those of the general path (the same compensated sums, the first
  of equal minimums and maximums).
- Other one-table queries read 64 rows at a time in a region, keeping
  copies of only the rows that pass WHERE.
- UPDATE and DELETE (AGMEM-015) list the numbers of the rows that may match
  (8 bytes a row; the keys are listed in a region), then go through them 64
  at a time, each batch in a region: a row is read, judged, changed,
  checked (UNIQUE, NOT NULL, FOREIGN KEY) and written before the next is
  read. Each row's new values come from its own old values, and the rows
  are those that matched before the statement began, as before. The
  statement is one transaction, or part of the open one: an error in any
  row undoes all of them (the probe checks a UNIQUE clash and a refused
  FOREIGN KEY after hundreds of rows). DELETE and UPDATE read the tables that point to theirs once per
  statement (before, once per row: in a large transaction that made a DELETE
  of 20,000 rows take 1.3 s; now 60 ms).

150,000 rows, native (bench/sql/query_memory.agi, peaks after the inserts):
`count(*)` 406 ms and 315 MB peak before, now under 1 ms and no memory;
`count(*) WHERE shop = 7` 303 to 129 ms; `sum(price)` 379 to 128 ms, at 48 MB
peak instead of 315. `examples/native/sql_stream_probe.agi` checks that
`count(*)` agrees with counting the rows in transactions, after rollbacks,
deletes, updates, failed inserts and reopening, and that a prepared
`SELECT *` runs the same 30 times.

A DELETE of 500,000 of 1,000,000 rows peaked at 897 MB and now at 495 MB:
286 MB of database, and about 210 MB that is mostly the transaction's own
writes (a deletion mark for each row and index entry, and the record written
at commit). Not streamed yet: joins, GROUP BY, ORDER BY and DISTINCT still
gather the rows first, and a transaction's writes stay in memory until it
commits (no spilling to disk or journal of staged writes).

### Statement handles

A prepared INSERT holds a handle to its plan: a slot of a table shared by the
program and a generation. `sql_finalize` frees the plan, adds one to the
slot's generation and lets a new statement use the slot, so a finalized
statement and every copy of it are refused (08003), finalizing twice does
nothing, and a program that prepares and finalizes forever uses a bounded
table. A slot whose generation reaches 2^31 - 1 is retired rather than
reused. The table has a lock of its own; one statement is still for one task
at a time, as in SQLite. `examples/native/sql_handle_probe.agi` tests reuse,
stale copies, double finalization, overflow and tasks.

## Not there yet

Subqueries, `UNION`, `INSERT ... SELECT`, `ON CONFLICT`, views, triggers,
window functions, `CHECK` constraints, `ON DELETE CASCADE`, join reordering,
savepoints, binary values and other processes sharing the file.
