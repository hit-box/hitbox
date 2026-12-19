//! A key part and the builder that collects parts during extraction.

use std::fmt;
use std::sync::Arc;

use smol_str::SmolStr;

use super::cache_key::{CacheKeyInner, GroupLens, group_len};
use super::{CacheKey, KeyValue};
use crate::ExtractorRejection;
use crate::tag::CacheTag;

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
    pub(super) value: Option<KeyValue>,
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
    /// The tag texts that differ from the value, by the index of their part.
    tag_texts: Vec<(usize, String)>,
}

impl<T> KeyParts<T> {
    /// Creates a new `KeyParts` wrapping the given subject.
    pub fn new(subject: T) -> Self {
        KeyParts {
            subject,
            parts: Vec::new(),
            groups: GroupLens::new(),
            tag_texts: Vec::new(),
        }
    }

    /// The subject that the inner extractors handed back.
    ///
    /// An extractor that wraps another calls it first and reads its own data
    /// here, so the extractors of a chain run in the order they were added.
    pub fn subject(&self) -> &T {
        &self.subject
    }

    /// Takes the subject out, for an extractor that consumes it, such as one
    /// that reads a request body.
    ///
    /// Put the subject back with [`with_subject`](KeyParts::with_subject), or
    /// return it in an [`ExtractorRejected`](crate::ExtractorRejected) and drop
    /// the parts.
    ///
    /// ```
    /// use hitbox_core::{KeyPart, KeyParts};
    ///
    /// let mut parts = KeyParts::new(String::from("body"));
    /// parts.push(KeyPart::new("method", Some("GET")));
    ///
    /// let (body, parts) = parts.take_subject();
    /// let mut parts = parts.with_subject(body.to_uppercase());
    /// parts.push(KeyPart::new("len", Some(body.len().to_string())));
    ///
    /// assert_eq!(parts.subject(), "BODY");
    /// let (_, key) = parts.into_cache_key();
    /// assert_eq!(key.to_string(), "method=GET|len=4");
    /// ```
    pub fn take_subject(self) -> (T, KeyParts<()>) {
        let KeyParts {
            subject,
            parts,
            groups,
            tag_texts,
        } = self;
        let rest = KeyParts {
            subject: (),
            parts,
            groups,
            tag_texts,
        };
        (subject, rest)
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

    /// Adds one group like [`extend`](Self::extend), for values that read
    /// differently in a tag.
    ///
    /// Each part comes with the text that a tag shows in place of its value, or
    /// `None` when the tag shows the value itself. For example, the key value of a
    /// JSON string is `"42"` with quotes, so that it never equals the number, and
    /// its tag is `id=42`. The text is only for tags: it is not a part of the
    /// cache key.
    ///
    /// ```
    /// use hitbox_core::{KeyPart, KeyParts};
    ///
    /// let mut parts = KeyParts::new(());
    /// let id = KeyPart::new("id", Some(r#""42""#));
    /// parts.extend_with_tag_text([(id, Some("42".to_owned()))]);
    ///
    /// let (_, key) = parts.into_cache_key();
    /// assert_eq!(key.to_string(), r#"id="42""#);
    /// ```
    pub fn extend_with_tag_text(
        &mut self,
        parts: impl IntoIterator<Item = (KeyPart, Option<String>)>,
    ) {
        let before = self.parts.len();
        for (part, text) in parts {
            if let Some(text) = text {
                self.tag_texts.push((self.parts.len(), text));
            }
            self.parts.push(part);
        }
        self.groups.push(group_len(self.parts.len() - before));
    }

    /// Consumes the builder and returns the subject with one tag per part, or the
    /// rejection of the first value that has no text.
    pub(crate) fn into_tags(self) -> (T, Result<Vec<CacheTag>, ExtractorRejection>) {
        let mut texts = self.tag_texts.into_iter().peekable();
        let tags = self
            .parts
            .iter()
            .enumerate()
            .map(
                |(index, part)| match texts.next_if(|(of, _)| *of == index) {
                    Some((_, text)) => Ok(CacheTag::new(format!("{}={text}", part.key()))),
                    None => CacheTag::try_from(part),
                },
            )
            .collect();
        (self.subject, tags)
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

impl KeyParts<()> {
    /// Puts a subject into parts that [`take_subject`](KeyParts::take_subject)
    /// took it from.
    pub fn with_subject<T>(self, subject: T) -> KeyParts<T> {
        KeyParts {
            subject,
            parts: self.parts,
            groups: self.groups,
            tag_texts: self.tag_texts,
        }
    }
}
