//! Cache key types and construction.
//!
//! This module provides types for building and representing cache keys:
//!
//! - [`CacheKey`] - The complete cache key with prefix, version, and parts
//! - [`KeyScope`] - The config that scopes a key
//! - [`KeyKind`] - What a key addresses: a cached response or a tag timestamp
//! - [`KeyPart`] - A single key-value component of a cache key
//! - [`KeyValue`] - The bytes of a key part's value
//! - [`KeyParts`] - Builder for accumulating key parts during extraction
//!
//! ## Key Structure
//!
//! Cache keys have these components:
//!
//! 1. **Prefix** and **version** - Set by the request that built the key (a
//!    custom [`CacheableRequest`](crate::CacheableRequest) can use them, for
//!    example for a tenant); empty and 0 for keys built from extractors
//! 2. **Scope** and **scope version** - The config that built the key
//!    ([`KeyScope`]), set by the state machine; configs that share a backend
//!    keep their keys apart by it, without changing the prefix of the request
//! 3. **Parts** - List of key-value pairs extracted from requests, in groups:
//!    one group per extractor, so the key keeps the boundary between the
//!    contributions of two extractors, empty ones included
//! 4. **Kind** - What the key addresses ([`KeyKind`]): a cached response, or
//!    the invalidation timestamp of a tag, so neither can overwrite the other
//!
//! A part's name is text; its value is bytes ([`KeyValue`]), so a value that is
//! not UTF-8 is kept exactly.
//!
//! ## Format
//!
//! When serialized to string, keys follow this format:
//! `{scope}@v{scope version}/{prefix}:v{version}:key1=value1&key2=value2|key3=value3`
//!
//! - The scope is a name or `#` and a position, omitted without a scope
//! - Prefix is omitted if empty
//! - Versions are omitted if zero
//! - A tag key starts with `[tag] `
//! - `|` separates groups, `&` the parts of one group
//! - A value that is not UTF-8 is shown with escapes, such as `\xff`
//!
//! ```
//! use hitbox_core::{CacheKey, KeyPart};
//!
//! // Full format: prefix + version + parts
//! let key = CacheKey::new("api", 1, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "api:v1:id=42");
//!
//! // No prefix
//! let key = CacheKey::new("", 2, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "v2:id=42");
//!
//! // No version (v0)
//! let key = CacheKey::new("cache", 0, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "cache:id=42");
//!
//! // No prefix, no version
//! let key = CacheKey::new("", 0, vec![KeyPart::new("id", Some("42"))]);
//! assert_eq!(format!("{}", key), "id=42");
//!
//! // KeyPart with None value (key only, no value)
//! let key = CacheKey::new("", 0, vec![KeyPart::new("flag", None::<&str>)]);
//! assert_eq!(format!("{}", key), "flag");
//!
//! // Mixed: Some and None values
//! let key = CacheKey::new("api", 1, vec![
//!     KeyPart::new("method", Some("GET")),
//!     KeyPart::new("cached", None::<&str>),
//! ]);
//! assert_eq!(format!("{}", key), "api:v1:method=GET&cached");
//! ```
//!
//! ## Performance
//!
//! [`CacheKey`] uses `Arc` internally for cheap cloning - copying a key
//! only increments a reference count rather than cloning all parts.
//!
//! [`KeyPart`] names use [`SmolStr`] for small string optimization: short
//! strings (≤23 bytes) are stored inline without heap allocation.
//! [`KeyValue`] stores up to 22 bytes inline the same way.

use bitcode::__private::{
    Buffer, Decoder, Encoder, Result, VariantDecoder, VariantEncoder, Vec, View,
    invalid_enum_variant,
};
use bitcode::{Decode, Encode};
use core::num::NonZeroUsize;
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str;
use std::sync::Arc;

