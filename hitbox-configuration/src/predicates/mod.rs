use hitbox::Predicate;
use hitbox::predicate::{And, Neutral, Not};
use serde::{Deserialize, Deserializer};

use hitbox::config::BoxPredicate;

pub mod body;
pub mod header;
pub mod request;
pub mod response;
pub mod version;

/// Adds "`present` does not match" to the chain. A failure of `present` stays a failure.
fn and_absent<S, P>(
    inner: BoxPredicate<S>,
    present: impl FnOnce(Neutral<S>) -> P,
) -> BoxPredicate<S>
where
    S: Send + 'static,
    P: Predicate<Subject = S> + Send + Sync + 'static,
{
    Box::new(And::new(inner, Not::new(present(Neutral::new()))))
}

/// Reads the value of `exist` and `exists`: a boolean, or nothing, which means `true`.
fn deserialize_exist<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or(true))
}
