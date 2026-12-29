//! Source implementation for SQL Server.
//!
//! Two backend implementations exist:
//! - `src_mssql_tiberius`: `tiberius` + `bb8-tiberius`, the original
//!   implementation.
//! - `src_mssql_tds`: `mssql-tds`, Microsoft's own TDS client.
//!
//! Enabling exactly one of these two Cargo features picks that backend at
//! compile time, with no runtime switch (and no cost of linking the other
//! backend in). Enabling *both* (as the Python bindings do, so `cx.mssql_driver` can
//! flip backends at runtime) links both in and dispatches through the
//! [`MsSQLSource`] enum wrapper instead, selecting the active one via
//! `active_driver` / `set_active_driver` (available only with both features).
//!
//! All three configurations compile against the same
//! [`MsSQLTypeSystem`] and [`MsSQLSourceError`], so
//! `MsSQLArrowTransport` (with `dst_arrow`) and everything above the source layer
//! is unaffected by which backend(s) are active. See
//! sfu-db/connector-x#942 for the migration plan.

#[cfg(all(not(feature = "src_mssql_tiberius"), not(feature = "src_mssql_tds")))]
compile_error!("MSSQL source requires either `src_mssql_tiberius` or `src_mssql_tds`");

mod driver;
mod errors;
mod guid;
mod options;
mod typesystem;

#[cfg(all(feature = "src_mssql_tiberius", feature = "src_mssql_tds"))]
mod dual_impl;
#[cfg(feature = "src_mssql_tds")]
mod tds_impl;
#[cfg(feature = "src_mssql_tiberius")]
mod tiberius_impl;

pub use self::driver::MsSQLDriverKind;
pub use self::errors::MsSQLSourceError;
pub use self::guid::{
    format_guid_key, guid_from_sort_key, guid_sort_key, guid_split_bounds, parse_guid_key,
    MsSQLPartitionRange,
};
pub use self::options::MsSqlOptions;
pub use self::typesystem::{FloatN, IntN, MsSQLTypeSystem};

#[cfg(test)]
pub(crate) use self::options::tests::random_test_token;

#[cfg(all(feature = "src_mssql_tiberius", feature = "src_mssql_tds"))]
pub use self::driver::set_active_driver;

/// Returns the MSSQL driver ConnectorX currently uses. Only meaningful (and
/// only compiled in) when both `src_mssql_tiberius` and `src_mssql_tds` are
/// enabled — otherwise there is exactly one backend and no switch to query.
#[cfg(all(feature = "src_mssql_tiberius", feature = "src_mssql_tds"))]
pub fn active_driver() -> MsSQLDriverKind {
    self::driver::active_driver()
}

#[cfg(feature = "src_mssql_tiberius")]
pub use self::tiberius_impl::mssql_config;
#[cfg(feature = "src_mssql_tiberius")]
pub(crate) use self::tiberius_impl::reject_unsupported_options as tiberius_reject_unsupported_options;
#[cfg(all(feature = "src_mssql_tiberius", not(feature = "src_mssql_tds")))]
pub use self::tiberius_impl::{MsSQLSource, MsSQLSourceParser, MsSQLSourcePartition};

#[cfg(all(feature = "src_mssql_tds", not(feature = "src_mssql_tiberius")))]
pub use self::tds_impl::{MsSQLSource, MsSQLSourceParser, MsSQLSourcePartition};

#[cfg(all(feature = "src_mssql_tiberius", feature = "src_mssql_tds"))]
pub use self::dual_impl::{MsSQLSource, MsSQLSourceParser, MsSQLSourcePartition};

#[cfg(feature = "src_mssql_tds")]
pub(crate) use self::tds_impl::tds_get_partition_range;

#[cfg(feature = "src_mssql_tds")]
pub use self::tds_impl::set_user_agent_info;

