//! Source implementation for [TDengine](https://github.com/taosdata/TDengine).
//!
//! Queries go to the REST endpoint of taosAdapter (`/rest/sql`, port 6041 by default), so
//! neither the native client library (`libtaos`) nor a WebSocket stack is needed. taosAdapter
//! answers each query with one JSON document holding the column names, their types and all
//! rows; ConnectorX parallelises large reads by partitioning the query.

mod errors;
mod typesystem;

pub use self::errors::TDengineSourceError;
pub use self::typesystem::TDengineTypeSystem;

use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::{count_query, limit0_query, CXQuery},
};
use base64::Engine;
use chrono::{DateTime, Utc};
use fehler::{throw, throws};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use sqlparser::dialect::GenericDialect;
use std::io::BufReader;
use std::str::FromStr;
use std::sync::Arc;
use url::Url;

/// Port taosAdapter listens on unless the URL names another one.
pub const DEFAULT_PORT: u16 = 6041;
const DEFAULT_USER: &str = "root";
const DEFAULT_PASSWORD: &str = "taosdata";
/// URL query parameters handed on to taosAdapter.
const FORWARDED_PARAMS: &[&str] = &["tz", "token"];

/// Whether a `taos…://` URL scheme asks for TLS: `taos+https`, `taos+wss`, `taosws+https`,
/// `taosws+wss` and `taoswss` do, `taos`, `taosws` and `taos+ws` don't.
fn scheme_uses_tls(scheme: &str) -> bool {
    scheme == "taoswss" || scheme.ends_with("+https") || scheme.ends_with("+wss")
}

/// Undo the percent-encoding of a URL component (user, password, database).
#[throws(TDengineSourceError)]
fn decode(component: &str) -> String {
    urlencoding::decode(component)?.into_owned()
}

/// HTTP client for the REST interface of taosAdapter.
#[derive(Debug)]
pub struct TDengineClient {
    agent: ureq::Agent,
    endpoint: Url,
    authorization: Option<String>,
}

/// One answer of taosAdapter.
#[derive(Debug, Default)]
pub struct TDengineResult {
    /// Column names.
    pub names: Vec<String>,
    /// Column type names as TDengine spells them (`INT UNSIGNED`, `DECIMAL(10,3)`, ...).
    pub types: Vec<String>,
    /// The rows, one JSON value per column.
    pub data: Vec<Vec<Value>>,
}

#[derive(Deserialize)]
struct RawResult {
    code: i64,
    #[serde(default)]
    desc: Option<String>,
    #[serde(default)]
    column_meta: Vec<Vec<Value>>,
    #[serde(default)]
    data: Vec<Vec<Value>>,
}

impl TDengineClient {
    /// Build a client from a `taos://user:password@host:port/database?tz=...` URL.
    ///
    /// Without credentials TDengine's defaults (`root`/`taosdata`) are used; a `token` parameter
    /// (TDengine Cloud) replaces them. A `tz` parameter is handed on to taosAdapter, where it
    /// sets the time zone of the session.
    #[throws(TDengineSourceError)]
    pub fn from_url(url: &Url) -> Self {
        let tls = scheme_uses_tls(url.scheme());
        let host = url.host_str().unwrap_or("localhost");
        let port = url.port().unwrap_or(if tls { 443 } else { DEFAULT_PORT });
        let mut endpoint = Url::parse(&format!(
            "{}://{}:{}/rest/sql",
            if tls { "https" } else { "http" },
            host,
            port
        ))?;
        let database = url
            .path_segments()
            .and_then(|mut segments| segments.find(|s| !s.is_empty()))
            .map(decode)
            .transpose()?;
        if let Some(database) = database {
            endpoint
                .path_segments_mut()
                .map_err(|_| TDengineSourceError::BadResponse("invalid endpoint".into()))?
                .push(&database);
        }

        let mut has_token = false;
        {
            let mut pairs = endpoint.query_pairs_mut();
            for (key, value) in url.query_pairs() {
                if FORWARDED_PARAMS.contains(&key.as_ref()) {
                    has_token |= key == "token";
                    pairs.append_pair(&key, &value);
                }
            }
        }
        if endpoint.query() == Some("") {
            endpoint.set_query(None);
        }

        let authorization = if has_token && url.username().is_empty() {
            None
        } else {
            let (user, password) = match url.username() {
                "" => (DEFAULT_USER.to_string(), DEFAULT_PASSWORD.to_string()),
                user => (decode(user)?, decode(url.password().unwrap_or(""))?),
            };
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            Some(format!("Basic {encoded}"))
        };

        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();

        Self {
            agent,
            endpoint,
            authorization,
        }
    }

