//! Tiberius-backed implementation of the MsSQL source.
//!
//! This is the original, default implementation (Phase 0/1 of the migration
//! plan tracked against sfu-db/connector-x#942). Compiled only when the
//! `src_mssql_tiberius` feature is active.

use super::driver;
use super::errors::MsSQLSourceError;
use super::options::MsSqlOptions;
use super::typesystem::{FloatN, IntN, MsSQLTypeSystem, TiberiusDateTimeUtc};
use super::EncodingErrors;
use crate::constants::DB_BUFFER_SIZE;
use crate::utils::OwningHandle;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::{count_query, CXQuery},
    utils::DummyBox,
};
use anyhow::anyhow;
use bb8_07::{Pool, PooledConnection};
use bb8_tiberius::ConnectionManager;
use chrono::{DateTime, Utc};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use fehler::{throw, throws};
use futures::StreamExt;
use log::debug;
use rust_decimal::Decimal;
use sqlparser::dialect::MsSqlDialect;
use std::collections::HashMap;
use std::sync::Arc;
use tiberius::{AuthMethod, Config, EncryptionLevel, QueryItem, QueryStream, Row};
use tokio::runtime::{Handle, Runtime};
use url::Url;
use urlencoding::decode;
use uuid_old::Uuid;

type Conn<'a> = PooledConnection<'a, ConnectionManager>;
/// Source that reads from Microsoft SQL Server through Tiberius.
pub struct MsSQLSource {
    rt: Arc<Runtime>,
    pool: Pool<ConnectionManager>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<MsSQLTypeSystem>,
    pre_execution_queries: Vec<String>,
}

/// Takes a connection from the pool and runs the pre-execution queries on it.
async fn pooled_conn<'a>(
    pool: &'a Pool<ConnectionManager>,
    pre_queries: &[String],
) -> Result<Conn<'a>, MsSQLSourceError> {
    let mut conn = pool.get().await?;
    for pre_query in pre_queries {
        conn.simple_query(pre_query.as_str())
            .await?
            .into_results()
            .await?;
    }
    Ok(conn)
}

/// Builds a `tiberius` [`Config`] from an `mssql://` connection URL.
///
/// The host may name an instance as `server\instance`. Query parameters such
/// as `encrypt`, `trusted_connection` and `trust_server_certificate` set the
/// matching options. Fails if the host contains more than one `\` or cannot
/// be percent-decoded.
#[throws(MsSQLSourceError)]
pub fn mssql_config(url: &Url) -> Config {
    let mut config = Config::new();

    let host = decode(url.host_str().unwrap_or("localhost"))?.into_owned();
    let hosts: Vec<&str> = host.split('\\').collect();
    match hosts.len() {
        1 => config.host(host),
        2 => {
            // SQL Server support instance name: `server\instance:port`
            config.host(hosts[0]);
            config.instance_name(hosts[1]);
        }
        _ => throw!(anyhow!("MsSQL hostname parse error: {}", host)),
    }
    config.port(url.port().unwrap_or(1433));
    // remove the leading "/"
    config.database(decode(&url.path()[1..])?.into_owned());
    // Using SQL Server authentication.
    #[allow(unused)]
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    #[cfg(any(windows, feature = "integrated-auth-gssapi"))]
    match params.get("trusted_connection") {
        // pefer trusted_connection if set to true
        Some(v) if super::is_trusted_connection(v) => {
            debug!("mssql auth through trusted connection!");
            config.authentication(AuthMethod::Integrated);
        }
        _ => config.authentication(credentials_auth(url)?),
    };
    #[cfg(all(not(windows), not(feature = "integrated-auth-gssapi")))]
    config.authentication(credentials_auth(url)?);

    match params.get("trust_server_certificate") {
        Some(v) if v.to_lowercase() == "true" => config.trust_cert(),
        _ => {}
    };

    if let Some(v) = params.get("trust_server_certificate_ca") {
        config.trust_cert_ca(v);
    }

    match params.get("encrypt") {
        Some(v) if v.to_lowercase() == "true" => config.encryption(EncryptionLevel::Required),
        Some(v) if v.to_lowercase() == "false" => config.encryption(EncryptionLevel::Off),
        _ => config.encryption(EncryptionLevel::NotSupported),
    };

    if let Some(appname) = params.get("appname") {
        config.application_name(decode(appname)?.into_owned());
    }

    config
}

