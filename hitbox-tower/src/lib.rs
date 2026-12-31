#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

pub mod future;
pub mod layer;
pub mod service;
pub mod upstream;

pub use ::http::{Method, StatusCode};
pub use hitbox::config::CacheConfig;
pub use hitbox::{Config, ConfigBuilder};
pub use hitbox_http::DEFAULT_CACHE_STATUS_HEADER;
pub use layer::{Cache, CacheBuilder, NotSet};
pub use upstream::TowerUpstream;
