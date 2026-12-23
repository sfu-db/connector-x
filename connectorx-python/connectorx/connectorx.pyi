from __future__ import annotations

from typing import overload, Literal, Any, TypeAlias, TypedDict
import numpy as np

_ArrowArrayPtr: TypeAlias = int
_ArrowSchemaPtr: TypeAlias = int
_Header: TypeAlias = str

class PandasBlockInfo:
    cids: list[int]
    dt: int

class _DataframeInfos(TypedDict):
    data: list[tuple[np.ndarray, ...] | np.ndarray]
    headers: list[_Header]
    block_infos: list[PandasBlockInfo]

_ArrowInfos = tuple[list[_Header], list[list[tuple[_ArrowArrayPtr, _ArrowSchemaPtr]]]]

class MsSqlOptions:
    def __init__(self, *, access_token: str | None = None) -> None: ...

@overload
def read_sql(
    conn: str,
    return_type: Literal["pandas"],
    protocol: str | None,
    queries: list[str] | None,
    partition_query: dict[str, Any] | None,
    pre_execution_queries: list[str] | None,
    *,
    source_options: MsSqlOptions | None = None,
    **kwargs
) -> _DataframeInfos: ...
@overload
def read_sql(
    conn: str,
    return_type: Literal["arrow", "arrow_stream"],
    protocol: str | None,
    queries: list[str] | None,
    partition_query: dict[str, Any] | None,
    pre_execution_queries: list[str] | None,
    *,
    source_options: MsSqlOptions | None = None,
    **kwargs
) -> _ArrowInfos: ...
@overload
def read_sql(
    conn: str,
    return_type: Literal["arrow_c_stream", "arrow_c_table"],
    protocol: str | None,
    queries: list[str] | None,
    partition_query: dict[str, Any] | None,
    pre_execution_queries: list[str] | None,
    *,
    source_options: MsSqlOptions | None = None,
    **kwargs
) -> ArrowStream: ...

class ArrowStream:
    """A query result readable through the Arrow PyCapsule Interface.

    Pass it to any library that accepts `__arrow_c_stream__` objects (polars,
    pyarrow, duckdb, nanoarrow, arro3, ...). It can be read only once.
    """

    @property
    def consumed(self) -> bool: ...
    @property
    def column_names(self) -> list[str]: ...
    def __arrow_c_stream__(self, requested_schema: object | None = None) -> object: ...
    def __arrow_c_schema__(self) -> object: ...

def partition_sql(
    conn: str, partition_query: dict[str, Any], *, source_options: MsSqlOptions | None = None
) -> list[str]: ...
def read_sql2(sql: str, db_map: dict[str, str]) -> _ArrowInfos: ...
def get_meta(
    conn: str,
    protocol: Literal["csv", "binary", "cursor", "simple", "text"] | None,
    query: str,
    *,
    source_options: MsSqlOptions | None = None,
) -> _DataframeInfos: ...
def bind_params(
    conn: str, query: str, params: list[str | int | float | bool | None]
) -> str: ...
def get_mssql_driver() -> str: ...
def set_mssql_driver(driver: str) -> None: ...
