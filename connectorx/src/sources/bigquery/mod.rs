//! Source implementation for Google BigQuery

mod errors;
mod typesystem;

pub use self::errors::BigQuerySourceError;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::{count_query, limit0_query, CXQuery},
};
use anyhow::anyhow;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use fehler::{throw, throws};
use gcp_bigquery_client::{
    model::{
        get_query_results_parameters::GetQueryResultsParameters,
        get_query_results_response::GetQueryResultsResponse,
        query_request::QueryRequest,
        query_response::{QueryResponse, ResultSet},
    },
    Client,
};
use sqlparser::dialect::Dialect;
use std::sync::Arc;
use tokio::runtime::Runtime;
pub use typesystem::BigQueryTypeSystem;
use url::Url;

/// SQL dialect for BigQuery (backtick-quoted identifiers, `-` allowed in names).
#[derive(Debug)]
pub struct BigQueryDialect {}

impl Dialect for BigQueryDialect {
    // See https://cloud.google.com/bigquery/docs/reference/standard-sql/lexical
    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        ch == '`'
    }

    fn is_identifier_start(&self, ch: char) -> bool {
        ch.is_ascii_lowercase() || ch.is_ascii_uppercase() || ch == '_' || ch == '-'
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        self.is_identifier_start(ch) || ch.is_ascii_digit()
    }
}

/// How long one `getQueryResults` call waits for a running job, in milliseconds.
const POLL_TIMEOUT_MS: i32 = 10_000;

/// Run `sql` and wait until BigQuery has finished it.
///
/// `jobs.query` returns after about 10 s even when the query is still running.
/// That response has `jobComplete: false` and carries no schema, rows or row
/// count, so callers that read them failed with `TableSchema is none` on any
/// query slower than that, e.g. one with a join (#889). Poll `getQueryResults`
/// until the job is complete; each call waits up to [`POLL_TIMEOUT_MS`] on the
/// server, so the loop does not spin.
#[throws(BigQuerySourceError)]
async fn query_to_completion(client: &Client, project_id: &str, sql: &str) -> QueryResponse {
    let job = client.job();
    let mut resp = job.query(project_id, QueryRequest::new(sql)).await?;
    while resp.job_complete == Some(false) {
        let job_ref = resp
            .job_reference
            .as_ref()
            .ok_or_else(|| anyhow!("job_reference is none for an unfinished query"))?;
        let params = GetQueryResultsParameters {
            format_options: None,
            location: job_ref.location.clone(),
            max_results: None,
            page_token: None,
            start_index: None,
            timeout_ms: Some(POLL_TIMEOUT_MS),
        };
        resp = job
            .get_query_results(
                job_ref.project_id.as_deref().unwrap_or(project_id),
                job_ref
                    .job_id
                    .as_ref()
                    .ok_or_else(|| anyhow!("job_id is none"))?
                    .as_str(),
                params,
            )
            .await?
            .into();
    }
    resp
}

/// Source that reads from Google BigQuery.
pub struct BigQuerySource {
    rt: Arc<Runtime>,
    client: Arc<Client>,
    project_id: String,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<BigQueryTypeSystem>,
}

/// The file named by a URL path: percent-decoded and, on Windows, without the
/// slash in front of a drive letter (`/C:/key.json`).
fn key_file_path(path: &str, windows: bool) -> Result<String, std::string::FromUtf8Error> {
    let path = urlencoding::decode(path)?.into_owned();
    let drive = matches!(path.as_bytes(), [b'/', letter, b':', ..] if letter.is_ascii_alphabetic());
    Ok(if windows && drive {
        path[1..].to_string()
    } else {
        path
    })
}

