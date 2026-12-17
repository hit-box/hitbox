//! Cache configuration types and implementations.
//!
//! Provides [`Config`] (single configuration) and [`SelectiveConfig`] (multi-config routing),
//! both implementing [`CacheConfigs`] for use with cache services.

use std::sync::Arc;

pub use hitbox_core::config::{CacheConfig, CacheConfigs};
use hitbox_core::predicate::{Never, Predicate};
use hitbox_core::tag::{NeutralTagExtractor, TagExtractor};
use hitbox_core::{Extractor, SmolStr};

use crate::policy::PolicyConfig;

/// Boxed predicate for dynamic dispatch.
pub type BoxPredicate<R> = Box<dyn Predicate<Subject = R> + Send + Sync>;

/// Boxed extractor for dynamic dispatch.
pub type BoxExtractor<Req> = Box<dyn Extractor<Subject = Req> + Send + Sync>;

/// Boxed tag extractor for dynamic dispatch.
pub type BoxTagExtractor<S> = Box<dyn TagExtractor<Subject = S> + Send + Sync>;

/// Generic cache configuration.
///
/// A protocol-agnostic configuration that holds predicates, extractors, and policy.
/// Use this with any protocol (HTTP, gRPC, etc.) by providing appropriate
/// predicates and extractors.
///
/// # Example
///
/// ```
/// use hitbox::{Config, Extractor, KeyParts, ExtractorRejected};
/// use hitbox::policy::PolicyConfig;
/// use hitbox::predicate::Neutral;
/// use std::time::Duration;
/// #
/// # struct FixedKeyExtractor;
/// # #[async_trait::async_trait]
/// # impl Extractor for FixedKeyExtractor {
/// #     type Subject = String;
/// #     async fn get(
/// #         &self,
/// #         subject: Self::Subject,
/// #     ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
/// #         Ok(KeyParts::new(subject))
/// #     }
/// # }
///
/// let config = Config::builder()
///     .request_predicate(Neutral::<String>::new())
///     .response_predicate(Neutral::<String>::new())
///     .extractor(FixedKeyExtractor)
///     .policy(PolicyConfig::builder().ttl(Duration::from_secs(60)).build())
///     .build();
/// # let _: Config<
/// #     Neutral<String>,
/// #     Neutral<String>,
/// #     FixedKeyExtractor,
/// #     hitbox_core::tag::NeutralTagExtractor<String>,
/// #     hitbox_core::tag::NeutralTagExtractor<String>,
/// #     hitbox::predicate::Never<String>,
/// # > = config;
/// ```
pub struct Config<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> {
    request_predicate: Arc<ReqPred>,
    response_predicate: Arc<ResPred>,
    error_predicate: Arc<ErrPred>,
    extractor: Arc<Ext>,
    request_tag_extractors: Arc<ReqTagExt>,
    response_tag_extractors: Arc<ResTagExt>,
    policy: Arc<PolicyConfig>,
    namespace: SmolStr,
    version: u32,
}

impl<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> Clone
    for Config<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
{
    fn clone(&self) -> Self {
        Self {
            request_predicate: Arc::clone(&self.request_predicate),
            response_predicate: Arc::clone(&self.response_predicate),
            error_predicate: Arc::clone(&self.error_predicate),
            extractor: Arc::clone(&self.extractor),
            request_tag_extractors: Arc::clone(&self.request_tag_extractors),
            response_tag_extractors: Arc::clone(&self.response_tag_extractors),
            policy: Arc::clone(&self.policy),
            namespace: self.namespace.clone(),
            version: self.version,
        }
    }
}

impl<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> std::fmt::Debug
    for Config<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("request_predicate", &"...")
            .field("response_predicate", &"...")
            .field("error_predicate", &"...")
            .field("extractor", &"...")
            .field("request_tag_extractors", &"...")
            .field("response_tag_extractors", &"...")
            .field("policy", &self.policy)
            .field("namespace", &self.namespace)
            .field("version", &self.version)
            .finish()
    }
}

impl<Req, Res, ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> CacheConfig<Req, Res>
    for Config<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
