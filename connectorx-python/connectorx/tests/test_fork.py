"""read_sql in processes forked after the parent used ConnectorX (#123, #814).

A forked child inherits ConnectorX's thread pools without their threads. Before the pools were
rebuilt per process, any read in such a child waited for them forever.
"""

import multiprocessing as mp
import sqlite3
import sys
import warnings
from pathlib import Path

import pytest

from .. import read_sql

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="fork is not available on Windows"
)


@pytest.fixture(scope="module")
def sqlite_url(tmp_path_factory: pytest.TempPathFactory) -> str:
    db = tmp_path_factory.mktemp("fork") / "t.db"
    conn = sqlite3.connect(db)
    conn.execute("CREATE TABLE t (id INTEGER, v TEXT)")
    conn.executemany("INSERT INTO t VALUES (?, ?)", [(i, str(i)) for i in range(1000)])
    conn.commit()
    conn.close()
    return "sqlite://" + str(Path(db))


def _read(args: tuple[str, str, int]) -> int:
    url, return_type, partitions = args
    kwargs = {"partition_on": "id", "partition_num": partitions} if partitions > 1 else {}
    return len(read_sql(url, "SELECT * FROM t", return_type=return_type, **kwargs))


# Not "polars": Polars' own thread pool doesn't survive a fork either, with or without
# ConnectorX, and Polars recommends the "spawn" start method.
@pytest.mark.parametrize("return_type", ["arrow", "pandas"])
@pytest.mark.parametrize("partitions", [1, 2])
def test_read_sql_in_forked_children(
    sqlite_url: str, return_type: str, partitions: int
) -> None:
    args = (sqlite_url, return_type, partitions)
    assert _read(args) == 1000  # starts ConnectorX's pools in the parent
    with warnings.catch_warnings():
        # Python 3.12+ warns that forking a multi-threaded process may deadlock: the very
        # case this test checks ConnectorX handles.
        warnings.simplefilter("ignore", DeprecationWarning)
        with mp.get_context("fork").Pool(2) as pool:
            result = pool.map_async(_read, [args] * 4)
            assert result.get(timeout=60) == [1000] * 4
