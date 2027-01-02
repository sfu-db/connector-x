from __future__ import annotations

import contextlib
import importlib
import ipaddress
import sys
import urllib.parse
from collections.abc import Iterator, Sequence
from importlib.metadata import version
from pathlib import Path
from typing import Literal, TYPE_CHECKING, overload, Generic, TypeVar, Union

from .connectorx import (
    read_sql as _read_sql,
    partition_sql as _partition_sql,
    read_sql2 as _read_sql2,
    get_meta as _get_meta,
    bind_params as _bind_params,
    MsSqlOptions,
    ArrowStream,
)

try:
    from .connectorx import (
        get_mssql_driver as _get_mssql_driver,
        set_mssql_driver as _set_mssql_driver,
    )
except ImportError:
    # Built without the mssql source: no driver to switch.
    _get_mssql_driver = None
    _set_mssql_driver = None

if TYPE_CHECKING:
    import pandas as pd
    import polars as pl
    import modin.pandas as mpd
    import dask.dataframe as dd
    import pyarrow as pa

    # only for typing hints
    from .connectorx import _DataframeInfos, _ArrowInfos


__version__ = version(__name__)

import os

dir_path = os.path.dirname(os.path.realpath(__file__))
# check whether it is in development env or installed
if (
    not os.path.basename(os.path.abspath(os.path.join(dir_path, "..")))
    == "connectorx-python"
):
    os.environ.setdefault("J4RS_BASE_PATH", os.path.join(dir_path, "dependencies"))

os.environ.setdefault(
    "CX_REWRITER_PATH", os.path.join(dir_path, "dependencies/federated-rewriter.jar")
)

Protocol = Literal["csv", "binary", "cursor", "simple", "text"]

# a value for a placeholder in a query
SqlParam = Union[str, int, float, bool, None]


_BackendT = TypeVar("_BackendT")


_ODBC_PREFIXES = ("driver=", "dsn=", "filedsn=", "database=", "odbc:", "odbc+")


def _odbc_to_pandas(table: pa.Table) -> pd.DataFrame:
    """Convert to the nullable dtypes that the other sources use.

    Without them, a NULL turns an integer column into float64, which rounds above 2**53.
    """
    import pandas as pd
    import pyarrow as pa

    dtypes = {
        pa.int64(): pd.Int64Dtype(),
        pa.uint64(): pd.UInt64Dtype(),
        pa.bool_(): pd.BooleanDtype(),
    }
    # pyarrow finds the dtypes by column name, which need not be unique.
    names = table.column_names
    frame = table.rename_columns([str(i) for i in range(len(names))]).to_pandas(
        date_as_object=False, types_mapper=dtypes.get
    )
    frame.columns = names
    return frame


def rewrite_conn(
    conn: str | ConnectionUrl, protocol: Protocol | None = None
) -> tuple[str, Protocol]:
    conn, protocol, _ = _read_connection(conn, protocol)
    return conn, protocol or "binary"


def _read_connection(
    conn: str | ConnectionUrl, protocol: Protocol | None
) -> tuple[str, Protocol | None, bool]:
    # Raw ODBC values may contain colons and other schemes. Leave an omitted
    # protocol to the Rust router so it can honor the URL's cxprotocol.
    if conn and conn.lstrip()[:10].lower().startswith(_ODBC_PREFIXES):
        return conn, protocol, True
    backend, connection_details = conn.split(":", 1) if conn else ("", "")
    is_redshift = "redshift" in backend and "-iam" not in backend
    if is_redshift:
        conn = f"postgresql:{connection_details}"
    if not protocol:
        # note: redshift/clickhouse are not compatible with the 'binary' protocol, and use other database
        # drivers to connect. set a compatible protocol and masquerade as the appropriate backend.
        if is_redshift:
            protocol = "cursor"
        elif backend.split("+")[0] == "vertica":
            # Vertica speaks the PostgreSQL protocol, but only 'simple' can read its results.
            protocol = "simple"
        else:
            protocol = "binary"
    return conn, protocol, False


def _with_params(
    conn: str | ConnectionUrl, query: str, params: Sequence[SqlParam] | None
) -> str:
    if params is None:
        return query
    # a str is a sequence too, of its characters
    if isinstance(params, str) or not isinstance(params, Sequence):
        raise TypeError("params must be a list or tuple of values")
    return _bind_params(conn, query, list(params))


