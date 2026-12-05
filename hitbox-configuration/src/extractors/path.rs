use hitbox_http::extractors::path::{PathConfig, PathExtractor};
use serde::{Deserialize, Serialize};

use crate::{ConfigError, RequestExtractor};

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct Path(String);

impl Path {
    pub fn new(resource: impl Into<String>) -> Self {
        Self(resource.into())
    }

    /// Adds this path extractor on top of `inner`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidPathPattern`] when the pattern is malformed.
    pub fn into_extractors<ReqBody>(
        self,
        inner: RequestExtractor<ReqBody>,
    ) -> Result<RequestExtractor<ReqBody>, ConfigError>
    where
        ReqBody: hyper::body::Body + Send + 'static,
        ReqBody::Error: Send,
        ReqBody::Data: Send,
    {
        let config = PathConfig::try_pattern(self.0)?;
        Ok(Box::new(inner.path(config)))
    }
}
