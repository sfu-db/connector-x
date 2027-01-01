"""Opt-in tests for an ODBC build and the disposable PostgreSQL fixture."""

import datetime as dt
import gc
import os
from decimal import Decimal

import pytest

import connectorx as cx

pytestmark = pytest.mark.skipif(
    os.environ.get("CONNECTORX_ODBC_TESTCONTAINER") != "1",
    reason="requires the seeded ODBC PostgreSQL fixture",
)


def url() -> str:
    return os.environ["ODBC_URL"]


def read_stream(kind, query):
    import pyarrow as pa

    stream = cx.read_sql(
        url() + "&max_connections=1", query, return_type=kind, batch_size=1
    )
    if kind == "arrow_c_stream":
        return pa.RecordBatchReader.from_stream(stream)
    return stream


EDGE = """
    select id, amount, created_at, event_time, payload, wide_text, nullable_text
    from cx_odbc_edge order by id
"""


def test_arrow_pandas_polars():
    import pandas as pd
    import pyarrow as pa

    conn = url()
    table = cx.read_sql(conn, EDGE, return_type="arrow")
    assert table.schema.field("amount").type == pa.decimal128(18, 4)
    assert table.schema.field("payload").type == pa.large_binary()
    assert table.schema.field("wide_text").type == pa.string()
    expected = {
        "id": [1, 2],
        "amount": [Decimal("123.4567"), Decimal("-9.0001")],
        "created_at": [
            dt.datetime(2024, 1, 1, 12, 34, 56, 123456),
            dt.datetime(2024, 1, 2, 0, 0, 0, 1),
        ],
        "event_time": [dt.time(13, 14, 15, 123456), dt.time(0, 0, 1, 1)],
        "payload": [b"\x00\x01\x02\xff", b"hello"],
        "wide_text": ["Grüße 東京", "plain"],
        "nullable_text": [None, "present"],
    }
    assert table.to_pydict() == expected
    assert (
        cx.read_sql(conn, EDGE, return_type="polars").to_dict(as_series=False)
        == expected
    )
    # Keep both nonempty partitions even when the first partition is empty.
    queries = [f"select * from ({EDGE}) as e where id = {i}" for i in (0, 2, 1)]
    parts = cx.read_sql(conn, queries, return_type="polars")
    assert parts.sort("id").to_dict(as_series=False) == expected

    frame = cx.read_sql(conn, EDGE, index_col="id")
    assert frame.index.name == "id"
    assert frame.index.tolist() == expected["id"]
    for name in frame:
        if name == "nullable_text":
            assert pd.isna(frame.loc[1, name])
            assert frame.loc[2, name] == "present"
        else:
            assert frame[name].tolist() == expected[name]


def test_pandas_nullable_integer_and_decimal():
    import pandas as pd

    query = """
        select case when id = 1 then cast(9007199254740993 as bigint) end as big_id,
               cast(99999999999999999999999999999999999999 as decimal(38,0)) as amount
        from cx_odbc_test order by id
    """
    frame = cx.read_sql(os.environ["ODBC_CONN"], query)
    assert str(frame.big_id.dtype) == "Int64"
    assert int(frame.big_id.iloc[0]) == 2**53 + 1
    assert pd.isna(frame.big_id.iloc[1])
    assert frame.amount.tolist() == [Decimal("9" * 38)] * 2


def test_odbc_input_limits_are_python_errors():
    with pytest.raises(RuntimeError, match="SQLDriverConnect"):
        cx.read_sql("DSN=fixture;Extra=" + "a" * 32768, "select 1", return_type="arrow")
    for query, pre in [("select 1\0 + 2", None), ("select 1", "select 2\0 + 3")]:
        with pytest.raises(RuntimeError, match="NUL"):
            cx.read_sql(
                url(), query, return_type="arrow_stream", pre_execution_query=pre
            )


@pytest.mark.parametrize(
    ("suffix", "query", "options", "error"),
    [
        ("&cxprotocol=csv", "select 1 as id", {}, "Protocol"),
        ("&cxprotocol=binary&CXProtocol=binary", "select 1 as id", {}, "duplicate"),
        (
            "",
            "select 1 as id",
            {"protocol": "csv", "partition_on": "id", "partition_num": 2},
            "Protocol",
        ),
        ("", ["select 1 as id", "select 2\0 + 1 as id"], {}, "NUL"),
    ],
)
def test_invalid_request_does_not_run_setup(suffix, query, options, error):
    def last_value():
        result = cx.read_sql(
            url(), "select last_value from cx_odbc_execution", return_type="arrow"
        )
        return result.column(0)[0].as_py()

    before = last_value()
    with pytest.raises(RuntimeError, match=error):
        cx.read_sql(
            url() + suffix,
            query,
            pre_execution_query="select nextval('cx_odbc_execution')",
            return_type="arrow",
            **options,
        )
    assert last_value() == before


def test_url_protocol_and_explicit_override():
    conn = url() + "&cxprotocol=csv"
    with pytest.raises(RuntimeError, match="Protocol"):
        cx.partition_sql(conn, "select 1 as id", "id", 2)
    table = cx.read_sql(conn, "select 1 as id", protocol="binary", return_type="arrow")
    assert table.column("id").to_pylist() == [1]


def test_empty_results_have_column_types():
    import pyarrow as pa

    query = "select amount from cx_odbc_edge where 1 = 0"
    table = cx.read_sql(url(), query, return_type="arrow")
    assert table.num_rows == 0
    assert table.schema.field("amount").type == pa.decimal128(18, 4)
    assert list(cx.read_sql(url(), query)) == ["amount"]


