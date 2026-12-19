//! The extractors of a chain run in the order they are added, and the first one
//! that rejects ends the chain.

use bytes::Bytes;
use hitbox::Extractor;
use hitbox_http::extractors::body::{BodyConfig, BodyExtractor, IntoBodyExtraction};
use hitbox_http::extractors::header::{self, HeaderConfig, HeaderExtractor};
use hitbox_http::extractors::query::{self, QueryConfig, QueryExtractor};
use hitbox_http::extractors::{
    MethodConfig, MethodExtractor, NeutralExtractor, PathExtractor, VersionConfig, VersionExtractor,
};
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Full;
use regex::bytes::Regex;

type HttpRequest = CacheableHttpRequest<Full<Bytes>>;

/// No extractor below has a key for this request: the path is not an order, the
/// values are not numbers, and the jq filter fails on a number.
fn request() -> HttpRequest {
    CacheableHttpRequest::from_request(
        Request::post("/users/42?page=last")
            .header("x-tenant", "acme")
            .body(BufferedBody::Passthrough(Full::from("1")))
            .unwrap(),
    )
}

const ORDER_PATH: &str = "/orders/{id}";

fn number_in_query() -> QueryConfig {
    QueryConfig::name(query::NameSelector::exact("page"))
        .value(query::ValueExtractor::Regex(Regex::new(r"^\d+$").unwrap()))
}

fn number_in_header() -> HeaderConfig {
    HeaderConfig::name(header::NameSelector::exact("x-tenant"))
        .value(header::ValueExtractor::Regex(Regex::new(r"^\d+$").unwrap()))
}

fn items() -> impl IntoBodyExtraction {
    BodyConfig::new().jq(".[]").unwrap()
}

/// The extractor that rejected the request, and whether the body was read.
async fn rejection<E>(extractor: E) -> (&'static str, bool)
where
    E: Extractor<Subject = HttpRequest> + Send + Sync,
{
    let rejected = extractor
        .get(request())
        .await
        .expect_err("the extractor rejects the request");
    let (request, rejection) = rejected.into_parts();
    let request = request.into_request();
    assert_eq!(request.uri(), "/users/42?page=last");
    let unread = matches!(request.into_body(), BufferedBody::Passthrough(_));
    (rejection.source(), !unread)
}

#[tokio::test]
async fn a_rejection_before_the_body_extractor_leaves_the_body_unread() {
    let chain = NeutralExtractor::new;
    let path = rejection(chain().path(ORDER_PATH).body(items())).await;
    assert_eq!(path, ("path", false));
    let query = rejection(chain().query(number_in_query()).body(items())).await;
    assert_eq!(query, ("query", false));
    let header = rejection(chain().header(number_in_header()).body(items())).await;
    assert_eq!(header, ("header", false));
}

#[tokio::test]
async fn a_body_extractor_added_first_runs_first() {
    let chain = || NeutralExtractor::new().body(items());
    assert_eq!(rejection(chain().path(ORDER_PATH)).await, ("body", true));
    assert_eq!(
        rejection(chain().query(number_in_query())).await,
        ("body", true)
    );
    assert_eq!(
        rejection(chain().header(number_in_header())).await,
        ("body", true)
    );
}

#[tokio::test]
async fn the_first_extractor_that_rejects_names_the_reason() {
    let chain = NeutralExtractor::new;
    let path_first = chain()
        .path(ORDER_PATH)
        .query(number_in_query())
        .header(number_in_header());
    assert_eq!(rejection(path_first).await.0, "path");
    let query_first = chain()
        .query(number_in_query())
        .header(number_in_header())
        .path(ORDER_PATH);
    assert_eq!(rejection(query_first).await.0, "query");
    let header_first = chain()
        .header(number_in_header())
        .path(ORDER_PATH)
        .query(number_in_query());
    assert_eq!(rejection(header_first).await.0, "header");
}

#[tokio::test]
async fn key_parts_follow_the_chain_around_a_body_extractor() {
    let extractor = NeutralExtractor::new()
        .method(MethodConfig::new())
        .path("/users/{id}")
        .body(BodyConfig::new().jq("{total: .}").unwrap())
        .query("page")
        .header("x-tenant")
        .version(VersionConfig::new());

    let (request, key) = extractor.get(request()).await.unwrap().into_cache_key();

    let names: Vec<Vec<&str>> = key
        .groups()
        .map(|group| group.iter().map(|part| part.key()).collect())
        .collect();
    assert_eq!(
        names,
        [
            ["method"],
            ["id"],
            ["total"],
            ["page"],
            ["x-tenant"],
            ["version"]
        ]
    );
    assert!(matches!(
        request.into_request().into_body(),
        BufferedBody::Complete { .. }
    ));
}
