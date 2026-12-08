//! The examples of the book in `docs/` load, and they do what the book says.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use axum_test::TestServer;
use hitbox::SelectiveConfig;
use hitbox_configuration::backend::{Compression, ValueFormat, ValueSerialization};
use hitbox_configuration::parse_config;
use hitbox_tower::{Cache, DEFAULT_CACHE_STATUS_HEADER};

use super::doc_examples::{
    Body, Config, caches_request, caches_response, code_blocks, enabled, key_parts, load, moka,
    yaml_blocks,
};

/// The directory of the pages of the book.
const BOOK_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/src");

/// The file that makes documentation tests from the `rust` blocks of the book.
const RUST_EXAMPLES: &str = include_str!("../../src/book.rs");

const QUICK_START: &str = include_str!("../../../docs/src/configuration/quick-start.md");

/// Gives each page of the book: its path in `docs/src`, and its text.
fn pages() -> Vec<(String, String)> {
    fn visit(directory: &Path, pages: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(directory).expect("the directory of the book exists") {
            let path = entry.expect("the directory entry is readable").path();
            if path.is_dir() {
                visit(&path, pages);
            } else if path.extension().is_some_and(|extension| extension == "md") {
                let name = path
                    .strip_prefix(BOOK_SRC)
                    .expect("the page is in the book")
                    .to_str()
                    .expect("the path of the page is UTF-8")
                    .replace('\\', "/");
                let text = std::fs::read_to_string(&path).expect("the page is readable");
                pages.push((name, text));
            }
        }
    }

    let mut pages = Vec::new();
    visit(Path::new(BOOK_SRC), &mut pages);
    pages.sort();
    pages
}

/// A `yaml` block of the book is a complete configuration file: a backend and a
/// list of endpoints.
#[test]
fn each_yaml_example_of_the_book_loads() {
    let mut examples = 0;
    for (page, text) in pages() {
        for (index, yaml) in yaml_blocks(&text).into_iter().enumerate() {
            let example = format!("`yaml` block {} of {page}", index + 1);
            let config: Config = parse_config(yaml)
                .unwrap_or_else(|error| panic!("{example} does not load: {error}"));
            config
                .endpoints
                .into_endpoints::<Body, Body>()
                .unwrap_or_else(|error| {
                    // The error names the endpoint, and its source says what is wrong
                    let cause = error.source().map(ToString::to_string).unwrap_or_default();
                    panic!("{example} is not valid: {error}: {cause}")
                });
            examples += 1;
        }
    }
    assert!(examples > 0, "the test found no `yaml` block in the book");
}

/// rustdoc reads a code block with no language as Rust, and the book shows such
/// a block with no highlighting.
#[test]
fn each_code_block_of_the_book_names_its_language() {
    for (page, text) in pages() {
        for block in code_blocks(&text) {
            assert!(
                !block.language().is_empty(),
                "{page} has a code block with no language:\n{}",
                block.text
            );
        }
    }
}

/// `cargo test-book` compiles the `rust` blocks of the pages that `src/book.rs`
/// includes, and no other page.
#[test]
fn each_page_with_a_rust_example_is_a_documentation_test() {
    for (page, text) in pages() {
        let has_rust = code_blocks(&text)
            .iter()
            .any(|block| block.language() == "rust");
        if has_rust {
            assert!(
                RUST_EXAMPLES.contains(&format!("docs/src/{page}\"")),
                "{page} has a `rust` block: include the page in hitbox-test/src/book.rs"
            );
        }
    }
}

/// Gives the `hitbox.yaml` of the quick start.
fn quick_start_yaml() -> &'static str {
    match yaml_blocks(QUICK_START)[..] {
        [yaml] => yaml,
        _ => panic!("the quick start has one `yaml` block: `hitbox.yaml`"),
    }
}

/// `configuration/quick-start.md`, "Write the configuration file": the rule is
/// for `GET` requests to `/api/users/{id}`. Responses with a 2xx status go into
/// the cache. The cache key has the method and the `id`. An entry lives for five
/// minutes. The backend is Moka with room for 10,000 entries.
#[tokio::test]
async fn quick_start_file_does_what_the_chapter_says() {
    let (backend, endpoint) = load(quick_start_yaml());

    assert_eq!(endpoint.name.as_deref(), Some("user-by-id"));
    assert!(caches_request(&endpoint, "GET", "/api/users/42").await);
    assert!(!caches_request(&endpoint, "POST", "/api/users/42").await);
    assert!(!caches_request(&endpoint, "GET", "/api/orders/42").await);
    assert!(caches_response(&endpoint, 200).await);
    assert!(caches_response(&endpoint, 204).await);
    assert!(!caches_response(&endpoint, 400).await);
    assert_eq!(
        key_parts(&endpoint, "GET", "/api/users/42").await,
        ["id=42", "method=GET"]
    );
    assert_eq!(enabled(&endpoint).ttl, Some(Duration::from_secs(5 * 60)));
    assert_eq!(
        backend,
        moka(ValueFormat {
            format: ValueSerialization::MessagePack,
            compression: Compression::Disabled,
        })
    );
}

/// `configuration/quick-start.md`, "Run the server": the cache status header of
/// each request of the section, and the times that the handler runs.
#[tokio::test]
async fn quick_start_server_answers_as_the_chapter_says() {
    // The steps of the program of the chapter
    let config: Config = parse_config(quick_start_yaml()).expect("the file loads");
    let backend = config
        .backend
        .into_backend()
        .expect("hitbox-test turns on the `moka` feature");
    let endpoints = config
        .endpoints
        .into_endpoints::<axum::body::Body, axum::body::Body>()
        .expect("the endpoints are valid");
    let cache = Cache::builder()
        .backend(backend)
        .config(SelectiveConfig::new(endpoints))
        .build();

    let handler_runs = Arc::new(AtomicUsize::new(0));
    let runs = Arc::clone(&handler_runs);
    let user = move |axum::extract::Path(id): axum::extract::Path<u32>| {
        let runs = Arc::clone(&runs);
        async move {
            runs.fetch_add(1, Ordering::SeqCst);
            format!("user {id}\n")
        }
    };
    let app = Router::new()
        .route("/api/users/{id}", get(user))
        .layer(cache);
    let server = TestServer::new(app).expect("the test server starts");

    // Gives the status and the cache status header of the response to a `GET` request
    let send = async |uri: &str| {
        let response = server.get(uri).await;
        let cache_status = response
            .header(DEFAULT_CACHE_STATUS_HEADER)
            .to_str()
            .expect("the cache status is text")
            .to_owned();
        (response.status_code().as_u16(), cache_status)
    };
    let hit = |status: u16| (status, "HIT".to_owned());
    let miss = |status: u16| (status, "MISS".to_owned());

    // The same request two times: the handler runs one time
    assert_eq!(send("/api/users/42").await, miss(200));
    assert_eq!(send("/api/users/42").await, hit(200));
    assert_eq!(handler_runs.load(Ordering::SeqCst), 1);

    // Another `id` makes another cache key
    assert_eq!(send("/api/users/7").await, miss(200));
    assert_eq!(handler_runs.load(Ordering::SeqCst), 2);

    // Only a response with a 2xx status goes into the cache
    assert_eq!(send("/api/users/abc").await, miss(400));
    assert_eq!(send("/api/users/abc").await, miss(400));

    // The query is not a part of the cache key
    assert_eq!(send("/api/users/42?lang=en").await, hit(200));
    assert_eq!(handler_runs.load(Ordering::SeqCst), 2);
}