/// Tiberius is being phased out (sfu-db/connector-x#942), so token
/// authentication is only implemented for mssql-tds. Fail loudly rather than
/// silently falling back to the URL's credentials.
#[throws(MsSQLSourceError)]
pub(crate) fn reject_unsupported_options(options: &MsSqlOptions) {
    if options.access_token().is_some() {
        throw!(anyhow!(
            "Entra ID access token support is not implemented for Tiberius"
        ));
    }
}

#[cfg(test)]
mod options_tests {
    use super::*;
    use crate::sources::mssql::random_test_token;

    #[test]
    fn tiberius_rejects_access_token_before_connecting() {
        assert!(reject_unsupported_options(&MsSqlOptions::new()).is_ok());
        let rt = Arc::new(Runtime::new().unwrap());
        let options = MsSqlOptions::new().with_access_token(random_test_token());
        let err = MsSQLSource::new_with_options(rt, "mssql://localhost/db", 1, &options)
            .err()
            .unwrap();
        assert!(err
            .to_string()
            .contains("Entra ID access token support is not implemented for Tiberius"));
    }
}

/// Authentication from the URL's username and password: SQL Server authentication, or, on
/// Windows, NTLM for a `DOMAIN\\user` login. Elsewhere Tiberius has no NTLM with explicit
/// credentials, so a domain login is rejected with an explanation (#627).
fn credentials_auth(url: &Url) -> Result<AuthMethod, MsSQLSourceError> {
    let user = decode(url.username())?.into_owned();
    let password = decode(url.password().unwrap_or(""))?.into_owned();
    // `AuthMethod::windows` needs tiberius's `winauth` feature, which is on by default.
    #[cfg(windows)]
    if user.contains('\\') {
        debug!("mssql auth through windows (NTLM) authentication");
        return Ok(AuthMethod::windows(user, password));
    }
    super::reject_domain_login(&user)?;
    debug!("mssql auth through sqlserver authentication");
    Ok(AuthMethod::sql_server(user, password))
}

impl MsSQLSource {
    /// Create a source with a pool of up to `nconn` connections.
    #[throws(MsSQLSourceError)]
    pub fn new(rt: Arc<Runtime>, conn: &str, nconn: usize) -> Self {
        Self::new_with_options(rt, conn, nconn, &MsSqlOptions::default())?
    }

    /// Same signature as the mssql-tds backend so callers stay backend-agnostic.
    /// Options Tiberius cannot honour (such as access tokens) are rejected.
    #[throws(MsSQLSourceError)]
    pub fn new_with_options(
        rt: Arc<Runtime>,
        conn: &str,
        nconn: usize,
        options: &MsSqlOptions,
    ) -> Self {
        options.validate()?;
        reject_unsupported_options(options)?;
        debug!("mssql source using driver: {:?}", driver::active_driver());
        let url = Url::parse(conn)?;
        let encoding_errors = EncodingErrors::from_url(&url)?;
        if encoding_errors != EncodingErrors::Strict {
            // Tiberius decodes character values itself, strictly, while it parses the row;
            // ConnectorX never sees the bytes, so it can't replace or drop invalid ones.
            throw!(anyhow!(
                "{}={} is not supported by the Tiberius driver, which decodes character values \
                 strictly. Use the default mssql-tds driver (`cx.mssql_driver = \"mssql-tds\"`), \
                 or read a non-Unicode column with `CAST(col AS NVARCHAR(<length>))`.",
                super::ENCODING_ERRORS,
                encoding_errors.as_str()
            ));
        }
        let config = mssql_config(&url)?;
        let connect_timeout = crate::utils::connect_timeout(&url)?;
        let manager = bb8_tiberius::ConnectionManager::new(config);
        // Connect once before building the pool. The pool connects lazily, and a failing connect
        // inside `get` is retried until bb8's 30 s timeout and then reported only as "Timed out
        // in bb8", which hides the server's error, e.g. a failed login or integrated
        // authentication without a Kerberos ticket (#432, #685). bb8 0.7 can't adopt the
        // connection, so it is closed again; the mssql-tds driver hands it to its pool.
        rt.block_on(super::with_connect_timeout(
            connect_timeout,
            bb8_07::ManageConnection::connect(&manager),
        ))??;
        let mut builder = Pool::builder().max_size(nconn as u32);
        if let Some(timeout) = connect_timeout {
            builder = builder.connection_timeout(timeout);
        }
        let pool = rt.block_on(builder.build(manager))?;

        Self {
            rt,
            pool,
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
            pre_execution_queries: vec![],
        }
    }
}

