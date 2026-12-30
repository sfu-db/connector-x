use connectorx::{
    get_arrow::new_record_batch_iter_with_options,
    partition::{partition_with_options, PartitionQuery},
    source_options::SourceOptions,
    source_router::parse_source,
    sql::CXQuery,
};
use fehler::throw;
use pyo3::prelude::*;
use pyo3::{exceptions::PyValueError, PyResult};

use crate::errors::ConnectorXPythonError;
use pyo3::types::PyDict;

/// One end of `partition_range`: an integer, or a GUID string for a SQL Server
/// `uniqueidentifier` column.
#[derive(FromPyObject)]
pub enum PyRangeBound {
    Int(i64),
    Guid(String),
}

#[derive(FromPyObject)]
#[pyo3(from_item_all)]
pub struct PyPartitionQuery {
    pub query: String,
    pub column: String,
    pub min: Option<PyRangeBound>,
    pub max: Option<PyRangeBound>,
    pub num: usize,
}

impl TryFrom<PyPartitionQuery> for PartitionQuery {
    type Error = PyErr;

    fn try_from(val: PyPartitionQuery) -> PyResult<Self> {
        use PyRangeBound::{Guid, Int};
        let part = |min, max| {
            PartitionQuery::new(val.query.as_str(), val.column.as_str(), min, max, val.num)
        };
        Ok(match (val.min, val.max) {
            (Some(Guid(min)), Some(Guid(max))) => part(None, None).with_guid_range(&min, &max),
            (Some(Guid(_)), _) | (_, Some(Guid(_))) => throw!(PyValueError::new_err(
                "partition_range must be two integers, or two GUID strings for a SQL Server \
                 uniqueidentifier column",
            )),
            (min, max) => {
                let int = |b: Option<PyRangeBound>| match b {
                    Some(Int(v)) => Some(v),
                    _ => None,
                };
                part(int(min), int(max))
            }
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn read_sql<'py>(
    py: Python<'py>,
    conn: &str,
    return_type: &str,
    protocol: Option<&str>,
    queries: Option<Vec<String>>,
    partition_query: Option<PyPartitionQuery>,
    pre_execution_queries: Option<Vec<String>>,
    options: &SourceOptions,
    kwargs: Option<&Bound<PyDict>>,
) -> PyResult<Bound<'py, PyAny>> {
    let source_conn = parse_source(conn, protocol).map_err(ConnectorXPythonError::from)?;
    let (queries, origin_query) = match (queries, partition_query) {
        (Some(queries), None) => (queries.into_iter().map(CXQuery::Naked).collect(), None),
        (None, Some(part)) => {
            let origin_query = Some(part.query.clone());
            let part = PartitionQuery::try_from(part)?;
            let part = part.with_pre_execution_queries(pre_execution_queries.as_deref());
            let queries = py
                .detach(|| partition_with_options(&part, &source_conn, options))
                .map_err(ConnectorXPythonError::from)?;
            (queries, origin_query)
        }
        (Some(_), Some(_)) => throw!(PyValueError::new_err(
            "partition_query and queries cannot be both specified",
        )),
        (None, None) => throw!(PyValueError::new_err(
            "partition_query and queries cannot be both None",
        )),
    };

    match return_type {
        "pandas" => Ok(crate::pandas::write_pandas(
            py,
            &source_conn,
            origin_query,
            &queries,
            pre_execution_queries.as_deref(),
            options,
        )?),
        "arrow" => Ok(crate::arrow::write_arrow(
            py,
            &source_conn,
            origin_query,
            &queries,
            pre_execution_queries.as_deref(),
            options,
        )?),
        "arrow_stream" | "arrow_c_stream" => {
            let batch_size = batch_size(kwargs);
            // Some sources execute the first query to discover the schema.
            let iter = py.detach(|| -> Result<_, ConnectorXPythonError> {
                let mut iter = new_record_batch_iter_with_options(
                    &source_conn,
                    origin_query,
                    &queries,
                    batch_size,
                    pre_execution_queries.as_deref(),
                    options,
                )?;
                iter.prepare();
                Ok(iter)
            })?;
            if return_type == "arrow_stream" {
                Ok(crate::arrow::get_arrow_rb_iter(py, iter)?)
            } else {
                Ok(crate::pycapsule::get_arrow_stream(py, iter)?.into_any())
            }
        }
        // The whole result in memory, exposed through the PyCapsule stream interface.
        "arrow_c_table" => Ok(crate::pycapsule::write_arrow_stream(
            py,
            &source_conn,
            origin_query,
            &queries,
            pre_execution_queries.as_deref(),
            options,
        )?
        .into_any()),

        _ => Err(PyValueError::new_err(format!(
            "return type should be 'pandas', 'arrow', 'arrow_stream', 'arrow_c_stream' or 'arrow_c_table', got '{}'",
            return_type
        ))),
    }
}

/// The `batch_size` keyword of the streaming return types (default 10000).
fn batch_size(kwargs: Option<&Bound<PyDict>>) -> usize {
    kwargs
        .and_then(|dict| dict.get_item("batch_size").ok().flatten())
        .and_then(|obj| obj.extract::<usize>().ok())
        .unwrap_or(10000)
}
