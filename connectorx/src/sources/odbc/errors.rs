use thiserror::Error;

/// Errors returned while configuring or reading from an ODBC source.
///
/// Driver messages can repeat credentials, SQL text and values, so only their diagnostic codes are
/// kept. `odbc_api` logs the messages as warnings, so filter out that target if you use a logger.
#[derive(Error, Debug)]
pub enum OdbcSourceError {
    /// The statement returned no result set.
    #[error("ODBC query returned no result set")]
    NoResultSet,

    /// The driver or driver manager reported an error.
    #[error("ODBC driver error ({0})")]
    OdbcError(String),

    /// A value does not fit the type that the driver described.
    #[error("cannot read ODBC column {column:?} as {ty}: {reason}")]
    InvalidValue {
        /// Name of the result column.
        column: String,
        /// Type that ConnectorX reads the column as.
        ty: String,
        /// Why the value was rejected, without the value itself.
        reason: &'static str,
    },

    /// A partition returned other column types than the first query.
    #[error(
        "ODBC partitions must return the same columns: expected {expected}, found {found}. CAST the columns to one type in every query"
    )]
    SchemaMismatch {
        /// Column types of the first query.
        expected: String,
        /// Column types of this partition.
        found: String,
    },

    /// The ODBC URL is malformed.
    #[error(transparent)]
    UrlError(#[from] url::ParseError),

    /// The source could not fulfil a ConnectorX request.
    #[error(transparent)]
    ConnectorXError(#[from] crate::errors::ConnectorXError),

    /// Any other error.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<odbc_api::Error> for OdbcSourceError {
    fn from(error: odbc_api::Error) -> Self {
        Self::OdbcError(match error {
            odbc_api::Error::Diagnostics { record, .. } => format!(
                "SQLSTATE {}, native code {}",
                String::from_utf8_lossy(&record.state.0),
                record.native_error
            ),
            _ => "no SQLSTATE".into(),
        })
    }
}
