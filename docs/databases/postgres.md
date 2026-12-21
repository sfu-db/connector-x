# Postgres

### Protocols
* `binary`: [Postgres Binary COPY protocol](https://www.postgresql.org/docs/current/sql-copy.html), recommend to use in general since fast data parsing speed.
* `csv`: [Postgres CSV COPY protocol](https://www.postgresql.org/docs/current/sql-copy.html), recommend to use when network is slow (`csv` usually results in smaller size than `binary`).
* `cursor`: Conventional wire protocol (slowest one), recommend to use only when `binary` and `csv` is not supported by the source (e.g. Redshift).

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
| BOOL[]          | object                    | list of bool                       |
| INT2[]          | object                    | list of i64                        |
| INT4[]          | object                    | list of i64                        |
| INT8[]          | object                    | list of i64                        |
| FLOAT4[]        | object                    | list of f64                        |
| FLOAT8[]        | object                    | list of f64                        |
| NUMERIC[]       | object                    | list of f64                        |

`TSVECTOR` is returned as strings in Pandas, Arrow, and Polars without requiring
an explicit cast in the query. Binary, CSV, cursor, and simple protocols are
supported. As with other string columns, the CSV protocol cannot distinguish an
empty vector (`''::tsvector`) from `NULL`; use binary, cursor, or simple to preserve
that distinction. `TSQUERY` and `TSVECTOR[]` are not supported.

## Performance (db.m6g.4xlarge RDS)

- Time chart, lower is better.

<p align="center"><img alt="time chart" src="https://raw.githubusercontent.com/sfu-db/connector-agent/main/assets/pg-time.png"/></p>

- Memory consumption chart, lower is better.

<p align="center"><img alt="memory chart" src="https://raw.githubusercontent.com/sfu-db/connector-agent/main/assets/pg-mem.png"/></p>

In conclusion, ConnectorX uses **3x** less memory and **13x** less time compared with Pandas.