def test_pre_execution_applies_to_bounds_and_both_partitions():
    frame = cx.read_sql_pandas(
        "select id from cx_odbc_local",
        url(),
        partition_on="id",
        partition_num=2,
        pre_execution_queries=[
            "create temp table cx_odbc_local (id int)",
            "insert into cx_odbc_local values (1), (2), (3), (4)",
        ],
    )
    assert sorted(frame.id) == [1, 2, 3, 4]


@pytest.mark.parametrize("kind", ["arrow_stream", "arrow_c_stream"])
def test_stream_batches_schema_and_early_drop(kind):
    import pyarrow as pa

    reader = read_stream(kind, "select amount from cx_odbc_edge order by id")
    assert reader.schema.field("amount").type == pa.decimal128(18, 4)
    assert [b.column(0).to_pylist() for b in reader if b.num_rows] == [
        [Decimal("123.4567")],
        [Decimal("-9.0001")],
    ]
    reader = read_stream(kind, "select generate_series(1, 10000) as id")
    assert reader.read_next_batch().num_rows == 1
    reader.close()
    del reader
    gc.collect()
    assert read_stream(kind, "select 1 as id").read_all().to_pydict() == {"id": [1]}


@pytest.mark.parametrize("kind", ["arrow_stream", "arrow_c_stream"])
@pytest.mark.parametrize(
    "broken",
    [
        "select id from missing_fixture",
        "select 1 / (3 - g) as id from generate_series(1, 5) g",
    ],
)
def test_stream_fails_after_the_batches_before_the_error(kind, broken):
    # One connection runs the queries in order, so the good rows come first.
    reader = read_stream(kind, ["select 41 as id union all select 42", broken])
    ids = [reader.read_next_batch().column(0).to_pylist() for _ in range(2)]
    assert ids == [[41], [42]]
    with pytest.raises((RuntimeError, OSError, ValueError), match="SQLSTATE"):
        while True:
            reader.read_next_batch()


@pytest.mark.parametrize(
    "kind",
    [
        "arrow",
        "arrow_stream",
        "arrow_c_stream",
        "partition_sql",
        "read_bounds",
        "next_batch",
    ],
)
def test_other_threads_run_during_driver_io(kind, check_python_threads):
    slow = "select 1 as id from pg_sleep(1)"
    if kind == "next_batch":
        # Backpressure keeps the connection busy until we start consuming.
        reader = read_stream(
            "arrow_stream", ["select generate_series(1, 10) as id", slow]
        )

    with check_python_threads(1):
        if kind == "partition_sql":
            assert len(cx.partition_sql(url(), slow, "id", 2)) == 2
        elif kind == "read_bounds":
            # Fail at range discovery so no later fetch can mask a blocked thread.
            with pytest.raises(RuntimeError, match="partition bound"):
                cx.read_sql(
                    url(),
                    "select 0.5 as id from pg_sleep(1)",
                    partition_on="id",
                    partition_num=2,
                    return_type="arrow",
                )
        elif kind == "next_batch":
            assert reader.read_all().num_rows == 11
        else:
            cx.read_sql(url(), slow, return_type=kind)


@pytest.mark.parametrize(
    "rust_log", ["warn", "odbc_api::handles=warn", "odbc_api::handles::logging=warn"]
)
def test_driver_messages_are_not_logged(rust_log):
    import subprocess
    import sys

    code = """
import os, connectorx as cx
try:
    cx.read_sql(os.environ["ODBC_URL"], "select 'sentinel_5f1c'::int", return_type="arrow")
except RuntimeError as e:
    print(e)
"""
    result = subprocess.run(
        [sys.executable, "-c", code],
        env={**os.environ, "RUST_LOG": rust_log},
        capture_output=True,
        text=True,
        check=True,
    )
    assert "SQLSTATE 22P02" in result.stdout
    assert "sentinel_5f1c" not in result.stdout + result.stderr


def test_table_fails_when_any_partition_fails():
    with pytest.raises(RuntimeError, match="SQLSTATE 42P01"):
        cx.read_sql(
            url(), ["select 1 as id", "select id from missing"], return_type="arrow"
        )


def test_matches_the_native_postgres_route():
    import pandas as pd

    native = url().split("?")[0].replace("odbc:", "postgresql:")
    query = """
        select g as id, g / 3.0::float8 as f8, (g / 7.0)::float4 as f4,
               case when g % 3 = 0 then null else g * 1000003::int8 * 1000003 end as big,
               case when g % 5 = 0 then null else 'é' || g end as label,
               timestamp '1969-12-31 23:59:59.999999' + g * interval '1 day' as at,
               (date '0001-01-01' + g) as day
        from generate_series(1, 3000) g order by g
    """
    pd.testing.assert_frame_equal(
        cx.read_sql(url(), query)[["id", "f8", "f4", "big", "label", "at"]],
        cx.read_sql(native, query)[["id", "f8", "f4", "big", "label", "at"]],
        check_dtype=False,
        check_exact=True,
    )
    odbc, postgres = (
        cx.read_sql(c, query, return_type="arrow") for c in (url(), native)
    )
    for name in ("f8", "f4", "big", "label", "at", "day"):
        assert odbc.schema.field(name).type == postgres.schema.field(name).type
        assert odbc[name].to_pylist() == postgres[name].to_pylist()
