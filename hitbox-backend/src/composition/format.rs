//! Format implementation for CompositionBackend.
//!
//! This module contains `CompositionFormat` which handles multi-layer serialization
//! for the composition backend, packing data for both L1 and L2 layers.

use std::io;
use std::sync::Arc;

use bytes::Bytes;
use hitbox_core::{BoxContext, CacheContext, CacheValue, Raw, ReadMode};
use smol_str::SmolStr;

use super::context::{CompositionContext, CompositionLayer, upgrade_context};
use super::envelope::CompositionEnvelope;
use super::policy::RefillPolicy;
use crate::Compressor;
use crate::context::Context;
use crate::format::{Format, FormatDeserializer, FormatError, FormatSerializer, FormatTypeId};
use crate::metrics::{MetricLabels, Timer};

/// Format implementation for CompositionBackend that handles multi-layer serialization.
///
/// This format serializes data in both formats and packs them together into a CompositionEnvelope.
/// On deserialization, it unpacks the CompositionEnvelope and deserializes from L1 if available, otherwise L2.
///
/// Each layer can have its own compression: L1 typically uses PassthroughCompressor (fast memory access),
/// while L2 can use GzipCompressor or ZstdCompressor (reduce network bandwidth).
#[derive(Debug, Clone)]
pub struct CompositionFormat {
    l1_format: Arc<dyn Format>,
    l2_format: Arc<dyn Format>,
    l1_compressor: Arc<dyn Compressor>,
    l2_compressor: Arc<dyn Compressor>,
    /// Pre-computed metrics label for L1: "{composition_name}.{l1_name}"
    l1_label: SmolStr,
    /// Pre-computed metrics label for L2: "{composition_name}.{l2_name}"
    l2_label: SmolStr,
    /// The refill policy of the backend, for the contexts that this format makes
    refill_policy: RefillPolicy,
}

impl CompositionFormat {
    /// Create a new CompositionFormat with separate formats and compressors for each layer.
    pub fn new(
        l1_format: Arc<dyn Format>,
        l2_format: Arc<dyn Format>,
        l1_compressor: Arc<dyn Compressor>,
        l2_compressor: Arc<dyn Compressor>,
        l1_label: SmolStr,
        l2_label: SmolStr,
    ) -> Self {
        CompositionFormat {
            l1_format,
            l2_format,
            l1_compressor,
            l2_compressor,
            l1_label,
            l2_label,
            refill_policy: RefillPolicy::default(),
        }
    }

    /// Update the refill policy (called when the policy of the backend changes).
    pub fn set_refill_policy(&mut self, refill_policy: RefillPolicy) {
        self.refill_policy = refill_policy;
    }

    /// The refill policy of the backend that owns this format.
    pub fn refill_policy(&self) -> RefillPolicy {
        self.refill_policy
    }

    /// Update the metrics labels (called when composition name changes).
    pub fn set_labels(&mut self, l1_label: SmolStr, l2_label: SmolStr) {
        self.l1_label = l1_label;
        self.l2_label = l2_label;
    }

    /// Get the label for a specific layer.
    ///
    /// This is useful for getting the source path after deserialization.
    pub fn label_for_layer(&self, layer: CompositionLayer) -> &SmolStr {
        match layer {
            CompositionLayer::L1 => &self.l1_label,
            CompositionLayer::L2 => &self.l2_label,
        }
    }

    /// Check if L2 can store the bytes that the L1 format writes.
    ///
    /// Only two equal built-in formats qualify. A `Custom` id does not show the
    /// settings behind it: every `CompositionFormat` reports
    /// `Custom("composition")`, and two of them can wrap different formats or
    /// compressors.
    fn same_format(&self) -> bool {
        let l1 = self.l1_format.format_type_id();
        !matches!(l1, FormatTypeId::Custom(_)) && l1 == self.l2_format.format_type_id()
    }

