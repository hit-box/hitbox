//! A failed predicate is logged at the debug level, and the event must not copy
//! values from the body: the log is not a place for request or response data.

use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hitbox::predicate::Never;
use hitbox::tag::NeutralTagExtractor;
use hitbox::{CacheableResponse, EntityPolicyConfig, ResponseCachePolicy};
use hitbox_http::predicates::NeutralResponsePredicate;
use hitbox_http::predicates::body::{JqExpression, JqOperation, Operation};
use hitbox_http::predicates::response::BodyPredicate;
use hitbox_http::{BufferedBody, CacheableHttpResponse};
use http::Response;
use http_body_util::Full;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::Registry;

const MARKER: &str = "PAYLOAD-MARKER";

/// Every field of every event, as text.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push_str(&format!(" {}={value}", field.name()));
    }
}

impl<S: Subscriber> Layer<S> for Events {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut text = String::new();
        event.record(&mut Fields(&mut text));
        self.0.lock().unwrap().push(text);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_jq_response_predicate_logs_no_body_values() {
    let events = Events::default();
    let _guard = tracing::subscriber::set_default(Registry::default().with(events.clone()));

    for expression in [".items[0]", ".items | error", "error(.items)"] {
        let response = Response::builder()
            .status(200)
            .body(BufferedBody::Passthrough(Full::new(Bytes::from(format!(
                r#"{{"items": "{MARKER}"}}"#
            )))))
            .unwrap();
        let predicate = NeutralResponsePredicate::new().body(Operation::Jq {
            filter: JqExpression::compile(expression).unwrap(),
            operation: JqOperation::Exist,
        });

        let (policy, _) = CacheableHttpResponse::from_response(response)
            .cache_policy(
                predicate,
                Never::new(),
                Some(NeutralTagExtractor::default()),
                &EntityPolicyConfig::default(),
            )
            .await;

        assert!(matches!(policy, ResponseCachePolicy::NonCacheable(_)));
    }

    let events = events.0.lock().unwrap();
    let failures: Vec<_> = events
        .iter()
        .filter(|event| event.contains("Response predicate failed"))
        .collect();
    assert_eq!(failures.len(), 3, "{events:#?}");
    for event in events.iter() {
        assert!(!event.contains(MARKER), "{event}");
    }
}
