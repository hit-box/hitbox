//! What a key addresses and the config that scopes it.

use smol_str::SmolStr;

/// What a key addresses in a backend.
///
/// A backend can store the invalidation timestamps of tags among its entries
/// ([`CacheTag::to_cache_key`](crate::CacheTag::to_cache_key)). Their keys have
/// the kind [`Tag`](KeyKind::Tag), and a key of one kind never equals a key of
/// another, so no request can read or overwrite a timestamp, whatever the prefix
/// and the parts of its key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize)]
#[non_exhaustive]
pub enum KeyKind {
    /// A cached response: every key that a request builds.
    #[default]
    Data,
    /// The invalidation timestamp of a tag.
    Tag,
}

/// The config that scopes a key.
///
/// Configs that share a backend keep their keys apart by their scope. The scope
/// is a field of its own, next to the prefix and the version that the request
/// set: a config scope keeps the request's prefix, so a custom request that puts a
/// tenant in its prefix keeps its tenants apart under every config.
///
/// # Examples
///
/// ```
/// use hitbox_core::{CacheKey, KeyScope};
///
/// let key = CacheKey::from_str("id", "1");
/// // A name never equals a position
/// assert_ne!(
///     key.clone().scoped(KeyScope::name("1"), 0),
///     key.clone().scoped(KeyScope::Position(1), 0),
/// );
/// // The scope keeps the prefix and version of the request
/// let tenant = CacheKey::new("tenant-a", 2, vec![]).scoped(KeyScope::name("users"), 1);
/// assert_eq!((tenant.prefix(), tenant.version()), ("tenant-a", 2));
/// assert_eq!(tenant.to_string(), "users@v1/tenant-a:v2:");
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Serialize)]
#[non_exhaustive]
pub enum KeyScope {
    /// No config scope: the key as the request built it.
    #[default]
    None,
    /// An unnamed config, by its position in a list of configs.
    ///
    /// The position belongs to the place in the list, not to the config: after a
    /// reorder, a config can read the entries that another config stored there,
    /// for requests whose key parts are the same. Name the configs, or raise
    /// their versions, when a list of unnamed configs changes order.
    Position(u32),
    /// A named config. A name never equals a position: `Name("1")` and
    /// `Position(1)` are different scopes.
    Name(SmolStr),
}

impl KeyScope {
    /// Returns the scope of a named config.
    pub fn name(name: impl Into<SmolStr>) -> Self {
        KeyScope::Name(name.into())
    }

    /// The bytes of the scope on the heap: a name over 23 bytes.
    pub(super) fn heap_size(&self) -> usize {
        match self {
            KeyScope::Name(name) => name.len().saturating_sub(23),
            KeyScope::None | KeyScope::Position(_) => 0,
        }
    }
}