/// Inner structure containing the actual cache key data.
/// Wrapped in Arc for cheap cloning.
#[derive(Debug, serde::Serialize)]
struct CacheKeyInner {
    parts: Vec<KeyPart>,
    /// The number of parts in each group, in order; the lengths sum to
    /// `parts.len()`.
    #[serde(serialize_with = "serialize_groups")]
    groups: GroupLens,
    version: u32,
    prefix: SmolStr,
    scope: KeyScope,
    scope_version: u32,
    kind: KeyKind,
    /// Precalculated size of heap-allocated content: strings over 23 bytes,
    /// values over 22 bytes and the group lengths of more than four groups.
    #[serde(skip)]
    content_size: usize,
}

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
    fn heap_size(&self) -> usize {
        match self {
            KeyScope::Name(name) => name.len().saturating_sub(23),
            KeyScope::None | KeyScope::Position(_) => 0,
        }
    }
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
    inner: Arc<CacheKeyInner>,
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
    fn new(prefix: SmolStr, version: u32, parts: Vec<KeyPart>, groups: GroupLens) -> Self {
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

impl Encode for CacheKey {
    type Encoder = CacheKeyEncoder;
}

impl<'de> Decode<'de> for CacheKey {
    type Decoder = CacheKeyDecoder<'de>;
}

#[doc(hidden)]
#[derive(Default)]
pub struct CacheKeyEncoder {
    parts: <Vec<KeyPart> as Encode>::Encoder,
    groups: <[u32] as Encode>::Encoder,
    version: <u32 as Encode>::Encoder,
    prefix: <str as Encode>::Encoder,
    // The scope as a variant (0 = none, 1 = position, 2 = name) and its value
    scope: VariantEncoder<3>,
    scope_position: <u32 as Encode>::Encoder,
    scope_name: <str as Encode>::Encoder,
    scope_version: <u32 as Encode>::Encoder,
    // 0 = data, 1 = tag
    kind: VariantEncoder<2>,
}

impl Encoder<CacheKey> for CacheKeyEncoder {
    fn encode(&mut self, value: &CacheKey) {
        let inner = &value.inner;
        self.parts.encode(&inner.parts);
        self.groups.encode(&inner.groups[..]);
        self.version.encode(&inner.version);
        self.prefix.encode(inner.prefix.as_str());
        match &inner.scope {
            KeyScope::None => self.scope.encode(&0),
            KeyScope::Position(index) => {
                self.scope.encode(&1);
                self.scope_position.reserve(NonZeroUsize::MIN);
                self.scope_position.encode(index);
            }
            KeyScope::Name(name) => {
                self.scope.encode(&2);
                self.scope_name.reserve(NonZeroUsize::MIN);
                self.scope_name.encode(name.as_str());
            }
        }
        self.scope_version.encode(&inner.scope_version);
        self.kind.encode(&match inner.kind {
            KeyKind::Data => 0,
            KeyKind::Tag => 1,
        });
    }
}

impl Buffer for CacheKeyEncoder {
    fn collect_into(&mut self, out: &mut Vec<u8>) {
        self.parts.collect_into(out);
        self.groups.collect_into(out);
        self.version.collect_into(out);
        self.prefix.collect_into(out);
        self.scope.collect_into(out);
        self.scope_position.collect_into(out);
        self.scope_name.collect_into(out);
        self.scope_version.collect_into(out);
        self.kind.collect_into(out);
    }

    fn reserve(&mut self, additional: NonZeroUsize) {
        self.parts.reserve(additional);
        self.groups.reserve(additional);
        self.version.reserve(additional);
        self.prefix.reserve(additional);
        self.scope.reserve(additional);
        // The scope value is reserved per key: only a position or a name has one
        self.scope_version.reserve(additional);
        self.kind.reserve(additional);
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct CacheKeyDecoder<'de> {
    parts: <Vec<KeyPart> as Decode<'de>>::Decoder,
    groups: <Vec<u32> as Decode<'de>>::Decoder,
    version: <u32 as Decode<'de>>::Decoder,
    prefix: <&'de str as Decode<'de>>::Decoder,
    scope: VariantDecoder<'de, 3, false>,
    scope_position: <u32 as Decode<'de>>::Decoder,
    scope_name: <&'de str as Decode<'de>>::Decoder,
    scope_version: <u32 as Decode<'de>>::Decoder,
    kind: VariantDecoder<'de, 2, false>,
    /// The keys, decoded and checked while populating, in reverse order.
    decoded: Vec<CacheKey>,
}

impl<'de> CacheKeyDecoder<'de> {
    /// Decodes the next key, or `None` when its group lengths do not add up to
    /// its parts: damaged data, which must not become a key.
    fn decode_checked(&mut self) -> Option<CacheKey> {
        let parts: Vec<KeyPart> = self.parts.decode();
        let groups: Vec<u32> = self.groups.decode();
        let version = self.version.decode();
        let prefix: &str = self.prefix.decode();
        let scope = match self.scope.decode() {
            0 => KeyScope::None,
            1 => KeyScope::Position(self.scope_position.decode()),
            _ => {
                let name: &str = self.scope_name.decode();
                KeyScope::name(name)
            }
        };
        let scope_version = self.scope_version.decode();
        let kind = match self.kind.decode() {
            0 => KeyKind::Data,
            _ => KeyKind::Tag,
        };
        let total = groups
            .iter()
            .try_fold(0usize, |sum, &len| sum.checked_add(len as usize))?;
        if total != parts.len() {
            return None;
        }
        let mut inner = CacheKeyInner::new(
            SmolStr::new(prefix),
            version,
            parts,
            GroupLens::from_slice(&groups),
        );
        inner.content_size += scope.heap_size();
        inner.scope = scope;
        inner.scope_version = scope_version;
        inner.kind = kind;
        Some(CacheKey {
            inner: Arc::new(inner),
        })
    }
}

impl<'de> View<'de> for CacheKeyDecoder<'de> {
    fn populate(&mut self, input: &mut &'de [u8], length: usize) -> Result<()> {
        self.parts.populate(input, length)?;
        self.groups.populate(input, length)?;
        self.version.populate(input, length)?;
        self.prefix.populate(input, length)?;
        self.scope.populate(input, length)?;
        self.scope_position.populate(input, self.scope.length(1))?;
        self.scope_name.populate(input, self.scope.length(2))?;
        self.scope_version.populate(input, length)?;
        self.kind.populate(input, length)?;
        // Every key is decoded now, so that group lengths that do not add up fail
        // the decoding; `decode` cannot fail
        let mut decoded = Vec::with_capacity(length);
        for _ in 0..length {
            match self.decode_checked() {
                Some(key) => decoded.push(key),
                None => return invalid_enum_variant(),
            }
        }
        decoded.reverse();
        self.decoded = decoded;
        Ok(())
    }
}

impl<'de> Decoder<'de, CacheKey> for CacheKeyDecoder<'de> {
    fn decode(&mut self) -> CacheKey {
        self.decoded
            .pop()
            .expect("populate decodes one key per decode call")
    }
}

