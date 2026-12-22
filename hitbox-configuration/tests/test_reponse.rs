// @FIX: assert with final `crate::Endpoint`
use bytes::Bytes;
use hitbox_configuration::{
    ConfigEndpoint, Response,
    predicates::response::{Predicate, header, status},
    types::MaybeUndefined,
};
use http_body_util::Empty;
use indexmap::IndexMap;
use pretty_assertions::assert_eq;
use std::num::NonZeroU16;

#[test]
fn test_response_expression_flat_deserialize() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Status: 200
  - Status: 201
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();
    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![
            Predicate::Status(status::Operation::Eq(status::Eq::Implicit(
                NonZeroU16::new(200).unwrap(),
            ))),
            Predicate::Status(status::Operation::Eq(status::Eq::Implicit(
                NonZeroU16::new(201).unwrap(),
            ))),
        ])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_undefined_response_predicates() {
    let yaml_str = r"
policy:
  Enabled: {}
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();
    let expected = ConfigEndpoint {
        response: MaybeUndefined::Undefined,
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_null_response_predicates() {
    let yaml_str = r"
response: null
policy:
  Enabled: {}
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();
    let expected = ConfigEndpoint {
        response: MaybeUndefined::Null,
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_response_expression_into_predicates() {
    let yaml_str = r"
extractors: []
policy:
  Enabled: {}
response:
  And:
  - Status: 203
  - Or:
    - Status: 201
    - Status: 200
    - Status: 202
  - Status: 205
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();
    let _predicates = endpoint
        .response
        .unwrap_or_default()
        .into_predicates::<Empty<Bytes>>()
        .unwrap();
    // let expected = Endpoint {
    //     response: Response::Flat(vec![
    //         Predicate::Status(200.try_into().unwrap()),
    //         Predicate::Status(201.try_into().unwrap()),
    //     ]),
    //     ..Default::default()
    // };
    // assert_eq!(endpoint, expected);
}

#[test]
fn test_invalid_status_range_rejected() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Status:
      range: [299, 200]
";
    let result = serde_saphyr::from_str::<ConfigEndpoint>(yaml_str);
    assert!(
        result.is_err(),
        "Invalid range (start > end) should be rejected during deserialization"
    );
}

#[test]
fn test_valid_status_range_accepted() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Status:
      range: [200, 299]
";
    let result = serde_saphyr::from_str::<ConfigEndpoint>(yaml_str);
    assert!(
        result.is_ok(),
        "Valid range should be accepted: {:?}",
        result.err()
    );
}

#[test]
fn test_response_header_eq_deserialize() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      content-type: application/json
      cache-control: max-age=3600
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();

    let mut expected_headers = IndexMap::new();
    expected_headers.insert(
        "content-type".to_string(),
        header::HeaderValue::Eq("application/json".to_string()),
    );
    expected_headers.insert(
        "cache-control".to_string(),
        header::HeaderValue::Eq("max-age=3600".to_string()),
    );

    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![Predicate::Header(expected_headers)])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_response_header_exist_deserialize() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      x-custom-header:
        exist: true
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();

    let mut expected_headers = IndexMap::new();
    expected_headers.insert(
        "x-custom-header".to_string(),
        header::HeaderValue::Operation(header::HeaderValueOperation::Exist(true)),
    );

    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![Predicate::Header(expected_headers)])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_response_header_in_deserialize() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      content-type:
        - application/json
        - application/xml
      accept:
        - text/html
        - text/plain
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();

    let mut expected_headers = IndexMap::new();
    expected_headers.insert(
        "content-type".to_string(),
        header::HeaderValue::In(vec![
            "application/json".to_string(),
            "application/xml".to_string(),
        ]),
    );
    expected_headers.insert(
        "accept".to_string(),
        header::HeaderValue::In(vec!["text/html".to_string(), "text/plain".to_string()]),
    );

    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![Predicate::Header(expected_headers)])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_response_header_combined_with_status() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Status: 200
  - Header:
      content-type: application/json
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();

    let mut expected_headers = IndexMap::new();
    expected_headers.insert(
        "content-type".to_string(),
        header::HeaderValue::Eq("application/json".to_string()),
    );

    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![
            Predicate::Status(status::Operation::Eq(status::Eq::Implicit(
                NonZeroU16::new(200).unwrap(),
            ))),
            Predicate::Header(expected_headers),
        ])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_response_header_contains_deserialize() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      content-type:
        contains: json
      accept:
        contains: html
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();

    let mut expected_headers = IndexMap::new();
    expected_headers.insert(
        "content-type".to_string(),
        header::HeaderValue::Operation(header::HeaderValueOperation::Contains("json".to_string())),
    );
    expected_headers.insert(
        "accept".to_string(),
        header::HeaderValue::Operation(header::HeaderValueOperation::Contains("html".to_string())),
    );

    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![Predicate::Header(expected_headers)])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_response_header_regex_deserialize() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      content-type:
        regex: 'application/(json|xml)'
      x-version:
        regex: '^v\d+\.\d+\.\d+$'