where
    Req: Send,
    Res: Send,
    ReqPred: Predicate<Subject = Req> + Send + Sync + 'static,
    ResPred: Predicate<Subject = Res> + Send + Sync + 'static,
    ErrPred: Predicate<Subject = Res> + Send + Sync + 'static,
    Ext: Extractor<Subject = Req> + Send + Sync + 'static,
    ReqTagExt: TagExtractor<Subject = Req> + Send + Sync + 'static,
    ResTagExt: TagExtractor<Subject = Res> + Send + Sync + 'static,
{
    type RequestPredicate = Arc<ReqPred>;
    type ResponsePredicate = Arc<ResPred>;
    type ErrorPredicate = Arc<ErrPred>;
    type Extractor = Arc<Ext>;
    type RequestTagExtractor = Arc<ReqTagExt>;
    type ResponseTagExtractor = Arc<ResTagExt>;

    fn request_predicates(&self) -> Self::RequestPredicate {
        Arc::clone(&self.request_predicate)
    }

    fn response_predicates(&self) -> Self::ResponsePredicate {
        Arc::clone(&self.response_predicate)
    }

    fn error_predicates(&self) -> Self::ErrorPredicate {
        Arc::clone(&self.error_predicate)
    }

    fn extractors(&self) -> Self::Extractor {
        Arc::clone(&self.extractor)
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
        &self.namespace
    }

    fn version(&self) -> u32 {
        self.version
    }
}

impl<Req, Res, ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> CacheConfigs<Req, Res>
    for Config<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
where
    Req: Send,
    Res: Send,
    ReqPred: Predicate<Subject = Req> + Send + Sync + 'static,
    ResPred: Predicate<Subject = Res> + Send + Sync + 'static,
    ErrPred: Predicate<Subject = Res> + Send + Sync + 'static,
    Ext: Extractor<Subject = Req> + Send + Sync + 'static,
    ReqTagExt: TagExtractor<Subject = Req> + Send + Sync + 'static,
    ResTagExt: TagExtractor<Subject = Res> + Send + Sync + 'static,
{
    type Config = Self;

    fn configs(&self) -> &[Self::Config] {
        std::slice::from_ref(self)
    }
}

// =============================================================================
// SelectiveConfig
// =============================================================================

/// Multi-config container for selective caching.
///
/// Holds multiple [`CacheConfig`] instances evaluated in order by
/// [`SelectiveCacheFuture`](crate::fsm::SelectiveCacheFuture).
/// First matching configuration wins.
#[derive(Debug, Clone)]
pub struct SelectiveConfig<C> {
    configs: Vec<C>,
}

impl<C> SelectiveConfig<C> {
    /// Create a new selective config from a vector of configurations.
    pub fn new(configs: Vec<C>) -> Self {
        Self { configs }
    }
}

impl<Req, Res, C> CacheConfigs<Req, Res> for SelectiveConfig<C>
where
    C: CacheConfig<Req, Res>,
{
    type Config = C;

    fn configs(&self) -> &[C] {
        &self.configs
    }
}

// =============================================================================
// Builder
// =============================================================================

/// Builder for [`Config`].
///
/// Use [`Config::builder()`] to create a new builder.
pub struct ConfigBuilder<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> {
    request_predicate: ReqPred,
    response_predicate: ResPred,
    error_predicate: ErrPred,
    extractor: Ext,
    request_tag_extractors: ReqTagExt,
    response_tag_extractors: ResTagExt,
    policy: PolicyConfig,
    namespace: SmolStr,
    version: u32,
}

/// Marker type for unset builder fields.
///
/// This type is used in the typestate pattern for `ConfigBuilder`.
/// When you see `NotSet` in a compiler error, it means you haven't called
/// the corresponding builder method yet.
pub struct NotSet;

/// Trait for converting builder tag-extractor slots into a concrete tag extractor.
///
/// This implements option (d) for default tag extractors: when the builder
/// reaches `.build()`, the `Subject` type is inferred from the predicate's
/// associated type, and `NotSet` is materialized as `NeutralTagExtractor<Subject>`.
/// Real tag extractors pass through unchanged.
pub trait MaybeTagExtractor<Subject> {
    /// The resolved tag extractor type.
    type Output: TagExtractor<Subject = Subject> + Send + Sync + 'static;
    /// Convert the builder slot into the concrete tag extractor.
    fn into_tag_extractor(self) -> Self::Output;
}

impl<Subject> MaybeTagExtractor<Subject> for NotSet
where
    Subject: Send + 'static,
{
    type Output = NeutralTagExtractor<Subject>;
    fn into_tag_extractor(self) -> Self::Output {
        NeutralTagExtractor::default()
    }
}

impl<T, Subject> MaybeTagExtractor<Subject> for T
where
    T: TagExtractor<Subject = Subject> + Send + Sync + 'static,
{
    type Output = T;
    fn into_tag_extractor(self) -> Self::Output {
        self
    }
}

