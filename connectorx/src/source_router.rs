use crate::constants::CONNECTORX_PROTOCOL;
use crate::errors::{ConnectorXError, ConnectorXOutError, Result};
use crate::source_options::SourceOptions;
use crate::utils::remove_query_params;
use anyhow::anyhow;
use fehler::{throw, throws};
#[cfg(feature = "src_redshift")]
use redshift_iam::redshift_to_postgres;
use std::convert::TryFrom;
use std::str::FromStr;
use url::Url;

/// Database kind, derived from the connection string scheme.
#[derive(Debug, Clone)]
pub enum SourceType {
    /// `postgres://`, `postgresql://`, `redshift-iam://` or `vertica://`.
    Postgres,
    /// `sqlite://`.
    SQLite,
    /// `mysql://`.
    MySQL,
    /// `mssql://` (SQL Server).
    MsSQL,
    /// `oracle://`.
    Oracle,
    /// `bigquery://`.
    BigQuery,
    /// `duckdb://`.
    DuckDB,
    /// `trino://`.
    Trino,
    /// `clickhouse://`.
    ClickHouse,
    /// `taos://`, `taosws://` or `taoswss://` (TDengine through taosAdapter).
    TDengine,
    /// `odbc://` or a raw driver-manager connection string.
    #[cfg(feature = "src_odbc")]
    Odbc,
    /// Any other scheme.
    Unknown,
}

/// Parsed connection string.
#[derive(Debug, Clone)]
pub struct SourceConn {
    /// Database kind.
    pub ty: SourceType,
    /// Connection URL without the `cxprotocol` parameter.
    pub conn: Url,
    /// ConnectorX protocol to use, `binary` by default.
    pub proto: String,
}

// Keep exhaustive matches on SourceType working in builds without ODBC.
fn odbc_source_type() -> Result<SourceType> {
    #[cfg(feature = "src_odbc")]
    {
        Ok(SourceType::Odbc)
    }
    #[cfg(not(feature = "src_odbc"))]
    {
        Err(anyhow!(
            "Source Odbc not supported. Build with `src_odbc` in Rust or `odbc` in Python."
        )
        .into())
    }
}

/// Whether `conn` is a connection string for an ODBC driver manager rather than a URL.
pub(crate) fn is_raw_conn_string(conn: &str) -> bool {
    conn.trim_start().split_once('=').is_some_and(|(key, _)| {
        ["driver", "dsn", "filedsn", "database"]
            .iter()
            .any(|prefix| key.eq_ignore_ascii_case(prefix))
    })
}

/// Reject input the URL parser would silently change before we see the attributes.
pub(crate) fn validate_odbc_url(conn: &str) -> Result<()> {
    if conn.starts_with(' ') || conn.ends_with(' ') || conn.bytes().any(|b| b.is_ascii_control()) {
        return Err(anyhow!(
            "ODBC URLs cannot contain control characters or surrounding spaces. Percent-encode attribute values"
        )
        .into());
    }
    // Inspect the original path. URL parsing removes dot segments, which can
    // silently change the file selected by the driver.
    let (_, rest) = conn
        .split_once(':')
        .ok_or_else(|| anyhow!("expected an ODBC URL"))?;
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let path = match rest.strip_prefix("//") {
        Some(authority) => authority.split_once('/').map_or("", |(_, p)| p),
        None if rest.is_empty() || rest.starts_with('/') => rest,
        None => return Err(anyhow!("expected a slash before the ODBC database name").into()),
    };
    if path.split('/').any(|segment| {
        [".", "..", "%2e", ".%2e", "%2e.", "%2e%2e"]
            .iter()
            .any(|s| segment.eq_ignore_ascii_case(s))
    }) {
        return Err(anyhow!(
            "ambiguous ODBC database path. Pass the path as a Database query parameter"
        )
        .into());
    }
    Ok(())
}

impl FromStr for SourceConn {
    type Err = ConnectorXError;

