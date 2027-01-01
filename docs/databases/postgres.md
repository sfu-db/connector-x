# Postgres

### Protocols
* `binary`: [Postgres Binary COPY protocol](https://www.postgresql.org/docs/current/sql-copy.html), recommend to use in general since fast data parsing speed.
* `csv`: [Postgres CSV COPY protocol](https://www.postgresql.org/docs/current/sql-copy.html), recommend to use when network is slow (`csv` usually results in smaller size than `binary`).
* `cursor`: Conventional wire protocol (slowest one), recommend to use only when `binary` and `csv` is not supported by the source (e.g. Redshift).

With `binary`, each partition reads the `COPY` output straight from the socket, which takes about
half the client CPU of going through `tokio_postgres`. This applies to plaintext connections to a
single host with trust, password, MD5 or SCRAM-SHA-256 authentication. Anything else, including
a server that offers TLS, reads through `tokio_postgres` as before; `RUST_LOG=connectorx=debug`
logs which path a read takes.

## Postgres Connection
```{hint}
Adding `sslmode=require` to connection uri parameter force SSL connection. Example: `postgresql://username:password@host:port/db?sslmode=require`. `sslmode=disable` to disable SSL connection.

To connect to redshift using username and password, replace `postgresql://` with `redshift://`.
```

To connect to redshift via PingFed, replace `postgresql://` with `redshift-iam://` (Rust users: enable the `src_redshift` feature; the Python package includes it) and provide the required arguments as query string parameters (see [AWS docs](https://docs.aws.amazon.com/redshift/latest/mgmt/options-for-providing-iam-credentials.html)). Other custom identity providers can be supported as well, feel free to contribute to [redshift-iam](https://github.com/antivirak/redshift-iam-rs) crate.

```py
import connectorx as cx
conn = 'postgres://username:password@server:port/database'         # connection token
query = "SELECT * FROM table"                                   # query string
cx.read_sql(conn, query)                                        # read data from Postgres
```

If the connection URL has no password, ConnectorX looks it up in the [libpq password file](https://www.postgresql.org/docs/current/libpq-pgpass.html), like `psql` does: `PGPASSFILE` if set, otherwise `~/.pgpass` (`%APPDATA%\postgresql\pgpass.conf` on Windows). On Unix the file must not be readable by group or others (`chmod 0600`). A password in the URL always takes precedence.

```py
cx.read_sql('postgresql://username@server:port/database', query)  # password from ~/.pgpass
```

Add `connect_timeout=<seconds>` to give up connecting sooner than the default 30 seconds, e.g. `postgresql://username:password@server:port/database?connect_timeout=5`. See [Connection timeout](../api.md#connection-timeout).

### Unix sockets

To connect over a Unix-domain socket (Linux and macOS), leave the host empty and give the
socket's directory in the `host` parameter, as with libpq. The directory can also stand in for
the host, percent-encoded. These two read through `/var/run/postgresql/.s.PGSQL.5432`:

```py
cx.read_sql('postgresql://username:password@/database?host=/var/run/postgresql', query)
cx.read_sql('postgresql://username:password@%2Fvar%2Frun%2Fpostgresql:5432/database', query)
```

Add `port=` (or `@:port`) when the server's port isn't 5432; it picks the socket file
`.s.PGSQL.<port>`. Unlike libpq, the directory must be given: there is no default socket
directory. TLS options are ignored for a socket, as in libpq, so `sslmode=require` still connects.
All protocols and partitioned reads work over a socket, and `binary` reads `COPY` output from it
directly.

## Partitioning

- **Without a partition column:** `partition_on="ctid"` splits a query that reads one table by ranges of the table's pages, so each connection reads its own share of the heap. No numeric column, no index and no MIN/MAX query is needed. It needs PostgreSQL 14 or later and a query of the form `SELECT ... FROM table [WHERE ...]`: no joins, subqueries in `FROM`, `DISTINCT`, `GROUP BY`, aggregates, window functions, `LIMIT` or `OFFSET`. It works on tables and materialized views; for a partitioned table, read its partitions.

  ```py
  cx.read_sql(postgres_url, "SELECT * FROM lineitem", partition_on="ctid", partition_num=8)
  ```

- **Balanced ranges:** when the query reads one table and `partition_on` is one of its columns, the ranges are placed using the column's statistics in `pg_stats` (its histogram and most common values), so the partitions hold about the same number of rows even when the values are skewed or have gaps. Without statistics (run `ANALYZE`), or when they don't cover the column's current range, the range is split into equal widths.

- **No range query when the statistics suffice:** without `partition_range`, ConnectorX normally runs `MIN`/`MAX` of the partition column over the whole query first, which for a join executes it once more. When the partition column is a column of one of the query's tables (joins included) and the query has no `WHERE`, `HAVING` or `LIMIT`, the range is estimated from `pg_stats` instead, at no cost. With a `WHERE` clause the range is looked up, since the filter may narrow it. Either way, the first and last partitions are open-ended (`col < b1`, `col >= bn`), so rows outside the range seen or estimated are still read. Rows where the partition column is NULL are not read, as before. A `partition_range` you give is applied as given.

- **One consistent snapshot:** with more than one partition, every partition, and the queries for the schema and the row count, read from the same exported snapshot (`pg_export_snapshot()`). The combined result is the table as of one moment, even while it is being written to. On servers that can't export a snapshot, such as Redshift, the partitions run in separate transactions as before.

## Postgres-Pandas Type Mapping

| Postgres Type   |      Pandas Type          |  Comment                           |
|:---------------:|:-------------------------:|:----------------------------------:|
| OID             | u32                       | a data type for identifying internal objects |
| BOOL            | bool, boolean(nullable)   |                                    |
| INT2            | int64, Int64(nullable)    |                                    |
| INT4            | int64, Int64(nullable)    |                                    |
| INT8            | int64, Int64(nullable)    |                                    |
| FLOAT4          | float64                   |                                    |
| FLOAT8          | float64                   |                                    |
| NUMERIC         | float64                   | cannot support precision larger than 28                                    |
| TEXT            | object                    |                                    |
| TSVECTOR        | object                    | PostgreSQL text representation, retaining lexemes, positions, and weights |
| BPCHAR          | object                    |                                    |
| VARCHAR         | object                    |                                    |
| CHAR            | object                    |                                    |
| BYTEA           | object                    |                                    |
| DATE            | datetime64[ns]            |                                    |
| TIME            | object                    |                                    |
| INTERVAL        | object                    | PostgreSQL text representation; `Interval(MonthDayNano)` in Arrow |
| TIMESTAMP       | datetime64[ns]            |                                    |
| TIMESTAMPZ      | datetime64[ns]            |                                    |
| UUID            | object                    |                                    |
| JSON            | object                    |                                    |
| JSONB           | object                    |                                    |
| ENUM            | object                    | need to convert enum column to text manually (`::text`) when using `csv` and `cursor` protocol |
| ltree           | object                    | binary protocol supported only after Postgres version 13 |
| lquery          | object                    | binary protocol supported only after Postgres version 13 |
| ltxtquery       | object                    | binary protocol supported only after Postgres version 13 |
| Inet            | object                    |                                    |
| Vector          | object                    | list of f32                        |
| HalfVec         | object                    | list of f32                        |
| Bit             | object                    |                                    |
| SparseVec       | object                    | list of f32                        |
| geometry (PostGIS)  | object                | bytes, EWKB; LargeBinary in Arrow  |
| geography (PostGIS) | object                | bytes, EWKB; LargeBinary in Arrow  |
| BOOL[]          | object                    | list of bool                       |
| INT2[]          | object                    | list of i64                        |
| INT4[]          | object                    | list of i64                        |
| INT8[]          | object                    | list of i64                        |
| FLOAT4[]        | object                    | list of f64                        |
| FLOAT8[]        | object                    | list of f64                        |
| NUMERIC[]       | object                    | list of f64                        |
| JSON[]          | object                    | list of JSON strings               |
| JSONB[]         | object                    | list of JSON strings               |

In Pandas, SQL NULL elements become `None` in the list.

`JSON[]` and `JSONB[]` are returned as lists of JSON text in Pandas and as
`LargeList<Utf8>` in Arrow. SQL NULL arrays and elements remain NULL, and the
JSON value `null` is returned as the string `"null"`. Numbers are read as in `JSON`
columns: those that don't fit a 64-bit integer go through a 64-bit float, which can
drop digits, and one outside its range is an error. As with `TEXT[]`, only
one-dimensional arrays are supported, and the CSV and simple protocols need the
default lower bound of 1.

`TSVECTOR` is returned as strings in Pandas, Arrow, and Polars without requiring
an explicit cast in the query. Binary, CSV, cursor, and simple protocols are
supported. As with other string columns, the CSV protocol cannot distinguish an
empty vector (`''::tsvector`) from `NULL`; use binary, cursor, or simple to preserve
that distinction. `TSQUERY` and `TSVECTOR[]` are not supported.

`INTERVAL` keeps months, days and time apart, as PostgreSQL does. In Pandas it is a
string such as `1 mon 3 days 04:05:06`; in Arrow it is `Interval(MonthDayNano)`, where a
time part beyond about 292 years, or `infinity`, is an error. Polars and Parquet have no
such type: cast the column in the query, e.g. `col::text`, or `extract(epoch from col)`
for a number of seconds. `INTERVAL[]` is not supported.

### PostGIS

PostGIS `geometry` and `geography` columns are read as bytes holding the value as
[EWKB](https://postgis.net/docs/using_postgis_dbmanagement.html#EWKB_EWKT): WKB that also
carries the SRID, if the value has one. That is what PostGIS sends, so every protocol returns
the same bytes, with no cast in the query. Shapely and GeoPandas read them directly:

```py
import geopandas

df = cx.read_sql(conn, "SELECT id, geom FROM places")
gdf = geopandas.GeoDataFrame(df, geometry=geopandas.GeoSeries.from_wkb(df["geom"]))
```

`shapely.from_wkb(df["geom"])` does the same without GeoPandas, and keeps the SRID
(`shapely.get_srid`). To get plain WKB without the SRID, select `ST_AsBinary(geom)` instead,
which is a `bytea` column. Arrow results are plain `LargeBinary` columns, without GeoArrow
extension metadata.

## Performance (db.m6g.4xlarge RDS)

- Time chart, lower is better.

<p align="center"><img alt="time chart" src="https://raw.githubusercontent.com/sfu-db/connector-agent/main/assets/pg-time.png"/></p>

- Memory consumption chart, lower is better.

<p align="center"><img alt="memory chart" src="https://raw.githubusercontent.com/sfu-db/connector-agent/main/assets/pg-mem.png"/></p>

In conclusion, ConnectorX uses **3x** less memory and **13x** less time compared with Pandas.
