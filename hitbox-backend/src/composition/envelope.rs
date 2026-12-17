//! Zero-copy envelope format for CompositionBackend.
//!
//! This module provides an optimized envelope serialization format that avoids
//! re-serializing already-serialized data. Instead of using bitcode to serialize
//! the entire envelope structure (which would re-serialize the Bytes payload),
//! we use a safe bytemuck repr(C) header followed by raw bytes.
//!
//! ## Format Layout
//!
//! ```text
//! [EnvelopeHeader (56 bytes)][L1 data][L2 data (if Both variant)][Tags postcard (if tags_len > 0)]
//! ```
//!
//! When both layers of a Both variant hold the same buffer, the payload is
//! stored once and L2 shares it after deserialization.
//!
//! ## Performance
//!
//! Compared to bitcode serialization:
//! - 100KB payload: 39x faster serialization, 62x faster deserialization
//! - 1MB payload: 33x faster serialization, 59x faster deserialization
//!
//! The implementation uses bytemuck for safe zero-copy type conversions,
//! achieving 1.7-3.1% better performance than unsafe pointer casting.

use bytemuck::{Pod, Zeroable};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use hitbox_core::{CacheValue, Raw};
use std::io::{self, Write};

use crate::{BackendError, BackendResult};

/// Fixed-size header for envelope format using repr(C) with bytemuck for safe zero-copy casting.
///
/// Layout (fields grouped by size to minimize padding):
/// - discriminant: 1 byte (0=L1, 1=L2, 2=Both, 3=Both with one payload shared by L1 and L2)
/// - _pad1: 3 bytes (align to u32)
/// - l1_len: 4 bytes (u32 little-endian)
/// - l2_len: 4 bytes (u32 little-endian)
/// - tags_len: 4 bytes (u32 little-endian) - length of postcard tag bytes after data; 0 = no tags
/// - created_secs: 8 bytes (i64 little-endian) - seconds since Unix epoch
/// - expire_secs: 8 bytes (i64 little-endian) - 0 if None
/// - stale_secs: 8 bytes (i64 little-endian) - 0 if None
/// - created_nanos: 4 bytes (u32 little-endian) - nanoseconds component
/// - expire_nanos: 4 bytes (u32 little-endian) - nanoseconds component
/// - stale_nanos: 4 bytes (u32 little-endian) - nanoseconds component
/// - _pad2: 4 bytes (struct tail alignment)
///
/// Total: 56 bytes
///
/// Padding fields are explicitly defined and zero-initialized to satisfy bytemuck's Pod trait
/// requirements. This enables safe zero-copy type conversion while maintaining optimal alignment.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct EnvelopeHeader {
    discriminant: u8,
    _pad1: [u8; 3],
    l1_len: u32,
    l2_len: u32,
    tags_len: u32, // length of postcard-serialized CacheTags after L1+L2 data; 0 = no tags
    // i64 fields grouped together (8-byte aligned, no inter-field padding)
    created_secs: i64,
    expire_secs: i64,
    stale_secs: i64,
    // u32 fields grouped together
    created_nanos: u32,
    expire_nanos: u32,
    stale_nanos: u32,
    _pad2: [u8; 4], // struct tail alignment to 8
}

impl EnvelopeHeader {
    const SIZE: usize = std::mem::size_of::<Self>();

    fn new_l1(
        l1_len: usize,
        tags_len: usize,
        created: DateTime<Utc>,
        expire: Option<DateTime<Utc>>,
        stale: Option<DateTime<Utc>>,
    ) -> Self {
        let (created_secs, created_nanos) = Self::encode_created(created);
        let (expire_secs, expire_nanos) = Self::encode_timestamp(expire);
        let (stale_secs, stale_nanos) = Self::encode_timestamp(stale);

        Self {
            discriminant: 0,
            _pad1: [0; 3],
            l1_len: l1_len as u32,
            l2_len: 0,
            tags_len: tags_len as u32,
            created_secs,
            expire_secs,
            stale_secs,
            created_nanos,
            expire_nanos,
            stale_nanos,
            _pad2: [0; 4],
        }
    }

    fn new_l2(
        l2_len: usize,
        tags_len: usize,
        created: DateTime<Utc>,
        expire: Option<DateTime<Utc>>,
        stale: Option<DateTime<Utc>>,
    ) -> Self {
        let (created_secs, created_nanos) = Self::encode_created(created);
        let (expire_secs, expire_nanos) = Self::encode_timestamp(expire);
        let (stale_secs, stale_nanos) = Self::encode_timestamp(stale);

        Self {
            discriminant: 1,
            _pad1: [0; 3],
            l1_len: 0,
            l2_len: l2_len as u32,
            tags_len: tags_len as u32,
            created_secs,
            expire_secs,
            stale_secs,
            created_nanos,
            expire_nanos,
            stale_nanos,
            _pad2: [0; 4],
        }
    }