    /// Serialize data for a specific layer.
    ///
    /// Returns compressed bytes ready to write via `Backend::write`.
    /// Metrics are recorded with the appropriate composed label.
    pub fn serialize_layer(
        &self,
        layer: CompositionLayer,
        f: &mut dyn FnMut(&mut FormatSerializer) -> Result<(), FormatError>,
        context: &dyn Context,
    ) -> Result<Bytes, FormatError> {
        let (format, compressor, label): (&dyn Format, &dyn Compressor, &SmolStr) = match layer {
            CompositionLayer::L1 => (&*self.l1_format, &*self.l1_compressor, &self.l1_label),
            CompositionLayer::L2 => (&*self.l2_format, &*self.l2_compressor, &self.l2_label),
        };

        let labels = MetricLabels::new(label);

        // Serialize
        let serialize_timer = Timer::new();
        let serialized = format
            .with_serializer(f, context)
            .inspect_err(|_| crate::metrics::record_serialize_error(labels))?;
        crate::metrics::record_serialize(labels, serialize_timer.elapsed());

        // Compress
        let compress_timer = Timer::new();
        let compressed = compressor
            .compress(serialized)
            .map_err(|e| FormatError::Serialize(Box::new(e)))?;
        crate::metrics::record_compress(labels, compress_timer.elapsed());

        Ok(compressed)
    }

    /// Serialize data for both layers and return raw compressed bytes without Envelope.
    ///
    /// This is used by `CacheBackend::set` for static dispatch where we don't need
    /// the Envelope overhead. Each layer's bytes can be written directly via `Backend::write`.
    ///
    /// Returns `(l1_bytes, l2_bytes)` - compressed and ready to write to each layer.
    ///
    /// Metrics are recorded with composed labels (l1_label, l2_label).
    /// Same-format optimization is applied (serialize once if formats are equal).
    pub fn serialize_parts(
        &self,
        f: &mut dyn FnMut(&mut FormatSerializer) -> Result<(), FormatError>,
        context: &dyn Context,
    ) -> Result<(Bytes, Bytes), FormatError> {
        let l1_labels = MetricLabels::new(&self.l1_label);
        let l2_labels = MetricLabels::new(&self.l2_label);

        // Serialize and compress for L1
        let l1_serialize_timer = Timer::new();
        let l1_serialized = self
            .l1_format
            .with_serializer(f, context)
            .inspect_err(|_| crate::metrics::record_serialize_error(l1_labels))?;
        crate::metrics::record_serialize(l1_labels, l1_serialize_timer.elapsed());

        let l1_compress_timer = Timer::new();
        let l1_compressed = self
            .l1_compressor
            .compress(l1_serialized.clone())
            .map_err(|e| FormatError::Serialize(Box::new(e)))?;
        crate::metrics::record_compress(l1_labels, l1_compress_timer.elapsed());

        // Serialize and compress for L2
        // If L1 and L2 use the same format, reuse the serialized data (skip second serialization)
        let l2_serialized = if self.same_format() {
            l1_serialized
        } else {
            let l2_serialize_timer = Timer::new();
            let serialized = self
                .l2_format
                .with_serializer(f, context)
                .inspect_err(|_| crate::metrics::record_serialize_error(l2_labels))?;
            crate::metrics::record_serialize(l2_labels, l2_serialize_timer.elapsed());
            serialized
        };

        let l2_compress_timer = Timer::new();
        let l2_compressed = self
            .l2_compressor
            .compress(l2_serialized)
            .map_err(|e| FormatError::Serialize(Box::new(e)))?;
        crate::metrics::record_compress(l2_labels, l2_compress_timer.elapsed());

        Ok((l1_compressed, l2_compressed))
    }

    /// The envelope of a refill: only the parts that the context of this level asks for.
    ///
    /// The first layer takes the entry as a new one when the second layer provided it. A
    /// layer that provided the entry and is a layered backend itself gets the envelope
    /// that the context of its own level asks for.
    fn refill_envelope(
        &self,
        f: &mut dyn FnMut(&mut FormatSerializer) -> Result<(), FormatError>,
        level: &CompositionContext,
    ) -> Result<Raw, FormatError> {
        // The part of the layer that provided the entry, for the level inside it
        let mut inside = |layer| {
            level
                .refills_inside()
                .then(|| self.serialize_layer(layer, f, &**level.inner()))
                .transpose()
        };
        let (l1, l2) = match level.layer {
            CompositionLayer::L1 => (inside(CompositionLayer::L1)?, None),
            CompositionLayer::L2 => {
                let l2 = inside(CompositionLayer::L2)?;
                let l1 = level
                    .refills_l1()
                    .then(|| {
                        self.serialize_layer(CompositionLayer::L1, f, &CacheContext::default())
                    })
                    .transpose()?;
                (l1, l2)
            }
        };
        let part = |bytes| CacheValue::new(bytes, None, None);
        let envelope = match (l1, l2) {
            (Some(l1), Some(l2)) => CompositionEnvelope::Both {
                l1: part(l1),
                l2: part(l2),
            },
            (Some(l1), None) => CompositionEnvelope::L1(part(l1)),
            (None, Some(l2)) => CompositionEnvelope::L2(part(l2)),
            (None, None) => {
                return Err(FormatError::Serialize(Box::new(io::Error::other(
                    "the context asks for no layer to refill",
                ))));
            }
        };
        envelope
            .serialize()
            .map_err(|e| FormatError::Serialize(Box::new(e)))
    }

