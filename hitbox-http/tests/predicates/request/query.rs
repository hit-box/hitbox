use bytes::Bytes;
use hitbox::predicate::{Predicate, PredicateExt, PredicateResult};
use hitbox_http::predicates::NeutralRequestPredicate;
use hitbox_http::predicates::request::QueryPredicate;
use hitbox_http::predicates::request::query;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Empty;

#[tokio::test]
async fn test_request_query_predicates_positive() {
    let path = "/path/?name=value";
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri(path)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let predicate = NeutralRequestPredicate::new()
        .query(query::Operation::Eq("name".to_owned(), "value".to_owned()));
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));
}

#[tokio::test]
async fn test_request_query_predicates_multiple() {
    let path = "/path/?one=two&name=value";
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri(path)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let predicate = NeutralRequestPredicate::new().query(query::Operation::In(
        "name".to_owned(),
        vec!["value".to_owned(), "second-value".to_owned()],
    ));
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));
}

#[tokio::test]
async fn test_request_query_predicates_negative() {
    let path = "/path/?one=two&three=four";
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri(path)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let predicate = NeutralRequestPredicate::new().query(query::Operation::Eq(
        "name".to_owned(),
        "wrong-value".to_owned(),
    ));
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::NoMatch(_)));
}

#[tokio::test]
async fn test_request_query_from_conversions() {
    // From<&str> creates an Exist operation
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri("/path/?name=value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let op: query::Operation = "name".into();
    let predicate = NeutralRequestPredicate::new().query(op);
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));

    // From<(&str, &str)> creates an Eq operation
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri("/path/?format=json")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let op: query::Operation = ("format", "json").into();
    let predicate = NeutralRequestPredicate::new().query(op);
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));
}

#[tokio::test]
async fn test_request_query_constructors() {
    // eq + exist chained
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri("/path/?page=3&limit=10")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let predicate = NeutralRequestPredicate::new()
        .query(query::Operation::eq("page", "3"))
        .query(query::Operation::exist("limit"));
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));

    // any constructor
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .uri("/path/?sort=desc")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    );
    let predicate = NeutralRequestPredicate::new().query(query::Operation::any(
        "sort",
        vec!["asc".to_owned(), "desc".to_owned()],
    ));
    let prediction = predicate.check(request).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));
}

fn request_with_uri(uri: &str) -> CacheableHttpRequest<Empty<Bytes>> {
    CacheableHttpRequest::from_request(
        Request::builder()
            .uri(uri)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap(),
    )
}

#[tokio::test]
async fn test_request_query_predicate_matches_any_value_of_a_repeated_parameter() {
    for uri in [
        "/path/?tag=rust&tag=http",
        "/path/?tag[]=rust&tag[]=http",
        "/path/?tag%5B%5D=rust&tag%5B%5D=http",
    ] {
        let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("tag", "http"));
        let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)), "{uri}");
    }

    let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("tag", "grpc"));
    let prediction = predicate
        .check(request_with_uri("/path/?tag=rust&tag=http"))
        .await
        .unwrap();
    assert!(matches!(prediction, PredicateResult::NoMatch(_)));
}

#[tokio::test]
async fn test_request_query_predicate_matches_a_nested_parameter_by_full_name() {
    let uri = "/path/?page[number]=2&page[size]=10";

    let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("page[number]", "2"));
    let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));

    // The first segment alone is not a parameter
    let predicate = NeutralRequestPredicate::new().query(query::Operation::exist("page"));
    let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
    assert!(matches!(prediction, PredicateResult::NoMatch(_)));
}

#[tokio::test]
async fn test_request_query_predicate_reads_a_query_that_is_not_utf8() {
    // `%FF` is one byte in `other`; the parameter `name` still matches
    let uri = "/path/?name=value&other=%FF";

    let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("name", "value"));
    let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));

    let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("other", "value"));
    let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
    assert!(matches!(prediction, PredicateResult::NoMatch(_)));

    let predicate = NeutralRequestPredicate::new().query(query::Operation::exist("other"));
    let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));
}

#[tokio::test]
async fn test_request_query_predicate_compares_bytes() {
    // A percent-encoded UTF-8 value equals its text
    let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("q", "café"));
    let prediction = predicate
        .check(request_with_uri("/search?q=caf%C3%A9"))
        .await
        .unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));

    // A lossy reading would see U+FFFD in both values. As bytes they differ
    // from each other and from U+FFFD itself
    for uri in ["/search?q=%FF", "/search?q=%FE"] {
        let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("q", "\u{FFFD}"));
        let prediction = predicate.check(request_with_uri(uri)).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)), "{uri}");
    }
    let predicate = NeutralRequestPredicate::new().query(query::Operation::eq("q", "\u{FFFD}"));
    let prediction = predicate
        .check(request_with_uri("/search?q=%EF%BF%BD"))
        .await
        .unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));

    // A name with a byte that is not UTF-8 is a parameter of its own
    let predicate = NeutralRequestPredicate::new().query(query::Operation::exist("q"));
    let prediction = predicate
        .check(request_with_uri("/search?q%FF=1"))
        .await
        .unwrap();
    assert!(matches!(prediction, PredicateResult::NoMatch(_)));
}

#[tokio::test]
async fn test_request_query_predicate_under_not_still_declines_a_query_that_is_not_utf8() {
    // "Do not cache previews". A byte that is not UTF-8 in another parameter
    // must not hide `preview=true` from the predicate
    let not_a_preview = || {
        NeutralRequestPredicate::new()
            .query(query::Operation::eq("preview", "true"))
            .not()
    };

    let prediction = not_a_preview()
        .check(request_with_uri("/page?preview=true&x=%FF"))
        .await
        .unwrap();
    assert!(matches!(prediction, PredicateResult::NoMatch(_)));

    let prediction = not_a_preview()
        .check(request_with_uri("/page?x=%FF"))
        .await
        .unwrap();
    assert!(matches!(prediction, PredicateResult::Match(_)));
}

#[tokio::test]
async fn absent_matches_only_without_the_parameter() {
    for (uri, matches) in [
        ("/", true),
        ("/?other=%FF", true),
        ("/?nocache", false),
        ("/?nocache=", false),
        ("/?nocache=&nocache=x", false),
        ("/?no%63ache", false),
        ("/?nocache[]=", false),
    ] {
        let request = CacheableHttpRequest::from_request(
            Request::builder()
                .uri(uri)
                .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
                .unwrap(),
        );
        let predicate = NeutralRequestPredicate::new().query(query::Operation::absent("nocache"));
        let result = predicate.check(request).await.unwrap();
        assert_eq!(
            matches!(result, PredicateResult::Match(_)),
            matches,
            "{uri}"
        );
    }
}