/// The number of parts in each group of a key. Up to four groups, which
/// covers most extractor chains, need no allocation.
type GroupLens = SmallVec<[u32; 4]>;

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

fn group_len(len: usize) -> u32 {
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

/// The value of a key part: bytes, compared and hashed as bytes.
///
/// A value from a request is kept exactly, even when it is not UTF-8. Values of
/// up to 22 bytes are stored inline, without a heap allocation.
///
/// # Examples
///
/// ```
/// use hitbox_core::KeyValue;
///
/// let text = KeyValue::from("GET");
/// assert_eq!(text.as_bytes(), b"GET");
/// assert_eq!(text.as_str(), Some("GET"));
///
/// // Bytes that are not UTF-8 stay as they are
/// let bytes = KeyValue::from(&b"\xff\xfe"[..]);
/// assert_eq!(bytes.as_bytes(), b"\xff\xfe");
/// assert_eq!(bytes.as_str(), None);
/// assert_eq!(bytes.to_string(), "\\xff\\xfe");
/// ```
#[derive(Clone)]
pub struct KeyValue(Repr);

/// The most bytes stored inline: the value then has the size of a `SmolStr`.
const INLINE: usize = 22;

#[derive(Clone)]
enum Repr {
    Inline { len: u8, bytes: [u8; INLINE] },
    Heap(Arc<[u8]>),
}

impl KeyValue {
    /// Returns the bytes of the value.
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Repr::Inline { len, bytes } => &bytes[..usize::from(*len)],
            Repr::Heap(bytes) => bytes,
        }
    }

    /// Returns the value as text, or `None` when it is not UTF-8.
    pub fn as_str(&self) -> Option<&str> {
        str::from_utf8(self.as_bytes()).ok()
    }

    /// Returns the number of bytes.
    pub fn len(&self) -> usize {
        self.as_bytes().len()
    }

    /// Returns `true` for a value of no bytes.
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    /// Bytes on the heap: none for an inline value.
    fn heap_size(&self) -> usize {
        match &self.0 {
            Repr::Inline { .. } => 0,
            Repr::Heap(bytes) => bytes.len(),
        }
    }
}

