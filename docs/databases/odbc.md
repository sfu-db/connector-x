# ODBC

ODBC lets ConnectorX read through an installed database driver. It is an
opt-in build. The standard Python wheel does not link an ODBC driver manager.

## Build

Install a driver manager and a database driver of the same architecture as
your application. For example, on Ubuntu install `unixodbc-dev` and
`odbc-postgresql`. On macOS install `unixodbc` and make its library directory
visible to the linker. On Intel Macs, set `MACOSX_DEPLOYMENT_TARGET=10.15`
or later before invoking maturin, as the release build does.
Windows provides the ODBC driver manager. ConnectorX
does not bundle drivers.

From a source checkout, build the Python extension with the extra feature.

```sh
cd connectorx-python
uv sync --frozen
uv run maturin develop --uv --release --locked --features odbc
```

Rust users can enable `src_odbc` and `dst_arrow` with the default `fptr`
dispatcher. These features are separate from the Python `odbc` flag.
Enabling `src_odbc` adds `SourceType::Odbc` to the Rust enum. Include that
variant if you match every source explicitly.
Construct the source with `OdbcSource::new("odbc:///?dsn=Warehouse&max_connections=2")`.
Omit `max_connections` to allow one connection per partition.
`get_arrow` and `new_record_batch_iter` read into Arrow:

```rust
use connectorx::{get_arrow::get_arrow, prelude::*, sql::CXQuery};

let conn = parse_source(
    "odbc://user:password@localhost:5432/warehouse?driver=PostgreSQL%20Unicode&max_connections=2",
    None,
)?;
let queries = [CXQuery::naked("SELECT id, amount FROM sales")];
let batches = get_arrow(&conn, None, &queries, None)?.arrow()?;
```

## Connect and read

Use a data source name (DSN) configured in the driver manager, or specify the
registered driver name, server and database. Pass credentials separately to
`ConnectionUrl` so it can escape each component.

```python
import os
import connectorx as cx

dsn = cx.ConnectionUrl(backend="odbc", dsn="Warehouse")
conn = cx.ConnectionUrl(
    backend="odbc",
    driver="PostgreSQL Unicode",
    server="localhost",
    port=5432,
    database="warehouse",
    username=os.environ["DB_USER"],
    password=os.environ["DB_PASSWORD"],
    database_options={"max_connections": "2", "query_timeout_secs": "30"},
)

sql = "SELECT id, amount FROM sales"
frame = cx.read_sql(dsn, sql, index_col="id")
table = cx.read_sql(conn, sql, return_type="arrow")
with cx.read_sql(conn, sql, return_type="arrow_stream", batch_size=1024) as reader:
    for batch in reader:
        print(batch.num_rows)
```

`odbc:///?dsn=Warehouse` and the raw driver-manager string `DSN=Warehouse;`
are also valid. Raw strings must start with `Driver=`, `DSN=`, `FileDSN=` or
`Database=`. In a URL, an absolute database path needs a second slash, as in
`odbc:////data/x.db?driver=SQLite3`. For a relative file, use
`ConnectionUrl(backend="odbc", driver="SQLite3", database="../data/x.db")` or
`odbc:///?driver=SQLite3&Database=..%2Fdata%2Fx.db`. ConnectorX rejects
`.` and `..` segments in URL paths, including percent-encoded dots, and
forms such as `odbc:relative.db`. URL parsing can silently change those names.

To combine a raw string with ConnectorX
options, use a URL with a percent-encoded `odbc_connect` parameter instead of a
driver or DSN. Use exactly one nonempty driver or DSN. For a DSN without
a host, pass credentials through `ConnectionUrl` or the URL query parameters
`UID` and `PWD`. A custom `server_key`
must name a server attribute such as `Hostname`. It cannot replace the driver,
DSN, database, port, credentials or a ConnectorX option.

