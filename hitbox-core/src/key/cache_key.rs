//! The cache key and its groups of parts.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{KeyKind, KeyPart, KeyScope, KeyValue};

/// Inner structure containing the actual cache key data.
/// Wrapped in Arc for cheap cloning.
#[derive(Debug, serde::Serialize)]
pub(super) struct CacheKeyInner {
    pub(super) parts: Vec<KeyPart>,
    /// The number of parts in each group, in order; the lengths sum to
    /// `parts.len()`.
    #[serde(serialize_with = "serialize_groups")]
    pub(super) groups: GroupLens,
    pub(super) version: u32,
    pub(super) prefix: SmolStr,
    pub(super) scope: KeyScope,
    pub(super) scope_version: u32,
    pub(super) kind: KeyKind,
    /// Precalculated size of heap-allocated content: strings over 23 bytes,
    /// values over 22 bytes and the group lengths of more than four groups.
    #[serde(skip)]
    pub(super) content_size: usize,
}

/// A cache key identifying a cached entry.
///
/// Cache keys are composed of:
/// - A **prefix** and a **version** that the request set (e.g. a tenant); a
///   key from extractors has an empty prefix and version 0
/// - A **scope** and a **scope version**: the config that built the key
///   ([`KeyScope`]), so configs that share a backend do not share keys
/// - A list of **parts** (key-value pairs) extracted from requests, in one
///   group per extractor
/// - A **kind** ([`KeyKind`]): a cached response, or a tag timestamp
///
/// Two keys are equal when all of these are equal, the group lengths included:
/// `[a, b] + []` and `[a] + [b]` are different keys.
///
/// # Cheap Cloning
///
/// `CacheKey` wraps its data in [`Arc`], making `clone()` an O(1) operation
/// that only increments a reference count. This is important because keys
/// are frequently passed around during cache operations.
///
/// # Example
///
/// ```
/// use hitbox_core::{CacheKey, KeyPart};
///
/// let key = CacheKey::new(
///     "api",
///     1,
///     vec![
///         KeyPart::new("method", Some("GET")),
///         KeyPart::new("path", Some("/users/123")),
///     ],
/// );
///
/// assert_eq!(key.prefix(), "api");
/// assert_eq!(key.version(), 1);
/// assert_eq!(format!("{}", key), "api:v1:method=GET&path=/users/123");
///
/// // The same parts in two groups are another key
/// let grouped = CacheKey::from_groups(
///     "api",
///     1,
///     [
///         vec![KeyPart::new("method", Some("GET"))],
///         vec![KeyPart::new("path", Some("/users/123"))],
///     ],
/// );
/// assert_ne!(grouped, key);
/// assert_eq!(format!("{}", grouped), "api:v1:method=GET|path=/users/123");
/// ```
#[derive(Clone, Debug, serde::Serialize)]
#[serde(into = "CacheKeyInner")]
pub struct CacheKey {
    pub(super) inner: Arc<CacheKeyInner>,
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        // Fast path: same Arc pointer
        Arc::ptr_eq(&self.inner, &other.inner) || self.inner == other.inner
    }
}

impl Eq for CacheKey {}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.hash(state);
    }
}

impl From<CacheKey> for CacheKeyInner {
    fn from(key: CacheKey) -> Self {
        // Try to unwrap Arc, or clone if shared
        Arc::try_unwrap(key.inner).unwrap_or_else(|arc| (*arc).clone())
    }
}

// The content size is an estimate derived from the other fields, and it
// depends on how the group lengths were allocated: it takes no part in
// equality or hashing.
impl PartialEq for CacheKeyInner {
    fn eq(&self, other: &Self) -> bool {
        self.parts == other.parts
            && self.groups == other.groups
            && self.version == other.version
            && self.prefix == other.prefix
            && self.scope == other.scope
            && self.scope_version == other.scope_version
            && self.kind == other.kind
    }
}

impl Eq for CacheKeyInner {}

impl Hash for CacheKeyInner {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts.hash(state);
        self.groups.hash(state);
        self.version.hash(state);
        self.prefix.hash(state);
        self.scope.hash(state);
        self.scope_version.hash(state);
        self.kind.hash(state);
    }
}