    fn from_str(conn: &str) -> Result<SourceConn> {
        if is_raw_conn_string(conn) {
            let ty = odbc_source_type()?;
            let mut url = Url::parse("odbc:///").expect("valid ODBC URL");
            url.query_pairs_mut().append_pair("odbc_connect", conn);
            return Ok(SourceConn::new(ty, url, "binary".to_string()));
        }
        let conn = protect_sqlite_dot_segments(conn);
        let conn = lift_postgres_empty_host(&conn);
        let old_url = Url::parse(&conn).map_err(|e| anyhow!("parse error: {}", e))?;

        // Ignore SQLAlchemy engine suffixes such as "+pymssql".
        let scheme = old_url.scheme().split('+').next().unwrap_or_default();
        let mut protocols = old_url.query_pairs().filter(|(key, _)| {
            if scheme == "odbc" {
                key.eq_ignore_ascii_case(CONNECTORX_PROTOCOL)
            } else {
                key == CONNECTORX_PROTOCOL
            }
        });
        let (key, proto) = match protocols.next() {
            Some((key, value)) => (key, value.into_owned()),
            None => {
                let default = if scheme == "vertica" {
                    VERTICA_PROTOCOL
                } else {
                    "binary"
                };
                (CONNECTORX_PROTOCOL.into(), default.to_owned())
            }
        };
        // Reject duplicates before removing the protocol from the driver URL.
        if scheme == "odbc" && protocols.next().is_some() {
            return Err(anyhow!("duplicate ODBC URL query parameter: cxprotocol").into());
        }
        let url = remove_query_params(&old_url, &[&key]);

        match scheme {
            "postgres" | "postgresql" => Ok(SourceConn::new(SourceType::Postgres, url, proto)),
            #[cfg(feature = "src_redshift")]
            "redshift-iam" => Ok(SourceConn::new(
                SourceType::Postgres,
                redshift_to_postgres(url),
                "cursor".to_string(),
            )),
            "vertica" => {
                check_vertica_protocol(&proto)?;
                Ok(SourceConn::new(
                    SourceType::Postgres,
                    vertica_to_postgres(url)?,
                    proto,
                ))
            }
            "sqlite" => Ok(SourceConn::new(SourceType::SQLite, url, proto)),
            "odbc" => {
                let ty = odbc_source_type()?;
                validate_odbc_url(&conn)?;
                Ok(SourceConn::new(ty, url, proto))
            }
            "mysql" => Ok(SourceConn::new(SourceType::MySQL, url, proto)),
            "mssql" => Ok(SourceConn::new(SourceType::MsSQL, url, proto)),
            "oracle" => Ok(SourceConn::new(SourceType::Oracle, url, proto)),
            "bigquery" => Ok(SourceConn::new(SourceType::BigQuery, url, proto)),
            "duckdb" => Ok(SourceConn::new(SourceType::DuckDB, url, proto)),
            "trino" => Ok(SourceConn::new(SourceType::Trino, url, proto)),
            "clickhouse" => Ok(SourceConn::new(SourceType::ClickHouse, url, proto)),
            "taos" | "taosws" | "taoswss" => Ok(SourceConn::new(SourceType::TDengine, url, proto)),
            _ => Ok(SourceConn::new(SourceType::Unknown, url, proto)),
        }
    }
}

impl TryFrom<&str> for SourceConn {
    type Error = ConnectorXError;

    fn try_from(conn: &str) -> Result<SourceConn> {
        conn.parse()
    }
}

impl SourceConn {
    /// Check the effective protocol and options before any range lookup or read.
    #[throws(ConnectorXOutError)]
    pub(crate) fn check_options(&self, options: &SourceOptions) {
        options.check_source_type(&self.ty)?;
        #[cfg(feature = "src_odbc")]
        if matches!(self.ty, SourceType::Odbc) {
            check_odbc_protocol(&self.proto)?;
        }
    }

    /// Create a connection from its parts.
    pub fn new(ty: SourceType, conn: Url, proto: String) -> Self {
        Self { ty, conn, proto }
    }
    /// Override the protocol.
    pub fn set_protocol(&mut self, protocol: &str) {
        self.proto = protocol.to_string();
    }
}

#[cfg(feature = "src_odbc")]
#[throws(ConnectorXOutError)]
pub(crate) fn check_odbc_protocol(protocol: &str) {
    if protocol != "binary" {
        throw!(ConnectorXOutError::protocol_not_supported(
            protocol,
            SourceType::Odbc,
            &["binary"],
        ));
    }
}

/// Parse a connection string, overriding the protocol when `protocol` is given.
#[throws(ConnectorXError)]
pub fn parse_source(conn: &str, protocol: Option<&str>) -> SourceConn {
    let mut source_conn = SourceConn::try_from(conn)?;
    if let Some(p) = protocol {
        if is_vertica(conn) {
            check_vertica_protocol(p)?;
        }
        source_conn.set_protocol(p)
    }
    source_conn
}

