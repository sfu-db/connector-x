use thiserror::Error;

/// Errors raised by the TDengine source.
#[derive(Error, Debug)]
pub enum TDengineSourceError {
    /// Generic ConnectorX error.
    #[error(transparent)]
    ConnectorXError(#[from] crate::errors::ConnectorXError),

    /// The connection string is not a valid URL.
    #[error(transparent)]
    UrlParseError(#[from] url::ParseError),

    /// A user name or password in the URL is not valid percent-encoded UTF-8.
    #[error(transparent)]
    UrlDecodeError(#[from] std::string::FromUtf8Error),

    /// The HTTP request to taosAdapter failed.
    #[error("TDengine request failed: {0}")]
    Http(#[from] Box<ureq::Error>),

    /// The response of taosAdapter is not the JSON it should be.
    #[error("TDengine returned an unexpected response: {0}")]
    BadResponse(String),

    /// TDengine rejected the query.
    #[error("TDengine error {code:#06x}: {desc}")]
    Server {
        /// TDengine error code.
        code: i64,
        /// Error message from the server.
        desc: String,
    },

    /// A value does not match the column type TDengine reported.
    #[error("cannot read {value} as {ty} (row {row}, column {col})")]
    BadValue {
        /// The value as received.
        value: String,
        /// The Rust type the value was read as.
        ty: &'static str,
        /// Row index within the partition.
        row: usize,
        /// Column index.
        col: usize,
    },

    /// Any other error.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}
