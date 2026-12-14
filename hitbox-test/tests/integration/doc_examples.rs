//! Tools for the tests of the documentation examples: the READMEs and the book.

use bytes::Bytes;
use hitbox::policy::{EnabledCacheConfig, PolicyConfig};
use hitbox::predicate::PredicateResult;
use hitbox_configuration::backend::{
    BackendConfig, KeyFormat, KeySerialization, Moka, ValueFormat,
};
use hitbox_configuration::{Backend, ConfigEndpoints, Endpoint, parse_config};
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use http_body_util::Empty;
use serde::Deserialize;

pub type Body = Empty<Bytes>;

/// The file layout that the documentation shows.
#[derive(Deserialize)]
pub struct Config {
    pub backend: Backend,
    pub endpoints: ConfigEndpoints,
}

/// A fenced code block of a Markdown text.
pub struct CodeBlock<'a> {
    /// The text after the opening fence: the language and its attributes.
    pub info: &'a str,
    /// The lines between the fences.
    pub text: &'a str,
}

impl CodeBlock<'_> {
    /// The first word of the info string: `rust` for `rust,no_run`.
    pub fn language(&self) -> &str {
        self.info.split([',', ' ']).next().unwrap_or_default()
    }
}

/// Gives the fenced code blocks of a Markdown text.
pub fn code_blocks(markdown: &str) -> Vec<CodeBlock<'_>> {
    let mut blocks = Vec::new();
    // The open block: the length of its fence, its info string, the start of its text
    let mut open: Option<(usize, &str, usize)> = None;
    let mut line_start = 0;
    for line in markdown.split_inclusive('\n') {
        let line_end = line_start + line.len();
        let fence = line.trim_start();
        let backticks = fence.len() - fence.trim_start_matches('`').len();
        if backticks >= 3 {
            let info = fence[backticks..].trim();
            match open {
                None => open = Some((backticks, info, line_end)),
                // A fence closes the block if it is not shorter than the opening
                // fence and has no info string
                Some((length, open_info, text_start)) if backticks >= length && info.is_empty() => {
                    blocks.push(CodeBlock {
                        info: open_info,
                        text: &markdown[text_start..line_start],
                    });
                    open = None;
                }
                Some(_) => {}
            }
        }
        line_start = line_end;
    }
    assert!(open.is_none(), "a code block has no closing fence");
    blocks
}

/// Gives the text of each `yaml` code block of a Markdown text.
pub fn yaml_blocks(markdown: &str) -> Vec<&str> {
    code_blocks(markdown)
        .into_iter()
        .filter(|block| block.language() == "yaml")
        .map(|block| block.text)
        .collect()
}

/// Loads an example with one endpoint: the backend description and the endpoint.
pub fn load(yaml: &str) -> (Backend, Endpoint<Body, Body>) {
    let config: Config = parse_config(yaml).expect("the example is a valid configuration file");
    let mut endpoints = config
        .endpoints
        .into_endpoints()
        .expect("the endpoints of the example are valid");
    assert_eq!(endpoints.len(), 1, "the example has one endpoint");
    (config.backend, endpoints.remove(0))
}

/// The Moka backend of the examples. Only the value format is different.
pub fn moka(value: ValueFormat) -> Backend {
    Backend::Moka(BackendConfig {
        key: KeyFormat {
            format: KeySerialization::Bitcode,
        },
        value,
        backend: Moka {
            max_capacity: 10_000,
            label: None,
        },
    })
}

fn request(method: &str, uri: &str) -> CacheableHttpRequest<Body> {
    CacheableHttpRequest::from_request(
        http::Request::builder()
            .method(method)
            .uri(uri)
            .body(BufferedBody::Passthrough(Body::new()))
            .unwrap(),
    )
}

pub async fn caches_request(endpoint: &Endpoint<Body, Body>, method: &str, uri: &str) -> bool {
    matches!(
        endpoint
            .request_predicates
            .check(request(method, uri))
            .await,
        PredicateResult::Cacheable(_)
    )
}

pub async fn caches_response(endpoint: &Endpoint<Body, Body>, status: u16) -> bool {
    let response = CacheableHttpResponse::from_response(
        http::Response::builder()
            .status(status)
            .body(BufferedBody::Passthrough(Body::new()))
            .unwrap(),
    );
    matches!(
        endpoint.response_predicates.check(response).await,
        PredicateResult::Cacheable(_)
    )
}

/// Gives the parts of the cache key as `name=value`, in alphabetical order.
pub async fn key_parts(endpoint: &Endpoint<Body, Body>, method: &str, uri: &str) -> Vec<String> {
    let (_request, key) = endpoint
        .extractors
        .get(request(method, uri))
        .await
        .into_cache_key();
    let mut parts: Vec<String> = key
        .parts()
        .map(|part| format!("{}={}", part.key(), part.value().unwrap_or_default()))
        .collect();
    parts.sort();
    parts
}

pub fn enabled(endpoint: &Endpoint<Body, Body>) -> &EnabledCacheConfig {
    match endpoint.policy.as_ref() {
        PolicyConfig::Enabled(policy) => policy,
        PolicyConfig::Disabled => panic!("the example enables the cache"),
    }
}
