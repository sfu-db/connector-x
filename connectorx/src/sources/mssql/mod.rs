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
    use super::is_trusted_connection;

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
