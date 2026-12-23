import secrets

import pandas as pd
import pytest
from pandas.testing import assert_frame_equal
import connectorx as cx
from connectorx import ConnectionUrl

from .. import read_sql
from . import STR_DTYPE


def test_mssql_driver_switch() -> None:
    import connectorx as cx

    assert cx.mssql_driver == "mssql-tds"
    cx.mssql_driver = "tiberius"
    assert cx.mssql_driver == "tiberius"
    with pytest.raises(ValueError, match="invalid mssql driver"):
        cx.mssql_driver = "invalid"
    cx.mssql_driver = "mssql-tds"


@pytest.mark.xfail
def test_mssql_on_non_select(mssql_url: str) -> None:
    query = "CREATE TABLE non_select(id INTEGER NOT NULL)"
    df = read_sql(mssql_url, query)

def test_mssql_aggregation(mssql_url: str) -> None:
    query = (
        "SELECT test_bool, SUM(test_float) as sum FROM test_table GROUP BY test_bool"
    )
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([None, False, True], dtype="boolean"),
            "sum": pd.Series([10.9, 5.2, -10.0], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_partition_on_aggregation(mssql_url: str) -> None:
    query = (
        "SELECT test_bool, SUM(test_int) AS test_int FROM test_table GROUP BY test_bool"
    )
    df = read_sql(mssql_url, query, partition_on="test_int", partition_num=2)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([None, False, True], dtype="boolean"),
            "test_int": pd.Series([4, 5, 1315], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_aggregation2(mssql_url: str) -> None:
    query = "select DISTINCT(test_bool) from test_table"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([None, False, True], dtype="boolean"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_partition_on_aggregation2(mssql_url: str) -> None:
    query = "select MAX(test_int) as max, MIN(test_int) as min from test_table"
    df = read_sql(mssql_url, query, partition_on="max", partition_num=2)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "max": pd.Series([1314], dtype="Int64"),
            "min": pd.Series([0], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_udf(mssql_url: str) -> None:
    query = (
        "SELECT dbo.increment(test_int) AS test_int FROM test_table ORDER BY test_int"
    )
    df = read_sql(mssql_url, query, partition_on="test_int", partition_num=2)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 1315], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_manual_partition(mssql_url: str) -> None:
    queries = [
        "SELECT * FROM test_table WHERE test_int < 2",
        "SELECT * FROM test_table WHERE test_int >= 2",
    ]

    df = read_sql(mssql_url, query=queries)

    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["a", "str1", "str2", "b", "c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True, False, False, None, True], dtype="boolean"
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_without_partition(mssql_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="int64"),
            "test_nullint": pd.Series([3, None, 5, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["str1", "str2", "a", "b", "c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([None, 2.2, 3.1, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [True, False, None, False, None, True], dtype="boolean"
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_limit_without_partition(mssql_url: str) -> None:
    query = "SELECT top 3 * FROM test_table"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 0], dtype="int64"),
            "test_nullint": pd.Series([3, None, 5], dtype="Int64"),
            "test_str": pd.Series(["str1", "str2", "a"], dtype=STR_DTYPE),
            "test_float": pd.Series([None, 2.2, 3.1], dtype="float64"),
            "test_bool": pd.Series([True, False, None], dtype="boolean"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_limit_large_without_partition(mssql_url: str) -> None:
    query = "SELECT top 10 * FROM test_table"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="int64"),
            "test_nullint": pd.Series([3, None, 5, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["str1", "str2", "a", "b", "c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([None, 2.2, 3.1, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [True, False, None, False, None, True], dtype="boolean"
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_with_partition(mssql_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        mssql_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["a", "str1", "str2", "b", "c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True, False, False, None, True], dtype="boolean"
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_limit_with_partition(mssql_url: str) -> None:
    query = "SELECT top 3 * FROM test_table"
    df = read_sql(
        mssql_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([0, 1, 2], dtype="int64"),
            "test_nullint": pd.Series([5, 3, None], dtype="Int64"),
            "test_str": pd.Series(["a", "str1", "str2"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1, None, 2.20], dtype="float64"),
            "test_bool": pd.Series([None, True, False], dtype="boolean"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_limit_large_with_partition(mssql_url: str) -> None:
    query = "SELECT top 10 * FROM test_table"
    df = read_sql(
        mssql_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["a", "str1", "str2", "b", "c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True, False, False, None, True], dtype="boolean"
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_with_partition_without_partition_range(mssql_url: str) -> None:
    query = "SELECT * FROM test_table where test_float > 3"
    df = read_sql(
        mssql_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )

    expected = pd.DataFrame(
        index=range(2),
        data={
            "test_int": pd.Series([0, 4], dtype="int64"),
            "test_nullint": pd.Series([5, 9], dtype="Int64"),
            "test_str": pd.Series(["a", "c"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1, 7.8], dtype="float64"),
            "test_bool": pd.Series([None, None], dtype="boolean"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_with_partition_and_selection(mssql_url: str) -> None:
    query = "SELECT * FROM test_table WHERE 1 = 3 OR 2 = 2"
    df = read_sql(
        mssql_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["a", "str1", "str2", "b", "c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True, False, False, None, True], dtype="boolean"
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_with_partition_and_projection(mssql_url: str) -> None:
    query = "SELECT test_int, test_float, test_str FROM test_table"
    df = read_sql(
        mssql_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="int64"),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_str": pd.Series(
                ["a", "str1", "str2", "b", "c", None], dtype=STR_DTYPE
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_with_partition_and_spja(mssql_url: str) -> None:
    query = """
    SELECT test_bool, AVG(test_float) AS avg, SUM(test_int) AS sum 
    FROM test_table AS a, test_str AS b 
    WHERE a.test_int = b.id AND test_nullint IS NOT NULL 
    GROUP BY test_bool 
    ORDER BY sum
    """
    df = read_sql(mssql_url, query, partition_on="sum", partition_num=2)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([True, False, None], dtype="boolean"),
            "avg": pd.Series([None, 3, 5.45], dtype="float64"),
            "sum": pd.Series([1, 3, 4], dtype="Int64"),
        },
    )
    df = df.sort_values("sum").reset_index(drop=True)
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_empty_result(mssql_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="int64"),
            "test_nullint": pd.Series([], dtype="Int64"),
            "test_str": pd.Series([], dtype=STR_DTYPE),
            "test_float": pd.Series([], dtype="float64"),
            "test_bool": pd.Series([], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_empty_result_on_partition(mssql_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(mssql_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="int64"),
            "test_nullint": pd.Series([], dtype="Int64"),
            "test_str": pd.Series([], dtype=STR_DTYPE),
            "test_float": pd.Series([], dtype="float64"),
            "test_bool": pd.Series([], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_empty_result_on_some_partition(mssql_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < 1"
    df = read_sql(mssql_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([0], dtype="int64"),
            "test_nullint": pd.Series([5], dtype="Int64"),
            "test_str": pd.Series(["a"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1], dtype="float"),
            "test_bool": pd.Series([None], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_types(mssql_url: str) -> None:
    query = "SELECT * FROM test_types"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int1": pd.Series([0, 255, None], dtype="Int64"),
            "test_int2": pd.Series([-32768, 32767, None], dtype="Int64"),
            "test_int4": pd.Series([-2147483648, 2147483647, None], dtype="Int64"),
            "test_int8": pd.Series(
                [-9223372036854775808, 9223372036854775807, None], dtype="Int64"
            ),
            "test_float24": pd.Series([None, 1.18e-38, 3.40e38], dtype="float"),
            "test_float53": pd.Series([None, -2.23e-308, 1.79e308], dtype="float"),
            "test_floatn": pd.Series([None, 0, 123.1234567], dtype="float"),
            "test_date": pd.Series(
                ["1999-07-25", None, "9999-12-31"], dtype="datetime64[us]"
            ),
            "test_time": pd.Series(["00:00:00", "23:59:59", None], dtype=STR_DTYPE),
            "test_datetime": pd.Series(
                [None, "2020-12-31 23:59:59", "2021-01-28 11:30:30"],
                dtype="datetime64[us]",
            ),
            "test_smalldatetime": pd.Series(
                ["1990-01-01 10:00:00", None, "2079-06-05 23:00:00"],
                dtype="datetime64[us]",
            ),
            "test_naivedatetime": pd.Series(
                ["1753-01-01 12:00:00", "2038-12-31 01:00:00", None],
                dtype="datetime64[us]",
            ),
            "test_naivedatetime2": pd.Series(
                ["1900-01-01 12:00:00.12345", None, "9999-12-31 14:30:30.54321"],
                dtype="datetime64[us]",
            ),
            "test_new_decimal": pd.Series([1.1, 2.2, None], dtype="float"),
            "test_decimal": pd.Series([1, 2, None], dtype="float"),
            "test_varchar": pd.Series([None, "varchar2", "varchar3"], dtype=STR_DTYPE),
            "test_char": pd.Series([None, "char2     ", "char3     "], dtype=STR_DTYPE),
            "test_varbinary": pd.Series([None, b"1234", b""], dtype="object"),
            "test_binary": pd.Series(
                [None, b"12\x00\x00\x00", b"\x00\x00\x00\x00\x00"], dtype="object"
            ),
            "test_nchar": pd.Series(["1234", None, "12  "], dtype=STR_DTYPE),
            "test_text": pd.Series(["text", "t", None], dtype=STR_DTYPE),
            "test_ntext": pd.Series(["ntext", "nt", None], dtype=STR_DTYPE),
            "test_uuid": pd.Series(
                [
                    "86b494cc-96b2-11eb-9298-3e22fbb9fe9d",
                    None,
                    "86b49b84-96b2-11eb-9298-3e22fbb9fe9d",
                ],
                dtype=STR_DTYPE,
            ),
            "test_money": pd.Series(
                [None, 922337203685477.5807, -922337203685477.5808], dtype="float"
            ),
            "test_smallmoney": pd.Series(
                [None, 214748.3647, -214748.3648], dtype="float"
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_unicode(mssql_url: str) -> None:
    query = "SELECT test_hello FROM test_str where 1 <= id and id <= 4"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_hello": pd.Series(
                ["你好", "こんにちは", "Здра́вствуйте", "😁😂😜"], dtype=STR_DTYPE
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_cte(mssql_url: str) -> None:
    query = "with test_cte (test_int, test_str) as (select test_int, test_str from test_table where test_float > 0) select test_int, test_str from test_cte"
    df = read_sql(mssql_url, query, partition_on="test_int", partition_num=3)
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_int": pd.Series([0, 2, 3, 4], dtype="int64"),
            "test_str": pd.Series(["a", "str2", "b", "c"], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_offset(mssql_url: str) -> None:
    query = "SELECT * FROM (SELECT * FROM test_table) AS _ ORDER BY(SELECT NULL) OFFSET 0 ROWS FETCH NEXT 1 ROWS ONLY"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([1], dtype="int64"),
            "test_nullint": pd.Series([3], dtype="Int64"),
            "test_str": pd.Series(["str1"], dtype=STR_DTYPE),
            "test_float": pd.Series([None], dtype="float"),
            "test_bool": pd.Series([True], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mssql_connection_url(mssql_url: str) -> None:
    test_mssql_offset(ConnectionUrl(mssql_url))


def test_mssql_decimal_arrow(mssql_url: str) -> None:
    """Test that DECIMAL/NUMERIC types return as Decimal128 in Arrow."""
    import pyarrow as pa
    from decimal import Decimal

    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    table = read_sql(mssql_url, query, return_type="arrow")

    # Verify schema - should be Decimal128
    assert table.schema.field('test_new_decimal').type == pa.decimal128(38, 10)
    assert table.schema.field('test_decimal').type == pa.decimal128(38, 10)

    # Verify values
    df = table.to_pandas()
    assert df['test_new_decimal'][0] == Decimal('1.1')
    assert df['test_new_decimal'][1] == Decimal('2.2')
    assert df['test_new_decimal'][2] is None or pd.isna(df['test_new_decimal'][2])

    assert df['test_decimal'][0] == Decimal('1')
    assert df['test_decimal'][1] == Decimal('2')
    assert df['test_decimal'][2] is None or pd.isna(df['test_decimal'][2])


def test_mssql_decimal_arrow_stream(mssql_url: str) -> None:
    """Test that DECIMAL/NUMERIC types return as Decimal128 in ArrowStream."""
    import pyarrow as pa
    from decimal import Decimal

    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    reader = read_sql(mssql_url, query, return_type="arrow_stream", batch_size=10)

    batches = list(reader)
    table = pa.Table.from_batches(batches)

    # Verify schema - should be Decimal128
    assert table.schema.field('test_new_decimal').type == pa.decimal128(38, 10)
    assert table.schema.field('test_decimal').type == pa.decimal128(38, 10)

    # Verify values
    df = table.to_pandas()
    assert df['test_new_decimal'][0] == Decimal('1.1')
    assert df['test_new_decimal'][1] == Decimal('2.2')
    assert df['test_new_decimal'][2] is None or pd.isna(df['test_new_decimal'][2])

    assert df['test_decimal'][0] == Decimal('1')
    assert df['test_decimal'][1] == Decimal('2')
    assert df['test_decimal'][2] is None or pd.isna(df['test_decimal'][2])


def test_mssql_decimal_pandas_unchanged(mssql_url: str) -> None:
    """Test that DECIMAL/NUMERIC types still return as float in Pandas (default, backward compatibility)."""
    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    df = read_sql(mssql_url, query)  # Default return_type="pandas"

    # Verify that Pandas still uses float (backward compatibility)
    assert df['test_new_decimal'].dtype == 'float64'
    assert df['test_decimal'].dtype == 'float64'

    # Verify values (with float precision limitations)
    assert abs(df['test_new_decimal'][0] - 1.1) < 0.01
    assert abs(df['test_new_decimal'][1] - 2.2) < 0.01
    assert pd.isna(df['test_new_decimal'][2])

    assert df['test_decimal'][0] == 1.0
    assert df['test_decimal'][1] == 2.0
    assert pd.isna(df['test_decimal'][2])

# Entra ID access-token authentication via MsSqlOptions (mssql-tds only). These
# checks fail before any network I/O, so they don't need a database.
TOKENLESS_URL = "mssql://localhost:1/db"
URL_WITH_CREDENTIALS = "mssql://user:pass@localhost:1/db"


def _random_token() -> str:
    # Random and not JWT-shaped, so credential scanners have nothing to flag.
    return "test-token-" + secrets.token_hex(16)


def _token_options():
    import connectorx as cx

    return cx.MsSqlOptions(access_token=_random_token())


@pytest.fixture
def mssql_driver_selector():
    import connectorx as cx

    previous = cx.mssql_driver
    yield cx
    cx.mssql_driver = previous


def test_mssql_options_repr_redacts_access_token() -> None:
    import connectorx as cx

    token = _random_token()
    options = cx.MsSqlOptions(access_token=token)
    assert token not in repr(options)
    assert repr(options) == "MsSqlOptions(access_token=<redacted>)"
    assert repr(cx.MsSqlOptions()) == "MsSqlOptions(access_token=None)"


@pytest.mark.parametrize("token", ["", "   "])
def test_mssql_options_reject_empty_access_token(token: str) -> None:
    import connectorx as cx

    with pytest.raises(ValueError, match="must not be empty"):
        cx.MsSqlOptions(access_token=token)


def test_mssql_options_access_token_is_keyword_only() -> None:
    import connectorx as cx

    with pytest.raises(TypeError):
        cx.MsSqlOptions(_random_token())


@pytest.mark.parametrize(
    "return_type", ["pandas", "arrow", "arrow_stream", "polars", "arrow_c_stream"]
)
def test_mssql_access_token_reaches_driver(mssql_driver_selector, return_type: str) -> None:
    mssql_driver_selector.mssql_driver = "mssql-tds"
    with pytest.raises(RuntimeError, match="cannot be combined with a username or password"):
        read_sql(
            URL_WITH_CREDENTIALS,
            "SELECT 1",
            return_type=return_type,
            source_options=_token_options(),
        )


def test_mssql_access_token_reaches_partition_range_query(mssql_driver_selector) -> None:
    mssql_driver_selector.mssql_driver = "mssql-tds"
    with pytest.raises(RuntimeError, match="cannot be combined with a username or password"):
        read_sql(
            URL_WITH_CREDENTIALS,
            "SELECT * FROM test_table",
            partition_on="test_int",
            partition_num=2,
            source_options=_token_options(),
        )


def test_mssql_access_token_reaches_get_meta_and_partition_sql(mssql_driver_selector) -> None:
    import connectorx as cx

    mssql_driver_selector.mssql_driver = "mssql-tds"
    with pytest.raises(RuntimeError, match="cannot be combined with a username or password"):
        cx.get_meta(URL_WITH_CREDENTIALS, "SELECT 1", source_options=_token_options())
    with pytest.raises(RuntimeError, match="cannot be combined with a username or password"):
        cx.partition_sql(
            URL_WITH_CREDENTIALS, "SELECT * FROM t", "id", 2, source_options=_token_options()
        )


def test_mssql_access_token_rejects_trusted_connection(mssql_driver_selector) -> None:
    mssql_driver_selector.mssql_driver = "mssql-tds"
    with pytest.raises(RuntimeError, match="trusted_connection"):
        read_sql(
            TOKENLESS_URL + "?trusted_connection=true",
            "SELECT 1",
            source_options=_token_options(),
        )


@pytest.mark.parametrize("partition_on", [None, "id"])
def test_mssql_access_token_rejected_by_tiberius(
    mssql_driver_selector, partition_on: str | None
) -> None:
    mssql_driver_selector.mssql_driver = "tiberius"
    with pytest.raises(
        RuntimeError, match="Entra ID access token support is not implemented for Tiberius"
    ):
        read_sql(
            TOKENLESS_URL,
            "SELECT 1 AS id",
            partition_on=partition_on,
            partition_num=2 if partition_on else None,
            source_options=_token_options(),
        )


def test_mssql_options_rejected_for_other_sources() -> None:
    import connectorx as cx

    with pytest.raises(RuntimeError, match="only be used with SQL Server"):
        read_sql("postgresql://user:pass@localhost:1/db", "SELECT 1", source_options=_token_options())
    with pytest.raises(RuntimeError, match="only be used with SQL Server"):
        cx.get_meta("postgresql://user:pass@localhost:1/db", "SELECT 1", source_options=_token_options())


@pytest.mark.parametrize("bad", [{"access_token": "x"}, "token", 1])
def test_source_options_must_be_a_typed_options_object(bad) -> None:
    with pytest.raises(TypeError, match="source_options must be a connectorx.MsSqlOptions"):
        read_sql(TOKENLESS_URL, "SELECT 1", source_options=bad)


def test_source_options_rejected_for_federated_query() -> None:
    with pytest.raises(ValueError, match="Federated query does not support source_options"):
        read_sql({"db1": TOKENLESS_URL}, "SELECT 1", source_options=_token_options())
@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
def test_mssql_wrong_password_reports_login_error(mssql_url: str, driver: str) -> None:
    # A failed login used to surface only as "Timed out ..." after bb8's 30 s retry loop
    # (#432 for mssql-tds, #685 for tiberius).
    import time
    from urllib.parse import urlsplit, urlunsplit

    import connectorx as cx

    previous = cx.mssql_driver
    try:
        cx.mssql_driver = driver
    except Exception:
        pytest.skip(f"this build doesn't include the {driver} driver")
    parts = urlsplit(mssql_url)
    netloc = f"{parts.username}:wrong-password@{parts.hostname}"
    if parts.port:
        netloc += f":{parts.port}"
    bad_url = urlunsplit(parts._replace(netloc=netloc))

    start = time.monotonic()
    try:
        with pytest.raises(RuntimeError, match="(?i)login failed"):
            read_sql(bad_url, "SELECT 1 AS x")
    finally:
        cx.mssql_driver = previous
    assert time.monotonic() - start < 20


def test_mssql_wide_decimal_with_trailing_zeros(mssql_url: str) -> None:
    # decimal(38,20) values arrive with 20 decimal digits, past rust_decimal's 96-bit mantissa (#425).
    import connectorx as cx

    if cx.mssql_driver != "mssql-tds":
        pytest.skip("only the mssql-tds driver normalises wide decimals")
    query = "SELECT CAST(2800003753376.2 AS decimal(38,20)) AS test_decimal"
    df = read_sql(mssql_url, query)
    expected = pd.DataFrame(
        data={"test_decimal": pd.Series([2800003753376.2], dtype="float64")}
    )
    assert_frame_equal(df, expected, check_names=True)


MSSQL_ISOLATION_QUERY = (
    "SELECT transaction_isolation_level AS level FROM sys.dm_exec_sessions WHERE session_id = @@SPID"
)


@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
@pytest.mark.parametrize("return_type", ["pandas", "arrow", "arrow_stream"])
def test_mssql_pre_execution_query(mssql_url: str, driver: str, return_type: str) -> None:
    # pre_execution_query used to be ignored for MsSQL (#645).
    # transaction_isolation_level 1 is READ UNCOMMITTED; the default, READ COMMITTED, is 2.
    previous = cx.mssql_driver
    cx.mssql_driver = driver
    try:
        result = read_sql(
            mssql_url,
            MSSQL_ISOLATION_QUERY,
            pre_execution_query="SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED",
            return_type=return_type,
        )
        default = read_sql(mssql_url, MSSQL_ISOLATION_QUERY, return_type="pandas")
    finally:
        cx.mssql_driver = previous
    if return_type == "arrow":
        result = result.to_pandas()
    elif return_type == "arrow_stream":
        result = result.read_all().to_pandas()
    assert result["level"].tolist() == [1]
    assert default["level"].tolist() == [2]


@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
def test_mssql_partitioned_pre_execution_queries(mssql_url: str, driver: str) -> None:
    # Every partition's connection, and the partition-range query, run the pre-execution queries.
    query = (
        "SELECT test_int, (SELECT transaction_isolation_level FROM sys.dm_exec_sessions"
        " WHERE session_id = @@SPID) AS level FROM test_table"
    )
    previous = cx.mssql_driver
    cx.mssql_driver = driver
    try:
        df = read_sql(
            mssql_url,
            query,
            partition_on="test_int",
            partition_num=3,
            pre_execution_query=[
                "SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED",
                "SET NOCOUNT ON",
            ],
        )
    finally:
        cx.mssql_driver = previous
    assert len(df) > 0
    assert set(df["level"]) == {1}


# test_big5's columns use code page 950 (Big5); rows 2 and 3 hold bytes that are not valid
# Big5 (#620). See scripts/mssql.sql.
BIG5_QUERY = "SELECT test_int, test_varchar, test_char, test_text FROM test_big5"


def _with_encoding_errors(url: str, value: str) -> str:
    return url + ("&" if "?" in url else "?") + f"encoding_errors={value}"


def _read_big5(url: str, driver: str, return_type: str, **kwargs) -> pd.DataFrame:
    previous = cx.mssql_driver
    cx.mssql_driver = driver
    try:
        result = read_sql(url, BIG5_QUERY, return_type=return_type, **kwargs)
    finally:
        cx.mssql_driver = previous
    if return_type == "arrow":
        result = result.to_pandas()
    return result.sort_values("test_int", ignore_index=True)


@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
@pytest.mark.parametrize("encoding_errors", [None, "strict", "replace"])
def test_mssql_valid_big5_text(mssql_url: str, driver: str, encoding_errors) -> None:
    if driver == "tiberius" and encoding_errors == "replace":
        pytest.skip("the Tiberius driver rejects encoding_errors=replace")
    url = mssql_url
    if encoding_errors is not None:
        url = _with_encoding_errors(url, encoding_errors)
    previous = cx.mssql_driver
    cx.mssql_driver = driver
    try:
        df = read_sql(url, BIG5_QUERY + " WHERE test_int = 1")
    finally:
        cx.mssql_driver = previous
    assert df["test_varchar"].tolist() == ["中文"]
    assert df["test_char"].tolist() == ["中文  "]
    assert df["test_text"].tolist() == ["中文"]


@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
@pytest.mark.parametrize("encoding_errors", [None, "strict"])
def test_mssql_invalid_code_page_bytes_fail_by_default(
    mssql_url: str, driver: str, return_type: str, encoding_errors
) -> None:
    url = mssql_url
    if encoding_errors is not None:
        url = _with_encoding_errors(url, encoding_errors)
    with pytest.raises(RuntimeError) as excinfo:
        _read_big5(url, driver, return_type)
    message = str(excinfo.value)
    for part in ["test_varchar", "code page 950", "encoding_errors=replace", "AS NVARCHAR"]:
        assert part in message, message


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
@pytest.mark.parametrize("partition_num", [None, 2])
def test_mssql_invalid_code_page_bytes_replace(
    mssql_url: str, return_type: str, partition_num
) -> None:
    kwargs = {}
    if partition_num is not None:
        kwargs = {"partition_on": "test_int", "partition_num": partition_num}
    df = _read_big5(
        _with_encoding_errors(mssql_url, "replace"), "mssql-tds", return_type, **kwargs
    )
    assert df["test_varchar"].tolist() == ["中文", "\ufffd0", "\ufffd"]
    assert df["test_char"].tolist()[:2] == ["中文  ", "蝜\ufffd\ufffd"]
    assert pd.isna(df["test_char"][2])
    assert df["test_text"].tolist() == ["中文", "\ufffd0", "\ufffd"]


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
@pytest.mark.parametrize("partition_num", [None, 2])
def test_mssql_invalid_code_page_bytes_ignore(
    mssql_url: str, return_type: str, partition_num
) -> None:
    kwargs = {}
    if partition_num is not None:
        kwargs = {"partition_on": "test_int", "partition_num": partition_num}
    df = _read_big5(
        _with_encoding_errors(mssql_url, "ignore"), "mssql-tds", return_type, **kwargs
    )
    assert df["test_varchar"].tolist() == ["中文", "0", ""]
    assert df["test_char"].tolist()[:2] == ["中文  ", "蝜"]
    assert pd.isna(df["test_char"][2])
    assert df["test_text"].tolist() == ["中文", "0", ""]


@pytest.mark.parametrize("encoding_errors", ["replace", "ignore"])
def test_mssql_tiberius_rejects_lenient_encoding_errors(
    mssql_url: str, encoding_errors: str
) -> None:
    with pytest.raises(RuntimeError, match="not supported by the Tiberius driver"):
        _read_big5(_with_encoding_errors(mssql_url, encoding_errors), "tiberius", "pandas")


def test_mssql_encoding_errors_rejects_unknown_values(mssql_url: str) -> None:
    with pytest.raises(RuntimeError, match="invalid encoding_errors value"):
        read_sql(_with_encoding_errors(mssql_url, "lossy"), "SELECT 1 AS x")


# test_invalid_utf16's rows 2 and 3 hold unpaired surrogates, which are not valid UTF-16.
# See scripts/mssql.sql.
UTF16_QUERY = "SELECT test_int, test_nvarchar, test_nchar, test_ntext FROM test_invalid_utf16"


def _read_utf16(url: str, driver: str, return_type: str, query: str = UTF16_QUERY) -> pd.DataFrame:
    previous = cx.mssql_driver
    cx.mssql_driver = driver
    try:
        result = read_sql(url, query, return_type=return_type)
    finally:
        cx.mssql_driver = previous
    if return_type == "arrow":
        result = result.to_pandas()
    return result.sort_values("test_int", ignore_index=True)


@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
@pytest.mark.parametrize("encoding_errors", [None, "strict", "replace", "ignore"])
def test_mssql_valid_utf16_text(mssql_url: str, driver: str, encoding_errors) -> None:
    if driver == "tiberius" and encoding_errors in ("replace", "ignore"):
        pytest.skip("the Tiberius driver rejects encoding_errors other than strict")
    url = mssql_url
    if encoding_errors is not None:
        url = _with_encoding_errors(url, encoding_errors)
    df = _read_utf16(url, driver, "pandas", UTF16_QUERY + " WHERE test_int = 1")
    for column in ["test_nvarchar", "test_nchar", "test_ntext"]:
        assert df[column].tolist() == ["é😀"], column


@pytest.mark.parametrize("driver", ["mssql-tds", "tiberius"])
@pytest.mark.parametrize("return_type", ["pandas", "arrow", "arrow_stream"])
@pytest.mark.parametrize("encoding_errors", [None, "strict"])
def test_mssql_invalid_utf16_fails_by_default(
    mssql_url: str, driver: str, return_type: str, encoding_errors
) -> None:
    url = mssql_url
    if encoding_errors is not None:
        url = _with_encoding_errors(url, encoding_errors)
    with pytest.raises(Exception) as excinfo:
        if return_type == "arrow_stream":
            previous = cx.mssql_driver
            cx.mssql_driver = driver
            try:
                for _ in read_sql(url, UTF16_QUERY, return_type="arrow_stream", batch_size=1):
                    pass
            finally:
                cx.mssql_driver = previous
        else:
            _read_utf16(url, driver, return_type)
    if driver == "mssql-tds":
        message = str(excinfo.value)
        for part in ["not valid UTF-16", "encoding_errors=replace", "encoding_errors=ignore"]:
            assert part in message, message


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_mssql_invalid_utf16_replace(mssql_url: str, return_type: str) -> None:
    df = _read_utf16(_with_encoding_errors(mssql_url, "replace"), "mssql-tds", return_type)
    assert df["test_nvarchar"].tolist() == ["é😀", "a\ufffdb", "x\ufffd"]
    assert df["test_nchar"].tolist() == ["é😀", "a\ufffdb", "x\ufffd "]
    assert df["test_ntext"].tolist() == ["é😀", "a\ufffdb", "x\ufffd"]


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_mssql_invalid_utf16_ignore(mssql_url: str, return_type: str) -> None:
    df = _read_utf16(_with_encoding_errors(mssql_url, "ignore"), "mssql-tds", return_type)
    assert df["test_nvarchar"].tolist() == ["é😀", "ab", "x"]
    assert df["test_nchar"].tolist() == ["é😀", "ab", "x "]
    assert df["test_ntext"].tolist() == ["é😀", "ab", "x"]


# The GUID tables hold 1000 NEWID() and 300 NEWSEQUENTIALID() values, and the row with id 0
# has a NULL GUID: partitioned reads leave it out, as for NULLs in integer partition columns.
# pandas with partition_num=1 is left out until #1277 is fixed: it returns a zeroed row for each
# NULL partition key, for integer columns too.
@pytest.mark.parametrize("table,rows", [("test_guid_random", 1000), ("test_guid_seq", 300)])
@pytest.mark.parametrize(
    "return_type,num",
    [("arrow", 1), ("arrow", 3), ("arrow", 4), ("pandas", 3), ("pandas", 4)],
)
def test_mssql_partition_on_guid(
    mssql_url: str, table: str, rows: int, return_type: str, num: int
) -> None:
    query = f"SELECT id, g FROM {table}"
    everything = read_sql(mssql_url, query, return_type=return_type)
    assert len(everything) == rows + 1
    df = read_sql(
        mssql_url, query, partition_on="g", partition_num=num, return_type=return_type
    )
    if return_type == "arrow":
        everything, df = everything.to_pandas(), df.to_pandas()
    expected = everything[everything["g"].notna()].sort_values("id").reset_index(drop=True)
    df = df.sort_values("id").reset_index(drop=True)
    assert_frame_equal(df, expected, check_names=True)


@pytest.mark.parametrize("table,rows", [("test_guid_random", 1000), ("test_guid_seq", 300)])
def test_mssql_partition_on_guid_is_balanced(mssql_url: str, table: str, rows: int) -> None:
    queries = cx.partition_sql(
        mssql_url, f"SELECT id, g FROM {table}", partition_on="g", partition_num=4
    )
    sizes = [len(read_sql(mssql_url, q)) for q in queries]
    assert sum(sizes) == rows
    assert all(abs(size - rows / 4) <= rows / 12 for size in sizes), sizes


def test_mssql_partition_on_guid_range(mssql_url: str) -> None:
    ordered = read_sql(
        mssql_url,
        "SELECT id, CAST(g AS CHAR(36)) AS gs FROM test_guid_random "
        "WHERE g IS NOT NULL ORDER BY g",
    )
    # The 100th to the 900th GUID in SQL Server's order, both included.
    lo, hi = ordered["gs"][99], ordered["gs"][899]
    df = read_sql(
        mssql_url,
        "SELECT id, g FROM test_guid_random",
        partition_on="g",
        partition_range=(lo, hi),
        partition_num=3,
    )
    assert sorted(df["id"]) == sorted(ordered["id"][99:900])


def test_mssql_partition_on_guid_errors(mssql_url: str) -> None:
    query = "SELECT id, g FROM test_guid_random"
    guid = "00000000-0000-0000-0000-000000000000"
    with pytest.raises(ValueError, match="two GUID strings"):
        read_sql(mssql_url, query, partition_on="g", partition_range=(0, guid), partition_num=2)
    with pytest.raises(Exception, match="invalid GUID"):
        read_sql(mssql_url, query, partition_on="g", partition_range=("x", guid), partition_num=2)
    with pytest.raises(Exception, match="sorts before min"):
        read_sql(
            mssql_url,
            query,
            partition_on="g",
            partition_range=("00000000-0000-0000-0000-000000000001", guid),
            partition_num=2,
        )


MSSQL_RECURSIVE_CTE = (
    "WITH n AS (SELECT 1 AS id UNION ALL SELECT id + 1 FROM n WHERE id < 150) "
    "SELECT id FROM n OPTION (MAXRECURSION 200)"
)


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
@pytest.mark.parametrize("partition_num", [None, 3])
@pytest.mark.parametrize(
    "query,expected",
    [
        (
            "SELECT test_int AS id FROM test_table UNION ALL SELECT test_int FROM test_table",
            [0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 1314, 1314],
        ),
        ("SELECT test_int AS id FROM test_table OPTION (MAXDOP 1)", [0, 1, 2, 3, 4, 1314]),
        ("SELECT test_int AS id FROM test_table OPTION (RECOMPILE);", [0, 1, 2, 3, 4, 1314]),
        (MSSQL_RECURSIVE_CTE, list(range(1, 151))),
    ],
    ids=["union_all", "maxdop", "recompile", "maxrecursion"],
)
def test_mssql_union_and_query_hints(
    mssql_url: str, query: str, expected: list, partition_num, return_type: str
) -> None:
    # The count, range and partition queries wrap the query in a derived table (#1279).
    kwargs = {} if partition_num is None else {"partition_on": "id", "partition_num": partition_num}
    df = read_sql(mssql_url, query, return_type=return_type, **kwargs)
    if return_type == "arrow":
        df = df.to_pandas()
    assert sorted(df["id"]) == expected
