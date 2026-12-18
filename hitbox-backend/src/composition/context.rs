//! Context types for composition backend operations.
//!
//! This module provides context types that tell a composition backend which layers to
//! refill, with static dispatch and behind a trait object (`Box<dyn Backend>`).

use std::any::Any;

use hitbox_core::{BoxContext, CacheContext, CacheStatus, Context, ReadMode, ResponseSource};
use smallbox::smallbox;

use super::CompositionFormat;
use super::policy::RefillPolicy;

/// Source marker indicating which layer provided the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositionLayer {
    /// Data came from L1 cache
    L1,
    /// Data came from L2 cache
    L2,
}

/// The context of one level of a layered backend.
///
/// It wraps the context of the layer that provided the entry, and adds what this level
/// knows about the entry:
/// - Which layer provided the data (L1/L2)
/// - The composition format of this level, with its refill policy
///
/// A layer can be a layered backend itself, as the first or as the second layer. Then
/// the contexts make a chain, one link per level. [`Context::read_mode`] is
/// `ReadMode::Refill` while a level of the chain has a layer to copy the entry to. A
/// `set` with this context then writes only those layers, and gives the level inside
/// its own link.
pub struct CompositionContext {
    /// Inner context for operation tracking (delegates status/source). It is the context
    /// of the layer that provided the entry: the link of the level inside, when that
    /// layer is a layered backend.
    inner: BoxContext,
    /// Which layer the data came from (L1/L2)
    pub layer: CompositionLayer,
    /// The composition format for serialization
    pub format: CompositionFormat,
}

impl CompositionContext {
    /// Wrap an existing context with composition-specific data.
    pub fn wrap(inner: BoxContext, layer: CompositionLayer, format: CompositionFormat) -> Self {
        Self {
            inner,
            layer,
            format,
        }
    }

    /// Returns whether this level copies the entry to its first layer: the second layer
    /// provided it, and the refill policy of the level is `Always`.
    pub fn refills_l1(&self) -> bool {
        self.layer == CompositionLayer::L2 && self.format.refill_policy() == RefillPolicy::Always
    }

    /// Returns whether the layer that provided the entry, the first or the second one,
    /// is a layered backend that has layers of its own to refill.
    pub fn refills_inside(&self) -> bool {
        self.inner.read_mode() == ReadMode::Refill
    }

    /// Returns a reference to the inner context.
    pub fn inner(&self) -> &BoxContext {
        &self.inner
    }
}

impl Context for CompositionContext {
    fn status(&self) -> CacheStatus {
        self.inner.status()
    }

    fn set_status(&mut self, status: CacheStatus) {
        self.inner.set_status(status);
    }

    fn source(&self) -> &ResponseSource {
        self.inner.source()
    }

    fn set_source(&mut self, source: ResponseSource) {
        self.inner.set_source(source);
    }

    fn read_mode(&self) -> ReadMode {
        if self.refills_l1() || self.refills_inside() {
            ReadMode::Refill
        } else {
            ReadMode::Direct
        }
    }

    fn set_read_mode(&mut self, mode: ReadMode) {
        self.inner.set_read_mode(mode);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> BoxContext {
        smallbox!(CompositionContext {
            inner: self.inner.clone_box(),
            layer: self.layer,
            format: self.format.clone(),
        })
    }

    fn into_cache_context(self: Box<Self>) -> CacheContext {
        hitbox_core::finalize_context(self.inner)
    }
}

impl std::fmt::Debug for CompositionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositionContext")
            .field("layer", &self.layer)
            .field("read_mode", &self.read_mode())
            .finish()
    }
}

/// Upgrades a context to a CompositionContext by wrapping it.
///
/// This takes ownership of the existing context and wraps it with
/// composition-specific data.
pub fn upgrade_context(ctx: &mut BoxContext, layer: CompositionLayer, format: CompositionFormat) {
    let inner = std::mem::replace(ctx, CacheContext::default().boxed());
    *ctx = smallbox!(CompositionContext::wrap(inner, layer, format));
}