impl BigQuerySource {
    /// Connect to BigQuery.
    ///
    /// - `bigquery:///path/to/key.json`: the service account key file named by the
    ///   path; the project is the key's `project_id`.
    /// - `bigquery://?project_id=my-project`, or `bigquery://` with
    ///   `GOOGLE_CLOUD_PROJECT` set: application default credentials, i.e. the
    ///   file named by `GOOGLE_APPLICATION_CREDENTIALS`, or the metadata server on
    ///   Google Cloud (#499).
    #[throws(BigQuerySourceError)]
    pub fn new(rt: Arc<Runtime>, conn: &str) -> Self {
        let url = Url::parse(conn)?;
        let sa_key_path = key_file_path(url.path(), cfg!(windows)).map_err(anyhow::Error::from)?;
        let sa_key_path = sa_key_path.as_str();
        let (client, project_id) = if sa_key_path.is_empty() {
            let project_id = adc_project_id(&url, std::env::var("GOOGLE_CLOUD_PROJECT").ok())?;
            let client =
                rt.block_on(gcp_bigquery_client::Client::from_application_default_credentials())?;
            (client, project_id)
        } else {
            let client = rt.block_on(
                gcp_bigquery_client::Client::from_service_account_key_file(sa_key_path),
            )?;
            let auth_data = std::fs::read_to_string(sa_key_path)?;
            let auth_json: serde_json::Value = serde_json::from_str(&auth_data)?;
            let project_id = auth_json
                .get("project_id")
                .ok_or_else(|| anyhow!("Cannot get project_id from auth file"))?
                .as_str()
                .ok_or_else(|| anyhow!("Cannot get project_id as string from auth file"))?
                .to_string();
            (client, project_id)
        };
        Self {
            rt,
            client: Arc::new(client),
            project_id,
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
        }
    }
}

/// The project to bill queries to when connecting with application default
/// credentials: the URL's `project_id` parameter, else `GOOGLE_CLOUD_PROJECT`.
fn adc_project_id(url: &Url, env_project: Option<String>) -> Result<String, BigQuerySourceError> {
    url.query_pairs()
        .find(|(k, _)| k == "project_id")
        .map(|(_, v)| v.into_owned())
        .or(env_project)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "a bigquery:// URL without a key file uses application default credentials \
                 and needs a project: add ?project_id=<project> or set GOOGLE_CLOUD_PROJECT"
            )
            .into()
        })
}

impl Source for BigQuerySource
where
    BigQuerySourcePartition:
        SourcePartition<TypeSystem = BigQueryTypeSystem, Error = BigQuerySourceError>,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = BigQuerySourcePartition;
    type TypeSystem = BigQueryTypeSystem;
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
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

    #[throws(BigQuerySourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());
        for query in self.queries.iter() {
            let l1query = limit0_query(query, &BigQueryDialect {})?;
            let rs = self.rt.block_on(query_to_completion(
                &self.client,
                self.project_id.as_str(),
                l1query.as_str(),
            ))?;
            let fields = rs
                .schema
                .as_ref()
                .ok_or_else(|| anyhow!("TableSchema is none"))?
                .fields
                .as_ref()
                .ok_or_else(|| anyhow!("TableFieldSchema is none"))?;
            self.names = fields.iter().map(|col| col.name.clone()).collect();
            self.schema = fields
                .iter()
                .map(BigQueryTypeSystem::from_field)
                .collect::<Result<_, _>>()?;
        }
    }

    #[throws(BigQuerySourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => {
                let cxq = CXQuery::Naked(q.clone());
                let cquery = count_query(&cxq, &BigQueryDialect {})?;
                let mut rs = ResultSet::new_from_query_response(self.rt.block_on(
                    query_to_completion(&self.client, self.project_id.as_str(), cquery.as_str()),
                )?);
                rs.next_row();
                let nrows = rs
                    .get_i64(0)?
                    .ok_or_else(|| anyhow!("cannot get row number"))?;
                Some(nrows as usize)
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

    #[throws(BigQuerySourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut ret = vec![];
        for query in self.queries {
            ret.push(BigQuerySourcePartition::new(
                self.rt.clone(),
                self.client.clone(),
                self.project_id.clone(),
                &query,
                &self.schema,
            ));
        }
        ret
    }
}

/// One partition of a [`BigQuerySource`].
pub struct BigQuerySourcePartition {
    rt: Arc<Runtime>,
    client: Arc<Client>,
    project_id: String,
    query: CXQuery<String>,
    schema: Vec<BigQueryTypeSystem>,
    nrows: usize,
    ncols: usize,
}

impl BigQuerySourcePartition {
    /// Create a partition that runs `query`.
    pub fn new(
        handle: Arc<Runtime>,
        client: Arc<Client>,
        project_id: String,
        query: &CXQuery<String>,
        schema: &[BigQueryTypeSystem],
    ) -> Self {
        Self {
            rt: handle,
            client,
            project_id: project_id.clone(),
            query: query.clone(),
            schema: schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
        }
    }
}