";
    let endpoint: ConfigEndpoint = serde_saphyr::from_str(yaml_str).unwrap();

    let mut expected_headers = IndexMap::new();
    expected_headers.insert(
        "content-type".to_string(),
        header::HeaderValue::Operation(header::HeaderValueOperation::Regex(
            "application/(json|xml)".to_string(),
        )),
    );
    expected_headers.insert(
        "x-version".to_string(),
        header::HeaderValue::Operation(header::HeaderValueOperation::Regex(
            r"^v\d+\.\d+\.\d+$".to_string(),
        )),
    );

    let expected = ConfigEndpoint {
        response: MaybeUndefined::Value(Response::Flat(vec![Predicate::Header(expected_headers)])),
        ..Default::default()
    };
    assert_eq!(endpoint, expected);
}

#[test]
fn test_invalid_regex_pattern_rejected() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      content-type:
        regex: '[invalid(regex'
";
    let result = serde_saphyr::from_str::<ConfigEndpoint>(yaml_str);

    // The deserialization itself should succeed, but converting to predicates should fail
    // because regex compilation happens during into_predicates()
    if let Ok(endpoint) = result {
        let predicates_result = endpoint
            .response
            .unwrap_or_default()
            .into_predicates::<Empty<Bytes>>();
        assert!(
            predicates_result.is_err(),
            "Invalid regex pattern should cause error during into_predicates()"
        );
    } else {
        panic!("Deserialization should succeed; regex validation happens during into_predicates()");
    }
}

#[test]
fn test_valid_regex_pattern_accepted() {
    let yaml_str = r"
policy:
  Enabled: {}
response:
  - Header:
      content-type:
        regex: '^application/json.*$'
";
    let result = serde_saphyr::from_str::<ConfigEndpoint>(yaml_str);
    assert!(
        result.is_ok(),
        "Valid regex pattern should be accepted: {:?}",
        result.err()
    );

    // Also verify that into_predicates() works
    let endpoint = result.unwrap();
    let predicates = endpoint
        .response
        .unwrap_or_default()
        .into_predicates::<Empty<Bytes>>()
        .unwrap();
    // If we got here without panic, the regex compiled successfully
    drop(predicates);
}

async fn check_response(yaml: &str, status: u16) -> bool {
    use hitbox::predicate::PredicateResult;
    use hitbox_http::{BufferedBody, CacheableHttpResponse};
    use http::Response as HttpResponse;

    let response: Response = serde_saphyr::from_str(yaml).unwrap();
    let predicate = response.into_predicates().unwrap();
    let response = CacheableHttpResponse::from_response(
        HttpResponse::builder()
            .status(status)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    matches!(
        predicate.check(response).await.unwrap(),
        PredicateResult::Match(_)
    )
}

#[tokio::test]
async fn test_or_inside_and_keeps_the_predicates_before_it() {
    let yaml = r"
And:
  - Status: 404
  - Or:
    - Status: 200
    - Status: 404
";
    assert!(check_response(yaml, 404).await);
    assert!(!check_response(yaml, 200).await);
    assert!(!check_response(yaml, 500).await);
}
