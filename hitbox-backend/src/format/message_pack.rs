use std::fmt::{self, Formatter};
use std::io::ErrorKind;

use ::rmp_serde::Serializer;
use ::rmp_serde::decode::Error as DecodeError;
use bytes::Bytes;
use hitbox_core::{BoxContext, Raw};
use serde::Deserializer;
use serde::de::Visitor;
use thiserror::Error;

use super::{
    Format, FormatDeserializer, FormatError, FormatSerializer, FormatTypeId, MessagePackDecoder,
    MessagePackEncoder, MessagePackReader,
};
use crate::context::Context;

/// Self-describing binary serialization with named fields.
///
/// Uses [MessagePack](https://msgpack.org) through [rmp-serde](https://docs.rs/rmp-serde)
/// and writes struct fields by name. The bytes carry field names and value types, so
/// the serde features that need them work: `#[serde(flatten)]`, `#[serde(untagged)]`,
/// internally and adjacently tagged enums, `#[serde(skip_serializing_if)]` and
/// `serde_json::Value`. A reader also accepts values written before a field was added
/// with `#[serde(default)]`, reordered or removed; a renamed field is a decode error.
///
/// As in JSON, a nested `Option` loses one level: `Some(None)` is stored as nil and
/// reads back as `None`.
///
/// Field names make values of plain structs larger than
/// [`PostcardFormat`](super::PostcardFormat) writes them. Byte strings, such as HTTP
/// bodies, are stored as they are.
///
/// Decoding rejects input with bytes left after the value.
#[derive(Debug, Clone, Copy, Default)]
pub struct MessagePackFormat;

/// MessagePack input with bytes left after the decoded value.
#[derive(Debug, Error)]
#[error("bytes left after the decoded value")]
pub(super) struct MessagePackTrailingBytes;

/// Reads one marker byte and nothing after it.
struct AnyMarker;

impl<'de> Visitor<'de> for AnyMarker {
    type Value = ();

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("any MessagePack marker")
    }

    fn visit_none<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_some<D: Deserializer<'de>>(self, _deserializer: D) -> Result<(), D::Error> {
        Ok(())
    }
}

/// Fails unless `reader` is at the end of its input.
///
/// rmp-serde doesn't expose the unread part of a slice, so this asks for one more
/// marker byte: `deserialize_option` reads only that byte, and only an empty rest
/// fails to supply it.
pub(super) fn ensure_consumed(reader: &mut MessagePackReader<'_>) -> Result<(), FormatError> {
    match reader.deserialize_option(AnyMarker) {
        Err(DecodeError::InvalidMarkerRead(err)) if err.kind() == ErrorKind::UnexpectedEof => {
            Ok(())
        }
        _ => Err(FormatError::Deserialize(Box::new(MessagePackTrailingBytes))),
    }
}

impl Format for MessagePackFormat {
    fn with_serializer(
        &self,
        f: &mut dyn FnMut(&mut FormatSerializer) -> Result<(), FormatError>,
        _context: &dyn Context,
    ) -> Result<Raw, FormatError> {
        let mut serializer = Serializer::new(Vec::new()).with_struct_map();
        let mut format_ser = FormatSerializer::MessagePack(MessagePackEncoder(&mut serializer));
        f(&mut format_ser)?;

        // Drop the growth slack: in-process backends store the buffer as is
        let mut buf = serializer.into_inner();
        buf.shrink_to_fit();
        Ok(Bytes::from(buf))
    }

    fn with_deserializer(
        &self,
        data: &[u8],
        f: &mut dyn FnMut(&mut FormatDeserializer) -> Result<(), FormatError>,
        _ctx: &mut BoxContext,
    ) -> Result<(), FormatError> {
        f(&mut FormatDeserializer::MessagePack(MessagePackDecoder(
            data,
        )))
    }

    fn clone_box(&self) -> Box<dyn Format> {
        Box::new(*self)
    }

    fn format_type_id(&self) -> FormatTypeId {
        FormatTypeId::MessagePack
    }
}

#[cfg(test)]
mod tests {
    use ::rmp_serde::to_vec_named;
    use hitbox_core::{CacheContext, Cacheable};
    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::format::FormatExt;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[cfg_attr(
        feature = "rkyv_format",
        derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
    )]
    struct Value {
        id: u64,
        name: String,
        tags: Vec<String>,
        limit: Option<u32>,
        empty: Vec<u8>,
    }