def get_meta(
    conn: str | ConnectionUrl,
    query: str,
    protocol: Protocol | None = None,
    *,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
) -> pd.DataFrame:
    """
    Get metadata (header) of the given query (only for pandas)

    Parameters
    ==========
    conn
      the connection string.
    query
      a SQL query or a list of SQL queries.
    protocol
      backend-specific transfer protocol directive; defaults to 'binary' (except for redshift
      connection strings, where 'cursor' will be used instead, and vertica, where 'simple' is
      the only protocol).
    source_options
      database-specific options, e.g. ``MsSqlOptions``; see `read_sql`.
    params
      values for the placeholders in the query; see `read_sql`.

    """
    conn, protocol = rewrite_conn(conn, protocol)
    query = _with_params(conn, query, params)
    result = _get_meta(conn, query, protocol, source_options=source_options)
    df = reconstruct_pandas(result)
    return df


def partition_sql(
    conn: str | ConnectionUrl,
    query: str,
    partition_on: str,
    partition_num: int,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    *,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
) -> list[str]:
    """
    Partition the sql query

    Parameters
    ==========
    conn
      the connection string.
    query
      a SQL query or a list of SQL queries.
    partition_on
      the column on which to partition the result. On PostgreSQL 14+, "ctid" splits a query
      that reads one table by its pages instead, with no partition column needed.
    partition_num
      how many partitions to generate.
    partition_range
      the value range of the partition column. On SQL Server, a uniqueidentifier column
      takes two GUID strings.
    source_options
      database-specific options, e.g. ``MsSqlOptions``; see `read_sql`.
    params
      values for the placeholders in the query; see `read_sql`. The returned queries contain them.
    """
    partition_query = {
        "query": _with_params(rewrite_conn(conn)[0], query, params),
        "column": partition_on,
        "min": partition_range and partition_range[0],
        "max": partition_range and partition_range[1],
        "num": partition_num,
    }
    return _partition_sql(conn, partition_query, source_options=source_options)


def read_sql_pandas(
    sql: list[str] | str,
    con: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    index_col: str | None = None,
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    pre_execution_queries: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
) -> pd.DataFrame:
    """
    Run the SQL query, download the data from database into a dataframe.
    First several parameters are in the same name and order with `pandas.read_sql`.

    Parameters
    ==========
    See `read_sql`. Pass one setup statement or a list as ``pre_execution_queries``.
    The equivalent argument to `read_sql` is ``pre_execution_query``.

    Examples
    ========
    Read a DataFrame from a SQL query using a single thread:

    >>> # from pandas import read_sql
    >>> from connectorx import read_sql_pandas as read_sql
    >>> postgres_url = "postgresql://username:password@server:port/database"
    >>> query = "SELECT * FROM lineitem"
    >>> read_sql(query, postgres_url)

    """
    return read_sql(
        con,
        sql,
        return_type="pandas",
        protocol=protocol,
        partition_on=partition_on,
        partition_range=partition_range,
        partition_num=partition_num,
        index_col=index_col,
        pre_execution_query=pre_execution_queries,
        source_options=source_options,
        params=params,
    )


# default return pd.DataFrame
@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs
) -> pd.DataFrame: ...


@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal["pandas"],
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs
) -> pd.DataFrame: ...


@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal["arrow"],
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs
) -> pa.Table: ...


@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal["modin"],
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs
) -> mpd.DataFrame: ...


@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal["dask"],
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs
) -> dd.DataFrame: ...


@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal["polars"],
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs
) -> pl.DataFrame: ...


@overload
def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal["arrow_c_stream"],
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    **kwargs
) -> ArrowStream: ...