impl SourcePartition for BigQuerySourcePartition {
    type TypeSystem = BigQueryTypeSystem;
    type Parser<'a> = BigQuerySourceParser;
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn result_rows(&mut self) {
        let cquery = count_query(&self.query, &BigQueryDialect {})?;
        let mut rs = ResultSet::new_from_query_response(self.rt.block_on(query_to_completion(
            &self.client,
            self.project_id.as_str(),
            cquery.as_str(),
        ))?);
        rs.next_row();
        let nrows = rs
            .get_i64(0)?
            .ok_or_else(|| anyhow!("cannot get row number"))?;
        self.nrows = nrows as usize;
    }

    #[throws(BigQuerySourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let job = self.client.job();
        let qry = self.rt.block_on(query_to_completion(
            &self.client,
            self.project_id.as_str(),
            self.query.as_str(),
        ))?;
        let job_info = qry
            .job_reference
            .as_ref()
            .ok_or_else(|| anyhow!("job_reference is none"))?;
        let params = GetQueryResultsParameters {
            format_options: None,
            location: job_info.location.clone(),
            max_results: None,
            page_token: None,
            start_index: None,
            timeout_ms: None,
        };
        let rs = self.rt.block_on(
            job.get_query_results(
                self.project_id.as_str(),
                job_info
                    .job_id
                    .as_ref()
                    .ok_or_else(|| anyhow!("job_id is none"))?
                    .as_str(),
                params,
            ),
        )?;
        BigQuerySourceParser::new(self.rt.clone(), self.client.clone(), rs, &self.schema)
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

/// Row parser for a BigQuery partition.
pub struct BigQuerySourceParser {
    rt: Arc<Runtime>,
    client: Arc<Client>,
    response: GetQueryResultsResponse,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    nrows: Option<usize>,
}

impl BigQuerySourceParser {
    fn new(
        rt: Arc<Runtime>,
        client: Arc<Client>,
        response: GetQueryResultsResponse,
        schema: &[BigQueryTypeSystem],
    ) -> Self {
        Self {
            rt,
            client,
            response,
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            nrows: None,
        }
    }

    #[throws(BigQuerySourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl BigQuerySourceParser {
    /// The value of the next cell, fetching the next page of results when this one is used up.
    #[throws(BigQuerySourceError)]
    fn next_cell(&mut self) -> Option<serde_json::Value> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
            .clone()
    }
}

/// Parse one array element from its JSON text, the way the scalar types are parsed.
trait ArrayElement: Sized {
    fn parse_element(s: &str) -> Option<Self>;
}