    /// Deserialize data from a specific layer.
    ///
    /// This is used by `CacheBackend::get` for static dispatch where we read from
    /// a specific layer and need to deserialize without Envelope overhead.
    ///
    /// Metrics are recorded with the appropriate composed label.
    pub fn deserialize_layer(
        &self,
        data: Raw,
        layer: CompositionLayer,
        f: &mut dyn FnMut(&mut FormatDeserializer) -> Result<(), FormatError>,
        ctx: &mut BoxContext,
    ) -> Result<(), FormatError> {
        let (format, compressor, label): (&dyn Format, &dyn Compressor, &SmolStr) = match layer {
            CompositionLayer::L1 => (&*self.l1_format, &*self.l1_compressor, &self.l1_label),
            CompositionLayer::L2 => (&*self.l2_format, &*self.l2_compressor, &self.l2_label),
        };

        let labels = MetricLabels::new(label);

        // Decompress
        let decompress_timer = Timer::new();
        let decompressed = compressor
            .decompress(data)
            .map_err(|e| FormatError::Deserialize(Box::new(e)))?;
        crate::metrics::record_decompress(labels, decompress_timer.elapsed());

        // Deserialize
        let deserialize_timer = Timer::new();
        format
            .with_deserializer(&decompressed, f, ctx)
            .inspect_err(|_| crate::metrics::record_deserialize_error(labels))?;
        crate::metrics::record_deserialize(labels, deserialize_timer.elapsed());

        // NOTE: Don't call upgrade_context here. For nested compositions,
        // the inner CompositionFormat::with_deserializer already upgraded the context.
        // For simple backends, the context remains unchanged, and the caller
        // (CacheBackend::get) will use the backend name directly.
        // The merge_from call in get() adds the composition prefix.

        Ok(())
    }
}

impl Format for CompositionFormat {
    fn with_serializer(
        &self,
        f: &mut dyn FnMut(&mut FormatSerializer) -> Result<(), FormatError>,
        context: &dyn Context,
    ) -> Result<Raw, FormatError> {
        // A refill writes only the layers that the context of this level asks for
        if let Some(level) = context.as_any().downcast_ref::<CompositionContext>()
            && level.read_mode() == ReadMode::Refill
        {
            return self.refill_envelope(f, level);
        }

        // Normal write path: Create Both envelope with data for both layers
        let l1_labels = MetricLabels::new(&self.l1_label);
        let l2_labels = MetricLabels::new(&self.l2_label);

        // Serialize and compress for L1
        let l1_serialize_timer = Timer::new();
        let l1_serialized = self
            .l1_format
            .with_serializer(f, context)
            .inspect_err(|_| crate::metrics::record_serialize_error(l1_labels))?;
        crate::metrics::record_serialize(l1_labels, l1_serialize_timer.elapsed());

        let l1_compress_timer = Timer::new();
        let l1_compressed = self
            .l1_compressor
            .compress(l1_serialized.clone())
            .map_err(|e| FormatError::Serialize(Box::new(e)))?;
        crate::metrics::record_compress(l1_labels, l1_compress_timer.elapsed());

        // Serialize and compress for L2
        // If L1 and L2 use the same format, reuse the serialized data instead of serializing again
        let l2_serialized = if self.same_format() {
            l1_serialized
        } else {
            let l2_serialize_timer = Timer::new();
            let serialized = self
                .l2_format
                .with_serializer(f, context)
                .inspect_err(|_| crate::metrics::record_serialize_error(l2_labels))?;
            crate::metrics::record_serialize(l2_labels, l2_serialize_timer.elapsed());
            serialized
        };

        let l2_compress_timer = Timer::new();
        let l2_compressed = self
            .l2_compressor
            .compress(l2_serialized)
            .map_err(|e| FormatError::Serialize(Box::new(e)))?;
        crate::metrics::record_compress(l2_labels, l2_compress_timer.elapsed());

        // Pack both compressed values into CompositionEnvelope
        let composition = CompositionEnvelope::Both {
            l1: CacheValue::new(l1_compressed, None, None),
            l2: CacheValue::new(l2_compressed, None, None),
        };

        // Serialize the CompositionEnvelope using zero-copy repr(C) format
        composition
            .serialize()
            .map_err(|e| FormatError::Serialize(Box::new(e)))
    }

