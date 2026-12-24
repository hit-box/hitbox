use bytes::Bytes;
use hitbox_configuration::{ConfigEndpoint, types::MaybeUndefined};
use http_body_util::Empty;

type ReqBody = Empty<Bytes>;
type ResBody = Empty<Bytes>;

#[test]
fn test_extractors_variants() {
    for extractors in [
        MaybeUndefined::Undefined,
        MaybeUndefined::Null,
        MaybeUndefined::Value(vec![]),
    ] {
        let endpoint = ConfigEndpoint {
            extractors,
            ..Default::default()
        };
        assert!(endpoint.extractors::<ReqBody>().is_ok());
    }
}

#[test]
fn test_into_endpoint_variants() {
    // all undefined
    let endpoint = ConfigEndpoint::default();
    assert!(endpoint.into_endpoint::<ReqBody, ResBody>().is_ok());

    // all null
    let endpoint = ConfigEndpoint {
        extractors: MaybeUndefined::Null,
        request: MaybeUndefined::Null,
        response: MaybeUndefined::Null,
        ..Default::default()
    };
    assert!(endpoint.into_endpoint::<ReqBody, ResBody>().is_ok());
}

#[test]
fn test_into_endpoint_from_yaml() {
    let yaml_input = r"
request:
- Method: GET
- Path: /api/users/{id}
response:
- Status: 200
extractors:
- Method: ~
- Path: '/api/users/{id}'
policy:
  Enabled:
    ttl: 60s
";
    let config: ConfigEndpoint = serde_saphyr::from_str(yaml_input).unwrap();
    assert!(config.into_endpoint::<ReqBody, ResBody>().is_ok());
}

/// `exist` takes a boolean, or nothing, which means `true`.
#[test]
fn test_exist_takes_only_a_boolean() {
    let predicates = [
        ("request", "Header: {x-a: {exist: VALUE}}"),
        ("response", "Header: {x-a: {exist: VALUE}}"),
        ("request", "Query: {a: {exists: VALUE}}"),
    ];
    for (section, predicate) in predicates {
        let parse = |value| {
            let predicate = predicate.replace("VALUE", value);
            let yaml = format!("{section}:\n- {predicate}\npolicy: {{Enabled: {{ttl: 60s}}}}\n");
            serde_saphyr::from_str::<ConfigEndpoint>(&yaml)
        };
        assert_eq!(parse("").unwrap(), parse("true").unwrap(), "{predicate}");
        assert_ne!(
            parse("false").unwrap(),
            parse("true").unwrap(),
            "{predicate}"
        );
        for value in ["no-bool", "1", "[true]", "'false'"] {
            assert!(parse(value).is_err(), "{predicate} with {value}");
        }
    }
}

#[test]
fn jq_existence_requires_an_explicit_boolean_on_both_sides() {
    for section in ["request", "response"] {
        let parse = |flag: &str| {
            let yaml = format!(
                "{section}: [Body: {{jq: {{expression: '.error', exist: {flag}}}}}]\npolicy: {{Enabled: {{}}}}"
            );
            serde_saphyr::from_str::<ConfigEndpoint>(&yaml)
        };
        assert_ne!(parse("true").unwrap(), parse("false").unwrap());
        for flag in ["", "null", "~", "1", "'false'", "[true]"] {
            assert!(parse(flag).is_err(), "{section} with {flag:?}");
        }
    }
}
