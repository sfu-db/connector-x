"""Head-to-head: read one Postgres or MySQL table into Python with ConnectorX, ADBC and DuckDB.

Every measurement runs in a fresh subprocess, so peak RSS is not polluted by earlier runs.
The timed section covers connecting and reading; imports are excluded.

Usage:
  python head-to-head.py bench --url URL --table SCHEMA.TABLE [--repeat 5] [--json out.json]
  python head-to-head.py run --url URL --table SCHEMA.TABLE --tool TOOL --ret RET [--partitions N]

ConnectorX partitions on l_orderkey by default; --partition-on ctid splits a Postgres table by
pages instead, with no index or MIN/MAX query.

The database comes from the URL scheme: postgresql:// or mysql://.

Workloads: scan (SELECT * FROM table, the default) and join (lineitem JOIN orders, run by the
server; needs the orders table, see run_head_to_head.sh load-orders).

Tools:  cx (ConnectorX),
        adbc (adbc-driver-postgresql; for MySQL the ADBC Driver Foundry driver, `dbc install mysql`),
        duckdb (DuckDB postgres / mysql extension; for join, DuckDB joins the scanned tables itself),
        duckdb-pass (join only: postgres_query / mysql_query passthrough, the server joins)
Rets:   arrow (pyarrow.Table), pandas, polars, stream (Arrow record batches, consumed and dropped)

Requires: connectorx adbc-driver-postgresql adbc-driver-manager pyarrow pandas polars duckdb
"""

import argparse
import json
import platform
import resource
import statistics
import subprocess
import sys
import time
from urllib.parse import urlsplit

PARTITION_COL = "l_orderkey"  # default for --partition-on; "ctid" splits Postgres tables by pages
CHECK_COL = "l_extendedprice"

# "join" workload: a join the server executes, returning a large result (about 57% of lineitem).
JOIN_SQL = (
    "SELECT l.*, o.o_custkey, o.o_orderdate, o.o_orderpriority"
    " FROM {schema}.lineitem l JOIN {schema}.orders o ON l.l_orderkey = o.o_orderkey"
    " WHERE o.o_orderdate >= DATE '1995-01-01'"
)


def queries(workload: str, table: str) -> tuple[str, str]:
    """The query sent to the server, and the same query in DuckDB over the attached database."""
    if workload == "join":
        schema = table.split(".")[0]
        return JOIN_SQL.format(schema=schema), JOIN_SQL.format(schema=f"src.{schema}")
    return f"SELECT * FROM {table}", f"SELECT * FROM src.{table}"


def peak_rss_mb() -> float:
    rss = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # ru_maxrss is bytes on macOS, kilobytes on Linux.
    return rss / 2**20 if platform.system() == "Darwin" else rss / 2**10


def is_mysql(url: str) -> bool:
    return urlsplit(url).scheme == "mysql"


def duckdb_attach(url: str) -> str:
    """The ATTACH statement for DuckDB's postgres or mysql extension."""
    p = urlsplit(url)
    if is_mysql(url):
        dsn = f"host={p.hostname} port={p.port or 3306} user={p.username} password={p.password}"
        return f"ATTACH '{dsn}' AS src (TYPE mysql, READ_ONLY)"
    dsn = (
        f"host={p.hostname} port={p.port or 5432} user={p.username} "
        f"password={p.password} dbname={p.path.lstrip('/')}"
    )
    return f"ATTACH '{dsn}' AS src (TYPE postgres, READ_ONLY)"


def adbc_connect(url: str):
    if is_mysql(url):
        import adbc_driver_manager.dbapi

        # Driver installed with `dbc install mysql` (ADBC Driver Foundry).
        return adbc_driver_manager.dbapi.connect(driver="mysql", db_kwargs={"uri": url})
    import adbc_driver_postgresql.dbapi

    return adbc_driver_postgresql.dbapi.connect(url)


