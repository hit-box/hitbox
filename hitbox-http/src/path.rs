//! Path patterns for matching request paths and capturing their segments.
//!
//! [`PathPattern`] is what the request [`Path`](crate::predicates::request::Path)
//! predicate and the [`Path`](crate::extractors::Path) extractor are built on.
//! Building one never panics: a malformed pattern is a [`PathPatternError`], so a
//! pattern read from a configuration file can be rejected with a message.
//!
//! Patterns are matched by [matchit](https://docs.rs/matchit), the router that axum
//! uses, and follow its syntax.
//!
//! # Syntax
//!
//! | In the pattern | Matches |
//! |----------------|---------|
//! | plain text | itself |
//! | `{name}` | one path segment: one or more characters other than `/` |
//! | `{*name}` at the end | the rest of the path, `/` included; at least one character |
//! | `{{` and `}}` | a literal `{` and `}` |
//!
//! The whole path has to match: a pattern is not a prefix, and a trailing slash
//! counts. The path is compared as the request carries it, without percent-decoding.
//!
//! One segment holds one `{name}`, which may have text before and after it:
//! `/v{version}/items`, `/files/{name}.json`. The text after it cannot start with a
//! literal brace: the router rejects `/files/{name}{{v2}}` and accepts
//! `/files/{name}-{{v2}}`.
//!
//! A name is used once in a pattern, and a pattern has at most 25 parameters;
//! literal braces count towards that limit.
//!
//! The rest of the path cannot be empty: `/files/{*path}` matches `/files/a` and not
//! `/files/`, and `/{*path}` does not match `/`. A pattern that is `{*path}` alone
//! matches every path and captures all of it.
//!
//! A pattern has no regular expressions. To match a path against one, use the
//! [`Regex`](crate::predicates::request::path::Operation::Regex) operation of the
//! path predicate.
//!
//! # Examples
//!
//! ```
//! use hitbox_http::path::PathPattern;
//!
//! let pattern = PathPattern::new("/users/{user_id}/posts/{post_id}")?;
//!
//! assert!(pattern.is_match("/users/42/posts/7"));
//! assert!(!pattern.is_match("/users/42/posts/7/comments"));
//! assert_eq!(
//!     pattern.captures("/users/42/posts/7"),
//!     Some(vec![("user_id", "42"), ("post_id", "7")]),
//! );
//!
//! // The tail takes the rest of the path
//! let files = PathPattern::new("/files/{*path}")?;
//! assert_eq!(
//!     files.captures("/files/docs/report.pdf"),
//!     Some(vec![("path", "docs/report.pdf")]),
//! );
//! # Ok::<(), hitbox_http::path::PathPatternError>(())
//! ```
//!
//! A malformed pattern is an error, not a panic:
//!
//! ```
//! use hitbox_http::path::PathPattern;
//!
//! let error = PathPattern::new("/files/{*path}/meta").unwrap_err();
//! assert_eq!(
//!     error.to_string(),
//!     "invalid path pattern `/files/{*path}/meta`: \
//!      catch-all parameters are only allowed at the end of a route",
//! );
//! ```

use std::fmt;
use std::str::FromStr;

use matchit::{InsertError, Router};

/// A compiled path pattern.
///
/// See the [module documentation](self) for the syntax.
///
/// # Examples
///
/// ```
/// use hitbox_http::path::PathPattern;
///
/// let pattern = PathPattern::new("/api/{version}/items")?;
/// assert!(pattern.is_match("/api/v2/items"));
/// assert!(!pattern.is_match("/api/v2/items/"));
/// # Ok::<(), hitbox_http::path::PathPatternError>(())
/// ```
#[derive(Debug, Clone)]
pub struct PathPattern {
    source: String,
    /// A router with this pattern as its only route.
    router: Router<()>,
}

impl PathPattern {
    /// Compiles a pattern.
    ///
    /// # Errors
    ///
    /// Returns [`PathPatternError`] when the pattern is malformed.
    pub fn new(pattern: impl Into<String>) -> Result<Self, PathPatternError> {
        let source = pattern.into();
        match compile(&source) {
            Ok(router) => Ok(Self { source, router }),
            Err(reason) => Err(PathPatternError {
                pattern: source,
                reason,
            }),
        }
    }

    /// Returns the pattern as it was written.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Returns `true` when the whole path matches the pattern.
    pub fn is_match(&self, path: &str) -> bool {
        self.router.at(path).is_ok()
    }

