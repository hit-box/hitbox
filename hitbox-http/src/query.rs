//! Query string parsing.
//!
//! [`QueryParams`] reads a URL query string into its parameters, as the query
//! predicate and the query extractor see them.
//!
//! # Syntax
//!
//! The query is a flat list of `name=value` pairs, separated by `&`:
//!
//! - A name without `=` has an empty value. Empty pairs (`a=1&&b=2`) are skipped
//! - `+` is a space, and `%XX` is one byte, in names and in values. A `%` that
//!   starts no escape stays as it is
//! - The query is split before it is decoded, so `%26` and `%3D` stay in the
//!   name or the value
//! - A name that repeats keeps each of its values, in the order of the query
//! - One trailing `[]` is removed from a name: `color[]=red` is the parameter
//!   `color`, as `color=red` is. A name that is only `[]` keeps it, and
//!   `a[][]=1` is the parameter `a[]`
//! - Any other bracket is part of the name: `filter[status]=active` is the
//!   parameter `filter[status]`, and `item[0]=a` is the parameter `item[0]`
//!
//! Names and values are bytes, so parsing never fails: `q=%FF` is the parameter
//! `q` with the one byte `0xFF`. The query extractor rejects the cache key when
//! a parameter it selects is not UTF-8, because key parts hold text.
//!
//! # Examples
//!
//! ```
//! use hitbox_http::query::QueryParams;
//!
//! let params = QueryParams::parse("page=2&color[]=red&color=blue&q=caf%C3%A9");
//!
//! let pages: Vec<&[u8]> = params.get_all("page").collect();
//! assert_eq!(pages, [b"2"]);
//!
//! // A repeated name keeps each value, with or without `[]`
//! let colors: Vec<&[u8]> = params.get_all("color").collect();
//! assert_eq!(colors, [&b"red"[..], &b"blue"[..]]);
//!
//! // Values are the decoded bytes
//! let words: Vec<&[u8]> = params.get_all("q").collect();
//! assert_eq!(words, ["café".as_bytes()]);
//! ```

use std::borrow::Cow;
use std::fmt;

use percent_encoding::percent_decode;

/// The suffix of a name that marks a list: `color[]=red&color[]=blue`.
const LIST_SUFFIX: &[u8] = b"[]";

/// The parameters of a query string: `(name, value)` byte pairs in the order of
/// the query.
///
/// See the [module documentation](self) for the syntax.
///
/// # Examples
///
/// ```
/// use hitbox_http::query::QueryParams;
///
/// let params = QueryParams::parse("a=1&b=2&a=3&q=%FF");
///
/// let pairs: Vec<(&[u8], &[u8])> = params.iter().collect();
/// let expected: [(&[u8], &[u8]); 4] =
///     [(b"a", b"1"), (b"b", b"2"), (b"a", b"3"), (b"q", b"\xFF")];
/// assert_eq!(pairs, expected);
/// ```
#[derive(Clone, Default, PartialEq, Eq)]
pub struct QueryParams {
    pairs: Vec<(Vec<u8>, Vec<u8>)>,
}

impl QueryParams {
    /// Parses a query string, without the leading `?`.
    ///
    /// Never fails: every input has a reading. See the
    /// [module documentation](self) for the syntax.
    pub fn parse(query: &str) -> Self {
        let pairs = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                (without_list_suffix(decode(name)), decode(value))
            })
            .collect();
        Self { pairs }
    }

    /// Returns each `(name, value)` pair, in the order of the query.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.pairs
            .iter()
            .map(|(name, value)| (name.as_slice(), value.as_slice()))
    }

    /// Returns each value of the parameter `name`, in the order of the query.
    ///
    /// `name` is compared with the decoded name, after the `[]` suffix is
    /// removed: `get_all("color")` returns the values of `color[]=red`.
    pub fn get_all<'a>(
        &'a self,
        name: impl AsRef<[u8]> + 'a,
    ) -> impl Iterator<Item = &'a [u8]> + 'a {
        self.iter()
            .filter(move |(candidate, _)| *candidate == name.as_ref())
            .map(|(_, value)| value)
    }
}

impl fmt::Debug for QueryParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|(name, value)| EscapedPair(name, value)))
            .finish()
    }
}

/// A pair shown as `name=value`, with bytes outside printable ASCII escaped.
struct EscapedPair<'a>(&'a [u8], &'a [u8]);

impl fmt::Debug for EscapedPair<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}={}\"", self.0.escape_ascii(), self.1.escape_ascii())
    }
}

