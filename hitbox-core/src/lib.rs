#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

pub mod cacheable;
pub mod config;
pub mod context;
pub mod extractor;
pub mod key;
pub mod label;
pub mod offload;
pub mod policy;
pub mod predicate;
pub mod request;
pub mod response;
pub mod tag;
pub mod upstream;
pub mod value;

pub use cacheable::Cacheable;
pub use config::{CacheConfig, CacheConfigs};
pub use context::{
    BoxContext, CacheContext, CacheStatus, CacheStatusExt, Context, ReadMode, ResponseSource,
    finalize_context,
};
pub use extractor::{Extractor, ExtractorRejected, ExtractorRejection, StaticExtractor};
pub use key::{CacheKey, KeyKind, KeyPart, KeyParts, KeyScope, KeyValue};
pub use label::BackendLabel;
pub use offload::{DisabledOffload, Offload, OffloadKey};
pub use policy::{
    CacheBehaviorPolicy, CachePolicy, ConcurrencyLimit, EnabledCacheConfig, EntityPolicyConfig,
    PolicyConfig, PolicyConfigBuilder, StalePolicy, TagInvalidation,
};
pub use predicate::{
    And, Neutral, Never, Not, Or, Predicate, PredicateExt, PredicateFailed, PredicateFailure,
    PredicateResult,
};
pub use request::{
    CacheablePolicyData, CacheableRequest, NonCacheableReason, NonCacheableRequest,
    RequestCachePolicy,
};
pub use response::{CacheState, CacheableResponse, ResponseCachePolicy, check_error};
#[doc(hidden)]
pub use serde;
#[doc(hidden)]
pub use smallbox::space::S4;
#[doc(hidden)]
pub use smol_str::SmolStr;
pub use tag::{
    CacheTag, CacheTags, ChainTagExtractor, ExtractorExt, NeutralTagExtractor, TagAdapter,
    TagExtractor,
};
pub use upstream::Upstream;
pub use value::CacheValue;

/// Raw byte data type used for serialized cache values.
/// Using `Bytes` provides efficient zero-copy cloning via reference counting.
pub type Raw = bytes::Bytes;