def read_sql(
    conn: str | ConnectionUrl | dict[str, str] | dict[str, ConnectionUrl],
    query: list[str] | str,
    *,
    return_type: Literal[
        "pandas", "polars", "arrow", "modin", "dask", "arrow_stream", "arrow_c_stream"
    ] = "pandas",
    protocol: Protocol | None = None,
    partition_on: str | None = None,
    partition_range: tuple[int, int] | tuple[str, str] | None = None,
    partition_num: int | None = None,
    index_col: str | None = None,
    strategy: str | None = None,
    pre_execution_query: list[str] | str | None = None,
    source_options: MsSqlOptions | None = None,
    params: Sequence[SqlParam] | None = None,
    **kwargs

) -> pd.DataFrame | mpd.DataFrame | dd.DataFrame | pl.DataFrame | pa.Table | pa.RecordBatchReader | ArrowStream:
    """
    Run the SQL query, download the data from database into a dataframe.

    Parameters
    ==========
    conn
      the connection string, or dict of connection string mapping for a federated query.
      ODBC requires a build with the ``odbc`` feature. Use an ODBC URL or a raw
      driver-manager connection string. ODBC pandas reads require PyArrow.
    query
      a SQL query or a list of SQL queries.
    return_type
      the return type of this function; one of "arrow", "arrow_stream", "arrow_c_stream", "pandas",
      "modin", "dask" or "polars". "arrow_c_stream" returns a `connectorx.ArrowStream`, which
      implements the Arrow PyCapsule Interface (`__arrow_c_stream__`, `__arrow_c_schema__`) and so
      can be read without pyarrow by any library that accepts it, e.g. `polars.DataFrame(stream)`,
      `pyarrow.table(stream)` or `duckdb.sql("SELECT * FROM stream")`. Its batches are fetched
      while the consumer reads them, and it can only be read once. "polars" needs no pyarrow
      either when polars >= 1.10 is installed. With older polars, use return_type="polars"
      and install pyarrow. Passing a stream directly to polars 1.3 through 1.9 can lose rows.
    protocol
      backend-specific transfer protocol directive; defaults to 'binary' (except for redshift
      connection strings, where 'cursor' will be used instead, and vertica, where 'simple' is
      the only protocol).
    partition_on
      the column on which to partition the result. On PostgreSQL 14+, "ctid" splits a query
      that reads one table by its pages instead, with no partition column needed.
    partition_range
      the value range of the partition column. On SQL Server, a uniqueidentifier column
      takes two GUID strings.
    partition_num
      how many partitions to generate.
    index_col
      the index column to set; only applicable for return type "pandas", "modin", "dask".
    strategy
      strategy of rewriting the federated query for join pushdown.
    pre_execution_query
      SQL query or list of SQL queries executed before main query; can be used to set runtime
      configurations using SET statements (ALTER SESSION or PL/SQL blocks on Oracle); only
      applicable for source "Postgres", "MySQL", "Oracle", "MsSQL" and "ODBC".
    source_options
      database-specific options that are not part of the connection string. Currently only
      ``MsSqlOptions`` for SQL Server, e.g. ``MsSqlOptions(access_token=token)`` to authenticate
      with a Microsoft Entra ID (Azure AD) access token instead of credentials in the connection
      string (default "mssql-tds" driver only). Pass the raw token string, e.g.
      ``credential.get_token("https://database.windows.net/.default").token``, and acquire a fresh
      one before it expires.
    params
      values for the placeholders in the query: ``$1``, ``$2``, ... for PostgreSQL (and Redshift
      and Vertica), ``?`` for the other databases, e.g.
      ``read_sql(url, "SELECT * FROM t WHERE name = $1", params=[name])``. Use this instead of
      formatting values into the query, which allows SQL injection. Takes str, int, float, bool
      and None. With a list of queries, each one gets all the params. Not supported for federated
      queries, ODBC, DuckDB and TDengine.
    batch_size
      the maximum size of each batch when return type is `arrow_stream` or `arrow_c_stream`.

    Examples
    ========
    Read a DataFrame from a SQL query using a single thread:

    >>> postgres_url = "postgresql://username:password@server:port/database"
    >>> query = "SELECT * FROM lineitem"
    >>> read_sql(postgres_url, query)

    Read a DataFrame in parallel using 10 threads by automatically partitioning the provided SQL on the partition column:

    >>> postgres_url = "postgresql://username:password@server:port/database"
    >>> query = "SELECT * FROM lineitem"
    >>> read_sql(postgres_url, query, partition_on="partition_col", partition_num=10)

    Read a DataFrame in parallel using 2 threads by explicitly providing two SQL queries:

    >>> postgres_url = "postgresql://username:password@server:port/database"
    >>> queries = ["SELECT * FROM lineitem WHERE partition_col <= 10", "SELECT * FROM lineitem WHERE partition_col > 10"]
    >>> read_sql(postgres_url, queries)

    """
    if isinstance(query, list) and len(query) == 1:
        query = query[0]
        query = remove_ending_semicolon(query)

    if isinstance(conn, dict):
        assert partition_on is None and isinstance(
            query, str
        ), "Federated query does not support query partitioning for now"
        assert (
            protocol is None
        ), "Federated query does not support specifying protocol for now"
        if source_options is not None:
            raise ValueError("Federated query does not support source_options")
        if params is not None:
            raise ValueError("Federated query does not support params")

        query = remove_ending_semicolon(query)

        result = _read_sql2(query, conn, strategy)
        df = reconstruct_arrow(result)
        if return_type == "pandas":
            df = df.to_pandas(date_as_object=False, split_blocks=False)
        if return_type == "polars":
            pl = try_import_module("polars")

            try:
                # api change for polars >= 0.8.*
                df = pl.from_arrow(df)
            except AttributeError:
                df = pl.DataFrame.from_arrow(df)
        return df

    conn, protocol, odbc = _read_connection(conn, protocol)

    if isinstance(query, str):
        query = _with_params(conn, remove_ending_semicolon(query), params)

        if partition_on is None:
            queries = [query]
            partition_query = None
        else:
            partition_query = {
                "query": query,
                "column": partition_on,
                "min": partition_range[0] if partition_range else None,
                "max": partition_range[1] if partition_range else None,
                "num": partition_num,
            }
            queries = None
    elif isinstance(query, list):
        queries = [
            _with_params(conn, remove_ending_semicolon(subquery), params) for subquery in query
        ]
        partition_query = None

        if partition_on is not None:
            raise ValueError("Partition on multiple queries is not supported.")
    else:
        raise ValueError("query must be either str or a list of str")
    
    if isinstance(pre_execution_query, list):
        pre_execution_queries = [remove_ending_semicolon(subquery) for subquery in pre_execution_query]
    elif isinstance(pre_execution_query, str):
        pre_execution_queries = [remove_ending_semicolon(pre_execution_query)]
    else:
        pre_execution_queries = None

    if return_type in {"modin", "dask", "pandas"}:
        try_import_module("pandas")

        # ODBC has only an Arrow transport, which also keeps decimals exact.
        if odbc:
            try_import_module("pyarrow")
        result = _read_sql(
            conn,
            "arrow" if odbc else "pandas",
            queries=queries,
            protocol=protocol,
            partition_query=partition_query,
            pre_execution_queries=pre_execution_queries,
            source_options=source_options,
        )
        df = (
            _odbc_to_pandas(reconstruct_arrow(result))
            if odbc
            else reconstruct_pandas(result)
        )

        if index_col is not None:
            df.set_index(index_col, inplace=True)

        if return_type == "modin":
            mpd = try_import_module("modin.pandas")
            df = mpd.DataFrame(df)
        elif return_type == "dask":
            dd = try_import_module("dask.dataframe")
            df = dd.from_pandas(df, npartitions=1)

    elif return_type == "polars" and _polars_reads_pycapsule():
        # polars reads the Arrow C stream itself, so pyarrow isn't needed.
        import polars as pl

        result = _read_sql(
            conn,
            "arrow_c_table",
            queries=queries,
            protocol=protocol,
            partition_query=partition_query,
            pre_execution_queries=pre_execution_queries,
            source_options=source_options,
        )
        with _explain_polars_interval_error():
            df = pl.DataFrame(result).rechunk()
    elif return_type in {"arrow", "polars"}:
        try_import_module("pyarrow")

        result = _read_sql(
            conn,
            "arrow",
            queries=queries,
            protocol=protocol,
            partition_query=partition_query,
            pre_execution_queries=pre_execution_queries,
            source_options=source_options,
        )

        df = reconstruct_arrow(result)
        if return_type in {"polars"}:
            pl = try_import_module("polars")
            with _explain_polars_interval_error():
                try:
                    df = pl.from_arrow(df)
                except AttributeError:
                    # previous polars api (< 0.8.*) was pl.DataFrame.from_arrow
                    df = pl.DataFrame.from_arrow(df)
    elif return_type in {"arrow_stream", "arrow_c_stream"}:
        if return_type == "arrow_stream":
            try_import_module("pyarrow")
        result = _read_sql(
            conn,
            return_type,
            queries=queries,
            protocol=protocol,
            partition_query=partition_query,
            pre_execution_queries=pre_execution_queries,
            source_options=source_options,
            batch_size=int(kwargs.get("batch_size", 10000)),
        )
        df = reconstruct_arrow_rb(result) if return_type == "arrow_stream" else result
    else:
        raise ValueError(return_type)

    return df


