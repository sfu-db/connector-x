import pytest

import connectorx as cx


@pytest.mark.parametrize(
    "queries",
    [
        "SET application_name = 'cx_setup'",
        ["SET application_name = 'first'", "SET application_name = 'cx_setup'"],
    ],
)
def test_read_sql_pandas_runs_pre_execution_queries(postgres_url, queries) -> None:
    frame = cx.read_sql_pandas(
        "SELECT current_setting('application_name') AS name",
        postgres_url,
        pre_execution_queries=queries,
    )
    assert frame["name"].tolist() == ["cx_setup"]