/// Whether a `trusted_connection` URL parameter asks for integrated (Windows/Kerberos)
/// authentication.
///
/// Accepts `true`, `yes` and `1` in any case: ODBC connection strings and SQLAlchemy
/// `mssql+pyodbc` URLs write `Trusted_Connection=yes`, which used to fall back to SQL Server
/// authentication without a word (#233).
#[cfg_attr(
    all(
        not(feature = "src_mssql_tds"),
        not(windows),
        not(feature = "integrated-auth-gssapi")
    ),
    allow(dead_code)
)]
pub(crate) fn is_trusted_connection(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "true" | "yes" | "1")
}

/// Rejects a Windows domain login (`DOMAIN\\user`) that would otherwise be sent as SQL Server
/// password authentication.
///
/// That is an NTLM login, and neither driver can do NTLM with an explicit username and password
/// on Linux or macOS (Tiberius can on Windows, and uses it there). Sent as SQL Server auth, the
/// server only answers `Login failed for user 'DOMAIN\\user'` (18456), or Tiberius's pool hides
/// even that behind a timeout (#627). Fail before connecting and say why instead.
pub(crate) fn reject_domain_login(user: &str) -> Result<(), MsSQLSourceError> {
    if !user.contains('\\') {
        return Ok(());
    }
    let hint = if cfg!(all(windows, feature = "src_mssql_tiberius")) {
        " On Windows, the Tiberius driver (`cx.mssql_driver = \"tiberius\"`) supports domain \
         logins."
    } else {
        ""
    };
    Err(anyhow::anyhow!(
        "`{user}` is a Windows domain (NTLM) login, which ConnectorX can't use with a username \
         and password. Use a SQL Server login, or integrated authentication \
         (`trusted_connection=true`, Kerberos) without credentials in the URL.{hint}"
    )
    .into())
}

/// URL parameter choosing what happens to bytes a non-Unicode (`VARCHAR`, `CHAR`, `TEXT`)
/// column's code page can't decode (#620), and to a Unicode (`NVARCHAR`, `NCHAR`, `NTEXT`)
/// value that is not valid UTF-16.
pub const ENCODING_ERRORS: &str = "encoding_errors";

/// What to do with bytes that are not valid in a non-Unicode column's code page, or with a
/// Unicode value that is not valid UTF-16, set by the `encoding_errors` URL parameter. The
/// names follow the `errors` argument of Python's `bytes.decode`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum EncodingErrors {
    /// Fail the read (the default): no value is changed without notice.
    #[default]
    Strict,
    /// Replace each invalid byte sequence with U+FFFD, like Python's `errors="replace"`.
    Replace,
    /// Drop each invalid byte sequence, like Python's `errors="ignore"`.
    Ignore,
}

impl EncodingErrors {
    /// The URL value naming this choice.
    pub fn as_str(self) -> &'static str {
        match self {
            EncodingErrors::Strict => "strict",
            EncodingErrors::Replace => "replace",
            EncodingErrors::Ignore => "ignore",
        }
    }

    /// The `encoding_errors` given in a URL query, `strict` if none. The last one wins and
    /// values are case-insensitive; anything other than `strict`, `replace` or `ignore` is an
    /// error.
    pub fn from_url(url: &url::Url) -> Result<Self, MsSQLSourceError> {
        let Some(value) = url
            .query_pairs()
            .filter(|(key, _)| key == ENCODING_ERRORS)
            .last()
            .map(|(_, value)| value)
        else {
            return Ok(Self::default());
        };
        match value.to_ascii_lowercase().as_str() {
            "strict" => Ok(EncodingErrors::Strict),
            "replace" => Ok(EncodingErrors::Replace),
            "ignore" => Ok(EncodingErrors::Ignore),
            _ => Err(anyhow::anyhow!(
                "invalid {ENCODING_ERRORS} value {value:?}: expected \"strict\", \"replace\" or \
                 \"ignore\""
            )
            .into()),
        }
    }
}