@contextlib.contextmanager
def _explain_polars_interval_error() -> Iterator[None]:
    """Say how to read a Postgres `interval` column with polars, which has no such type."""
    try:
        yield
    # polars panics, with an exception that isn't an `Exception`, when the result is empty
    except BaseException as e:
        # named `month_day_nano_interval` or `MonthDayNano`, depending on where polars fails
        if "monthdaynano" not in str(e).replace("_", "").lower():
            raise
        raise RuntimeError(
            "polars has no type for calendar intervals (months, days and time); cast the "
            "`interval` column in the query, e.g. `col::text` or `extract(epoch from col)`"
        ) from e


def _polars_reads_pycapsule() -> bool:
    """Whether polars reads every batch of an `__arrow_c_stream__` object.

    Polars 1.3 through 1.9 accept the capsule but keep only the first batch.
    Use the existing pyarrow conversion for those versions too.
    """
    try:
        pl = importlib.import_module("polars")
    except ModuleNotFoundError:
        try_import_module("polars")  # raises the usual "install polars" error
    try:
        major, minor = (int(p) for p in pl.__version__.split(".")[:2])
    except ValueError:
        return False
    return (major, minor) >= (1, 10)


def reconstruct_arrow_rb(results) -> pa.RecordBatchReader:
    import pyarrow as pa

    # Get Schema
    names, chunk_ptrs_list = results.schema_ptr()
    for chunk_ptrs in chunk_ptrs_list:
        arrays = [pa.Array._import_from_c(*col_ptr) for col_ptr in chunk_ptrs]
        empty_rb = pa.RecordBatch.from_arrays(arrays, names)

    schema = empty_rb.schema

    def generate_batches(iterator) -> Iterator[pa.RecordBatch]:
        for rb_ptrs in iterator:
            chunk_ptrs = rb_ptrs.to_ptrs()
            yield pa.RecordBatch.from_arrays(
                [pa.Array._import_from_c(*col_ptr) for col_ptr in chunk_ptrs], names
            )

    return pa.RecordBatchReader.from_batches(schema=schema, batches=generate_batches(results))


