# TDengine

* Reads through the REST interface of [taosAdapter](https://docs.tdengine.com/reference/components/taosadapter/)
  (`/rest/sql`, port 6041 by default), which ships with TDengine 3.x. Neither the native client
  library (`libtaos`) nor any other client software has to be installed.
* taosAdapter answers each query with one JSON document holding all its rows. Large results are
  best read with `partition_on`, which splits the query into several smaller ones that run in
  parallel.

## Connection

```py
import connectorx as cx
conn = 'taos://username:password@server:6041/database'   # connection token
query = 'SELECT * FROM meters'                             # query string
cx.read_sql(conn, query)                                   # read data from TDengine
```

* Schemes: `taos://` and `taosws://` (the scheme the official Rust connector uses for its
  WebSocket connection) connect over HTTP; `taoswss://`, `taos+https://` and `taosws+https://`
  connect over HTTPS, on port 443 unless the URL names one.
* Without a user name, TDengine's default credentials `root`/`taosdata` are used. Reserved
  characters in the user name or password must be percent-encoded (`@` as `%40`).
* The database is optional; without it, tables have to be qualified (`db.table`).
* `token=...` (TDengine Cloud) is sent instead of a user name and password.
* `tz=...` (e.g. `tz=Asia%2FShanghai`) sets the time zone of the session on the server, which
  is how TDengine reads timestamp literals such as `'2024-01-01 00:00:00'` in the query.
  Timestamps in the result are always returned in UTC.

## Partitioning

`partition_on` accepts integer columns, floating-point columns (their range is widened to whole
numbers) and `TIMESTAMP` columns. A timestamp column is split on its integer value in the
database precision (milliseconds, microseconds or nanoseconds since the epoch), so an explicit
`partition_range` has to be given in that unit. Partitioning on any other type is rejected.
`BIGINT UNSIGNED` columns can only be used when their values fit in a signed 64-bit integer.

```py
cx.read_sql(conn, 'SELECT * FROM meters', partition_on='ts', partition_num=4)
```

## TDengine-Pandas Type Mapping

Every column is read as nullable, so integers and booleans use pandas' nullable dtypes.

|      TDengine Type       |        Pandas Type         |                    Comment                    |
| :----------------------: | :------------------------: | :-------------------------------------------: |
|        TIMESTAMP         |       datetime64[ns]       | UTC; ms, µs and ns database precision         |
|           BOOL           |          boolean           |                                               |
| TINYINT/SMALLINT/INT/BIGINT |           Int64          |                                               |
| TINYINT/SMALLINT/INT UNSIGNED |          Int64         |                                               |
|     BIGINT UNSIGNED      |           UInt64           |                                               |
|       FLOAT/DOUBLE       |          float64           |                                               |
|      DECIMAL(p, s)       |          float64           |                                               |
|  VARCHAR/BINARY, NCHAR   |           object           |                                               |
|           JSON           |           object           | the tag's JSON text                           |
|        VARBINARY         |           object           | bytes                                         |
|         GEOMETRY         |           object           | bytes (little-endian WKB)                     |
|       other types        |           object           | text                                          |

## TDengine-Arrow Type Mapping

|       TDengine Type        |          Arrow Type           |
| :------------------------: | :---------------------------: |
|         TIMESTAMP          |   Timestamp(Nanosecond, None)  |
|            BOOL            |            Boolean            |
| TINYINT/SMALLINT/INT/BIGINT |   Int8/Int16/Int32/Int64     |
|    ... UNSIGNED variants   |  UInt8/UInt16/UInt32/UInt64   |
|           FLOAT            |            Float32            |
|           DOUBLE           |            Float64            |
|       DECIMAL(p, s)        |     Decimal128(38, 10)        |
| VARCHAR/BINARY, NCHAR, JSON |             Utf8             |
|    VARBINARY, GEOMETRY     |          LargeBinary          |

Every column is nullable.
