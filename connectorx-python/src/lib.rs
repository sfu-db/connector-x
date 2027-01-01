// Same crate-level allows as connectorx/src/lib.rs: errors wrap the large
// connectorx error enums, and `PyString::ASCII` mirrors CPython's naming.
#![allow(clippy::result_large_err)]
#![allow(clippy::upper_case_acronyms)]
// Every `unsafe` block in this crate must say which invariant it relies on.
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod arrow;
pub mod constants;
pub mod cx_read_sql;
mod errors;
pub mod pandas;
pub mod params;
pub mod pycapsule;
pub mod source_options;

use crate::constants::J4RS_BASE_PATH;
use ::connectorx::{
    fed_dispatcher::run,
    partition::{partition_with_options, PartitionQuery},
    source_router::parse_source,
};
use pyo3::exceptions::PyRuntimeError;
use pyo3::types::PyDict;
use pyo3::{prelude::*, IntoPyObjectExt};
use pyo3::{wrap_pyfunction, PyResult};
use std::collections::HashMap;
use std::env;
use std::sync::Once;

#[macro_use]
extern crate lazy_static;

static START: Once = Once::new();

// https://github.com/PyO3/pyo3-built/issues/21
// #[allow(dead_code)]
// mod build {
//     include!(concat!(env!("OUT_DIR"), "/built.rs"));
// }

#[pymodule]
fn connectorx(_: Python, m: &Bound<'_, PyModule>) -> PyResult<()> {
    START.call_once(|| {
        let mut logger = env_logger::Builder::from_default_env();
        #[cfg(feature = "odbc")]
        {
            // Adding a module filter suppresses env_logger's default error level.
            if env::var("RUST_LOG").unwrap_or_default().trim().is_empty() {
                logger.filter_level(log::LevelFilter::Error);
            }
            // Driver messages can contain credentials, SQL text and values. The
            // longest RUST_LOG directive wins, so disable both exact targets too.
            logger
                .filter_module("odbc_api", log::LevelFilter::Off)
                .filter_module("odbc_api::handles::logging", log::LevelFilter::Off)
                .filter_module("odbc_api::connection", log::LevelFilter::Off);
        }
        let _ = logger.try_init();
    });

    m.add_wrapped(wrap_pyfunction!(read_sql))?;
    m.add_wrapped(wrap_pyfunction!(read_sql2))?;
    m.add_wrapped(wrap_pyfunction!(partition_sql))?;
    m.add_wrapped(wrap_pyfunction!(get_meta))?;
    m.add_wrapped(wrap_pyfunction!(params::bind_params))?;
    #[cfg(feature = "srcs")]
    {
        let version = m
            .py()
            .import("importlib.metadata")?
            .call_method1("version", ("connectorx",))?
            .extract::<String>()?;
        let python_version = m.py().import("sys")?.getattr("version_info")?;
        let major = python_version.getattr("major")?.extract::<u8>()?;
        let minor = python_version.getattr("minor")?.extract::<u8>()?;
        let micro = python_version.getattr("micro")?.extract::<u8>()?;
        let runtime = format!("Python {major}.{minor}.{micro}");
        ::connectorx::sources::mssql::set_user_agent_info(version, runtime)
            .map_err(PyRuntimeError::new_err)?;
        m.add_wrapped(wrap_pyfunction!(get_mssql_driver))?;
        m.add_wrapped(wrap_pyfunction!(set_mssql_driver))?;
    }
    m.add_class::<pandas::PandasBlockInfo>()?;
    m.add_class::<arrow::PyRecordBatch>()?;
    m.add_class::<arrow::PyRecordBatchIterator>()?;
    m.add_class::<source_options::PyMsSqlOptions>()?;
    m.add_class::<pycapsule::ArrowStream>()?;
    Ok(())
}

/// Returns the MSSQL driver ConnectorX currently uses: `"tiberius"` or
/// `"mssql-tds"`. Backs the `connectorx.mssql_driver` module property; see
/// sfu-db/connector-x#942 Phase 3.
#[cfg(feature = "srcs")]
#[pyfunction]
pub fn get_mssql_driver() -> &'static str {
    ::connectorx::sources::mssql::active_driver().as_str()
}