def reconstruct_arrow(result: _ArrowInfos) -> pa.Table:
    import pyarrow as pa

    names, ptrs = result
    if len(names) == 0:
        return pa.Table.from_arrays([])

    rbs = []
    for chunk in ptrs:
        rb = pa.RecordBatch.from_arrays(
            [pa.Array._import_from_c(*col_ptr) for col_ptr in chunk], names
        )
        rbs.append(rb)
    return pa.Table.from_batches(rbs)


def _default_str_dtype(pd):
    """The dtype pandas itself gives a column of Python strings.

    ``object`` on pandas < 3; pandas' ``str`` dtype (``StringDtype(na_value=nan)``)
    on pandas >= 3, or on pandas 2 with ``future.infer_string`` turned on.
    """
    return pd.Series(["a"]).dtype


def reconstruct_pandas(df_infos: _DataframeInfos) -> pd.DataFrame:
    import pandas as pd

    data = df_infos["data"]
    headers = df_infos["headers"]
    block_infos = df_infos["block_infos"]

    nrows = data[0][0].shape[-1] if isinstance(data[0], tuple) else data[0].shape[-1]
    arrays = []
    str_dtype = None
    for binfo, block_data in zip(block_infos, data):
        if binfo.dt == 0:  # NumpyArray
            arrays.append((block_data, binfo.cids))
        elif binfo.dt == 1:  # IntegerArray
            arrays.append(
                (
                    pd.core.arrays.IntegerArray(block_data[0], block_data[1]),
                    binfo.cids[0],
                )
            )
        elif binfo.dt == 2:  # BooleanArray
            arrays.append(
                (
                    pd.core.arrays.BooleanArray(block_data[0], block_data[1]),
                    binfo.cids[0],
                )
            )
        elif binfo.dt == 3:  # DatetimeArray (ns)
            arrays.append(
                (pd.core.arrays.DatetimeArray._from_sequence(block_data), binfo.cids)
            )
        elif binfo.dt == 4:  # DatetimeArray (us)
            arrays.append((pd.array(block_data, dtype="datetime64[us]"), binfo.cids))
        elif binfo.dt == 5:  # StringArray: object block of str / None
            if str_dtype is None:
                str_dtype = _default_str_dtype(pd)
            if str_dtype == object:
                arrays.append((block_data, binfo.cids))
            else:
                # pandas >= 3 (or future.infer_string): one string array per column
                arrays.extend(
                    (pd.array(col, dtype=str_dtype), cid)
                    for col, cid in zip(block_data, binfo.cids)
                )
        else:
            raise ValueError(f"unknown dt: {binfo.dt}")

    try:
        # pandas >= 3.1 deprecates make_block in favour of this public API
        from pandas.api.internals import create_dataframe_from_blocks
    except ImportError:
        pass
    else:
        import numpy as np

        return create_dataframe_from_blocks(
            [
                (arr, np.atleast_1d(np.asarray(cids, dtype=np.intp)))
                for arr, cids in arrays
            ],
            index=pd.RangeIndex(start=0, stop=nrows, step=1),
            columns=pd.Index(headers),
        )

    blocks = [pd.core.internals.make_block(arr, placement=cids) for arr, cids in arrays]
    block_manager = pd.core.internals.BlockManager(
        blocks, [pd.Index(headers), pd.RangeIndex(start=0, stop=nrows, step=1)]
    )
    df = pd.DataFrame._from_mgr(block_manager, axes=[headers, range(nrows)])
    return df


