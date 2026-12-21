from .. import partition_sql, read_sql


def test_partition_sql(postgres_url: str) -> None:
    query = "SELECT * FROM test_table"
    queires = partition_sql(
        postgres_url, query, partition_on="test_int", partition_num=2
    )
    assert len(queires) == 2


def _row_counts(postgres_url: str, queries: list[str]) -> list[int]:
    return [len(read_sql(postgres_url, q, return_type="arrow")) for q in queries]


def test_partition_sql_balances_skewed_key_from_pg_stats(postgres_url: str) -> None:
    # 1000 ids from 1 to 1000 and 100 rows at 1000000. Equal-width ranges would put all 1000
    # into the first of four partitions; ranges from the column's statistics split them evenly.
    queries = partition_sql(
        postgres_url,
        "SELECT * FROM test_partition_skew",
        partition_on="id",
        partition_num=4,
    )
    counts = _row_counts(postgres_url, queries)
    assert sum(counts) == 1100
    assert max(counts) <= 2 * 1100 / 4, counts


def test_partition_sql_equal_width_without_stats(postgres_url: str) -> None:
    # A computed column has no statistics, so the ranges stay equal-width.
    queries = partition_sql(
        postgres_url,
        "SELECT id + 0 AS k FROM test_partition_skew",
        partition_on="k",
        partition_num=4,
    )
    assert _row_counts(postgres_url, queries) == [1000, 0, 0, 100]


def test_partition_sql_ctid(postgres_url: str) -> None:
    queries = partition_sql(
        postgres_url,
        "SELECT * FROM test_partition_skew",
        partition_on="ctid",
        partition_num=3,
    )
    assert len(queries) == 3
    assert all("ctid" in q for q in queries)
    counts = _row_counts(postgres_url, queries)
    assert sum(counts) == 1100
    assert min(counts) > 0, counts
