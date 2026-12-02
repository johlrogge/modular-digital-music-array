use thiserror::Error;

#[derive(Error, Debug)]
pub enum ServerError {
    #[error("NNG error: {0}")]
    Nng(String),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Stream source error: {0}")]
    Stream(String),

    /// The audio source address cannot be dialled: a configuration error.
    #[error("audio source address {address} is invalid: {cause}")]
    BadAddress { address: String, cause: String },

    /// The audio source did not take the request: it is not listening (yet) or
    /// the connection broke.
    #[error("audio source at {address} is unreachable (is mdma-audio running?): {cause}")]
    Unreachable { address: String, cause: String },
}

impl From<(nng::Message, nng::Error)> for ServerError {
    fn from(err: (nng::Message, nng::Error)) -> Self {
        ServerError::Nng(err.1.to_string())
    }
}

impl From<nng::Error> for ServerError {
    fn from(err: nng::Error) -> Self {
        ServerError::Nng(err.to_string())
    }
}

impl ServerError {
    pub fn from_json(e: serde_json::Error) -> Self {
        ServerError::Json(e)
    }

    pub fn stream(msg: impl Into<String>) -> Self {
        ServerError::Stream(msg.into())
    }
}