/// Switches the MSSQL driver ConnectorX uses for `MsSQLSource`s created from
/// now on (existing in-flight reads are unaffected). `driver` must be
/// `"tiberius"` or `"mssql-tds"`. Backs the `connectorx.mssql_driver` module
/// property; see sfu-db/connector-x#942 Phase 3.
#[cfg(feature = "srcs")]
#[pyfunction]
pub fn set_mssql_driver(driver: &str) -> PyResult<()> {
    let kind =
        ::connectorx::sources::mssql::MsSQLDriverKind::from_name(driver).ok_or_else(|| {
            pyo3::exceptions::PyValueError::new_err(format!(
                "invalid mssql driver {:?}: expected \"tiberius\" or \"mssql-tds\"",
                driver
            ))
        })?;
    ::connectorx::sources::mssql::set_active_driver(kind);
    Ok(())
}

#[pyfunction]
// One argument per keyword of the Python-facing read_sql signature.
#[allow(clippy::too_many_arguments)]
#[pyo3(signature = (conn, return_type, protocol=None, queries=None, partition_query=None, pre_execution_queries=None, *, source_options=None, **kwargs))]
pub fn read_sql<'py>(
    py: Python<'py>,
    conn: &str,
    return_type: &str,
    protocol: Option<&str>,
    queries: Option<Vec<String>>,
    partition_query: Option<cx_read_sql::PyPartitionQuery>,
    pre_execution_queries: Option<Vec<String>>,
    source_options: Option<&Bound<'py, PyAny>>,
    kwargs: Option<&Bound<PyDict>>,
) -> PyResult<Bound<'py, PyAny>> {
    let options = source_options::extract_source_options(source_options)?;
    cx_read_sql::read_sql(
        py,
        conn,
        return_type,
        protocol,
        queries,
        partition_query,
        pre_execution_queries,
        &options,
        kwargs,
    )
}

#[pyfunction]
#[pyo3(signature = (conn, partition_query, *, source_options=None))]
pub fn partition_sql(
    py: Python<'_>,
    conn: &str,
    partition_query: cx_read_sql::PyPartitionQuery,
    source_options: Option<&Bound<'_, PyAny>>,
) -> PyResult<Vec<String>> {
    let options = source_options::extract_source_options(source_options)?;
    let source_conn =
        parse_source(conn, None).map_err(crate::errors::ConnectorXPythonError::from)?;
    let partition_query = PartitionQuery::try_from(partition_query)?;
    let queries = py
        .detach(|| partition_with_options(&partition_query, &source_conn, &options))
        .map_err(crate::errors::ConnectorXPythonError::from)?;
    Ok(queries.into_iter().map(|q| q.to_string()).collect())
}

#[pyfunction]
#[pyo3(signature = (sql, db_map, strategy=None))]
pub fn read_sql2<'py>(
    py: Python<'py>,
    sql: &str,
    db_map: HashMap<String, String>,
    strategy: Option<&str>,
) -> PyResult<Bound<'py, PyAny>> {
    let rbs = run(
        sql.to_string(),
        db_map,
        Some(
            env::var("J4RS_BASE_PATH")
                .unwrap_or(J4RS_BASE_PATH.to_string())
                .as_str(),
        ),
        strategy.unwrap_or("pushdown"),
    )
    .map_err(|e| PyRuntimeError::new_err(format!("{}", e)))?;
    let ptrs = arrow::to_ptrs(rbs);
    let obj: Py<PyAny> = ptrs.into_py_any(py)?;
    Ok(obj.into_bound(py))
}

#[pyfunction]
#[pyo3(signature = (conn, query, protocol=None, *, source_options=None))]
pub fn get_meta<'py>(
    py: Python<'py>,
    conn: &str,
    query: String,
    protocol: Option<&str>,
    source_options: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let options = source_options::extract_source_options(source_options)?;
    pandas::get_meta::get_meta(py, conn, protocol.unwrap_or("binary"), query, &options)
        .map_err(From::from)
}
