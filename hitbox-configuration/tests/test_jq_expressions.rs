//! A jq expression that does not parse or compile is a `ConfigError` that names it.

use bytes::Bytes;
use hitbox_configuration::{ConfigEndpoint, ConfigError, Endpoint};
use http_body_util::Empty;

type Body = Empty<Bytes>;

/// One expression that does not parse, one that calls a function that does not exist.
const INVALID: [&str; 2] = [".user |", "nope(.user)"];

fn build(yaml: &str) -> Result<Endpoint<Body, Body>, ConfigError> {
    serde_saphyr::from_str::<ConfigEndpoint>(yaml)
        .expect("the YAML itself is valid")
        .into_endpoint()
}

fn assert_invalid_jq(result: Result<Endpoint<Body, Body>, ConfigError>, expression: &str) {
    match result {
        Err(ConfigError::InvalidJq(error)) => {
            assert_eq!(error.expression(), expression);
            let prefix = format!("invalid jq expression `{expression}`: ");
            assert!(error.to_string().starts_with(&prefix), "{error}");
        }
        Err(other) => panic!("expected InvalidJq for {expression:?}, got {other:?}"),
        Ok(_) => panic!("the jq expression {expression:?} was accepted"),
    }
}

#[test]
fn invalid_jq_expression_in_a_body_predicate_is_an_error() {
    for expression in INVALID {
        let yaml = format!(
            "request:\n  - Body:\n      jq:\n        expression: '{expression}'\n        exist: true\npolicy:\n  Enabled: {{}}\n"
        );
        assert_invalid_jq(build(&yaml), expression);
    }
}

#[test]
fn invalid_jq_expression_in_a_body_extractor_is_an_error() {
    for expression in INVALID {
        let yaml =
            format!("extractors:\n  - Body:\n      jq: '{expression}'\npolicy:\n  Enabled: {{}}\n");
        assert_invalid_jq(build(&yaml), expression);
    }
}
