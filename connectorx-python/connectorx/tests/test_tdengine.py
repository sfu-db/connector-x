"""Tests of the TDengine source (taosAdapter REST) against scripts/tdengine.sql.

The `tdengine_url` fixture uses TDENGINE_URL or starts a tdengine/tdengine container.
"""

import json

import numpy as np
import pandas as pd
import pyarrow as pa
import pytest
from pandas.testing import assert_frame_equal

from .. import read_sql
from . import STR_DTYPE

ALLTYPES = "SELECT * FROM cx_test.alltypes"


def _to_pandas(result, return_type: str) -> pd.DataFrame:
    if return_type == "arrow_stream":
        result = result.read_all()
    if return_type == "pandas":
        return result
    return result.to_pandas()


@pytest.mark.parametrize("return_type", ["pandas", "arrow", "arrow_stream", "polars"])
@pytest.mark.parametrize("partition_on", [None, "id", "ts"])
def test_tdengine_partitioned_reads(
    tdengine_url: str, return_type: str, partition_on: str | None
) -> None:
    if return_type == "polars":
        pytest.importorskip("polars")
    result = read_sql(
        tdengine_url,
        "SELECT ts, id, vc FROM cx_test.alltypes",
        return_type=return_type,
        partition_on=partition_on,
        partition_num=2 if partition_on else None,
        batch_size=2,
    )
    df = _to_pandas(result, return_type).sort_values("id", ignore_index=True)
    assert df["id"].tolist() == [0, 1, 2]
    assert df["vc"].tolist()[:2] == ["abc", ""]
    assert pd.isna(df["vc"][2])
    assert df["ts"].tolist() == [
        pd.Timestamp("2024-01-01 00:00:00"),
        pd.Timestamp("2024-01-01 00:00:00.123456"),
        pd.Timestamp("2024-01-02 00:00:00"),
    ]


def test_tdengine_types_pandas(tdengine_url: str) -> None:
    df = read_sql(tdengine_url, f"{ALLTYPES} ORDER BY id")
    expected = pd.DataFrame(
        {
            "ts": pd.Series(
                [
                    "2024-01-01 00:00:00",
                    "2024-01-01 00:00:00.123456",
                    "2024-01-02 00:00:00",
                ],
                dtype="datetime64[ns]",
            ),
            "id": pd.Series([0, 1, 2], dtype="Int64"),
            "b": pd.Series([True, False, None], dtype="boolean"),
            "ti": pd.Series([-128, 127, None], dtype="Int64"),
            "si": pd.Series([-32768, 32767, None], dtype="Int64"),
            "i": pd.Series([-2147483648, 2147483647, None], dtype="Int64"),
            "bi": pd.Series(
                [-9223372036854775808, 9223372036854775807, None], dtype="Int64"
            ),
            "uti": pd.Series([0, 254, None], dtype="Int64"),
            "usi": pd.Series([0, 65534, None], dtype="Int64"),
            "ui": pd.Series([0, 4294967294, None], dtype="Int64"),
            "ubi": pd.Series([0, 18446744073709551614, None], dtype="UInt64"),
            "f": pd.Series([-1.5, 3.5, None], dtype="float64"),
            "d": pd.Series([-2.25, 1e300, None], dtype="float64"),
            "vc": pd.Series(["abc", "", None], dtype=STR_DTYPE),
            "nc": pd.Series(["nä", "数据", None], dtype=STR_DTYPE),
            "vb": pd.Series([b"\x01\x02\xff", b"", None], dtype="object"),
            "g": pd.Series(
                [
                    bytes.fromhex("0101000000000000000000f03f0000000000000040"),
                    bytes.fromhex("0101000000000000000000f8bf0000000000000000"),
                    None,
                ],
                dtype="object",
            ),
            "dec": pd.Series([-12345.6789, 99999999999999.9999, None], dtype="float64"),
        }
    )
    assert_frame_equal(df, expected, check_names=True)


def test_tdengine_types_arrow(tdengine_url: str) -> None:
    table = read_sql(tdengine_url, f"{ALLTYPES} ORDER BY id", return_type="arrow")
    assert table.schema.types == [
        pa.timestamp("ns"),
        pa.int32(),
        pa.bool_(),
        pa.int8(),
        pa.int16(),
        pa.int32(),
        pa.int64(),
        pa.uint8(),
        pa.uint16(),
        pa.uint32(),
        pa.uint64(),
        pa.float32(),
        pa.float64(),
        pa.string(),
        pa.string(),
        pa.large_binary(),
        pa.large_binary(),
        pa.decimal128(38, 10),
    ]
    assert table.column("ubi").to_pylist() == [0, 18446744073709551614, None]
    assert [
        str(v) if v is not None else None for v in table.column("dec").to_pylist()
    ] == [
        "-12345.6789000000",
        "99999999999999.9999000000",
        None,
    ]


def test_tdengine_supertable_ns_and_json_tag(tdengine_url: str) -> None:
    df = read_sql(
        tdengine_url, "SELECT ts, v, info, tbname FROM cx_test_ns.meters ORDER BY ts"
    )
    assert df["ts"].astype("int64").tolist() == [
        1704067200000000001,
        1704067200000000002,
        1704067200000000003,
    ]
    assert json.loads(df["info"][0]) == {"k": 1, "s": "x"}
    assert pd.isna(df["info"][2])
    assert df["tbname"].tolist() == ["m1", "m1", "m2"]
    assert np.isnan(df["v"][2])


def test_tdengine_database_in_url(tdengine_url: str) -> None:
    df = read_sql(
        f"{tdengine_url.rstrip('/')}/cx_test", "SELECT id FROM alltypes ORDER BY id"
    )
    assert df["id"].tolist() == [0, 1, 2]


def test_tdengine_partition_on_text_is_rejected(tdengine_url: str) -> None:
    with pytest.raises(
        RuntimeError, match="cannot partition on column vc of type VARCHAR"
    ):
        read_sql(tdengine_url, ALLTYPES, partition_on="vc", partition_num=2)


def test_tdengine_server_error(tdengine_url: str) -> None:
    with pytest.raises(RuntimeError, match="TDengine error"):
        read_sql(tdengine_url, "SELECT * FROM cx_test.nosuch")
