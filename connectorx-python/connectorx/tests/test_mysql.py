from contextlib import contextmanager
from typing import Iterator

import pandas as pd
import pytest
from pandas.testing import assert_frame_equal

from .. import read_sql, ConnectionUrl
from . import STR_DTYPE

# mysql_url, mysql_url_tls and mysql_rootcert fixtures are now defined in conftest.py
# They use testcontainers if available, otherwise the MYSQL_URL / MYSQL_URL_TLS /
# MYSQL_ROOTCERT environment variables


def test_mysql_without_partition(mysql_url: str) -> None:
    query = "select * from test_table limit 3"
    df = read_sql(mysql_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 3], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3], dtype="float64"),
            "test_enum": pd.Series(["odd", "even", "odd"], dtype=STR_DTYPE),
            "test_null": pd.Series([None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_with_partition(mysql_url: str) -> None:
    query = "select * from test_table"
    df = read_sql(
        mysql_url,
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
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_without_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(mysql_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_limit_without_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table limit 3"
    df = read_sql(mysql_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([1, 2, 3], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3], dtype="float64"),
            "test_enum": pd.Series(["odd", "even", "odd"], dtype=STR_DTYPE),
            "test_null": pd.Series([None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_limit_large_without_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table limit 10"
    df = read_sql(mysql_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_with_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        mysql_url,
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
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_limit_with_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table limit 3"
    df = read_sql(
        mysql_url,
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
            "test_enum": pd.Series(["odd", "even", "odd"], dtype=STR_DTYPE),
            "test_null": pd.Series([None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_limit_large_with_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table limit 10"
    df = read_sql(
        mysql_url,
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
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_with_partition_without_partition_range(mysql_url: str) -> None:
    query = "SELECT * FROM test_table where test_float > 3"
    df = read_sql(
        mysql_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_int": pd.Series([3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_enum": pd.Series(["odd", "even", "odd", "even"], dtype=STR_DTYPE),
            "test_null": pd.Series([None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_manual_partition(mysql_url: str) -> None:
    queries = [
        "SELECT * FROM test_table WHERE test_int < 2",
        "SELECT * FROM test_table WHERE test_int >= 2",
    ]
    df = read_sql(mysql_url, query=queries)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_selection_and_projection(mysql_url: str) -> None:
    query = "SELECT test_int FROM test_table WHERE test_float < 5"
    df = read_sql(
        mysql_url,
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


def test_mysql_join(mysql_url: str) -> None:
    query = "SELECT T.test_int, T.test_float, S.test_str FROM test_table T INNER JOIN test_table_extra S ON T.test_int = S.test_int"
    df = read_sql(
        mysql_url,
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


def test_mysql_aggregate(mysql_url: str) -> None:
    query = "select AVG(test_float) as avg_float, SUM(T.test_int) as sum_int, SUM(test_null) as sum_null from test_table as T INNER JOIN test_table_extra as S where T.test_int = S.test_int GROUP BY test_enum ORDER BY sum_int"
    df = read_sql(mysql_url, query)
    expected = pd.DataFrame(
        index=range(2),
        data={
            "avg_float": pd.Series([2.2, 2.2], dtype="float64"),
            "sum_int": pd.Series([2.0, 4.0], dtype="float64"),
            "sum_null": pd.Series([None, None], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_types_binary(mysql_url: str) -> None:
    query = "select * from test_types"
    df = read_sql(mysql_url, query, protocol="binary")
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_timestamp": pd.Series(
                ["1970-01-01 00:00:01", "2038-01-19 00:00:00", None],
                dtype="datetime64[us]",
            ),
            "test_date": pd.Series(
                [None, "1970-01-01", "9999-12-31"], dtype="datetime64[us]"
            ),
            "test_time": pd.Series(["00:00:00", None, "23:59:59"], dtype=STR_DTYPE),
            "test_datetime": pd.Series(
                ["1970-01-01 00:00:01", "9999-12-31 14:30:00", None],
                dtype="datetime64[us]",
            ),
            "test_new_decimal": pd.Series([1.1, None, 3.3], dtype="float"),
            "test_decimal": pd.Series([1, 2, None], dtype="float"),
            "test_varchar": pd.Series([None, "varchar2", "varchar3"], dtype=STR_DTYPE),
            "test_char": pd.Series(["char1", None, "char3"], dtype=STR_DTYPE),
            "test_tiny": pd.Series([-128, 127, None], dtype="Int64"),
            "test_short": pd.Series([-32768, 32767, None], dtype="Int64"),
            "test_int24": pd.Series([-8388608, 8388607, None], dtype="Int64"),
            "test_long": pd.Series([-2147483648, 2147483647, None], dtype="Int64"),
            "test_longlong": pd.Series(
                [-9223372036854775808, 9223372036854775807, None], dtype="Int64"
            ),
            "test_tiny_unsigned": pd.Series([None, 255, 0], dtype="Int64"),
            "test_short_unsigned": pd.Series([None, 65535, 0], dtype="Int64"),
            "test_int24_unsigned": pd.Series([None, 16777215, 0], dtype="Int64"),
            "test_long_unsigned": pd.Series([None, 4294967295, 0], dtype="Int64"),
            "test_longlong_unsigned": pd.Series(
                [None, 18446744073709551615, 0], dtype="UInt64"
            ),
            "test_long_notnull": pd.Series([1, 2147483647, -2147483648], dtype="int64"),
            "test_short_unsigned_notnull": pd.Series([1, 65535, 0], dtype="int64"),
            "test_float": pd.Series([None, -1.1e-38, 3.4e38], dtype="float"),
            "test_double": pd.Series([-2.2e-308, None, 1.7e308], dtype="float"),
            "test_double_notnull": pd.Series([1.2345, -1.1e-3, 1.7e30], dtype="float"),
            "test_year": pd.Series([1901, 2155, None], dtype="Int64"),
            "test_binary": pd.Series(
                [None, b'MySQLBinar', b'\x00\x01\x02\x03\x00\x00\x00\x00\x00\x00'],
                dtype="object"
            ),
            "test_varbinary": pd.Series(
                [None, b'DB', b'\x00'],
                dtype="object"
            ),
            "test_tinyblob": pd.Series(
                [None, b"tinyblob2", b"tinyblob3"], dtype="object"
            ),
            "test_blob": pd.Series(
                [None, b"blobblobblobblob2", b"blobblobblobblob3"], dtype="object"
            ),
            "test_mediumblob": pd.Series(
                [None, b"mediumblob2", b"mediumblob3"], dtype="object"
            ),
            "test_longblob": pd.Series(
                [None, b"longblob2", b"longblob3"], dtype="object"
            ),
            "test_enum": pd.Series(["apple", None, "mango"], dtype=STR_DTYPE),
            "test_json": pd.Series(
                ['{"age":1,"name":"piggy"}', '{"age":2,"name":"kitty"}', None],
                # mariadb
                # [b'{"name": "piggy", "age": 1}', b'{"name": "kitty", "age": 2}', None],
                dtype=STR_DTYPE,
            ),
            "test_mediumtext": pd.Series(
                [None, "", "medium text!!!!"], dtype=STR_DTYPE
            ),
            "test_bit": pd.Series(
                [b'\x17', b'\x18', None]
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_types_text(mysql_url: str) -> None:
    query = "select * from test_types"
    df = read_sql(mysql_url, query, protocol="text")
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_timestamp": pd.Series(
                ["1970-01-01 00:00:01", "2038-01-19 00:00:00", None],
                dtype="datetime64[us]",
            ),
            "test_date": pd.Series(
                [None, "1970-01-01", "9999-12-31"], dtype="datetime64[us]"
            ),
            "test_time": pd.Series(["00:00:00", None, "23:59:59"], dtype=STR_DTYPE),
            "test_datetime": pd.Series(
                ["1970-01-01 00:00:01", "9999-12-31 14:30:00", None],
                dtype="datetime64[us]",
            ),
            "test_new_decimal": pd.Series([1.1, None, 3.3], dtype="float"),
            "test_decimal": pd.Series([1, 2, None], dtype="float"),
            "test_varchar": pd.Series([None, "varchar2", "varchar3"], dtype=STR_DTYPE),
            "test_char": pd.Series(["char1", None, "char3"], dtype=STR_DTYPE),
            "test_tiny": pd.Series([-128, 127, None], dtype="Int64"),
            "test_short": pd.Series([-32768, 32767, None], dtype="Int64"),
            "test_int24": pd.Series([-8388608, 8388607, None], dtype="Int64"),
            "test_long": pd.Series([-2147483648, 2147483647, None], dtype="Int64"),
            "test_longlong": pd.Series(
                [-9223372036854775808, 9223372036854775807, None], dtype="Int64"
            ),
            "test_tiny_unsigned": pd.Series([None, 255, 0], dtype="Int64"),
            "test_short_unsigned": pd.Series([None, 65535, 0], dtype="Int64"),
            "test_int24_unsigned": pd.Series([None, 16777215, 0], dtype="Int64"),
            "test_long_unsigned": pd.Series([None, 4294967295, 0], dtype="Int64"),
            "test_longlong_unsigned": pd.Series(
                [None, 18446744073709551615, 0], dtype="UInt64"
            ),
            "test_long_notnull": pd.Series([1, 2147483647, -2147483648], dtype="int64"),
            "test_short_unsigned_notnull": pd.Series([1, 65535, 0], dtype="int64"),
            "test_float": pd.Series([None, -1.1e-38, 3.4e38], dtype="float"),
            "test_double": pd.Series([-2.2e-308, None, 1.7e308], dtype="float"),
            "test_double_notnull": pd.Series([1.2345, -1.1e-3, 1.7e30], dtype="float"),
            "test_year": pd.Series([1901, 2155, None], dtype="Int64"),
            "test_binary": pd.Series(
                [None, b'MySQLBinar', b'\x00\x01\x02\x03\x00\x00\x00\x00\x00\x00'],
                dtype="object"
            ),
            "test_varbinary": pd.Series(
                [None, b'DB', b'\x00'],
                dtype="object"
            ),
            "test_tinyblob": pd.Series(
                [None, b"tinyblob2", b"tinyblob3"], dtype="object"
            ),
            "test_blob": pd.Series(
                [None, b"blobblobblobblob2", b"blobblobblobblob3"], dtype="object"
            ),
            "test_mediumblob": pd.Series(
                [None, b"mediumblob2", b"mediumblob3"], dtype="object"
            ),
            "test_longblob": pd.Series(
                [None, b"longblob2", b"longblob3"], dtype="object"
            ),
            "test_enum": pd.Series(["apple", None, "mango"], dtype=STR_DTYPE),
            "test_json": pd.Series(
                ['{"age":1,"name":"piggy"}', '{"age":2,"name":"kitty"}', None],
                # mariadb
                # [b'{"name": "piggy", "age": 1}', b'{"name": "kitty", "age": 2}', None],
                dtype=STR_DTYPE,
            ),
            "test_mediumtext": pd.Series(
                [None, "", "medium text!!!!"], dtype=STR_DTYPE
            ),
            "test_bit": pd.Series(
                [b'\x17', b'\x18', None]
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


@pytest.mark.parametrize("protocol", ["binary", "text"])
@pytest.mark.parametrize("partition", [False, True])
def test_mysql_bigint_unsigned_not_null(mysql_url: str, protocol: str, partition: bool) -> None:
    # COALESCE with a non-NULL fallback makes MySQL report the column NOT NULL, so this
    # takes the plain numpy uint64 path rather than the masked UInt64 one.
    query = (
        "SELECT test_int, CAST(18446744073709551615 - COALESCE(test_int, 0) AS UNSIGNED)"
        " AS test_u64 FROM test_table"
    )
    kwargs = (
        {"partition_on": "test_int", "partition_range": (0, 10), "partition_num": 3}
        if partition
        else {}
    )
    df = read_sql(mysql_url, query, protocol=protocol, **kwargs)
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_u64": pd.Series(
                [18446744073709551615 - i for i in range(1, 7)], dtype="uint64"
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result(mysql_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(mysql_url, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_float": pd.Series([], dtype="float64"),
            "test_enum": pd.Series([], dtype=STR_DTYPE),
            "test_null": pd.Series([], dtype="Int64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result_on_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(mysql_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_float": pd.Series([], dtype="float64"),
            "test_enum": pd.Series([], dtype=STR_DTYPE),
            "test_null": pd.Series([], dtype="Int64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_empty_result_on_some_partition(mysql_url: str) -> None:
    query = "SELECT * FROM test_table where test_int = 6"
    df = read_sql(mysql_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "test_int": pd.Series([6], dtype="Int64"),
            "test_float": pd.Series([6.6], dtype="float64"),
            "test_enum": pd.Series(["even"], dtype=STR_DTYPE),
            "test_null": pd.Series([None], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_cte(mysql_url: str) -> None:
    query = "with test_cte (test_int, test_enum) as (select test_int, test_enum from test_table where test_float > 2) select test_int, test_enum from test_cte"
    df = read_sql(mysql_url, query, partition_on="test_int", partition_num=3)
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    expected = pd.DataFrame(
        index=range(5),
        data={
            "test_int": pd.Series([2, 3, 4, 5, 6], dtype="Int64"),
            "test_enum": pd.Series(
                ["even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_connection_url(mysql_url: str) -> None:
    test_mysql_cte(ConnectionUrl(mysql_url))

def test_mysql_single_pre_execution_queries(mysql_url: str) -> None:
    pre_execution_query = "SET SESSION max_execution_time = 2151"
    query = "SELECT @@SESSION.max_execution_time AS max_execution_time"
    df = read_sql(mysql_url, query, pre_execution_query=pre_execution_query)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "max_execution_time": pd.Series([2151], dtype="UInt64")
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_multiple_pre_execution_queries(mysql_url: str) -> None:
    pre_execution_query = [
        "SET SESSION max_execution_time = 2151",
        "SET SESSION wait_timeout = 2252",
    ]
    query = "SELECT @@SESSION.max_execution_time AS max_execution_time, @@SESSION.wait_timeout AS wait_timeout"
    df = read_sql(mysql_url, query, pre_execution_query=pre_execution_query)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "max_execution_time": pd.Series([2151], dtype="UInt64"),
            "wait_timeout": pd.Series([2252], dtype="UInt64")
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_mysql_partitioned_pre_execution_queries(mysql_url: str) -> None:
    pre_execution_query = [
        "SET SESSION max_execution_time = 2151",
        "SET SESSION wait_timeout = 2252",
    ]
    query = [
        'SELECT "max_execution_time" AS name, @@SESSION.max_execution_time AS setting',
        'SELECT "wait_timeout" AS name, @@SESSION.wait_timeout AS setting'
    ]
    df = read_sql(mysql_url, query, pre_execution_query=pre_execution_query).sort_values(by=['name']).reset_index(drop=True)
    expected = pd.DataFrame(
        index=range(2),
        data={
            "name": pd.Series(["max_execution_time", "wait_timeout"], dtype=STR_DTYPE),
            "setting": pd.Series([2151, 2252], dtype="UInt64"),
        },
    ).sort_values(by=['name']).reset_index(drop=True)

    assert_frame_equal(df, expected, check_like=False)


def test_mysql_partition_on_pre_execution_query(mysql_url: str) -> None:
    # The range lookup connection must run the pre-execution query too.
    query = "SELECT test_int FROM test_table WHERE test_int >= @cx_min_int"
    df = read_sql(
        mysql_url,
        query,
        partition_on="test_int",
        partition_num=2,
        pre_execution_query="SET @cx_min_int = 3",
    ).sort_values(by="test_int").reset_index(drop=True)
    expected = pd.DataFrame(
        index=range(4),
        data={"test_int": pd.Series([3, 4, 5, 6], dtype="Int64")},
    )
    assert_frame_equal(df, expected, check_names=True)


def test_mysql_decimal_arrow_binary(mysql_url: str) -> None:
    """Test that DECIMAL types return as Decimal128 in Arrow (binary protocol)."""
    import pyarrow as pa
    from decimal import Decimal

    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    table = read_sql(mysql_url, query, protocol="binary", return_type="arrow")

    # Verify schema - should be Decimal128
    assert table.schema.field('test_new_decimal').type == pa.decimal128(38, 10)
    assert table.schema.field('test_decimal').type == pa.decimal128(38, 10)

    # Verify values
    df = table.to_pandas()
    assert df['test_new_decimal'][0] == Decimal('1.1')
    assert df['test_new_decimal'][1] is None or pd.isna(df['test_new_decimal'][1])
    assert df['test_new_decimal'][2] == Decimal('3.3')

    assert df['test_decimal'][0] == Decimal('1')
    assert df['test_decimal'][1] == Decimal('2')
    assert df['test_decimal'][2] is None or pd.isna(df['test_decimal'][2])


def test_mysql_decimal_arrow_text(mysql_url: str) -> None:
    """Test that DECIMAL types return as Decimal128 in Arrow (text protocol)."""
    import pyarrow as pa
    from decimal import Decimal

    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    table = read_sql(mysql_url, query, protocol="text", return_type="arrow")

    # Verify schema - should be Decimal128
    assert table.schema.field('test_new_decimal').type == pa.decimal128(38, 10)
    assert table.schema.field('test_decimal').type == pa.decimal128(38, 10)

    # Verify values
    df = table.to_pandas()
    assert df['test_new_decimal'][0] == Decimal('1.1')
    assert df['test_new_decimal'][1] is None or pd.isna(df['test_new_decimal'][1])
    assert df['test_new_decimal'][2] == Decimal('3.3')

    assert df['test_decimal'][0] == Decimal('1')
    assert df['test_decimal'][1] == Decimal('2')
    assert df['test_decimal'][2] is None or pd.isna(df['test_decimal'][2])


def test_mysql_decimal_arrow_stream_binary(mysql_url: str) -> None:
    """Test that DECIMAL types return as Decimal128 in ArrowStream (binary protocol)."""
    import pyarrow as pa
    from decimal import Decimal

    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    reader = read_sql(mysql_url, query, protocol="binary", return_type="arrow_stream", batch_size=10)

    batches = list(reader)
    table = pa.Table.from_batches(batches)

    # Verify schema - should be Decimal128
    assert table.schema.field('test_new_decimal').type == pa.decimal128(38, 10)
    assert table.schema.field('test_decimal').type == pa.decimal128(38, 10)

    # Verify values
    df = table.to_pandas()
    assert df['test_new_decimal'][0] == Decimal('1.1')
    assert df['test_new_decimal'][1] is None or pd.isna(df['test_new_decimal'][1])
    assert df['test_new_decimal'][2] == Decimal('3.3')

    assert df['test_decimal'][0] == Decimal('1')
    assert df['test_decimal'][1] == Decimal('2')
    assert df['test_decimal'][2] is None or pd.isna(df['test_decimal'][2])


def test_mysql_decimal_arrow_stream_text(mysql_url: str) -> None:
    """Test that DECIMAL types return as Decimal128 in ArrowStream (text protocol)."""
    import pyarrow as pa
    from decimal import Decimal

    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    reader = read_sql(mysql_url, query, protocol="text", return_type="arrow_stream", batch_size=10)

    batches = list(reader)
    table = pa.Table.from_batches(batches)

    # Verify schema - should be Decimal128
    assert table.schema.field('test_new_decimal').type == pa.decimal128(38, 10)
    assert table.schema.field('test_decimal').type == pa.decimal128(38, 10)

    # Verify values
    df = table.to_pandas()
    assert df['test_new_decimal'][0] == Decimal('1.1')
    assert df['test_new_decimal'][1] is None or pd.isna(df['test_new_decimal'][1])
    assert df['test_new_decimal'][2] == Decimal('3.3')

    assert df['test_decimal'][0] == Decimal('1')
    assert df['test_decimal'][1] == Decimal('2')
    assert df['test_decimal'][2] is None or pd.isna(df['test_decimal'][2])


def test_mysql_decimal_pandas_unchanged(mysql_url: str) -> None:
    """Test that DECIMAL types still return as float in Pandas (default, backward compatibility)."""
    query = "SELECT test_new_decimal, test_decimal FROM test_types"
    df = read_sql(mysql_url, query, protocol="binary")  # Default return_type="pandas"

    # Verify that Pandas still uses float (backward compatibility)
    assert df['test_new_decimal'].dtype == 'float64'
    assert df['test_decimal'].dtype == 'float64'

    # Verify values (with float precision limitations)
    assert abs(df['test_new_decimal'][0] - 1.1) < 0.01
    assert pd.isna(df['test_new_decimal'][1])
    assert abs(df['test_new_decimal'][2] - 3.3) < 0.01

    assert df['test_decimal'][0] == 1.0
    assert df['test_decimal'][1] == 2.0
    assert pd.isna(df['test_decimal'][2])


def _expected_test_table() -> pd.DataFrame:
    return pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 6], dtype="Int64"),
            "test_float": pd.Series([1.1, 2.2, 3.3, 4.4, 5.5, 6.6], dtype="float64"),
            "test_enum": pd.Series(
                ["odd", "even", "odd", "even", "odd", "even"], dtype=STR_DTYPE
            ),
            "test_null": pd.Series([None, None, None, None, None, None], dtype="Int64"),
        },
    )


def test_mysql_tls_required(mysql_url_tls: str) -> None:
    df = read_sql(f"{mysql_url_tls}?ssl-mode=REQUIRED", "SELECT * FROM test_table")
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, _expected_test_table(), check_names=True)


def test_mysql_tls_verify_ca(mysql_url_tls: str, mysql_rootcert: str) -> None:
    df = read_sql(
        f"{mysql_url_tls}?ssl-mode=VERIFY_CA&ssl-ca={mysql_rootcert}",
        "SELECT * FROM test_table",
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, _expected_test_table(), check_names=True)


def test_mysql_tls_disabled(mysql_url_tls: str) -> None:
    df = read_sql(f"{mysql_url_tls}?ssl-mode=DISABLED", "SELECT * FROM test_table")
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, _expected_test_table(), check_names=True)


def test_mysql_tls_verify_ca_rejects_untrusted_ca(
    mysql_url_tls: str, mysql_untrusted_ca: str
) -> None:
    with pytest.raises(RuntimeError, match="certificate"):
        read_sql(
            f"{mysql_url_tls}?ssl-mode=VERIFY_CA&ssl-ca={mysql_untrusted_ca}",
            "SELECT * FROM test_table",
        )


@contextmanager
def _server_side_prepare_disabled(mysql_url: str) -> Iterator[None]:
    """Make COM_STMT_PREPARE fail (ER_MAX_PREPARED_STMT_COUNT_REACHED) so that the
    MySQL source has to take its schema-discovery fallback path.

    The toggle itself is issued through ``pre_execution_query`` with the text
    protocol: schema discovery happens before pre-execution queries run and the
    text protocol never prepares, so the toggle works in both states.

    Note: this flips a *server-wide* variable (needs SUPER or
    SYSTEM_VARIABLES_ADMIN), so it must not run concurrently with other MySQL
    tests or against a shared server.

    While the variable is 0, every ``read_sql`` -- including the one that
    restores it -- goes through the fallback path under test. If that path is
    broken the restore fails too and the server keeps rejecting prepared
    statements, so the failure is reported explicitly instead of letting later
    tests fail with a misleading error.
    """
    var = "max_prepared_stmt_count"

    def set_global(value: int) -> None:
        read_sql(
            mysql_url,
            "SELECT 1",
            protocol="text",
            return_type="arrow",
            pre_execution_query=f"SET GLOBAL {var} = {value}",
        )

    original = read_sql(
        mysql_url, f"SELECT @@GLOBAL.{var} AS v", protocol="text", return_type="arrow"
    ).column("v")[0].as_py()
    set_global(0)
    try:
        yield
    finally:
        try:
            set_global(int(original))
        except (KeyboardInterrupt, SystemExit, GeneratorExit):
            raise
        except BaseException as e:  # a Rust panic surfaces as a BaseException
            pytest.fail(
                f"could not restore {var} (the schema fallback itself is likely "
                f"broken); run `SET GLOBAL {var} = {original}` on the server "
                f"manually before running other MySQL tests: {e!r}"
            )


def test_mysql_schema_fallback_without_server_side_prepare(mysql_url: str) -> None:
    """When the server cannot prepare statements, schema discovery must still
    infer the real column types (from the LIMIT 0 result set metadata) instead
    of degrading every column to string."""
    import pyarrow as pa

    columns = "test_long, test_new_decimal, test_datetime, test_varchar, test_varbinary"
    query = f"SELECT {columns} FROM test_types ORDER BY test_long_notnull"
    empty_query = f"SELECT {columns} FROM test_types WHERE 1 = 0"

    expected = read_sql(mysql_url, query, protocol="text", return_type="arrow")
    expected_empty = read_sql(mysql_url, empty_query, protocol="text", return_type="arrow")
    assert expected.schema.field("test_long").type == pa.int32()
    assert expected.schema.field("test_varbinary").type == pa.large_binary()

    with _server_side_prepare_disabled(mysql_url):
        with pytest.raises(RuntimeError, match="max_prepared_stmt_count"):
            read_sql(mysql_url, query, protocol="binary", return_type="arrow")

        table = read_sql(mysql_url, query, protocol="text", return_type="arrow")
        assert table.schema == expected.schema
        assert table.equals(expected)

        # No rows at all: the types still come from the result set metadata.
        empty = read_sql(mysql_url, empty_query, protocol="text", return_type="arrow")
        assert empty.schema == expected_empty.schema
        assert empty.num_rows == 0


@pytest.mark.parametrize("protocol", ["binary", "text"])
@pytest.mark.parametrize(
    "column",
    [
        "test_date",  # 0000-00-00
        "test_datetime",  # 0000-00-00 00:00:00
        "test_time_negative",  # -01:00:00, outside chrono NaiveTime
        "test_time_over_24h",  # 838:59:59, outside chrono NaiveTime
        "test_decimal_wide",  # 50 digits, beyond rust_decimal precision
    ],
)
def test_mysql_unconvertible_value_raises(mysql_url: str, protocol: str, column: str) -> None:
    # See test_unconvertible in scripts/mysql.sql. A value the column's Rust
    # type cannot hold must raise an ordinary RuntimeError naming the column,
    # not a PanicException, which `except Exception` cannot catch (#476, #268).
    with pytest.raises(RuntimeError, match=rf"Cannot produce a .*column `{column}`") as excinfo:
        read_sql(
            mysql_url,
            f"SELECT {column} FROM test_unconvertible",
            protocol=protocol,
        )
    # The error names the column's type, not the Option wrapping nullable columns.
    assert "Option<" not in str(excinfo.value)


@pytest.mark.parametrize("protocol", ["binary", "text"])
def test_mysql_arrow_stream_unconvertible_value_raises(mysql_url: str, protocol: str) -> None:
    # Same values as above, streamed: the batches before the bad row are
    # delivered, then iterating raises the same RuntimeError right away instead
    # of a PanicException after the whole result set has been fetched.
    reader = read_sql(
        mysql_url,
        "SELECT test_int, test_date FROM test_unconvertible ORDER BY test_int",
        protocol=protocol,
        return_type="arrow_stream",
        batch_size=1,
    )

    first = reader.read_next_batch()
    assert first.num_rows == 1
    assert first.column("test_int").to_pylist() == [1]

    with pytest.raises(RuntimeError, match=r"Cannot produce a .*column `test_date`"):
        reader.read_next_batch()


@pytest.mark.parametrize("protocol", ["binary", "text"])
def test_mysql_null_literal_column(mysql_url: str, protocol: str) -> None:
    # A bare NULL has column type MYSQL_TYPE_NULL, which used to panic (#521).
    query = "SELECT test_int, NULL AS test_null FROM test_table ORDER BY test_int LIMIT 2"
    df = read_sql(mysql_url, query, protocol=protocol)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([1, 2], dtype="Int64"),
            "test_null": pd.Series([None, None], dtype=STR_DTYPE),
        }
    )
    assert_frame_equal(df, expected, check_names=True)

    table = read_sql(mysql_url, query, protocol=protocol, return_type="arrow")
    assert table.column("test_null").null_count == 2