    /// Returns the captured segments as `(name, value)` pairs in pattern order, or
    /// `None` when the path does not match.
    ///
    /// A pattern without `{name}` segments captures nothing, so a match is an empty
    /// list.
    pub fn captures<'p>(&self, path: &'p str) -> Option<Vec<(&str, &'p str)>> {
        let found = self.router.at(path).ok()?;
        Some(found.params.iter().collect())
    }
}

impl fmt::Display for PathPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

impl FromStr for PathPattern {
    type Err = PathPatternError;

    fn from_str(pattern: &str) -> Result<Self, Self::Err> {
        Self::new(pattern)
    }
}

impl TryFrom<&str> for PathPattern {
    type Error = PathPatternError;

    fn try_from(pattern: &str) -> Result<Self, Self::Error> {
        Self::new(pattern)
    }
}

impl TryFrom<String> for PathPattern {
    type Error = PathPatternError;

    fn try_from(pattern: String) -> Result<Self, Self::Error> {
        Self::new(pattern)
    }
}

/// The most parameters that one pattern can have.
///
/// The router numbers the parameters of a route with the letters `a` to `z` and
/// panics when the 26th one comes.
const MAX_PARAMETERS: usize = 25;

fn compile(pattern: &str) -> Result<Router<()>, Reason> {
    validate(pattern)?;
    let mut router = Router::new();
    router.insert(pattern, ()).map_err(Reason::Route)?;
    Ok(router)
}

/// Rejects the patterns that the router must not get.
///
/// - What hitbox-http 0.2 wrote in another way. The router would accept both forms
///   and give them another meaning: `{id:\d+}` is a segment named `id:\d+` that
///   matches anything, and the `*` of `/files/{path}*` is plain text, so the pattern
///   matches no real path.
/// - More than [`MAX_PARAMETERS`] parameters. The router would panic.
/// - A name that two parameters share. The router would accept it, and the
///   extractor would give two key parts with one name.
fn validate(pattern: &str) -> Result<(), Reason> {
    if pattern.ends_with('*') {
        return Err(Reason::TrailingStar);
    }
    // Every parameter starts with a `{`, so this limit holds whatever the router
    // makes of the pattern. The braces of a literal `{{` count too.
    if pattern.matches('{').count() > MAX_PARAMETERS {
        return Err(Reason::TooManyParameters);
    }
    let mut names: Vec<&str> = Vec::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        // `{{` is a literal brace
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
            continue;
        }
        let name = &rest[..rest.find('}').unwrap_or(rest.len())];
        if name.contains(':') {
            return Err(Reason::SegmentRegex);
        }
        rest = &rest[name.len()..];

        // The tail `{*name}` gives its value under `name`. An empty name is for the
        // router to reject.
        let name = name.strip_prefix('*').unwrap_or(name);
        if name.is_empty() {
            continue;
        }
        if names.contains(&name) {
            return Err(Reason::RepeatedName(name.to_owned()));
        }
        names.push(name);
    }
    Ok(())
}

/// A path pattern that could not be compiled.
///
/// # Examples
///
/// ```
/// use hitbox_http::path::PathPattern;
///
/// let error = PathPattern::new("/files/{path}*").unwrap_err();
///
/// assert_eq!(error.pattern(), "/files/{path}*");
/// assert_eq!(
///     error.to_string(),
///     "invalid path pattern `/files/{path}*`: a trailing `*` matches only itself; \
///      write `{*name}` to match the rest of the path",
/// );
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct PathPatternError {
    pattern: String,
    reason: Reason,
}

impl PathPatternError {
    /// Returns the pattern that was rejected.
    pub fn pattern(&self) -> &str {
        &self.pattern
    }
}

impl fmt::Display for PathPatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid path pattern `{}`: ", self.pattern)?;
        match &self.reason {
            Reason::Route(error) => {
                // The router starts its messages with a capital letter
                let message = error.to_string();
                let mut characters = message.chars();
                match characters.next() {
                    Some(first) => write!(f, "{}{}", first.to_lowercase(), characters.as_str()),
                    None => Ok(()),
                }
            }
            Reason::SegmentRegex => f.write_str(
                "a segment cannot have a regex; \
                 use the `regex` operation of the path predicate or of the path extractor",
            ),
            Reason::TrailingStar => f.write_str(
                "a trailing `*` matches only itself; \
                 write `{*name}` to match the rest of the path",
            ),
            Reason::TooManyParameters => {
                write!(f, "a pattern can have at most {MAX_PARAMETERS} parameters")
            }
            Reason::RepeatedName(name) => {
                write!(f, "the parameter name `{name}` is used more than once")
            }
        }
    }
}