Percent-encode control characters and surrounding spaces in URL values.
The driver-manager connection string, after decoding and ODBC escaping, must
fit in 32,767 UTF-8 bytes on Unix or 32,767 UTF-16 code units on Windows.
Drivers can impose smaller limits. Connection strings, SQL and pre-execution
statements cannot contain NUL characters.

Do not log connection strings. Errors contain only the codes of driver
messages, as the messages can repeat credentials and values. The `odbc_api` crate
logs the messages as warnings. The Python package turns those logs off. In Rust, filter
out that target if you use a logger. Use only trusted driver names, paths and attributes.

- pandas (the default), `arrow` and `arrow_stream` require PyArrow.
  `return_type="polars"` reads the Arrow data directly with Polars 1.10 or newer
  and uses PyArrow with older versions. Polars 1.3 through 1.9 can drop all but
  the first batch if you pass an `arrow_c_stream` directly to `pl.DataFrame`.
- Each partition query runs once. The first one supplies the column names and types and
  runs before the others start. Automatic range discovery issues a separate query.
- A stream raises an error if a query fails partway. The end of a stream always means that it is
  complete.
- A query that returns more than one result set is an error, as only the first would be read.
  Statements that return only a row count can follow the query. If one of them fails, or a statement
  in `pre_execution_query` does, the read fails, even if the driver reports the error as a warning.
- `params`, `get_meta` and federated queries do not support ODBC.

## Partitioning

Pass a list of queries, or use `partition_on` with an integer column. Automatic partitioning
excludes rows where that column is NULL. Use a simple unquoted column name or alias.
ConnectorX wraps the query in a derived table to find the range and to select each partition.
The range lookup and reads use separate connections, so choose a stable result set.

