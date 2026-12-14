//! A malformed path pattern in a configuration is a `ConfigError`, never a panic.

use std::error::Error as _;

use bytes::Bytes;
use hitbox::predicate::PredicateResult;
use hitbox_configuration::{ConfigEndpoint, ConfigEndpoints, ConfigError, Endpoint};
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http_body_util::Empty;

type Body = Empty<Bytes>;

const MALFORMED: [&str; 9] = [
    "/a/{id",
    "/a/{}",
    "/a/{*rest}/b",
    "/a/{x}{y}",
    // A name used twice
    "/a/{id}/{id}",
    // 26 parameters, one more than the router can take
    "/{a}/{b}/{c}/{d}/{e}/{f}/{g}/{h}/{i}/{j}/{k}/{l}/{m}/{n}/{o}/{p}/{q}/{r}/{s}/{t}/{u}/{v}/{w}/{x}/{y}/{z}",
    // What hitbox-http 0.2 accepted: a segment regex and both forms of the tail
    "/a/{id:\\d+}",
    "/files/{path}*",
    "/api/*",
];

fn build(yaml: &str) -> Result<Endpoint<Body, Body>, ConfigError> {
    serde_saphyr::from_str::<ConfigEndpoint>(yaml)
        .expect("the YAML itself is valid")
        .into_endpoint()
}

fn request(method: &str, uri: &str) -> CacheableHttpRequest<Body> {
    CacheableHttpRequest::from_request(
        http::Request::builder()
            .method(method)
            .uri(uri)
            .body(BufferedBody::Passthrough(Empty::new()))
            .unwrap(),
    )
}

async fn is_cacheable(endpoint: &Endpoint<Body, Body>, uri: &str) -> bool {
    matches!(
        endpoint
            .request_predicates
            .check(request("GET", uri))
            .await
            .unwrap(),
        PredicateResult::Cacheable(_)
    )
}

async fn key(endpoint: &Endpoint<Body, Body>, uri: &str) -> Vec<(String, Option<String>)> {
    let (_request, key) = endpoint
        .extractors
        .get(request("GET", uri))
        .await
        .unwrap()
        .into_cache_key();
    key.parts()
        .map(|part| (part.key().to_owned(), part.value_str().map(str::to_owned)))
        .collect()
}

/// The source of the rejection when the extractors reject the key of `uri`.
async fn rejection_source(endpoint: &Endpoint<Body, Body>, uri: &str) -> &'static str {
    endpoint
        .extractors
        .get(request("GET", uri))
        .await
        .expect_err("the key must be rejected")
        .rejection()
        .source()
}

fn assert_invalid_pattern(result: Result<Endpoint<Body, Body>, ConfigError>, pattern: &str) {
    match result {
        Err(ConfigError::InvalidPathPattern(error)) => assert_eq!(error.pattern(), pattern),
        Err(other) => panic!("expected InvalidPathPattern for {pattern:?}, got {other:?}"),
        Ok(_) => panic!("the malformed pattern {pattern:?} was accepted"),
    }
}

#[test]
fn malformed_pattern_in_a_path_predicate_is_an_error() {
    for pattern in MALFORMED {
        let yaml = format!("request:\n  - Path: '{pattern}'\npolicy:\n  Enabled: {{}}\n");
        assert_invalid_pattern(build(&yaml), pattern);
    }
}

#[test]
fn malformed_pattern_in_a_path_list_is_an_error() {
    for pattern in MALFORMED {
        let yaml = format!(
            "request:\n  - Path:\n      in: ['/ok/{{id}}', '{pattern}']\npolicy:\n  Enabled: {{}}\n"
        );
        assert_invalid_pattern(build(&yaml), pattern);
    }
}

#[test]
fn malformed_pattern_in_a_path_extractor_is_an_error() {
    for pattern in MALFORMED {
        let yaml = format!("extractors:\n  - Path: '{pattern}'\npolicy:\n  Enabled: {{}}\n");
        assert_invalid_pattern(build(&yaml), pattern);
    }
}

#[test]
fn malformed_pattern_in_a_path_tag_is_an_error() {
    for pattern in MALFORMED {
        let yaml =
            format!("tags:\n  request:\n    - Path: '{pattern}'\npolicy:\n  Enabled: {{}}\n");
        assert_invalid_pattern(build(&yaml), pattern);
    }
}