/// The only protocol Vertica can serve. Vertica speaks the PostgreSQL wire protocol (25.2+), but
/// has no `COPY ... TO STDOUT` (needed by `binary` and `csv`), and in binary results it sends
/// NUMERIC as text and DATE as an 8-byte Julian day, which `cursor` cannot decode. The text
/// results that `simple` reads are standard.
const VERTICA_PROTOCOL: &str = "simple";

fn is_vertica(conn: &str) -> bool {
    conn.split(':').next().and_then(|s| s.split('+').next()) == Some("vertica")
}

#[throws(ConnectorXError)]
fn check_vertica_protocol(protocol: &str) {
    if protocol != VERTICA_PROTOCOL {
        throw!(anyhow!(
            "Protocol {protocol:?} is not supported for Vertica; supported protocols: {VERTICA_PROTOCOL}."
        ));
    }
}

/// Vertica is read through the Postgres source: `vertica://` becomes `postgresql://`.
#[throws(ConnectorXError)]
fn vertica_to_postgres(mut url: Url) -> Url {
    url.set_scheme("postgresql")
        .map_err(|_| anyhow!("cannot rewrite the vertica:// URL as postgresql://"))?;
    url
}

/// A SQLite URL holds a file path, but parsing it as a URL removes `.` and `..` path segments
/// together with the segment before them: `sqlite://../../app/db.sqlite` became
/// `sqlite://../app/db.sqlite` (#671). Encoding the `/` after such a segment as `%2F` leaves no dot
/// segment for the parser to remove. The SQLite source percent-decodes the path before opening
/// it, so the file name is unchanged.
fn protect_sqlite_dot_segments(conn: &str) -> std::borrow::Cow<'_, str> {
    const PREFIX: &str = "sqlite://";
    if !conn.starts_with(PREFIX) {
        return conn.into();
    }
    let rest = &conn[PREFIX.len()..];
    // The query string and fragment are not part of the path.
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let (path, tail) = rest.split_at(end);
    let mut out = String::with_capacity(conn.len() + 8);
    out.push_str(PREFIX);
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        out.push_str(segment);
        if segments.peek().is_some() {
            out.push_str(if segment == "." || segment == ".." {
                "%2F"
            } else {
                "/"
            });
        }
    }
    out.push_str(tail);
    out.into()
}

/// libpq names a Unix-socket directory with an empty host and a `host` parameter:
/// `postgresql://user:pass@/db?host=/var/run/postgresql` (#820). The URL standard rejects user
/// info or a port without a host ("empty host"), so move them into the `user`, `password` and
/// `port` parameters, which libpq and `tokio_postgres` read the same way:
/// `postgresql:///db?user=user&password=pass&host=/var/run/postgresql`. They go first, so a
/// parameter the caller also wrote in the query still wins, as in libpq. Values stay
/// percent-encoded; only a literal `&`, which would end the parameter, is escaped.
fn lift_postgres_empty_host(conn: &str) -> std::borrow::Cow<'_, str> {
    let Some((scheme, rest)) = conn.split_once("://") else {
        return conn.into();
    };
    if !matches!(scheme.split('+').next(), Some("postgres" | "postgresql")) {
        return conn.into();
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let Some((userinfo, hostport)) = authority.rsplit_once('@') else {
        return conn.into();
    };
    let port = match hostport.strip_prefix(':') {
        Some(port) => port,
        None if hostport.is_empty() => "",
        None => return conn.into(), // there is a host
    };
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));

    let (tail, fragment) = match tail.find('#') {
        Some(i) => tail.split_at(i),
        None => (tail, ""),
    };
    let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
    let params: Vec<String> = [("user", user), ("password", password), ("port", port)]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!("{key}={}", value.replace('&', "%26")))
        .chain((!query.is_empty()).then(|| query.to_string()))
        .collect();
    format!("{scheme}://{path}?{}{fragment}", params.join("&")).into()
}

#[cfg(test)]
mod tests {
    use super::SourceConn;
    use std::convert::TryFrom;

    #[cfg(not(feature = "src_odbc"))]
    #[test]
    fn odbc_connections_explain_how_to_enable_the_source() {
        for conn in [
            "odbc:///?dsn=Warehouse",
            "DSN=Warehouse;",
            " driver={Warehouse};",
        ] {
            let err = SourceConn::try_from(conn).unwrap_err().to_string();
            assert!(err.contains("src_odbc"), "{err}");
            assert!(!err.contains("Warehouse"));
        }
    }