/// Trait for converting the builder's error predicate slot into a concrete
/// predicate.
///
/// `NotSet` becomes [`Never`]: only the response's own error check applies.
/// Real predicates pass through unchanged.
pub trait MaybeErrorPredicate<Subject> {
    /// The resolved error predicate type.
    type Output: Predicate<Subject = Subject> + Send + Sync + 'static;
    /// Convert the builder slot into the concrete predicate.
    fn into_error_predicate(self) -> Self::Output;
}

impl<Subject> MaybeErrorPredicate<Subject> for NotSet
where
    Subject: Send + 'static,
{
    type Output = Never<Subject>;
    fn into_error_predicate(self) -> Self::Output {
        Never::new()
    }
}

impl<T, Subject> MaybeErrorPredicate<Subject> for T
where
    T: Predicate<Subject = Subject> + Send + Sync + 'static,
{
    type Output = T;
    fn into_error_predicate(self) -> Self::Output {
        self
    }
}

impl Config<NotSet, NotSet, NotSet, NotSet, NotSet, NotSet> {
    /// Creates a new [`ConfigBuilder`].
    pub fn builder() -> ConfigBuilder<NotSet, NotSet, NotSet, NotSet, NotSet, NotSet> {
        ConfigBuilder::new()
    }
}

impl ConfigBuilder<NotSet, NotSet, NotSet, NotSet, NotSet, NotSet> {
    /// Creates a new builder with no fields set.
    pub fn new() -> Self {
        Self {
            request_predicate: NotSet,
            response_predicate: NotSet,
            error_predicate: NotSet,
            extractor: NotSet,
            request_tag_extractors: NotSet,
            response_tag_extractors: NotSet,
            policy: PolicyConfig::default(),
            namespace: SmolStr::default(),
            version: 0,
        }
    }
}

impl Default for ConfigBuilder<NotSet, NotSet, NotSet, NotSet, NotSet, NotSet> {
    fn default() -> Self {
        Self::new()
    }
}