impl From<&[u8]> for KeyValue {
    fn from(bytes: &[u8]) -> Self {
        if bytes.len() <= INLINE {
            let mut inline = [0; INLINE];
            inline[..bytes.len()].copy_from_slice(bytes);
            KeyValue(Repr::Inline {
                len: bytes.len() as u8,
                bytes: inline,
            })
        } else {
            KeyValue(Repr::Heap(Arc::from(bytes)))
        }
    }
}

impl From<Vec<u8>> for KeyValue {
    fn from(bytes: Vec<u8>) -> Self {
        if bytes.len() <= INLINE {
            KeyValue::from(bytes.as_slice())
        } else {
            KeyValue(Repr::Heap(Arc::from(bytes)))
        }
    }
}

impl From<&Vec<u8>> for KeyValue {
    fn from(bytes: &Vec<u8>) -> Self {
        KeyValue::from(bytes.as_slice())
    }
}

impl<const N: usize> From<&[u8; N]> for KeyValue {
    fn from(bytes: &[u8; N]) -> Self {
        KeyValue::from(&bytes[..])
    }
}

impl From<&str> for KeyValue {
    fn from(text: &str) -> Self {
        KeyValue::from(text.as_bytes())
    }
}

impl From<String> for KeyValue {
    fn from(text: String) -> Self {
        KeyValue::from(text.into_bytes())
    }
}

impl From<&String> for KeyValue {
    fn from(text: &String) -> Self {
        KeyValue::from(text.as_bytes())
    }
}

impl From<&KeyValue> for KeyValue {
    fn from(value: &KeyValue) -> Self {
        value.clone()
    }
}

impl PartialEq for KeyValue {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for KeyValue {}

impl PartialOrd for KeyValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for KeyValue {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for KeyValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl AsRef<[u8]> for KeyValue {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::Display for KeyValue {
    /// The text of a UTF-8 value; bytes that are not UTF-8 as `\xNN` escapes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.as_str() {
            Some(text) => f.write_str(text),
            None => write!(f, "{}", self.as_bytes().escape_ascii()),
        }
    }
}

impl fmt::Debug for KeyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.as_bytes().escape_ascii())
    }
}

impl serde::Serialize for KeyValue {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.as_bytes())
    }
}

impl<'de> serde::Deserialize<'de> for KeyValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct BytesVisitor;

        impl<'de> serde::de::Visitor<'de> for BytesVisitor {
            type Value = KeyValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the bytes of a key value")
            }

            fn visit_bytes<E: serde::de::Error>(
                self,
                bytes: &[u8],
            ) -> std::result::Result<KeyValue, E> {
                Ok(KeyValue::from(bytes))
            }

            fn visit_str<E: serde::de::Error>(
                self,
                text: &str,
            ) -> std::result::Result<KeyValue, E> {
                Ok(KeyValue::from(text))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<KeyValue, A::Error> {
                let mut bytes = Vec::new();
                while let Some(byte) = seq.next_element::<u8>()? {
                    bytes.push(byte);
                }
                Ok(KeyValue::from(bytes))
            }
        }

        deserializer.deserialize_bytes(BytesVisitor)
    }
}

/// A single component of a cache key.
///
/// Each part represents a key-value pair extracted from a request.
/// The value is optional - some parts may be key-only (flags). The name is
/// text; the value is bytes ([`KeyValue`]).
///
/// # String Optimization
///
/// Names use [`SmolStr`], which stores small strings (≤23 bytes) inline without
/// heap allocation; values store up to 22 bytes inline the same way. This is
/// efficient for typical cache key components like "method", "path", "GET".
///
/// # Example
///
/// ```
/// use hitbox_core::KeyPart;
///
/// // Key with value
/// let method = KeyPart::new("method", Some("GET"));
/// assert_eq!(method.key(), "method");
/// assert_eq!(method.value(), Some(&b"GET"[..]));
/// assert_eq!(method.value_str(), Some("GET"));
///
/// // Key without value (flag)
/// let flag = KeyPart::new("cached", None::<&str>);
/// assert_eq!(flag.key(), "cached");
/// assert_eq!(flag.value(), None);
///
/// // A value that is not UTF-8
/// let raw = KeyPart::new("q", Some(&b"\xff"[..]));
/// assert_eq!(raw.value(), Some(&b"\xff"[..]));
/// assert_eq!(raw.value_str(), None);
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct KeyPart {
    key: SmolStr,
    value: Option<KeyValue>,
}