impl ArrayElement for bool {
    fn parse_element(s: &str) -> Option<Self> {
        match s {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

macro_rules! impl_array_element_from_str {
    ($($t:ty),+) => {
        $(
            impl ArrayElement for $t {
                fn parse_element(s: &str) -> Option<Self> {
                    s.parse().ok()
                }
            }
        )+
    };
}

impl_array_element_from_str!(i64, f64, String);

/// The elements of a `REPEATED` cell, which BigQuery returns as `[{"v": "1"}, {"v": "2"}]` (#818).
/// BigQuery arrays can't hold NULL elements, but a `{"v": null}` element is read as `None` anyway.
#[throws(BigQuerySourceError)]
fn parse_repeated<T: ArrayElement>(value: &serde_json::Value) -> Vec<Option<T>> {
    let items = value
        .as_array()
        .ok_or_else(|| anyhow!("expected a JSON array for a REPEATED column, got {value}"))?;
    items
        .iter()
        .map(|item| {
            match item.get("v").ok_or_else(|| {
                anyhow!("expected {{\"v\": ...}} for an array element, got {item}")
            })? {
                serde_json::Value::Null => Ok(None),
                serde_json::Value::String(s) => T::parse_element(s)
                    .map(Some)
                    .ok_or_else(|| ConnectorXError::cannot_produce::<T>(Some(s.clone())).into()),
                other => Err(anyhow!("cannot parse array element {other}").into()),
            }
        })
        .collect::<Result<Vec<_>, BigQuerySourceError>>()?
}

macro_rules! impl_array_produce {
    ($($t:ty),+) => {
        $(
            impl<'r> Produce<'r, Vec<Option<$t>>> for BigQuerySourceParser {
                type Error = BigQuerySourceError;

                /// BigQuery returns a NULL array as an empty one.
                #[throws(BigQuerySourceError)]
                fn produce(&'r mut self) -> Vec<Option<$t>> {
                    match self.next_cell()? {
                        None => vec![],
                        Some(v) => parse_repeated(&v)?,
                    }
                }
            }

            impl<'r> Produce<'r, Option<Vec<Option<$t>>>> for BigQuerySourceParser {
                type Error = BigQuerySourceError;

                #[throws(BigQuerySourceError)]
                fn produce(&'r mut self) -> Option<Vec<Option<$t>>> {
                    match self.next_cell()? {
                        None => None,
                        Some(v) => Some(parse_repeated(&v)?),
                    }
                }
            }
        )+
    };
}

impl_array_produce!(bool, i64, f64, String);

impl<'a> PartitionParser<'a> for BigQuerySourceParser {
    type TypeSystem = BigQueryTypeSystem;
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        match self.nrows {
            Some(total_rows) => (total_rows - self.current_row, true),
            None => {
                // Get all number of rows
                let total_rows = self
                    .response
                    .total_rows
                    .as_ref()
                    .ok_or_else(|| anyhow!("total_rows is none"))?
                    .parse::<usize>()?;
                self.nrows = Some(total_rows);
                (total_rows, true)
            }
        }
    }
}

macro_rules! impl_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r> Produce<'r, $t> for BigQuerySourceParser {
                type Error = BigQuerySourceError;

                #[throws(BigQuerySourceError)]
                fn produce(&'r mut self) -> $t {
                    let (mut ridx, cidx) = self.next_loc()?;
                    if ridx == (self.response.rows.as_ref().ok_or_else(|| anyhow!("rows is none"))?.len()) {
                        let job = self.client.job();
                        let job_info = self.response.job_reference.as_ref().ok_or_else(|| anyhow!("job_reference is none"))?;
                        let params = GetQueryResultsParameters { format_options: None, location: job_info.location.clone(), max_results: None, page_token: self.response.page_token.clone(), start_index: None, timeout_ms: None };
                        self.response = self.rt.block_on(
                            job.get_query_results(
                                job_info.project_id.as_ref().ok_or_else(|| anyhow!("project_id is none"))?.as_str(),
                                job_info.job_id.as_ref().ok_or_else(|| anyhow!("job_id is none"))?.as_str(),
                                params,
                            ),
                        )?;
                        self.current_row = 0;
                        ridx = 0;
                    }
                    let rows = self.response.rows.as_ref().ok_or_else(|| anyhow!("rows is none"))?;
                    let columns = rows[ridx].columns.as_ref().ok_or_else(|| anyhow!("columns is none"))?;
                    let v = columns.get(cidx).ok_or_else(|| anyhow!("Table Cell is none"))?.value.as_ref().ok_or_else(|| anyhow!("value is none"))?;
                    let s = v
                        .as_str()
                        .ok_or_else(|| anyhow!("cannot get str from json value"))?;
                    s.parse()
                        .map_err(|_| {
                            ConnectorXError::cannot_produce::<$t>(Some(s.into()))
                        })?
                }
            }

            impl<'r> Produce<'r, Option<$t>> for BigQuerySourceParser {
                type Error = BigQuerySourceError;

                #[throws(BigQuerySourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (mut ridx, cidx) = self.next_loc()?;
                    if ridx == (self.response.rows.as_ref().ok_or_else(|| anyhow!("rows is none"))?.len()) {
                        let job = self.client.job();
                        let job_info = self.response.job_reference.as_ref().ok_or_else(|| anyhow!("job_reference is none"))?;
                        let params = GetQueryResultsParameters { format_options: None, location: job_info.location.clone(), max_results: None, page_token: self.response.page_token.clone(), start_index: None, timeout_ms: None };
                        self.response = self.rt.block_on(
                            job.get_query_results(
                                job_info.project_id.as_ref().ok_or_else(|| anyhow!("project_id is none"))?.as_str(),
                                job_info.job_id.as_ref().ok_or_else(|| anyhow!("job_id is none"))?.as_str(),
                                params,
                            ),
                        )?;
                        self.current_row = 0;
                        ridx = 0;
                    }
                    let rows = self.response.rows.as_ref().ok_or_else(|| anyhow!("rows is none"))?;
                    let columns = rows[ridx].columns.as_ref().ok_or_else(|| anyhow!("columns is none"))?;
                    match &columns.get(cidx).ok_or_else(|| anyhow!("Table Cell is none"))?.value {
                        None => None,
                        Some(v) => {
                            let s = v.as_str().ok_or_else(|| anyhow!("cannot get str from json value"))?;
                            Some(s.parse().map_err(|_| {
                            ConnectorXError::cannot_produce::<$t>(Some(s.into()))
                        })?)},
                    }
                }
            }
        )+
    };
}