impl Source for MsSQLSource
where
    MsSQLSourcePartition: SourcePartition<TypeSystem = MsSQLTypeSystem, Error = MsSQLSourceError>,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = MsSQLSourcePartition;
    type TypeSystem = MsSQLTypeSystem;
    type Error = MsSQLSourceError;

    #[throws(MsSQLSourceError)]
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

    fn set_pre_execution_queries(&mut self, pre_execution_queries: Option<&[String]>) {
        self.pre_execution_queries = pre_execution_queries
            .map(<[String]>::to_vec)
            .unwrap_or_default();
    }

    #[throws(MsSQLSourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());

        let mut conn = self
            .rt
            .block_on(pooled_conn(&self.pool, &self.pre_execution_queries))?;
        let first_query = &self.queries[0];
        let (names, types) = match self.rt.block_on(conn.query(first_query.as_str(), &[])) {
            Ok(mut stream) => match self.rt.block_on(async { stream.columns().await }) {
                Ok(Some(columns)) => columns
                    .iter()
                    .map(|col| {
                        let ty = MsSQLTypeSystem::for_column(
                            col.name(),
                            &format!("{:?}", col.column_type()),
                            MsSQLTypeSystem::from_tiberius_type(&col.column_type()),
                        )?;
                        Ok((col.name().to_string(), ty))
                    })
                    .collect::<Result<Vec<_>, crate::errors::ConnectorXError>>()?
                    .into_iter()
                    .unzip(),
                Ok(None) => {
                    throw!(anyhow!(
                        "MsSQL returned no columns for query: {}",
                        first_query
                    ));
                }
                Err(e) => {
                    throw!(anyhow!("Error fetching columns: {}", e));
                }
            },
            Err(e) => {
                debug!(
                    "cannot get metadata for '{}', try next query: {}",
                    first_query, e
                );
                throw!(e);
            }
        };

        self.names = names;
        self.schema = types;
    }

    #[throws(MsSQLSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => {
                let cxq = CXQuery::Naked(q.clone());
                let cquery = count_query(&cxq, &MsSqlDialect {})?;
                let mut conn = self
                    .rt
                    .block_on(pooled_conn(&self.pool, &self.pre_execution_queries))?;

                let stream = self.rt.block_on(conn.query(cquery.as_str(), &[]))?;
                let row = self
                    .rt
                    .block_on(stream.into_row())?
                    .ok_or_else(|| anyhow!("MsSQL failed to get the count of query: {}", q))?;

                let row: i32 = row.get(0).ok_or(MsSQLSourceError::GetNRowsFailed)?; // the count in mssql is i32
                Some(row as usize)
            }
            None => None,
        }
    }

    fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    fn schema(&self) -> Vec<Self::TypeSystem> {
        self.schema.clone()
    }

    #[throws(MsSQLSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut ret = vec![];
        for query in self.queries {
            let mut partition =
                MsSQLSourcePartition::new(self.pool.clone(), self.rt.clone(), &query, &self.schema);
            partition.pre_execution_queries = self.pre_execution_queries.clone();
            partition.names = self.names.clone();
            ret.push(partition);
        }
        ret
    }
}

/// One partition of an [`MsSQLSource`].
pub struct MsSQLSourcePartition {
    pool: Pool<ConnectionManager>,
    rt: Arc<Runtime>,
    query: CXQuery<String>,
    schema: Vec<MsSQLTypeSystem>,
    nrows: usize,
    ncols: usize,
    pre_execution_queries: Vec<String>,
    /// Column names, for error messages; empty for a standalone partition.
    names: Vec<String>,
}

