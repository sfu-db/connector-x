"""Query parameters (#208), against every database that can run in a container."""

from __future__ import annotations

from decimal import Decimal

import pytest

from .. import get_meta, partition_sql, read_sql, read_sql_pandas

HOSTILE = [
    "it's",
    "\\",
    "\\'",
    "' OR 1=1 --",
    "\\' OR 1=1 --",
    "x'; DROP TABLE test_table; --",
    "~^|#\\'\"`]\n\t$1 ? /* */",
    "añb \U0001f600 'ü'",
    "'" * 5000,
]

# fixture, placeholder of the n-th parameter, what follows a SELECT without a table
DATABASES = {
    "postgres": ("postgres_url", "${}", ""),
    "mysql": ("mysql_url", "?", ""),
    "mssql": ("mssql_url", "?", ""),
    "sqlite": ("sqlite_db", "?", ""),
    "oracle": ("oracle_url", "?", " FROM dual"),
    "trino": ("trino_url", "?", ""),
    "clickhouse": ("clickhouse_url", "?", ""),
}


@pytest.fixture(params=DATABASES)
def database(request) -> tuple[str, str, str, str]:
    fixture, placeholder, suffix = DATABASES[request.param]
    return request.param, request.getfixturevalue(fixture), placeholder, suffix


def rows(table) -> list[tuple]:
    return list(zip(*(column.to_pylist() for column in table.columns)))


@pytest.mark.parametrize("value", HOSTILE, ids=range(len(HOSTILE)))
def test_text_arrives_unchanged(database, value: str) -> None:
    name, url, placeholder, suffix = database
    if name == "oracle" and len(value) > 4000:
        pytest.skip("Oracle has no string literals over 4000 bytes")
    p = placeholder.format(1)
    cast = f"CAST({p} AS CHAR(5000))" if name == "mysql" else p
    if name == "postgres":
        cast = f"{p}::text"
    table = read_sql(url, f"SELECT {cast} AS v{suffix}", params=[value], return_type="arrow")
    assert rows(table) == [(value,)]


def test_where_and_other_types(database) -> None:
    name, url, placeholder, suffix = database
    p = [placeholder.format(n) for n in range(1, 6)]
    query = (
        f"SELECT 7 AS v{suffix}"
        f"{' WHERE' if name != 'mysql' else ' FROM (SELECT 1 AS o) AS t WHERE'}"
        f" 5 > {p[0]} AND 2.5 = {p[1]} AND 'it''s' = {p[2]} AND 1-{p[3]} = 3"
        f" AND COALESCE({p[4]}, 1) = 1"
    )
    params = [4, 2.5, "it's", -2, None]
    assert rows(read_sql(url, query, params=params, return_type="arrow")) == [(7,)]
    for n, other in [(0, 5), (1, 2.25), (2, "it"), (3, 2)]:
        changed = [other if i == n else v for i, v in enumerate(params)]
        assert rows(read_sql(url, query, params=changed, return_type="arrow")) == []


@pytest.mark.parametrize("protocol", ["binary", "csv", "cursor", "simple"])
def test_postgres_protocols(postgres_url: str, protocol: str) -> None:
    df = read_sql(
        postgres_url,
        "SELECT test_int FROM test_table WHERE test_str = $1 OR (test_int = $2 AND $3) ORDER BY 1",
        params=["str1", 1314, True],
        protocol=protocol,
    )
    assert df["test_int"].tolist() == [1, 1314]


@pytest.mark.parametrize("return_type", ["arrow", "arrow_stream", "polars", "pandas"])
def test_partitioned(postgres_url: str, return_type: str) -> None:
    query = "SELECT test_int FROM test_table WHERE test_int < $1"
    result = read_sql(
        postgres_url,
        query,
        params=[1000],
        partition_on="test_int",
        partition_num=3,
        return_type=return_type,
    )
    if return_type == "arrow_stream":
        result = result.read_all()
    column = result["test_int"]
    values = column.to_pylist() if "arrow" in return_type else column.to_list()
    assert sorted(values) == [0, 1, 2, 3, 4]


def test_other_entry_points(postgres_url: str) -> None:
    query = "SELECT test_int FROM test_table WHERE test_int < $1"
    queries = partition_sql(postgres_url, query, "test_int", 2, params=[3])
    assert len(queries) == 2 and all("$1" not in q for q in queries)
    assert sorted(read_sql(postgres_url, queries)["test_int"]) == [0, 1, 2]
    assert list(get_meta(postgres_url, query, params=[3]).columns) == ["test_int"]
    assert sorted(read_sql_pandas(query, postgres_url, params=(3,))["test_int"]) == [0, 1, 2]
    # each query of a list gets all the params
    both = [f"{query} AND test_int > $2", f"{query} AND test_int = $2"]
    assert sorted(read_sql(postgres_url, both, params=[3, 1])["test_int"]) == [1, 2]


# No database is needed: these fail before connecting.
URL = "postgresql://u:p@localhost:1/db"


@pytest.mark.parametrize(
    "url, query, params, error, message",
    [
        (URL, "SELECT $1, $2", [1], ValueError, "only 1 given"),
        (URL, "SELECT $1", [1, 2], ValueError, "parameter 2 is not used"),
        (URL, "SELECT ?", [1], ValueError, "written `\\$1`"),
        (URL, "SELECT $1", [], ValueError, "only 0 given"),
        (URL, "SELECT $1", "a", TypeError, "list or tuple"),
        (URL, "SELECT $1", {"a": 1}, TypeError, "list or tuple"),
        (URL, "SELECT $1", [2**63], ValueError, "64 bits"),
        (URL, "SELECT $1", [float("nan")], ValueError, "cannot be a query parameter"),
        (URL, "SELECT $1", ["a\0"], ValueError, "NUL"),
        (URL, "SELECT $1", [Decimal("1.5")], TypeError, "not Decimal"),
        (URL, "SELECT $1", [b"a"], TypeError, "not bytes"),
        ("duckdb:///tmp/a.db", "SELECT ?", [1], ValueError, "not supported"),
        ({"db": URL}, "SELECT $1", [1], ValueError, "does not support params"),
    ],
)
def test_invalid_params(url, query: str, params, error: type, message: str) -> None:
    with pytest.raises(error, match=message):
        read_sql(url, query, params=params)
