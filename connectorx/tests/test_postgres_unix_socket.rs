//! Reading from a Postgres server that listens only on a Unix socket (#820).
//!
//! The test starts a throwaway cluster with `initdb` and `pg_ctl` from `PG_BIN_DIR`, the `PATH`
//! or `/usr/lib/postgresql/*/bin`, and skips when there are none: a container's socket can't be
//! reached from the host on every platform.
#![cfg(all(unix, feature = "src_postgres", feature = "dst_arrow"))]

use arrow::array::{Array, Int32Array};
use arrow::record_batch::RecordBatch;
use connectorx::partition::{partition, PartitionQuery};
use connectorx::prelude::*;
use connectorx::sql::CXQuery;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PORT: u16 = 54329;
const USER: &str = "cx user";
const PASSWORD: &str = "p@ss&word";

/// A cluster in a temporary directory, stopped and removed on drop.
struct Cluster {
    dir: PathBuf,
    pg_ctl: PathBuf,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = Command::new(&self.pg_ctl)
            .args(["stop", "-m", "immediate", "-D"])
            .arg(self.dir.join("data"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn find_bin_dir() -> Option<PathBuf> {
    let has_tools = |dir: &Path| dir.join("initdb").is_file() && dir.join("pg_ctl").is_file();
    if let Some(dir) = std::env::var_os("PG_BIN_DIR") {
        return Some(PathBuf::from(dir)).filter(|dir| has_tools(dir));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut candidates: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if let Ok(entries) = std::fs::read_dir("/usr/lib/postgresql") {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path().join("bin")).collect();
        versions.sort();
        candidates.extend(versions.into_iter().rev());
    }
    candidates.into_iter().find(|dir| has_tools(dir))
}

/// Start a cluster listening only on a socket in a fresh directory, with a table `t` of ten rows.
/// It requires a password (SCRAM), so a read that succeeds used the one in the URL.
fn start_cluster() -> Option<Cluster> {
    let Some(bin) = find_bin_dir() else {
        eprintln!("Skipping Unix-socket test: no initdb/pg_ctl (set PG_BIN_DIR).");
        return None;
    };
    // A socket path may hold only ~100 bytes, so prefer a short base directory.
    let base = [std::env::temp_dir(), PathBuf::from("/tmp")]
        .into_iter()
        .min_by_key(|p| p.as_os_str().len())
        .unwrap();
    let dir = base.join(format!("cx-sock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cluster = Cluster {
        dir: dir.clone(),
        pg_ctl: bin.join("pg_ctl"),
    };
    let data = dir.join("data");
    let pwfile = dir.join("pw");
    std::fs::write(&pwfile, PASSWORD).unwrap();

    let initdb = Command::new(bin.join("initdb"))
        .arg("-D")
        .arg(&data)
        .args([
            "-U",
            USER,
            "--auth=scram-sha-256",
            "--no-sync",
            "-E",
            "UTF8",
        ])
        .arg(format!("--pwfile={}", pwfile.display()))
        .output()
        .unwrap();
    if !initdb.status.success() {
        eprintln!(
            "Skipping Unix-socket test: initdb failed: {}",
            String::from_utf8_lossy(&initdb.stderr)
        );
        return None;
    }
    let conf = format!(
        "listen_addresses = ''\nunix_socket_directories = '{}'\nport = {PORT}\n",
        dir.display()
    );
    let mut existing = std::fs::read_to_string(data.join("postgresql.conf")).unwrap();
    existing.push_str(&conf);
    std::fs::write(data.join("postgresql.conf"), existing).unwrap();

    let started = Command::new(&cluster.pg_ctl)
        .args(["start", "-w", "-D"])
        .arg(&data)
        .arg("-l")
        .arg(dir.join("log"))
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(
        started.success(),
        "pg_ctl start failed: {}",
        std::fs::read_to_string(dir.join("log")).unwrap_or_default()
    );

    let mut client = postgres::Config::new()
        .host_path(&dir)
        .port(PORT)
        .user(USER)
        .password(PASSWORD)
        .dbname("postgres")
        .connect(postgres::NoTls)
        .unwrap();
    client
        .batch_execute(
            "CREATE TABLE t (id int4 NOT NULL, name text);
             INSERT INTO t SELECT i, 'row ' || i FROM generate_series(1, 10) AS i;",
        )
        .unwrap();
    Some(cluster)
}

/// Percent-encode everything but unreserved characters.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The ids read, sorted.
fn ids(batches: &[RecordBatch]) -> Vec<i32> {
    let mut ids: Vec<i32> = batches
        .iter()
        .flat_map(|b| {
            let col = b.column(0).as_any().downcast_ref::<Int32Array>().unwrap();
            (0..col.len()).map(|i| col.value(i)).collect::<Vec<_>>()
        })
        .collect();
    ids.sort();
    ids
}

#[test]
fn reads_over_a_unix_socket() {
    let _ = env_logger::builder().is_test(true).try_init();
    let Some(cluster) = start_cluster() else {
        return;
    };
    let dir = cluster.dir.display().to_string();
    let user = encode(USER);
    let password = encode(PASSWORD);
    let encoded_dir = encode(&dir);
    let expected: Vec<i32> = (1..=10).collect();

    // Both forms libpq accepts, the second also asking for TLS, which a socket ignores.
    let urls = [
        format!("postgresql://{user}:{password}@/postgres?host={dir}&port={PORT}"),
        format!("postgresql://{user}:{password}@:{PORT}/postgres?host={dir}&sslmode=require"),
        format!("postgresql://{user}:{password}@{encoded_dir}:{PORT}/postgres"),
    ];
    for url in &urls {
        for protocol in ["binary", "csv", "cursor", "simple"] {
            let source_conn = parse_source(url, Some(protocol)).unwrap();
            let destination = get_arrow(
                &source_conn,
                None,
                &[CXQuery::naked("SELECT id, name FROM t")],
                None,
            )
            .unwrap_or_else(|e| panic!("{url} {protocol}: {e}"));
            assert_eq!(
                ids(&destination.arrow().unwrap()),
                expected,
                "{url} {protocol}"
            );
        }

        // Partitioned: the range query, the row count and the shared snapshot connect too.
        let source_conn = parse_source(url, None).unwrap();
        let origin = "SELECT id, name FROM t";
        let queries = partition(
            &PartitionQuery::new(origin, "id", None, None, 3),
            &source_conn,
        )
        .unwrap_or_else(|e| panic!("{url} partition: {e}"));
        assert_eq!(queries.len(), 3);
        let destination = get_arrow(&source_conn, Some(origin.to_string()), &queries, None)
            .unwrap_or_else(|e| panic!("{url} partitioned: {e}"));
        assert_eq!(ids(&destination.arrow().unwrap()), expected, "{url}");
    }
}