    fn new_both(
        l1_len: usize,
        l2_len: usize,
        tags_len: usize,
        created: DateTime<Utc>,
        expire: Option<DateTime<Utc>>,
        stale: Option<DateTime<Utc>>,
    ) -> Self {
        let (created_secs, created_nanos) = Self::encode_created(created);
        let (expire_secs, expire_nanos) = Self::encode_timestamp(expire);
        let (stale_secs, stale_nanos) = Self::encode_timestamp(stale);

        Self {
            discriminant: 2,
            _pad1: [0; 3],
            l1_len: l1_len as u32,
            l2_len: l2_len as u32,
            tags_len: tags_len as u32,
            created_secs,
            expire_secs,
            stale_secs,
            created_nanos,
            expire_nanos,
            stale_nanos,
            _pad2: [0; 4],
        }
    }

    fn encode_created(created: DateTime<Utc>) -> (i64, u32) {
        (created.timestamp(), created.timestamp_subsec_nanos())
    }

    fn encode_timestamp(timestamp: Option<DateTime<Utc>>) -> (i64, u32) {
        match timestamp {
            Some(dt) => (dt.timestamp(), dt.timestamp_subsec_nanos()),
            None => (0, 0),
        }
    }

    fn decode_timestamp(secs: i64, nanos: u32) -> Option<DateTime<Utc>> {
        if secs == 0 && nanos == 0 {
            None
        } else {
            DateTime::from_timestamp(secs, nanos)
        }
    }

    /// Cast header to bytes slice for serialization using safe bytemuck conversion
    fn as_bytes(&self) -> &[u8] {
        bytemuck::bytes_of(self)
    }

    /// Read header from bytes slice using safe bytemuck conversion
    fn from_bytes(data: &[u8]) -> Result<Self, io::Error> {
        if data.len() < Self::SIZE {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "Envelope header too short: expected {} bytes, got {}",
                    Self::SIZE,
                    data.len()
                ),
            ));
        }

        Ok(*bytemuck::from_bytes::<Self>(&data[..Self::SIZE]))
    }

    /// Decode created timestamp. Falls back to `UNIX_EPOCH` for old entries
    /// that don't have a created timestamp, so any tag invalidation wins.
    fn decode_created(&self) -> DateTime<Utc> {
        if self.created_secs == 0 && self.created_nanos == 0 {
            DateTime::UNIX_EPOCH
        } else {
            DateTime::from_timestamp(self.created_secs, self.created_nanos)
                .unwrap_or(DateTime::UNIX_EPOCH)
        }
    }

    fn decode_expire(&self) -> Option<DateTime<Utc>> {
        Self::decode_timestamp(self.expire_secs, self.expire_nanos)
    }

    fn decode_stale(&self) -> Option<DateTime<Utc>> {
        Self::decode_timestamp(self.stale_secs, self.stale_nanos)
    }
}

/// Envelope variant for composition data
#[derive(Debug, Clone)]
pub(crate) enum CompositionEnvelope {
    /// Data from L1 only
    L1(CacheValue<Raw>),
    /// Data from L2 only
    L2(CacheValue<Raw>),
    /// Data from both layers
    Both {
        l1: CacheValue<Raw>,
        l2: CacheValue<Raw>,
    },
}

impl CompositionEnvelope {
    /// Gives the value of each layer the creation time, expiry, stale time and tags
    /// of `value`, the value that carries this envelope. The payloads stay.
    ///
    /// A format packs the payloads before the entry has its metadata, so the values
    /// in a fresh envelope have none of their own.
    pub(crate) fn with_metadata_of(self, value: &CacheValue<Raw>) -> Self {
        let layer = |payload: CacheValue<Raw>| {
            CacheValue::with_created(
                payload.into_inner(),
                value.created(),
                value.expire(),
                value.stale(),
            )
            .with_optional_tags(value.tags().cloned())
        };
        match self {
            CompositionEnvelope::L1(l1) => CompositionEnvelope::L1(layer(l1)),
            CompositionEnvelope::L2(l2) => CompositionEnvelope::L2(layer(l2)),
            CompositionEnvelope::Both { l1, l2 } => CompositionEnvelope::Both {
                l1: layer(l1),
                l2: layer(l2),
            },
        }
    }