    /// The REST endpoint queries are sent to.
    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }

    /// Run one SQL statement and return its whole result.
    #[throws(TDengineSourceError)]
    pub fn query(&self, sql: &str) -> TDengineResult {
        let mut request = self.agent.post(self.endpoint.as_str());
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let response = request.send(sql).map_err(Box::new)?;
        let status = response.status();
        let reader = BufReader::new(response.into_body().into_reader());
        let raw: RawResult = match serde_json::from_reader(reader) {
            Ok(raw) => raw,
            Err(e) => throw!(TDengineSourceError::BadResponse(format!(
                "HTTP {status}, body is not a TDengine result: {e}"
            ))),
        };
        if raw.code != 0 {
            throw!(TDengineSourceError::Server {
                code: raw.code,
                desc: raw.desc.unwrap_or_default(),
            });
        }
        let mut result = TDengineResult {
            data: raw.data,
            ..Default::default()
        };
        for meta in raw.column_meta {
            match (meta.first(), meta.get(1)) {
                (Some(Value::String(name)), Some(Value::String(ty))) => {
                    result.names.push(name.clone());
                    result.types.push(ty.clone());
                }
                _ => throw!(TDengineSourceError::BadResponse(format!(
                    "column_meta entry {meta:?}"
                ))),
            }
        }
        result
    }

    /// Run a `COUNT(*)` query and return the count.
    #[throws(TDengineSourceError)]
    fn count(&self, query: &CXQuery<String>) -> usize {
        let cquery = count_query(query, &GenericDialect {})?;
        let result = self.query(cquery.as_str())?;
        match result.data.first().and_then(|row| row.first()) {
            None => 0,
            Some(value) => value
                .as_u64()
                .ok_or_else(|| TDengineSourceError::BadResponse(format!("row count {value}")))?
                as usize,
        }
    }
}

/// Source that reads from TDengine through taosAdapter's REST interface.
pub struct TDengineSource {
    client: Arc<TDengineClient>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<TDengineTypeSystem>,
}

impl TDengineSource {
    /// Connect to the server given by a `taos://` (or `taosws://`) URL.
    #[throws(TDengineSourceError)]
    pub fn new(conn: &str) -> Self {
        let url = Url::parse(conn)?;
        Self {
            client: Arc::new(TDengineClient::from_url(&url)?),
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
        }
    }
}

impl Source for TDengineSource
where
    TDengineSourcePartition:
        SourcePartition<TypeSystem = TDengineTypeSystem, Error = TDengineSourceError>,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = TDengineSourcePartition;
    type TypeSystem = TDengineTypeSystem;
    type Error = TDengineSourceError;

    #[throws(TDengineSourceError)]
    fn set_data_order(&mut self, data_order: DataOrder) {
        if !matches!(data_order, DataOrder::RowMajor) {
            throw!(ConnectorXError::UnsupportedDataOrder(data_order));
        }
    }

    fn set_queries<Q: ToString>(&mut self, queries: &[CXQuery<Q>]) {
        self.queries = queries.iter().map(|q| q.map(Q::to_string)).collect();
    }

    fn set_origin_query(&mut self, query: Option<String>) {
        self.origin_query = query;
    }

    #[throws(TDengineSourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());
        let l0query = limit0_query(&self.queries[0], &GenericDialect {})?;
        let result = self.client.query(l0query.as_str())?;
        self.schema = result
            .types
            .iter()
            .map(|t| TDengineTypeSystem::from_type_name(t))
            .collect();
        self.names = result.names;
    }

    #[throws(TDengineSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => Some(self.client.count(&CXQuery::Naked(q.clone()))?),
            None => None,
        }
    }

    fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    fn schema(&self) -> Vec<Self::TypeSystem> {
        self.schema.clone()
    }

    #[throws(TDengineSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        self.queries
            .into_iter()
            .map(|query| TDengineSourcePartition {
                client: self.client.clone(),
                query,
                ncols: self.schema.len(),
                nrows: 0,
            })
            .collect()
    }
}

