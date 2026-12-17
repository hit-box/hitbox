use std::{fmt::Debug, sync::Arc};

use hitbox::{
    Extractor, Predicate,
    config::{BoxExtractor, BoxPredicate, BoxTagExtractor, CacheConfig, CacheConfigs},
    policy::PolicyConfig,
    tag::TagExtractor,
};
use hitbox_http::{CacheableHttpRequest, CacheableHttpResponse};

use crate::ConfigEndpoint;

pub type RequestPredicate<ReqBody> = BoxPredicate<CacheableHttpRequest<ReqBody>>;
pub type ResponsePredicate<ResBody> = BoxPredicate<CacheableHttpResponse<ResBody>>;
pub type RequestExtractor<ReqBody> = BoxExtractor<CacheableHttpRequest<ReqBody>>;
pub type RequestTagExtractor<ReqBody> = BoxTagExtractor<CacheableHttpRequest<ReqBody>>;
pub type ResponseTagExtractor<ResBody> = BoxTagExtractor<CacheableHttpResponse<ResBody>>;

pub type ArcRequestPredicate<ReqBody> =
    Arc<dyn Predicate<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync>;
pub type ArcResponsePredicate<ResBody> =
    Arc<dyn Predicate<Subject = CacheableHttpResponse<ResBody>> + Send + Sync>;
pub type ArcRequestExtractor<ReqBody> =
    Arc<dyn Extractor<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync>;
pub type ArcRequestTagExtractor<ReqBody> =
    Arc<dyn TagExtractor<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync>;
pub type ArcResponseTagExtractor<ResBody> =
    Arc<dyn TagExtractor<Subject = CacheableHttpResponse<ResBody>> + Send + Sync>;

pub struct Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    /// Optional identifier for this endpoint.
    ///
    /// Propagated from [`crate::ConfigEndpoint::name`] and surfaced in
    /// `Debug` output and routing errors. Also the scope of the
    /// endpoint's cache keys ([`CacheConfig::namespace`]); without a name,
    /// the selective cache uses the endpoint's position, which moves with a
    /// reorder.
    pub name: Option<String>,
    /// Version of the endpoint's cache keys ([`CacheConfig::version`]).
    pub version: u32,
    pub request_predicates: ArcRequestPredicate<ReqBody>,
    pub response_predicates: ArcResponsePredicate<ResBody>,
    /// Predicates that detect an upstream error in a response, in addition to a
    /// 5xx ([`CacheConfig::error_predicates`]). [`Never`](hitbox::Never) by default: only a 5xx
    /// is an error.
    pub error_predicates: ArcResponsePredicate<ResBody>,
    pub extractors: ArcRequestExtractor<ReqBody>,
    pub request_tag_extractors: ArcRequestTagExtractor<ReqBody>,
    pub response_tag_extractors: ArcResponseTagExtractor<ResBody>,
    pub policy: Arc<PolicyConfig>,
}

impl<ReqBody, ResBody> Debug for Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("request_predicates", &"...")
            .field("response_predicates", &"...")
            .field("error_predicates", &"...")
            .field("extractors", &"...")
            .field("policy", &self.policy)
            .finish()
    }
}

impl<ReqBody, ResBody> Clone for Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            version: self.version,
            request_predicates: Arc::clone(&self.request_predicates),
            response_predicates: Arc::clone(&self.response_predicates),
            error_predicates: Arc::clone(&self.error_predicates),
            extractors: Arc::clone(&self.extractors),
            request_tag_extractors: Arc::clone(&self.request_tag_extractors),
            response_tag_extractors: Arc::clone(&self.response_tag_extractors),
            policy: Arc::clone(&self.policy),
        }
    }
}

impl<ReqBody, ResBody> Default for Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body + Send + Unpin + Debug + 'static,
    ReqBody::Error: Debug + Send,
    ReqBody::Data: Send,
    ResBody: hyper::body::Body + Send + Unpin + 'static,
    ResBody::Error: Debug + Send,
    ResBody::Data: Send,
{
    fn default() -> Self {
        ConfigEndpoint::default()
            .into_endpoint()
            .expect("Default endpoint configuration should never fail")
    }
}