impl<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
    ConfigBuilder<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
{
    /// Sets the request predicate.
    pub fn request_predicate<NewReqPred>(
        self,
        predicate: NewReqPred,
    ) -> ConfigBuilder<NewReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred> {
        ConfigBuilder {
            request_predicate: predicate,
            response_predicate: self.response_predicate,
            extractor: self.extractor,
            request_tag_extractors: self.request_tag_extractors,
            response_tag_extractors: self.response_tag_extractors,
            error_predicate: self.error_predicate,
            policy: self.policy,
            namespace: self.namespace,
            version: self.version,
        }
    }

    /// Sets the response predicate.
    pub fn response_predicate<NewResPred>(
        self,
        predicate: NewResPred,
    ) -> ConfigBuilder<ReqPred, NewResPred, Ext, ReqTagExt, ResTagExt, ErrPred> {
        ConfigBuilder {
            request_predicate: self.request_predicate,
            response_predicate: predicate,
            extractor: self.extractor,
            request_tag_extractors: self.request_tag_extractors,
            response_tag_extractors: self.response_tag_extractors,
            error_predicate: self.error_predicate,
            policy: self.policy,
            namespace: self.namespace,
            version: self.version,
        }
    }

    /// Sets the error predicate: it detects an upstream error in a response.
    ///
    /// A response that it matches, or cannot evaluate, is an upstream error, in
    /// addition to a response that reports one itself, such as an HTTP 5xx. An
    /// error is served and not stored. Without it, only the response's own check
    /// applies ([`Never`]).
    ///
    /// It runs before the response predicate, so a body size limit in the
    /// response predicate does not bound it. An error predicate that reads the
    /// body, such as a jq check in hitbox-http, reads all of it, and a body that
    /// is not JSON counts as an error: start the error predicate with its own
    /// content type check and size limit.
    pub fn error_predicate<NewErrPred>(
        self,
        predicate: NewErrPred,
    ) -> ConfigBuilder<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, NewErrPred> {
        ConfigBuilder {
            request_predicate: self.request_predicate,
            response_predicate: self.response_predicate,
            error_predicate: predicate,
            extractor: self.extractor,
            request_tag_extractors: self.request_tag_extractors,
            response_tag_extractors: self.response_tag_extractors,
            policy: self.policy,
            namespace: self.namespace,
            version: self.version,
        }
    }

    /// Sets the cache key extractor.
    pub fn extractor<NewExt>(
        self,
        extractor: NewExt,
    ) -> ConfigBuilder<ReqPred, ResPred, NewExt, ReqTagExt, ResTagExt, ErrPred> {
        ConfigBuilder {
            request_predicate: self.request_predicate,
            response_predicate: self.response_predicate,
            extractor,
            request_tag_extractors: self.request_tag_extractors,
            response_tag_extractors: self.response_tag_extractors,
            error_predicate: self.error_predicate,
            policy: self.policy,
            namespace: self.namespace,
            version: self.version,
        }
    }

    /// Sets the request tag extractor (for request-side cache invalidation).
    pub fn request_tags<NewReqTagExt>(
        self,
        tag_extractor: NewReqTagExt,
    ) -> ConfigBuilder<ReqPred, ResPred, Ext, NewReqTagExt, ResTagExt, ErrPred> {
        ConfigBuilder {
            request_predicate: self.request_predicate,
            response_predicate: self.response_predicate,
            extractor: self.extractor,
            request_tag_extractors: tag_extractor,
            response_tag_extractors: self.response_tag_extractors,
            error_predicate: self.error_predicate,
            policy: self.policy,
            namespace: self.namespace,
            version: self.version,
        }
    }

    /// Sets the response tag extractor (for response-side cache invalidation).
    pub fn response_tags<NewResTagExt>(
        self,
        tag_extractor: NewResTagExt,
    ) -> ConfigBuilder<ReqPred, ResPred, Ext, ReqTagExt, NewResTagExt, ErrPred> {
        ConfigBuilder {
            request_predicate: self.request_predicate,
            response_predicate: self.response_predicate,
            extractor: self.extractor,
            request_tag_extractors: self.request_tag_extractors,
            response_tag_extractors: tag_extractor,
            error_predicate: self.error_predicate,
            policy: self.policy,
            namespace: self.namespace,
            version: self.version,
        }
    }

    /// Sets the cache policy.
    pub fn policy(self, policy: PolicyConfig) -> Self {
        Self { policy, ..self }
    }

    /// Sets the name of this config: the scope of its cache keys
    /// ([`KeyScope::Name`](hitbox_core::KeyScope::Name)).
    ///
    /// Give each config that shares a backend its own name: two configs with the
    /// same extractors, such as `Path("/users/{id}")` and
    /// `Path("/orders/{id}")`, otherwise build the same key for different
    /// requests. In a list of configs, a config without a name uses its position,
    /// which moves with a reorder (see
    /// [`CacheConfig::namespace`]);
    /// separate cache layers on one backend need explicit names.
    pub fn namespace(self, namespace: impl Into<SmolStr>) -> Self {
        Self {
            namespace: namespace.into(),
            ..self
        }
    }

    /// Sets the version of this config's cache keys. Raising it makes every
    /// entry this config stored before miss, for example after a change to what
    /// the upstream returns. `0` by default.
    pub fn version(self, version: u32) -> Self {
        Self { version, ..self }
    }
}

impl<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
    ConfigBuilder<ReqPred, ResPred, Ext, ReqTagExt, ResTagExt, ErrPred>
where
    ReqPred: Predicate + Send + Sync + 'static,
    ResPred: Predicate + Send + Sync + 'static,
    Ext: Extractor + Send + Sync + 'static,
    ReqTagExt: MaybeTagExtractor<ReqPred::Subject>,
    ResTagExt: MaybeTagExtractor<ResPred::Subject>,
    ErrPred: MaybeErrorPredicate<ResPred::Subject>,
    ReqPred::Subject: Send + 'static,
    ResPred::Subject: Send + 'static,
{
    /// Builds the [`Config`].
    ///
    /// Required fields (`request_predicate`, `response_predicate`, `extractor`) must be set.
    /// Tag extractors default to [`NeutralTagExtractor`] and the error predicate to
    /// [`Never`] if not configured.
    pub fn build(
        self,
    ) -> Config<ReqPred, ResPred, Ext, ReqTagExt::Output, ResTagExt::Output, ErrPred::Output> {
        Config {
            request_predicate: Arc::new(self.request_predicate),
            response_predicate: Arc::new(self.response_predicate),
            error_predicate: Arc::new(self.error_predicate.into_error_predicate()),
            extractor: Arc::new(self.extractor),
            request_tag_extractors: Arc::new(self.request_tag_extractors.into_tag_extractor()),
            response_tag_extractors: Arc::new(self.response_tag_extractors.into_tag_extractor()),
            policy: Arc::new(self.policy),
            namespace: self.namespace,
            version: self.version,
        }
    }
}
