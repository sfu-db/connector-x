import pandas as pd
from pandas.testing import assert_frame_equal

from .. import read_sql
from . import STR_DTYPE

# trino_url fixture is now defined in conftest.py
# It uses testcontainers if available, otherwise the TRINO_URL environment variable


def test_trino_without_partition(trino_url: str) -> None:
    query = "select * from test.test_table order by test_int limit 3"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 3], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3], dtype="float64"),
            "test_null": pd.Series([None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_with_partition(trino_url: str) -> None:
    query = "select * from test.test_table order by test_int"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_range=(0, 10),
        partition_num=6,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_without_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table order by test_int"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_limit_without_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table order by test_int limit 3"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 3], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3], dtype="float64"),
            "test_null": pd.Series([None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_limit_large_without_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table order by test_int limit 10"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_with_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table order by test_int"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_limit_with_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table order by test_int limit 3"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 3], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3], dtype="float64"),
            "test_null": pd.Series([None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_limit_large_with_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table order by test_int limit 10"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_with_partition_without_partition_range(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table where test_float > 3"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_int": pd.Series([3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)

    assert_frame_equal(df, expected, check_names=True)


def test_trino_manual_partition(trino_url: str) -> None:
    queries = [
        "SELECT * FROM test.test_table WHERE test_int < 2 order by test_int",
        "SELECT * FROM test.test_table WHERE test_int >= 2 order by test_int",
    ]
    df = read_sql(trino_url, query=queries)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_selection_and_projection(trino_url: str) -> None:
    query = "SELECT test_int FROM test.test_table WHERE test_float < 5 order by test_int"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_int": pd.Series([1, 2, 3, 4], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_join(trino_url: str) -> None:
    query = "SELECT T.test_int, T.test_float, S.test_str FROM test.test_table T INNER JOIN test.test_table_extra S ON T.test_int = S.test_int order by T.test_int"
    df = read_sql(
        trino_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 3], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3], dtype="float64"),
            "test_str": pd.Series(
                [
                    "Ha好ち😁ðy̆",
                    "こんにちは",
                    "русский",
                ],
                dtype=STR_DTYPE,
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_trino_aggregate(trino_url: str) -> None:
    query = "select AVG(test_float) as avg_float, SUM(T.test_int) as sum_int, SUM(test_null) as sum_null from test.test_table as T"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "avg_float": pd.Series([3.85], dtype="float64"),
            "sum_int": pd.Series([21], dtype="Int64"),
            "sum_null": pd.Series([None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_types_binary(trino_url: str) -> None:
    query = "select test_boolean, test_int, test_bigint, test_real, test_double, test_decimal, test_date, test_time, test_timestamp, test_varchar, test_uuid from test.test_types order by test_int"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_boolean": pd.Series([True, False, None], dtype="boolean"),
            "test_int": pd.Series([123, 321, None], dtype="Int64"),
            "test_bigint": pd.Series(
                [-9223372036854775808, 9223372036854775807, None], dtype="Int64"
            ),
            "test_real": pd.Series([123.456, 123.456, None], dtype="float64"),
            "test_double": pd.Series([123.4567890123, 123.4567890123, None], dtype="float64"),
            "test_decimal": pd.Series([1234567890.12, 1234567890.12, None], dtype="float64"),
            "test_date": pd.Series(["9999-12-31", "9999-12-31", None], dtype="datetime64[us]"),
            "test_time": pd.Series(["12:00:00", "12:00:00", None], dtype=STR_DTYPE),
            "test_timestamp": pd.Series(["9999-12-31 12:00:00.123456", "9999-12-31 12:00:00.123456", None], dtype="datetime64[us]"),
            "test_varchar": pd.Series(["Sample text", "Sample text", None], dtype=STR_DTYPE),
            "test_uuid": pd.Series(["f4967dbb-33e9-4242-a13a-45b56ce60dba", "1c8b79d0-4508-4974-b728-7651bce4a5a5", None], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_bigint_arrow(trino_url: str) -> None:
    import pyarrow as pa

    query = (
        "select test_bigint from test.test_types "
        "where test_bigint is not null order by test_int"
    )
    table = read_sql(trino_url, query, return_type="arrow")

    assert table.schema.field("test_bigint").type == pa.int64()
    assert table.to_pandas()["test_bigint"].tolist() == [
        -9223372036854775808,
        9223372036854775807,
    ]


def test_empty_result(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table where test_int < -100"
    df = read_sql(trino_url, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_float": pd.Series([], dtype="float64"),
            "test_null": pd.Series([], dtype="Int64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result_on_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table where test_int < -100"
    df = read_sql(trino_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_float": pd.Series([], dtype="float64"),
            "test_null": pd.Series([], dtype="Int64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result_on_some_partition(trino_url: str) -> None:
    query = "SELECT * FROM test.test_table where test_int = 6"
    df = read_sql(trino_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "test_int": pd.Series([6], dtype="Int64"),
            "test_float": pd.Series([6.6], dtype="float64"),
            "test_null": pd.Series([None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_trino_complex_types(trino_url: str) -> None:
    """Test that ARRAY, MAP, and ROW columns are returned as JSON strings."""
    import json

    query = "SELECT * FROM test.test_complex_types ORDER BY test_int"
    df = read_sql(trino_url, query)

    assert df.shape == (3, 4)
    assert df["test_int"].dtype == "Int64"
    # Complex types are serialized as JSON strings in a Utf8 column
    assert df["test_array"].dtype == STR_DTYPE
    assert df["test_map"].dtype == STR_DTYPE
    assert df["test_row"].dtype == STR_DTYPE

    # Row 1: ARRAY['rust','python'], MAP(['team'],['data']), ROW('123 Main','SF')
    arr = json.loads(df["test_array"].iloc[0])
    assert arr == ["rust", "python"]

    m = json.loads(df["test_map"].iloc[0])
    assert m == {"team": "data"}

    # Trino REST API serializes ROW as a JSON array of field values (ordered)
    row = json.loads(df["test_row"].iloc[0])
    assert row == ["123 Main", "SF"]

    # Row 2: single-element array
    arr2 = json.loads(df["test_array"].iloc[1])
    assert arr2 == ["java"]

    # Row 3: multi-element map
    m3 = json.loads(df["test_map"].iloc[2])
    assert m3["org"] == "platform"
    assert m3["level"] == "senior"
