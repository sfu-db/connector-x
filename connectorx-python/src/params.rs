//! Python wrapper for [`connectorx::params::bind_params`].

use connectorx::{params::SqlParam, source_router::parse_source};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyFloat, PyInt, PyString};

fn to_param(value: &Bound<'_, PyAny>) -> PyResult<SqlParam> {
    // Only the exact kinds of value: a `Decimal`, for example, would also extract as an `f64`,
    // but lose digits. A `bool` is an `int` in Python, so it goes first.
    if value.is_none() {
        Ok(SqlParam::Null)
    } else if value.is_instance_of::<PyBool>() {
        Ok(SqlParam::Bool(value.extract()?))
    } else if value.is_instance_of::<PyInt>() {
        let int = value.extract().map_err(|_| {
            PyValueError::new_err("an integer in `params` must fit into 64 bits; pass it as a str")
        })?;
        Ok(SqlParam::Int(int))
    } else if value.is_instance_of::<PyFloat>() {
        Ok(SqlParam::Float(value.extract()?))
    } else if value.is_instance_of::<PyString>() {
        Ok(SqlParam::Text(value.extract()?))
    } else {
        Err(PyTypeError::new_err(format!(
            "`params` takes str, int, float, bool and None, not {}; pass the value as a str and \
             cast it in the query, e.g. `CAST(? AS DATE)`",
            value.get_type().name()?
        )))
    }
}

/// Replace the placeholders in `query` by `params`, as literals for the database of `conn`.
#[pyfunction]
pub fn bind_params(conn: &str, query: &str, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
    let source = parse_source(conn, None).map_err(crate::errors::ConnectorXPythonError::from)?;
    let params = params.iter().map(to_param).collect::<PyResult<Vec<_>>>()?;
    connectorx::params::bind_params(query, &params, &source.ty)
        .map_err(|e| PyValueError::new_err(e.to_string()))
}