impl<ReqBody, ResBody> CacheConfig<CacheableHttpRequest<ReqBody>, CacheableHttpResponse<ResBody>>
    for Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body + Send + 'static,
    ReqBody::Error: Send,
    ReqBody::Data: Send,
    ResBody: hyper::body::Body + Send + 'static,
    ResBody::Error: Send,
    ResBody::Data: Send,
{
    type RequestPredicate = ArcRequestPredicate<ReqBody>;
    type ResponsePredicate = ArcResponsePredicate<ResBody>;
    type ErrorPredicate = ArcResponsePredicate<ResBody>;
    type Extractor = ArcRequestExtractor<ReqBody>;
    type RequestTagExtractor = ArcRequestTagExtractor<ReqBody>;
    type ResponseTagExtractor = ArcResponseTagExtractor<ResBody>;

    fn request_predicates(&self) -> Self::RequestPredicate {
        Arc::clone(&self.request_predicates)
    }

    fn response_predicates(&self) -> Self::ResponsePredicate {
        Arc::clone(&self.response_predicates)
    }

    fn error_predicates(&self) -> Self::ErrorPredicate {
        Arc::clone(&self.error_predicates)
    }

    fn extractors(&self) -> Self::Extractor {
        Arc::clone(&self.extractors)
    }

    fn request_tag_extractors(&self) -> Self::RequestTagExtractor {
        Arc::clone(&self.request_tag_extractors)
    }

    fn response_tag_extractors(&self) -> Self::ResponseTagExtractor {
        Arc::clone(&self.response_tag_extractors)
    }

    fn policy(&self) -> Arc<PolicyConfig> {
        Arc::clone(&self.policy)
    }

    fn namespace(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    fn version(&self) -> u32 {
        self.version
    }
}

impl<ReqBody, ResBody> CacheConfigs<CacheableHttpRequest<ReqBody>, CacheableHttpResponse<ResBody>>
    for Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body + Send + 'static,
    ReqBody::Error: Send,
    ReqBody::Data: Send,
    ResBody: hyper::body::Body + Send + 'static,
    ResBody::Error: Send,
    ResBody::Data: Send,
{
    type Config = Self;

    fn configs(&self) -> &[Self::Config] {
        std::slice::from_ref(self)
    }
}

impl<ReqBody, ResBody> Endpoint<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    /// Create a new builder for Endpoint.
    pub fn builder() -> EndpointBuilder<ReqBody, ResBody> {
        EndpointBuilder::new()
    }
}

/// Builder for Endpoint.
pub struct EndpointBuilder<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    name: Option<String>,
    version: u32,
    request_predicates: Option<ArcRequestPredicate<ReqBody>>,
    response_predicates: Option<ArcResponsePredicate<ResBody>>,
    error_predicates: Option<ArcResponsePredicate<ResBody>>,
    extractors: Option<ArcRequestExtractor<ReqBody>>,
    request_tag_extractors: Option<ArcRequestTagExtractor<ReqBody>>,
    response_tag_extractors: Option<ArcResponseTagExtractor<ResBody>>,
    policy: Arc<PolicyConfig>,
}