    fn value() -> Value {
        Value {
            id: u64::MAX,
            name: "x".repeat(300),
            tags: vec!["a".to_owned(), "b".to_owned()],
            limit: Some(300),
            empty: Vec::new(),
        }
    }

    fn encode<T: Cacheable>(value: &T) -> Raw {
        MessagePackFormat
            .serialize(value, &CacheContext::default())
            .unwrap()
    }

    fn decode<T: Cacheable>(raw: &Raw) -> Result<T, FormatError> {
        MessagePackFormat.deserialize(raw, &mut CacheContext::default().boxed())
    }

    #[test]
    fn round_trip_keeps_the_value() {
        assert_eq!(decode::<Value>(&encode(&value())).unwrap(), value());
    }

    #[test]
    fn writes_fields_by_name() {
        assert_eq!(encode(&value()), to_vec_named(&value()).unwrap());
    }

    #[test]
    fn trailing_bytes_are_an_error() {
        let encoded = encode(&value());
        // Every marker byte, alone and with one more byte: this covers complete values,
        // reserved markers and containers or lengths cut off before their content
        let one = (0..=u8::MAX).map(|marker| vec![marker]);
        let two =
            (0..=u8::MAX).flat_map(|marker| (0..=u8::MAX).map(move |next| vec![marker, next]));
        for tail in one.chain(two) {
            let mut bytes = encoded.to_vec();
            bytes.extend_from_slice(&tail);
            let err = decode::<Value>(&Raw::from(bytes)).unwrap_err();
            assert_eq!(
                err.to_string(),
                "bytes left after the decoded value",
                "tail {tail:02x?}"
            );
        }
    }

    #[test]
    fn truncated_input_is_an_error() {
        let bytes = encode(&value());
        for len in 0..bytes.len() {
            assert!(
                decode::<Value>(&bytes.slice(..len)).is_err(),
                "prefix of {len} bytes"
            );
        }
    }

    // Serde features that need a self-describing format. rkyv can't archive
    // `serde_json::Value`, so these types only exist without `rkyv_format`.
    #[cfg(not(feature = "rkyv_format"))]
    mod self_describing {
        use std::collections::HashMap;

        use serde_json::{Value as JsonValue, json};

        use super::*;

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Patch {
            limit: Option<Option<u32>>,
        }

        // Documented on `MessagePackFormat`: nil can't tell `Some(None)` from `None`
        #[test]
        fn nested_option_loses_one_level() {
            let cleared = Patch { limit: Some(None) };
            assert_eq!(
                decode::<Patch>(&encode(&cleared)).unwrap(),
                Patch { limit: None }
            );
            let set = Patch {
                limit: Some(Some(1)),
            };
            assert_eq!(decode::<Patch>(&encode(&set)).unwrap(), set);
        }

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Meta {
            source: String,
            version: u32,
        }

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "type")]
        enum Kind {
            Click { x: i32, y: i32 },
            View { path: String },
        }

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(untagged)]
        enum Id {
            Number(u64),
            Text(String),
        }

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Event {
            id: Id,
            #[serde(flatten)]
            meta: Meta,
            kind: Kind,
            payload: JsonValue,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            session: Option<String>,
            #[serde(flatten)]
            extra: HashMap<String, JsonValue>,
        }

        #[test]
        fn serde_features_round_trip() {
            let events = vec![
                Event {
                    id: Id::Number(7),
                    meta: Meta {
                        source: "web".to_owned(),
                        version: 2,
                    },
                    kind: Kind::Click { x: 3, y: -4 },
                    payload: json!({"a": [1, 2.5, "x", null, true]}),
                    session: None,
                    extra: HashMap::from([("trace".to_owned(), json!("t-1"))]),
                },
                Event {
                    id: Id::Text("e-8".to_owned()),
                    meta: Meta {
                        source: "app".to_owned(),
                        version: 3,
                    },
                    kind: Kind::View {
                        path: "/".to_owned(),
                    },
                    payload: JsonValue::Null,
                    session: Some("s".to_owned()),
                    extra: HashMap::new(),
                },
            ];
            assert_eq!(decode::<Vec<Event>>(&encode(&events)).unwrap(), events);
        }

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Before {
            a: u32,
            b: u32,
        }

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct After {
            b: u32,
            a: u32,
            #[serde(default)]
            c: u32,
        }

        #[test]
        fn reads_fields_by_name() {
            let raw = encode(&Before { a: 300, b: 1 });
            assert_eq!(decode::<After>(&raw).unwrap(), After { b: 1, a: 300, c: 0 });
        }
    }
}
