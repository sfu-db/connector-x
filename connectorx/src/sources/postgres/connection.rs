use crate::sources::postgres::errors::PostgresSourceError;
use crate::utils::remove_query_params;
use openssl::ssl::{SslConnector, SslFiletype, SslMethod, SslVerifyMode};
use postgres::{config::SslMode, Config};
use postgres_openssl::MakeTlsConnector;
use std::collections::HashMap;
use std::convert::TryFrom;
use std::path::PathBuf;
use url::Url;

#[derive(Clone, Debug)]
pub struct TlsConfig {
    /// Postgres config, pg_config.sslmode (`sslmode`).
    pub pg_config: Config,
    /// Location of the client cert and key (`sslcert`, `sslkey`).
    pub client_cert: Option<(PathBuf, PathBuf)>,
    /// Location of the root certificate (`sslrootcert`).
    pub root_cert: Option<PathBuf>,
}

impl TryFrom<TlsConfig> for MakeTlsConnector {
    type Error = PostgresSourceError;
    // The logic of this function adapted primarily from:
    // https://github.com/sfackler/rust-postgres/pull/774
    // We only support server side authentication (`sslrootcert`) for now
    fn try_from(tls_config: TlsConfig) -> Result<Self, Self::Error> {
        let mut builder = SslConnector::builder(SslMethod::tls_client())?;
        let ssl_mode = tls_config.pg_config.get_ssl_mode();
        let (verify_ca, verify_hostname) = match ssl_mode {
            SslMode::Disable | SslMode::Prefer => (false, false),
            SslMode::Require => match tls_config.root_cert {
                // If a root CA file exists, the behavior of sslmode=require will be the same as
                // that of verify-ca, meaning the server certificate is validated against the CA.
                //
                // For more details, check out the note about backwards compatibility in
                // https://postgresql.org/docs/current/libpq-ssl.html#LIBQ-SSL-CERTIFICATES.
                Some(_) => (true, false),
                None => (false, false),
            },
            // These two modes will not work until upstream rust-postgres supports parsing
            // them as part of the TLS config.
            //
            // SslMode::VerifyCa => (true, false),
            // SslMode::VerifyFull => (true, true),
            _ => panic!("unexpected sslmode {:?}", ssl_mode),
        };

        if let Some((cert, key)) = tls_config.client_cert {
            builder.set_certificate_file(cert, SslFiletype::PEM)?;
            builder.set_private_key_file(key, SslFiletype::PEM)?;
        }

        if let Some(root_cert) = tls_config.root_cert {
            builder.set_ca_file(root_cert)?;
        }

        if !verify_ca {
            builder.set_verify(SslVerifyMode::NONE); // do not verify CA
        }

        let mut tls_connector = MakeTlsConnector::new(builder.build());

        if !verify_hostname {
            tls_connector.set_callback(|connect, _| {
                connect.set_verify_hostname(false);
                Ok(())
            });
        }

        Ok(tls_connector)
    }
}

// Strip URL params not accepted by upstream rust-postgres
fn strip_bad_opts(url: &Url) -> Url {
    remove_query_params(url, &["sslkey", "sslcert", "sslrootcert"])
}

