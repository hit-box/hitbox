//! The Bitcode encoding of keys and key parts.

use bitcode::__private::{
    Buffer, Decoder, Encoder, Result, VariantDecoder, VariantEncoder, Vec, View,
    invalid_enum_variant,
};
use bitcode::{Decode, Encode};
use core::num::NonZeroUsize;
use smol_str::SmolStr;
use std::sync::Arc;

use super::cache_key::{CacheKeyInner, GroupLens};
use super::{CacheKey, KeyKind, KeyPart, KeyScope, KeyValue};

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
