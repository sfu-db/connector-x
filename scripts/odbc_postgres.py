"""Run a test command against a fresh, loopback-only PostgreSQL ODBC fixture."""

import os
import secrets
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import quote


def main(command: list[str]) -> int:
    if not command:
        raise SystemExit("usage: python3 scripts/odbc_postgres.py COMMAND [ARG ...]")

    driver = os.environ.get("POSTGRES_ODBC_DRIVER", "PostgreSQL Unicode")
    password = secrets.token_hex(24)
    container = subprocess.check_output(
        [
            "docker",
            "run",
            "--rm",
            "-d",
            "-e",
            "POSTGRES_PASSWORD",
            "-e",
            "POSTGRES_DB=fixture",
            "-p",
            "127.0.0.1::5432",
            "postgres:16",
        ],
        env={**os.environ, "POSTGRES_PASSWORD": password},
        text=True,
    ).strip()
    try:
        for _ in range(60):
            if (
                subprocess.run(
                    [
                        "docker",
                        "exec",
                        container,
                        "pg_isready",
                        "-q",
                        "-h",
                        "127.0.0.1",
                        "-U",
                        "postgres",
                        "-d",
                        "fixture",
                    ]
                ).returncode
                == 0
            ):
                break
            time.sleep(1)
        else:
            raise RuntimeError("PostgreSQL fixture failed to start")

        with Path(__file__).with_suffix(".sql").open("rb") as seed:
            subprocess.run(
                [
                    "docker",
                    "exec",
                    "-i",
                    container,
                    "psql",
                    "-X",
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-U",
                    "postgres",
                    "-d",
                    "fixture",
                ],
                stdin=seed,
                check=True,
            )
        endpoint = subprocess.check_output(
            ["docker", "port", container, "5432/tcp"], text=True
        ).strip()
        host, port = endpoint.rsplit(":", 1)
        if host != "127.0.0.1" or not port.isdecimal():
            raise RuntimeError("expected a loopback-only PostgreSQL port")
        url = f"odbc://postgres:{password}@{endpoint}/fixture?driver={quote(driver, safe='')}"
        conn = (
            "Driver={" + driver.replace("}", "}}") + "};"
            f"Server={host};Port={port};Database=fixture;UID=postgres;PWD={password};"
        )
        env = {
            **os.environ,
            "CONNECTORX_ODBC_TESTCONTAINER": "1",
            "ODBC_URL": url,
            "ODBC_CONN": conn,
        }
        return subprocess.run(command, env=env).returncode
    finally:
        subprocess.run(["docker", "stop", "-t", "5", container], check=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