impl Clone for CacheKeyInner {
    fn clone(&self) -> Self {
        CacheKeyInner {
            parts: self.parts.clone(),
            groups: self.groups.clone(),
            version: self.version,
            prefix: self.prefix.clone(),
            scope: self.scope.clone(),
            scope_version: self.scope_version,
            kind: self.kind,
            content_size: self.content_size,
        }
    }
}

impl CacheKeyInner {
    /// A data key without a config scope.
    pub(super) fn new(
        prefix: SmolStr,
        version: u32,
        parts: Vec<KeyPart>,
        groups: GroupLens,
    ) -> Self {
        debug_assert_eq!(
            groups.iter().map(|&len| len as usize).sum::<usize>(),
            parts.len(),
            "the group lengths must sum to the number of parts"
        );
        let content_size = Self::calculate_content_size(&prefix, &parts, &groups);
        CacheKeyInner {
            parts,
            groups,
            version,
            prefix,
            scope: KeyScope::None,
            scope_version: 0,
            kind: KeyKind::Data,
            content_size,
        }
    }

    /// Calculate the size of heap-allocated content, apart from the scope.
    ///
    /// SmolStr stores strings ≤23 bytes inline, [`KeyValue`] stores values
    /// ≤22 bytes inline and up to four group lengths are inline (already
    /// counted in the struct size). Only longer strings and values, and more
    /// group lengths, need additional counting.
    fn calculate_content_size(prefix: &SmolStr, parts: &[KeyPart], groups: &GroupLens) -> usize {
        let heap_size = |len: usize| len.saturating_sub(23);

        heap_size(prefix.len())
            + parts
                .iter()
                .map(|p| heap_size(p.key().len()) + p.value.as_ref().map_or(0, KeyValue::heap_size))
                .sum::<usize>()
            + if groups.spilled() {
                groups.capacity() * std::mem::size_of::<u32>()
            } else {
                0
            }
    }

    /// The parts of each group, in order.
    fn groups(&self) -> impl Iterator<Item = &[KeyPart]> {
        let mut rest = self.parts.as_slice();
        self.groups.iter().map(move |&len| {
            let (group, tail) = rest.split_at(len as usize);
            rest = tail;
            group
        })
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Compact format:
        // [tag] scope@v{scope_version}/prefix:v{version}:key=value&key2=value2|key3=value3
        if self.inner.kind == KeyKind::Tag {
            f.write_str("[tag] ")?;
        }
        let scoped = match &self.inner.scope {
            KeyScope::None => false,
            KeyScope::Position(index) => {
                write!(f, "#{index}")?;
                true
            }
            KeyScope::Name(name) => {
                f.write_str(name)?;
                true
            }
        };
        if self.inner.scope_version > 0 {
            write!(f, "@v{}", self.inner.scope_version)?;
        }
        if scoped || self.inner.scope_version > 0 {
            f.write_str("/")?;
        }
        if !self.inner.prefix.is_empty() {
            write!(f, "{}:", self.inner.prefix)?;
        }
        if self.inner.version > 0 {
            write!(f, "v{}:", self.inner.version)?;
        }
        for (i, group) in self.inner.groups().enumerate() {
            if i > 0 {
                write!(f, "|")?;
            }
            for (j, part) in group.iter().enumerate() {
                if j > 0 {
                    write!(f, "&")?;
                }
                write!(f, "{}", part)?;
            }
        }
        Ok(())
    }
}

/// The number of parts in each group of a key. Up to four groups, which
/// covers most extractor chains, need no allocation.
pub(super) type GroupLens = SmallVec<[u32; 4]>;

fn serialize_groups<S: serde::Serializer>(
    groups: &GroupLens,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serde::Serialize::serialize(groups.as_slice(), serializer)
}

/// The group lengths of a key whose parts form one group.
fn single_group(len: usize) -> GroupLens {
    let mut groups = GroupLens::new();
    groups.push(group_len(len));
    groups
}

pub(super) fn group_len(len: usize) -> u32 {
    u32::try_from(len).expect("a group holds fewer than 2^32 key parts")
}

impl CacheKey {
    /// Returns an iterator over the key parts, in order, across all groups.
    pub fn parts(&self) -> impl Iterator<Item = &KeyPart> {
        self.inner.parts.iter()
    }

    /// Returns the parts of each group, in order: one group per extractor.
    pub fn groups(&self) -> impl Iterator<Item = &[KeyPart]> {
        self.inner.groups()
    }