    fn with_deserializer(
        &self,
        data: &[u8],
        f: &mut dyn FnMut(&mut FormatDeserializer) -> Result<(), FormatError>,
        ctx: &mut BoxContext,
    ) -> Result<(), FormatError> {
        // Deserialize the CompositionEnvelope using zero-copy repr(C) format
        let composition = CompositionEnvelope::deserialize(data)
            .map_err(|e| FormatError::Deserialize(Box::new(e)))?;

        // Extract source, compressed data, format, compressor, and label from envelope type
        let (compressed_data, format, compressor, source, label): (
            &Bytes,
            &dyn Format,
            &dyn Compressor,
            CompositionLayer,
            &SmolStr,
        ) = match &composition {
            CompositionEnvelope::L1(v) => (
                v.data(),
                &*self.l1_format,
                &*self.l1_compressor,
                CompositionLayer::L1,
                &self.l1_label,
            ),
            CompositionEnvelope::L2(v) => (
                v.data(),
                &*self.l2_format,
                &*self.l2_compressor,
                CompositionLayer::L2,
                &self.l2_label,
            ),
            CompositionEnvelope::Both { l1, .. } => (
                l1.data(),
                &*self.l1_format,
                &*self.l1_compressor,
                CompositionLayer::L1,
                &self.l1_label,
            ),
        };

        let labels = MetricLabels::new(label);

        // Decompress the data
        let decompress_timer = Timer::new();
        let decompressed = compressor
            .decompress(compressed_data.clone())
            .map_err(|e| FormatError::Deserialize(Box::new(e)))?;
        crate::metrics::record_decompress(labels, decompress_timer.elapsed());

        // Use the appropriate format to deserialize the decompressed data
        let deserialize_timer = Timer::new();
        format
            .with_deserializer(&decompressed, f, ctx)
            .inspect_err(|_| crate::metrics::record_deserialize_error(labels))?;
        crate::metrics::record_deserialize(labels, deserialize_timer.elapsed());

        // Upgrade context to CompositionContext with source layer info
        upgrade_context(ctx, source, self.clone());

        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Format> {
        Box::new(self.clone())
    }

    fn format_type_id(&self) -> FormatTypeId {
        // CompositionFormat is a custom format
        FormatTypeId::Custom("composition")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PassthroughCompressor;
    use crate::format::{FormatExt, JsonFormat, PostcardFormat};
    use hitbox_core::CacheContext;
    use serde::{Deserialize, Serialize};

    #[cfg(feature = "rkyv_format")]
    use rkyv::{Archive, Serialize as RkyvSerialize};

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    #[cfg_attr(
        feature = "rkyv_format",
        derive(Archive, RkyvSerialize, rkyv::Deserialize)
    )]
    struct TestData {
        id: u32,
        name: String,
        values: Vec<i32>,
    }

    impl TestData {
        fn large() -> Self {
            TestData {
                id: 42,
                name: "test".repeat(100),
                values: (0..1000).collect(),
            }
        }
    }

    #[test]
    fn test_same_format_optimization() {
        let composition = CompositionFormat::new(
            Arc::new(JsonFormat),
            Arc::new(JsonFormat),
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );

        let data = TestData::large();
        let ctx = CacheContext::default();
        let serialized = composition.serialize(&data, &ctx).unwrap();

        let mut boxed_ctx: BoxContext = CacheContext::default().boxed();
        let deserialized: TestData = composition
            .deserialize(&serialized, &mut boxed_ctx)
            .unwrap();
        assert_eq!(data, deserialized);
    }

