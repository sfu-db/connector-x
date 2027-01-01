# BigQuery

```{note}
BigQuery does not need to specify protocol.
```

```{warning}
Currently, BigQuery does not support to apply paritition on Query with limit clause. 
For example, `cx.read_sql(conn, 'select * from table limit 10', parition_num=3, partition_on='int')` will fail.
If you want to fetch result from query with limit clause, please do not use partitioning.
```

### BigQuery Connection

**Authentication File:** BigQuery connection need an authentication json file from Google Cloud Platform. If you do not have an authentication json file, you can create your BigQuery authentication [here](https://cloud.google.com/docs/authentication/getting-started).

```py
import connectorx as cx
authentication_file_path = '/home/user/path/auth.json'      # path to your authentication json file
conn = 'bigquery://' + authentication_file_path             # connection token
query = 'SELECT * FROM `database.dataset.table`'            # query string
cx.read_sql(conn, query)                                    # read data from BigQuery
```

The path is percent-decoded. On Windows, put the drive after the third slash: `bigquery:///C:/path/auth.json`.

**Application default credentials:** without a key file, leave the path empty and name the project to bill the queries to. ConnectorX then uses [application default credentials](https://cloud.google.com/docs/authentication/application-default-credentials): the file named by `GOOGLE_APPLICATION_CREDENTIALS`, or, on Google Cloud (e.g. Compute Engine or a notebook VM), the instance's service account.

```py
import connectorx as cx
conn = 'bigquery://?project_id=my-project'                  # or 'bigquery://' with GOOGLE_CLOUD_PROJECT set
cx.read_sql(conn, 'SELECT * FROM `database.dataset.table`')
```

### BigQuery-Pandas Type Mapping
| BigQuery Type             |      Pandas Type            |  Comment                           |
|:-------------------------:|:---------------------------:|:----------------------------------:|
| Bool, Boolean             | bool, boolean(nullable)     |                                    |
| Int64, Integer            | int64, Int64(nullable)      |                                    |
| Float64, Float            | float64                     |                                    |
| Numeric                   | float64                     |                                    |
| String                    | object                      |                                    |
| BYTES                     | object                      |                                    |
| Time                      | object                      |                                    |
| DATE                      | datetime64[ns]              |                                    |
| Datetime                  | datetime64[ns]              |                                    |
| TIMESTAMP                 | datetime64[ns]              | UTC                                |