    #[cfg(feature = "src_odbc")]
    #[test]
    fn raw_odbc_strings_are_recognised() {
        for raw in ["DSN=Warehouse;", " driver={X};Server=h"] {
            let source = SourceConn::try_from(raw).unwrap();
            assert!(matches!(source.ty, super::SourceType::Odbc), "{raw}");
        }
        assert!(SourceConn::try_from("Server=h;DSN=Warehouse").is_err());
    }

    /// The path the SQLite source opens: everything after `sqlite://`, percent-decoded.
    ///
    /// `urlencoding` is an optional dependency that only some sources enable, so
    /// this helper and the tests that use it need the SQLite feature (#1258).
    #[cfg(feature = "src_sqlite")]
    fn sqlite_path(conn: &str) -> String {
        let source_conn = SourceConn::try_from(conn).unwrap();
        urlencoding::decode(&source_conn.conn.as_str()[9..])
            .unwrap()
            .into_owned()
    }

    /// Relative paths keep every `..` (#671), and other paths are unchanged.
    #[test]
    #[cfg(feature = "src_sqlite")]
    fn sqlite_paths_keep_dot_segments() {
        for path in [
            "../../app/db.sqlite",
            "../app/db.sqlite",
            "./db.sqlite",
            "./../a/./b/../db.sqlite",
            "db.sqlite",
            "dir/db.sqlite",
            "/abs/dir/db.sqlite",
            "/abs/../dir/db.sqlite",
        ] {
            assert_eq!(sqlite_path(&format!("sqlite://{path}")), path);
        }
        // A percent-encoded path, as the Python `ConnectionUrl` helper writes it, still decodes.
        assert_eq!(
            sqlite_path("sqlite://C%3A%5Cdata%5Cdb.sqlite"),
            "C:\\data\\db.sqlite"
        );
    }

    /// The protocol parameter is still found and removed after the path is protected.
    #[test]
    #[cfg(feature = "src_sqlite")]
    fn sqlite_relative_path_with_protocol() {
        let source_conn = SourceConn::try_from("sqlite://../../db.sqlite?cxprotocol=text").unwrap();
        assert_eq!(source_conn.proto, "text");
        assert_eq!(
            sqlite_path("sqlite://../../db.sqlite?cxprotocol=text"),
            "../../db.sqlite"
        );
    }

    /// Removing the connectorx protocol must not re-encode the remaining parameters:
    /// sources that percent-decode the query would otherwise receive a literal `+`
    /// wherever the caller wrote a space.
    #[test]
    fn keeps_remaining_query_params_verbatim() {
        let source_conn = SourceConn::try_from(
            "postgresql://u:p@host:5432/db?options=-c%20statement_timeout%3D1s&cxprotocol=cursor",
        )
        .unwrap();

        assert_eq!(
            source_conn.conn.query(),
            Some("options=-c%20statement_timeout%3D1s")
        );
        assert_eq!(source_conn.proto, "cursor");
    }

    /// The query is left alone even when there is no protocol parameter to remove.
    #[test]
    fn leaves_the_query_alone_when_there_is_nothing_to_remove() {
        let source_conn = SourceConn::try_from("mysql://host:3306/db?a=x%20y&b=%2Fz").unwrap();

        assert_eq!(source_conn.conn.query(), Some("a=x%20y&b=%2Fz"));
        assert_eq!(source_conn.proto, "binary");
    }

    /// Without `src_redshift`, `redshift-iam://` is an unknown scheme: `src_postgres` alone does not build the AWS SDK.
    #[test]
    #[cfg(not(feature = "src_redshift"))]
    fn redshift_iam_needs_its_feature() {
        let conn = SourceConn::try_from("redshift-iam://u:p@h:5439/db").unwrap();
        assert_eq!(format!("{:?}", conn.ty), "Unknown");
    }

    /// The scheme picks the source type; a `+driver` suffix (as SQLAlchemy
    /// writes it) is ignored, and an unknown scheme is kept as `Unknown`.
    #[test]
    fn maps_schemes_to_source_types() {
        use super::SourceType::*;
        for (url, ty) in [
            ("postgres://h/db", Postgres),
            ("postgresql+psycopg2://h/db", Postgres),
            ("sqlite:///tmp/x.db", SQLite),
            ("mysql+pymysql://h/db", MySQL),
            ("mssql+pymssql://h/db", MsSQL),
            ("oracle://h/db", Oracle),
            ("bigquery:///tmp/key.json", BigQuery),
            ("duckdb:///tmp/x.duckdb", DuckDB),
            ("trino://h/catalog", Trino),
            ("clickhouse://h/db", ClickHouse),
            ("taos://h:6041/db", TDengine),
            ("taosws://h/db", TDengine),
            ("taoswss://h/db", TDengine),
            ("taos+https://h/db", TDengine),
            ("nosuchdb://h/db", Unknown),
        ] {
            let conn = SourceConn::try_from(url).unwrap();
            assert_eq!(format!("{:?}", conn.ty), format!("{ty:?}"), "{url}");
            assert_eq!(conn.proto, "binary", "{url}");
        }
    }

