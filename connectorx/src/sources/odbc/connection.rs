//! Connection strings for an installed ODBC driver.
use super::OdbcSourceError;
use crate::constants::CONNECTORX_PROTOCOL;
use crate::source_router::{is_raw_conn_string, validate_odbc_url};
use anyhow::{anyhow, bail};
use odbc_api::handles::SqlChar;
use std::collections::HashSet;
use url::Url;
use urlencoding::decode;

type Pairs = Vec<(String, String)>;

/// Query parameters that are for ConnectorX and are not passed to the driver.
const OPTIONS: [&str; 7] = [
    CONNECTORX_PROTOCOL,
    "fetch_size",
    "max_connections",
    "login_timeout_secs",
    "query_timeout_secs",
    "type_fallback_to_varchar",
    "replace_invalid_text",
];

fn is_option(key: &str) -> bool {
    OPTIONS
        .iter()
        .any(|option| key.eq_ignore_ascii_case(option))
}

fn get<'a>(pairs: &'a Pairs, key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.trim() == key
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b' '))
}

fn query_pairs(url: &Url) -> anyhow::Result<Pairs> {
    // `Url::query_pairs` replaces invalid UTF-8 silently.
    decode(url.query().unwrap_or(""))?;
    let mut seen = HashSet::new();
    url.query_pairs()
        .map(|(key, value)| {
            if !is_valid_key(&key) || key.eq_ignore_ascii_case("filedsn") || value.contains('\0') {
                bail!("invalid ODBC connection attribute");
            }
            if !seen.insert(key.to_ascii_lowercase()) {
                bail!("duplicate ODBC URL query parameter: {key}");
            }
            Ok((key.into_owned(), value.into_owned()))
        })
        .collect()
}

/// Convert an ODBC URL to a driver-manager connection string. The result can contain credentials.
pub fn odbc_conn_string(conn: &str) -> Result<String, OdbcSourceError> {
    Ok(connection_parts(conn)?.0)
}

fn connection_parts(conn: &str) -> Result<(String, Pairs), OdbcSourceError> {
    if is_raw_conn_string(conn) {
        if conn.contains('\0') {
            return Err(anyhow!("ODBC connection strings cannot contain NUL").into());
        }
        check_length(conn)?;
        return Ok((conn.to_owned(), Vec::new()));
    }
    validate_odbc_url(conn)?;
    url_parts(&Url::parse(conn)?)
}

fn url_parts(url: &Url) -> Result<(String, Pairs), OdbcSourceError> {
    let pairs = query_pairs(url)?;
    let connection = url_to_conn_string(url, &pairs)?;
    check_length(&connection)?;
    Ok((connection, pairs))
}

// odbc-api converts lengths to signed ODBC integers with unwrap(). A wide call
// counts UTF-16 code units, which can never outnumber the original UTF-8 bytes.
fn too_long(text: &str, limit: usize) -> bool {
    text.len() > limit
        && (std::mem::size_of::<SqlChar>() == 1 || text.encode_utf16().count() > limit)
}

fn check_length(connection: &str) -> anyhow::Result<()> {
    if too_long(connection, i16::MAX as usize) {
        bail!("ODBC connection string too long for SQLDriverConnect");
    }
    Ok(())
}

fn url_to_conn_string(url: &Url, pairs: &Pairs) -> anyhow::Result<String> {
    if url.scheme().split('+').next() != Some("odbc") || url.fragment().is_some() {
        bail!("expected an ODBC URL without a fragment");
    }
    if let Some(raw) = get(pairs, "odbc_connect") {
        if !is_raw_conn_string(raw) {
            bail!("odbc_connect must start with Driver=, DSN=, FileDSN= or Database=");
        }
        if url.host().is_some()
            || !url.path().trim_matches('/').is_empty()
            || pairs
                .iter()
                .any(|(key, _)| !is_option(key) && !key.eq_ignore_ascii_case("odbc_connect"))
        {
            bail!("odbc_connect cannot be combined with other connection attributes");
        }
        return Ok(raw.to_string());
    }

    let identity = match (get(pairs, "driver"), get(pairs, "dsn")) {
        (Some(driver), None) => {
            // Already quoted as in a connection string, which would not match any driver.
            let quoted = driver.strip_prefix('{').and_then(|d| d.strip_suffix('}'));
            ("Driver", quoted.unwrap_or(driver))
        }
        (None, Some(dsn)) => ("DSN", dsn),
        _ => bail!("ODBC URLs require exactly one nonempty driver or dsn"),
    };
    if identity.1.trim().is_empty() {
        bail!("ODBC URLs require exactly one nonempty driver or dsn");
    }
    let server_key = get(pairs, "server_key").unwrap_or("Server");
    if !is_valid_key(server_key)
        || is_option(server_key)
        || [
            "driver",
            "dsn",
            "filedsn",
            "odbc_connect",
            "uid",
            "pwd",
            "database",
            "port",
            "server_key",
        ]
        .iter()
        .any(|key| server_key.eq_ignore_ascii_case(key))
    {
        bail!("invalid ODBC server key");
    }

    let mut conn = String::new();
    push_attribute(&mut conn, identity.0, identity.1);
    // Query keys are already unique. A URL component can still collide with one.
    let mut component = |key: &str, value: &str| {
        if get(pairs, key).is_some() || value.contains('\0') {
            bail!("invalid or duplicate ODBC connection attribute");
        }
        push_attribute(&mut conn, key, value);
        Ok(())
    };
    if let Some(host) = url.host_str() {
        // Remove IPv6 brackets before decoding driver-specific host syntax.
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        component(server_key, &decode(host)?)?;
    }
    if let Some(port) = url.port() {
        component("Port", &port.to_string())?;
    }
    for (key, value) in [
        ("Database", url.path().strip_prefix('/').unwrap_or("")),
        ("UID", url.username()),
        ("PWD", url.password().unwrap_or("")),
    ] {
        if !value.is_empty() {
            component(key, &decode(value)?)?;
        }
    }
    for (key, value) in pairs {
        if !is_option(key)
            && !["driver", "dsn", "server_key"]
                .iter()
                .any(|k| key.eq_ignore_ascii_case(k))
        {
            push_attribute(&mut conn, key, value);
        }
    }
    Ok(conn)
}

/// Escape directly into the output so a braced value needs no temporary strings.
fn push_attribute(conn: &mut String, key: &str, value: &str) {
    conn.push_str(key);
    conn.push('=');
    if value.is_empty()
        || value.contains(|c: char| matches!(c, ';' | '{' | '}' | '=') || c.is_ascii_whitespace())
    {
        conn.push('{');
        for ch in value.chars() {
            if ch == '}' {
                conn.push('}');
            }
            conn.push(ch);
        }
        conn.push('}');
    } else {
        conn.push_str(value);
    }
    conn.push(';');
}