/// Split the TLS options (`sslmode`, `sslcert`, `sslkey`, `sslrootcert`) off the URL and build the matching TLS connector, if any.
pub fn rewrite_tls_args(
    conn: &Url,
) -> Result<(Config, Option<MakeTlsConnector>), PostgresSourceError> {
    // We parse the config, then strip unsupported SSL opts and rewrite the URI
    // before calling conn.parse().
    //
    // For more details on this approach, see the conversation here:
    // https://github.com/sfackler/rust-postgres/pull/774#discussion_r641784774

    // tokio-postgres reads `connect_timeout` itself, taking 0 (and negatives) as no timeout.
    // ConnectorX also uses it for the pool's wait, so check it first: 0 is accepted as in
    // libpq, negative and non-integer values are errors.
    crate::utils::connect_timeout(conn)?;

    let params: HashMap<String, String> = conn.query_pairs().into_owned().collect();

    let sslcert = params.get("sslcert").map(PathBuf::from);
    let sslkey = params.get("sslkey").map(PathBuf::from);
    let root_cert = params.get("sslrootcert").map(PathBuf::from);
    let client_cert = match (sslcert, sslkey) {
        (Some(a), Some(b)) => Some((a, b)),
        _ => None,
    };

    let stripped_url = strip_bad_opts(conn);
    let mut pg_config: Config = stripped_url.as_str().parse()?;
    // Like libpq, fall back to the password file when the URL has no password.
    super::pgpass::apply(&mut pg_config);
    // As in libpq, TLS settings are ignored for Unix sockets: the server never offers TLS there,
    // so `sslmode=require` would fail every connection.
    if only_unix_sockets(&pg_config) {
        pg_config.ssl_mode(SslMode::Disable);
        return Ok((pg_config, None));
    }

    let tls_config = TlsConfig {
        pg_config: pg_config.clone(),
        client_cert,
        root_cert,
    };

    let tls_connector = match pg_config.get_ssl_mode() {
        SslMode::Disable => None,
        _ => Some(MakeTlsConnector::try_from(tls_config)?),
    };

    Ok((pg_config, tls_connector))
}

