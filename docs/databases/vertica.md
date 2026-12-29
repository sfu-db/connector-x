# Vertica

Vertica 25.2 and later accept connections from PostgreSQL clients, and ConnectorX reads from
Vertica through its Postgres source. Use the `vertica://` scheme:

```py
import connectorx as cx
conn = 'vertica://username:password@server:5433/database'   # connection token
query = "SELECT * FROM table"                                # query string
cx.read_sql(conn, query)                                     # read data from Vertica
cx.read_sql(conn, query, partition_on="id", partition_num=4) # partitioned read
```

The connection options are those of a [Postgres connection](./postgres.md), e.g. `sslmode=require`.

### Protocols
* `simple`: the only protocol for Vertica, and the default for `vertica://`. Vertica has no
  `COPY ... TO STDOUT`, which `binary` and `csv` need, and in binary results it sends NUMERIC as
  text and DATE as a Julian day, which `cursor` cannot decode. Asking for another protocol is an
  error.

### Passwords

Vertica stores passwords as SHA-512 hashes by default, which the PostgreSQL protocol can only
check over TLS. Without TLS, a user with a password fails with
`FATAL: Authentication failed for username "..."`, from ConnectorX, `psql` and `psycopg2`
alike (Vertica's log says "Cannot auth user ..., since it uses SHA512 and we are
PG-compatible"). Users without a password are not affected. Either:

* enable TLS on the server (`ALTER TLS CONFIGURATION server CERTIFICATE ... TLSMODE 'ENABLE'`).
  ConnectorX then uses it by default (`sslmode=prefer`); add `sslmode=require` to insist on it.
* or store the user's password as MD5, which Vertica deprecates:
  `ALTER USER username SECURITY_ALGORITHM 'MD5' IDENTIFIED BY 'password';`

## Vertica-Pandas Type Mapping

Vertica reports PostgreSQL type OIDs, so the [Postgres mapping](./postgres.md) applies:

| Vertica Type    | Pandas Type               | Comment                                   |
|:---------------:|:-------------------------:|:-----------------------------------------:|
| INT             | int64, Int64(nullable)    | Vertica integers are 64 bits              |
| FLOAT           | float64                   |                                           |
| NUMERIC         | float64                   | cannot support precision larger than 28   |
| BOOLEAN         | bool, boolean(nullable)   |                                           |
| CHAR, VARCHAR, LONG VARCHAR | object        |                                           |
| DATE            | datetime64[ns]            |                                           |
| TIME            | object                    |                                           |
| TIMESTAMP       | datetime64[ns]            |                                           |
| TIMESTAMPTZ     | datetime64[ns]            | in UTC                                    |
| BINARY, VARBINARY, LONG VARBINARY | object  |                                           |
| UUID            | object                    | Vertica reads the nil UUID as NULL        |
| INTERVAL        | object                    | text; `Interval(MonthDayNano)` in Arrow   |