def remove_ending_semicolon(query: str) -> str:
    """
    Removes the semicolon if the query ends with it.

    Parameters
    ==========
    query
      SQL query

    """
    query = query.rstrip()
    if query.endswith(";"):
        query = query[:-1]
    return query


def try_import_module(name: str):
    try:
        return importlib.import_module(name)
    except ModuleNotFoundError:
        raise ModuleNotFoundError(
            f"You need to install the '{name.split('.')[0]}' module first "
            "before trying to import it"
        )


_ServerBackendT = TypeVar(
    "_ServerBackendT",
    bound=Literal[
        "redshift",
        "clickhouse",
        "taos",
        "postgres",
        "postgresql",
        "mysql",
        "mssql",
        "oracle",
        "duckdb",
        "vertica",
    ],
)


class ConnectionUrl(Generic[_BackendT], str):
    @overload
    def __new__(
        cls,
        *,
        backend: Literal["sqlite"],
        db_path: str | Path,
    ) -> ConnectionUrl[Literal["sqlite"]]:
        """
        Help to build sqlite connection string url.

        Parameters
        ==========
        backend:
            must specify "sqlite".
        db_path:
            the path to the sqlite database file.
        """

    @overload
    def __new__(
        cls,
        *,
        backend: Literal["bigquery"],
        db_path: str | Path,
    ) -> ConnectionUrl[Literal["bigquery"]]:
        """
        Help to build BigQuery connection string url.

        Parameters
        ==========
        backend:
            must specify "bigquery".
        db_path:
            the path to the bigquery database file.
        """

    @overload
    def __new__(
        cls,
        *,
        backend: _ServerBackendT,
        username: str,
        password: str = "",
        server: str,
        port: int,
        database: str = "",
        database_options: dict[str, str] | None = None,
    ) -> ConnectionUrl[_ServerBackendT]:
        """
        Help to build server-side backend database connection string url.

        Parameters
        ==========
        backend:
            the database backend.
        username:
            the database username.
        password:
            the database password.
        server:
            the database server name.
        port:
            the database server port.
        database:
            the database name.
        database_options:
            the database options for connection.
        """

    @overload
    def __new__(
        cls,
        *,
        backend: Literal["odbc"],
        driver: str | None = None,
        dsn: str | None = None,
        username: str = "",
        password: str = "",
        server: str = "",
        port: int | None = None,
        database: str = "",
        database_options: dict[str, str] | None = None,
    ) -> ConnectionUrl[Literal["odbc"]]:
        """Build an ODBC URL with exactly one of driver or dsn."""

    @overload
    def __new__(
        cls,
        raw_connection: str,
    ) -> ConnectionUrl:
        """
        Build connection from raw connection string url

        Parameters
        ==========
        raw_connection:
            raw connection string
        """

    def __new__(
        cls,
        raw_connection: str | None = None,
        *,
        backend: str = "",
        username: str = "",
        password: str = "",
        server: str = "",
        port: int | None = None,
        database: str = "",
        database_options: dict[str, str] | None = None,
        db_path: str | Path = "",
        driver: str | None = None,
        dsn: str | None = None,
    ) -> ConnectionUrl:
        if raw_connection is not None:
            return super().__new__(cls, raw_connection)

        assert backend
        if backend != "odbc" and (driver is not None or dsn is not None):
            raise ValueError("driver and dsn are ODBC options")
        if backend == "sqlite":
            db_path = urllib.parse.quote(str(db_path))
            connection = f"{backend}://{db_path}"
        elif backend == "odbc":
            if bool(driver) == bool(dsn):
                raise ValueError(
                    'ConnectionUrl(backend="odbc") requires exactly one of driver or dsn'
                )
            if port is not None and not server:
                raise ValueError(
                    'ConnectionUrl(backend="odbc") cannot set port without server'
                )

            options = dict(database_options or {})
            reserved = {"driver", "dsn", "filedsn", "odbc_connect"}
            if username:
                reserved.add("uid")
            if password:
                reserved.add("pwd")
            if database:
                reserved.add("database")
            if port is not None:
                reserved.add("port")
            if any(key.lower() in reserved for key in options):
                raise ValueError("duplicate ODBC connection attribute")
            options["driver" if driver else "dsn"] = driver or dsn or ""
            if not server:
                if username:
                    options["UID"] = username
                if password:
                    options["PWD"] = password

            netloc = ""
            if server:
                try:
                    quoted_server = f"[{ipaddress.IPv6Address(server.strip('[]'))}]"
                except ValueError:
                    quoted_server = ""
                # URLs do not have IPv6 zones, and drivers have forms such as tcp:host,port.
                if not quoted_server or "%" in server:
                    quoted_server = urllib.parse.quote(server, safe="")
                auth = ""
                if username or password:
                    auth = (
                        urllib.parse.quote(username, safe="")
                        + ":"
                        + urllib.parse.quote(password, safe="")
                        + "@"
                    )
                netloc = auth + quoted_server
                if port is not None:
                    netloc += f":{port}"

            # A URL parser removes a path component that is exactly "." or "..".
            if database in (".", ".."):
                options["Database"] = database
                database = ""
            path = "/" + urllib.parse.quote(database, safe="")
            connection = f"odbc://{netloc}{path}?" + urllib.parse.urlencode(options)
        else:
            username = urllib.parse.quote(username, safe="")
            password = urllib.parse.quote(password, safe="")
            connection = f"{backend}://{username}:{password}@{server}:{port}/{database}"
            if database_options:
                connection += "?" + urllib.parse.urlencode(database_options)
        return super().__new__(cls, connection)


