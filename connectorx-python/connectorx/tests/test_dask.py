import os

import pandas as pd
import pytest
from pandas.testing import assert_frame_equal

from .. import read_sql
from . import STR_DTYPE

@pytest.mark.skipif(
    not os.environ.get("TEST_DASK"), reason="Test dask only when `TEST_DASK` is set"
)
def test_dask(postgres_url: str) -> None:
    import dask

    query = "SELECT * FROM test_table"
    # dask >= 2023.7 turns object string columns into string[pyarrow] in
    # from_pandas; keep the frame connectorx produced so the check is on it.
    with dask.config.set({"dataframe.convert-string": False}):
        df = read_sql(
            postgres_url,
            query,
            partition_on="test_int",
            partition_range=(0, 2000),
            partition_num=3,
            return_type="dask",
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
    df = df.compute()
    df.sort_values(by="test_int", inplace=True, ignore_index=True)
    assert_frame_equal(df, expected, check_names=True)