/// Whether every host of `config` is a Unix-socket directory.
fn only_unix_sockets(config: &Config) -> bool {
    #[cfg(unix)]
    {
        let hosts = config.get_hosts();
        !hosts.is_empty()
            && hosts
                .iter()
                .all(|host| matches!(host, postgres::config::Host::Unix(_)))
    }
    #[cfg(not(unix))]
    {
        let _ = config;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{rewrite_tls_args, strip_bad_opts};
    use postgres::config::SslMode;
    use url::Url;

    #[test]
    fn strips_connector_specific_tls_parameters_only() {
        let url = Url::parse(
            "postgresql://user:pass@localhost/db?sslcert=a&sslkey=b&sslrootcert=c&application_name=test",
        )
        .unwrap();
        assert_eq!(strip_bad_opts(&url).query(), Some("application_name=test"));
    }

    #[test]
    fn disables_tls_without_creating_a_connector() {
        let url = Url::parse("postgresql://localhost/db?sslmode=disable&sslcert=a").unwrap();
        let (config, connector) = rewrite_tls_args(&url).unwrap();
        assert_eq!(config.get_ssl_mode(), SslMode::Disable);
        assert!(connector.is_none());
    }

    #[test]
    fn preserves_non_tls_parameters_when_rewriting_config() {
        let url =
            Url::parse("postgresql://localhost/db?sslmode=disable&application_name=connectorx")
                .unwrap();
        let (config, connector) = rewrite_tls_args(&url).unwrap();
        assert_eq!(config.get_application_name(), Some("connectorx"));
        assert!(connector.is_none());
    }

    /// `prefer` (the default) and `require` build a connector that does not
    /// verify the server; nothing is contacted.
    #[test]
    fn builds_a_connector_for_tls_modes() {
        for query in ["", "?sslmode=prefer", "?sslmode=require"] {
            let url = Url::parse(&format!("postgresql://localhost/db{query}")).unwrap();
            let (config, connector) = rewrite_tls_args(&url).unwrap();
            assert_ne!(config.get_ssl_mode(), SslMode::Disable, "{query}");
            assert!(connector.is_some(), "{query}");
        }
    }

    /// Certificate files that cannot be read are reported as errors.
    #[test]
    fn missing_certificate_files_are_errors() {
        for query in [
            "sslmode=require&sslrootcert=/no/such/root.crt",
            "sslmode=require&sslcert=/no/such/client.crt&sslkey=/no/such/client.key",
        ] {
            let url = Url::parse(&format!("postgresql://localhost/db?{query}")).unwrap();
            assert!(rewrite_tls_args(&url).is_err(), "{query}");
        }
        // Only a certificate, without its key, is ignored rather than half-applied.
        let url =
            Url::parse("postgresql://localhost/db?sslmode=require&sslcert=/no/such/c.crt").unwrap();
        assert!(rewrite_tls_args(&url).unwrap().1.is_some());
    }

    /// A Unix-socket host, in either URL form libpq accepts, reaches the config with the
    /// user, password, port and database (#820).
    #[cfg(unix)]
    #[test]
    fn parses_unix_socket_hosts() {
        use crate::source_router::SourceConn;
        use postgres::config::Host;
        use std::path::PathBuf;
        for url in [
            "postgresql://user:pw@/db?host=/tmp/pg&port=5433",
            "postgresql://user:pw@%2Ftmp%2Fpg:5433/db",
        ] {
            let conn = SourceConn::try_from(url).unwrap().conn;
            let (config, _) = rewrite_tls_args(&conn).unwrap();
            assert_eq!(
                config.get_hosts(),
                &[Host::Unix(PathBuf::from("/tmp/pg"))],
                "{url}"
            );
            assert_eq!(config.get_ports(), &[5433], "{url}");
            assert_eq!(config.get_user(), Some("user"), "{url}");
            assert_eq!(config.get_password(), Some(&b"pw"[..]), "{url}");
            assert_eq!(config.get_dbname(), Some("db"), "{url}");
        }
    }

    /// Like libpq, TLS settings don't apply to a Unix socket: the server refuses TLS there, so
    /// `sslmode=require` would otherwise fail, and certificate files aren't read.
    #[cfg(unix)]
    #[test]
    fn unix_sockets_never_use_tls() {
        for query in [
            "",
            "&sslmode=prefer",
            "&sslmode=require",
            "&sslmode=require&sslrootcert=/no/such/root.crt",
        ] {
            let url = Url::parse(&format!("postgresql://%2Ftmp/db?user=u{query}")).unwrap();
            let (config, connector) = rewrite_tls_args(&url).unwrap();
            assert_eq!(config.get_ssl_mode(), SslMode::Disable, "{query}");
            assert!(connector.is_none(), "{query}");
        }
        // A TCP host alongside keeps the TLS settings.
        let url = Url::parse("postgresql://%2Ftmp,localhost/db?sslmode=require").unwrap();
        let (config, connector) = rewrite_tls_args(&url).unwrap();
        assert_eq!(config.get_hosts().len(), 2);
        assert_eq!(config.get_ssl_mode(), SslMode::Require);
        assert!(connector.is_some());
    }

    /// tokio-postgres keeps `connect_timeout`; 0 means no timeout, as in libpq; negative and
    /// non-integer values are errors (tokio-postgres alone would take negatives as no timeout).
    #[test]
    fn connect_timeout_is_kept_and_checked() {
        let url =
            Url::parse("postgresql://localhost/db?sslmode=disable&connect_timeout=4").unwrap();
        let (config, _) = rewrite_tls_args(&url).unwrap();
        assert_eq!(
            config.get_connect_timeout(),
            Some(&std::time::Duration::from_secs(4))
        );
        let url =
            Url::parse("postgresql://localhost/db?sslmode=disable&connect_timeout=0").unwrap();
        assert_eq!(
            rewrite_tls_args(&url).unwrap().0.get_connect_timeout(),
            None
        );
        for value in ["-1", "x"] {
            let url = Url::parse(&format!(
                "postgresql://localhost/db?sslmode=disable&connect_timeout={value}"
            ))
            .unwrap();
            let Err(err) = rewrite_tls_args(&url) else {
                panic!("connect_timeout={value} should be rejected");
            };
            let err = err.to_string();
            assert!(err.contains("connect_timeout"), "{value}: {err}");
        }
    }
}