/// One partition of a [`TDengineSource`].
pub struct TDengineSourcePartition {
    client: Arc<TDengineClient>,
    query: CXQuery<String>,
    ncols: usize,
    nrows: usize,
}

impl SourcePartition for TDengineSourcePartition {
    type TypeSystem = TDengineTypeSystem;
    type Parser<'a> = TDengineSourceParser<'a>;
    type Error = TDengineSourceError;

    #[throws(TDengineSourceError)]
    fn result_rows(&mut self) {
        self.nrows = self.client.count(&self.query)?;
    }

    #[throws(TDengineSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        TDengineSourceParser {
            client: &self.client,
            query: &self.query,
            rows: vec![],
            ncols: self.ncols,
            current_row: 0,
            current_col: 0,
            is_finished: false,
        }
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

/// Row parser for a TDengine partition. The whole result of the partition's query arrives in
/// one response, so the first `fetch_next` returns every row.
pub struct TDengineSourceParser<'a> {
    client: &'a TDengineClient,
    query: &'a CXQuery<String>,
    rows: Vec<Vec<Value>>,
    ncols: usize,
    current_row: usize,
    current_col: usize,
    is_finished: bool,
}

impl<'a> TDengineSourceParser<'a> {
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }

    /// Move the next value out of the row buffer and convert it.
    fn next_value<T: FromTDengine>(&mut self) -> Result<Option<T>, TDengineSourceError> {
        let (row, col) = self.next_loc();
        let value = std::mem::take(&mut self.rows[row][col]);
        T::from_value(value).map_err(|value| TDengineSourceError::BadValue {
            value,
            ty: std::any::type_name::<T>(),
            row,
            col,
        })
    }
}

impl<'a> PartitionParser<'a> for TDengineSourceParser<'a> {
    type TypeSystem = TDengineTypeSystem;
    type Error = TDengineSourceError;

    #[throws(TDengineSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        if self.is_finished {
            return (0, true);
        }
        let result = self.client.query(self.query.as_str())?;
        if let Some(row) = result.data.iter().find(|row| row.len() != self.ncols) {
            throw!(TDengineSourceError::BadResponse(format!(
                "expected rows of {} values, got {}",
                self.ncols,
                row.len()
            )));
        }
        self.rows = result.data;
        self.current_row = 0;
        self.is_finished = true;
        (self.rows.len(), true)
    }
}

/// Conversion of a JSON value from a taosAdapter result to a Rust value. `Ok(None)` is SQL
/// `NULL`; on a mismatch the value is handed back as text for the error message.
pub trait FromTDengine: Sized {
    /// Convert `value`.
    fn from_value(value: Value) -> Result<Option<Self>, String>;
}

fn mismatch<T>(value: &Value) -> Result<T, String> {
    Err(value.to_string())
}

macro_rules! impl_from_int {
    ($($t:ty),+) => {
        $(
            impl FromTDengine for $t {
                fn from_value(value: Value) -> Result<Option<Self>, String> {
                    let parsed = match &value {
                        Value::Null => return Ok(None),
                        Value::Number(n) => n
                            .as_i64()
                            .and_then(|v| <$t>::try_from(v).ok())
                            .or_else(|| n.as_u64().and_then(|v| <$t>::try_from(v).ok())),
                        _ => None,
                    };
                    parsed.map(Some).ok_or_else(|| value.to_string())
                }
            }
        )+
    };
}