/// Decodes a name or a value: `+` is a space, `%XX` is a byte.
fn decode(raw: &str) -> Vec<u8> {
    let raw = raw.as_bytes();
    let spaced: Cow<'_, [u8]> = if raw.contains(&b'+') {
        Cow::Owned(
            raw.iter()
                .map(|&byte| if byte == b'+' { b' ' } else { byte })
                .collect(),
        )
    } else {
        Cow::Borrowed(raw)
    };
    Cow::from(percent_decode(&spaced)).into_owned()
}

/// Removes one `[]` suffix: `color[]` is the parameter `color`. A bare `[]` has
/// no name to keep, so it stays.
fn without_list_suffix(mut name: Vec<u8>) -> Vec<u8> {
    if name.len() > LIST_SUFFIX.len() && name.ends_with(LIST_SUFFIX) {
        name.truncate(name.len() - LIST_SUFFIX.len());
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pairs as text, for queries that are UTF-8 after decoding.
    fn text_pairs(query: &str) -> Vec<(String, String)> {
        QueryParams::parse(query)
            .iter()
            .map(|(name, value)| {
                (
                    String::from_utf8(name.to_vec()).unwrap(),
                    String::from_utf8(value.to_vec()).unwrap(),
                )
            })
            .collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn values<'a>(params: &'a QueryParams, name: &'a str) -> Vec<&'a [u8]> {
        params.get_all(name).collect()
    }

    #[test]
    fn test_parse_keeps_the_order_of_the_query() {
        assert_eq!(
            text_pairs("b=2&a=1&b=3"),
            pairs(&[("b", "2"), ("a", "1"), ("b", "3")])
        );
    }

    #[test]
    fn test_parse_empty_query_and_empty_pairs() {
        assert_eq!(QueryParams::parse(""), QueryParams::default());
        assert_eq!(text_pairs("&&a=1&&b=2&"), pairs(&[("a", "1"), ("b", "2")]));
    }

    #[test]
    fn test_parse_name_without_a_value() {
        assert_eq!(
            text_pairs("flag&empty="),
            pairs(&[("flag", ""), ("empty", "")])
        );
        assert_eq!(text_pairs("=v&="), pairs(&[("", "v"), ("", "")]));
    }

    #[test]
    fn test_parse_value_keeps_later_equals_signs() {
        assert_eq!(text_pairs("expr=a=b=c"), pairs(&[("expr", "a=b=c")]));
    }

    #[test]
    fn test_parse_whitespace_is_part_of_the_pair() {
        assert_eq!(text_pairs("   wrong   "), pairs(&[("   wrong   ", "")]));
    }

    #[test]
    fn test_get_all_returns_each_value_of_a_repeated_name() {
        let params = QueryParams::parse("color=red&size=m&color=blue");
        assert_eq!(values(&params, "color"), [&b"red"[..], &b"blue"[..]]);
        assert_eq!(values(&params, "size"), [b"m"]);
        assert!(values(&params, "weight").is_empty());
    }

    #[test]
    fn test_parse_list_forms_give_the_same_parameters() {
        let plain = QueryParams::parse("color=red&color=blue");
        for query in [
            "color[]=red&color[]=blue",
            "color%5B%5D=red&color%5B%5D=blue",
            "color=red&color[]=blue",
        ] {
            assert_eq!(QueryParams::parse(query), plain, "{query}");
        }
    }

    #[test]
    fn test_parse_removes_one_list_suffix() {
        assert_eq!(text_pairs("a[][]=1"), pairs(&[("a[]", "1")]));
        assert_eq!(text_pairs("[][]=x"), pairs(&[("[]", "x")]));
        // A bare `[]` keeps its name, and does not hide the other parameters
        for query in ["q=a&[]", "[]=x&q=a", "%5B%5D=x&q=a"] {
            let params = QueryParams::parse(query);
            assert_eq!(values(&params, "q"), [b"a"], "{query}");
            assert_eq!(params.get_all("[]").count(), 1, "{query}");
        }
    }

    #[test]
    fn test_parse_nested_name_is_kept_whole() {
        assert_eq!(
            text_pairs("page[number]=2&page[size]=10&a[b][c][d][e][f][g]=1"),
            pairs(&[
                ("page[number]", "2"),
                ("page[size]", "10"),
                ("a[b][c][d][e][f][g]", "1"),
            ])
        );
        assert_eq!(
            text_pairs("filter[tags][]=rust&filter[tags][]=http"),
            pairs(&[("filter[tags]", "rust"), ("filter[tags]", "http")])
        );
        assert_eq!(
            text_pairs("item[0]=a&item[1]=b&[0]=x"),
            pairs(&[("item[0]", "a"), ("item[1]", "b"), ("[0]", "x")])
        );
    }

    #[test]
    fn test_parse_decodes_names_and_values() {
        assert_eq!(
            text_pairs("q=caf%C3%A9&a+b=c+d&plus=1%2B1&na%6De=v"),
            pairs(&[
                ("q", "café"),
                ("a b", "c d"),
                ("plus", "1+1"),
                ("name", "v")
            ])
        );
    }

    #[test]
    fn test_parse_keeps_a_percent_sign_that_starts_no_escape() {
        assert_eq!(
            text_pairs("a=%zz&b=100%&c=%2"),
            pairs(&[("a", "%zz"), ("b", "100%"), ("c", "%2")])
        );
    }

    #[test]
    fn test_parse_keeps_bytes_that_are_not_utf8() {
        let params = QueryParams::parse("q=%FF&r=%FE&%FF=1&cut=%C3%28");
        assert_eq!(values(&params, "q"), [b"\xFF"]);
        assert_eq!(values(&params, "r"), [b"\xFE"]);
        assert_eq!(params.get_all(b"\xFF").collect::<Vec<_>>(), [b"1"]);
        assert_eq!(values(&params, "cut"), [b"\xC3("]);
        // A lossy reading would make these two queries one
        assert_ne!(QueryParams::parse("q=%FF"), QueryParams::parse("q=%FE"));
    }

    #[test]
    fn test_parse_encoded_separators_stay_in_the_name_or_the_value() {
        assert_eq!(text_pairs("a=1%26a%3D2"), pairs(&[("a", "1&a=2")]));
        assert_eq!(text_pairs("a%3D1=2"), pairs(&[("a=1", "2")]));
    }

    #[test]
    fn test_debug_escapes_bytes() {
        let params = QueryParams::parse("q=caf%C3%A9&x=%FF");
        assert_eq!(format!("{params:?}"), r#"["q=caf\xc3\xa9", "x=\xff"]"#);
    }

    /// The pairs of `form_urlencoded`, the parser of the URL Standard, which
    /// `axum` and `serde_urlencoded` use. It reads bytes that are not UTF-8 as
    /// U+FFFD, and it has no list suffix rule.
    fn reference(query: &str) -> Vec<(String, String)> {
        form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect()
    }

    fn lossy_pairs(query: &str) -> Vec<(String, String)> {
        QueryParams::parse(query)
            .iter()
            .map(|(name, value)| {
                (
                    String::from_utf8_lossy(name).into_owned(),
                    String::from_utf8_lossy(value).into_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn test_parse_reads_pairs_as_form_urlencoded_does() {
        // No name ends with `[]`: the list suffix is a rule of this parser only
        let utf8 = [
            "",
            "a=1",
            "a=1&b=2",
            "a=1&a=2&b=3&a=4",
            "&&a=1&&b=2&",
            "flag",
            "flag&empty=",
            "=v",
            "=",
            "a=b=c",
            "a+b=c+d",
            "q=caf%C3%A9",
            "q=caf%c3%a9",
            "q=café",
            "plus=1%2B1",
            "na%6De=v",
            "a=1%26a%3D2",
            "a%3D1=2",
            "a=%zz&b=100%",
            "a=%2&b=%",
            "a=%00",
            "a=1;b=2",
            "?a=1",
            " a = 1 ",
            "a=%EF%BF%BD",
            "a=\u{FEFF}1",
            "page[number]=2&page[size]=10",
            "item[0]=a&item[1]=b",
            "[a]=1",
        ];
        for query in utf8 {
            assert_eq!(text_pairs(query), reference(query), "{query}");
        }

        // The same pairs, with U+FFFD in place of the bytes that are not UTF-8
        let not_utf8 = [
            "q=%FF",
            "q=%FE",
            "%FF=1",
            "a=1&q=%C3%28",
            "a=%C3",
            // The halves of one character on the two sides of a separator
            "a=%E2%82=%AC",
            "%E2%82=%AC",
            "a=%E2%82&%AC=1",
            "a=%F0%90%80",
            // A surrogate and an overlong form
            "a=%ED%A0%80",
            "a=%C0%AF",
        ];
        for query in not_utf8 {
            assert_eq!(lossy_pairs(query), reference(query), "{query}");
        }
    }
}
