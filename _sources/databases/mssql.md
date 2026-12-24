# MsSQL

```{note}
SQLServer does not need to specify protocol.
```

### MsSQL Connection
```{hint} 
if the user password has special characters, they need to be sanitized. example: `from urllib import parse; password = parse.quote_plus(password)`
```

```py
import connectorx as cx
conn = 'mssql://username:password@server:port/database?encrypt=true&trusted_connection=true'         # connection token
query = 'SELECT * FROM table'                                   # query string
cx.read_sql(conn, query)                                        # read data from MsSQL
```

### MSSQL Driver

ConnectorX uses `mssql-tds` by default. Pre-built Python wheels also include
the previous Tiberius backend for compatibility:

```py
import connectorx as cx

cx.mssql_driver = "tiberius"  # opt in before starting a query
cx.mssql_driver = "mssql-tds" # restore the default
```

Changing `mssql_driver` only affects queries started after the assignment.
Rust builds can select one backend with the `src_mssql_tds` or
`src_mssql_tiberius` Cargo feature; enabling both exposes the runtime switch.

Existing Python applications keep using `cx.read_sql(conn, query)` unchanged;
the driver choice does not add a required argument or require compiling wheels.
New wheels use `mssql-tds` by default. Set `cx.mssql_driver = "tiberius"` before
starting reads to retain the previous driver, including its TLS behavior.
The setting is process-wide: do not switch it while other threads start reads.

Rust builds using `src_mssql` (now an alias for `src_mssql_tds`) or the `all`
feature bundle link only `mssql-tds`. To keep the previous Tiberius source,
partition, and parser types, enable `src_mssql_tiberius` instead of
`src_mssql`. Tiberius is deprecated and will be removed in a future release.
Enabling both drivers explicitly selects the runtime-switchable wrapper;
its low-level types are not interchangeable with backend-specific types.

### Connection Parameters
* By adding `trusted_connection=true` to connection uri parameter, windows authentication will be enabled. `yes` and `1` (in any case) are accepted too, the spellings ODBC and SQLAlchemy `mssql+pyodbc` URLs use. 
    * Example: `mssql://host:port/db?trusted_connection=true`
* Windows domain logins (`DOMAIN\user`, written `DOMAIN%5Cuser` in the URL) use NTLM, which ConnectorX does not support with a username and password: such a URL is rejected before connecting. Use a SQL Server login, or `trusted_connection=true` without credentials in the URL to log in as the current Windows or Kerberos user. The one exception is the Tiberius driver on Windows (`cx.mssql_driver = "tiberius"`), which logs in to a domain account with NTLM.
* By adding `encrypt=true` to connection uri parameter, SQLServer will use SSL encryption. 
    * Example: `mssql://host:port/db?encrypt=true&trusted_connection=true`
* By adding `trust_server_certificate=true` to connection uri parameter, the SQLServer certificate will not be validated and it is accepted as-is. 
    * Example: `mssql://host:port/db?trust_server_certificate=true&encrypt=true`
* By adding `trust_server_certificate_ca=/path/to/ca-cert.crt` to connection uri parameter, the SQLServer certificate will be validated against the given CA certificate in addition to the system-truststore.
    * Example: `mssql://host:port/db?encrypt=true&trust_server_certificate_ca=/path/to/ca-cert.crt`