def read(
    tool: str,
    ret: str,
    url: str,
    table: str,
    partitions: int,
    workload: str = "scan",
    partition_on: str = PARTITION_COL,
):
    query, duck_query = queries(workload, table)
    if tool == "cx":
        import connectorx as cx

        kwargs = {}
        if partitions > 1:
            kwargs = dict(partition_on=partition_on, partition_num=partitions)
        if ret == "stream":
            reader = cx.read_sql(url, query, return_type="arrow_stream", **kwargs)
            return consume(reader)
        return cx.read_sql(url, query, return_type=ret, **kwargs)

    if tool == "adbc":
        with adbc_connect(url) as conn, conn.cursor() as cur:
            cur.execute(query)
            if ret == "stream":
                return consume(cur.fetch_record_batch())
            table_ = cur.fetch_arrow_table()
        if ret == "pandas":
            return table_.to_pandas()
        if ret == "polars":
            import polars as pl

            return pl.from_arrow(table_)
        return table_

    if tool in ("duckdb", "duckdb-pass"):
        import duckdb

        con = duckdb.connect()
        con.execute("LOAD mysql" if is_mysql(url) else "LOAD postgres")
        con.execute(duckdb_attach(url))
        if tool == "duckdb":
            # DuckDB runs the query itself over the attached tables (scans with pushdown, local
            # joins). Both extensions expose the source's schemas (MySQL: databases) as src.<schema>.
            rel = con.sql(duck_query)
        else:
            # Passthrough: the server runs the query, DuckDB only receives the result.
            fn = "mysql_query" if is_mysql(url) else "postgres_query"
            rel = con.sql(f"SELECT * FROM {fn}('src', '{query.replace(chr(39), chr(39) * 2)}')")
        if ret == "stream":
            return consume(rel.to_arrow_reader())
        if ret == "pandas":
            return rel.df()
        if ret == "polars":
            return rel.pl()
        return rel.to_arrow_table()

    raise SystemExit(f"unknown tool {tool}")


def consume(reader) -> dict:
    """Drain a RecordBatchReader without keeping the batches."""
    rows, total, dtype = 0, 0.0, None
    for batch in reader:
        rows += batch.num_rows
        col = batch.column(batch.schema.get_field_index(CHECK_COL))
        dtype = str(col.type)
        total += float(sum_column(col))
    return {"rows": rows, "sum": total, "type": dtype}


def sum_column(col) -> float:
    import pyarrow as pa
    import pyarrow.compute as pc

    if pa.types.is_decimal(col.type) and col.type.bit_width < 128:
        # e.g. decimal64 from the ADBC MySQL driver: pyarrow has no sum kernel for it yet
        col = col.cast(pa.decimal128(col.type.precision, col.type.scale))
    if pa.types.is_decimal(col.type) or pa.types.is_floating(col.type):
        return pc.sum(col).as_py() or 0
    # e.g. opaque extension types: fall back to the storage values as strings
    storage = col.storage if isinstance(col, pa.ExtensionArray) else col
    return float(sum(float(v) for v in storage.to_pylist() if v is not None))


def summarize(result) -> dict:
    if isinstance(result, dict):
        return result
    module = type(result).__module__
    if module.startswith("pyarrow"):
        col = result.column(CHECK_COL)
        return {
            "rows": result.num_rows,
            "sum": float(sum(sum_column(c) for c in col.chunks)),
            "type": str(col.type),
        }
    if module.startswith("polars"):
        col = result[CHECK_COL]
        # Go through Arrow: polars cannot cast extension types (ADBC's opaque NUMERIC) to float.
        return {"rows": result.height, "sum": float(sum_column(col.to_arrow())), "type": str(col.dtype)}
    col = result[CHECK_COL]  # pandas
    return {"rows": len(result), "sum": float(col.astype(float).sum()), "type": str(col.dtype)}


def cmd_run(args) -> None:
    # Import the tool's packages before timing so import cost is excluded.
    adbc_module = "adbc_driver_manager.dbapi" if is_mysql(args.url) else "adbc_driver_postgresql.dbapi"
    modules = {"cx": "connectorx", "adbc": adbc_module, "duckdb": "duckdb", "duckdb-pass": "duckdb"}
    __import__(modules[args.tool])
    import pyarrow, pandas, polars  # noqa: F401,E401

    base = peak_rss_mb()
    start = time.perf_counter()
    result = read(
        args.tool, args.ret, args.url, args.table, args.partitions, args.workload, args.partition_on
    )
    seconds = time.perf_counter() - start
    peak = peak_rss_mb()
    out = summarize(result)
    out.update(seconds=seconds, peak_rss_mb=peak, base_rss_mb=base)
    print(json.dumps(out))


