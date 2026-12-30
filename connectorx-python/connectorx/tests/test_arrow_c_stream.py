"""`return_type="arrow_c_stream"`: results through the Arrow PyCapsule Interface (#858)."""

import subprocess
import sys
import textwrap

import pyarrow as pa
import polars as pl
import pytest

from .. import ArrowStream, read_sql

POLARS_READS_ALL_BATCHES = tuple(map(int, pl.__version__.split(".")[:2])) >= (1, 10)
SQLITE_QUERY = "SELECT test_int, test_nullint, test_str, test_float, test_bool FROM test_table"


def _stream(conn: str, query: str = SQLITE_QUERY, **kwargs) -> ArrowStream:
    stream = read_sql(conn, query, return_type="arrow_c_stream", **kwargs)
    assert isinstance(stream, ArrowStream)
    return stream


def test_pyarrow_table(sqlite_db: str) -> None:
    stream = _stream(sqlite_db)
    assert stream.column_names == [
        "test_int",
        "test_nullint",
        "test_str",
        "test_float",
        "test_bool",
    ]
    table = pa.table(stream)
    expected = read_sql(sqlite_db, SQLITE_QUERY, return_type="arrow")
    assert table.column_names == expected.column_names
    assert table.to_pydict() == expected.to_pydict()


def test_record_batch_reader_batches(sqlite_db: str) -> None:
    stream = _stream(sqlite_db, batch_size=2)
    reader = pa.RecordBatchReader.from_stream(stream)
    batches = list(reader)
    # The stream may end with an empty batch.
    assert [b.num_rows for b in batches if b.num_rows] == [2, 2, 2]
    assert pa.Table.from_batches(batches).column("test_int").to_pylist() == [
        1, 2, 0, 3, 4, 1314
    ]


def _polars_frame(stream: ArrowStream) -> pl.DataFrame:
    if POLARS_READS_ALL_BATCHES:
        return pl.DataFrame(stream)
    return pl.from_arrow(pa.table(stream))


def test_polars(sqlite_db: str) -> None:
    df = _polars_frame(_stream(sqlite_db))
    expected = pl.from_arrow(read_sql(sqlite_db, SQLITE_QUERY, return_type="arrow"))
    assert df.equals(expected, null_equal=True)


def test_polars_return_type_matches_pyarrow_path(sqlite_db: str) -> None:
    """Both Polars paths must agree with conversion through PyArrow."""
    query = "SELECT * FROM test_table"
    df = read_sql(sqlite_db, query, return_type="polars")
    expected = pl.from_arrow(read_sql(sqlite_db, query, return_type="arrow"))
    assert df.schema == expected.schema
    assert df.equals(expected, null_equal=True)
    assert df.n_chunks() == 1


def test_consumed_once(sqlite_db: str) -> None:
    stream = _stream(sqlite_db)
    assert not stream.consumed
    assert pa.table(stream).num_rows == 6
    assert stream.consumed
    assert "consumed=True" in repr(stream)
    with pytest.raises(ValueError, match="already been consumed"):
        pa.table(stream)
    with pytest.raises(ValueError, match="already been consumed"):
        stream.__arrow_c_stream__()
    # The schema stays available.
    assert pa.schema(stream).names == stream.column_names


def test_capsule_names(sqlite_db: str) -> None:
    stream = _stream(sqlite_db)
    assert "arrow_schema" in repr(stream.__arrow_c_schema__())
    capsule = stream.__arrow_c_stream__()
    assert "arrow_array_stream" in repr(capsule)
    # Dropping an unconsumed capsule releases the stream (no leak, no crash).
    del capsule


def test_requested_schema_cast(sqlite_db: str) -> None:
    stream = _stream(sqlite_db, "SELECT test_int, test_str FROM test_table")
    requested = pa.schema([("test_int", pa.int32()), ("test_str", pa.large_string())])
    reader = pa.RecordBatchReader.from_stream(stream, schema=requested)
    table = reader.read_all()
    assert table.schema == requested
    assert table.column("test_int").to_pylist() == [1, 2, 0, 3, 4, 1314]


