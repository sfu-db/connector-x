import polars as pl

from .. import read_sql


def test_polars_keeps_all_partitions(sqlite_db: str) -> None:
    queries = [f"SELECT test_int FROM test_table WHERE test_int = {i}" for i in range(4)]
    df = read_sql(sqlite_db, queries, return_type="polars")
    assert sorted(df["test_int"].to_list()) == [0, 1, 2, 3]


def test_polars(postgres_url: str) -> None:
    query = "SELECT * FROM test_table"
    df = read_sql(
        postgres_url,
        query,
        partition_on="test_int",
        partition_range=(0, 2000),
        partition_num=3,
        return_type="polars",
    )

    expected = pl.DataFrame(
        {
            "test_int": [0, 1, 2, 3, 4, 1314],
            "test_nullint": [5, 3, None, 7, 9, 2],
            "test_str": ["a", "str1", "str2", "b", "c", None],
            "test_float": [3.1, None, 2.2, 3, 7.8, -10],
            "test_bool": [None, True, False, False, None, True],
        },
    )

    df = df.sort('test_int')
    assert df.equals(expected, null_equal=True)


def test_polars_date_array(postgres_url: str) -> None:
    """A Postgres `date[]` column becomes a list of dates (#547)."""
    import datetime

    import pytest

    query = (
        "SELECT * FROM (VALUES"
        " (1, ARRAY['2024-02-29', '1970-01-01', NULL]::date[]),"
        " (2, ARRAY[]::date[]),"
        " (3, NULL::date[])) AS t(id, d) ORDER BY id"
    )
    for protocol in ["binary", "csv", "cursor"]:
        df = read_sql(postgres_url, query, return_type="polars", protocol=protocol)
        assert df.schema["d"] == pl.List(pl.Date), protocol
        assert df["d"].to_list() == [
            [datetime.date(2024, 2, 29), datetime.date(1970, 1, 1), None],
            [],
            None,
        ], protocol
    # pandas output doesn't support Postgres arrays: a clear error, not a panic.
    with pytest.raises(RuntimeError, match="DateArray"):
        read_sql(postgres_url, query, return_type="pandas")
