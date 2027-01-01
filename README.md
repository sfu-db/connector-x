# ConnectorX [![status][ci_badge]][ci_page] [![discussions][discussion_badge]][discussion_page] [![Downloads][download_badge]][download_page]

[ci_badge]: https://github.com/sfu-db/connector-x/actions/workflows/ci.yml/badge.svg?branch=main&event=push
[ci_page]: https://github.com/sfu-db/connector-x/actions/workflows/ci.yml
[discussion_badge]: https://img.shields.io/badge/Forum-Github%20Discussions-blue
[discussion_page]: https://github.com/sfu-db/connector-x/discussions
[download_badge]: https://pepy.tech/badge/connectorx
[download_page]: https://pepy.tech/project/connectorx

Load data from <img src="https://raw.githubusercontent.com/sfu-db/connector-x/main/assets/sources.gif" width="6.5%" style="margin-bottom: -2px"/> to <img src="https://raw.githubusercontent.com/sfu-db/connector-x/main/assets/destinations.gif" width="7%" style="margin-bottom: -2px"/>, fast.

ConnectorX loads data from many databases into pandas, Arrow and Polars with parallel, partitioned reads, and with bounded memory through `return_type="arrow_stream"`. See [Performance](#performance) for how it compares with ADBC and DuckDB.

What you need is one line of code:

```python
import connectorx as cx

cx.read_sql("postgresql://username:password@server:port/database", "SELECT * FROM lineitem")
```

Optionally, you can accelerate the data loading using parallelism by specifying a partition column.

```python
import connectorx as cx

cx.read_sql("postgresql://username:password@server:port/database", "SELECT * FROM lineitem", partition_on="l_orderkey", partition_num=10)
```

The function will partition the query by **evenly** splitting the specified column to the amount of partitions.
ConnectorX will assign one thread for each partition to load and write data in parallel.
Currently, we support partitioning on **numerical** columns (**cannot contain NULL**) for **SPJA** queries.

On PostgreSQL 14 or newer, a query that reads one table can also be split by the table's pages, with no partition column (in releases after 0.4.6):

```python
cx.read_sql("postgresql://username:password@server:port/database", "SELECT * FROM lineitem", partition_on="ctid", partition_num=10)
```

### Getting the most out of partitioning

- **For a whole PostgreSQL table, use `partition_on="ctid"`.** Each partition reads its own range of pages, so no index, partition column or MIN/MAX query is needed, and all partitions read one consistent snapshot of the table. It works for queries that read one table row by row (filters are fine; joins, `GROUP BY` and `LIMIT` are not).
- **Otherwise, index the partition column.** Each partition runs its own range query (`... WHERE col >= a AND col < b`). Without an index on the column, the database scans the whole table once per partition. In our 2026 benchmark, 8 partitions on 6M Postgres rows took 1.42 s without an index on the partition column and 1.01 s with one.
- **Pass `partition_range` when you know it.** Without it, ConnectorX needs the column's range. On PostgreSQL it estimates the range from the table's statistics when the column belongs to a table and the query has no `WHERE`, `HAVING` or `LIMIT`. Otherwise it runs `SELECT MIN(col), MAX(col) FROM (<query>)`, which executes the whole query once more: for a join in the benchmark, that was 2–3 s of a 7 s load.
- **pandas output counts the rows first.** It needs the row count to size its arrays, so each partition runs a `COUNT(*)` over its own range before reading it, which executes the query a second time. Arrow and Polars output skip it, so for an expensive query `return_type="arrow"` followed by `.to_pandas()` can be faster.
- **Stream with `return_type="arrow_stream"`** to keep memory flat. 30M rows streamed in 31–65 MB, against 2–12 GB to materialise them.
- **More partitions aren't always faster.** Over a high-latency link to MySQL, one partition beat eight in the benchmark ([#1240](https://github.com/sfu-db/connector-x/issues/1240)).

**Experimental: We are now providing federated query support, you can write a single query to join tables from two or more databases!**
```python
import connectorx as cx
db1 = "postgresql://username1:password1@server1:port1/database1"
db2 = "postgresql://username2:password2@server2:port2/database2"
cx.read_sql({"db1": db1, "db2": db2}, "SELECT * FROM db1.nation n, db2.region r where n.n_regionkey = r.r_regionkey")
```
By default, we pushdown all joins from the same data source. More details for setup and configuration can be found [here](https://github.com/sfu-db/connector-x/blob/main/Federation.md).

Check out more detailed usage and examples [here](https://sfu-db.github.io/connector-x/api.html). A general introduction of the project can be found in this 2021 [blog post](https://towardsdatascience.com/connectorx-the-fastest-way-to-load-data-from-databases-a65d4d4062d5).

# Installation

```bash
pip install connectorx
```

Check out [here](https://sfu-db.github.io/connector-x/install.html#build-from-source-code) to see how to build python wheel from source.

# Performance

In December 2026 we compared ConnectorX with [ADBC](https://arrow.apache.org/adbc/) 1.13 and [DuckDB](https://duckdb.org/)'s Postgres and MySQL scanners (2.0.1). The test read TPC-H `lineitem` (30M rows at scale factor 5), and a join of `lineitem` with `orders` that the database has to run (16M rows), from PostgreSQL 17 and MySQL 8.4. Median wall time in seconds; ConnectorX used its best partition count (1, 4 or 8):

| Workload | ConnectorX | ADBC | DuckDB |
|---|---:|---:|---:|
| PostgreSQL table scan → Arrow | **4.8** | 41.1 | **4.8** |
| PostgreSQL table scan → pandas | **7.7** | 54.0 | 12.4 |
| PostgreSQL join → Arrow | **7.7** | 24.3 | 17.9 |
| MySQL table scan → Arrow | **16.3** | 68.7 | 97.7 |
| MySQL join → Arrow | **21.8** | 41.3 | 70.2 |
| Memory to stream the PostgreSQL scan | **32–76 MB** | 103 MB | 413 MB |

The PostgreSQL rows are from the current `main`, with `partition_on="ctid"` for the table scans. Since ConnectorX 0.4.6 its Postgres reads are faster: they split tables by pages, decode the binary `COPY` stream without per-row allocations, and read it straight from the socket ([#1247](https://github.com/sfu-db/connector-x/issues/1247)). With 0.4.6, the scan to Arrow took 8.1 s. The MySQL rows are from the original run with 0.4.6. Everything ran on one machine (Apple M4 Pro, databases in local Docker containers), with an index on the partition column for the column-partitioned reads. A second set of runs added 5 ms of network latency. The full results, method and caveats are in the [report](https://github.com/sfu-db/connector-x/blob/main/benchmarks/report/head-to-head-2026.pdf) and in [discussion #1226](https://github.com/sfu-db/connector-x/discussions/1226). The scripts are in [`benchmarks/`](https://github.com/sfu-db/connector-x/tree/main/benchmarks) (`head-to-head.py` and `run_head_to_head.sh`), so you can rerun them.

## When another tool fits better

- **Whole PostgreSQL tables:** for copying a whole table into Arrow, ConnectorX with `partition_on="ctid"` and DuckDB's Postgres scanner are level (4.8 s each). Streamed, DuckDB was faster (3.6 s against 4.7 s) but held 413 MB where ConnectorX held 76 MB. With ConnectorX 0.4.6, which has no `ctid` partitioning, DuckDB was 1.5–2× faster at copying whole tables.
- **A standard, cross-language API:** ADBC drivers. In the benchmark they were slower than ConnectorX on every workload, and the PostgreSQL driver returns `NUMERIC` columns as strings.

ConnectorX is the better pick for MySQL, for queries the database has to run (joins, filters, aggregations), for pandas output, for streaming with bounded memory, and for sources the others don't cover, such as SQL Server, Oracle, BigQuery, ClickHouse and Trino.

## How does ConnectorX stay fast with a small memory footprint?

We observe that existing solutions more or less do data copy multiple times when downloading the data.
Additionally, implementing a data intensive application in Python brings additional cost.

ConnectorX is written in Rust and follows "zero-copy" principle.
This allows it to make full use of the CPU by becoming cache and branch predictor friendly. Moreover, the architecture of ConnectorX ensures the data will be copied exactly once, directly from the source to the destination.

## How does ConnectorX download the data?

Upon receiving the query, e.g. `SELECT * FROM lineitem`, ConnectorX will first get the schema of the result set. Depending on the data source, this process may involve issuing a `LIMIT 0` query `SELECT * FROM lineitem LIMIT 0`.

Then, if `partition_on` is specified, ConnectorX needs the range of the partition column. It issues `SELECT MIN($partition_on), MAX($partition_on) FROM (SELECT * FROM lineitem)`, unless `partition_range` is given or, on PostgreSQL, the range can be estimated from the table's statistics.
After that, the original query is split into partitions based on the range, e.g. `SELECT * FROM (SELECT * FROM lineitem) WHERE $partition_on > 0 AND $partition_on < 10000`. The first and last partitions are open-ended, so no row outside an estimated range is lost. With `partition_on="ctid"` on PostgreSQL, the split is by the table's pages instead and no range query runs.
On PostgreSQL, partitions read one exported snapshot when the server can export one, so together they see the table as of one moment.
For destinations that allocate all their memory up front (pandas), each partition first counts its rows, e.g. `SELECT COUNT(*) FROM (<partition query>)`. Arrow, Polars and `arrow_stream` grow their buffers as data arrives and skip the count.

Finally, ConnectorX uses the schema (and, for pandas, the count) to allocate memory and download the data by executing the queries normally.

Once the downloading begins, there will be one thread for each partition so that the data are downloaded in parallel at the partition level. The thread will issue the query of the corresponding
partition to the database and then write the returned data to the destination row-wise or column-wise (depends on the database) in a streaming fashion.


# Supported Sources & Destinations

Example connection string, supported protocols and data types for each data source can be found [here](https://sfu-db.github.io/connector-x/databases.html).

For more planned data sources, please check out our [discussion](https://github.com/sfu-db/connector-x/discussions/61).

## Sources
- [x] Postgres
- [x] Mysql
- [x] Mariadb (through mysql protocol)
- [x] Sqlite
- [x] Redshift (through postgres protocol)
- [x] Clickhouse
- [x] SQL Server
- [x] Azure SQL Database (through mssql protocol)
- [x] Oracle
- [x] Big Query
- [x] Trino
- [x] Vertica 25.2+ (through postgres protocol)
- [x] TDengine (through taosAdapter's REST interface)
- [x] [ODBC](docs/databases/odbc.md) (opt-in build for Arrow and pandas)
- [ ] ...

## Destinations
- [x] Pandas
- [x] PyArrow
- [x] Modin (through Pandas)
- [x] Dask (through Pandas)
- [x] Polars (through PyArrow)

# Documentation

Doc: https://sfu-db.github.io/connector-x/intro.html
Rust docs: [stable](https://docs.rs/connectorx) [nightly](https://sfu-db.github.io/connector-x/connectorx/)

# Next Plan

Checkout our [discussion][discussion_page] to participate in deciding our next plan!

# Historical Benchmark Results

## 2021: pandas, Modin, Dask and turbodbc

The original comparison loaded a 10x TPC-H lineitem table (8.6GB) from Postgres into a DataFrame with each Python solution that provided a `read_sql` function, with 4 cores parallelism.

### Time chart, lower is better.

<p align="center"><img alt="time chart" src="https://raw.githubusercontent.com/sfu-db/connector-x/main/assets/pg-time.png"/></p>

### Memory consumption chart, lower is better.

<p align="center"><img alt="memory chart" src="https://raw.githubusercontent.com/sfu-db/connector-x/main/assets/pg-mem.png"/></p>

In that comparison, ConnectorX used up to **3x** less memory and **21x** less time (**3x** less memory and **13x** less time compared with Pandas). More [here](https://github.com/sfu-db/connector-x/blob/main/Benchmark.md#benchmark-result-on-aws-r54xlarge).

## Per-commit benchmarks

https://sfu-db.github.io/connector-x/dev/bench/

# Developer's Guide
Please see [Developer's Guide](https://github.com/sfu-db/connector-x/blob/main/CONTRIBUTING.md) for information about developing ConnectorX.

# Supports

You are always welcomed to:
1. Ask questions & propose new ideas in our github [discussion][discussion_page].
2. Ask questions in stackoverflow. Make sure to have #connectorx attached.

# Organizations and Projects using ConnectorX

[<img src="https://raw.githubusercontent.com/pola-rs/polars-static/master/logos/polars-logo-dark.svg" height="60" style="margin-bottom: -2px"/>](https://github.com/pola-rs/polars)
[<img src="https://raw.githubusercontent.com/sfu-db/dataprep/develop/assets/logo.png" height="60" style="margin-bottom: -2px"/>](https://dataprep.ai/)
[<img src="https://github.com/modin-project/modin/blob/3d6368edf311995ad231ec5342a51cd9e4e3dc20/docs/img/MODIN_ver2_hrz.png?raw=true" height="60" style="margin-bottom: -2px"/>](https://modin.readthedocs.io)

To add your project/organization here, reply our post [here](https://github.com/sfu-db/connector-x/discussions/146)

# Citing ConnectorX

If you use ConnectorX, please consider citing the following paper:

Xiaoying Wang, Weiyuan Wu, Jinze Wu, Yizhou Chen, Nick Zrymiak, Changbo Qu, Lampros Flokas, George Chow, Jiannan Wang, Tianzheng Wang, Eugene Wu, Qingqing Zhou. [ConnectorX: Accelerating Data Loading From Databases to Dataframes.](https://www.vldb.org/pvldb/vol15/p2994-wang.pdf) _VLDB 2022_.

BibTeX entry:

```bibtex
@article{connectorx2022,
  author    = {Xiaoying Wang and Weiyuan Wu and Jinze Wu and Yizhou Chen and Nick Zrymiak and Changbo Qu and Lampros Flokas and George Chow and Jiannan Wang and Tianzheng Wang and Eugene Wu and Qingqing Zhou},
  title     = {ConnectorX: Accelerating Data Loading From Databases to Dataframes},
  journal   = {Proc. {VLDB} Endow.},
  volume    = {15},
  number    = {11},
  pages     = {2994--3003},
  year      = {2022},
  url       = {https://www.vldb.org/pvldb/vol15/p2994-wang.pdf},
}
```

# Contributors

<a href="https://github.com/sfu-db/connector-x/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=sfu-db/connector-x" alt="Contributors" />
</a>