ConnectorX rejects queries it cannot wrap safely, including multiple statements, `TOP`,
`FOR UPDATE`, a CTE that writes, or [executable comments](https://mariadb.com/docs/server/reference/sql-statements/comment-syntax).
Put a space after `--` to distinguish comments from arithmetic. SQL Server does not allow
`ORDER BY` in a derived table. For queries that cannot be wrapped, pass the SQL for each
partition as a list.

ConnectorX matches columns by position. Partitions must return the same types,
including decimal precision and scale. `pre_execution_query` runs on every
connection, including the one that looks up the range. Before running setup,
ConnectorX checks the protocol, statement lengths and NUL characters in every
submitted statement. Database errors in later queries can still occur after setup.

Only the `binary` protocol is supported. An explicit `protocol` argument
overrides a single `cxprotocol` URL parameter. Repeated parameters are
rejected even when their names differ only in case.

## Options

Pass these as URL query parameters or in `database_options`. ConnectorX sends all other parameters
to the driver. Use `server_key` if the driver has another name for `Server`. Some drivers ignore
`Port`. For SQL Server, write the port as part of the server: `server="host,1433"`.

| Option | Default | Meaning |
| --- | --- | --- |
| `max_connections` | one per partition | Concurrent partition connections. This also limits the number of completed batches queued for a stream. |
| `fetch_size` | 1024 | Rows per driver fetch, up to 65,536. ConnectorX reduces this to keep each partition's bound row buffers within 64 MiB. |
| `login_timeout_secs`, `query_timeout_secs` | none | Timeouts to request from the driver. Drivers can ignore them. |
| `type_fallback_to_varchar` | `false` | Ask the driver to convert unknown types to text using the same encoding as `VARCHAR`. |
| `replace_invalid_text` | `false` | Replace invalid Unicode with U+FFFD. Otherwise it is an error. |

All ConnectorX reads in a process, from any database, share one pool of worker threads. If you stop
reading a stream of several queries without closing it, those queries can occupy every worker. Another
read then waits until you read more of the stream or close it. A query that waits for
`max_connections` also occupies a worker.

If a partition fails or you close a stream, queries still waiting for a connection
stop. Calls already running in a driver may continue until they return or time out.
A producer can hold a batch while it waits for space in the queue.
The buffer limit excludes driver-side storage, decoded values and Arrow batches.
A single large value or row can exceed it.
If any column is very wide, or is of a `LONG` type or an unknown length, ConnectorX reads the result
one value at a time. This is slower than fetching rows in bulk. If such a column is short, cast it
to a type with a length, such as `VARCHAR(100)`. In turn, a value that is longer than the driver
declared is an error. Set `fetch_size=1` to read every column one value at a time. For example, the
PostgreSQL driver declares 255 characters for a `varchar` without a length.

## Types

| ODBC | Arrow | pandas |
| --- | --- | --- |
| `TINYINT`, `SMALLINT`, `INTEGER`, `BIGINT` | `Int64` | `Int64` |
| `BIGINT UNSIGNED` | `UInt64` | `UInt64` |
| `REAL` | `Float32` | `float32` |
| `FLOAT`, `DOUBLE` | `Float64` | `float64` |
| `DECIMAL(p, s)`, `NUMERIC(p, s)` | `Decimal128(p, s)` | `decimal.Decimal` |
| `BIT` | `Boolean` | `boolean` |
| `CHAR`, `VARCHAR`, `LONGVARCHAR` and their wide forms | `Utf8` | `object` or `str` |
| `BINARY`, `VARBINARY`, `LONGVARBINARY` | `LargeBinary` | `object` |
| `DATE` | `Date32` | `datetime64` |
| `TIME` | `Time64(us)` | `object` |
| `TIMESTAMP` | `Timestamp(us)` | `datetime64` |

The driver must report whether a `BIGINT` column is unsigned. If that lookup
fails, the read fails. Cast the column to `DECIMAL(20, 0)` to read either
signed or unsigned 64-bit values exactly when a driver lacks this metadata.

A missing or deleted row in a fetched block causes an error so that stale buffer
contents cannot appear in the result. A row warning can signal [loss of fractional
digits](https://learn.microsoft.com/en-us/sql/odbc/reference/syntax/sqlgetdata-function).
ConnectorX rejects rows marked with a warning and fixed-size values that the
driver reports as incomplete. It accepts a partial string or binary chunk only
when more data follows. It is an error if a driver does not report the length of a text
and the end of a chunk is ambiguous because of trailing zeros. If it does report the length, a chunk
can end early only by part of a character. Partial UTF-16 code units and inconsistent lengths are errors.
`replace_invalid_text` only handles encoding errors in complete data.
A value that does not fit its type exactly
is an error, as are decimals of more than 38 digits and
times more precise than microseconds, such as SQL Server's default `datetime2`. Cast those in the
query.

ConnectorX sees only what the driver reports. For example, the PostgreSQL driver returns `boolean`
as the text `1` or `0` unless `BoolsAsChar=0` is set, and converts `timestamptz` to the time zone
of the session. With that driver, dates and timestamps before the year 1 or after 9999, and `infinity`, come back as
other dates without an error. Cast such columns to text.

On Linux and macOS, `CHAR` and `VARCHAR` must arrive as UTF-8. Some drivers convert them to the
encoding of the client, which you may have to set, for example with `NLS_LANG` for Oracle.

Some drivers load the whole result before they return the first row, which defeats the purpose of
a stream. For the PostgreSQL driver, set `UseDeclareFetch=1` to avoid that.

## Test with PostgreSQL

With Docker and the PostgreSQL Unicode ODBC driver installed, run these
commands from the repository root. Set `POSTGRES_ODBC_DRIVER` to the
registered name or full driver path if it differs. The second command uses
the ODBC-enabled Python environment built above.

```sh
python3 scripts/odbc_postgres.py cargo test --locked -p connectorx \
  --no-default-features --features "src_odbc dst_arrow fptr" \
  --lib --test test_odbc -- --nocapture --test-threads=1
python3 scripts/odbc_postgres.py connectorx-python/.venv/bin/python -m pytest \
  connectorx-python/connectorx/tests/test_{connection_url,odbc}.py
```

The helper starts a loopback-only PostgreSQL 16 container, seeds synthetic rows, runs the command
and stops the container.