/// The router would take the `*` for plain text, and the pattern would match no
/// request at all.
#[test]
fn tail_of_the_earlier_syntax_is_an_error() {
    for pattern in ["/files/{path}*", "/api/*"] {
        let error = build(&format!(
            "request:\n  - Path: '{pattern}'\npolicy:\n  Enabled: {{}}\n"
        ))
        .expect_err("a trailing `*` should be rejected");

        assert_eq!(
            error.to_string(),
            format!(
                "invalid path pattern `{pattern}`: a trailing `*` matches only itself; \
                 write `{{*name}}` to match the rest of the path"
            )
        );
    }
}

/// The router would take `id:\d+` for the name of a segment that matches anything.
#[test]
fn segment_regex_of_the_earlier_syntax_is_an_error() {
    let error = build("request:\n  - Path: '/users/{id:\\d+}'\npolicy:\n  Enabled: {}\n")
        .expect_err("a segment regex should be rejected");

    assert_eq!(
        error.to_string(),
        "invalid path pattern `/users/{id:\\d+}`: a segment cannot have a regex; \
         use the `regex` operation of the path predicate or of the path extractor"
    );
}

#[test]
fn error_says_which_pattern_is_wrong_and_why() {
    let error = build("extractors:\n  - Path: '/users/{id'\npolicy:\n  Enabled: {}\n")
        .expect_err("the pattern should be rejected");

    assert_eq!(
        error.to_string(),
        "invalid path pattern `/users/{id`: parameters must be registered with a valid name"
    );
}

#[test]
fn error_in_an_endpoint_list_names_the_endpoint() {
    let yaml = r#"
- name: users
  request:
    - Path: "/users/{id}"
  policy:
    Enabled: {}
- name: orders
  request:
    - Path: "/orders/{id"
  policy:
    Enabled: {}
"#;
    let error = serde_saphyr::from_str::<ConfigEndpoints>(yaml)
        .unwrap()
        .into_endpoints::<Body, Body>()
        .expect_err("the second endpoint should be rejected");

    assert_eq!(error.to_string(), "Invalid endpoint at index 1 (`orders`)");
    assert_eq!(
        error.source().map(ToString::to_string).as_deref(),
        Some("invalid path pattern `/orders/{id`: parameters must be registered with a valid name")
    );
}

#[tokio::test]
async fn path_regex_limits_what_matches() {
    let endpoint = build(
        r#"
request:
  - Path:
      regex: '^/users/\d+$'
policy:
  Enabled: {}
"#,
    )
    .unwrap();
    assert!(is_cacheable(&endpoint, "/users/42").await);
    assert!(!is_cacheable(&endpoint, "/users/alice").await);
    assert!(!is_cacheable(&endpoint, "/users/42/").await);
}

#[tokio::test]
async fn path_regex_is_searched_for_anywhere_in_the_path() {
    let endpoint = build(
        r#"
request:
  - Path:
      regex: '\.(css|js)$'
policy:
  Enabled: {}
"#,
    )
    .unwrap();
    assert!(is_cacheable(&endpoint, "/static/app.js").await);
    assert!(!is_cacheable(&endpoint, "/static/app.json").await);
}

#[test]
fn path_regex_that_does_not_compile_is_an_error() {
    let error =
        build("request:\n  - Path:\n      regex: '^/users/(\\d+$'\npolicy:\n  Enabled: {}\n")
            .expect_err("the regex should be rejected");

    assert!(
        matches!(&error, ConfigError::InvalidRegex { pattern, .. } if pattern == "^/users/(\\d+$"),
        "{error:?}"
    );
}

/// serde would take `in` and drop the other key, so a `regex` next to it, even one
/// that does not compile, would pass unseen.
#[test]
fn path_with_both_in_and_regex_is_an_error() {
    for yaml in [
        "request:\n  - Path:\n      in: ['/users/{id}']\n      regex: '['\npolicy:\n  Enabled: {}\n",
        "request:\n  - Path:\n      regex: '^/users/\\d+$'\n      in: ['/users/{id}']\npolicy:\n  Enabled: {}\n",
    ] {
        assert!(
            serde_saphyr::from_str::<ConfigEndpoint>(yaml).is_err(),
            "accepted: {yaml}"
        );
    }
}

#[test]
fn path_operation_with_an_unknown_key_is_an_error() {
    let yaml =
        "request:\n  - Path:\n      regex: '^/users/'\n      flags: i\npolicy:\n  Enabled: {}\n";
    assert!(serde_saphyr::from_str::<ConfigEndpoint>(yaml).is_err());
}