impl MsSQLSourcePartition {
    /// Create a partition that runs `query`.
    pub fn new(
        pool: Pool<ConnectionManager>,
        handle: Arc<Runtime>,
        query: &CXQuery<String>,
        schema: &[MsSQLTypeSystem],
    ) -> Self {
        Self {
            rt: handle,
            pool,
            query: query.clone(),
            schema: schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
            pre_execution_queries: vec![],
            names: vec![],
        }
    }
}

impl SourcePartition for MsSQLSourcePartition {
    type TypeSystem = MsSQLTypeSystem;
    type Parser<'a> = MsSQLSourceParser<'a>;
    type Error = MsSQLSourceError;

    #[throws(MsSQLSourceError)]
    fn result_rows(&mut self) {
        let cquery = count_query(&self.query, &MsSqlDialect {})?;
        let mut conn = self
            .rt
            .block_on(pooled_conn(&self.pool, &self.pre_execution_queries))?;

        let stream = self.rt.block_on(conn.query(cquery.as_str(), &[]))?;
        let row = self
            .rt
            .block_on(stream.into_row())?
            .ok_or_else(|| anyhow!("MsSQL failed to get the count of query: {}", self.query))?;

        let row: i32 = row.get(0).ok_or(MsSQLSourceError::GetNRowsFailed)?; // the count in mssql is i32
        self.nrows = row as usize;
    }

    #[throws(MsSQLSourceError)]
    fn parser<'a>(&'a mut self) -> Self::Parser<'a> {
        let conn = self
            .rt
            .block_on(pooled_conn(&self.pool, &self.pre_execution_queries))?;
        let rows: OwningHandle<Conn<'a>, DummyBox<QueryStream<'a>>> =
            OwningHandle::new_with_fn(Box::new(conn), |conn: *const Conn<'a>| unsafe {
                let conn = &mut *(conn as *mut Conn<'a>);

                DummyBox(
                    self.rt
                        .block_on(conn.query(self.query.as_str(), &[]))
                        .unwrap(),
                )
            });

        let mut parser = MsSQLSourceParser::new(self.rt.handle(), rows, &self.schema);
        parser.code_page_context = Some(CodePageContext {
            pool: self.pool.clone(),
            pre_execution_queries: self.pre_execution_queries.clone(),
            query: self.query.as_str().to_string(),
            columns: code_page_columns(&self.names, &self.schema),
        });
        parser
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

/// Row parser for an [`MsSQLSourcePartition`].
pub struct MsSQLSourceParser<'a> {
    rt: &'a Handle,
    iter: OwningHandle<Conn<'a>, DummyBox<QueryStream<'a>>>,
    rowbuf: Vec<Row>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    is_finished: bool,
    /// Used only to explain a value Tiberius can't decode.
    code_page_context: Option<CodePageContext>,
}

/// What [`invalid_code_page_error`] needs to name the column, collation and code page.
struct CodePageContext {
    pool: Pool<ConnectionManager>,
    pre_execution_queries: Vec<String>,
    query: String,
    /// Names of the VARCHAR, CHAR and TEXT columns, if SQL Server can't describe them.
    columns: Vec<String>,
}

/// A non-Unicode column of a result: name, collation and code page, as far as known.
type CodePageColumn = (String, Option<String>, Option<i32>);

