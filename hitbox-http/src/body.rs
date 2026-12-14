//! HTTP body buffering and streaming utilities for transparent caching.
//!
//! # Design Rationale: Cache Layer Transparency
//!
//! Hitbox aims to be a transparent caching layer - upstream services and clients
//! should see the same behavior with or without the cache.
//!
//! ## Why `BufferedBody::Partial` exists
//!
//! When predicates inspect request/response bodies, they consume bytes from the stream.
//! To maintain transparency, these bytes must be forwarded to upstream. Since you can't
//! "un-read" from a stream, we must:
//!
//! 1. Buffer the consumed prefix
//! 2. Preserve the unconsumed remaining stream
//! 3. Replay prefix + remaining to upstream
//!
//! This enables:
//! - Resumable uploads/downloads (e.g., large file transfers)
//! - Accurate error reporting (errors occur at the same byte position)
//! - Zero data loss or corruption
//! - Support for partial transfer protocols (HTTP Range requests, etc.)
//!
//! ## Example: Large File Upload
//!
//! ```text
//! Without cache:
//!   Client → Upstream: 500MB uploaded, error at byte 300MB
//!
//! With transparent cache:
//!   Client → Hitbox (reads 10MB for predicate) → Upstream
//!   Upstream receives: 10MB (replayed) + 290MB (streamed) + error
//!   Total: Same 300MB, same error position ✅
//! ```
//!
//! ## Body States
//!
//! - **Complete**: Body was fully read and buffered (within configured size limits)
//! - **Partial**: Body was partially read - contains buffered prefix plus remaining stream or error
//! - **Passthrough**: Body was not inspected at all (zero overhead)
//!
//! The `Partial` state is critical for maintaining transparency when:
//! - Body size exceeds configured limits but must still be forwarded
//! - Network or upstream errors occur mid-stream
//! - Predicates need to inspect body content without blocking large transfers

use bytes::{Buf, Bytes, BytesMut};
use http::HeaderMap;
use http_body::{Body as HttpBody, Frame};
use pin_project::pin_project;
use std::fmt;
use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::task::{Context, Poll};

/// The result of fully collecting a body: data bytes plus optional HTTP/2 trailers.
///
/// Returned by [`BufferedBody::collect`]. This preserves HTTP/2 trailers that would
/// otherwise be lost when converting a streaming body to bytes.
///
#[derive(Debug, Clone)]
pub struct CollectedBody {
    /// The collected body data.
    pub data: Bytes,
    /// HTTP/2 trailers, if the body stream included a trailing HEADERS frame.
    pub trailers: Option<HeaderMap>,
}

