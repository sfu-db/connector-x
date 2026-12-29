import warnings
import pytest

import numpy as np
import pandas as pd
from pandas.testing import assert_frame_equal, assert_series_equal

from .. import read_sql, ConnectionUrl
from . import STR_DTYPE

def test_sqlite_without_partition(sqlite_db: str) -> None:
    query = "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date, test_time, test_datetime FROM test_table"
    df = read_sql(sqlite_db, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([3, None, 5, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["str1", "str2", "こんにちは", "b", "Ha好ち😁ðy̆", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([None, 2.2, 3.1, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [True, False, None, False, None, True], dtype="boolean"
            ),
            "test_date": pd.Series(
                [
                    np.datetime64("1996-03-13"),
                    np.datetime64("1996-01-30"),
                    np.datetime64("1996-02-28"),
                    np.datetime64("2020-01-12"),
                    np.datetime64("1996-04-20"),
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "test_time": pd.Series(
                [
                    "08:12:40",
                    "10:03:00",
                    "23:00:10",
                    "23:00:10",
                    "18:30:00",
                    "18:30:00",
                ],
                dtype=STR_DTYPE,
            ),
            "test_datetime": pd.Series(
                [
                    np.datetime64("2007-01-01T10:00:19"),
                    np.datetime64("2005-01-01T22:03:00"),
                    None,
                    np.datetime64("1987-01-01T11:00:00"),
                    None,
                    np.datetime64("9999-12-31T10:32:00"),
                ],
                dtype="datetime64[us]",
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_sqlite_limit_without_partition(sqlite_db: str) -> None:
    query = "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date, test_time, test_datetime FROM test_table limit 3"
    df = read_sql(sqlite_db, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 0], dtype="Int64"),
            "test_nullint": pd.Series([3, None, 5], dtype="Int64"),
            "test_str": pd.Series(["str1", "str2", "こんにちは"], dtype=STR_DTYPE),
            "test_float": pd.Series([None, 2.2, 3.1], dtype="float64"),
            "test_bool": pd.Series([True, False, None], dtype="boolean"),
            "test_date": pd.Series(
                [
                    np.datetime64("1996-03-13"),
                    np.datetime64("1996-01-30"),
                    np.datetime64("1996-02-28"),
                ],
                dtype="datetime64[us]",
            ),
            "test_time": pd.Series(
                ["08:12:40", "10:03:00", "23:00:10"], dtype=STR_DTYPE
            ),
            "test_datetime": pd.Series(
                [
                    np.datetime64("2007-01-01T10:00:19"),
                    np.datetime64("2005-01-01T22:03:00"),
                    None,
                ],
                dtype="datetime64[us]",
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_sqlite_limit_large_without_partition(sqlite_db: str) -> None:
    query = "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date, test_time, test_datetime FROM test_table limit 10"
    df = read_sql(sqlite_db, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([3, None, 5, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["str1", "str2", "こんにちは", "b", "Ha好ち😁ðy̆", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([None, 2.2, 3.1, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [True, False, None, False, None, True], dtype="boolean"
            ),
            "test_date": pd.Series(
                [
                    np.datetime64("1996-03-13"),
                    np.datetime64("1996-01-30"),
                    np.datetime64("1996-02-28"),
                    np.datetime64("2020-01-12"),
                    np.datetime64("1996-04-20"),
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "test_time": pd.Series(
                [
                    "08:12:40",
                    "10:03:00",
                    "23:00:10",
                    "23:00:10",
                    "18:30:00",
                    "18:30:00",
                ],
                dtype=STR_DTYPE,
            ),
            "test_datetime": pd.Series(
                [
                    np.datetime64("2007-01-01T10:00:19"),
                    np.datetime64("2005-01-01T22:03:00"),
                    None,
                    np.datetime64("1987-01-01T11:00:00"),
                    None,
                    np.datetime64("9999-12-31T10:32:00"),
                ],
                dtype="datetime64[us]",
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_sqlite_with_partition(sqlite_db: str) -> None:
    query = "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date, test_time, test_datetime FROM test_table"
    df = read_sql(
        sqlite_db,
        query,
        partition_on="test_int",
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["こんにちは", "str1", "str2", "b", "Ha好ち😁ðy̆", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True, False, False, None, True], dtype="boolean"
            ),
            "test_date": pd.Series(
                [
                    np.datetime64("1996-02-28"),
                    np.datetime64("1996-03-13"),
                    np.datetime64("1996-01-30"),
                    np.datetime64("2020-01-12"),
                    np.datetime64("1996-04-20"),
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "test_time": pd.Series(
                [
                    "23:00:10",
                    "08:12:40",
                    "10:03:00",
                    "23:00:10",
                    "18:30:00",
                    "18:30:00",
                ],
                dtype=STR_DTYPE,
            ),
            "test_datetime": pd.Series(
                [
                    None,
                    np.datetime64("2007-01-01T10:00:19"),
                    np.datetime64("2005-01-01T22:03:00"),
                    np.datetime64("1987-01-01T11:00:00"),
                    None,
                    np.datetime64("9999-12-31T10:32:00"),
                ],
                dtype="datetime64[us]",
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_manual_partition(sqlite_db: str) -> None:
    queries = [
        "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date, test_time, test_datetime FROM test_table WHERE test_int < 2",
        "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date, test_time, test_datetime FROM test_table WHERE test_int >= 2",
    ]

    df = read_sql(sqlite_db, query=queries)

    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["こんにちは", "str1", "str2", "b", "Ha好ち😁ðy̆", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True, False, False, None, True], dtype="boolean"
            ),
            "test_date": pd.Series(
                [
                    np.datetime64("1996-02-28"),
                    np.datetime64("1996-03-13"),
                    np.datetime64("1996-01-30"),
                    np.datetime64("2020-01-12"),
                    np.datetime64("1996-04-20"),
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "test_time": pd.Series(
                [
                    "23:00:10",
                    "08:12:40",
                    "10:03:00",
                    "23:00:10",
                    "18:30:00",
                    "18:30:00",
                ],
                dtype=STR_DTYPE,
            ),
            "test_datetime": pd.Series(
                [
                    None,
                    np.datetime64("2007-01-01T10:00:19"),
                    np.datetime64("2005-01-01T22:03:00"),
                    np.datetime64("1987-01-01T11:00:00"),
                    None,
                    np.datetime64("9999-12-31T10:32:00"),
                ],
                dtype="datetime64[us]",
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_sqlite_without_partition_and_spa(sqlite_db: str) -> None:
    query = """
    SELECT test_bool, AVG(test_float) AS avg, SUM(test_int) AS sum 
    FROM test_table
    WHERE test_nullint IS NOT NULL 
    GROUP BY test_bool 
    ORDER BY sum
    """
    df = read_sql(sqlite_db, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([False, None, True], dtype="boolean"),
            "avg": pd.Series([3.00, 5.45, -10.00], dtype="float64"),
            "sum": pd.Series([3, 4, 1315], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_sqlite_with_partition_and_spa(sqlite_db: str) -> None:
    query = """
    SELECT test_bool, AVG(test_float) AS avg, SUM(test_int) AS sum 
    FROM test_table
    WHERE test_nullint IS NOT NULL 
    GROUP BY test_bool 
    ORDER BY sum
    """
    df = read_sql(sqlite_db, query, partition_on="sum", partition_num=2)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([False, None, True], dtype="boolean"),
            "avg": pd.Series([3.00, 5.45, -10.00], dtype="float64"),
            "sum": pd.Series([3, 4, 1315], dtype="Int64"),
        },
    )
    df = df.sort_values("sum").reset_index(drop=True)
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result(sqlite_db: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(sqlite_db, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_nullint": pd.Series([], dtype="Int64"),
            "test_str": pd.Series([], dtype=STR_DTYPE),
            "test_float": pd.Series([], dtype="float64"),
            "test_bool": pd.Series([], dtype="boolean"),
            "test_date": pd.Series([], dtype="datetime64[us]"),
            "test_time": pd.Series([], dtype=STR_DTYPE),
            "test_datetime": pd.Series([], dtype="datetime64[us]"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result_on_partition(sqlite_db: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(sqlite_db, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_nullint": pd.Series([], dtype="Int64"),
            "test_str": pd.Series([], dtype=STR_DTYPE),
            "test_float": pd.Series([], dtype="float64"),
            "test_bool": pd.Series([], dtype="boolean"),
            "test_date": pd.Series([], dtype="datetime64[us]"),
            "test_time": pd.Series([], dtype=STR_DTYPE),
            "test_datetime": pd.Series([], dtype="datetime64[us]"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result_on_some_partition(sqlite_db: str) -> None:
    query = "SELECT * FROM test_table where test_int < 1"
    df = read_sql(sqlite_db, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([0], dtype="Int64"),
            "test_nullint": pd.Series([5], dtype="Int64"),
            "test_str": pd.Series(["こんにちは"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1], dtype="float"),
            "test_bool": pd.Series([None], dtype="boolean"),
            "test_date": pd.Series(
                [
                    np.datetime64("1996-02-28"),
                ],
                dtype="datetime64[us]",
            ),
            "test_time": pd.Series(["23:00:10"], dtype=STR_DTYPE),
            "test_datetime": pd.Series(
                [
                    None,
                ],
                dtype="datetime64[us]",
            ),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_sqlite_cte(sqlite_db: str) -> None:
    query = "with test_cte (test_int, test_str) as (select test_int, test_str from test_table where test_float > 0) select test_int, test_str from test_cte"
    df = read_sql(sqlite_db, query, partition_on="test_int", partition_num=3)
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_int": pd.Series([0, 2, 3, 4], dtype="Int64"),
            "test_str": pd.Series(["こんにちは", "str2", "b", "Ha好ち😁ðy̆"], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_connection_url(sqlite_db: str) -> None:
    test_sqlite_cte(ConnectionUrl(sqlite_db))


def test_sqlite_no_deprecation_warning(sqlite_db: str) -> None:
    # pandas 3.1 deprecates make_block with a Pandas4Warning (a DeprecationWarning)
    query = "SELECT test_int, test_nullint, test_str, test_float, test_bool, test_date FROM test_table"
    with warnings.catch_warnings():
        warnings.simplefilter("error", DeprecationWarning)
        df = read_sql(sqlite_db, query)
    assert df.shape == (6, 6)


def test_sqlite_str_dtype(sqlite_db: str) -> None:
    # Issue #1073: string columns get the dtype pandas itself gives Python
    # strings (object on pandas < 3, the "str" dtype on pandas >= 3), the same
    # as return_type="arrow" then .to_pandas(). Bytes stay object.
    query = "SELECT test_int, test_str, test_time, X'00ff' AS test_blob FROM test_table"
    df = read_sql(sqlite_db, query, partition_on="test_int", partition_num=2)
    df = df.sort_values("test_int", ignore_index=True)

    default_str = pd.Series(["a"]).dtype
    if int(pd.__version__.split(".")[0]) >= 3:
        assert default_str != object
    assert df["test_str"].dtype == default_str
    assert df["test_time"].dtype == default_str
    assert df["test_blob"].dtype == object
    assert df["test_blob"].tolist() == [b"\x00\xff"] * 6

    expected = pd.Series(
        ["こんにちは", "str1", "str2", "b", "Ha好ち😁ðy̆", None],
        dtype=default_str,
        name="test_str",
    )
    assert_series_equal(df["test_str"], expected)
    # test_str is NULL for test_int == 1314: the str dtype's NA is NaN, not None
    if default_str != object:
        assert df["test_str"].iloc[-1] is np.nan

    arrow_df = read_sql(sqlite_db, query, return_type="arrow").to_pandas()
    assert arrow_df["test_str"].dtype == df["test_str"].dtype


@pytest.mark.parametrize("partition_num", [1, 2, 3])
@pytest.mark.parametrize("return_type", ["pandas", "arrow", "polars"])
def test_sqlite_partition_skips_null_keys(
    tmp_path, return_type: str, partition_num: int
) -> None:
    # A partitioned read leaves out rows whose partition key is NULL. With one partition, pandas
    # used to size its frame from the unpartitioned count and return a row of zeros for each
    # such row (#1277).
    import sqlite3

    db = tmp_path / "null_keys.db"
    with sqlite3.connect(db) as conn:
        conn.execute("CREATE TABLE t (id INTEGER, v INTEGER)")
        conn.executemany(
            "INSERT INTO t VALUES (?, ?)", [(1, 10), (2, 20), (None, 30), (4, 40)]
        )
    result = read_sql(
        f"sqlite://{db}",
        "SELECT id, v FROM t",
        partition_on="id",
        partition_num=partition_num,
        return_type=return_type,
    )
    if return_type != "pandas":
        result = result.to_pandas()
    df = result.sort_values("v").reset_index(drop=True)
    assert df.values.tolist() == [[1, 10], [2, 20], [4, 40]]


@pytest.mark.parametrize("return_type", ["pandas", "arrow", "polars"])
def test_sqlite_decimal_column_starting_with_whole_number(
    tmp_path, return_type: str
) -> None:
    # SQLite stores 5.00 in a DECIMAL column as the integer 5. The column used to be read as int64
    # and the read failed at the first price with a fraction.
    import sqlite3

    db = tmp_path / "decimal.db"
    with sqlite3.connect(db) as conn:
        conn.execute("CREATE TABLE items (price DECIMAL(10, 2), discount NUMERIC)")
        conn.executemany(
            "INSERT INTO items VALUES (?, ?)", [(5.0, 1), (5.5, None), (12.99, 0.25)]
        )
    df = read_sql(
        f"sqlite://{db}", "SELECT price, discount FROM items", return_type=return_type
    )
    if return_type != "pandas":
        df = df.to_pandas()
    expected = pd.DataFrame(
        {"price": [5.0, 5.5, 12.99], "discount": [1.0, np.nan, 0.25]}
    )
    assert_frame_equal(df, expected)
