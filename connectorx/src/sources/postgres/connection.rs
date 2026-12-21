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
}