impl fmt::Display for KeyPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.key)?;
        if let Some(ref value) = self.value {
            write!(f, "={}", value)?;
        }
        Ok(())
    }
}

impl Encode for KeyPart {
    type Encoder = KeyPartEncoder;
}

impl<'de> Decode<'de> for KeyPart {
    type Decoder = KeyPartDecoder<'de>;
}

#[doc(hidden)]
#[derive(Default)]
pub struct KeyPartEncoder {
    key: <str as Encode>::Encoder,
    // Manual Option encoding: variant (0=None, 1=Some) + value
    value_variant: VariantEncoder<2>,
    value_bytes: <[u8] as Encode>::Encoder,
}

impl Encoder<KeyPart> for KeyPartEncoder {
    fn encode(&mut self, value: &KeyPart) {
        self.key.encode(value.key.as_str());
        // Manually encode Option<KeyValue> as variant + bytes
        self.value_variant.encode(&(value.value.is_some() as u8));
        if let Some(ref v) = value.value {
            self.value_bytes.reserve(NonZeroUsize::MIN);
            self.value_bytes.encode(v.as_bytes());
        }
    }
}

impl Buffer for KeyPartEncoder {
    fn collect_into(&mut self, out: &mut Vec<u8>) {
        self.key.collect_into(out);
        self.value_variant.collect_into(out);
        self.value_bytes.collect_into(out);
    }

    fn reserve(&mut self, additional: NonZeroUsize) {
        self.key.reserve(additional);
        self.value_variant.reserve(additional);
        // Don't reserve for value_bytes - we don't know how many are Some
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct KeyPartDecoder<'de> {
    key: <&'de str as Decode<'de>>::Decoder,
    value_variant: VariantDecoder<'de, 2, false>,
    value_bytes: <Vec<u8> as Decode<'de>>::Decoder,
}

impl<'de> View<'de> for KeyPartDecoder<'de> {
    fn populate(&mut self, input: &mut &'de [u8], length: usize) -> Result<()> {
        self.key.populate(input, length)?;
        self.value_variant.populate(input, length)?;
        // Get the count of Some values from variant decoder
        let some_count = self.value_variant.length(1);
        self.value_bytes.populate(input, some_count)?;
        Ok(())
    }
}

impl<'de> Decoder<'de, KeyPart> for KeyPartDecoder<'de> {
    fn decode(&mut self) -> KeyPart {
        let key_str: &str = self.key.decode();
        let value = if self.value_variant.decode() != 0 {
            let value_bytes: Vec<u8> = self.value_bytes.decode();
            Some(KeyValue::from(value_bytes))
        } else {
            None
        };
        KeyPart {
            key: SmolStr::new(key_str),
            value,
        }
    }
}

impl KeyPart {
    /// Creates a new key part.
    ///
    /// # Arguments
    ///
    /// * `key` - The key name
    /// * `value` - Optional value associated with the key: text or bytes
    pub fn new<K: AsRef<str>, V: Into<KeyValue>>(key: K, value: Option<V>) -> Self {
        KeyPart {
            key: SmolStr::new(key),
            value: value.map(Into::into),
        }
    }