impl_from_int!(i8, i16, i32, i64, u8, u16, u32, u64);

macro_rules! impl_from_float {
    ($($t:ty),+) => {
        $(
            impl FromTDengine for $t {
                fn from_value(value: Value) -> Result<Option<Self>, String> {
                    match &value {
                        Value::Null => Ok(None),
                        Value::Number(n) => match n.as_f64() {
                            Some(v) => Ok(Some(v as $t)),
                            None => mismatch(&value),
                        },
                        // Not finite numbers have no JSON spelling; accept them as text.
                        Value::String(s) => s.parse::<$t>().map(Some).or_else(|_| mismatch(&value)),
                        _ => mismatch(&value),
                    }
                }
            }
        )+
    };
}

impl_from_float!(f32, f64);

impl FromTDengine for bool {
    fn from_value(value: Value) -> Result<Option<Self>, String> {
        match &value {
            Value::Null => Ok(None),
            Value::Bool(b) => Ok(Some(*b)),
            Value::Number(n) if n.as_i64() == Some(0) => Ok(Some(false)),
            Value::Number(n) if n.as_i64() == Some(1) => Ok(Some(true)),
            _ => mismatch(&value),
        }
    }
}

impl FromTDengine for Decimal {
    fn from_value(value: Value) -> Result<Option<Self>, String> {
        let text = match &value {
            Value::Null => return Ok(None),
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return mismatch(&value),
        };
        Decimal::from_str(&text)
            .or_else(|_| Decimal::from_scientific(&text))
            .map(Some)
            .or_else(|_| mismatch(&value))
    }
}

impl FromTDengine for DateTime<Utc> {
    /// taosAdapter writes timestamps as RFC 3339 text with as many fractional digits as the
    /// database precision has (3, 6 or 9) and the session's UTC offset.
    fn from_value(value: Value) -> Result<Option<Self>, String> {
        match &value {
            Value::Null => Ok(None),
            Value::String(s) => DateTime::parse_from_rfc3339(s)
                .map(|t| Some(t.with_timezone(&Utc)))
                .or_else(|_| mismatch(&value)),
            _ => mismatch(&value),
        }
    }
}

impl FromTDengine for String {
    /// Text as it is; anything else (the objects of a `JSON` tag) as its JSON text.
    fn from_value(value: Value) -> Result<Option<Self>, String> {
        match value {
            Value::Null => Ok(None),
            Value::String(s) => Ok(Some(s)),
            other => Ok(Some(other.to_string())),
        }
    }
}

impl FromTDengine for Vec<u8> {
    /// taosAdapter writes `VARBINARY` and `GEOMETRY` values as hex text.
    fn from_value(value: Value) -> Result<Option<Self>, String> {
        match &value {
            Value::Null => Ok(None),
            Value::String(s) => hex::decode(s).map(Some).or_else(|_| mismatch(&value)),
            _ => mismatch(&value),
        }
    }
}

macro_rules! impl_produce {
    ($($t:ty),+ $(,)?) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for TDengineSourceParser<'a> {
                type Error = TDengineSourceError;

                #[throws(TDengineSourceError)]
                fn produce(&'r mut self) -> $t {
                    match self.next_value::<$t>()? {
                        Some(v) => v,
                        None => throw!(ConnectorXError::cannot_produce::<$t>(Some(
                            "NULL in a non-nullable column".into()
                        ))),
                    }
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for TDengineSourceParser<'a> {
                type Error = TDengineSourceError;

                #[throws(TDengineSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    self.next_value::<$t>()?
                }
            }
        )+
    };
}

impl_produce!(
    bool,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64,
    Decimal,
    DateTime<Utc>,
    String,
    Vec<u8>,
);

/// Strip what may end a statement but cannot end a subquery.
fn trim_statement(query: &str) -> &str {
    query.trim().trim_end_matches(';').trim_end()
}