    /// `vertica://` reads through the Postgres source with the `simple` protocol (#137).
    #[test]
    fn vertica_is_read_as_postgres_with_the_simple_protocol() {
        for url in [
            "vertica://u:p@h:5433/db?sslmode=require",
            "vertica://u:p@h:5433/db?sslmode=require&cxprotocol=simple",
        ] {
            let conn = SourceConn::try_from(url).unwrap();
            assert_eq!(format!("{:?}", conn.ty), "Postgres", "{url}");
            assert_eq!(conn.proto, "simple", "{url}");
            assert_eq!(
                conn.conn.as_str(),
                "postgresql://u:p@h:5433/db?sslmode=require",
                "{url}"
            );
        }
        let conn = super::parse_source("vertica://u:p@h:5433/db", Some("simple")).unwrap();
        assert_eq!(conn.proto, "simple");
    }

    /// The protocols Vertica cannot serve fail up front, with a message that says why.
    #[test]
    fn vertica_rejects_other_protocols() {
        let expected = |p: &str| {
            format!("Protocol \"{p}\" is not supported for Vertica; supported protocols: simple.")
        };
        for p in ["binary", "csv", "cursor"] {
            let err = SourceConn::try_from(format!("vertica://h/db?cxprotocol={p}").as_str())
                .unwrap_err();
            assert_eq!(err.to_string(), expected(p));
            let err = super::parse_source("vertica://h/db", Some(p)).unwrap_err();
            assert_eq!(err.to_string(), expected(p));
        }
    }

    #[test]
    fn parse_source_overrides_the_protocol_only_when_given() {
        let conn = super::parse_source("mysql://h/db?cxprotocol=text", None).unwrap();
        assert_eq!(conn.proto, "text");
        let conn = super::parse_source("mysql://h/db?cxprotocol=text", Some("binary")).unwrap();
        assert_eq!(conn.proto, "binary");
        assert_eq!(conn.conn.as_str(), "mysql://h/db");
    }

    /// libpq's form for a Unix socket leaves the host empty and names the socket directory in
    /// `host` (#820). The URL standard rejects user info or a port without a host, so they move
    /// into the `user`, `password` and `port` parameters, ahead of the caller's own.
    #[test]
    fn postgres_urls_with_an_empty_host_parse() {
        for (url, expected) in [
            (
                "postgresql://user:pass@/db?host=/var/run/postgresql",
                "postgresql:///db?user=user&password=pass&host=/var/run/postgresql",
            ),
            (
                "postgres://user@:5433/db?host=/tmp&cxprotocol=cursor",
                "postgres:///db?user=user&port=5433&host=/tmp",
            ),
            (
                "postgresql://u%40x:p%26w&d@?host=/tmp",
                "postgresql://?user=u%40x&password=p%26w%26d&host=/tmp",
            ),
            (
                "postgresql://:pw@/db#frag",
                "postgresql:///db?password=pw#frag",
            ),
            // Already valid: left alone.
            ("postgresql:///db?host=/tmp", "postgresql:///db?host=/tmp"),
            ("postgresql://user@%2Ftmp/db", "postgresql://user@%2Ftmp/db"),
            (
                "postgresql://u:p@[::1]:5432/db",
                "postgresql://u:p@[::1]:5432/db",
            ),
        ] {
            let conn = SourceConn::try_from(url).unwrap();
            assert_eq!(format!("{:?}", conn.ty), "Postgres", "{url}");
            assert_eq!(conn.conn.as_str(), expected, "{url}");
        }
        assert_eq!(
            SourceConn::try_from("postgres://user@:5433/db?host=/tmp&cxprotocol=cursor")
                .unwrap()
                .proto,
            "cursor"
        );
        // Other schemes keep rejecting an empty host.
        assert!(SourceConn::try_from("mysql://user@/db").is_err());
    }

    #[test]
    fn rejects_strings_that_are_not_urls() {
        let err = SourceConn::try_from("not a url").unwrap_err();
        assert!(err.to_string().contains("parse error"), "{err}");
        assert!(super::parse_source("", None).is_err());
    }
}