    /// Returns the key name.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the bytes of the optional value.
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_ref().map(KeyValue::as_bytes)
    }

    /// Returns the value as text: `None` when there is no value or when it is
    /// not UTF-8.
    pub fn value_str(&self) -> Option<&str> {
        self.value.as_ref().and_then(KeyValue::as_str)
    }

    /// Returns the optional value.
    pub fn key_value(&self) -> Option<&KeyValue> {
        self.value.as_ref()
    }

    /// Returns a new `KeyPart` with the key replaced, keeping the value.
    pub fn with_key(self, key: impl AsRef<str>) -> Self {
        KeyPart {
            key: SmolStr::new(key),
            ..self
        }
    }

    /// Returns a new `KeyPart` with the key prefixed by `prefix.`.
    ///
    /// For example, `KeyPart("id", "42").prefixed("user")` produces `KeyPart("user.id", "42")`.
    pub fn prefixed(self, prefix: impl AsRef<str>) -> Self {
        KeyPart {
            key: SmolStr::new(format!("{}.{}", prefix.as_ref(), self.key)),
            ..self
        }
    }
}

/// Builder for accumulating cache key parts during extraction.
///
/// `KeyParts` carries both the subject being processed and the accumulated
/// key parts. This allows extractors to be chained while building up the
/// complete cache key.
///
/// # Groups
///
/// Each extractor adds its contribution as **one group**, with one call to
/// [`extend`](Self::extend) (or [`push`](Self::push) for a single part). The key
/// keeps the boundary between groups, so a chain of a header extractor and a
/// query extractor gives `[x=json, x=xml] + []` and `[x=json] + [x=xml]` different
/// keys. An extractor that adds several parts must add them with one `extend`:
/// one `push` per part would make one group per part, and a varying number of
/// such groups could again run into the next extractor's.
///
/// # Type Parameter
///
/// * `T` - The subject type (usually a request type)
///
/// # Usage
///
/// Extractors receive a `KeyParts<T>`, add their parts, and return it for
/// the next extractor in the chain. Finally, `into_cache_key()` is called
/// to produce the final [`CacheKey`].
#[derive(Debug)]
pub struct KeyParts<T: Sized> {
    subject: T,
    parts: Vec<KeyPart>,
    groups: GroupLens,
}

impl<T> KeyParts<T> {
    /// Creates a new `KeyParts` wrapping the given subject.
    pub fn new(subject: T) -> Self {
        KeyParts {
            subject,
            parts: Vec::new(),
            groups: GroupLens::new(),
        }
    }

    /// Adds a group of one key part: the contribution of an extractor that
    /// always adds exactly one part.
    pub fn push(&mut self, part: KeyPart) {
        self.parts.push(part);
        self.groups.push(1);
    }

    /// Adds the contribution of one extractor as one group, which may be empty.
    pub fn extend(&mut self, parts: impl IntoIterator<Item = KeyPart>) {
        let before = self.parts.len();
        self.parts.extend(parts);
        self.groups.push(group_len(self.parts.len() - before));
    }

