//! The bytes of a key part's value.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str;
use std::sync::Arc;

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
pub(super) const INLINE: usize = 22;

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
    pub(super) fn heap_size(&self) -> usize {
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