    /// Serialize envelope to bytes using zero-copy repr(C) format.
    ///
    /// This avoids re-serializing the already-serialized payload data.
    /// A Both variant whose layers hold the same buffer stores it once.
    pub(crate) fn serialize(&self) -> BackendResult<Bytes> {
        match self {
            CompositionEnvelope::L1(value) => {
                let tags_bytes = crate::serialize_tags(value.tags())?;
                let tags_len = tags_bytes.as_ref().map_or(0, Vec::len);
                let header = EnvelopeHeader::new_l1(
                    value.data().len(),
                    tags_len,
                    value.created(),
                    value.expire(),
                    value.stale(),
                );
                let total_size = EnvelopeHeader::SIZE + value.data().len() + tags_len;
                let mut buf = Vec::with_capacity(total_size);

                buf.write_all(header.as_bytes())
                    .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                buf.write_all(value.data())
                    .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                if let Some(bytes) = tags_bytes {
                    buf.write_all(&bytes)
                        .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                }

                Ok(Bytes::from(buf))
            }
            CompositionEnvelope::L2(value) => {
                let tags_bytes = crate::serialize_tags(value.tags())?;
                let tags_len = tags_bytes.as_ref().map_or(0, Vec::len);
                let header = EnvelopeHeader::new_l2(
                    value.data().len(),
                    tags_len,
                    value.created(),
                    value.expire(),
                    value.stale(),
                );
                let total_size = EnvelopeHeader::SIZE + value.data().len() + tags_len;
                let mut buf = Vec::with_capacity(total_size);

                buf.write_all(header.as_bytes())
                    .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                buf.write_all(value.data())
                    .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                if let Some(bytes) = tags_bytes {
                    buf.write_all(&bytes)
                        .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                }

                Ok(Bytes::from(buf))
            }
            CompositionEnvelope::Both { l1, l2 } => {
                // CompositionFormat hands both layers the same buffer when they use
                // the same format without compression. Equal contents in separate
                // buffers are stored twice: comparing them would cost a full scan.
                let shared =
                    l1.data().as_ptr() == l2.data().as_ptr() && l1.data().len() == l2.data().len();
                let l2_len = if shared { 0 } else { l2.data().len() };

                let tags_bytes = crate::serialize_tags(l1.tags())?;
                let tags_len = tags_bytes.as_ref().map_or(0, Vec::len);
                let header = EnvelopeHeader {
                    discriminant: if shared { 3 } else { 2 },
                    ..EnvelopeHeader::new_both(
                        l1.data().len(),
                        l2_len,
                        tags_len,
                        l1.created(),
                        l1.expire(),
                        l1.stale(),
                    )
                };
                let total_size = EnvelopeHeader::SIZE + l1.data().len() + l2_len + tags_len;
                let mut buf = Vec::with_capacity(total_size);

                buf.write_all(header.as_bytes())
                    .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                buf.write_all(l1.data())
                    .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                if !shared {
                    buf.write_all(l2.data())
                        .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                }
                if let Some(bytes) = tags_bytes {
                    buf.write_all(&bytes)
                        .map_err(|e| BackendError::InternalError(Box::new(e)))?;
                }

                Ok(Bytes::from(buf))
            }
        }
    }