/// What remains of a body stream after partial consumption.
///
/// When predicates or extractors read bytes from a body, the stream may have
/// more data available or may have encountered an error. This enum captures
/// both possibilities, preserving the stream state for forwarding to upstream.
///
/// # When You'll Encounter This
///
/// You typically don't create this directly. It appears when:
/// - Using [`BufferedBody::collect_exact`] which returns remaining stream data
/// - Decomposing a [`PartialBufferedBody`] via [`into_parts`](PartialBufferedBody::into_parts)
///
/// # Invariants
///
/// - `Body(stream)`: The stream has not ended and may yield more frames
/// - `Error(Some(e))`: An error occurred; will be yielded once then become `None`
/// - `Error(None)`: Error was already yielded; stream is terminated
///
#[pin_project(project = RemainingProj)]
#[derive(Debug)]
pub enum Remaining<B>
where
    B: HttpBody,
{
    /// The body stream continues with unconsumed data.
    Body(#[pin] B),
    /// An error occurred during consumption.
    ///
    /// The `Option` allows the error to be yielded once, then `None` on
    /// subsequent polls.
    Error(Option<B::Error>),
}

/// A partially consumed body: buffered prefix plus remaining stream.
///
/// Created when a predicate or extractor reads some bytes from a body stream
/// without consuming it entirely. Implements [`HttpBody`] to transparently
/// replay the buffered prefix followed by the remaining stream data.
///
/// # When You'll Encounter This
///
/// You typically don't create this directly. It appears inside
/// [`BufferedBody::Partial`] after operations like [`collect_exact`](BufferedBody::collect_exact).
///
/// # Invariants
///
/// - The prefix contains bytes already read from the original stream
/// - The remaining stream has not been polled since the prefix was extracted
/// - When polled as `HttpBody`, prefix bytes are yielded before remaining data
///
/// # Streaming Behavior
///
/// When polled as an [`HttpBody`]:
/// 1. Yields the buffered prefix (if any) as a single frame
/// 2. Delegates to the remaining stream, or yields the stored error
///
/// # Performance
///
/// The prefix is yielded as a single frame, avoiding per-byte overhead.
/// The remaining stream is passed through without additional buffering.
#[pin_project]
pub struct PartialBufferedBody<B>
where
    B: HttpBody,
{
    prefix: Option<Bytes>,
    #[pin]
    remaining: Remaining<B>,
}

impl<B> PartialBufferedBody<B>
where
    B: HttpBody,
{
    /// Constructs a partial body for transparent stream replay.
    ///
    /// When this body is polled as [`HttpBody`], the prefix bytes are yielded
    /// first as a single frame, followed by the remaining stream data (or error).
    /// This enables predicates to inspect body content without losing data.
    pub fn new(prefix: Option<Bytes>, remaining: Remaining<B>) -> Self {
        Self { prefix, remaining }
    }

    /// Returns the bytes already consumed from the original stream.
    ///
    /// These bytes will be replayed before any remaining stream data when
    /// this body is polled. Returns `None` if no bytes were buffered.
    pub fn prefix(&self) -> Option<&Bytes> {
        self.prefix.as_ref()
    }

    /// Separates the buffered prefix from the remaining stream for independent handling.
    ///
    /// Use this when you need to process the prefix and remaining data differently,
    /// such as forwarding them to separate destinations.
    pub fn into_parts(self) -> (Option<Bytes>, Remaining<B>) {
        (self.prefix, self.remaining)
    }
}

impl<B: HttpBody> HttpBody for PartialBufferedBody<B> {
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.project();

        // First, yield the prefix if present
        if let Some(prefix) = this.prefix.take() {
            return Poll::Ready(Some(Ok(Frame::data(prefix))));
        }

        // Then handle the remaining body or error
        match this.remaining.project() {
            RemainingProj::Body(body) => match body.poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => {
                    let frame = frame.map_data(|mut data| data.copy_to_bytes(data.remaining()));
                    Poll::Ready(Some(Ok(frame)))
                }
                Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Pending => Poll::Pending,
            },
            RemainingProj::Error(error) => {
                if let Some(err) = error.take() {
                    Poll::Ready(Some(Err(err)))
                } else {
                    Poll::Ready(None)
                }
            }
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        let prefix_len = self.prefix.as_ref().map(|b| b.len() as u64).unwrap_or(0);

        match &self.remaining {
            Remaining::Body(body) => {
                let hint = body.size_hint();
                let lower = hint.lower().saturating_add(prefix_len);

                // The upper bound needs careful handling:
                // If we have a prefix, it means we already consumed those bytes from the stream.
                // The body's upper hint might not have been updated (e.g., if based on Content-Length).
                // So we need to ensure: lower <= upper
                let upper = hint.upper().map(|u| {
                    // Upper should be at least lower to maintain the invariant
                    u.saturating_add(prefix_len).max(lower)
                });

                let mut result = http_body::SizeHint::new();
                result.set_lower(lower);
                if let Some(u) = upper {
                    result.set_upper(u);
                }
                result
            }
            Remaining::Error(_) => http_body::SizeHint::with_exact(prefix_len),
        }
    }

    fn is_end_stream(&self) -> bool {
        if self.prefix.is_some() {
            return false;
        }

        match &self.remaining {
            Remaining::Body(body) => body.is_end_stream(),
            Remaining::Error(err) => err.is_none(),
        }
    }
}