def test_requested_schema_not_castable_is_ignored(sqlite_db: str) -> None:
    """A requested schema the result can't be cast to is ignored, as the spec allows."""
    stream = _stream(sqlite_db, "SELECT test_int, test_str FROM test_table")
    capsule = stream.__arrow_c_stream__(pa.schema([("only_one", pa.int64())]).__arrow_c_schema__())
    table = pa.RecordBatchReader._import_from_c_capsule(capsule).read_all()
    assert table.column_names == ["test_int", "test_str"]


def test_requested_schema_must_be_a_capsule(sqlite_db: str) -> None:
    with pytest.raises(TypeError, match="PyCapsule"):
        _stream(sqlite_db).__arrow_c_stream__("not a capsule")


def test_empty_result_keeps_schema(sqlite_db: str) -> None:
    table = pa.table(_stream(sqlite_db, "SELECT test_int, test_str FROM test_table WHERE 1 = 0"))
    assert table.num_rows == 0
    assert table.column_names == ["test_int", "test_str"]


def test_duckdb(sqlite_db: str) -> None:
    duckdb = pytest.importorskip("duckdb")
    stream = _stream(sqlite_db)
    assert duckdb.sql("SELECT sum(test_int) FROM stream").fetchall() == [(1324,)]


def test_nanoarrow(sqlite_db: str) -> None:
    na = pytest.importorskip("nanoarrow")
    array = na.Array(_stream(sqlite_db))
    assert array.schema.n_fields == 5


def test_arro3(sqlite_db: str) -> None:
    arro3 = pytest.importorskip("arro3.core")
    table = arro3.Table.from_arrow(_stream(sqlite_db))
    assert table.num_rows == 6


def test_without_pyarrow(sqlite_db: str) -> None:
    """Only Polars releases that preserve every batch can bypass pyarrow."""
    script = textwrap.dedent(
        f"""
        import sys

        class BlockPyarrow:
            def find_spec(self, name, path=None, target=None):
                if name == "pyarrow" or name.startswith("pyarrow."):
                    raise ModuleNotFoundError(f"No module named {{name!r}} (blocked)")
                return None

        sys.meta_path.insert(0, BlockPyarrow())

        import polars as pl
        import connectorx as cx

        needs_pyarrow = ["arrow"]
        if {POLARS_READS_ALL_BATCHES}:
            stream = cx.read_sql({sqlite_db!r}, {SQLITE_QUERY!r}, return_type="arrow_c_stream")
            df = pl.DataFrame(stream)
            assert df.shape == (6, 5), df.shape
            assert df["test_int"].to_list() == [1, 2, 0, 3, 4, 1314]
            df = cx.read_sql({sqlite_db!r}, {SQLITE_QUERY!r}, return_type="polars")
            assert df.shape == (6, 5), df.shape
        else:
            needs_pyarrow.append("polars")

        for kind in needs_pyarrow:
            try:
                cx.read_sql({sqlite_db!r}, {SQLITE_QUERY!r}, return_type=kind)
            except ModuleNotFoundError as e:
                assert "pyarrow" in str(e)
            else:
                raise AssertionError(f"{{kind}} should need pyarrow")

        assert "pyarrow" not in sys.modules
        print("ok")
        """
    )
    result = subprocess.run(
        [sys.executable, "-c", script], capture_output=True, text=True, timeout=120
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "ok"


def test_postgres_partitioned(postgres_url: str) -> None:
    query = "SELECT * FROM test_table"
    kwargs = dict(partition_on="test_int", partition_range=(0, 2000), partition_num=3)
    table = pa.table(_stream(postgres_url, query, batch_size=2, **kwargs))
    expected = read_sql(postgres_url, query, return_type="arrow", **kwargs)
    assert table.column_names == expected.column_names
    assert table.sort_by("test_int").to_pydict() == expected.sort_by("test_int").to_pydict()

    df = _polars_frame(_stream(postgres_url, query, **kwargs)).sort("test_int")
    assert df["test_int"].to_list() == [0, 1, 2, 3, 4, 1314]
    assert df["test_str"].to_list() == ["a", "str1", "str2", "b", "c", None]