/// How to avoid the error for a value that is not valid in its column's code page.
pub(crate) fn invalid_code_page_hint(column: &str) -> String {
    format!(
        "Add `{ENCODING_ERRORS}=replace` to the connection URL to read invalid bytes as U+FFFD, \
         or `{ENCODING_ERRORS}=ignore` to drop them (mssql-tds driver only), let SQL Server \
         convert the value with \
         `CAST({column} AS NVARCHAR(<length>))`, or fix the stored data. \
         `CAST({column} AS VARBINARY(<length>))` shows the stored bytes."
    )
}

/// How to avoid the error for a Unicode value that is not valid UTF-16.
#[cfg(feature = "src_mssql_tds")]
pub(crate) fn invalid_utf16_hint(column: &str) -> String {
    format!(
        "Add `{ENCODING_ERRORS}=replace` to the connection URL to read invalid code units as \
         U+FFFD, or `{ENCODING_ERRORS}=ignore` to drop them (mssql-tds driver only), or fix the \
         stored data. `CAST({column} AS VARBINARY(<length>))` shows the stored bytes."
    )
}

/// Run the first connect of a source, giving up after the URL's `connect_timeout` if it has one.
/// Without the parameter the connect is bounded only by the driver and the OS.
async fn with_connect_timeout<T, E>(
    timeout: Option<std::time::Duration>,
    connect: impl std::future::Future<Output = Result<T, E>>,
) -> Result<Result<T, E>, MsSQLSourceError> {
    match timeout {
        None => Ok(connect.await),
        Some(timeout) => tokio::time::timeout(timeout, connect).await.map_err(|_| {
            anyhow::anyhow!(
                "could not connect to SQL Server within {}s ({})",
                timeout.as_secs(),
                crate::constants::CONNECT_TIMEOUT
            )
            .into()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_trusted_connection, EncodingErrors};

    fn encoding_errors(query: &str) -> Result<EncodingErrors, String> {
        let url = url::Url::parse(&format!("mssql://user:pw@localhost/db{query}")).unwrap();
        EncodingErrors::from_url(&url).map_err(|e| e.to_string())
    }

    #[test]
    fn encoding_errors_defaults_to_strict() {
        assert_eq!(encoding_errors(""), Ok(EncodingErrors::Strict));
        assert_eq!(encoding_errors("?encrypt=true"), Ok(EncodingErrors::Strict));
    }

    #[test]
    fn encoding_errors_accepts_strict_replace_and_ignore_in_any_case() {
        for (query, expected) in [
            ("?encoding_errors=strict", EncodingErrors::Strict),
            ("?encoding_errors=STRICT", EncodingErrors::Strict),
            ("?encoding_errors=replace", EncodingErrors::Replace),
            ("?encoding_errors=ignore", EncodingErrors::Ignore),
            ("?encoding_errors=Ignore", EncodingErrors::Ignore),
            (
                "?encrypt=true&encoding_errors=Replace",
                EncodingErrors::Replace,
            ),
            // the last one wins
            (
                "?encoding_errors=replace&encoding_errors=strict",
                EncodingErrors::Strict,
            ),
        ] {
            assert_eq!(encoding_errors(query), Ok(expected), "{query}");
            assert_eq!(
                encoding_errors(&format!("?encoding_errors={}", expected.as_str())),
                Ok(expected)
            );
        }
    }

    #[test]
    fn encoding_errors_rejects_other_values() {
        for value in ["", "lossy", "surrogateescape", "true"] {
            let err = encoding_errors(&format!("?encoding_errors={value}")).unwrap_err();
            assert!(err.contains("invalid encoding_errors value"), "{err}");
            assert!(
                err.contains("\"strict\", \"replace\" or \"ignore\""),
                "{err}"
            );
        }
    }

    #[test]
    fn trusted_connection_accepts_odbc_spellings() {
        for v in ["true", "TRUE", "TrUe", "yes", "Yes", "1"] {
            assert!(is_trusted_connection(v), "{v}");
        }
        for v in ["false", "no", "0", "", "y", "on"] {
            assert!(!is_trusted_connection(v), "{v}");
        }
    }
}