CONFIGS = [
    ("cx", 1), ("cx", 4), ("cx", 8),
    ("adbc", 1),
    ("duckdb", 1),
]
RETS = ["arrow", "pandas", "polars", "stream"]


TOOLS = ["cx", "adbc", "duckdb", "duckdb-pass"]


def cmd_bench(args) -> None:
    results = []
    # Passthrough only differs from a plain DuckDB scan when the server has real work to do.
    configs = CONFIGS + ([("duckdb-pass", 1)] if args.workload == "join" else [])
    for ret in args.rets:
        for tool, parts in configs:
            if args.tools and tool not in args.tools:
                continue
            runs = []
            for _ in range(args.repeat):
                proc = subprocess.run(
                    [sys.executable, __file__, "run", "--url", args.url, "--table", args.table,
                     "--tool", tool, "--ret", ret, "--partitions", str(parts),
                     "--workload", args.workload, "--partition-on", args.partition_on],
                    capture_output=True, text=True,
                )
                if proc.returncode != 0:
                    err = (proc.stderr.strip().splitlines() or ["?"])[-1]
                    runs = [{"error": err}]
                    break
                runs.append(json.loads(proc.stdout.strip().splitlines()[-1]))
            row = {"tool": tool, "partitions": parts, "ret": ret, "workload": args.workload}
            if "error" in runs[0]:
                row["error"] = runs[0]["error"]
            else:
                row.update(
                    seconds=statistics.median(r["seconds"] for r in runs),
                    seconds_min=min(r["seconds"] for r in runs),
                    seconds_max=max(r["seconds"] for r in runs),
                    peak_rss_mb=statistics.median(r["peak_rss_mb"] for r in runs),
                    added_rss_mb=statistics.median(r["peak_rss_mb"] - r["base_rss_mb"] for r in runs),
                    rows=runs[0]["rows"], sum=runs[0]["sum"], type=runs[0]["type"],
                )
            results.append(row)
            print(format_row(row), flush=True)
    if args.json:
        with open(args.json, "w") as f:
            json.dump(results, f, indent=2)


def format_row(r) -> str:
    label = f"{r['tool']}" + (f" (p={r['partitions']})" if r["tool"] == "cx" else "")
    if "error" in r:
        return f"| {r['ret']} | {label} | error: {r['error'][:80]} |"
    return (
        f"| {r['ret']} | {label} | {r['seconds']:.2f} s ({r['seconds_min']:.2f}–{r['seconds_max']:.2f})"
        f" | {r['added_rss_mb']:.0f} MB | {r['rows']} | {r['sum']:.2f} | {r['type']} |"
    )


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("run", "bench"):
        p = sub.add_parser(name)
        p.add_argument("--url", required=True)
        p.add_argument("--table", required=True)
        p.add_argument("--partition-on", default=PARTITION_COL,
                       help=f"ConnectorX partition column (default {PARTITION_COL}; 'ctid' for Postgres pages)")
        p.add_argument("--workload", choices=["scan", "join"], default="scan",
                       help="scan: SELECT * FROM table; join: lineitem JOIN orders on the server")
    run = sub.choices["run"]
    run.add_argument("--tool", required=True, choices=TOOLS)
    run.add_argument("--ret", required=True, choices=RETS)
    run.add_argument("--partitions", type=int, default=1)
    bench = sub.choices["bench"]
    bench.add_argument("--repeat", type=int, default=5)
    bench.add_argument("--rets", nargs="+", default=RETS, choices=RETS)
    bench.add_argument("--tools", nargs="+", choices=TOOLS, help="default: all")
    bench.add_argument("--json")
    args = ap.parse_args()
    cmd_run(args) if args.cmd == "run" else cmd_bench(args)


if __name__ == "__main__":
    main()