impl<ReqBody, ResBody> EndpointBuilder<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    /// Create a new builder with default values.
    pub fn new() -> Self {
        Self {
            name: None,
            version: 0,
            request_predicates: None,
            response_predicates: None,
            error_predicates: None,
            extractors: None,
            request_tag_extractors: None,
            response_tag_extractors: None,
            policy: Arc::new(PolicyConfig::default()),
        }
    }

    /// Set the endpoint name, used in debugging output and as the namespace of
    /// the endpoint's cache keys.
    pub fn name(self, name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..self
        }
    }

    /// Set the version of the endpoint's cache keys. Bumping it makes every
    /// stored entry of the endpoint miss.
    pub fn version(self, version: u32) -> Self {
        Self { version, ..self }
    }

    /// Set the request predicates.
    pub fn request_predicate<P>(self, predicate: P) -> Self
    where
        P: Predicate<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync + 'static,
    {
        Self {
            request_predicates: Some(Arc::new(predicate)),
            ..self
        }
    }

    /// Set the response predicates.
    pub fn response_predicate<P>(self, predicate: P) -> Self
    where
        P: Predicate<Subject = CacheableHttpResponse<ResBody>> + Send + Sync + 'static,
    {
        Self {
            response_predicates: Some(Arc::new(predicate)),
            ..self
        }
    }

    /// Set the error predicates: they detect an upstream error in a response, in
    /// addition to a 5xx. An error is served and not stored.
    ///
    /// Error predicates run before the response predicates, so a body size limit
    /// among the response predicates does not bound them: a jq check here reads
    /// the whole body, and waits on a stream that stays open. A jq check also
    /// fails on a body that is not JSON, which counts as an error. Put a content
    /// type check and a size limit first in the error chain. When one of them says
    /// no, the response is not an error, and the jq check does not read the body:
    ///
    /// ```
    /// use bytes::Bytes;
    /// use hitbox_configuration::Endpoint;
    /// use hitbox_http::predicates::NeutralResponsePredicate;
    /// use hitbox_http::predicates::body::{JqOperation, Operation};
    /// use hitbox_http::predicates::header::Operation as HeaderOperation;
    /// use hitbox_http::predicates::response::{BodyPredicate, HeaderPredicate};
    /// use http::header::CONTENT_TYPE;
    /// use http_body_util::Full;
    ///
    /// let errors = NeutralResponsePredicate::new()
    ///     .header(HeaderOperation::contains(CONTENT_TYPE, "json"))
    ///     .body(Operation::limit(64 * 1024))
    ///     .body(Operation::jq(".errors?[]?", JqOperation::Exist).unwrap());
    /// let endpoint: Endpoint<Full<Bytes>, Full<Bytes>> =
    ///     Endpoint::builder().error_predicate(errors).build();
    /// ```
    pub fn error_predicate<P>(self, predicate: P) -> Self
    where
        P: Predicate<Subject = CacheableHttpResponse<ResBody>> + Send + Sync + 'static,
    {
        Self {
            error_predicates: Some(Arc::new(predicate)),
            ..self
        }
    }

    /// Set the key extractors.
    pub fn extractor<E>(self, extractor: E) -> Self
    where
        E: Extractor<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync + 'static,
    {
        Self {
            extractors: Some(Arc::new(extractor)),
            ..self
        }
    }

    /// Set the request-side tag extractor.
    pub fn request_tag_extractor<T>(self, extractor: T) -> Self
    where
        T: TagExtractor<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync + 'static,
    {
        Self {
            request_tag_extractors: Some(Arc::new(extractor)),
            ..self
        }
    }

    /// Set the response-side tag extractor.
    pub fn response_tag_extractor<T>(self, extractor: T) -> Self
    where
        T: TagExtractor<Subject = CacheableHttpResponse<ResBody>> + Send + Sync + 'static,
    {
        Self {
            response_tag_extractors: Some(Arc::new(extractor)),
            ..self
        }
    }

    /// Set the cache policy.
    pub fn policy(self, policy: PolicyConfig) -> Self {
        Self {
            policy: Arc::new(policy),
            ..self
        }
    }

    /// Build the Endpoint, using defaults for any unset fields.
    pub fn build(self) -> Endpoint<ReqBody, ResBody>
    where
        ReqBody: hyper::body::Body + Send + Unpin + Debug + 'static,
        ReqBody::Error: Debug + Send,
        ReqBody::Data: Send,
        ResBody: hyper::body::Body + Send + Unpin + 'static,
        ResBody::Error: Debug + Send,
        ResBody::Data: Send,
    {
        let default = Endpoint::<ReqBody, ResBody>::default();
        Endpoint {
            name: self.name,
            version: self.version,
            request_predicates: self
                .request_predicates
                .unwrap_or(default.request_predicates),
            response_predicates: self
                .response_predicates
                .unwrap_or(default.response_predicates),
            error_predicates: self.error_predicates.unwrap_or(default.error_predicates),
            extractors: self.extractors.unwrap_or(default.extractors),
            request_tag_extractors: self
                .request_tag_extractors
                .unwrap_or(default.request_tag_extractors),
            response_tag_extractors: self
                .response_tag_extractors
                .unwrap_or(default.response_tag_extractors),
            policy: self.policy,
        }
    }
}

impl<ReqBody, ResBody> Default for EndpointBuilder<ReqBody, ResBody>
where
    ReqBody: hyper::body::Body,
    ResBody: hyper::body::Body,
{
    fn default() -> Self {
        Self::new()
    }
}
