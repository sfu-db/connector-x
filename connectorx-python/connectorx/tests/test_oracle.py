import pandas as pd
import pytest
from pandas.testing import assert_frame_equal

from .. import read_sql, ConnectionUrl
from . import STR_DTYPE


# oracle_url fixture is now defined in conftest.py
# It uses testcontainers[oracle-free] if available, otherwise the ORACLE_URL environment variable

@pytest.mark.xfail
def test_oracle_on_non_select(oracle_url: str) -> None:
    query = "CREATE TABLE non_select(id INTEGER NOT NULL)"
    read_sql(oracle_url, query)


def test_oracle_complex_join(oracle_url: str) -> None:
    query = "SELECT a.test_int, b.test_date, c.test_num_int FROM test_table a left join test_types b on a.test_int = b.test_num_int cross join (select test_num_int from test_types) c where c.test_num_int < 3"
    df = read_sql(oracle_url, query)
    df = df.sort_values(["TEST_INT", "TEST_DATE"]).reset_index(drop=True)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 4, 5, 5, 2333], dtype="Int64"),
            "TEST_DATE": pd.Series(
                ["2019-05-21", None, None, "2020-05-21", "9999-12-31", None],
                dtype="datetime64[us]",
            ),
            "TEST_NUM_INT": pd.Series([1, 1, 1, 1, 1, 1], dtype="Int64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_aggregation(oracle_url: str) -> None:
    query = "select avg(test_int), test_char from test_table group by test_char"
    df = read_sql(oracle_url, query)
    df = df.sort_values("AVG(TEST_INT)").reset_index(drop=True)
    expected = pd.DataFrame(
        data={
            "AVG(TEST_INT)": pd.Series([1, 2, 5, 1168.5], dtype="float64"),
            "TEST_CHAR": pd.Series(["str1 ", "str2 ", "str05", None], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_partition_on_aggregation(oracle_url: str) -> None:
    query = "select sum(test_int) cid, test_char from test_table group by test_char"
    df = read_sql(oracle_url, query, partition_on="cid", partition_num=3)
    df = df.sort_values("CID").reset_index(drop=True)
    expected = pd.DataFrame(
        index=range(4),
        data={
            "CID": pd.Series([1, 2, 5, 2337], dtype="float64"),
            "TEST_CHAR": pd.Series(["str1 ", "str2 ", "str05", None], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_aggregation2(oracle_url: str) -> None:
    query = "select DISTINCT(test_char) from test_table"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_CHAR": pd.Series(["str05", "str1 ", "str2 ", None], dtype=STR_DTYPE),
        },
    )
    df.sort_values(by="TEST_CHAR", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_partition_on_aggregation2(oracle_url: str) -> None:
    query = "select MAX(test_int) MAX, MIN(test_int) MIN from test_table"
    df = read_sql(oracle_url, query, partition_on="MAX", partition_num=2)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "MAX": pd.Series([2333], dtype="float64"),
            "MIN": pd.Series([1], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_manual_partition(oracle_url: str) -> None:
    queries = [
        "SELECT * FROM test_table WHERE test_int < 2",
        "SELECT * FROM test_table WHERE test_int >= 2",
    ]
    df = read_sql(oracle_url, query=queries)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 4, 5, 2333], dtype="Int64"),
            "TEST_CHAR": pd.Series(
                ["str1 ", "str2 ", None, "str05", None], dtype=STR_DTYPE
            ),
            "TEST_FLOAT": pd.Series([1.1, 2.2, -4.44, None, None], dtype="float64"),
        },
    )
    df.sort_values(by="TEST_INT", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_oracle_without_partition(oracle_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 2333, 4, 5], dtype="Int64"),
            "TEST_CHAR": pd.Series(
                ["str1 ", "str2 ", None, None, "str05"], dtype=STR_DTYPE
            ),
            "TEST_FLOAT": pd.Series([1.1, 2.2, None, -4.44, None], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_limit_without_partition(oracle_url: str) -> None:
    query = "SELECT * FROM test_table where rownum <= 3"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 2333], dtype="Int64"),
            "TEST_CHAR": pd.Series(["str1 ", "str2 ", None], dtype=STR_DTYPE),
            "TEST_FLOAT": pd.Series([1.1, 2.2, None], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_limit_large_without_partition(oracle_url: str) -> None:
    query = "SELECT * FROM test_table where rownum < 10"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 2333, 4, 5], dtype="Int64"),
            "TEST_CHAR": pd.Series(
                ["str1 ", "str2 ", None, None, "str05"], dtype=STR_DTYPE
            ),
            "TEST_FLOAT": pd.Series([1.1, 2.2, None, -4.44, None], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_with_partition(oracle_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        oracle_url,
        query,
        partition_on="test_int",
        partition_range=(0, 5001),
        partition_num=3,
    )
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 4, 5, 2333], dtype="Int64"),
            "TEST_CHAR": pd.Series(
                ["str1 ", "str2 ", None, "str05", None], dtype=STR_DTYPE
            ),
            "TEST_FLOAT": pd.Series([1.1, 2.2, -4.44, None, None], dtype="float64"),
        },
    )
    df.sort_values(by="TEST_INT", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_with_partition_without_partition_range(oracle_url: str) -> None:
    query = "SELECT * FROM test_table where test_float > 1"
    df = read_sql(
        oracle_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2], dtype="Int64"),
            "TEST_CHAR": pd.Series(["str1 ", "str2 "], dtype=STR_DTYPE),
            "TEST_FLOAT": pd.Series([1.1, 2.2], dtype="float64"),
        },
    )
    df.sort_values(by="TEST_INT", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_with_partition_and_selection(oracle_url: str) -> None:
    query = "SELECT * FROM test_table WHERE 1 = 3 OR 2 = 2"
    df = read_sql(
        oracle_url,
        query,
        partition_on="test_int",
        partition_range=(1, 2333),
        partition_num=3,
    )
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1, 2, 4, 5, 2333], dtype="Int64"),
            "TEST_CHAR": pd.Series(
                ["str1 ", "str2 ", None, "str05", None], dtype=STR_DTYPE
            ),
            "TEST_FLOAT": pd.Series([1.1, 2.2, -4.44, None, None], dtype="float64"),
        },
    )
    df.sort_values(by="TEST_INT", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_with_partition_and_spja(oracle_url: str) -> None:
    query = "select test_table.test_int cid, SUM(test_types.test_num_float) sfloat from test_table, test_types where test_table.test_int=test_types.test_num_int group by test_table.test_int"
    df = read_sql(oracle_url, query, partition_on="cid", partition_num=2)
    expected = pd.DataFrame(
        data={
            "CID": pd.Series([1, 5], dtype="Int64"),
            "SFLOAT": pd.Series([2.3, -0.2], dtype="float64"),
        },
    )
    df.sort_values(by="CID", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


ORACLE_PRE_QUERY = "BEGIN DBMS_SESSION.SET_IDENTIFIER('cx-pre-query'); END;"


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_oracle_pre_execution_query(oracle_url: str, return_type: str) -> None:
    # pre_execution_query used to be ignored for Oracle (#908).
    query = "SELECT SYS_CONTEXT('USERENV', 'CLIENT_IDENTIFIER') AS CLIENT_ID FROM dual"
    result = read_sql(
        oracle_url, query, pre_execution_query=ORACLE_PRE_QUERY, return_type=return_type
    )
    if return_type == "arrow":
        result = result.to_pandas()
    assert result["CLIENT_ID"].tolist() == ["cx-pre-query"]


def test_oracle_partitioned_pre_execution_queries(oracle_url: str) -> None:
    # Every partition's connection, and the partition-range query, run the pre-execution queries.
    query = "SELECT test_int, SYS_CONTEXT('USERENV', 'CLIENT_IDENTIFIER') AS client_id FROM test_table"
    df = read_sql(
        oracle_url,
        query,
        partition_on="test_int",
        partition_num=3,
        pre_execution_query=[ORACLE_PRE_QUERY],
    )
    assert len(df) > 0
    assert set(df["CLIENT_ID"]) == {"cx-pre-query"}


def test_oracle_types(oracle_url: str) -> None:
    query = "SELECT * FROM test_types"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_NUM_INT": pd.Series([1, 5, 5, None], dtype="Int64"),
            "TEST_INT": pd.Series([-10, 22, 22, 100], dtype="Int64"),
            "TEST_NUM_FLOAT": pd.Series([2.3, -0.1, -0.1, None], dtype="float64"),
            "TEST_FLOAT": pd.Series([2.34, 123.455, 123.455, None], dtype="float64"),
            "TEST_BINARY_FLOAT": pd.Series(
                [-3.456, 3.1415926535, 3.1415926535, None], dtype="float64"
            ),
            "TEST_BINARY_DOUBLE": pd.Series(
                [9999.99991, -111111.2345, -111111.2345, None], dtype="float64"
            ),
            "TEST_CHAR": pd.Series(["char1", "char2", "char2", None], dtype=STR_DTYPE),
            "TEST_VARCHAR": pd.Series(
                ["varchar1", "varchar222", "varchar222", None], dtype=STR_DTYPE
            ),
            "TEST_NCHAR": pd.Series(
                ["y123  ", "aab123", "aab123", None], dtype=STR_DTYPE
            ),
            "TEST_NVARCHAR": pd.Series(
                ["aK>?KJ@#$%", ")>KDS)(F*&%J", ")>KDS)(F*&%J", None], dtype=STR_DTYPE
            ),
            "TEST_DATE": pd.Series(
                    ["2019-05-21", "2020-05-21", "9999-12-31", None], dtype="datetime64[us]"
            ),
            "TEST_TIMESTAMP": pd.Series(
                [
                    "2019-05-21 01:02:33",
                    "2020-05-21 01:02:33",
                        "9999-12-31 01:02:33",
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "TEST_TIMESTAMP9": pd.Series(
                [
                    "2019-05-21 01:02:33.123456789",
                    "2020-05-21 01:02:33.223344556",
                    "2021-01-01 03:04:05.999999999",
                    None,
                ],
                dtype="datetime64[ns]",
            ),
            "TEST_TIMESTAMPTZ": pd.Series(
                [
                    "1999-12-01 19:00:00",  # 11:00:00 -8:00
                    "1899-12-01 10:00:00",  # 11:00:00 +1:00
                        "9999-12-31 10:00:00",  # 11:00:00 +1:00
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "TEST_TIMESTAMPTZ9": pd.Series(
                [
                    "1999-12-01 19:00:00.987654321",  # -8:00
                    "1899-12-01 10:00:00.123456789",  # +1:00
                    "2021-01-01 02:04:05.999999999",  # +1:00
                    None,
                ],
                dtype="datetime64[ns]",
            ),
            "TEST_CLOB": pd.Series(
                ["13ab", "13ab", "13ab", None], dtype=STR_DTYPE
            ),
            "TEST_BLOB": pd.Series(
                [ b'9\xaf', b'9\xaf', b'9\xaf', None], dtype="object"
            ),
            "TEST_BOOLEAN": pd.Series(
                [True, False, False, None], dtype="boolean"
            ),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_nano_timestamp_out_of_pandas_range(oracle_url: str) -> None:
    # TIMESTAMP(9) maps to datetime64[ns], which ends in 2262; this used to panic (#886).
    query = "SELECT CAST(TIMESTAMP '2300-01-01 00:00:00.123456789' AS TIMESTAMP(9)) AS TEST_TS FROM dual"
    with pytest.raises(RuntimeError, match=r"datetime64\[ns\]"):
        read_sql(oracle_url, query)


def test_oracle_empty_result(oracle_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([], dtype="Int64"),
            "TEST_CHAR": pd.Series([], dtype=STR_DTYPE),
            "TEST_FLOAT": pd.Series([], dtype="float64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_empty_result_on_partition(oracle_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(oracle_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([], dtype="Int64"),
            "TEST_CHAR": pd.Series([], dtype=STR_DTYPE),
            "TEST_FLOAT": pd.Series([], dtype="float64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_empty_result_on_some_partition(oracle_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < 2"
    df = read_sql(oracle_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "TEST_INT": pd.Series([1], dtype="Int64"),
            "TEST_CHAR": pd.Series(["str1 "], dtype=STR_DTYPE),
            "TEST_FLOAT": pd.Series([1.1], dtype="float64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_cte(oracle_url: str) -> None:
    query = "with test_cte (test_int, test_str) as (select test_int, test_char from test_table where test_float > 0) select test_int, test_str from test_cte"
    df = read_sql(oracle_url, query, partition_on="test_int", partition_num=3)
    df.sort_values(by="TEST_INT", inplace=True, ignore_index=True)
    expected = pd.DataFrame(
        index=range(2),
        data={
            "TEST_INT": pd.Series([1, 2], dtype="Int64"),
            "TEST_STR": pd.Series(["str1 ", "str2 "], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_oracle_round_function(oracle_url: str) -> None:
    query = "SELECT round(v,2) TEST_ROUND FROM test_issue"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={
            "TEST_ROUND": pd.Series([1.11, 2.22, 3.33, None], dtype="float64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oralce_connection_url(oracle_url: str) -> None:
    test_oracle_round_function(ConnectionUrl(oracle_url))

def test_oracle_raw(oracle_url: str) -> None:
    # RAW columns used to panic with "Type Raw not implemented for oracle!" (#677).
    query = "SELECT HEXTORAW('39af') AS TEST_RAW FROM dual"
    df = read_sql(oracle_url, query)
    expected = pd.DataFrame(
        data={"TEST_RAW": pd.Series([b"\x39\xaf"], dtype="object")}
    )
    assert_frame_equal(df, expected, check_names=True)


def test_oracle_dates_outside_nanosecond_range(oracle_url: str) -> None:
    """Dates outside 1677-2262 (#886).

    DATE and TIMESTAMP(0-6) are read at microsecond precision, which reaches years 1-9999.
    TIMESTAMP(7-9) keeps nanoseconds, which only reach 1677-09-21 to 2262-04-11: outside that
    range it's an error (it used to panic), and casting to TIMESTAMP(6) reads it.
    """
    import datetime

    import polars as pl

    query = (
        "SELECT DATE '1000-01-01' AS d, CAST(TIMESTAMP '9999-12-31 23:59:59' AS TIMESTAMP(6)) AS ts"
        " FROM dual"
    )
    expected = [datetime.datetime(1000, 1, 1), datetime.datetime(9999, 12, 31, 23, 59, 59)]
    table = read_sql(oracle_url, query, return_type="arrow")
    assert [table.column(c)[0].as_py() for c in ("D", "TS")] == expected
    df = read_sql(oracle_url, query, return_type="polars")
    assert df.row(0) == tuple(expected)
    df = read_sql(oracle_url, query)
    assert [df[c][0].to_pydatetime() for c in ("D", "TS")] == expected

    ts9 = "SELECT CAST(TIMESTAMP '2999-12-31 23:59:59' AS TIMESTAMP(9)) AS ts FROM dual"
    for return_type in ("arrow", "polars", "pandas"):
        with pytest.raises(RuntimeError, match="1677-09-21 to 2262-04-11"):
            read_sql(oracle_url, ts9, return_type=return_type)
    cast = f"SELECT CAST(ts AS TIMESTAMP(6)) AS ts FROM ({ts9})"
    df = read_sql(oracle_url, cast, return_type="polars")
    assert df.schema["TS"] == pl.Datetime("us")
    assert df["TS"][0] == datetime.datetime(2999, 12, 31, 23, 59, 59)
