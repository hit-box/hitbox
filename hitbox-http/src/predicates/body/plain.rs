//! Plain-text body matching operations.
//!
//! Provides [`PlainOperation`] for matching raw body bytes using equality,
//! prefix/suffix checks, substring search, and regular expressions.

use bytes::{Buf, Bytes, BytesMut};
use hitbox::predicate::{PredicateFailed, PredicateResult};
use http::HeaderMap;
use http_body_util::BodyExt;
use hyper::body::Body as HttpBody;

use super::read_failed;
use crate::{BufferedBody, PartialBufferedBody, Remaining};

/// What a streaming search found.
enum Search {
    Found,
    NotFound,
    /// The body failed to read before the pattern was found: the rest is unknown.
    ReadFailed,
}

impl Search {
    fn from_hit(hit: bool) -> Self {
        if hit { Search::Found } else { Search::NotFound }
    }

    /// The pattern in the bytes read before an error, or no answer.
    fn before_error(hit: bool) -> Self {
        if hit {
            Search::Found
        } else {
            Search::ReadFailed
        }
    }
}

/// Searches for a pattern in a body stream without collecting the entire body.
///
/// Optimizes the search by stopping early when the pattern is found and handling
/// patterns that span chunk boundaries.
async fn streaming_search<B>(body: BufferedBody<B>, pattern: &[u8]) -> (Search, BufferedBody<B>)
where
    B: HttpBody + Unpin,
    B::Data: Send,
{
    if pattern.is_empty() {
        return (Search::Found, body);
    }

    match body {
        // Already complete - just search
        BufferedBody::Complete {
            data: Some(bytes),
            trailers,
        } => {
            let found = bytes.windows(pattern.len()).any(|w| w == pattern);
            (
                Search::from_hit(found),
                BufferedBody::Complete {
                    data: Some(bytes),
                    trailers,
                },
            )
        }
        BufferedBody::Complete {
            data: None,
            trailers,
        } => (
            Search::NotFound,
            BufferedBody::Complete {
                data: None,
                trailers,
            },
        ),

        // Partial - extract parts and search through prefix + remaining
        BufferedBody::Partial(partial) => {
            let (prefix, remaining) = partial.into_parts();
            match remaining {
                Remaining::Body(body) => streaming_search_body(prefix, body, pattern).await,
                Remaining::Error(error) => {
                    // Already have an error, just search in the prefix we have
                    let found = prefix
                        .as_ref()
                        .map(|b| b.windows(pattern.len()).any(|w| w == pattern))
                        .unwrap_or(false);
                    (
                        Search::before_error(found),
                        BufferedBody::Partial(PartialBufferedBody::new(
                            prefix,
                            Remaining::Error(error),
                        )),
                    )
                }
            }
        }

        // Passthrough - stream through it
        BufferedBody::Passthrough(stream) => streaming_search_body(None, stream, pattern).await,
    }
}

/// Helper function that performs streaming search on any Body implementation.
/// Optionally starts with an initial prefix buffer.
async fn streaming_search_body<B>(
    initial_prefix: Option<Bytes>,
    mut body: B,
    pattern: &[u8],
) -> (Search, BufferedBody<B>)
where
    B: HttpBody + Unpin,
    B::Data: Send,
{
    let mut buffer = BytesMut::new();
    let mut trailers: Option<HeaderMap> = None;

    // Initialize with prefix if provided
    if let Some(prefix_bytes) = initial_prefix {
        buffer.extend_from_slice(&prefix_bytes);
    }

    // Keep last (pattern.len() - 1) bytes to handle pattern spanning chunks
    let overlap_size = pattern.len().saturating_sub(1);

    loop {
        match body.frame().await {
            Some(Ok(frame)) => {
                match frame.into_data() {
                    Ok(mut data) => {
                        // Search in: [overlap from previous] + [current chunk]
                        let search_start = buffer.len().saturating_sub(overlap_size);
                        buffer.extend_from_slice(&data.copy_to_bytes(data.remaining()));

                        // Search in the new region (overlap + new data)
                        if buffer[search_start..]
                            .windows(pattern.len())
                            .any(|w| w == pattern)
                        {
                            // Found mid-stream — return Partial to preserve remaining body
                            return (
                                Search::Found,
                                BufferedBody::Partial(PartialBufferedBody::new(
                                    Some(buffer.freeze()),
                                    Remaining::Body(body),
                                )),
                            );
                        }
                    }
                    Err(frame) => {
                        // Not a data frame — capture trailers (terminal frame)
                        if let Ok(trailer_map) = frame.into_trailers() {
                            trailers = Some(trailer_map);
                            break;
                        }
                    }
                }
            }
            Some(Err(error)) => {
                // Error occurred - save buffered data + error in Partial body
                let buffered = if buffer.is_empty() {
                    None
                } else {
                    Some(buffer.freeze())
                };

                // Check if pattern was in buffered data before error
                let found = buffered
                    .as_ref()
                    .map(|b| b.windows(pattern.len()).any(|w| w == pattern))
                    .unwrap_or(false);

                let result_body = BufferedBody::Partial(PartialBufferedBody::new(
                    buffered,
                    Remaining::Error(Some(error)),
                ));
                return (Search::before_error(found), result_body);
            }
            None => {
                // End of stream
                let combined = if buffer.is_empty() {
                    None
                } else {
                    Some(buffer.freeze())
                };

                let found = combined
                    .as_ref()
                    .map(|b| b.windows(pattern.len()).any(|w| w == pattern))
                    .unwrap_or(false);

                return (
                    Search::from_hit(found),
                    BufferedBody::Complete {
                        data: combined,
                        trailers,
                    },
                );
            }
        }
    }

    // Exited loop due to trailers — search in collected buffer
    let combined = if buffer.is_empty() {
        None
    } else {
        Some(buffer.freeze())
    };

    let found = combined
        .as_ref()
        .map(|b| b.windows(pattern.len()).any(|w| w == pattern))
        .unwrap_or(false);

    (
        Search::from_hit(found),
        BufferedBody::Complete {
            data: combined,
            trailers,
        },
    )
}