impl std::error::Error for PathPatternError {}

#[derive(Debug, Clone, PartialEq)]
enum Reason {
    /// The router rejected the pattern.
    Route(InsertError),
    /// `{name:regex}`, a segment of the earlier syntax.
    SegmentRegex,
    /// `{name}*`, the tail of the earlier syntax, or `/api/*`.
    TrailingStar,
    /// More parameters than the router can number.
    TooManyParameters,
    /// Two parameters have this name.
    RepeatedName(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(source: &str) -> PathPattern {
        PathPattern::new(source).unwrap_or_else(|error| panic!("{error}"))
    }

    fn message(source: &str) -> String {
        PathPattern::new(source)
            .expect_err("the pattern should be rejected")
            .to_string()
    }

    #[test]
    fn plain_text_matches_only_itself() {
        let users = pattern("/api/users");
        assert!(users.is_match("/api/users"));
        assert!(!users.is_match("/api/users/"));
        assert!(!users.is_match("/api/users/1"));
        assert!(!users.is_match("/api"));
        assert_eq!(users.captures("/api/users"), Some(vec![]));
        assert_eq!(users.captures("/api/user"), None);
    }

    #[test]
    fn segment_matches_one_non_empty_path_segment() {
        let user = pattern("/api/users/{id}");
        assert_eq!(user.captures("/api/users/42"), Some(vec![("id", "42")]));
        assert!(!user.is_match("/api/users/"));
        assert!(!user.is_match("/api/users/42/"));
        assert!(!user.is_match("/api/users/42/posts"));
        assert!(!user.is_match("/API/users/42"));
    }

    #[test]
    fn captures_come_in_pattern_order() {
        let post = pattern("/users/{user_id}/posts/{post_id}");
        assert_eq!(
            post.captures("/users/42/posts/7"),
            Some(vec![("user_id", "42"), ("post_id", "7")])
        );
    }

    #[test]
    fn segment_may_have_text_before_and_after() {
        let version = pattern("/v{version}/items");
        assert_eq!(version.captures("/v2/items"), Some(vec![("version", "2")]));
        assert!(!version.is_match("/v/items"));

        let report = pattern("/files/{name}.json");
        assert_eq!(
            report.captures("/files/report.json"),
            Some(vec![("name", "report")])
        );
        assert!(!report.is_match("/files/report.xml"));
        assert!(!report.is_match("/files/.json"));
    }

    #[test]
    fn tail_takes_the_rest_of_the_path() {
        let files = pattern("/files/{*path}");
        assert_eq!(
            files.captures("/files/docs/report.pdf"),
            Some(vec![("path", "docs/report.pdf")])
        );
        assert!(!files.is_match("/files"));
    }

    #[test]
    fn tail_does_not_match_an_empty_rest() {
        assert!(!pattern("/files/{*path}").is_match("/files/"));
        assert!(!pattern("/{*path}").is_match("/"));
    }

    #[test]
    fn tail_alone_takes_the_whole_path() {
        let any = pattern("{*path}");
        assert_eq!(
            any.captures("/api/users/42"),
            Some(vec![("path", "/api/users/42")])
        );
        assert_eq!(any.captures("/"), Some(vec![("path", "/")]));
    }

    #[test]
    fn doubled_braces_are_plain_text() {
        let literal = pattern("/a/{{x}}");
        assert_eq!(literal.captures("/a/{x}"), Some(vec![]));
        assert!(!literal.is_match("/a/1"));
    }

    /// matchit loses track of a literal brace that follows a segment directly, so
    /// such a pattern is rejected. Should a later matchit accept it, it has to match.
    #[test]
    fn literal_brace_right_after_a_segment_is_rejected_or_matches() {
        match PathPattern::new("/file/{name}{{copy}}") {
            Err(_) => {}
            Ok(accepted) => assert_eq!(
                accepted.captures("/file/a{copy}"),
                Some(vec![("name", "a")])
            ),
        }

        let separated = pattern("/file/{name}-{{copy}}");
        assert_eq!(
            separated.captures("/file/a-{copy}"),
            Some(vec![("name", "a")])
        );

        let before = pattern("/file/{{copy}}{name}");
        assert_eq!(before.captures("/file/{copy}a"), Some(vec![("name", "a")]));
    }

    #[test]
    fn star_that_is_not_last_is_plain_text() {
        let literal = pattern("/a/*/b");
        assert!(literal.is_match("/a/*/b"));
        assert!(!literal.is_match("/a/x/b"));
    }

    #[test]
    fn path_is_not_percent_decoded() {
        let user = pattern("/users/{name}");
        assert_eq!(user.captures("/users/a%20b"), Some(vec![("name", "a%20b")]));
        assert_eq!(user.captures("/users/a%2Fb"), Some(vec![("name", "a%2Fb")]));
        assert!(!pattern("/users/a b").is_match("/users/a%20b"));
    }

    #[test]
    fn names_may_use_letters_of_any_script() {
        let localized = pattern("/ёж/{имя}");
        assert_eq!(localized.captures("/ёж/юра"), Some(vec![("имя", "юра")]));
    }

    #[test]
    fn more_than_sixteen_segments_are_allowed() {
        let source: String = (0..20).map(|index| format!("/{{p{index}}}")).collect();
        let path: String = (0..20).map(|index| format!("/{index}")).collect();
        assert_eq!(pattern(&source).captures(&path).map(|c| c.len()), Some(20));
    }

    /// The router panics on the 26th parameter of a route.
    #[test]
    fn pattern_has_at_most_twenty_five_parameters() {
        let with = |count: usize| -> String {
            (1..=count).map(|index| format!("/{{p{index}}}")).collect()
        };

        assert!(pattern(&with(25)).is_match(&"/x".repeat(25)));

        let source = with(26);
        assert_eq!(
            message(&source),
            format!("invalid path pattern `{source}`: a pattern can have at most 25 parameters")
        );
    }

    #[test]
    fn name_used_twice_is_rejected() {
        for source in ["/a/{id}/{id}", "/a/{id}/b/{*id}"] {
            assert_eq!(
                message(source),
                format!(
                    "invalid path pattern `{source}`: \
                     the parameter name `id` is used more than once"
                )
            );
        }
        // The same word as plain text is not a parameter
        assert!(pattern("/id/{id}").is_match("/id/7"));
    }

    #[test]
    fn malformed_pattern_is_rejected() {
        for source in [
            "/a/{id",
            "/a/{",
            "{",
            "/a/}",
            "/a/{}",
            "/a/{*}",
            "/a/{*rest}/b",
            "/a/{x}{y}",
            "/files/{name}.{extension}",
        ] {
            assert!(PathPattern::new(source).is_err(), "{source}");
        }
    }

    #[test]
    fn tail_of_the_earlier_syntax_is_rejected() {
        for source in ["/files/{path}*", "{path}*", "/api/*", "*"] {
            assert_eq!(
                message(source),
                format!(
                    "invalid path pattern `{source}`: a trailing `*` matches only itself; \
                     write `{{*name}}` to match the rest of the path"
                )
            );
        }
    }

    #[test]
    fn segment_regex_of_the_earlier_syntax_is_rejected() {
        for source in [
            "/v/{id:\\d+}",
            "/v/{id:\\d{2,4}}/info",
            "/v/{id:[}",
            "/v/{:x}",
        ] {
            assert_eq!(
                message(source),
                format!(
                    "invalid path pattern `{source}`: a segment cannot have a regex; \
                     use the `regex` operation of the path predicate or of the path extractor"
                )
            );
        }
    }

    #[test]
    fn colon_outside_a_segment_is_plain_text() {
        let action = pattern("/items/{id}:publish");
        assert_eq!(action.captures("/items/7:publish"), Some(vec![("id", "7")]));
        assert!(pattern("/a/{{b:c}}").is_match("/a/{b:c}"));
    }

    #[test]
    fn error_message_names_the_pattern_and_the_reason() {
        assert_eq!(
            message("/a/{id"),
            "invalid path pattern `/a/{id`: parameters must be registered with a valid name"
        );
        assert_eq!(
            message("/a/{x}{y}"),
            "invalid path pattern `/a/{x}{y}`: only one parameter is allowed per path segment"
        );
        assert_eq!(
            message("/a/{*rest}/b"),
            "invalid path pattern `/a/{*rest}/b`: \
             catch-all parameters are only allowed at the end of a route"
        );
    }

    #[test]
    fn pattern_parses_from_a_string() {
        let parsed: PathPattern = "/users/{id}".parse().unwrap();
        assert_eq!(parsed.as_str(), "/users/{id}");
        assert_eq!(parsed.to_string(), "/users/{id}");
        assert!(PathPattern::try_from("/users/{id").is_err());
        assert!(PathPattern::try_from(String::from("/users/{id}")).is_ok());
    }
}