/// Names of the columns whose values Tiberius decodes with a code page: VARCHAR, CHAR, TEXT.
fn code_page_columns(names: &[String], schema: &[MsSQLTypeSystem]) -> Vec<String> {
    names
        .iter()
        .zip(schema)
        .filter(|(_, ty)| {
            matches!(
                ty,
                MsSQLTypeSystem::Varchar(_) | MsSQLTypeSystem::Char(_) | MsSQLTypeSystem::Text(_)
            )
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// Asks SQL Server for the collation and code page of each non-Unicode column of `query`:
/// Tiberius's public column metadata has no collation. Uses a dedicated connection, as the
/// pool's may all be busy, the failed one included.
async fn describe_code_page_columns(
    context: &CodePageContext,
) -> Result<Vec<CodePageColumn>, MsSQLSourceError> {
    let mut conn = context.pool.dedicated_connection().await?;
    for pre_query in &context.pre_execution_queries {
        conn.simple_query(pre_query.as_str())
            .await?
            .into_results()
            .await?;
    }
    let rows = conn
        .query(
            "SELECT name, collation_name, \
             CAST(COLLATIONPROPERTY(collation_name, 'CodePage') AS int) \
             FROM sys.dm_exec_describe_first_result_set(@P1, NULL, 0) \
             WHERE collation_name IS NOT NULL AND system_type_name NOT LIKE 'n%' \
             ORDER BY column_ordinal",
            &[&context.query.as_str()],
        )
        .await?
        .into_first_result()
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            (
                row.get::<&str, _>(0).unwrap_or_default().to_string(),
                row.get::<&str, _>(1).map(str::to_string),
                row.get::<i32, _>(2),
            )
        })
        .collect())
}

/// Explains Tiberius's `Encoding error: invalid sequence`, which names neither the column
/// nor the code page (#620).
fn invalid_code_page_error(detail: &str, columns: &[CodePageColumn]) -> MsSQLSourceError {
    let describe = |(name, collation, code_page): &CodePageColumn| {
        let about: Vec<String> = [
            collation.as_ref().map(|c| format!("collation {c}")),
            code_page.map(|cp| format!("code page {cp}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if about.is_empty() {
            format!("`{name}`")
        } else {
            format!("`{name}` ({})", about.join(", "))
        }
    };
    let (columns, name) = match columns {
        [] => ("a VARCHAR, CHAR or TEXT column".to_string(), "<column>"),
        [one] => (format!("column {}", describe(one)), one.0.as_str()),
        many => (
            format!(
                "one of the columns {}",
                many.iter().map(describe).collect::<Vec<_>>().join(", ")
            ),
            "<column>",
        ),
    };
    anyhow!(
        "MsSQL: {columns} holds a value that is not valid in its collation's code page \
         (Tiberius: {detail}). Such bytes usually come from an application that stored \
         another encoding in a non-Unicode VARCHAR, CHAR or TEXT column. {}",
        super::invalid_code_page_hint(name)
    )
    .into()
}

impl<'a> MsSQLSourceParser<'a> {
    /// Turns Tiberius's bare encoding error into one naming the column, its collation and
    /// code page, and the ways around it. Other errors pass unchanged.
    fn explain(&self, err: tiberius::error::Error) -> MsSQLSourceError {
        // `Error::Encoding` also reports a collation Tiberius has no code page for.
        let tiberius::error::Error::Encoding(detail) = &err else {
            return err.into();
        };
        if !detail.contains("invalid sequence") {
            return err.into();
        }
        let Some(context) = &self.code_page_context else {
            return invalid_code_page_error(detail, &[]);
        };
        // The timer must be created inside the runtime.
        let described = self.rt.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                describe_code_page_columns(context),
            )
            .await
        });
        let columns = match described {
            Ok(Ok(columns)) if !columns.is_empty() => columns,
            other => {
                debug!(
                    "cannot describe the columns of '{}': {other:?}",
                    context.query
                );
                context
                    .columns
                    .iter()
                    .map(|name| (name.clone(), None, None))
                    .collect()
            }
        };
        invalid_code_page_error(detail, &columns)
    }

    fn new(
        rt: &'a Handle,
        iter: OwningHandle<Conn<'a>, DummyBox<QueryStream<'a>>>,
        schema: &[MsSQLTypeSystem],
    ) -> Self {
        Self {
            rt,
            iter,
            rowbuf: Vec::with_capacity(DB_BUFFER_SIZE),
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            is_finished: false,
            code_page_context: None,
        }
    }

    #[throws(MsSQLSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl<'a> PartitionParser<'a> for MsSQLSourceParser<'a> {
    type TypeSystem = MsSQLTypeSystem;
    type Error = MsSQLSourceError;

    #[throws(MsSQLSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        let remaining_rows = self.rowbuf.len() - self.current_row;
        if remaining_rows > 0 {
            return (remaining_rows, self.is_finished);
        } else if self.is_finished {
            return (0, self.is_finished);
        }

        if !self.rowbuf.is_empty() {
            self.rowbuf.drain(..);
        }

        for _ in 0..DB_BUFFER_SIZE {
            if let Some(item) = self.rt.block_on(self.iter.next()) {
                match item.map_err(|e| self.explain(e))? {
                    QueryItem::Row(row) => self.rowbuf.push(row),
                    _ => continue,
                }
            } else {
                self.is_finished = true;
                break;
            }
        }
        self.current_row = 0;
        self.current_col = 0;
        (self.rowbuf.len(), self.is_finished)
    }
}