    /// Consumes the builder and returns the subject with its cache key.
    ///
    /// The returned cache key has an empty prefix, version 0 and no scope; the
    /// state machine scopes it to its config with [`CacheKey::scoped`].
    pub fn into_cache_key(self) -> (T, CacheKey) {
        (
            self.subject,
            CacheKey {
                inner: Arc::new(CacheKeyInner::new(
                    SmolStr::default(),
                    0,
                    self.parts,
                    self.groups,
                )),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, value: &str) -> KeyPart {
        KeyPart::new(name, Some(value))
    }

    #[test]
    fn groups_keep_the_boundary_between_extractors() {
        // header [json, xml] + query [] against header [json] + query [xml]
        let a = CacheKey::from_groups("", 0, [vec![part("x", "json"), part("x", "xml")], vec![]]);
        let b = CacheKey::from_groups("", 0, [vec![part("x", "json")], vec![part("x", "xml")]]);
        assert_ne!(a, b);
        assert_eq!(a.parts().collect::<Vec<_>>(), b.parts().collect::<Vec<_>>());
        assert_eq!(a.to_string(), "x=json&x=xml|");
        assert_eq!(b.to_string(), "x=json|x=xml");
    }

    #[test]
    fn builder_records_one_group_per_call() {
        let mut parts = KeyParts::new(());
        parts.push(part("method", "GET"));
        parts.extend(Vec::new());
        parts.extend([part("tag", "a"), part("tag", "b")]);
        let (_, key) = parts.into_cache_key();
        let groups: Vec<usize> = key.groups().map(<[KeyPart]>::len).collect();
        assert_eq!(groups, [1, 0, 2]);
        assert_eq!(key.to_string(), "method=GET||tag=a&tag=b");
    }

    /// Up to four group lengths are stored inline; more go to the heap and
    /// count in the memory size.
    #[test]
    fn group_lengths_past_four_count_as_heap() {
        let groups = |n: usize| {
            CacheKey::from_groups("", 0, (0..n).map(|i| vec![part("p", &i.to_string())]))
        };
        let (four, five) = (groups(4), groups(5));
        assert_eq!(four.groups().count(), 4);
        assert_eq!(five.groups().count(), 5);
        let per_part = std::mem::size_of::<KeyPart>();
        assert_eq!(
            five.memory_size() - four.memory_size() - per_part,
            five.inner.groups.capacity() * 4
        );
    }

    #[test]
    fn scoped_sets_the_config_scope_and_keeps_the_request_prefix() {
        let key = CacheKey::from_groups("", 0, [vec![part("id", "5")]]);
        let users = key.clone().scoped(KeyScope::name("users"), 2);
        let orders = key.clone().scoped(KeyScope::name("orders"), 2);
        assert_ne!(users, orders);
        assert_ne!(users, key.clone().scoped(KeyScope::name("users"), 3));
        assert_eq!(users.scope(), &KeyScope::name("users"));
        assert_eq!(users.scope_version(), 2);
        assert_eq!((users.prefix(), users.version()), ("", 0));
        assert_eq!(users.to_string(), "users@v2/id=5");
        assert_eq!(users.groups().count(), 1);

        // A tenant in the prefix of the request stays apart under one scope
        let tenant = |prefix| {
            CacheKey::new(prefix, 2, vec![part("id", "1")]).scoped(KeyScope::name("users"), 0)
        };
        assert_ne!(tenant("aa"), tenant("bb"));
        assert_eq!(tenant("aa").to_string(), "users/aa:v2:id=1");
    }

    #[test]
    fn a_name_a_position_and_no_scope_are_different_keys() {
        let key = CacheKey::from_str("id", "1");
        let none = key.clone().scoped(KeyScope::None, 0);
        let position = key.clone().scoped(KeyScope::Position(1), 0);
        let name = key.clone().scoped(KeyScope::name("1"), 0);
        assert_eq!(none, key);
        assert_ne!(position, name);
        assert_ne!(position, none);
        assert_eq!(position.to_string(), "#1/id=1");
        assert_eq!(name.to_string(), "1/id=1");
        // A version without a scope also counts
        assert_ne!(key.clone().scoped(KeyScope::None, 1), key);
        assert_eq!(
            key.clone().scoped(KeyScope::None, 1).to_string(),
            "@v1/id=1"
        );
    }

    #[test]
    fn scoping_an_unshared_key_does_not_allocate_a_new_one() {
        let key = CacheKey::from_str("id", "1");
        let before = Arc::as_ptr(&key.inner);
        let scoped = key.scoped(KeyScope::Position(0), 0);
        assert_eq!(Arc::as_ptr(&scoped.inner), before);

        // A shared key is copied, and the copy keeps its own scope
        let shared = scoped.clone();
        let rescoped = scoped.scoped(KeyScope::name("users"), 0);
        assert_eq!(shared.scope(), &KeyScope::Position(0));
        assert_eq!(rescoped.scope(), &KeyScope::name("users"));
    }

    #[test]
    fn a_long_scope_name_counts_as_heap() {
        let key = CacheKey::from_str("id", "1");
        let name = "a config name longer than 23 bytes";
        let scoped = key.clone().scoped(KeyScope::name(name), 0);
        assert_eq!(scoped.memory_size() - key.memory_size(), name.len() - 23);
        let back = scoped.scoped(KeyScope::None, 0);
        assert_eq!(back.memory_size(), key.memory_size());
    }

    #[test]
    fn a_tag_key_never_equals_a_data_key() {
        let data = CacheKey::new("__hitbox_tag", 0, vec![part("tag", "product")]);
        let tag = data.clone().with_kind(KeyKind::Tag);
        assert_ne!(data, tag);
        assert_eq!(tag.kind(), KeyKind::Tag);
        assert_eq!(tag.to_string(), "[tag] __hitbox_tag:tag=product");
    }

    #[test]
    fn key_value_is_bytes() {
        let short = KeyValue::from("abc");
        let long = KeyValue::from("a value longer than twenty-two bytes");
        assert_eq!(short.as_bytes(), b"abc");
        assert_eq!(long.as_str(), Some("a value longer than twenty-two bytes"));
        assert_eq!(short.heap_size(), 0);
        assert_eq!(long.heap_size(), long.len());
        // Equality and hashing follow the bytes, whatever the storage
        assert_eq!(
            KeyValue::from(vec![1u8; 30]),
            KeyValue::from(&[1u8; 30][..])
        );
        assert_ne!(KeyValue::from(&b"\xff"[..]), KeyValue::from(&b"\xfe"[..]));
        let exactly_inline = KeyValue::from(&[7u8; INLINE][..]);
        assert_eq!(exactly_inline.heap_size(), 0);
        assert_eq!(exactly_inline.len(), INLINE);
    }

    #[test]
    fn none_and_empty_values_differ() {
        assert_ne!(
            KeyPart::new("flag", None::<&str>),
            KeyPart::new("flag", Some(""))
        );
    }

    #[test]
    fn bitcode_round_trip_keeps_groups_bytes_and_scope() {
        let key = |scope| {
            CacheKey::from_groups(
                "users",
                3,
                [
                    vec![part("method", "GET")],
                    vec![],
                    vec![
                        KeyPart::new("q", Some(&b"\xff\x00"[..])),
                        KeyPart::new("flag", None::<&str>),
                    ],
                    vec![part("long", "a value longer than twenty-two bytes")],
                ],
            )
            .scoped(scope, 4)
        };
        let keys = [
            key(KeyScope::None),
            key(KeyScope::Position(7)),
            key(KeyScope::name("a config name longer than 23 bytes")),
            key(KeyScope::None).with_kind(KeyKind::Tag),
        ];
        for key in &keys {
            let bytes = bitcode::encode(key);
            let decoded: CacheKey = bitcode::decode(&bytes).unwrap();
            assert_eq!(&decoded, key);
            assert_eq!(decoded.memory_size(), key.memory_size());
        }
        // Several keys in one buffer, with a scope value for some of them only
        let bytes = bitcode::encode(&keys.to_vec());
        let decoded: Vec<CacheKey> = bitcode::decode(&bytes).unwrap();
        assert_eq!(decoded, keys);
    }

    /// The layout of a key as the encoder writes it, with any group lengths.
    #[derive(bitcode::Encode)]
    struct RawKey {
        parts: Vec<KeyPart>,
        groups: Vec<u32>,
        version: u32,
        prefix: String,
        scope: RawScope,
        scope_version: u32,
        kind: RawKind,
    }

    #[derive(bitcode::Encode)]
    #[allow(dead_code)]
    enum RawScope {
        None,
        Position(u32),
        Name(String),
    }

    #[derive(bitcode::Encode)]
    #[allow(dead_code)]
    enum RawKind {
        Data,
        Tag,
    }

    #[test]
    fn bitcode_rejects_group_lengths_that_do_not_add_up() {
        let raw = |groups: Vec<u32>| RawKey {
            parts: vec![part("k", "v")],
            groups,
            version: 0,
            prefix: String::new(),
            scope: RawScope::None,
            scope_version: 0,
            kind: RawKind::Data,
        };
        let valid = bitcode::encode(&raw(vec![1]));
        assert_eq!(
            bitcode::decode::<CacheKey>(&valid).unwrap(),
            CacheKey::from_str("k", "v")
        );
        for groups in [vec![0], vec![2, 3], vec![u32::MAX, 2], vec![]] {
            let bytes = bitcode::encode(&raw(groups.clone()));
            assert!(
                bitcode::decode::<CacheKey>(&bytes).is_err(),
                "groups {groups:?}"
            );
        }
    }

    #[test]
    fn key_value_display_escapes_bytes() {
        let key = CacheKey::new(
            "",
            0,
            vec![KeyPart::new("q", Some(&b"caf\xc3\xa9\xff"[..]))],
        );
        assert_eq!(key.to_string(), "q=caf\\xc3\\xa9\\xff");
        let key = CacheKey::new("", 0, vec![part("q", "café")]);
        assert_eq!(key.to_string(), "q=café");
    }
}
