use serde::{Deserialize, Deserializer};

pub mod body;
pub mod header;
pub mod request;
pub mod response;
pub mod version;

/// Reads the value of `exist` and `exists`: a boolean, or nothing, which means `true`.
fn deserialize_exist<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or(true))
}
