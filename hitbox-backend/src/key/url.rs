//! The URL-encoded format of a [`CacheKey`], such as `_h=1:data:name.users:0::0:1.1&user=42&flag`.
//!
//! The first pair is the header: the wire version, the kind, the config scope, its version, the
//! prefix, the version and the number of parts in each group, with a `:` between them. Every pair
//! after it is a key part, whatever its name.

use std::fmt::Write;
use std::str::from_utf8;

use hitbox_core::{CacheKey, KeyKind, KeyPart, KeyScope};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode, percent_encode};

use super::{WIRE_VERSION, malformed, split_groups, unknown, wire_mismatch};
use crate::format::FormatError;

const HEADER: &str = "_h=";

/// Bytes that are percent-encoded in a name or a value: all but letters, digits, `-._~`, `/:,@`
/// and the space, which is written as `+`. `&`, `=`, `+` and `%` are encoded, so a pair splits at
/// its first `=` and pairs at `&` without ambiguity.
const TEXT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/')
    .remove(b':')
    .remove(b',')
    .remove(b'@')
    .remove(b' ');

/// The same for free text in the header, where `:` splits the fields.
const HEADER_TEXT: &AsciiSet = &TEXT.add(b':');

pub(super) fn serialize(key: &CacheKey) -> Result<Vec<u8>, FormatError> {
    let kind = match key.kind() {
        KeyKind::Data => "data",
        KeyKind::Tag => "tag",
        _ => return Err(unknown("the kind is unknown to this format")),
    };
    let mut out = format!("{HEADER}{WIRE_VERSION}:{kind}:");
    match key.scope() {
        KeyScope::None => {}
        KeyScope::Position(index) => push_display(&mut out, format_args!("pos.{index}")),
        KeyScope::Name(name) => {
            out.push_str("name.");
            push_text(&mut out, name.as_bytes(), HEADER_TEXT);
        }
        _ => return Err(unknown("the scope is unknown to this format")),
    }
    push_display(&mut out, format_args!(":{}:", key.scope_version()));
    push_text(&mut out, key.prefix().as_bytes(), HEADER_TEXT);
    push_display(&mut out, format_args!(":{}:", key.version()));
    for (i, group) in key.groups().enumerate() {
        if i > 0 {
            out.push('.');
        }
        push_display(&mut out, format_args!("{}", group.len()));
    }
    for part in key.parts() {
        out.push('&');
        push_text(&mut out, part.key().as_bytes(), TEXT);
        if let Some(value) = part.value() {
            out.push('=');
            push_text(&mut out, value, TEXT);
        }
    }
    Ok(out.into_bytes())
}

pub(super) fn deserialize(data: &[u8]) -> Result<CacheKey, FormatError> {
    let input = from_utf8(data).map_err(|err| FormatError::Deserialize(Box::new(err)))?;
    // No `&` after the header is a key without parts; `&` alone is a part with an empty name
    let (header, pairs) = match input.split_once('&') {
        Some((header, pairs)) => (header, Some(pairs)),
        None => (input, None),
    };
    let fields: Vec<&str> = match header.strip_prefix(HEADER) {
        Some(fields) => fields.split(':').collect(),
        None => return Err(wire_mismatch("none")),
    };
    if fields[0] != WIRE_VERSION.to_string() {
        return Err(wire_mismatch(fields[0]));
    }
    let &[_, kind, scope, scope_version, prefix, version, groups] = fields.as_slice() else {
        return Err(malformed("the header does not have seven fields"));
    };
    let kind = match kind {
        "data" => KeyKind::Data,
        "tag" => KeyKind::Tag,
        _ => return Err(malformed("the kind is unknown")),
    };
    let scope = match scope.split_once('.') {
        None if scope.is_empty() => KeyScope::None,
        Some(("pos", index)) => {
            KeyScope::Position(number(index, "the scope position is not a number")?)
        }
        Some(("name", name)) => KeyScope::name(text(name)?),
        _ => return Err(malformed("the scope is unknown")),
    };
    let scope_version = number(scope_version, "the scope version is not a number")?;
    let version = number(version, "the version is not a number")?;
    let lengths = if groups.is_empty() {
        Vec::new()
    } else {
        groups
            .split('.')
            .map(|len| number(len, "the group lengths are not numbers"))
            .collect::<Result<_, _>>()?
    };
    let parts = pairs
        .into_iter()
        .flat_map(|pairs| pairs.split('&'))
        .map(|pair| {
            Ok(match pair.split_once('=') {
                Some((name, value)) => KeyPart::new(text(name)?, Some(decode(value))),
                None => KeyPart::new(text(pair)?, None::<&str>),
            })
        })
        .collect::<Result<Vec<_>, FormatError>>()?;
    Ok(
        CacheKey::from_groups(text(prefix)?, version, split_groups(parts, &lengths)?)
            .scoped(scope, scope_version)
            .with_kind(kind),
    )
}

/// Appends `bytes` with the bytes in `set` percent-encoded and a space as `+`.
fn push_text(out: &mut String, bytes: &[u8], set: &'static AsciiSet) {
    for chunk in percent_encode(bytes, set) {
        out.extend(chunk.chars().map(|c| if c == ' ' { '+' } else { c }));
    }
}

fn push_display(out: &mut String, args: std::fmt::Arguments<'_>) {
    out.write_fmt(args)
        .expect("writing to a String does not fail");
}

/// The bytes of an encoded name or value.
fn decode(raw: &str) -> Vec<u8> {
    // Before the percent-decoding: an encoded `+` stays a plus
    percent_decode(raw.replace('+', " ").as_bytes()).collect()
}

fn text(raw: &str) -> Result<String, FormatError> {
    String::from_utf8(decode(raw)).map_err(|_| malformed("a name is not UTF-8"))
}

fn number(raw: &str, reason: &'static str) -> Result<u32, FormatError> {
    raw.parse().map_err(|_| malformed(reason))
}