class _ConnectorXModule(sys.modules[__name__].__class__):
    """
    Module subclass that backs the ``connectorx.mssql_driver`` property (see
    sfu-db/connector-x#942 Phase 3). Prebuilt wheels bundle both the
    ``tiberius`` and ``mssql-tds`` MSSQL backends; this property is the
    supported way for a Python user to switch between them at runtime,
    without rebuilding from source or picking a Cargo feature.
    """

    @property
    def mssql_driver(self) -> str:
        """
        The MSSQL wire-protocol driver ConnectorX currently uses:
        ``"mssql-tds"`` (the default) or ``"tiberius"``.

        Only affects `MsSQLSource`s created *after* the assignment; reads
        already in progress keep using whichever driver they started with.

        >>> import connectorx as cx
        >>> cx.mssql_driver
        'mssql-tds'
        >>> cx.mssql_driver = "tiberius"
        """
        if _get_mssql_driver is None:
            raise RuntimeError(
                "this connectorx build does not include the mssql source"
            )
        return _get_mssql_driver()

    @mssql_driver.setter
    def mssql_driver(self, value: str) -> None:
        if _set_mssql_driver is None:
            raise RuntimeError(
                "this connectorx build does not include the mssql source"
            )
        _set_mssql_driver(value)


sys.modules[__name__].__class__ = _ConnectorXModule
del _ConnectorXModule