/// The column name a partition column refers to in the result: `t.col` and quoted names are
/// reduced to the bare name.
fn bare_column_name(col: &str) -> &str {
    let last = col.rsplit('.').next().unwrap_or(col).trim();
    last.trim_matches(|c| c == '`' || c == '"')
}

/// Minimum and maximum of `col` in the result of `query`, for partitioning.
///
/// TDengine has no `MIN`/`MAX` for `TIMESTAMP`, so a timestamp column is cast to `BIGINT`, its
/// value in the database precision (ms, µs or ns since the epoch); partition queries then
/// compare it with integers, which TDengine accepts. Floating-point ranges are widened to whole
/// numbers. Other column types are rejected.
#[throws(TDengineSourceError)]
pub fn get_partition_range(conn: &Url, query: &str, col: &str) -> (i64, i64) {
    let client = TDengineClient::from_url(conn)?;
    let query = trim_statement(query);

    let l0query = limit0_query(&CXQuery::Naked(query.to_string()), &GenericDialect {})?;
    let meta = client.query(l0query.as_str())?;
    let wanted = bare_column_name(col);
    let idx = meta
        .names
        .iter()
        .position(|n| n.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "partition column {col} is not in the result of the query (columns: {})",
                meta.names.join(", ")
            )
        })?;
    let ty = TDengineTypeSystem::from_type_name(&meta.types[idx]);
    if !ty.is_partitionable() {
        throw!(anyhow::anyhow!(
            "cannot partition on column {col} of type {}: use an integer, floating-point or \
             TIMESTAMP column",
            meta.types[idx]
        ));
    }

    let col_ref = format!("CXTMPTAB_RANGE.{wanted}");
    let expr = if matches!(ty, TDengineTypeSystem::Timestamp(_)) {
        format!("CAST({col_ref} AS BIGINT)")
    } else {
        col_ref
    };
    let range_query = format!("SELECT MIN({expr}), MAX({expr}) FROM ({query}) AS CXTMPTAB_RANGE");
    let result = client.query(&range_query)?;

    let Some(row) = result.data.first() else {
        // TDengine returns no row at all for an aggregate over nothing.
        return Ok((0, 0));
    };
    let bound = |value: Option<&Value>, upper: bool| -> Result<i64, TDengineSourceError> {
        let value = value.unwrap_or(&Value::Null);
        match value {
            Value::Null => Ok(0),
            Value::Number(n) => {
                if let Some(v) = n.as_i64() {
                    return Ok(v);
                }
                if let Some(v) = n.as_f64().filter(|v| v.is_finite() && !n.is_u64()) {
                    let v = if upper { v.ceil() } else { v.floor() };
                    if v >= i64::MIN as f64 && v < i64::MAX as f64 {
                        return Ok(v as i64);
                    }
                }
                Err(anyhow::anyhow!(
                    "the range of partition column {col} does not fit in a 64-bit integer: {n}"
                )
                .into())
            }
            other => Err(TDengineSourceError::BadResponse(format!(
                "partition range value {other}"
            ))),
        }
    };
    (bound(row.first(), false)?, bound(row.get(1), true)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn client(url: &str) -> TDengineClient {
        TDengineClient::from_url(&Url::parse(url).unwrap()).unwrap()
    }

    #[test]
    fn builds_the_rest_endpoint_from_the_url() {
        for (url, endpoint) in [
            ("taos://h", "http://h:6041/rest/sql"),
            ("taos://u:p@h:7041/db", "http://h:7041/rest/sql/db"),
            ("taosws://h/db/", "http://h:6041/rest/sql/db"),
            ("taos+ws://h/db", "http://h:6041/rest/sql/db"),
            ("taos+https://h/db", "https://h/rest/sql/db"),
            ("taoswss://h:6041/db", "https://h:6041/rest/sql/db"),
            ("taosws+wss://h/db", "https://h/rest/sql/db"),
            ("taos://h/my%20db", "http://h:6041/rest/sql/my%20db"),
            (
                "taos://h/db?tz=Asia%2FShanghai&other=1",
                "http://h:6041/rest/sql/db?tz=Asia%2FShanghai",
            ),
            ("taos://[::1]/db", "http://[::1]:6041/rest/sql/db"),
        ] {
            assert_eq!(client(url).endpoint().as_str(), endpoint, "{url}");
        }
    }

    #[test]
    fn authenticates_with_basic_auth_or_a_token() {
        let basic = |user_pass: &str| {
            Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(user_pass)
            ))
        };
        assert_eq!(client("taos://h/db").authorization, basic("root:taosdata"));
        assert_eq!(client("taos://u:p@h/db").authorization, basic("u:p"));
        assert_eq!(client("taos://u@h/db").authorization, basic("u:"));
        // Reserved characters in the password are percent-decoded.
        assert_eq!(
            client("taos://u:p%40s%3Aw@h/db").authorization,
            basic("u:p@s:w")
        );
        // A token replaces the default credentials but not explicit ones.
        let token = client("taos+https://cloud.example/db?token=abc");
        assert_eq!(token.authorization, None);
        assert_eq!(token.endpoint().query(), Some("token=abc"));
        assert_eq!(
            client("taos://u:p@h/db?token=abc").authorization,
            basic("u:p")
        );
    }

    #[test]
    fn converts_values() {
        assert_eq!(i8::from_value(json!(-128)), Ok(Some(-128)));
        assert!(i8::from_value(json!(128)).is_err());
        assert_eq!(
            u64::from_value(json!(18446744073709551614u64)),
            Ok(Some(18446744073709551614))
        );
        assert!(u32::from_value(json!(-1)).is_err());
        assert_eq!(i64::from_value(Value::Null), Ok(None));
        assert_eq!(f32::from_value(json!(1.5)), Ok(Some(1.5)));
        assert_eq!(f64::from_value(json!(2)), Ok(Some(2.0)));
        assert!(f64::from_value(json!("NaN")).unwrap().unwrap().is_nan());
        assert_eq!(bool::from_value(json!(true)), Ok(Some(true)));
        assert!(bool::from_value(json!("x")).is_err());
        assert_eq!(
            Decimal::from_value(json!("1234567890123456789012.50000")),
            Ok(Some(Decimal::from_str("1234567890123456789012.5").unwrap()))
        );
        assert_eq!(
            String::from_value(json!({"k": 1})),
            Ok(Some(r#"{"k":1}"#.to_string()))
        );
        assert_eq!(String::from_value(json!("nä")), Ok(Some("nä".into())));
        assert_eq!(
            Vec::<u8>::from_value(json!("0102ff")),
            Ok(Some(vec![1, 2, 255]))
        );
        assert!(Vec::<u8>::from_value(json!("xyz")).is_err());
    }

    #[test]
    fn converts_timestamps_of_every_precision() {
        let ts = |s: &str| DateTime::<Utc>::from_value(json!(s)).unwrap().unwrap();
        assert_eq!(
            ts("2024-01-01T00:00:00.123Z").timestamp_nanos_opt(),
            Some(1_704_067_200_123_000_000)
        );
        assert_eq!(
            ts("2024-01-01T00:00:00.123456Z").timestamp_nanos_opt(),
            Some(1_704_067_200_123_456_000)
        );
        assert_eq!(
            ts("2024-01-01T08:00:00.123456789+08:00").timestamp_nanos_opt(),
            Some(1_704_067_200_123_456_789)
        );
        assert!(DateTime::<Utc>::from_value(json!(1704067200)).is_err());
    }

    #[test]
    fn reduces_partition_columns_to_bare_names() {
        assert_eq!(bare_column_name("ts"), "ts");
        assert_eq!(bare_column_name("t.ts"), "ts");
        assert_eq!(bare_column_name("`ts`"), "ts");
        assert_eq!(trim_statement(" select 1 ;\n"), "select 1");
    }
}
