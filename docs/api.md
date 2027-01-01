# Basic usage
ConnectorX enables you to run the SQL query, load data from databases into a Pandas Dataframe in the fastest and most memory efficient way.

## API
```python
connectorx.read_sql(conn: Union[str, Dict[str, str]], query: Union[List[str], str], *, return_type: str = "pandas", protocol: str = "binary", partition_on: Optional[str] = None, partition_range: Optional[Tuple[int, int]] = None, partition_num: Optional[int] = None, params: Optional[Sequence[Union[str, int, float, bool, None]]] = None)
```

## Parameters
- `conn: Union[str, Dict[str, str]]`: Connection string URI for querying single database or dict of database names (key) and connection string URIs (value) for querying multiple databases.
  - [ODBC](./databases/odbc.md) accepts driver or DSN URLs and raw driver-manager strings in an ODBC-enabled build. Its pandas route requires PyArrow.
  - Please check out [here](https://sfu-db.github.io/connector-x/databases.html) for connection string examples of each database
- `query: Union[str, List[str]]`: SQL query or list of partitioned SQL queries for fetching data.
- `return_type: str = "pandas"`: The return type of this function. It can be `arrow`, `arrow_stream`, `arrow_c_stream`, `pandas`, `modin`, `dask` or `polars`. See [Arrow without pyarrow](#arrow-without-pyarrow) for `arrow_c_stream`.
- `protocol: str = "binary"`: The protocol used to fetch data from source, default is `binary`. Check out [here](./databases.md) to see more details.
- `partition_on: Optional[str]`: The column to partition the result. On PostgreSQL, see [Partitioning](databases/postgres.md#partitioning) for `partition_on="ctid"` and how ranges are chosen.
- `partition_range: Optional[Tuple[int, int]]`: The value range of the partition column. Rows outside it are not read. On SQL Server, a `uniqueidentifier` column takes two GUID strings (see [Partitioning](databases/mssql.md#partitioning)). When it is not given, ConnectorX looks the range up (on PostgreSQL, often from `pg_stats` at no cost), and the first and last partitions are open-ended.
- `partition_num: Optional[int]`: The number of partitions to generate.
- `index_col: Optional[str]`: The index column to set for the result dataframe. Only applicable when `return_type` is `pandas`, `modin` or `dask`. 
- `pre_execution_query: Optional[Union[str, List[str]]]`: SQL query or list of SQL queries executed before main query. Can be used to set runtime configurations using SET statements (on Oracle: `ALTER SESSION` statements or PL/SQL blocks). Supported for Postgres, MySQL, Oracle, MsSQL and ODBC.
- `source_options: Optional[MsSqlOptions]`: Database-specific options that are not part of the connection string. Currently `connectorx.MsSqlOptions` for source "MsSQL", e.g. `MsSqlOptions(access_token=token)` to authenticate with a Microsoft Entra ID (Azure AD) access token with the default `mssql-tds` driver. See [MsSQL](./databases/mssql.md#microsoft-entra-id-access-token).
- `params: Optional[Sequence[Union[str, int, float, bool, None]]]`: Values for the placeholders in the query. See [Query parameters](#query-parameters).
- `batch_size: Optional[int]`: The maximum number of rows of each batch when `return_type` is `arrow_stream` or `arrow_c_stream`.

## Query parameters
Pass values that come from elsewhere, such as user input, with `params` instead of formatting them into the query, which allows SQL injection:

```python
cx.read_sql(postgres_url, "SELECT * FROM users WHERE name = $1 AND age > $2", params=[name, 18])
cx.read_sql(mysql_url, "SELECT * FROM users WHERE name = ? AND age > ?", params=[name, 18])
```

- Placeholders are `$1`, `$2`, ... for PostgreSQL, Redshift and Vertica, where one can be used repeatedly, and `?` for SQLite, MySQL, SQL Server, Oracle, BigQuery, Trino and ClickHouse. DuckDB, TDengine, ODBC and federated queries don't support parameters.
- A placeholder stands for one value: not for a table or column name, nor for a list. Write `IN ($1, $2)` with one placeholder per value.
- Values are `str`, `int` (64 bits), `float`, `bool` or `None`. Pass others, such as dates and decimals, as a `str` and cast it in the query: `CAST(? AS DATE)`.
- ConnectorX writes the values into the query as literals that cannot end early, rather than sending them separately. So they are visible wherever the query is, such as in the database's logs, in error messages, and in the queries that `partition_sql` returns, and a database's limit on the length of a literal applies (4000 bytes on Oracle).
- With parameters, a PostgreSQL or MySQL query can't contain a backslash directly before a quote, because its meaning depends on the server's settings.
- `partition_sql`, `get_meta` and `read_sql_pandas` take `params` too. With a list of queries, each one gets all the parameters. `pre_execution_query` gets none.

## Arrow without pyarrow
`return_type="arrow_c_stream"` returns a `connectorx.ArrowStream`. It implements the [Arrow PyCapsule Interface](https://arrow.apache.org/docs/format/CDataInterface/PyCapsuleInterface.html) (`__arrow_c_stream__` and `__arrow_c_schema__`), so any library that accepts such objects can read the result directly, and pyarrow does not need to be installed:

```python
import connectorx as cx
import polars as pl

stream = cx.read_sql(postgres_url, "SELECT * FROM lineitem", return_type="arrow_c_stream")
df = pl.DataFrame(stream)  # or pyarrow.table(stream), duckdb.sql("SELECT * FROM stream"), ...
```

- The batches (at most `batch_size` rows each, 10000 by default) are fetched while the consumer reads them, as with `arrow_stream`.
- The stream can be read once. Reading it again raises `ValueError`; run the query again instead. `ArrowStream.consumed` tells whether it has been read. Its schema (`__arrow_c_schema__`, `column_names`) stays available.
- A `requested_schema` from the consumer is followed when every column can be cast to the requested type; otherwise the result keeps its own schema, as the interface allows.
- An error after the stream has started is raised by the library reading it, with that library's exception type.
- Use Polars 1.10 or later for `pl.DataFrame(stream)`. Polars 1.3 through 1.9 can keep only the first batch and silently drop later rows.
- `return_type="polars"` reads the capsule directly with Polars 1.10 or later. With older versions, ConnectorX uses PyArrow to preserve all batches. `arrow` and `arrow_stream` still return PyArrow objects, and federated queries (a `dict` as `conn`) still need PyArrow.

## Connection timeout
Add `connect_timeout=<seconds>` to the connection string to bound how long ConnectorX waits for its database connections, e.g. `postgresql://username:password@server:port/database?connect_timeout=5`. The value is a whole number of seconds; 0 means no limit on the connect itself, as in libpq, so the 30-second default applies. Anything else is an error. Without it, the wait is 30 seconds.

While it waits, ConnectorX keeps retrying a connection that fails, so with wrong credentials or an unreachable server `read_sql` raises the error only when the timeout runs out. The error includes the last reason a connection failed, e.g. `timed out waiting for connection: db error: FATAL: password authentication failed for user "username"`.

`connect_timeout` works for PostgreSQL, MySQL, SQLite, Oracle and SQL Server. On PostgreSQL it is also libpq's own parameter, and it bounds each connection attempt too. On MySQL it bounds the TCP connect too, unless the URL sets the driver's `tcp_connect_timeout_ms`. On SQL Server it bounds the first connection, which ConnectorX opens before any other. Pressing Ctrl+C does not interrupt the wait.

## Errors
- Errors raised while reading the data, such as a failed connection, an invalid query or a value that cannot be converted, are raised as `RuntimeError` for every `return_type`. Invalid arguments are raised as `ValueError` before any query is sent.
- With `return_type="arrow_stream"`, an error that happens after the stream has started is raised when the next batch is taken from the reader, not by `read_sql`. Batches received before the error stay valid, and the reader ends after the error.

  ```python
  import connectorx as cx

  reader = cx.read_sql(mysql_url, "SELECT * FROM events", return_type="arrow_stream")
  try:
      for batch in reader:
          process(batch)
  except RuntimeError as e:
      ...  # the batches processed so far are complete
  ```

- A value that the database accepts but the result type cannot represent raises an error instead of being converted silently. For example, MySQL accepts the zero date `'0000-00-00'`, which has no Arrow or pandas equivalent. Convert such values in SQL, e.g. `NULLIF(col, '0000-00-00')` or `CAST(col AS CHAR)`.
- A `pyo3_runtime.PanicException` is a bug in ConnectorX. Please report it on [GitHub](https://github.com/sfu-db/connector-x/issues) with the query and the column types.

## Examples
- Read a DataFrame from a SQL using a single thread

  ```python
  import connectorx as cx

  postgres_url = "postgresql://username:password@server:port/database"
  query = "SELECT * FROM lineitem"

  cx.read_sql(postgres_url, query)
  ```

- Read a DataFrame parallelly using 10 threads by automatically partitioning the provided SQL on the partition column (`partition_range` will be automatically  queried if not given)

  ```python
  import connectorx as cx

  postgres_url = "postgresql://username:password@server:port/database"
  query = "SELECT * FROM lineitem"

  cx.read_sql(postgres_url, query, partition_on="l_orderkey", partition_num=10)
  ```

- Read a DataFrame parallelly using 2 threads by manually providing two partition SQLs (the schemas of all the query results should be same)

  ```python
  import connectorx as cx

  postgres_url = "postgresql://username:password@server:port/database"
  queries = ["SELECT * FROM lineitem WHERE l_orderkey <= 30000000", "SELECT * FROM lineitem WHERE l_orderkey > 30000000"]

  cx.read_sql(postgres_url, queries)

  ```
  
- Read a DataFrame parallelly using 4 threads from a more complex query

  ```python
  import connectorx as cx

  postgres_url = "postgresql://username:password@server:port/database"
  query = f"""
  SELECT l_orderkey,
         SUM(l_extendedprice * ( 1 - l_discount )) AS revenue,
         o_orderdate,
         o_shippriority
  FROM   customer,
         orders,
         lineitem
  WHERE  c_mktsegment = 'BUILDING'
         AND c_custkey = o_custkey
         AND l_orderkey = o_orderkey
         AND o_orderdate < DATE '1995-03-15'
         AND l_shipdate > DATE '1995-03-15'
  GROUP  BY l_orderkey,
            o_orderdate,
            o_shippriority 
  """

  cx.read_sql(postgres_url, query, partition_on="l_orderkey", partition_num=4)

  ```

- Read a DataFrame from a SQL joined from multiple databases (experimental, only support PostgreSQL for now)

  ```python
  import connectorx as cx

  db1 = "postgresql://username1:password1@server1:port1/database1"
  db2 = "postgresql://username2:password2@server2:port2/database2"
  query = "SELECT * FROM db1.nation n, db2.region r where n.n_regionkey = r.r_regionkey"

  cx.read_sql({"db1": db1, "db2": db2}, query)

  ```