    /// Deserialize envelope from bytes.
    pub(crate) fn deserialize(data: &[u8]) -> BackendResult<Self> {
        let header = EnvelopeHeader::from_bytes(data)
            .map_err(|e| BackendError::InternalError(Box::new(e)))?;

        let payload_start = EnvelopeHeader::SIZE;

        let tags_len = header.tags_len as usize;

        // Helper to attach tags to a CacheValue if present.
        let with_tags_opt =
            |cv: CacheValue<Raw>, tags_bytes: Option<&[u8]>| -> BackendResult<CacheValue<Raw>> {
                let tags = crate::deserialize_tags(tags_bytes)?;
                Ok(match tags {
                    Some(tags) => cv.with_tags(tags),
                    None => cv,
                })
            };

        match header.discriminant {
            0 => {
                // L1
                let l1_len = header.l1_len as usize;
                let l1_end = payload_start + l1_len;
                let tags_end = l1_end + tags_len;
                if data.len() < tags_end {
                    return Err(BackendError::InternalError(Box::new(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!(
                            "L1 envelope data too short: expected {} bytes, got {}",
                            tags_end,
                            data.len()
                        ),
                    ))));
                }

                let l1_data = Bytes::copy_from_slice(&data[payload_start..l1_end]);
                let tags_bytes = (tags_len > 0).then(|| &data[l1_end..tags_end]);
                let cv = CacheValue::with_created(
                    l1_data,
                    header.decode_created(),
                    header.decode_expire(),
                    header.decode_stale(),
                );
                Ok(CompositionEnvelope::L1(with_tags_opt(cv, tags_bytes)?))
            }
            1 => {
                // L2
                let l2_len = header.l2_len as usize;
                let l2_end = payload_start + l2_len;
                let tags_end = l2_end + tags_len;
                if data.len() < tags_end {
                    return Err(BackendError::InternalError(Box::new(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!(
                            "L2 envelope data too short: expected {} bytes, got {}",
                            tags_end,
                            data.len()
                        ),
                    ))));
                }

                let l2_data = Bytes::copy_from_slice(&data[payload_start..l2_end]);
                let tags_bytes = (tags_len > 0).then(|| &data[l2_end..tags_end]);
                let cv = CacheValue::with_created(
                    l2_data,
                    header.decode_created(),
                    header.decode_expire(),
                    header.decode_stale(),
                );
                Ok(CompositionEnvelope::L2(with_tags_opt(cv, tags_bytes)?))
            }
            2 | 3 => {
                // Both; with discriminant 3 the payload is stored once and l2_len is 0
                let l1_len = header.l1_len as usize;
                let l2_len = header.l2_len as usize;
                let l1_end = payload_start + l1_len;
                let l2_end = l1_end + l2_len;
                let tags_end = l2_end + tags_len;

                if data.len() < tags_end {
                    return Err(BackendError::InternalError(Box::new(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!(
                            "Both envelope data too short: expected {} bytes, got {}",
                            tags_end,
                            data.len()
                        ),
                    ))));
                }

                let l1_data = Bytes::copy_from_slice(&data[payload_start..l1_end]);
                let l2_data = if header.discriminant == 3 {
                    l1_data.clone()
                } else {
                    Bytes::copy_from_slice(&data[l1_end..l2_end])
                };
                let tags_bytes = (tags_len > 0).then(|| &data[l2_end..tags_end]);