impl_produce!(i64, f64, String,);

impl<'r> Produce<'r, bool> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> bool {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        let v = columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
            .as_ref()
            .ok_or_else(|| anyhow!("value is none"))?;
        let s = v
            .as_str()
            .ok_or_else(|| anyhow!("cannot get str from json value"))?;

        let ret = match s {
            "true" => true,
            "false" => false,
            _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
        };
        ret
    }
}

impl<'r> Produce<'r, Option<bool>> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> Option<bool> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        let ret = match &columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
        {
            None => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| anyhow!("cannot get str from json value"))?;
                match s {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
                }
            }
        };
        ret
    }
}

impl<'r> Produce<'r, NaiveDate> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> NaiveDate {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        let v = columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
            .as_ref()
            .ok_or_else(|| anyhow!("value is none"))?;
        let s = v
            .as_str()
            .ok_or_else(|| anyhow!("cannot get str from json value"))?;
        NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map_err(|_| ConnectorXError::cannot_produce::<NaiveDate>(Some(s.into())))?
    }
}

impl<'r> Produce<'r, Option<NaiveDate>> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> Option<NaiveDate> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        match &columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
        {
            None => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| anyhow!("cannot get str from json value"))?;
                Some(
                    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
                        ConnectorXError::cannot_produce::<NaiveDate>(Some(s.into()))
                    })?,
                )
            }
        }
    }
}

impl<'r> Produce<'r, NaiveDateTime> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> NaiveDateTime {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        let v = columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
            .as_ref()
            .ok_or_else(|| anyhow!("value is none"))?;
        let s = v
            .as_str()
            .ok_or_else(|| anyhow!("cannot get str from json value"))?;
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
            .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
            .map_err(|_| ConnectorXError::cannot_produce::<NaiveDateTime>(Some(s.into())))?
    }
}

impl<'r> Produce<'r, Option<NaiveDateTime>> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> Option<NaiveDateTime> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        match &columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
        {
            None => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| anyhow!("cannot get str from json value"))?;
                Some(
                    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
                        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
                        .map_err(|_| {
                            ConnectorXError::cannot_produce::<NaiveDateTime>(Some(s.into()))
                        })?,
                )
            }
        }
    }
}

impl<'r> Produce<'r, NaiveTime> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> NaiveTime {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        let v = columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
            .as_ref()
            .ok_or_else(|| anyhow!("value is none"))?;
        let s = v
            .as_str()
            .ok_or_else(|| anyhow!("cannot get str from json value"))?;
        NaiveTime::parse_from_str(s, "%H:%M:%S")
            .map_err(|_| ConnectorXError::cannot_produce::<NaiveTime>(Some(s.into())))?
    }
}

impl<'r> Produce<'r, Option<NaiveTime>> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> Option<NaiveTime> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        match &columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
        {
            None => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| anyhow!("cannot get str from json value"))?;
                Some(
                    NaiveTime::parse_from_str(s, "%H:%M:%S").map_err(|_| {
                        ConnectorXError::cannot_produce::<NaiveTime>(Some(s.into()))
                    })?,
                )
            }
        }
    }
}

impl<'r> Produce<'r, DateTime<Utc>> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> DateTime<Utc> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        let v = columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
            .as_ref()
            .ok_or_else(|| anyhow!("value is none"))?;
        let timestamp_ns = (v
            .as_str()
            .ok_or_else(|| anyhow!("cannot get str from json value"))?
            .parse::<f64>()?
            * 1e9) as i64;
        let secs = timestamp_ns / 1000000000;
        let nsecs = (timestamp_ns % 1000000000) as u32;
        DateTime::from_timestamp(secs, nsecs)
            .unwrap_or_else(|| panic!("out of range number: {} {}", secs, nsecs))
    }
}

impl<'r> Produce<'r, Option<DateTime<Utc>>> for BigQuerySourceParser {
    type Error = BigQuerySourceError;