#[tokio::test]
async fn valid_patterns_keep_matching() {
    let endpoint = build(
        r#"
request:
  - Path:
      in: ["/files/{*path}", "/static"]
policy:
  Enabled: {}
"#,
    )
    .unwrap();
    assert!(is_cacheable(&endpoint, "/files/docs/report.pdf").await);
    assert!(is_cacheable(&endpoint, "/static").await);
    assert!(!is_cacheable(&endpoint, "/static/app.js").await);
    // The rest of the path cannot be empty
    assert!(!is_cacheable(&endpoint, "/files/").await);
}

#[tokio::test]
async fn valid_patterns_keep_extracting_key_parts() {
    let endpoint = build(
        r#"
extractors:
  - Path: "/users/{user_id}/files/{*path}"
policy:
  Enabled: {}
"#,
    )
    .unwrap();

    assert_eq!(
        key(&endpoint, "/users/42/files/docs/report.pdf").await,
        vec![
            ("user_id".to_owned(), Some("42".to_owned())),
            ("path".to_owned(), Some("docs/report.pdf".to_owned())),
        ]
    );
    // A path that does not match the pattern rejects the key: without its parts,
    // every such path would share one key
    assert_eq!(rejection_source(&endpoint, "/orders/7").await, "path");
}

#[tokio::test]
async fn default_extractor_still_takes_the_method_and_the_whole_path() {
    let endpoint = build("policy:\n  Enabled: {}\n").unwrap();

    assert_eq!(
        key(&endpoint, "/api/users/42?page=3").await,
        vec![
            ("method".to_owned(), Some("GET".to_owned())),
            ("path".to_owned(), Some("/api/users/42".to_owned())),
        ]
    );
}

#[tokio::test]
async fn regex_extractor_takes_its_named_groups_as_key_parts() {
    let endpoint = build(
        r#"
extractors:
  - Path:
      regex: '^/users/(?P<user_id>\d+)(?:/files/(?P<file>.+))?$'
policy:
  Enabled: {}
"#,
    )
    .unwrap();

    assert_eq!(
        key(&endpoint, "/users/42/files/docs/report.pdf").await,
        vec![
            ("user_id".to_owned(), Some("42".to_owned())),
            ("file".to_owned(), Some("docs/report.pdf".to_owned())),
        ]
    );
    // A group that took no part in the match keeps its key part, without a value
    assert_eq!(
        key(&endpoint, "/users/42").await,
        vec![
            ("user_id".to_owned(), Some("42".to_owned())),
            ("file".to_owned(), None),
        ]
    );
    // The constraint of the segment applies: this path does not match, which
    // rejects the key
    assert_eq!(rejection_source(&endpoint, "/users/alice").await, "path");
}

#[test]
fn regex_extractor_without_a_named_group_is_an_error() {
    let error =
        build("extractors:\n  - Path:\n      regex: '^/users/(\\d+)$'\npolicy:\n  Enabled: {}\n")
            .expect_err("a regex without a named group adds no key parts");

    assert!(matches!(error, ConfigError::InvalidPathRegex(_)));
    assert_eq!(
        error.to_string(),
        "invalid path extractor regex `^/users/(\\d+)$`: it has no named capture group; \
         name each part of the key, as in `(?P<id>\\d+)`"
    );
}

#[test]
fn regex_extractor_that_does_not_compile_is_an_error() {
    let error =
        build("extractors:\n  - Path:\n      regex: '^/users/(?P<id>'\npolicy:\n  Enabled: {}\n")
            .expect_err("the regex is malformed");

    assert!(matches!(error, ConfigError::InvalidRegex { .. }));
}

#[test]
fn path_extractor_mapping_holds_only_a_regex() {
    let yaml = "extractors:\n  - Path:\n      regex: '(?P<id>x)'\n      pattern: /x\npolicy:\n  Enabled: {}\n";

    assert!(serde_saphyr::from_str::<ConfigEndpoint>(yaml).is_err());
}

#[tokio::test]
async fn regex_path_works_as_a_request_tag() {
    let endpoint = build(
        r#"
tags:
  request:
    - Path:
        regex: '^/users/(?P<user_id>\d+)$'
policy:
  Enabled: {}
"#,
    );

    assert!(endpoint.is_ok());
}
