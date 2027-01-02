//! Connection strings, per-read options and statement execution.
use super::{rowset::Quiet, typesystem::Column, OdbcSourceError};
use crate::constants::CONNECTORX_PROTOCOL;
use crate::source_router::{check_odbc_protocol, is_raw_conn_string, validate_odbc_url};
use anyhow::{anyhow, bail};
use odbc_api::{
    environment,
    handles::{
        AnyHandle, AsStatementRef, Diagnostics, Record, SqlChar, SqlResult, Statement,
        StatementConnection,
    },
    parameter::Text,
    sys::{HandleType, SQLFreeHandle},
    ColumnDescription, Connection, ConnectionOptions, ConnectionTransitions, CursorImpl, Error,
    ResultSetMetadata, SharedConnection,
};
use std::{
    collections::HashSet,
    mem::ManuallyDrop,
    sync::{Arc, Condvar, Mutex, PoisonError},
};
use url::Url;
use urlencoding::decode;

type Pairs = Vec<(String, String)>;
pub(super) type OdbcCursor = CursorImpl<StatementConnection<SharedConnection<'static>>>;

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

/// Drivers can stop at NUL despite SQLExecDirect's explicit length. Check every
/// statement before the first connection can run session setup.
pub(super) fn validate_statements<'a>(
    queries: impl IntoIterator<Item = &'a str>,
    pre_execution: &'a [String],
) -> Result<(), OdbcSourceError> {
    for sql in queries
        .into_iter()
        .chain(pre_execution.iter().map(String::as_str))
    {
        if sql.contains('\0') {
            return Err(anyhow!("ODBC SQL statements cannot contain NUL").into());
        }
        if too_long(sql, i32::MAX as usize) {
            return Err(anyhow!("ODBC statement too long for SQLExecDirect").into());
        }
    }
    Ok(())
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

/// Whether a call succeeded, as opposed to finding no more data.
///
/// `odbc_api` only logs the diagnostics of a successful call. A driver can report the failure of one
/// statement of several that way, so look for anything that is not a warning.
pub(super) fn found_data(result: SqlResult<()>, stmt: &impl Diagnostics) -> Result<bool, Error> {
    let function = "SQLFetch or SQLMoreResults";
    if matches!(result, SqlResult::NeedData | SqlResult::StillExecuting) {
        return Err(Error::NoDiagnostics { function });
    }
    let info = matches!(result, SqlResult::SuccessWithInfo(()));
    let found = result.into_result_bool(stmt)?;
    if info {
        let mut record = Record::with_capacity(512);
        for i in 1..i16::MAX {
            if !record.fill_from(stmt, i) {
                break;
            }
            // Success, warning and no data.
            if !matches!(&record.state.0[..2], b"00" | b"01" | b"02") {
                return Err(Error::Diagnostics { record, function });
            }
        }
    }
    Ok(found)
}

/// Move to the next result of a statement, if there is one.
pub(super) fn more_results(stmt: &mut impl Statement) -> Result<bool, Error> {
    // SAFETY: The callers have not bound any buffers, or have unbound them.
    let result = unsafe { stmt.more_results() };
    match found_data(result, stmt) {
        // The driver does not support more than one result.
        Err(Error::Diagnostics { record, .. })
            if matches!(&record.state.0, b"IM001" | b"HYC00") =>
        {
            Ok(false)
        }
        result => result,
    }
}

/// Run a statement for its effects, and check every statement in it for errors.
fn execute_setup(
    connection: &Connection<'_>,
    sql: &str,
    timeout_secs: Option<usize>,
) -> Result<(), Error> {
    let mut stmt = connection.preallocate()?;
    if let Some(secs) = timeout_secs {
        stmt.set_query_timeout_sec(secs)?;
    }
    if let Some(cursor) = stmt.execute(sql, ())? {
        // Closing the cursor would discard the other results.
        cursor.into_stmt();
    }
    let mut stmt = Quiet::new(stmt.into_handle());
    while more_results(&mut *stmt)? {}
    Ok(())
}

/// Everything needed to run a query of one read.
pub(super) struct Connector {
    conn: String,
    pub fetch_size: usize,
    pub replace_invalid_text: bool,
    type_fallback_to_varchar: bool,
    login_timeout_secs: Option<u32>,
    query_timeout_secs: Option<usize>,
    pub limit: Option<Arc<Limit>>,
}

/// A cursor and the metadata from that same execution.
pub(super) struct Opened {
    pub cursor: Quiet<OdbcCursor>,
    // Declared after `cursor`, which shares the connection.
    pub connection: OpenConnection,
    pub columns: Vec<Column>,
}

/// Closes a connection. The cursor on it must be dropped first.
///
/// If a driver cannot disconnect, for example because the server is gone, `odbc_api` panics with
/// the message of the driver, which can repeat credentials.
pub(super) struct OpenConnection(Option<SharedConnection<'static>>);

impl Drop for OpenConnection {
    fn drop(&mut self) {
        let Some(connection) = self.0.take().and_then(Arc::into_inner) else {
            debug_assert!(false, "an ODBC cursor outlives its connection");
            return;
        };
        let mut connection = connection
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .into_handle();
        if matches!(connection.disconnect(), SqlResult::Error { .. }) {
            // Drivers refuse to disconnect during a transaction.
            let _ = connection.rollback();
            let _ = connection.disconnect();
        }
        // Dropping the handle would panic if the driver manager still considers it connected.
        let connection = ManuallyDrop::new(connection);
        // SAFETY: The handle is valid, has no statements and is not used again.
        let _ = unsafe { SQLFreeHandle(HandleType::Dbc, connection.as_handle()) };
    }
}

impl Connector {
    pub fn new(conn: &str) -> Result<Self, OdbcSourceError> {
        Self::from_parts(connection_parts(conn)?)
    }

    pub fn from_url(url: &Url) -> Result<Self, OdbcSourceError> {
        Self::from_parts(url_parts(url)?)
    }

    fn from_parts((conn, pairs): (String, Pairs)) -> Result<Self, OdbcSourceError> {
        if let Some(protocol) = get(&pairs, CONNECTORX_PROTOCOL) {
            check_odbc_protocol(protocol).map_err(anyhow::Error::from)?;
        }
        let number = |key: &str, max: usize| match get(&pairs, key).map(str::parse) {
            None => Ok(None),
            Some(Ok(n)) if (1..=max).contains(&n) => Ok(Some(n)),
            Some(_) => Err(anyhow!("{key} must be an integer from 1 to {max}")),
        };
        let flag = |key: &str| match get(&pairs, key) {
            None => Ok(false),
            Some(v) if v.eq_ignore_ascii_case("true") || v == "1" => Ok(true),
            Some(v) if v.eq_ignore_ascii_case("false") || v == "0" => Ok(false),
            Some(_) => Err(anyhow!("{key} must be true or false")),
        };
        Ok(Self {
            conn,
            fetch_size: number("fetch_size", 65_536)?.unwrap_or(1024),
            replace_invalid_text: flag("replace_invalid_text")?,
            type_fallback_to_varchar: flag("type_fallback_to_varchar")?,
            login_timeout_secs: number("login_timeout_secs", i32::MAX as usize)?.map(|n| n as u32),
            query_timeout_secs: number("query_timeout_secs", i32::MAX as usize)?,
            limit: number("max_connections", usize::MAX)?.map(|n| {
                Arc::new(Limit {
                    max: n,
                    used: Mutex::new(Ok(0)),
                    released: Condvar::new(),
                })
            }),
        })
    }

    /// Reserve a connection before opening a partition. A failed read wakes every waiter.
    pub fn acquire(&self) -> Result<Permit, OdbcSourceError> {
        if let Some(limit) = &self.limit {
            let used = limit.used.lock().unwrap_or_else(PoisonError::into_inner);
            let mut used = limit
                .released
                .wait_while(used, |used| matches!(used, Ok(n) if *n == limit.max))
                .unwrap_or_else(PoisonError::into_inner);
            match &mut *used {
                Ok(count) => *count += 1,
                Err(reason) => return Err(anyhow!("{reason}").into()),
            }
        }
        Ok(Permit(self.limit.clone()))
    }

    /// Open one of the partition queries validated together in `fetch_metadata`.
    pub fn open(&self, query: &str, pre_execution: &[String]) -> Result<Opened, OdbcSourceError> {
        let (connection, mut cursor) = self.execute(query, pre_execution)?;
        let columns = self.describe(&mut cursor)?;
        Ok(Opened {
            cursor,
            connection,
            columns,
        })
    }

    /// Connect, run the pre-execution queries and then `query`. The cursor comes last because
    /// variables are dropped in reverse order.
    fn execute(
        &self,
        query: &str,
        pre_execution: &[String],
    ) -> Result<(OpenConnection, Quiet<OdbcCursor>), OdbcSourceError> {
        // Declared first, so that it is dropped after every other reference to the connection.
        let connection = OpenConnection(Some(Arc::new(Mutex::new(
            environment()?.connect_with_connection_string(
                &self.conn,
                ConnectionOptions {
                    login_timeout_sec: self.login_timeout_secs,
                    ..Default::default()
                },
            )?,
        ))));
        let shared = Arc::clone(connection.0.as_ref().expect("only taken in drop"));
        for (i, sql) in pre_execution.iter().enumerate() {
            let connection = shared.lock().unwrap_or_else(PoisonError::into_inner);
            execute_setup(&connection, sql, self.query_timeout_secs)
                .map_err(|e| anyhow!("pre_execution_query[{i}]: {}", OdbcSourceError::from(e)))?;
        }
        match shared.into_cursor(query, (), self.query_timeout_secs) {
            Ok(Some(cursor)) => Ok((connection, Quiet::new(cursor))),
            Ok(None) => Err(OdbcSourceError::NoResultSet),
            Err(e) => Err(e.error.into()),
        }
    }

    fn describe(&self, cursor: &mut OdbcCursor) -> Result<Vec<Column>, OdbcSourceError> {
        let n = u16::try_from(cursor.num_result_cols()?)
            .map_err(|_| anyhow!("invalid ODBC column count"))?;
        let mut columns = Vec::with_capacity(n.into());
        // odbc-api retries SQLDescribeCol if the name does not fit.
        let mut description = ColumnDescription::default();
        description.name.reserve(64);
        for i in 1..=n {
            cursor.describe_col(i, &mut description)?;
            let name = description
                .name_to_string()
                .map_err(|_| anyhow!("the name of ODBC column {i} is not valid Unicode"))?;
            columns.push(Column::new(
                name,
                description.data_type,
                || cursor.column_is_unsigned(i),
                self.type_fallback_to_varchar,
            )?);
        }
        Ok(columns)
    }

    /// Read `N` integers from the first row of `query`.
    ///
    /// This does not count towards `max_connections`: it would wait forever for a cursor that is
    /// open but not being read yet.
    pub fn integers<const N: usize>(
        &self,
        query: &str,
        pre_execution: &[String],
    ) -> Result<[Option<i64>; N], OdbcSourceError> {
        validate_statements([query], pre_execution)?;
        let (_connection, mut cursor) = self.execute(query, pre_execution)?;
        let mut row = cursor.as_stmt_ref();
        // SAFETY: No buffers are bound.
        if !found_data(unsafe { row.fetch() }, &row)? {
            return Err(anyhow!("ODBC aggregate query returned no row").into());
        }
        let mut values = [None; N];
        let mut text = vec![];
        for (i, value) in values.iter_mut().enumerate() {
            if super::value::read::<Text>(&mut row, i as u16 + 1, &mut text)? {
                *value = Some(super::convert::parse_integer(&text).ok_or_else(|| {
                    anyhow!("ODBC count or partition bound is not an exact 64-bit integer")
                })?);
            }
        }
        Ok(values)
    }
}

/// Counting semaphore for one read. Once it fails, return the original diagnostic
/// to every waiter so that a racing partition cannot hide the cause of the failure.
pub(crate) struct Limit {
    pub max: usize,
    used: Mutex<Result<usize, String>>,
    released: Condvar,
}

impl Limit {
    pub fn cancel(&self, reason: impl std::fmt::Display) {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if used.is_ok() {
            *used = Err(reason.to_string());
            self.released.notify_all();
        }
    }
}

pub(super) struct Permit(Option<Arc<Limit>>);

impl Permit {
    pub fn cancel(&self, reason: impl std::fmt::Display) {
        if let Some(limit) = &self.0 {
            limit.cancel(reason);
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(limit) = &self.0 {
            let mut used = limit.used.lock().unwrap_or_else(PoisonError::into_inner);
            if let Ok(count) = &mut *used {
                *count -= 1;
                limit.released.notify_one();
            }
        }
    }
}