    #[throws(BigQuerySourceError)]
    fn produce(&mut self) -> Option<DateTime<Utc>> {
        let (mut ridx, cidx) = self.next_loc()?;
        if ridx
            == (self
                .response
                .rows
                .as_ref()
                .ok_or_else(|| anyhow!("rows is none"))?
                .len())
        {
            let job = self.client.job();
            let job_info = self
                .response
                .job_reference
                .as_ref()
                .ok_or_else(|| anyhow!("job_reference is none"))?;
            let params = GetQueryResultsParameters {
                format_options: None,
                location: job_info.location.clone(),
                max_results: None,
                page_token: self.response.page_token.clone(),
                start_index: None,
                timeout_ms: None,
            };
            self.response = self.rt.block_on(
                job.get_query_results(
                    job_info
                        .project_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("project_id is none"))?
                        .as_str(),
                    job_info
                        .job_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("job_id is none"))?
                        .as_str(),
                    params,
                ),
            )?;
            self.current_row = 0;
            ridx = 0;
        }
        let rows = self
            .response
            .rows
            .as_ref()
            .ok_or_else(|| anyhow!("rows is none"))?;
        let columns = rows[ridx]
            .columns
            .as_ref()
            .ok_or_else(|| anyhow!("columns is none"))?;
        match &columns
            .get(cidx)
            .ok_or_else(|| anyhow!("Table Cell is none"))?
            .value
        {
            None => None,
            Some(v) => {
                let timestamp_ns = (v
                    .as_str()
                    .ok_or_else(|| anyhow!("cannot get str from json value"))?
                    .parse::<f64>()?
                    * 1e9) as i64;
                let secs = timestamp_ns / 1000000000;
                let nsecs = (timestamp_ns % 1000000000) as u32;
                DateTime::from_timestamp(secs, nsecs)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcp_bigquery_client::{auth::Authenticator, error::BQError};
    use std::{future::Future, pin::Pin};

    /// The parser only talks to BigQuery to fetch the next page, which these tests never need.
    #[derive(Clone)]
    struct NoAuth;

    impl Authenticator for NoAuth {
        fn access_token<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<String, BQError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(String::new()) })
        }
    }

    /// A `getQueryResults` response with REPEATED columns, as the REST API returns it (#818).
    const RESPONSE: &str = r#"{
        "jobComplete": true,
        "totalRows": "3",
        "schema": {"fields": [
            {"name": "id", "type": "INTEGER", "mode": "NULLABLE"},
            {"name": "ints", "type": "INTEGER", "mode": "REPEATED"},
            {"name": "floats", "type": "FLOAT", "mode": "REPEATED"},
            {"name": "flags", "type": "BOOLEAN", "mode": "REPEATED"},
            {"name": "tags", "type": "STRING", "mode": "REPEATED"}
        ]},
        "rows": [
            {"f": [{"v": "1"}, {"v": [{"v": "1"}, {"v": "-2"}]},
                   {"v": [{"v": "1.5"}, {"v": "-0.25"}]},
                   {"v": [{"v": "true"}, {"v": "false"}]},
                   {"v": [{"v": "a"}, {"v": ""}, {"v": "c d"}]}]},
            {"f": [{"v": "2"}, {"v": []}, {"v": []}, {"v": []}, {"v": []}]},
            {"f": [{"v": null}, {"v": [{"v": "9223372036854775807"}]},
                   {"v": [{"v": "NaN"}, {"v": "Infinity"}, {"v": "-Infinity"}]},
                   {"v": [{"v": "true"}]}, {"v": [{"v": null}]}]}
        ]
    }"#;

    fn parser(response: &str) -> (BigQuerySourceParser, Vec<BigQueryTypeSystem>) {
        let response: GetQueryResultsResponse = serde_json::from_str(response).unwrap();
        let schema: Vec<BigQueryTypeSystem> = response
            .schema
            .as_ref()
            .unwrap()
            .fields
            .as_ref()
            .unwrap()
            .iter()
            .map(|f| BigQueryTypeSystem::from_field(f).unwrap())
            .collect();
        let rt = Arc::new(Runtime::new().unwrap());
        let client = rt
            .block_on(Client::from_authenticator(Arc::new(NoAuth)))
            .unwrap();
        let parser = BigQuerySourceParser::new(rt, Arc::new(client), response, &schema);
        (parser, schema)
    }

    #[test]
    fn reads_repeated_columns() {
        let (mut p, schema) = parser(RESPONSE);
        assert_eq!(
            format!("{schema:?}"),
            "[Integer(true), Int64Array(true), Float64Array(true), BoolArray(true), StringArray(true)]"
        );
        assert_eq!(p.fetch_next().unwrap(), (3, true));

        let mut ids = vec![];
        let mut ints = vec![];
        let mut floats = vec![];
        let mut flags = vec![];
        let mut tags = vec![];
        for _ in 0..3 {
            ids.push(Produce::<Option<i64>>::produce(&mut p).unwrap());
            ints.push(Produce::<Option<Vec<Option<i64>>>>::produce(&mut p).unwrap());
            floats.push(Produce::<Vec<Option<f64>>>::produce(&mut p).unwrap());
            flags.push(Produce::<Option<Vec<Option<bool>>>>::produce(&mut p).unwrap());
            tags.push(Produce::<Option<Vec<Option<String>>>>::produce(&mut p).unwrap());
        }
        assert_eq!(ids, [Some(1), Some(2), None]);
        assert_eq!(
            ints,
            [
                Some(vec![Some(1), Some(-2)]),
                Some(vec![]),
                Some(vec![Some(i64::MAX)])
            ]
        );
        assert_eq!(floats[0], [Some(1.5), Some(-0.25)]);
        assert!(floats[1].is_empty());
        assert!(floats[2][0].unwrap().is_nan());
        assert_eq!(
            floats[2][1..],
            [Some(f64::INFINITY), Some(f64::NEG_INFINITY)]
        );
        assert_eq!(
            flags,
            [
                Some(vec![Some(true), Some(false)]),
                Some(vec![]),
                Some(vec![Some(true)])
            ]
        );
        let s = |v: &str| Some(v.to_string());
        assert_eq!(
            tags,
            [
                Some(vec![s("a"), s(""), s("c d")]),
                Some(vec![]),
                Some(vec![None])
            ]
        );
    }

    /// A cell without a value reads as an empty array in a non-null column and as NULL otherwise.
    #[test]
    fn missing_array_value() {
        let response = r#"{"totalRows": "1",
            "schema": {"fields": [{"name": "a", "type": "INT64", "mode": "REPEATED"},
                                  {"name": "b", "type": "INT64", "mode": "REPEATED"}]},
            "rows": [{"f": [{"v": null}, {}]}]}"#;
        let (mut p, _) = parser(response);
        p.fetch_next().unwrap();
        assert!(Produce::<Vec<Option<i64>>>::produce(&mut p)
            .unwrap()
            .is_empty());
        assert_eq!(
            Produce::<Option<Vec<Option<i64>>>>::produce(&mut p).unwrap(),
            None
        );
    }

    /// Each array type reaches Arrow as the matching list type.
    #[test]
    #[cfg(feature = "dst_arrow")]
    fn arrow_list_types() {
        use crate::destinations::arrow::ArrowTypeSystem as A;
        use crate::transports::{BigQueryArrowStreamTransport, BigQueryArrowTransport};
        use crate::typesystem::Transport;
        use BigQueryTypeSystem as B;
        let cases = [
            (B::BoolArray(true), A::BoolArray(true)),
            (B::Int64Array(true), A::Int64Array(true)),
            (B::Float64Array(true), A::Float64Array(true)),
            (B::StringArray(true), A::Utf8Array(true)),
        ];
        for (src, dst) in cases {
            assert_eq!(
                BigQueryArrowTransport::convert_typesystem(src).unwrap(),
                dst
            );
            assert_eq!(
                format!(
                    "{:?}",
                    BigQueryArrowStreamTransport::convert_typesystem(src).unwrap()
                ),
                format!("{dst:?}")
            );
        }
    }

    /// Malformed cells are errors, not panics.
    #[test]
    fn bad_array_cells_are_errors() {
        for cell in [
            r#""1""#,
            r#"[{"v": "x"}]"#,
            r#"[{"v": 1}]"#,
            r#"["1"]"#,
            r#"[{"v": "1.5"}]"#,
        ] {
            let value: serde_json::Value = serde_json::from_str(cell).unwrap();
            assert!(parse_repeated::<i64>(&value).is_err(), "{cell}");
        }
        let value: serde_json::Value = serde_json::from_str(r#"[{"v": "TRUE"}]"#).unwrap();
        assert!(parse_repeated::<bool>(&value).is_err());
    }

    /// Serve `responses` to one request each over plain HTTP, and return the
    /// base URL with the request lines received so far.
    fn mock_bigquery(responses: Vec<&'static str>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(vec![]));
        let log = seen.clone();
        std::thread::spawn(move || {
            for body in responses {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                log.lock().unwrap().push(line.trim_end().to_string());
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; len]).unwrap();
                let mut stream = reader.into_inner();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (base, seen)
    }

    #[test]
    fn adc_project_comes_from_the_url_then_the_environment() {
        let env = || Some("from-env".to_string());
        let url = |s: &str| Url::parse(s).unwrap();
        assert_eq!(
            adc_project_id(&url("bigquery://?project_id=from-url"), env()).unwrap(),
            "from-url"
        );
        assert_eq!(
            adc_project_id(&url("bigquery://"), env()).unwrap(),
            "from-env"
        );
        for (conn, env) in [("bigquery://", None), ("bigquery://?project_id=", None)] {
            let err = adc_project_id(&url(conn), env).unwrap_err().to_string();
            assert!(err.contains("GOOGLE_CLOUD_PROJECT"), "{err}");
        }
    }

    #[test]
    fn a_url_without_a_path_has_no_key_file() {
        for conn in ["bigquery://", "bigquery://?project_id=p"] {
            assert_eq!(Url::parse(conn).unwrap().path(), "", "{conn}");
        }
        assert_eq!(
            Url::parse("bigquery:///tmp/key.json").unwrap().path(),
            "/tmp/key.json"
        );
        // The router hands the source the URL with `project_id` still in it.
        let routed =
            crate::source_router::SourceConn::try_from("bigquery://?project_id=p&cxprotocol=x")
                .unwrap();
        assert_eq!(routed.conn.path(), "");
        assert_eq!(adc_project_id(&routed.conn, None).unwrap(), "p");
    }

    #[test]
    fn a_key_file_path_is_decoded_and_keeps_its_drive_letter() {
        let path =
            |conn: &str, windows| key_file_path(Url::parse(conn).unwrap().path(), windows).unwrap();
        for conn in [
            "bigquery:///C:/keys/key.json",
            "bigquery:///C%3A%2Fkeys%2Fkey.json",
        ] {
            assert_eq!(path(conn, true), "C:/keys/key.json", "{conn}");
        }
        assert_eq!(
            path("bigquery:///tmp/my keys/k.json", true),
            "/tmp/my keys/k.json"
        );
        assert_eq!(path("bigquery:///C:/k.json", false), "/C:/k.json");
        assert_eq!(path("bigquery:///tmp/k.json", false), "/tmp/k.json");
        assert_eq!(path("bigquery://?project_id=p", true), "");
    }

    /// `jobs.query` gave up waiting: no schema yet, only the job to poll.
    const UNFINISHED: &str = r#"{
        "jobComplete": false,
        "jobReference": {"projectId": "p", "jobId": "job_1", "location": "EU"}
    }"#;

    const FINISHED: &str = r#"{
        "jobComplete": true,
        "jobReference": {"projectId": "p", "jobId": "job_1", "location": "EU"},
        "totalRows": "0",
        "schema": {"fields": [{"name": "item_id", "type": "INTEGER", "mode": "NULLABLE"}]}
    }"#;

    /// A query slower than `jobs.query`'s wait used to fail with
    /// `TableSchema is none`; the source now polls the job until it is done (#889).
    #[test]
    fn waits_for_slow_queries_before_reading_the_schema() {
        let (base, seen) = mock_bigquery(vec![UNFINISHED, UNFINISHED, FINISHED]);
        let rt = Arc::new(Runtime::new().unwrap());
        let client = rt
            .block_on(
                gcp_bigquery_client::client_builder::ClientBuilder::new()
                    .with_v2_base_url(base)
                    .build_from_authenticator(Arc::new(NoAuth)),
            )
            .unwrap();
        let mut source = BigQuerySource {
            rt,
            client: Arc::new(client),
            project_id: "p".into(),
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
        };
        source.set_queries(&[CXQuery::naked(
            "SELECT t1.item_id FROM T1 AS t1 INNER JOIN T2 AS t2 ON t2.item_id = t1.item_id",
        )]);
        source.fetch_metadata().unwrap();

        assert_eq!(source.names(), vec!["item_id".to_string()]);
        assert_eq!(format!("{:?}", source.schema()), "[Integer(true)]");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(seen[0].starts_with("POST /projects/p/queries "), "{seen:?}");
        for poll in &seen[1..] {
            assert!(poll.starts_with("GET /projects/p/queries/job_1?"), "{poll}");
            assert!(poll.contains("location=EU"), "{poll}");
            assert!(poll.contains("timeoutMs=10000"), "{poll}");
        }
    }
}
