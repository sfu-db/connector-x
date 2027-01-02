import os

import pandas as pd
import pytest
from pandas.testing import assert_frame_equal
import datetime
import numpy as np
import ast

from .. import get_meta, read_sql, ConnectionUrl
from . import STR_DTYPE

# postgres_url fixture is now defined in conftest.py
# It uses testcontainers if available, otherwise the POSTGRES_URL environment variable

@pytest.fixture(scope="module")  # type: ignore
def postgres_url_tls() -> str:
    conn = os.environ["POSTGRES_URL_TLS"]
    return conn


@pytest.fixture(scope="module")  # type: ignore
def postgres_rootcert() -> str:
    cert = os.environ["POSTGRES_ROOTCERT"]
    return cert


@pytest.fixture(scope="module")  # type: ignore
def postgres_sslcert() -> str:
    cert = os.environ["POSTGRES_SSLCERT"]
    return cert


@pytest.fixture(scope="module")  # type: ignore
def postgres_sslkey() -> str:
    key = os.environ["POSTGRES_SSLKEY"]
    return key


@pytest.mark.xfail
def test_postgres_on_non_select(postgres_url: str) -> None:
    query = "CREATE TABLE non_select(id INTEGER NOT NULL)"
    df = read_sql(postgres_url, query)

def test_postgres_aggregation(postgres_url: str) -> None:
    query = "SELECT test_bool, SUM(test_float) FROM test_table GROUP BY test_bool"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([None, False, True], dtype="boolean"),
            "sum": pd.Series([10.9, 5.2, -10.0], dtype="float64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_partition_on_aggregation(postgres_url: str) -> None:
    query = (
        "SELECT test_bool, SUM(test_int) AS test_int FROM test_table GROUP BY test_bool"
    )
    df = read_sql(postgres_url, query, partition_on="test_int", partition_num=2)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([None, False, True], dtype="boolean"),
            "test_int": pd.Series([4, 5, 1315], dtype="Int64"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_aggregation2(postgres_url: str) -> None:
    query = "select DISTINCT(test_bool) from test_table"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([None, False, True], dtype="boolean"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_partition_on_aggregation2(postgres_url: str) -> None:
    query = "select MAX(test_int), MIN(test_int) from test_table"
    df = read_sql(postgres_url, query, partition_on="max", partition_num=2)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "max": pd.Series([1314], dtype="Int64"),
            "min": pd.Series([0], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_udf(postgres_url: str) -> None:
    query = "select increment(test_int) as test_int from test_table ORDER BY test_int"
    df = read_sql(postgres_url, query, partition_on="test_int", partition_num=2)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 3, 4, 5, 1315], dtype="Int64"),
        },
    )
    df = df.sort_values("test_int").reset_index(drop=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_manual_partition(postgres_url: str) -> None:

    queries = [
        "SELECT * FROM test_table WHERE test_int < 2",
        "SELECT * FROM test_table WHERE test_int >= 2",
    ]

    df = read_sql(postgres_url, query=queries)

    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_without_partition(postgres_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_limit(postgres_url: str) -> None:
    query = "SELECT * FROM test_table limit 3"
    df = read_sql(
        postgres_url,
        query,
    )
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([0, 1, 2], dtype="Int64"),
            "test_nullint": pd.Series([5, 3, None], dtype="Int64"),
            "test_str": pd.Series(["a", "str1", "str2"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1, None, 2.2], dtype="float64"),
            "test_bool": pd.Series([None, True, False], dtype="boolean"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_limit_large(postgres_url: str) -> None:
    query = "SELECT * FROM test_table limit 10"
    df = read_sql(
        postgres_url,
        query,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_limit_with_partition(postgres_url: str) -> None:
    query = "SELECT * FROM test_table limit 3"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_int": pd.Series([0, 1, 2], dtype="Int64"),
            "test_nullint": pd.Series([5, 3, None], dtype="Int64"),
            "test_str": pd.Series(["a", "str1", "str2"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1, None, 2.2], dtype="float64"),
            "test_bool": pd.Series([None, True, False], dtype="boolean"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_limit_large_with_partition(postgres_url: str) -> None:
    query = "SELECT * FROM test_table limit 10"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_with_partition(postgres_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_with_partition_without_partition_range(postgres_url: str) -> None:
    query = "SELECT * FROM test_table where test_float > 3"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_num=3,
    )

    expected = pd.DataFrame(
        index=range(2),
        data={
            "test_int": pd.Series([0, 4], dtype="Int64"),
            "test_nullint": pd.Series([5, 9], dtype="Int64"),
            "test_str": pd.Series(["a", "c"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1, 7.8], dtype="float64"),
            "test_bool": pd.Series([None, None], dtype="boolean"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_with_partition_and_selection(postgres_url: str) -> None:
    query = "SELECT * FROM test_table WHERE 1 = 3 OR 2 = 2"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_with_partition_and_projection(postgres_url: str) -> None:
    query = "SELECT test_int, test_nullint, test_str FROM test_table"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([5, 3, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["a", "str1", "str2", "b", "c", None], dtype=STR_DTYPE
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_with_partition_and_join(postgres_url: str) -> None:
    query = "SELECT T.test_int, T.test_bool, S.test_language FROM test_table T INNER JOIN test_str S ON T.test_int = S.id"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(5),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4], dtype="Int64"),
            "test_bool": pd.Series([None, True, False, False, None], dtype="boolean"),
            "test_language": pd.Series(
                ["English", "中文", "日本語", "русский", "Emoji"], dtype=STR_DTYPE
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_with_partition_and_spja(postgres_url: str) -> None:
    query = "select test_bool, AVG(test_float) as avg, SUM(test_int) as sum from test_table as a, test_str as b where a.test_int = b.id AND test_nullint is not NULL GROUP BY test_bool ORDER BY sum"
    df = read_sql(postgres_url, query, partition_on="sum", partition_num=2)
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_bool": pd.Series([True, False, None], dtype="boolean"),
            "avg": pd.Series([None, 3, 5.45], dtype="float64"),
            "sum": pd.Series([1, 3, 4], dtype="Int64"),
        },
    )
    df.sort_values(by="sum", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_on_utf8(postgres_url: str) -> None:
    query = "SELECT * FROM test_str"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        index=range(9),
        data={
            "id": pd.Series([0, 1, 2, 3, 4, 5, 6, 7, 8], dtype="Int64"),
            "test_language": pd.Series(
                [
                    "English",
                    "中文",
                    "日本語",
                    "русский",
                    "Emoji",
                    "Latin1",
                    "Extra",
                    "Mixed",
                    "",
                ],
                dtype=STR_DTYPE,
            ),
            "test_hello": pd.Series(
                [
                    "Hello",
                    "你好",
                    "こんにちは",
                    "Здра́вствуйте",
                    "😁😂😜",
                    "¥§¤®ð",
                    "y̆",
                    "Ha好ち😁ðy̆",
                    None,
                ],
                dtype=STR_DTYPE,
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_with_index_col(postgres_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(postgres_url, query, index_col="test_int")
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="Int64"),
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
    expected.set_index("test_int", inplace=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_types_binary(postgres_url: str) -> None:
    query = "SELECT test_date, test_timestamp, test_timestamptz, test_int2, test_int4, test_int8, test_float4, test_float8, test_numeric, test_bpchar, test_char, test_varchar, test_uuid, test_time, test_json, test_jsonb, test_bytea, test_enum, test_citext, test_ltree, test_lquery, test_ltxtquery, test_name FROM test_types"
    df = read_sql(postgres_url, query)
    verify_data_types(df, "binary")

@pytest.mark.parametrize(
    "protocol,return_type",
    [
        (protocol, return_type)
        for return_type in ["pandas", "arrow", "polars", "arrow_stream"]
        for protocol in ["binary", "csv", "cursor", "simple"]
        if (return_type, protocol) != ("arrow_stream", "simple")
    ],
)
@pytest.mark.parametrize("query_mode", ["plain", "partitioned", "empty", "limit"])
def test_postgres_tsvector(
    postgres_url: str, protocol: str, return_type: str, query_mode: str
) -> None:
    query = """
        SELECT *, int4range(1, 3) AS period FROM (VALUES
            (1, $$'fat':2A,4 'rat':3B$$::tsvector),
            (2, $$'fat' 'rat'$$::tsvector),
            (3, ''::tsvector),
            (4, NULL::tsvector),
            (5, array_to_tsvector(ARRAY['a,b', 'a"b']))
        ) AS documents(id, "search""vector")
    """
    id_dtype = {"pandas": "Int64", "arrow_stream": "int64"}.get(return_type, "int32")
    string_dtype = STR_DTYPE if return_type == "pandas" else None
    expected = pd.DataFrame(
        {
            "id": pd.Series([1, 2, 3, 4, 5], dtype=id_dtype),
            'search"vector': pd.Series(
                [
                    "'fat':2A,4 'rat':3B",
                    "'fat' 'rat'",
                    None if protocol == "csv" else "",
                    None,
                    "'a\"b' 'a,b'",
                ],
                dtype=string_dtype,
            ),
            "period": pd.Series(["[1,3)"] * 5, dtype=string_dtype),
        }
    )
    kwargs = {}
    if query_mode == "partitioned":
        kwargs = {"partition_on": "id", "partition_num": 2}
    elif query_mode == "empty":
        query = f'SELECT id, "search""vector" FROM ({query}) AS empty_documents WHERE id < 0'
        expected = expected.drop(columns="period").iloc[:0]
    elif query_mode == "limit":
        query += " ORDER BY id LIMIT 2"
        expected = expected.iloc[:2]

    result = read_sql(
        postgres_url,
        query,
        protocol=protocol,
        return_type=return_type,
        batch_size=2,
        **kwargs,
    )
    if return_type == "arrow_stream":
        result = result.read_all()
    if return_type != "pandas":
        result = result.to_pandas()
    result = result.sort_values("id").reset_index(drop=True)
    assert_frame_equal(result, expected)


def test_postgres_range_types(postgres_url: str) -> None:
    query = (
        "SELECT test_int4range, test_int8range, test_numrange, test_tsrange, "
        "test_tstzrange, test_daterange FROM range_types ORDER BY id"
    )
    df = read_sql(postgres_url, query)
    verify_range_types(df)

def test_postgres_types_vec_binary(postgres_url: str) -> None:
    query = "SELECT test_boolarray, test_i2array, test_i4array, test_i8array, test_f4array, test_f8array, test_narray FROM test_types where test_int2 is not NULL and test_int2 <> 32767"
    df = read_sql(postgres_url, query)
    verify_data_types_vec(df)

def test_postgres_types_csv(postgres_url: str) -> None:
    query = "SELECT test_date, test_timestamp, test_timestamptz, test_int2, test_int4, test_int8, test_float4, test_float8, test_numeric, test_bpchar, test_char, test_varchar, test_uuid, test_time, test_json, test_jsonb, test_bytea, test_enum, test_citext, test_ltree, test_lquery, test_ltxtquery, test_name FROM test_types"
    df = read_sql(postgres_url, query, protocol="csv")
    verify_data_types(df, "csv")

def test_postgres_types_vec_csv(postgres_url: str) -> None:
    query = "SELECT test_boolarray, test_i2array, test_i4array, test_i8array, test_f4array, test_f8array, test_narray FROM test_types where test_int2 is not NULL and test_int2 <> 32767"
    df = read_sql(postgres_url, query, protocol="csv")
    verify_data_types_vec(df)

def test_postgres_types_cursor(postgres_url: str) -> None:
    query = "SELECT test_date, test_timestamp, test_timestamptz, test_int2, test_int4, test_int8, test_float4, test_float8, test_numeric, test_bpchar, test_char, test_varchar, test_uuid, test_time, test_json, test_jsonb, test_bytea, test_citext, test_ltree, test_lquery, test_ltxtquery, test_name FROM test_types"
    df = read_sql(postgres_url, query, protocol="cursor")
    verify_data_types(df, "cursor")

def test_postgres_types_vec_cursor(postgres_url: str) -> None:
    query = "SELECT test_boolarray, test_i2array, test_i4array, test_i8array, test_f4array, test_f8array, test_narray FROM test_types where test_int2 is not NULL and test_int2 <> 32767"
    df = read_sql(postgres_url, query, protocol="cursor")
    verify_data_types_vec(df)

def test_postgres_types_simple(postgres_url: str) -> None:
    query = "SELECT test_date, test_timestamp, test_timestamptz, test_int2, test_int4, test_int8, test_float4, test_float8, test_numeric, test_bpchar, test_char, test_varchar, test_uuid, test_time, test_bytea, test_citext, test_ltree, test_lquery, test_ltxtquery, test_name FROM test_types"
    df = read_sql(postgres_url, query, protocol="simple")
    verify_data_types(df, "simple")

def test_postgres_types_vec_simple(postgres_url: str) -> None:
    query = "SELECT test_boolarray, test_i2array, test_i4array, test_i8array, test_f4array, test_f8array, test_narray FROM test_types where test_int2 is not NULL and test_int2 <> 32767"
    df = read_sql(postgres_url, query, protocol="simple")
    verify_data_types_vec(df)

def verify_data_types(df, protocol) -> None:
    expected = pd.DataFrame(
        index=range(5),
        data={
            "test_date": pd.Series(
                ["1970-01-01", "2000-02-28", "9999-12-31", "1901-12-14", None], dtype="datetime64[us]"
            ),
            "test_timestamp": pd.Series(
                [
                    "1970-01-01 00:00:01",
                    "2000-02-28 12:00:10",
                    "9999-12-31 20:30:00",
                    "1901-12-14 00:00:00.062547",
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "test_timestamptz": pd.Series(
                [
                    "1970-01-01 00:00:01",
                    "2000-02-28 16:00:10",
                    "9999-12-31 12:00:00",
                    "1901-12-14 12:00:00.062547",
                    None,
                ],
                dtype="datetime64[us]",
            ),
            "test_int2": pd.Series([-32768, 0, 1, 32767], dtype="Int64"),
            "test_int4": pd.Series([0, 1, -2147483648, 2147483647], dtype="Int64"),
            "test_int8": pd.Series(
                [-9223372036854775808, 0, 9223372036854775807, 1], dtype="Int64"
            ),
            "test_float4": pd.Series(
                [-1.1, 0.00, 2.123456, -12345.1, None], dtype="float64"
            ),
            "test_float8": pd.Series(
                [-1.1, 0.00, 2.12345678901, -12345678901.1, None], dtype="float64"
            ),
            "test_numeric": pd.Series([0.01, 521.34, 0, -1.123e2, None], dtype="float64"),
            "test_bpchar": pd.Series(["👨‍🍳  ", "bb   ", "     ", "ddddd", None], dtype=STR_DTYPE),
            "test_char": pd.Series(["a", "ಠ", "😃", "@", None], dtype=STR_DTYPE),
            "test_varchar": pd.Series(["abcdefghij", "", "👨‍🍳👨‍🍳👨‍🍳👨", "@", None], dtype=STR_DTYPE),
            "test_uuid": pd.Series(
                [
                    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
                    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
                    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
                    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
                    None,
                ],
                dtype=STR_DTYPE,
            ),
            "test_time": pd.Series(
                ["08:12:40", "18:30:00", "23:00:10", "00:00:59.062547", None], dtype=STR_DTYPE
            ),
            "test_json": pd.Series(
                [
                    '{"customer":"John Doe","items":{"product":"Beer","qty":6}}',
                    '{"customer":"Lily Bush","items":{"product":"Diaper","qty":24}}',
                    '{"customer":"Josh William","items":{"product":"Toy Car","qty":1}}',
                    '{}',
                    None,
                ],
                dtype=STR_DTYPE,
            ),
            "test_jsonb": pd.Series(
                [
                    '{"customer":"John Doe","items":{"product":"Beer","qty":6}}',
                    '{"customer":"Lily Bush","items":{"product":"Diaper","qty":24}}',
                    '{"customer":"Josh William","items":{"product":"Toy Car","qty":1}}',
                    '{}',
                    None,
                ],
                dtype=STR_DTYPE,
            ),
            "test_bytea": pd.Series(
                [
                    b'\x08',
                    b"\xd0\x97\xd0\xb4\xd1\x80\xd0\xb0\xcc\x81\xd0\xb2\xd1\x81\xd1\x82\xd0\xb2\xd1\x83\xd0\xb9\xd1\x82\xd0\xb5",
                    b"",
                    b"\xf0\x9f\x98\x9c",
                    None
                ],
                dtype="object",
            ),
            "test_enum": pd.Series(
                ["happy", "very happy", "ecstatic", "ecstatic", None], dtype=STR_DTYPE
            ),
            "test_citext": pd.Series(
                ["str_citext", "", "abcdef", "1234", None], dtype=STR_DTYPE
            ),
            "test_ltree": pd.Series(
                ["A.B.C.D", "A.B.E", "A", "", None], dtype=STR_DTYPE
            ),
            "test_lquery": pd.Series(
                ["*.B.*", "A.*", "*", "*.A", None], dtype=STR_DTYPE
            ),
            "test_ltxtquery": pd.Series(
                ["A & B*", "A | B", "A@", "A & B*", None], dtype=STR_DTYPE
            ),
            "test_name": pd.Series(
                ["0", "21", "someName", "101203203-1212323-22131235", None], dtype=STR_DTYPE
            ),
        },
    )

    # Unimplemented
    if protocol == "cursor" or protocol == "simple": 
        expected = expected.drop(columns=['test_enum'])

    # Unimplemented
    if protocol == "simple": 
        expected = expected.drop(columns=['test_json', 'test_jsonb'])

    # CSV protocol can't distinguish "" from NULL
    if protocol == "csv":
        expected.loc[expected.test_varchar == "", 'test_varchar'] = None
        expected.loc[expected.test_citext == "", 'test_citext'] = None
        expected.loc[expected.test_ltree == "", 'test_ltree'] = None

    assert_frame_equal(df, expected, check_names=True)

def verify_data_types_vec(df) -> None:
    expected = pd.DataFrame(
        index=range(3),
        data={
            "test_boolarray": pd.Series(
                [[True, False], [], [True]], dtype="object"
            ),
            "test_i2array": pd.Series(
                [[12], [], [-32768, 32767]], dtype="object"
            ),
            "test_i4array": pd.Series(
                [[-1], [], [-2147483648, 2147483647]], dtype="object"
            ),
            "test_i8array": pd.Series(
                [[-9223372036854775808, 9223372036854775807], [], [0]],
                dtype="object",
            ),
            "test_f4array": pd.Series(
                [[-1.1, 0.00], [], [1, -2, -12345.1]], dtype="object"
            ),
            "test_f8array": pd.Series(
                [[-1.1, 0.00], [], [2.12345678901, -12345678901.1]], dtype="object"
            ),
            "test_narray": pd.Series(
                [[0.01, 521.23], [0.12, 333.33, 22.22], []], dtype="object"
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def verify_range_types(df) -> None:
    expected = pd.DataFrame(
        index=range(5),
        data={
            "test_int4range": pd.Series(
                ["[1,11)", "[-5,5)", None, "empty", "(,)"], dtype=STR_DTYPE
            ),
            "test_int8range": pd.Series(
                ["[100,1001)", "[-9223372036854775808,0)", None, "empty", "(,)"],
                dtype=STR_DTYPE,
            ),
            "test_numrange": pd.Series(
                ["[1.5,10.0)", "(-Infinity,100]", None, "empty", "(,)"],
                dtype=STR_DTYPE,
            ),
            "test_tsrange": pd.Series(
                [
                    "[\"2020-01-01 00:00:00\",\"2020-12-31 23:59:59\")",
                    "[\"2010-01-01 00:00:00\",\"2015-06-15 12:00:00\")",
                    None,
                    "empty",
                    "(,)",
                ],
                dtype=STR_DTYPE,
            ),
            "test_daterange": pd.Series(
                ["[2020-01-01,2021-01-01)", "[2010-01-01,2015-07-01)", None, "empty", "(,)"],
                dtype=STR_DTYPE,
            ),
        },
    )
    assert_frame_equal(
        df.drop(columns=["test_tstzrange"]),
        expected,
        check_names=True,
    )

    tstz = df["test_tstzrange"]
    assert tstz.isna().tolist() == [False, False, True, False, False]
    assert tstz.iloc[3] == "empty"
    assert tstz.iloc[4] == "(,)"
    assert tstz.iloc[0] is not None
    assert tstz.iloc[1] is not None

def test_postgres_empty_result(postgres_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_nullint": pd.Series([], dtype="Int64"),
            "test_str": pd.Series([], dtype=STR_DTYPE),
            "test_float": pd.Series([], dtype="float64"),
            "test_bool": pd.Series([], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_empty_result_on_partition(postgres_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < -100"
    df = read_sql(postgres_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([], dtype="Int64"),
            "test_nullint": pd.Series([], dtype="Int64"),
            "test_str": pd.Series([], dtype=STR_DTYPE),
            "test_float": pd.Series([], dtype="float64"),
            "test_bool": pd.Series([], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_empty_result_on_some_partition(postgres_url: str) -> None:
    query = "SELECT * FROM test_table where test_int < 1"
    df = read_sql(postgres_url, query, partition_on="test_int", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([0], dtype="Int64"),
            "test_nullint": pd.Series([5], dtype="Int64"),
            "test_str": pd.Series(["a"], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1], dtype="float64"),
            "test_bool": pd.Series([None], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_posix_regex(postgres_url: str) -> None:
    query = "select test_int, case when test_str ~* 'str.*' then 'convert_str' end as converted_str from test_table"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([1, 2, 0, 3, 4, 1314], dtype="Int64"),
            "converted_str": pd.Series(
                ["convert_str", "convert_str", None, None, None, None], dtype=STR_DTYPE
            ),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_json(postgres_url: str) -> None:
    query = "select test_json->>'customer' as customer from test_types"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "customer": pd.Series(
                ["John Doe", "Lily Bush", "Josh William", None, None], dtype=STR_DTYPE
            ),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_partition_on_json(postgres_url: str) -> None:
    query = "select test_int2, test_jsonb->'items'->>'qty' as qty from test_types where test_int2 is not NULL"
    df = read_sql(postgres_url, query, partition_on='test_int2', partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int2": pd.Series([-32768, 0, 1, 32767], dtype="Int64"),
            "qty": pd.Series(["6", "24", "1", None], dtype=STR_DTYPE),
        }
    )
    df.sort_values(by="test_int2", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_cte(postgres_url: str) -> None:
    query = "with test_cte (test_int, test_str) as (select test_int, test_str from test_table where test_float > 0) select test_int, test_str from test_cte"
    df = read_sql(postgres_url, query, partition_on="test_int", partition_num=3)
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    expected = pd.DataFrame(
        index=range(4),
        data={
            "test_int": pd.Series([0, 2, 3, 4], dtype="Int64"),
            "test_str": pd.Series(["a", "str2", "b", "c"], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


@pytest.mark.skipif(
    not os.environ.get("POSTGRES_URL_TLS"),
    reason="Do not test Postgres TLS unless `POSTGRES_URL_TLS` is set",
)
def test_postgres_tls(postgres_url_tls: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        f"{postgres_url_tls}?sslmode=require",
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


def test_postgres_partition_on_decimal(postgres_url: str) -> None:
    # partition column can not have None
    query = "SELECT * FROM test_table where test_int<>1"
    df = read_sql(postgres_url, query, partition_on="test_float", partition_num=3)
    expected = pd.DataFrame(
        data={
            "test_int": pd.Series([0, 2, 3, 4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([5, None, 7, 9, 2], dtype="Int64"),
            "test_str": pd.Series(["a", "str2", "b", "c", None], dtype=STR_DTYPE),
            "test_float": pd.Series([3.1, 2.2, 3, 7.8, -10], dtype="float64"),
            "test_bool": pd.Series([None, False, False, None, True], dtype="boolean"),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)


@pytest.mark.skipif(
    not os.environ.get("POSTGRES_URL_TLS"),
    reason="Do not test Postgres TLS unless `POSTGRES_URL_TLS` is set",
)
def test_postgres_tls_with_cert(postgres_url_tls: str, postgres_rootcert: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        f"{postgres_url_tls}?sslmode=require&sslrootcert={postgres_rootcert}",
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


@pytest.mark.skipif(
    not os.environ.get("POSTGRES_URL_TLS"),
    reason="Do not test Postgres TLS unless `POSTGRES_URL_TLS` is set",
)
def test_postgres_tls_client_auth(
    postgres_url_tls: str,
    postgres_rootcert: str,
    postgres_sslcert: str,
    postgres_sslkey: str,
) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        f"{postgres_url_tls}?sslmode=require&sslrootcert={postgres_rootcert}&sslcert={postgres_sslcert}&sslkey={postgres_sslkey}",
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


@pytest.mark.skipif(
    not os.environ.get("POSTGRES_URL_TLS"),
    reason="Do not test Postgres TLS unless `POSTGRES_URL_TLS` is set",
)
def test_postgres_tls_disable(postgres_url_tls: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        f"{postgres_url_tls}?sslmode=disable",
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )
    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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


@pytest.mark.skipif(
    not os.environ.get("POSTGRES_URL_TLS"),
    reason="Do not test Postgres TLS unless `POSTGRES_URL_TLS` is set",
)
def test_postgres_tls_arrow_stream(postgres_url_tls: str) -> None:
    query = "SELECT * FROM test_table"
    reader = read_sql(
        f"{postgres_url_tls}?sslmode=require",
        query,
        return_type="arrow_stream",
    )
    batches = list(reader)
    assert len(batches) > 0
    assert batches[0].num_columns > 0


def test_postgres_arrow_stream_invalid_url_raises() -> None:
    # An invalid sslmode fails while parsing the connection string, before any
    # network access, so this exercises the error path of new_record_batch_iter
    # without a database. Before the fix this surfaced as a PanicException.
    # tokio-postgres >= 0.7.18 reports "invalid connection string" without
    # naming the parameter, so accept either wording.
    bad_url = "postgresql://user:pass@127.0.0.1:1/db?sslmode=bogus"
    with pytest.raises(RuntimeError, match="sslmode|invalid connection string"):
        read_sql(bad_url, "SELECT 1", return_type="arrow_stream")


@pytest.mark.skipif(
    not os.environ.get("POSTGRES_URL_TLS"),
    reason="Do not test Postgres TLS unless `POSTGRES_URL_TLS` is set",
)
@pytest.mark.xfail
def test_postgres_tls_fail(postgres_url_tls: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        f"{postgres_url_tls}?sslmode=require&sslrootcert=fake.cert",
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
    )

def test_postgres_name_type(postgres_url: str) -> None:
    query = "SELECT test_name FROM test_types"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "test_name": pd.Series(["0", "21", "someName", "101203203-1212323-22131235", None], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_postgres_semicolon_support_str_query(postgres_url: str) -> None:
    query = "SELECT test_name FROM test_types;"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "test_name": pd.Series(["0", "21", "someName", "101203203-1212323-22131235", None], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_connection_url_quotes_credentials() -> None:
    conn = ConnectionUrl(
        backend="postgresql",
        username="us@r",
        password="p#ss/w?rd",
        server="localhost",
        port=5432,
        database="db",
    )
    assert conn == "postgresql://us%40r:p%23ss%2Fw%3Frd@localhost:5432/db"


def test_postgres_semicolon_with_trailing_whitespace(postgres_url: str) -> None:
    query = "SELECT test_name FROM test_types;\n"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "test_name": pd.Series(["0", "21", "someName", "101203203-1212323-22131235", None], dtype=STR_DTYPE),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_semicolon_list_queries(postgres_url: str) -> None:
    queries = [
        "SELECT * FROM test_table WHERE test_int < 2;",
        "SELECT * FROM test_table WHERE test_int >= 2;",
    ]

    df = read_sql(postgres_url, query=queries)

    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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

def test_postgres_partition_with_orderby(postgres_url: str) -> None:
    query = "select * from test_table order by test_int"
    df = read_sql(postgres_url, query=query, partition_on="test_int", partition_num=2)

    expected = pd.DataFrame(
        index=range(6),
        data={
            "test_int": pd.Series([0, 1, 2, 3, 4, 1314], dtype="Int64"),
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

def test_postgres_partition_with_orderby_limit_asc(postgres_url: str) -> None:
    query = "select * from test_table order by test_int asc limit 2"
    df = read_sql(postgres_url, query=query, partition_on="test_int", partition_num=2)

    expected = pd.DataFrame(
        index=range(2),
        data={
            "test_int": pd.Series([0, 1], dtype="Int64"),
            "test_nullint": pd.Series([5, 3], dtype="Int64"),
            "test_str": pd.Series(
                ["a", "str1"], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([3.1, None], dtype="float64"),
            "test_bool": pd.Series(
                [None, True], dtype="boolean"
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_postgres_partition_with_orderby_limit_desc(postgres_url: str) -> None:
    query = "select * from test_table order by test_int desc limit 2"
    df = read_sql(postgres_url, query=query, partition_on="test_int", partition_num=2)

    expected = pd.DataFrame(
        index=range(2),
        data={
            "test_int": pd.Series([4, 1314], dtype="Int64"),
            "test_nullint": pd.Series([9, 2], dtype="Int64"),
            "test_str": pd.Series(
                ["c", None], dtype=STR_DTYPE
            ),
            "test_float": pd.Series([7.8, -10], dtype="float64"),
            "test_bool": pd.Series(
                [None, True], dtype="boolean"
            ),
        },
    )
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)

def test_postgres_single_pre_execution_queries(postgres_url: str) -> None:
    pre_execution_query = "SET SESSION statement_timeout = 2151"
    query = "SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) FROM pg_settings WHERE name = 'statement_timeout'"
    df = read_sql(postgres_url, query, pre_execution_query=pre_execution_query)
    expected = pd.DataFrame(
        index=range(1),
        data={
            "name": pd.Series(["statement_timeout"], dtype=STR_DTYPE),
            "setting": pd.Series([2151], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_postgres_multiple_pre_execution_queries(postgres_url: str) -> None:
    pre_execution_query = [
        "SET SESSION statement_timeout = 2151",
        "SET SESSION idle_in_transaction_session_timeout = 2252",
    ]
    query = "SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) FROM pg_settings WHERE name IN ('statement_timeout', 'idle_in_transaction_session_timeout') ORDER BY name"
    df = read_sql(postgres_url, query, pre_execution_query=pre_execution_query)
    expected = pd.DataFrame(
        index=range(2),
        data={
            "name": pd.Series(["idle_in_transaction_session_timeout", "statement_timeout"], dtype=STR_DTYPE),
            "setting": pd.Series([2252, 2151], dtype="Int64"),
        },
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_partition_on_pre_execution_query(postgres_url: str) -> None:
    # The range lookup connection must run the pre-execution query too.
    query = "SELECT test_int FROM test_table WHERE test_int >= current_setting('cx.min_int')::int"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_num=2,
        pre_execution_query="SET cx.min_int = '3'",
    ).sort_values(by="test_int").reset_index(drop=True)
    expected = pd.DataFrame(
        index=range(3),
        data={"test_int": pd.Series([3, 4, 1314], dtype="Int64")},
    )
    assert_frame_equal(df, expected, check_names=True)


def test_postgres_partitioned_pre_execution_queries(postgres_url: str) -> None:
    pre_execution_query = [
        "SET SESSION statement_timeout = 2151",
        "SET SESSION idle_in_transaction_session_timeout = 2252",
    ]
    query = [
        "SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) AS setting FROM pg_settings WHERE name = 'statement_timeout'", 
        "SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) AS setting FROM pg_settings WHERE name = 'idle_in_transaction_session_timeout'"
    ]

    df = read_sql(postgres_url, query, pre_execution_query=pre_execution_query).sort_values(by=['name']).reset_index(drop=True)
    expected = pd.DataFrame(
        index=range(2),
        data={
            "name": pd.Series(["statement_timeout", "idle_in_transaction_session_timeout"], dtype=STR_DTYPE),
            "setting": pd.Series([2151, 2252], dtype="Int64"),
        },
    ).sort_values(by=['name']).reset_index(drop=True)
    assert_frame_equal(df, expected, check_names=True)

def test_postgres_inet_type(postgres_url: str) -> None:
    query = "SELECT test_inet FROM test_types"
    df = read_sql(postgres_url, query)
    expected = pd.DataFrame(
        data={
            "test_inet": pd.Series(
                ["192.168.1.1", "10.0.0.0/24", "2001:db8::1", "2001:db8::/32", None],
                dtype=STR_DTYPE
            ),
        },
    )
    assert_frame_equal(df, expected, check_names=True)

def test_postgres_vector_types(postgres_url: str) -> None:
    query = "SELECT dense_vector, half_vector, binary_vector, sparse_vector FROM vector_types"
    df = read_sql(postgres_url, query)
    
    # Parse string vectors into numpy arrays
    def parse_vector(vec_str):
        if vec_str is None:
            return None
        # Handle both string and list inputs
        if isinstance(vec_str, str):
            # Remove brackets and split string
            vec_str = vec_str.strip('[]')
            return np.array([float(x) for x in vec_str.split(',')])
        elif isinstance(vec_str, list):
            return np.array([float(x) for x in vec_str])
        else:
            raise TypeError(f"Unexpected type for vector: {type(vec_str)}")
    
    # Convert dense_vector and half_vector to numpy arrays
    df['dense_vector'] = df['dense_vector'].apply(parse_vector)
    df['half_vector'] = df['half_vector'].apply(parse_vector)
    
    # Verify dense_vector
    expected_dense = np.array([0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0])
    assert df['dense_vector'].iloc[0] is not None
    assert np.allclose(df['dense_vector'].iloc[0], expected_dense, rtol=1e-5)
    assert df['dense_vector'].iloc[1] is None
    
    # Verify half_vector
    expected_half = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0])
    assert df['half_vector'].iloc[0] is not None
    assert np.allclose(df['half_vector'].iloc[0], expected_half, rtol=1e-5)
    assert df['half_vector'].iloc[1] is None
    
    # Verify binary_vector and sparse_vector
    # Convert binary_vector to string representation for comparison
    def binary_to_string(binary):
        if binary is None:
            return None
        # Convert binary to string of 1s and 0s
        return ''.join(format(b, '08b') for b in binary)[:10]  # Take first 10 bits
    
    df['binary_vector'] = pd.Series([binary_to_string(v) for v in df['binary_vector']], index=df.index, dtype="object")
    
    # Convert sparse vector array to string format
    def sparse_to_string(sparse_vec):
        if sparse_vec is None:
            return None
        # Convert array to sparse format string with integer values
        non_zero = {i+1: int(val) for i, val in enumerate(sparse_vec) if val != 0}
        return f"{non_zero}/{len(sparse_vec)}"
    
    df['sparse_vector'] = pd.Series([sparse_to_string(v) for v in df['sparse_vector']], index=df.index, dtype="object")
    
    expected = pd.DataFrame(
        data={
            "binary_vector": pd.Series(
                ["1010101010", None],
                dtype="object"
            ),
            "sparse_vector": pd.Series(
                ["{1: 1, 3: 2, 5: 3}/5", None],
                dtype="object"
            ),
        },
    )
    assert_frame_equal(df[['binary_vector', 'sparse_vector']], expected[['binary_vector', 'sparse_vector']], check_names=True)


def test_postgres_password_from_pgpass(postgres_url: str, tmp_path, monkeypatch) -> None:
    # A URL without a password falls back to the libpq password file (#567).
    import os
    from urllib.parse import urlsplit, urlunsplit

    parts = urlsplit(postgres_url)
    netloc = f"{parts.username}@{parts.hostname}" + (f":{parts.port}" if parts.port else "")
    url_without_password = urlunsplit(parts._replace(netloc=netloc))

    pgpass = tmp_path / "pgpass"
    pgpass.write_text(
        f"{parts.hostname}:{parts.port or 5432}:*:{parts.username}:{parts.password}\n"
    )
    os.chmod(pgpass, 0o600)
    monkeypatch.setenv("PGPASSFILE", str(pgpass))

    df = read_sql(url_without_password, "SELECT 1 AS x")
    assert df["x"].tolist() == [1]


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_postgres_partition_on_ctid(postgres_url: str, return_type: str) -> None:
    query = "SELECT s.id, s.label FROM test_partition_skew s WHERE s.id % 2 = 0 OR s.id > 999"
    expected = read_sql(postgres_url, query, return_type=return_type)
    got = read_sql(
        postgres_url, query, partition_on="ctid", partition_num=3, return_type=return_type
    )
    if return_type == "arrow":
        expected, got = expected.to_pandas(), got.to_pandas()
    sort = lambda df: df.sort_values(["id", "label"]).reset_index(drop=True)
    assert len(got) == 600
    assert_frame_equal(sort(got), sort(expected), check_names=True)


def test_postgres_partition_on_ctid_small_table(postgres_url: str) -> None:
    # One page, more partitions than pages: the extra partitions are empty.
    query = "SELECT * FROM test_table"
    expected = read_sql(postgres_url, query).sort_values("test_int").reset_index(drop=True)
    got = read_sql(postgres_url, query, partition_on="ctid", partition_num=4)
    assert_frame_equal(got.sort_values("test_int").reset_index(drop=True), expected)


@pytest.mark.parametrize(
    "query",
    [
        "SELECT count(*) FROM test_table",
        "SELECT DISTINCT test_int FROM test_table",
        "SELECT * FROM test_table LIMIT 3",
        "SELECT * FROM test_table a JOIN test_table b ON a.test_int = b.test_int",
    ],
)
def test_postgres_partition_on_ctid_rejects_other_queries(postgres_url: str, query: str) -> None:
    with pytest.raises(RuntimeError, match="reads one table row by row"):
        read_sql(postgres_url, query, partition_on="ctid", partition_num=2)


def test_postgres_partition_on_ctid_rejects_views_and_ranges(postgres_url: str) -> None:
    with pytest.raises(RuntimeError, match="table or materialized view"):
        read_sql(
            postgres_url,
            "SELECT * FROM pg_catalog.pg_stats",
            partition_on="ctid",
            partition_num=2,
        )
    with pytest.raises(RuntimeError, match="partition_range"):
        read_sql(
            postgres_url,
            "SELECT * FROM test_table",
            partition_on="ctid",
            partition_num=2,
            partition_range=(0, 10),
        )


@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_postgres_partitions_share_one_snapshot(postgres_url: str, return_type: str) -> None:
    # Partitions import one exported snapshot, so each runs in a REPEATABLE READ transaction
    # (#1236). A single query keeps the default isolation level.
    query = "SELECT test_int, current_setting('transaction_isolation') AS iso FROM test_table"
    df = read_sql(
        postgres_url, query, partition_on="test_int", partition_num=3, return_type=return_type
    )
    iso = df["iso"] if return_type == "pandas" else df.column("iso").to_pylist()
    assert set(iso) == {"repeatable read"}

    df = read_sql(postgres_url, query, return_type=return_type)
    iso = df["iso"] if return_type == "pandas" else df.column("iso").to_pylist()
    assert set(iso) == {"read committed"}


def test_postgres_partitioned_pandas_counts_each_partition(postgres_url: str) -> None:
    # Partitioned pandas reads size their arrays from per-partition counts (#1238).
    query = (
        "SELECT a.id, b.label FROM test_partition_skew a "
        "JOIN test_partition_skew b ON a.label = b.label"
    )
    sort = lambda df: df.sort_values(["id", "label"]).reset_index(drop=True)
    expected = read_sql(postgres_url, query)
    got = read_sql(postgres_url, query, partition_on="id", partition_num=4)
    assert len(got) == 1100
    assert_frame_equal(sort(got), sort(expected))


# Each PostGIS column next to the server's own ST_AsEWKB of it, which is bytea (#723).
POSTGIS_QUERY = (
    "SELECT id, "
    "geom, ST_AsEWKB(geom) AS geom_ewkb, "
    "geom_srid, ST_AsEWKB(geom_srid) AS geom_srid_ewkb, "
    "geog, ST_AsEWKB(geog::geometry) AS geog_ewkb "
    "FROM postgis_types"
)


@pytest.mark.parametrize(
    "protocol,return_type",
    [
        (protocol, return_type)
        for return_type in ["pandas", "arrow", "polars", "arrow_stream"]
        for protocol in ["binary", "csv", "cursor", "simple"]
        if (return_type, protocol) != ("arrow_stream", "simple")
    ],
)
@pytest.mark.parametrize("partitioned", [False, True])
def test_postgres_postgis(
    postgis_url: str, protocol: str, return_type: str, partitioned: bool
) -> None:
    kwargs = {"partition_on": "id", "partition_num": 2} if partitioned else {}
    result = read_sql(
        postgis_url, POSTGIS_QUERY, protocol=protocol, return_type=return_type, **kwargs
    )
    if return_type == "arrow_stream":
        result = result.read_all()
    if return_type in ("arrow", "arrow_stream"):
        import pyarrow as pa

        for name in ["geom", "geom_srid", "geog"]:
            assert result.schema.field(name).type == pa.large_binary(), name
    if return_type != "pandas":
        result = result.to_pandas()
    df = result.sort_values("id").reset_index(drop=True)

    assert list(df["id"]) == [1, 2, 3, 4]
    for name in ["geom", "geom_srid", "geog"]:
        assert list(df[name]) == list(df[f"{name}_ewkb"]), name
        assert all(isinstance(v, bytes) for v in df[name][:3]), name
        assert df[name][3] is None, name
    # POINT(1 2) without an SRID is plain little-endian WKB.
    assert df["geom"][0].hex() == "0101000000000000000000f03f0000000000000040"

    try:
        import shapely
    except ImportError:  # not a test dependency; the bytes are checked above
        return
    assert shapely.from_wkb(df["geom"][0]).wkt == "POINT (1 2)"
    assert shapely.from_wkb(df["geom"][1]).wkt == (
        "POLYGON ((0 0, 4 0, 4 4, 0 4, 0 0), (1 1, 2 1, 2 2, 1 2, 1 1))"
    )
    point = shapely.from_wkb(df["geom_srid"][0])
    assert point.wkt == "POINT (8.54 47.37)"
    assert shapely.get_srid(point) == 4326
    assert shapely.get_srid(shapely.from_wkb(df["geog"][0])) == 4326


# varchar[] / text[] land in pandas as object columns of Python lists (#679).
TEXT_ARRAY_QUERY = r"""
SELECT id, v::varchar[] AS test_varchararray, v::text[] AS test_textarray FROM (VALUES
    (1, ARRAY['a', NULL, 'b,c', 'x"y', 'back\slash', '{br}ace', 'NULL', '', ' sp ']),
    (2, ARRAY[]::text[]),
    (3, NULL),
    (4, ARRAY[NULL]::text[]),
    (5, ARRAY['ünï', '👨‍🍳'])
) AS t(id, v) ORDER BY id
"""

TEXT_ARRAY_VALUES = [
    ["a", None, "b,c", 'x"y', "back\\slash", "{br}ace", "NULL", "", " sp "],
    [],
    None,
    [None],
    ["ünï", "👨‍🍳"],
]


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_text_arrays_pandas(postgres_url: str, protocol: str) -> None:
    df = read_sql(postgres_url, TEXT_ARRAY_QUERY, protocol=protocol)
    expected = pd.DataFrame(
        {
            "test_varchararray": pd.Series(TEXT_ARRAY_VALUES, dtype="object"),
            "test_textarray": pd.Series(TEXT_ARRAY_VALUES, dtype="object"),
        }
    )
    assert_frame_equal(df.drop(columns="id"), expected, check_names=True)


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_nullable_arrays_pandas(postgres_url: str, protocol: str) -> None:
    query = """
    SELECT id, n::int2[] AS int2_array, n::int4[] AS int4_array,
           n::int8[] AS int8_array, n::float4[] AS float4_array,
           n::float8[] AS float8_array, n::numeric[] AS numeric_array, b AS bool_array
    FROM (VALUES
        (1, ARRAY[NULL, 1, -3], ARRAY[NULL, true, false]),
        (2, ARRAY[1, NULL, -3], ARRAY[true, NULL, false]),
        (3, ARRAY[1, -3, NULL], ARRAY[true, false, NULL]),
        (4, ARRAY[NULL, NULL]::int4[], ARRAY[NULL, NULL]::bool[]),
        (5, ARRAY[]::int4[], ARRAY[]::bool[]),
        (6, NULL, NULL)
    ) AS t(id, n, b)
    """
    df = read_sql(
        postgres_url,
        query,
        return_type="pandas",
        protocol=protocol,
        partition_on="id",
        partition_num=2,
    ).sort_values("id")
    assert df["id"].tolist() == [1, 2, 3, 4, 5, 6]

    for column, element_type in [
        ("int2_array", int),
        ("int4_array", int),
        ("int8_array", int),
        ("float4_array", float),
        ("float8_array", float),
        ("numeric_array", float),
        ("bool_array", bool),
    ]:
        first = element_type(1)
        last = False if element_type is bool else element_type(-3)
        values = df[column].tolist()
        assert values == [
            [None, first, last],
            [first, None, last],
            [first, last, None],
            [None, None],
            [],
            None,
        ], column
        for array in values:
            if array is not None:
                assert type(array) is list
                assert all(v is None or type(v) is element_type for v in array), column


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_text_arrays_pandas_partitioned(postgres_url: str, protocol: str) -> None:
    df = read_sql(
        postgres_url,
        TEXT_ARRAY_QUERY,
        protocol=protocol,
        partition_on="id",
        partition_num=2,
    )
    df = df.sort_values("id").reset_index(drop=True)
    assert df["test_varchararray"].tolist() == TEXT_ARRAY_VALUES
    assert df["test_textarray"].tolist() == TEXT_ARRAY_VALUES


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_text_array_columns_pandas(postgres_url: str, protocol: str) -> None:
    query = "SELECT test_varchararray, test_textarray FROM test_types ORDER BY ctid"
    df = read_sql(postgres_url, query, protocol=protocol)
    values = [
        ["str1", "str2"],
        ["0123456789", "abcdefghijklmnopqrstuvwxyz", "!@#$%^&*()_-+=~`:;<>?/"],
        ["", "  "],
        ["👨‍🍳👨‍🍳👨‍🍳👨", "", None],
        None,
    ]
    assert df["test_varchararray"].tolist() == values
    assert df["test_textarray"].tolist() == values


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_postgres_json_arrays(
    postgres_url: str, protocol: str, return_type: str
) -> None:
    columns = "id, v AS json_array, v::jsonb[] AS jsonb_array"
    if protocol != "simple":
        columns += ", v[1] AS json_scalar, (v::jsonb[])[1] AS jsonb_scalar"
    query = "SELECT " + columns + r"""
    FROM (VALUES
        (1, ARRAY['{ "a": 1 }', NULL, 'null', '"null"', '"ünï,{x},\"q\",\\"', '[1, true]']::json[]),
        (2, ARRAY[]::json[]),
        (3, NULL::json[]),
        (4, ARRAY[NULL]::json[])
    ) AS t(id, v) ORDER BY id
    """
    expected = [
        ['{"a":1}', None, "null", '"null"', r'"ünï,{x},\"q\",\\"', "[1,true]"],
        [],
        None,
        [None],
    ]
    result = read_sql(postgres_url, query, protocol=protocol, return_type=return_type)
    for name in ("json", "jsonb"):
        array = result[f"{name}_array"]
        if return_type == "arrow":
            import pyarrow as pa

            assert array.type == pa.large_list(pa.string())
            assert array.to_pylist() == expected
        else:
            assert array.dtype == "object"
            assert array.tolist() == expected
        if protocol != "simple":
            scalar = result[f"{name}_scalar"][0]
            assert expected[0][0] == (scalar.as_py() if return_type == "arrow" else scalar)


# JSON operators used to break the query rewrites (#121).
@pytest.mark.parametrize("return_type", ["pandas", "arrow"])
def test_postgres_json_operators(postgres_url: str, return_type: str) -> None:
    query = (
        "SELECT test_int4, test_json -> 'items' ->> 'product' AS product, "
        "test_jsonb #>> '{items,qty}' AS qty FROM test_types "
        "WHERE test_jsonb @> '{\"customer\": \"John Doe\"}'"
    )
    for kwargs in [{}, {"partition_on": "test_int4", "partition_num": 2}]:
        df = read_sql(postgres_url, query, return_type=return_type, **kwargs)
        if return_type == "arrow":
            df = df.to_pandas()
        assert df["product"].tolist() == ["Beer"]
        assert df["qty"].tolist() == ["6"]
    assert list(get_meta(postgres_url, query).columns) == ["test_int4", "product", "qty"]


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_one_column_keeps_null_rows(postgres_url: str, protocol: str) -> None:
    def read(query: str, **kwargs) -> list:
        df = read_sql(postgres_url, query, protocol=protocol, **kwargs)
        table = read_sql(postgres_url, query, protocol=protocol, return_type="arrow", **kwargs)
        values = [None if pd.isna(v) else v for v in df.iloc[:, 0]]
        assert table.column(0).to_pylist() == values
        return values

    assert read("SELECT * FROM (VALUES (NULL), (1), (NULL), (2), (NULL)) AS t (x)") == [
        None, 1, None, 2, None
    ]
    assert read("SELECT NULL::int AS x") == [None]
    text = "SELECT * FROM (VALUES ('a'), (NULL), (E'\\n\\n\"\\n\\n'), (NULL)) AS t (x)"
    assert read(text) == ["a", None, '\n\n"\n\n', None]
    # more rows than one buffer of the parser or the connection holds
    many = read("SELECT CASE WHEN i % 3 = 0 THEN i END AS x FROM generate_series(1, 100000) AS i")
    assert many == [i if i % 3 == 0 else None for i in range(1, 100001)]


INTERVALS = [
    "1 year 2 mons 3 days 04:05:06.789",
    "-1 years -2 mons +3 days -04:05:06",
    "1 year 2 mons -3 days +04:05:06",
    "-3 days",
    "00:00:00",
    "-100:00:00.000001",
    None,
]
INTERVAL_QUERY = "SELECT * FROM (VALUES {}) AS t (id, i) ORDER BY id".format(
    ", ".join(
        f"({n}, {'NULL' if v is None else repr(v)}::interval)" for n, v in enumerate(INTERVALS)
    )
)


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_interval_pandas(postgres_url: str, protocol: str) -> None:
    # The text Postgres itself writes (#26).
    df = read_sql(postgres_url, INTERVAL_QUERY, protocol=protocol)
    expected = read_sql(postgres_url, f"SELECT id, i::text AS i FROM ({INTERVAL_QUERY}) AS q")
    assert_frame_equal(df, expected)
    assert [None if pd.isna(v) else v for v in df["i"]] == INTERVALS


@pytest.mark.parametrize("return_type", ["arrow", "arrow_stream"])
def test_postgres_interval_arrow(postgres_url: str, return_type: str) -> None:
    import pyarrow as pa

    table = read_sql(postgres_url, INTERVAL_QUERY, return_type=return_type)
    if return_type == "arrow_stream":
        table = table.read_all()
    assert table.schema.field("i").type == pa.month_day_nano_interval()
    got = table.column("i").to_pylist()
    assert got[0] == pa.MonthDayNano([14, 3, 14_706_789_000_000])
    assert got[1] == pa.MonthDayNano([-14, 3, -14_706_000_000_000])
    assert got[5] == pa.MonthDayNano([0, 0, -360_000_000_001_000])
    assert got[6] is None


@pytest.mark.parametrize("where", ["", " WHERE false"])
def test_postgres_interval_polars_explains_the_cast(postgres_url: str, where: str) -> None:
    query = f"SELECT * FROM (SELECT interval '1 day' AS i) AS t{where}"
    with pytest.raises(RuntimeError, match="polars has no type for calendar intervals"):
        read_sql(postgres_url, query, return_type="polars")
    df = read_sql(postgres_url, "SELECT (interval '1 day')::text AS i", return_type="polars")
    assert df["i"].to_list() == ["1 day"]


def test_postgres_interval_out_of_range(postgres_url: str) -> None:
    # Arrow's nanoseconds hold about 292 years of hours; pandas gets text, so it isn't affected.
    query = "SELECT interval '3000000 hours' AS i"
    with pytest.raises(RuntimeError, match="out of range for Arrow"):
        read_sql(postgres_url, query, return_type="arrow")
    assert read_sql(postgres_url, query)["i"].tolist() == ["3000000:00:00"]