                let l1_cv = CacheValue::with_created(
                    l1_data,
                    header.decode_created(),
                    header.decode_expire(),
                    header.decode_stale(),
                );
                let l2_cv = CacheValue::with_created(
                    l2_data,
                    header.decode_created(),
                    header.decode_expire(),
                    header.decode_stale(),
                );
                Ok(CompositionEnvelope::Both {
                    l1: with_tags_opt(l1_cv, tags_bytes)?,
                    l2: with_tags_opt(l2_cv, tags_bytes)?,
                })
            }
            _ => Err(BackendError::InternalError(Box::new(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid envelope discriminant: {}", header.discriminant),
            )))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::golden::assert_golden;
    use chrono::Duration;
    use hitbox_core::{CacheTag, CacheTags};

    /// A value with fixed timestamps and tags, so its encoding doesn't depend on the clock.
    fn fixed_value(data: &'static [u8]) -> CacheValue<Raw> {
        let created = DateTime::from_timestamp(1_767_225_600, 123_000_000).unwrap();
        let expire = DateTime::from_timestamp(1_767_229_200, 0);
        let stale = DateTime::from_timestamp(1_767_227_400, 500);
        CacheValue::with_created(Bytes::from_static(data), created, expire, stale)
            .with_tags(CacheTags::response_only(vec![CacheTag::new("user:1")]))
    }

    #[test]
    fn layout_is_stable() {
        let both = CompositionEnvelope::Both {
            l1: fixed_value(b"l1 payload"),
            l2: fixed_value(b"l2"),
        };
        assert_golden("composition_envelope_both.bin", &both.serialize().unwrap());

        let shared = Bytes::from_static(b"one payload for both layers");
        let value = CacheValue::with_created(
            shared.clone(),
            DateTime::from_timestamp(1_767_225_600, 0).unwrap(),
            None,
            None,
        );
        let shared = CompositionEnvelope::Both {
            l1: value.clone(),
            l2: value,
        };
        assert_golden(
            "composition_envelope_shared.bin",
            &shared.serialize().unwrap(),
        );
    }

    #[test]
    fn test_envelope_header_size() {
        // Ensure header is the expected size for repr(C) with padding
        // repr(C) adds padding for alignment, so actual size is 56 bytes
        assert_eq!(EnvelopeHeader::SIZE, 56);
    }

    #[test]
    fn test_roundtrip_l1() {
        let data = Bytes::from(vec![1, 2, 3, 4, 5]);
        let expire = Some(Utc::now() + Duration::hours(1));
        let stale = None;

        let envelope = CompositionEnvelope::L1(CacheValue::new(data.clone(), expire, stale));

        let serialized = envelope.serialize().unwrap();
        let deserialized = CompositionEnvelope::deserialize(&serialized).unwrap();

        match deserialized {
            CompositionEnvelope::L1(value) => {
                assert_eq!(*value.data(), data);
                assert!(value.expire().is_some());
                assert!(value.stale().is_none());
            }
            _ => panic!("Expected L1 variant"),
        }
    }

    #[test]
    fn test_roundtrip_both() {
        let l1_data = Bytes::from(vec![1, 2, 3]);
        let l2_data = Bytes::from(vec![4, 5, 6, 7, 8]);
        let expire = Some(Utc::now() + Duration::hours(1));
        let stale = Some(Utc::now() + Duration::minutes(30));

        let envelope = CompositionEnvelope::Both {
            l1: CacheValue::new(l1_data.clone(), expire, stale),
            l2: CacheValue::new(l2_data.clone(), expire, stale),
        };

        let serialized = envelope.serialize().unwrap();
        let deserialized = CompositionEnvelope::deserialize(&serialized).unwrap();

        match deserialized {
            CompositionEnvelope::Both { l1, l2 } => {
                assert_eq!(*l1.data(), l1_data);
                assert_eq!(*l2.data(), l2_data);
                assert!(l1.expire().is_some());
                assert!(l1.stale().is_some());
            }
            _ => panic!("Expected Both variant"),
        }
    }

    #[test]
    fn test_roundtrip_both_shared() {
        let data = Bytes::from(vec![1u8; 1000]);
        let expire = Some(Utc::now() + Duration::hours(1));
        let stale = Some(Utc::now() + Duration::minutes(30));
        let tags = CacheTags::response_only(vec![CacheTag::new("user:1")]);
        let value = CacheValue::new(data.clone(), expire, stale).with_tags(tags.clone());

        let envelope = CompositionEnvelope::Both {
            l1: value.clone(),
            l2: value.clone(),
        };

        let serialized = envelope.serialize().unwrap();
        // The payload is stored once: the same size as an L1-only envelope
        let l1_only = CompositionEnvelope::L1(value).serialize().unwrap();
        assert_eq!(serialized.len(), l1_only.len());

        match CompositionEnvelope::deserialize(&serialized).unwrap() {
            CompositionEnvelope::Both { l1, l2 } => {
                assert_eq!(*l1.data(), data);
                // L2 shares the L1 buffer instead of holding a copy of it
                assert_eq!(l1.data().as_ptr(), l2.data().as_ptr());
                assert_eq!(l1.data().len(), l2.data().len());
                for layer in [&l1, &l2] {
                    assert_eq!(layer.expire(), expire);
                    assert_eq!(layer.stale(), stale);
                    assert_eq!(layer.tags(), Some(&tags));
                }
            }
            _ => panic!("Expected Both variant"),
        }
    }

    #[test]
    fn test_both_equal_contents_in_separate_buffers() {
        let l1_data = Bytes::from(vec![7u8; 1000]);
        let l2_data = Bytes::from(vec![7u8; 1000]);

        let envelope = CompositionEnvelope::Both {
            l1: CacheValue::new(l1_data.clone(), None, None),
            l2: CacheValue::new(l2_data.clone(), None, None),
        };

        let serialized = envelope.serialize().unwrap();
        // Only the same buffer is stored once, not equal contents
        assert_eq!(
            serialized.len(),
            EnvelopeHeader::SIZE + l1_data.len() + l2_data.len()
        );

        match CompositionEnvelope::deserialize(&serialized).unwrap() {
            CompositionEnvelope::Both { l1, l2 } => {
                assert_eq!(*l1.data(), l1_data);
                assert_eq!(*l2.data(), l2_data);
                assert_ne!(l1.data().as_ptr(), l2.data().as_ptr());
            }
            _ => panic!("Expected Both variant"),
        }
    }

    #[test]
    fn test_large_payload() {
        let l1_data = Bytes::from(vec![0u8; 100_000]);
        let l2_data = Bytes::from(vec![1u8; 100_000]);

        let envelope = CompositionEnvelope::Both {
            l1: CacheValue::new(l1_data.clone(), None, None),
            l2: CacheValue::new(l2_data.clone(), None, None),
        };

        let serialized = envelope.serialize().unwrap();
        let deserialized = CompositionEnvelope::deserialize(&serialized).unwrap();

        match deserialized {
            CompositionEnvelope::Both { l1, l2 } => {
                assert_eq!(l1.data().len(), 100_000);
                assert_eq!(l2.data().len(), 100_000);
            }
            _ => panic!("Expected Both variant"),
        }
    }
}