/// A body wrapper that represents different consumption states.
///
/// This enum allows predicates to partially consume request or response bodies
/// without losing data. The complete body (including any buffered prefix) is
/// forwarded to upstream services.
///
/// # States
///
/// - [`Complete`](Self::Complete): Body fully buffered in memory
/// - [`Partial`](Self::Partial): Prefix buffered, remaining stream preserved
/// - [`Passthrough`](Self::Passthrough): Untouched, zero overhead
///
/// # Examples
///
/// Creating a passthrough body for a new request:
///
/// ```
/// use bytes::Bytes;
/// use http_body_util::Empty;
/// use hitbox_http::BufferedBody;
///
/// let body: BufferedBody<Empty<Bytes>> = BufferedBody::Passthrough(Empty::new());
/// ```
///
/// Creating a complete body from cached data:
///
/// ```
/// use bytes::Bytes;
/// use http_body_util::Empty;
/// use hitbox_http::BufferedBody;
///
/// let cached_data = Bytes::from_static(b"{\"id\": 42}");
/// let body: BufferedBody<Empty<Bytes>> = BufferedBody::Complete {
///     data: Some(cached_data),
///     trailers: None,
/// };
/// ```
///
/// # State Transitions
///
/// ```text
/// Passthrough ──collect_exact()──► Partial (if stream continues)
///      │                               │
///      │                               ▼
///      └──────collect()──────────► Complete
/// ```
#[pin_project(project = BufferedBodyProj)]
pub enum BufferedBody<B>
where
    B: HttpBody,
{
    /// Body was fully read and buffered (within size limits).
    ///
    /// The `Option`s are used as one-shot yields: `data` is yielded first as a
    /// [`Frame::data`], then `trailers` as a [`Frame::trailers`], then `None`.
    Complete {
        /// The buffered body bytes. Taken on first poll.
        data: Option<Bytes>,
        /// HTTP/2 trailers captured during body collection. Taken on second poll.
        trailers: Option<HeaderMap>,
    },

    /// Body was partially read - contains buffered prefix and remaining stream.
    ///
    /// The `PartialBufferedBody` handles streaming of both the prefix and remaining data.
    Partial(#[pin] PartialBufferedBody<B>),

    /// Body was passed through without reading (untouched).
    ///
    /// The body is forwarded directly to upstream without any buffering.
    Passthrough(#[pin] B),
}

impl<B> HttpBody for BufferedBody<B>
where
    B: HttpBody,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.project() {
            BufferedBodyProj::Complete { data, trailers } => {
                if let Some(bytes) = data.take() {
                    Poll::Ready(Some(Ok(Frame::data(bytes))))
                } else if let Some(trailer_map) = trailers.take() {
                    Poll::Ready(Some(Ok(Frame::trailers(trailer_map))))
                } else {
                    Poll::Ready(None)
                }
            }

            BufferedBodyProj::Partial(partial) => {
                // Delegate to PartialBody's HttpBody implementation
                partial.poll_frame(cx)
            }

            BufferedBodyProj::Passthrough(body) => {
                // Delegate to the inner body and convert Data type
                match body.poll_frame(cx) {
                    Poll::Ready(Some(Ok(frame))) => {
                        let frame = frame.map_data(|mut data| data.copy_to_bytes(data.remaining()));
                        Poll::Ready(Some(Ok(frame)))
                    }
                    Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
                    Poll::Ready(None) => Poll::Ready(None),
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        match self {
            BufferedBody::Complete {
                data: Some(bytes), ..
            } => {
                let len = bytes.len() as u64;
                http_body::SizeHint::with_exact(len)
            }
            BufferedBody::Complete { data: None, .. } => http_body::SizeHint::with_exact(0),

            BufferedBody::Partial(partial) => partial.size_hint(),

            BufferedBody::Passthrough(body) => body.size_hint(),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            BufferedBody::Complete {
                data: None,
                trailers: None,
            } => true,
            BufferedBody::Complete { .. } => false,

            BufferedBody::Partial(partial) => partial.is_end_stream(),

            BufferedBody::Passthrough(body) => body.is_end_stream(),
        }
    }
}

/// Result of attempting to collect at least N bytes from a body.
///
/// Returned by [`BufferedBody::collect_exact`] to indicate whether the
/// requested number of bytes was successfully read from the stream.
///
/// # When to Use
///
/// Use this when you need to inspect a fixed-size prefix of a body without
/// consuming the entire stream:
/// - Checking magic bytes for file type detection
/// - Reading protocol headers
/// - Validating body format before full processing
///
/// # Invariants
///
/// - `AtLeast`: `buffered.len() >= requested_bytes`
/// - `Incomplete`: `buffered.len() < requested_bytes` (stream ended or error)
/// - The buffered data may exceed the requested size if a frame boundary
///   didn't align exactly
///
#[derive(Debug)]
pub enum CollectExactResult<B: HttpBody> {
    /// Successfully collected at least the requested number of bytes.
    ///
    /// The buffered bytes contains at least the requested amount (possibly more
    /// if a frame was consumed). The remaining field contains either:
    /// - `Some(Remaining::Body(stream))` - more data to stream
    /// - `Some(Remaining::Error(err))` - error occurred after collecting enough bytes
    /// - `None` - stream ended cleanly
    AtLeast {
        /// The bytes successfully read from the stream (at least `limit_bytes`).
        buffered: Bytes,
        /// The remaining stream data, if any.
        remaining: Option<Remaining<B>>,
        /// HTTP/2 trailers, if captured from an already-complete body.
        /// When `remaining` is `Some`, trailers are still in the stream.
        trailers: Option<HeaderMap>,
    },

    /// Failed to collect the requested bytes.
    ///
    /// This occurs when either:
    /// - The body stream ended before reaching the requested number of bytes (error is None)
    /// - An error occurred while reading the stream (error is Some)
    ///
    /// The buffered field contains any bytes successfully read before the failure.
    Incomplete {
        /// Bytes read before the stream ended or error occurred.
        buffered: Option<Bytes>,
        /// The error that occurred, if any.
        error: Option<B::Error>,
        /// HTTP/2 trailers captured from the stream before it ended.
        trailers: Option<HeaderMap>,
    },
}

impl<B: HttpBody> CollectExactResult<B> {
    /// Converts the result into a [`BufferedBody`], using the buffered data as prefix.
    ///
    /// This reconstructs the body:
    /// - `AtLeast { buffered, remaining }` → `BufferedBody::Partial` with buffered as prefix and remaining, or `BufferedBody::Complete` if no remaining
    /// - `Incomplete { buffered, error }` → `BufferedBody::Partial` with error, or `BufferedBody::Complete` if no error
    pub fn into_buffered_body(self) -> BufferedBody<B> {
        match self {
            CollectExactResult::AtLeast {
                buffered,
                remaining,
                trailers,
            } => match remaining {
                Some(rem) => BufferedBody::Partial(PartialBufferedBody::new(Some(buffered), rem)),
                None => BufferedBody::Complete {
                    data: Some(buffered),
                    trailers,
                },
            },
            CollectExactResult::Incomplete {
                buffered,
                error,
                trailers,
            } => match error {
                Some(err) => BufferedBody::Partial(PartialBufferedBody::new(
                    buffered,
                    Remaining::Error(Some(err)),
                )),
                None => BufferedBody::Complete {
                    data: buffered,
                    trailers,
                },
            },
        }
    }
}

/// Helper function to combine an optional prefix with new data.
///
/// This is used when buffering partial bodies - we may have already consumed
/// a prefix from the stream, and now need to combine it with newly read data.
fn combine_bytes(prefix: Option<Bytes>, data: Bytes) -> Bytes {
    match prefix {
        Some(prefix_bytes) if !data.is_empty() => {
            let mut buf = BytesMut::from(prefix_bytes.as_ref());
            buf.extend_from_slice(&data);
            buf.freeze()
        }
        Some(prefix_bytes) => prefix_bytes,
        None => data,
    }
}

/// Internal result type for the low-level stream collection function.
impl<B> BufferedBody<B>
where
    B: HttpBody,
{
    /// Returns the read error that the body holds and has not yet yielded.
    pub(crate) fn pending_error(&self) -> Option<&B::Error> {
        match self {
            BufferedBody::Partial(partial) => match &partial.remaining {
                Remaining::Error(error) => error.as_ref(),
                Remaining::Body(_) => None,
            },
            BufferedBody::Complete { .. } | BufferedBody::Passthrough(_) => None,
        }
    }

    /// Collects the entire body into memory, preserving HTTP/2 trailers.
    ///
    /// Consumes all remaining bytes and trailers from the stream and returns
    /// them as a [`CollectedBody`] containing both the data and any trailing
    /// headers (e.g., gRPC's `grpc-status`).
    ///
    /// # Errors
    ///
    /// Returns `Err(BufferedBody::Partial(...))` if the underlying stream
    /// yields an error: every byte read before the error, then the error. The
    /// returned body gives the receiver what the stream gave, so it can still be
    /// forwarded upstream or to the client.
    ///
    /// # Performance
    ///
    /// Allocates a buffer to hold the entire body. For large bodies, consider:
    /// - Using [`collect_exact`](Self::collect_exact) to read only a prefix
    /// - Streaming the body directly without buffering
    ///
    /// # Caveats
    ///
    /// This method blocks until the entire body is received. For very large
    /// bodies or slow streams, this may take significant time and memory.
    // The error variant is the body itself, returned so it can still be
    // forwarded upstream; boxing it would only add an allocation.
    #[allow(clippy::result_large_err)]
    pub async fn collect(self) -> Result<CollectedBody, Self>
    where
        B::Data: Send,
    {
        match self {
            // Already complete, extract bytes and trailers
            BufferedBody::Complete { data, trailers } => Ok(CollectedBody {
                data: data.unwrap_or_default(),
                trailers,
            }),

            // Passthrough - need to collect from stream
            BufferedBody::Passthrough(body) => collect_after(None, body).await,

            // Partial - collect prefix + remaining stream
            BufferedBody::Partial(partial) => {
                let (prefix, remaining) = partial.into_parts();
                match remaining {
                    Remaining::Body(body) => collect_after(prefix, body).await,
                    Remaining::Error(err) => Err(BufferedBody::Partial(PartialBufferedBody::new(
                        prefix,
                        Remaining::Error(err),
                    ))),
                }
            }
        }
    }

    /// Collects at least `limit_bytes` from the body, preserving the rest.
    ///
    /// Reads bytes from the stream until at least `limit_bytes` are buffered,
    /// then returns both the buffered prefix and the remaining stream. This
    /// enables inspecting a body prefix without consuming the entire stream.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use hitbox_http::{BufferedBody, CollectExactResult};
    ///
    /// async fn check_json_array<B: hyper::body::Body + Unpin>(
    ///     body: BufferedBody<B>,
    /// ) -> bool {
    ///     match body.collect_exact(1).await {
    ///         CollectExactResult::AtLeast { buffered, .. } => {
    ///             buffered.starts_with(b"[")
    ///         }
    ///         CollectExactResult::Incomplete { .. } => false,
    ///     }
    /// }
    /// ```
    ///
    /// # Returns
    ///
    /// - [`AtLeast`](CollectExactResult::AtLeast): Collected `>= limit_bytes`; remaining stream preserved
    /// - [`Incomplete`](CollectExactResult::Incomplete): Stream ended or error before reaching limit
    ///
    /// # Errors
    ///
    /// Stream errors are captured in [`CollectExactResult::Incomplete`] with the
    /// error in the `error` field. Any bytes read before the error are preserved
    /// in `buffered`.
    ///
    /// # Performance
    ///
    /// Only allocates for the prefix buffer (up to `limit_bytes` plus one frame).
    /// The remaining stream is preserved without additional buffering.
    ///
    /// # Use Cases
    ///
    /// - Checking magic bytes for file type detection
    /// - Reading fixed-size protocol headers
    /// - Validating body format before full processing
    /// - JQ/regex predicates that need body content
    pub async fn collect_exact(self, limit_bytes: usize) -> CollectExactResult<B>
    where
        B: Unpin,
    {
        match self {
            // Already complete - check if we have enough bytes
            BufferedBody::Complete {
                data: Some(data),
                trailers,
            } => {
                if data.len() >= limit_bytes {
                    CollectExactResult::AtLeast {
                        buffered: data,
                        remaining: None,
                        trailers,
                    }
                } else {
                    CollectExactResult::Incomplete {
                        buffered: Some(data),
                        error: None,
                        trailers,
                    }
                }
            }
            BufferedBody::Complete {
                data: None,
                trailers,
            } => CollectExactResult::Incomplete {
                buffered: None,
                error: None,
                trailers,
            },

            // Partial - combine prefix with remaining stream
            BufferedBody::Partial(partial) => {
                let (prefix, remaining) = partial.into_parts();

                match prefix {
                    Some(buffered) if buffered.len() >= limit_bytes => {
                        // Prefix already has enough bytes - preserve the remaining state
                        CollectExactResult::AtLeast {
                            buffered,
                            remaining: Some(remaining),
                            trailers: None, // trailers are still in the remaining stream
                        }
                    }
                    prefix => {
                        // Need to read more from remaining stream
                        let prefix_len = prefix.as_ref().map(|p| p.len()).unwrap_or(0);
                        match remaining {
                            Remaining::Body(stream) => {
                                // Read more bytes from stream
                                let needed = limit_bytes - prefix_len;
                                let result = collect_exact_from_stream(stream, needed).await;
                                match result {
                                    CollectExactResult::AtLeast {
                                        buffered: new_bytes,
                                        remaining,
                                        trailers,
                                    } => {
                                        let combined = combine_bytes(prefix, new_bytes);
                                        CollectExactResult::AtLeast {
                                            buffered: combined,
                                            remaining,
                                            trailers,
                                        }
                                    }
                                    CollectExactResult::Incomplete {
                                        buffered: new_bytes,
                                        error,
                                        trailers,
                                    } => {
                                        let combined = if let Some(new) = new_bytes {
                                            Some(combine_bytes(prefix, new))
                                        } else {
                                            prefix
                                        };
                                        CollectExactResult::Incomplete {
                                            buffered: combined,
                                            error,
                                            trailers,
                                        }
                                    }
                                }
                            }
                            Remaining::Error(error) => {
                                // Already have an error, can't read more
                                CollectExactResult::Incomplete {
                                    buffered: prefix,
                                    error,
                                    trailers: None,
                                }
                            }
                        }
                    }
                }
            }

            // Passthrough - read from stream
            BufferedBody::Passthrough(stream) => {
                collect_exact_from_stream(stream, limit_bytes).await
            }
        }
    }
}

/// Reads `body` to its end after `prefix`, for [`BufferedBody::collect`].
///
/// On a stream error, returns a [`BufferedBody::Partial`] with every byte read
/// before the error, the prefix included, and then the error.
/// `http_body_util`'s `collect` drops the bytes it read when the stream fails,
/// so a predicate that reads the body would cut them off the response.
async fn collect_after<B>(prefix: Option<Bytes>, body: B) -> Result<CollectedBody, BufferedBody<B>>
where
    B: HttpBody,
{
    let mut body = pin!(body);
    let mut chunks: Vec<Bytes> = prefix.into_iter().filter(|p| !p.is_empty()).collect();
    let mut trailers: Option<HeaderMap> = None;
    while let Some(frame) = poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
        match frame {
            Ok(frame) => match frame.into_data() {
                Ok(mut data) => {
                    if data.has_remaining() {
                        chunks.push(data.copy_to_bytes(data.remaining()));
                    }
                }
                Err(frame) => {
                    if let Ok(map) = frame.into_trailers() {
                        match &mut trailers {
                            Some(trailers) => trailers.extend(map),
                            None => trailers = Some(map),
                        }
                    }
                }
            },
            Err(error) => {
                return Err(BufferedBody::Partial(PartialBufferedBody::new(
                    join_chunks(chunks),
                    Remaining::Error(Some(error)),
                )));
            }
        }
    }
    Ok(CollectedBody {
        data: join_chunks(chunks).unwrap_or_default(),
        trailers,
    })
}

/// The chunks as one buffer: `None` for no bytes, a single chunk as it is
/// (no copy), and several chunks copied once into a buffer of their total size.
fn join_chunks(chunks: Vec<Bytes>) -> Option<Bytes> {
    match chunks.len() {
        0 => None,
        1 => chunks.into_iter().next(),
        _ => {
            let mut joined = BytesMut::with_capacity(chunks.iter().map(Bytes::len).sum());
            for chunk in &chunks {
                joined.extend_from_slice(chunk);
            }
            Some(joined.freeze())
        }
    }
}

/// Helper function to collect exactly N bytes from a stream, preserving trailers.
async fn collect_exact_from_stream<B>(mut stream: B, limit_bytes: usize) -> CollectExactResult<B>
where
    B: HttpBody + Unpin,
{
    use http_body_util::BodyExt;

    let mut buffer = BytesMut::new();
    let mut trailers: Option<HeaderMap> = None;

    // Read until we have at least limit_bytes
    while buffer.len() < limit_bytes {
        match stream.frame().await {
            Some(Ok(frame)) => {
                match frame.into_data() {
                    Ok(mut data) => {
                        buffer.extend_from_slice(&data.copy_to_bytes(data.remaining()));
                    }
                    Err(frame) => {
                        // Not a data frame — capture trailers instead of dropping them
                        if let Ok(trailer_map) = frame.into_trailers() {
                            trailers = Some(trailer_map);
                            // Trailers are terminal — the stream is done after this
                            break;
                        }
                    }
                }
            }
            Some(Err(error)) => {
                return CollectExactResult::Incomplete {
                    buffered: if buffer.is_empty() {
                        None
                    } else {
                        Some(buffer.freeze())
                    },
                    error: Some(error),
                    trailers,
                };
            }
            None => {
                return CollectExactResult::Incomplete {
                    buffered: if buffer.is_empty() {
                        None
                    } else {
                        Some(buffer.freeze())
                    },
                    error: None,
                    trailers,
                };
            }
        }
    }

    // Check if we exited because we reached the limit or because of trailers
    if buffer.len() >= limit_bytes {
        // Got enough data — remaining stream (with trailers) is preserved
        CollectExactResult::AtLeast {
            buffered: buffer.freeze(),
            remaining: Some(Remaining::Body(stream)),
            trailers: None, // trailers are still in the stream
        }
    } else {
        // Broke out of loop due to trailers arriving before reaching limit
        CollectExactResult::Incomplete {
            buffered: if buffer.is_empty() {
                None
            } else {
                Some(buffer.freeze())
            },
            error: None,
            trailers,
        }
    }
}

impl<B> fmt::Debug for BufferedBody<B>
where
    B: HttpBody,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BufferedBody::Complete {
                data: Some(bytes),
                trailers,
            } => {
                let trailer_info = trailers
                    .as_ref()
                    .map(|t| format!(", {} trailers", t.len()))
                    .unwrap_or_default();
                f.debug_tuple("Complete")
                    .field(&format!("{} bytes{}", bytes.len(), trailer_info))
                    .finish()
            }
            BufferedBody::Complete {
                data: None,
                trailers: None,
            } => f.debug_tuple("Complete").field(&"consumed").finish(),
            BufferedBody::Complete {
                data: None,
                trailers: Some(t),
            } => f
                .debug_tuple("Complete")
                .field(&format!("consumed, {} trailers pending", t.len()))
                .finish(),
            BufferedBody::Partial(partial) => {
                let prefix_len = partial.prefix().map(|b| b.len()).unwrap_or(0);
                f.debug_struct("Partial")
                    .field("prefix_len", &prefix_len)
                    .field("remaining", &"...")
                    .finish()
            }
            BufferedBody::Passthrough(_) => f.debug_tuple("Passthrough").field(&"...").finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};
    use std::vec::IntoIter;

    use futures::stream::{self, Iter};
    use http_body_util::StreamBody;

    use super::*;

    type FailingBody = StreamBody<Iter<IntoIter<Result<Frame<Bytes>, Error>>>>;

    fn stream_body() -> FailingBody {
        StreamBody::new(stream::iter(vec![Ok(Frame::data(Bytes::from_static(
            b"rest",
        )))]))
    }

    fn partial(remaining: Remaining<FailingBody>) -> BufferedBody<FailingBody> {
        BufferedBody::Partial(PartialBufferedBody::new(
            Some(Bytes::from_static(b"prefix")),
            remaining,
        ))
    }

    #[test]
    fn pending_error_is_the_read_error_not_yet_yielded() {
        let error = Error::new(ErrorKind::ConnectionReset, "connection reset");
        let body = partial(Remaining::Error(Some(error)));

        let pending = body.pending_error().expect("the body holds a read error");
        assert_eq!(pending.kind(), ErrorKind::ConnectionReset);
    }

    #[test]
    fn body_without_a_read_error_has_no_pending_error() {
        // The stream is still open
        assert!(
            partial(Remaining::Body(stream_body()))
                .pending_error()
                .is_none()
        );
        // The error was already yielded
        assert!(partial(Remaining::Error(None)).pending_error().is_none());

        let complete: BufferedBody<FailingBody> = BufferedBody::Complete {
            data: Some(Bytes::from_static(b"body")),
            trailers: None,
        };
        assert!(complete.pending_error().is_none());
        assert!(
            BufferedBody::Passthrough(stream_body())
                .pending_error()
                .is_none()
        );
    }
}
