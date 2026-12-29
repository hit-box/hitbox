use http::{HeaderMap, HeaderName, HeaderValue};
use regex::bytes::Regex;

/// Matching operations for HTTP headers.
///
/// These operations can be used with both request and response headers.
///
/// # Variants
///
/// - [`Eq`](Self::Eq): Exact match on header value
/// - [`Exist`](Self::Exist): Header presence check (any value)
/// - [`Absent`](Self::Absent): The header is not there
/// - [`In`](Self::In): Match any of several values
/// - [`Contains`](Self::Contains): Substring match within header value
/// - [`Regex`](Self::Regex): Pattern match using regular expression
///
/// # Values Are Bytes
///
/// A header value can hold bytes outside ASCII, such as a raw UTF-8 file name.
/// Every operation compares the bytes of the value, so such a value matches
/// like any other. A header that repeats matches when any of its values does.
///
/// [`Regex`](Self::Regex) uses [`regex::bytes::Regex`]. A Unicode class in the
/// pattern, such as `.` or `\w`, matches UTF-8 characters only, not bytes that
/// are not UTF-8; `(?-u:.)` matches any byte.
///
/// # Examples
///
/// ```
/// use hitbox_http::predicates::header::Operation;
/// use http::header::CONTENT_TYPE;
///
/// // Match exact header value
/// let op = Operation::Eq(
///     CONTENT_TYPE,
///     "application/json".parse().unwrap(),
/// );
///
/// // Check header exists
/// let op = Operation::Exist(CONTENT_TYPE);
///
/// // Check header does not exist
/// let op = Operation::Absent(CONTENT_TYPE);
///
/// // Match substring in header value
/// let op = Operation::Contains(CONTENT_TYPE, "json".to_string());
/// ```
///
/// Using regex for complex patterns:
///
/// ```
/// use hitbox_http::predicates::header::Operation;
/// use http::header::ACCEPT;
/// use regex::bytes::Regex;
///
/// // Match Accept headers containing version info
/// let op = Operation::Regex(
///     ACCEPT,
///     Regex::new(r"application/vnd\.api\+json; version=\d+").unwrap(),
/// );
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum Operation {
    /// Use when you need an exact match on a known header value.
    ///
    /// Best for specific content types, authorization schemes, or cache directives.
    Eq(HeaderName, HeaderValue),
    /// Use when presence of a header determines cacheability, regardless of value.
    ///
    /// Best for checking optional headers like `Authorization` or custom API headers.
    Exist(HeaderName),
    /// Use when a header must not be there, the opposite of [`Exist`](Self::Exist).
    ///
    /// Best for skipping requests that have `Authorization`. A header with an empty value
    /// is there.
    Absent(HeaderName),
    /// Use when any of several values should trigger caching.
    ///
    /// Best for allowing multiple content types or API versions.
    In(HeaderName, Vec<HeaderValue>),
    /// Use when matching partial values in complex headers.
    ///
    /// Best for content types with parameters (e.g., `"json"` in `application/json; charset=utf-8`).
    Contains(HeaderName, String),
    /// Use when header values follow a pattern.
    ///
    /// Best for version strings, custom formats, or extracting structured data.
    Regex(HeaderName, Regex),
}

impl Operation {
    /// Creates an operation matching an exact header value.
    ///
    /// # Errors
    ///
    /// Returns an error if `value` cannot be converted to [`HeaderValue`].
    pub fn eq<V>(name: HeaderName, value: V) -> Result<Self, V::Error>
    where
        V: TryInto<HeaderValue>,
    {
        Ok(Operation::Eq(name, value.try_into()?))
    }

    /// Creates an operation checking header existence.
    pub fn exist(name: HeaderName) -> Self {
        Operation::Exist(name)
    }

    /// Creates an operation matching a header against multiple values.
    pub fn any(name: HeaderName, values: Vec<HeaderValue>) -> Self {
        Operation::In(name, values)
    }

    /// Creates an operation matching a substring within a header value.
    pub fn contains(name: HeaderName, substring: impl Into<String>) -> Self {
        Operation::Contains(name, substring.into())
    }

    /// Creates an operation matching a header value against a regex pattern.
    ///
    /// # Errors
    ///
    /// Returns an error if the regex pattern is invalid.
    pub fn regex(name: HeaderName, pattern: &str) -> Result<Self, regex::Error> {
        Ok(Operation::Regex(name, Regex::new(pattern)?))
    }
}

impl From<HeaderName> for Operation {
    /// Shorthand for `Operation::exist(name)`.
    fn from(name: HeaderName) -> Self {
        Operation::Exist(name)
    }
}

impl From<(HeaderName, HeaderValue)> for Operation {
    /// Shorthand for `Operation::eq(name, value)`.
    fn from((name, value): (HeaderName, HeaderValue)) -> Self {
        Operation::Eq(name, value)
    }
}

impl Operation {
    /// Check if the operation matches the headers.
    pub fn check(&self, headers: &HeaderMap) -> bool {
        match self {
            Operation::Eq(name, value) => headers
                .get_all(name)
                .iter()
                .any(|header_value| value.eq(header_value)),
            Operation::Exist(name) => headers.contains_key(name),
            Operation::Absent(name) => !headers.contains_key(name),
            Operation::In(name, values) => headers
                .get_all(name)
                .iter()
                .any(|header_value| values.iter().any(|v| v.eq(header_value))),
            Operation::Contains(name, substring) => headers
                .get_all(name)
                .iter()
                .any(|header_value| contains(header_value.as_bytes(), substring.as_bytes())),
            Operation::Regex(name, regex) => headers
                .get_all(name)
                .iter()
                .any(|header_value| regex.is_match(header_value.as_bytes())),
        }
    }
}

/// Whether `haystack` contains `needle`. An empty `needle` is in every value,
/// as with [`str::contains`].
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_contains_compares_bytes() {
        assert!(contains(b"application/json", b"json"));
        assert!(!contains(b"text/html", b"json"));
        assert!(contains(b"anything", b""));
        assert!(contains(b"", b""));
        assert!(!contains(b"js", b"json"));
        assert!(contains("café\u{0}".as_bytes(), "é".as_bytes()));
        assert!(contains(b"\xFFdraft\xFE", b"draft"));
    }
}
