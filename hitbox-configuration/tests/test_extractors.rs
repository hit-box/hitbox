use bytes::Bytes;
use hitbox_configuration::{
    ConfigEndpoint, ConfigError, Endpoint,
    extractors::{Extractor, method::Method, path::Path, version::Version},
    types::MaybeUndefined,
};
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http_body_util::Empty;
use pretty_assertions::assert_eq;

type Body = Empty<Bytes>;

#[test]
fn test_extractors_serialize() {
    let extractors = vec![
        Extractor::Method(Method::new()),
        Extractor::Path(Path::new("/greet/{name}")),
    ];
    let original_endpoint = ConfigEndpoint {
        extractors: MaybeUndefined::Value(extractors),
        ..Default::default()
    };
    let yaml_str = serde_saphyr::to_string(&original_endpoint).unwrap();
    println!("{}", yaml_str);
    let config = r"
policy:
  Enabled: {}
extractors:
  - Method: {}
  - Path: /greet/{name}
";
    let endpoint = serde_saphyr::from_str(config).unwrap();
    dbg!(&endpoint);
    assert_eq!(original_endpoint, endpoint);
}

#[test]
fn test_extractors_without_options_accept_null_and_empty_mapping() {
    // An empty value (`- Method:`) is YAML null, which serde-saphyr 2.1 rejects for braced
    // structs; `Method` and `Version` are unit structs so the documented form keeps parsing.
    let config = r"
- Method:
- Method: {}
- Version:
- Version: {}
";
    let extractors: Vec<Extractor> = serde_saphyr::from_str(config).unwrap();
    assert_eq!(
        extractors,
        vec![
            Extractor::Method(Method::new()),
            Extractor::Method(Method::new()),
            Extractor::Version(Version::new()),
            Extractor::Version(Version::new()),
        ]
    );
}

fn with_header_prefix(prefix: &str) -> Result<Endpoint<Body, Body>, ConfigError> {
    let yaml = format!(
        "extractors: [Header: {{name: {{starts: '{prefix}'}}}}]\npolicy:\n  Enabled: {{}}\n"
    );
    serde_saphyr::from_str::<ConfigEndpoint>(&yaml)
        .unwrap()
        .into_endpoint()
}

#[tokio::test]
async fn test_header_prefix_with_capital_letters_matches() {
    let request = http::Request::get("/")
        .header("X-API-Key", "acme")
        .body(BufferedBody::Passthrough(Empty::new()))
        .unwrap();
    let (_request, key) = with_header_prefix("X-API-")
        .unwrap()
        .extractors
        .get(CacheableHttpRequest::from_request(request))
        .await
        .unwrap()
        .into_cache_key();
    let names: Vec<_> = key.parts().map(|part| part.key()).collect();
    assert_eq!(names, ["x-api-key"]);
}

#[test]
fn test_header_prefix_that_is_not_a_header_name_is_an_error() {
    for prefix in ["X-API-Key:", ""] {
        let result = with_header_prefix(prefix);
        assert!(
            matches!(&result, Err(ConfigError::InvalidHeaderName(name, _)) if name == prefix),
            "{prefix:?}"
        );
    }
}
