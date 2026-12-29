import os

import pandas as pd
import pytest
from pandas.testing import assert_frame_equal

from .. import read_sql, rewrite_conn

# Vertica 25.2+ speaks the PostgreSQL protocol (#137). Set VERTICA_URL, e.g.
# vertica://dbadmin@localhost:5433/main, to run the tests that need a server.
needs_vertica = pytest.mark.skipif(
    not os.environ.get("VERTICA_URL"),
    reason="Do not test Vertica unless `VERTICA_URL` is set",
)

QUERY = """
SELECT * FROM (
    SELECT 1 AS id, 'a'::VARCHAR AS s, 1.5::FLOAT AS f, true AS b
    UNION ALL SELECT 2, NULL, NULL, NULL
    UNION ALL SELECT 3, 'c', -2.25, false
) AS t
"""


@pytest.mark.parametrize(
    "conn", ["vertica://u:p@h:5433/db", "vertica+vertica_python://u:p@h:5433/db"]
)
def test_vertica_defaults_to_the_simple_protocol(conn: str) -> None:
    assert rewrite_conn(conn) == (conn, "simple")
    assert rewrite_conn(conn, "binary") == (conn, "binary")


@needs_vertica
@pytest.mark.parametrize("partition", [False, True])
def test_vertica_read_sql(partition: bool) -> None:
    kwargs = dict(partition_on="id", partition_num=2) if partition else {}
    df = read_sql(os.environ["VERTICA_URL"], QUERY, **kwargs)
    df = df.sort_values("id", ignore_index=True)
    expected = pd.DataFrame(
        {
            "id": pd.Series([1, 2, 3], dtype="Int64"),
            "s": pd.Series(["a", None, "c"], dtype="object"),
            "f": pd.Series([1.5, None, -2.25], dtype="float64"),
            "b": pd.Series([True, None, False], dtype="boolean"),
        }
    )
    assert_frame_equal(df, expected)


@needs_vertica
def test_vertica_rejects_other_protocols() -> None:
    with pytest.raises(RuntimeError, match='Protocol "binary" is not supported for Vertica'):
        read_sql(os.environ["VERTICA_URL"], QUERY, protocol="binary")