    /// Returns the version that the request set: 0 for a key from extractors.
    pub fn version(&self) -> u32 {
        self.inner.version
    }

    /// Returns the prefix that the request set: empty for a key from extractors.
    pub fn prefix(&self) -> &str {
        &self.inner.prefix
    }

    /// Returns the config that scopes this key.
    pub fn scope(&self) -> &KeyScope {
        &self.inner.scope
    }

    /// Returns the version of the config that scopes this key.
    pub fn scope_version(&self) -> u32 {
        self.inner.scope_version
    }

    /// Returns what this key addresses: a cached response or a tag timestamp.
    pub fn kind(&self) -> KeyKind {
        self.inner.kind
    }

    /// Returns the estimated memory usage of this cache key in bytes.
    ///
    /// This includes:
    /// - Arc heap allocation (control block + CacheKeyInner)
    /// - Vec heap allocation (KeyPart elements)
    /// - Heap allocations of names over 23 bytes, values over 22 bytes and the
    ///   group lengths of more than four groups
    pub fn memory_size(&self) -> usize {
        use std::mem::size_of;

        // Arc heap allocation: strong count + weak count + data
        let arc_overhead = 2 * size_of::<usize>() + size_of::<CacheKeyInner>();

        // Vec heap allocation: each KeyPart element
        let vec_overhead = self.inner.parts.len() * size_of::<KeyPart>();

        arc_overhead + vec_overhead + self.inner.content_size
    }

    /// Creates a new cache key with the given components. The parts form one
    /// group.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Namespace prefix for the key
    /// * `version` - Version number for cache invalidation
    /// * `parts` - List of key-value parts
    pub fn new(prefix: impl Into<SmolStr>, version: u32, parts: Vec<KeyPart>) -> Self {
        let groups = single_group(parts.len());
        CacheKey {
            inner: Arc::new(CacheKeyInner::new(prefix.into(), version, parts, groups)),
        }
    }

    /// Creates a cache key from groups of parts, one group per extractor.
    ///
    /// An empty group counts: `[[a, b], []]` and `[[a], [b]]` are different keys.
    pub fn from_groups(
        prefix: impl Into<SmolStr>,
        version: u32,
        groups: impl IntoIterator<Item = Vec<KeyPart>>,
    ) -> Self {
        let mut parts = Vec::new();
        let mut lengths = GroupLens::new();
        for mut group in groups {
            lengths.push(group_len(group.len()));
            parts.append(&mut group);
        }
        CacheKey {
            inner: Arc::new(CacheKeyInner::new(prefix.into(), version, parts, lengths)),
        }
    }

    /// Returns this key in the scope and version of a config, in place of its
    /// config scope. The prefix and the version that the request set stay.
    ///
    /// The state machine scopes each key to the config that built it, so configs
    /// that share a backend do not share keys. A key that is not shared is
    /// changed in place, without a new allocation.
    pub fn scoped(mut self, scope: KeyScope, version: u32) -> Self {
        if self.inner.scope == scope && self.inner.scope_version == version {
            return self;
        }
        let inner = Arc::make_mut(&mut self.inner);
        inner.content_size = inner.content_size - inner.scope.heap_size() + scope.heap_size();
        inner.scope = scope;
        inner.scope_version = version;
        self
    }

    /// Returns this key with another kind.
    ///
    /// Keys from requests are [`KeyKind::Data`]; backends get tag keys from
    /// [`CacheTag::to_cache_key`](crate::CacheTag::to_cache_key). This method is
    /// for code that decodes stored keys.
    pub fn with_kind(mut self, kind: KeyKind) -> Self {
        if self.inner.kind != kind {
            Arc::make_mut(&mut self.inner).kind = kind;
        }
        self
    }

    /// Creates a simple cache key with a single key-value part.
    ///
    /// The prefix is empty and version is 0.
    pub fn from_str(key: &str, value: &str) -> Self {
        Self::new(SmolStr::default(), 0, vec![KeyPart::new(key, Some(value))])
    }

    /// Creates a cache key from a slice of key-value pairs, in one group.
    ///
    /// The prefix is empty and version is 0.
    pub fn from_slice(parts: &[(&str, Option<&str>)]) -> Self {
        let parts = parts
            .iter()
            .map(|(key, value)| KeyPart::new(key, *value))
            .collect();
        Self::new(SmolStr::default(), 0, parts)
    }
}