/// Operations for matching raw body bytes.
///
/// Each operation checks the body content against a pattern and returns
/// [`Cacheable`](PredicateResult::Cacheable) on match or
/// [`NonCacheable`](PredicateResult::NonCacheable) otherwise, or
/// [`PredicateFailed`] when the body fails to read before the answer is known.
///
/// # Performance
///
/// - [`Starts`](Self::Starts): Reads only the prefix bytes needed for comparison
/// - [`Contains`](Self::Contains): Uses streaming search, stops early on match
/// - [`Eq`](Self::Eq), [`Ends`](Self::Ends), [`RegExp`](Self::RegExp): Collect the entire body
///
/// # Caveats
///
/// All operations consume the body stream. The body is returned as
/// [`BufferedBody::Complete`] or [`BufferedBody::Partial`] after checking.
#[derive(Debug)]
#[non_exhaustive]
pub enum PlainOperation {
    /// Use when the entire body must match exactly.
    ///
    /// Best for known static responses or signatures.
    Eq(Bytes),
    /// Use when a marker or pattern appears anywhere in the body.
    ///
    /// Best for success markers, error messages, or content indicators.
    /// Uses streaming search for efficiency.
    Contains(Bytes),
    /// Use when the body should begin with a specific prefix.
    ///
    /// Best for magic numbers, file signatures, or protocol headers.
    /// Only reads the prefix bytes needed.
    Starts(Bytes),
    /// Use when the body should end with a specific suffix.
    ///
    /// Best for file extensions embedded in content or trailing markers.
    /// Requires reading the entire body.
    Ends(Bytes),
    /// Use when matching complex patterns in body content.
    ///
    /// Best for structured text, log formats, or flexible content matching.
    /// Requires reading the entire body.
    RegExp(regex::bytes::Regex),
}

impl PlainOperation {
    /// Checks if this operation matches the body.
    ///
    /// Returns [`Cacheable`](PredicateResult::Cacheable) when the body matches,
    /// [`NonCacheable`](PredicateResult::NonCacheable) otherwise.
    ///
    /// The returned body is always in a buffered state suitable for further
    /// processing or caching.
    ///
    /// # Errors
    ///
    /// Returns [`PredicateFailed`], with the body, when the body fails to read
    /// before the answer is known. A prefix that differs or a pattern found in the
    /// bytes read before the error is still an answer.
    pub async fn check<B>(
        &self,
        body: BufferedBody<B>,
    ) -> Result<PredicateResult<BufferedBody<B>>, PredicateFailed<BufferedBody<B>>>
    where
        B: HttpBody + Unpin,
        B::Data: Send,
    {
        let (matches, result_body) = match self {
            PlainOperation::Starts(prefix) => {
                // Empty prefix always matches
                if prefix.is_empty() {
                    return Ok(PredicateResult::Cacheable(body));
                }

                // Use collect_exact to read exactly prefix.len() bytes
                use crate::CollectExactResult;

                let result = body.collect_exact(prefix.len()).await;

                // `None`: the body failed to read while the bytes read so far
                // still match the prefix
                let matches = match &result {
                    CollectExactResult::AtLeast { buffered, .. } => {
                        Some(buffered.starts_with(prefix))
                    }
                    CollectExactResult::Incomplete { error: None, .. } => Some(false),
                    CollectExactResult::Incomplete {
                        buffered,
                        error: Some(_),
                        ..
                    } => {
                        let read = buffered.as_deref().unwrap_or_default();
                        (!prefix.starts_with(read)).then_some(false)
                    }
                };
                let result_body = result.into_buffered_body();
                match matches {
                    Some(matches) => (matches, result_body),
                    None => return Err(read_failed(result_body)),
                }
            }

            PlainOperation::Eq(expected) => match body.collect().await {
                Ok(collected) => (
                    collected.data.as_ref() == expected.as_ref(),
                    BufferedBody::Complete {
                        data: Some(collected.data),
                        trailers: collected.trailers,
                    },
                ),
                Err(error_body) => return Err(read_failed(error_body)),
            },

            PlainOperation::Contains(sequence) => {
                match streaming_search(body, sequence.as_ref()).await {
                    (Search::Found, result_body) => (true, result_body),
                    (Search::NotFound, result_body) => (false, result_body),
                    (Search::ReadFailed, result_body) => return Err(read_failed(result_body)),
                }
            }

            PlainOperation::Ends(suffix) => match body.collect().await {
                Ok(collected) => (
                    collected.data.ends_with(suffix),
                    BufferedBody::Complete {
                        data: Some(collected.data),
                        trailers: collected.trailers,
                    },
                ),
                Err(error_body) => return Err(read_failed(error_body)),
            },

            PlainOperation::RegExp(regex) => match body.collect().await {
                Ok(collected) => (
                    regex.is_match(collected.data.as_ref()),
                    BufferedBody::Complete {
                        data: Some(collected.data),
                        trailers: collected.trailers,
                    },
                ),
                Err(error_body) => return Err(read_failed(error_body)),
            },
        };
        Ok(if matches {
            PredicateResult::Cacheable(result_body)
        } else {
            PredicateResult::NonCacheable(result_body)
        })
    }
}