    #[test]
    fn test_same_format_shares_payload() {
        let composition = CompositionFormat::new(
            Arc::new(PostcardFormat),
            Arc::new(PostcardFormat),
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );

        let serialized = composition
            .serialize(&TestData::large(), &CacheContext::default())
            .unwrap();

        match CompositionEnvelope::deserialize(&serialized).unwrap() {
            CompositionEnvelope::Both { l1, l2 } => {
                assert_eq!(l1.data().as_ptr(), l2.data().as_ptr());
            }
            _ => panic!("Expected Both variant"),
        }
    }

    #[cfg(feature = "gzip")]
    #[test]
    fn test_same_format_different_compressors_store_both_payloads() {
        use crate::{Compressor, GzipCompressor};

        let composition = CompositionFormat::new(
            Arc::new(PostcardFormat),
            Arc::new(PostcardFormat),
            Arc::new(PassthroughCompressor),
            Arc::new(GzipCompressor::new()),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );

        let serialized = composition
            .serialize(&TestData::large(), &CacheContext::default())
            .unwrap();

        match CompositionEnvelope::deserialize(&serialized).unwrap() {
            CompositionEnvelope::Both { l1, l2 } => {
                assert_ne!(l1.data(), l2.data());
                let l2_decompressed = GzipCompressor::new().decompress(l2.data().clone()).unwrap();
                assert_eq!(*l1.data(), l2_decompressed);
            }
            _ => panic!("Expected Both variant"),
        }
    }

    fn pair(format: Arc<dyn Format>) -> CompositionFormat {
        CompositionFormat::new(
            format.clone(),
            format,
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("pair.l1"),
            SmolStr::new_static("pair.l2"),
        )
    }

    #[test]
    fn test_child_compositions_write_their_own_payloads() {
        let json_pair = pair(Arc::new(JsonFormat));
        let postcard_pair = pair(Arc::new(PostcardFormat));
        let composition = CompositionFormat::new(
            Arc::new(json_pair),
            Arc::new(postcard_pair.clone()),
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );

        let data = TestData::large();
        let serialized = composition
            .serialize(&data, &CacheContext::default())
            .unwrap();

        // Both children report `Custom("composition")`. The L2 payload must
        // still be the Postcard pair's own bytes.
        let CompositionEnvelope::Both { l2, .. } =
            CompositionEnvelope::deserialize(&serialized).unwrap()
        else {
            panic!("Expected Both variant");
        };
        let mut ctx: BoxContext = CacheContext::default().boxed();
        let from_l2: TestData = postcard_pair.deserialize(l2.data(), &mut ctx).unwrap();
        assert_eq!(from_l2, data);
    }

    #[test]
    fn test_different_formats() {
        let composition = CompositionFormat::new(
            Arc::new(JsonFormat),
            Arc::new(PostcardFormat),
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );

        let data = TestData::large();
        let ctx = CacheContext::default();
        let serialized = composition.serialize(&data, &ctx).unwrap();

        let mut boxed_ctx: BoxContext = CacheContext::default().boxed();
        let deserialized: TestData = composition
            .deserialize(&serialized, &mut boxed_ctx)
            .unwrap();
        assert_eq!(data, deserialized);
    }

    #[test]
    fn test_serialization_size_comparison() {
        let data = TestData::large();
        let ctx = CacheContext::default();

        let json_format = JsonFormat;
        let json_size = json_format.serialize(&data, &ctx).unwrap().len();

        let composition_same = CompositionFormat::new(
            Arc::new(JsonFormat),
            Arc::new(JsonFormat),
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );
        let composition_same_size = composition_same.serialize(&data, &ctx).unwrap().len();

        let composition_diff = CompositionFormat::new(
            Arc::new(JsonFormat),
            Arc::new(PostcardFormat),
            Arc::new(PassthroughCompressor),
            Arc::new(PassthroughCompressor),
            SmolStr::new_static("test.l1"),
            SmolStr::new_static("test.l2"),
        );
        let composition_diff_size = composition_diff.serialize(&data, &ctx).unwrap().len();

        // Same format without compression stores the payload once (plus the envelope header)
        assert!(
            composition_same_size < json_size + 100,
            "Same format composition size should be ~1x single format"
        );

        assert!(
            composition_diff_size > json_size,
            "Different formats should be larger than single JSON"
        );
    }
}