macro_rules! impl_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for MsSQLSourceParser<'a> {
                type Error = MsSQLSourceError;

                #[throws(MsSQLSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    let res = self.rowbuf[ridx].get(cidx).ok_or_else(|| anyhow!("MsSQL get None at position: ({}, {})", ridx, cidx))?;
                    res
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for MsSQLSourceParser<'a> {
                type Error = MsSQLSourceError;

                #[throws(MsSQLSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    let res = self.rowbuf[ridx].get(cidx);
                    res
                }
            }
        )+
    };
}

impl_produce!(
    u8,
    i16,
    i32,
    i64,
    IntN,
    f32,
    f64,
    FloatN,
    bool,
    &'r str,
    &'r [u8],
    Uuid,
    Decimal,
    NaiveDateTime,
    NaiveDate,
    NaiveTime,
);

impl<'r, 'a> Produce<'r, DateTime<Utc>> for MsSQLSourceParser<'a> {
    type Error = MsSQLSourceError;

    #[throws(MsSQLSourceError)]
    fn produce(&'r mut self) -> DateTime<Utc> {
        let (ridx, cidx) = self.next_loc()?;
        let value: TiberiusDateTimeUtc = self.rowbuf[ridx]
            .try_get(cidx)?
            .ok_or_else(|| anyhow!("MsSQL get None at position: ({}, {})", ridx, cidx))?;
        value.0
    }
}

impl<'r, 'a> Produce<'r, Option<DateTime<Utc>>> for MsSQLSourceParser<'a> {
    type Error = MsSQLSourceError;

    #[throws(MsSQLSourceError)]
    fn produce(&'r mut self) -> Option<DateTime<Utc>> {
        let (ridx, cidx) = self.next_loc()?;
        let value: Option<TiberiusDateTimeUtc> = self.rowbuf[ridx].try_get(cidx)?;
        value.map(|v| v.0)
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn domain_login_is_rejected_with_an_explanation() {
        for query in ["", "?trusted_connection=false"] {
            let url = Url::parse(&format!("mssql://DOMAIN%5Cuser:pw@localhost/db{query}")).unwrap();
            let err = mssql_config(&url)
                .err()
                .expect("DOMAIN\\user must be rejected");
            let msg = err.to_string();
            assert!(msg.contains("`DOMAIN\\user`"), "{msg}");
            assert!(msg.contains("Windows domain (NTLM) login"), "{msg}");
        }
    }

    #[test]
    fn sql_server_login_is_unchanged() {
        let url = Url::parse("mssql://user:p%40ss@localhost/db").unwrap();
        assert!(mssql_config(&url).is_ok());
    }

    #[test]
    fn trusted_connection_without_credentials_is_unchanged() {
        let url = Url::parse("mssql://localhost/db?trusted_connection=true").unwrap();
        assert!(mssql_config(&url).is_ok());
    }

    #[test]
    fn credentials_select_sql_server_auth() {
        let url = Url::parse("mssql://user:p%40ss@localhost/db").unwrap();
        assert_eq!(
            credentials_auth(&url).unwrap(),
            AuthMethod::sql_server("user", "p@ss")
        );
    }

    #[cfg(windows)]
    #[test]
    fn domain_login_uses_windows_auth() {
        let url = Url::parse("mssql://DOMAIN%5Cuser:pw@localhost/db").unwrap();
        assert_eq!(
            credentials_auth(&url).unwrap(),
            AuthMethod::windows("DOMAIN\\user", "pw")
        );
    }
}