* By adding `connect_timeout=<seconds>` to connection uri parameter, connecting gives up after that many seconds instead of waiting up to 30 seconds for the connection pool. See [Connection timeout](../api.md#connection-timeout).
    * Example: `mssql://host:port/db?connect_timeout=5`
* `encoding_errors=strict|replace|ignore` chooses what happens to a `VARCHAR`, `CHAR` or `TEXT` value holding bytes that are not valid in its column's code page, and to an `NVARCHAR`, `NCHAR` or `NTEXT` value that is not valid UTF-16. See [Bytes invalid in a column's code page](#bytes-invalid-in-a-columns-code-page) and [Invalid UTF-16](#invalid-utf-16).
    * Example: `mssql://host:port/db?encoding_errors=replace`

### Bytes invalid in a column's code page

SQL Server stores non-Unicode `VARCHAR`, `CHAR` and `TEXT` values as bytes in
the code page of the column's collation, e.g. code page 950 (Big5) for
`Chinese_Taiwan_Stroke_CI_AS`, and ConnectorX decodes them with that code page.
SQL Server doesn't check those bytes, so a column can hold bytes the code page
can't decode, typically UTF-8 or another encoding written by an application.
The `encoding_errors` URL parameter says what to do with such a value, using
the names of Python's `bytes.decode(errors=...)`:

| `encoding_errors` | Effect |
|:------------------|:-------|
| `strict` (default) | The read fails with an error naming the column and its code page. No value is changed without notice. |
| `replace` | Each invalid byte sequence becomes U+FFFD (`�`), like `bytes.decode(..., "replace")`. Valid text is unchanged. `mssql-tds` driver only. |
| `ignore` | Each invalid byte sequence is dropped, like `bytes.decode(..., "ignore")`. Valid text is unchanged. `mssql-tds` driver only. |

The Tiberius driver decodes these values itself while parsing a row, so
ConnectorX never sees the bytes: it supports `strict` only and rejects
`replace` and `ignore`. It can't tell which column of a row failed either, so its error
lists the result's non-Unicode columns with their collations and code pages.

Other ways around the error:

* Let SQL Server convert the value: `SELECT CAST(col AS NVARCHAR(100)) AS col ...`.
  It substitutes `?` for, or drops, bytes it can't convert, so the result can
  differ from `replace`.
* Inspect the stored bytes with `CAST(col AS VARBINARY(100))`, and fix the data
  or store it in `NVARCHAR` columns.

### Invalid UTF-16

SQL Server stores `NVARCHAR`, `NCHAR` and `NTEXT` values as UTF-16 code units
without checking that they form valid UTF-16, so a value can hold an unpaired
surrogate: typically half of a character outside the Basic Multilingual Plane,
such as an emoji, cut off when the value was truncated to the column's length.
`encoding_errors` applies to these values as well, with the same choices:
`strict` (the default) fails the read with an error naming the column,
`replace` turns each unpaired surrogate into U+FFFD and `ignore` drops it.
`CAST(col AS VARBINARY(<length>))` shows the stored code units.

### Microsoft Entra ID access token

With the default `mssql-tds` driver, Azure SQL Database, Azure SQL Managed
Instance and other Entra ID-enabled servers can be queried with a Microsoft
Entra ID (formerly Azure AD) access token. The token is passed through
`MsSqlOptions` and the `source_options` argument, never in the connection
string:

```py
import connectorx as cx
from azure.identity import DefaultAzureCredential

token = DefaultAzureCredential().get_token("https://database.windows.net/.default").token
options = cx.MsSqlOptions(access_token=token)
conn = "mssql://myserver.database.windows.net:1433/mydb?encrypt=true"  # no username/password
df = cx.read_sql(conn, "SELECT * FROM table", source_options=options)
```

* Pass the raw token string; ConnectorX handles the wire encoding.
* `source_options` is also accepted by `get_meta`, `partition_sql` and `read_sql_pandas`.
  `MsSqlOptions` can only be used with `mssql://` connections, and its `repr`
  never shows the token.
* The connection string must not contain a username or password, nor
  `trusted_connection=true`; combining them with a token is an error.
* Tokens expire (typically after 60–90 minutes). ConnectorX only uses the token
  to open connections for the current call, so acquire a fresh token (or reuse
  a cached, unexpired one from `azure-identity`) for each call.
* The Tiberius driver (`cx.mssql_driver = "tiberius"`) does not support access
  tokens and raises an error when one is given.
* Rust users pass `SourceOptions::MsSql(MsSqlOptions::new().with_access_token(token))`
  to `get_arrow_with_options`, `new_record_batch_iter_with_options` or
  `partition_with_options`, or call `MsSQLSource::new_with_options` directly.
  The existing functions without options are unchanged.

### `mssql-tds` backend details

`src_mssql` and `src_mssql_tds` both link only TDS. Enable
`src_mssql_tiberius` as well for runtime selection.

The TDS backend shares a bounded connection pool across metadata, row counts,
and partition readers, sized by `MsSQLSource::new`'s `nconn`. Partitions acquire
leases only while executing, so there may be more partitions than connections.
Like Tiberius, `trusted_connection=true` selects integrated authentication on
Windows, or on Unix when the `integrated-auth-gssapi` feature is enabled.

TLS settings are not fully equivalent between the drivers:

| URL setting | Tiberius | `mssql-tds` |
|:------------|:---------|:------------|
| `encrypt` unset | `NotSupported` (prelogin `0x02`), advertises TLS as unsupported | `PreferOff` (`0x00`); login-only TLS, or full-session TLS when required by the server |
| `encrypt=false` | `Off` (`0x00`) | `PreferOff` (`0x00`) |
| `encrypt=true` | `Required` (`0x03`) | `Required` (`0x03`) |

`mssql-tds` has no public setting matching Tiberius's unset default. Its
login-only TLS also skips certificate-chain validation unconditionally, even with
`trust_server_certificate=false`. Use `encrypt=true` to require full-session
TLS with certificate validation; chain validation is disabled only if
`trust_server_certificate=true` is explicitly requested in this mode.
Boolean values for `encrypt` and `trust_server_certificate` are case-insensitive.

`trust_server_certificate_ca` is rejected by the TDS backend: the driver's
certificate-pinning option is not a substitute for CA validation.

### Partitioning

`partition_on` takes an integer or float column, or a `uniqueidentifier` column:

```py
cx.read_sql(conn, "SELECT * FROM orders", partition_on="order_guid", partition_num=8)
```

SQL Server does not sort GUIDs the way they read. For
`b0b1b2b3-b4b5-b6b7-b8b9-b10b11b12b13b14b15` it compares the last group (`b10` to `b15`)
first, then `b8 b9`, then `b7 b6`, `b5 b4` and `b3 b2 b1 b0`, bytes compared unsigned.
ConnectorX reads `MIN` and `MAX` of the column, splits that range into `partition_num` equal
ranges in this order, and reads each with `'<guid>' <= col AND col < '<guid>'`. Random
(`NEWID()`) GUIDs spread evenly over the partitions. Sequential (`NEWSEQUENTIALID()`) ones usually do so
too, but the gaps between them vary, and after a restart of the server's machine the sequence
can start again from a lower value, so some partitions can be larger than others. To skip the `MIN`/`MAX` query, give the range as two GUID strings, both included:
`partition_range=("<min guid>", "<max guid>")`. As with numeric columns, rows whose partition
column is NULL are not read.

### SQLServer-Pandas Type Mapping
| SQLServer Type  |      Pandas Type            |  Comment                           |
|:---------------:|:---------------------------:|:----------------------------------:|
| TINYINT         | int64, Int64(nullable)      |                                    |
| SMALLINT        | int64, Int64(nullable)      |                                    |
| INT             | int64, Int64(nullable)      |                                    |
| BIGINT          | int64, Int64(nullable)      |                                    |
| FLOAT           | float64                     |                                    |
| NUMERIC         | float64                     |                                    |
| DECIMAL         | float64                     | cannot support precision larger than 28                                   |
| BIT             | bool, boolean(nullable)     |                                    |
| VARCHAR         | object                      |                                    |
| CHAR            | object                      |                                    |
| TEXT            | object                      |                                    |
| NVARCHAR        | object                      |                                    |
| NCHAR           | object                      |                                    |
| NTEXT           | object                      |                                    |
| VARBINARY       | object                      |                                    |
| BINARY          | object                      |                                    |
| IMAGE           | object                      |                                    |
| DATETIME        | datetime64[ns]              |                                    |
| DATETIME2       | datetime64[ns]              |                                    |
| SMALLDATETIME   | datetime64[ns]              |                                    |
| DATE            | datetime64[ns]              |                                    |
| DATETIMEOFFSET  | datetime64[ns]              |                                    |
| TIME            | object                      |                                    |
| UNIQUEIDENTIFIER| object                      |                                    |

Other types are not read: a query that returns an `xml`, `sql_variant`, `json` or `vector` column, or a CLR type (`geography`, `geometry`, `hierarchyid` or user-defined), fails with an error that names the column. Convert the column in the query, e.g. `CAST(col AS nvarchar(max))`, or `col.ToString()` for a CLR type. With `mssql_driver = "tiberius"`, `sql_variant` and CLR-type columns still panic inside the driver, before ConnectorX sees the column.

### Performance (r5.4xlarge docker in another EC2 instance)

**Modin does not support read_sql on Mssql**

- Time chart, lower is better.

<p align="center"><img alt="time chart" src="https://raw.githubusercontent.com/sfu-db/connector-x/main/assets/mssql-time.png"/></p>

- Memory consumption chart, lower is better.

<p align="center"><img alt="memory chart" src="https://raw.githubusercontent.com/sfu-db/connector-x/main/assets/mssql-mem.png"/></p>

In conclusion, ConnectorX uses **3x** less memory and **14x** less time compared with Pandas.
