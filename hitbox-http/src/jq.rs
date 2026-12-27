//! jq expressions over JSON bodies.
//!
//! [`JqExpression`] compiles a jq filter once and runs it for body predicates
//! and extractors. Within one evaluation phase, every jq predicate and
//! extractor on the same request or response shares a single parse of the body.

use std::collections::BTreeMap;
use std::fmt::{self, Debug};
use std::str::{self, FromStr};
use std::sync::Arc;

use http::Extensions;
use jaq_core::load::{Arena, Error as LoadError, Errors as LoadErrors, File, Loader};
use jaq_core::native::{self, Fun, bome, v};
use jaq_core::{Compiler, Ctx, DataT, Error, Exn, RunPtr, ValXs, Vars, data};
use jaq_json::{Num, Rc, Val, bytes_valrs, read};
use serde_json::{Number, Value};

use hitbox::KeyValue;

use crate::decimal::Decimal;
use crate::extractors::transform::hash_bytes;

/// Data the filters run on: plain values, no extra context.
type JqData = data::JustLut<Val>;

/// A compiled jq expression.
///
/// Compile once and reuse for every request: cloning is cheap, since clones
/// share the compiled filter. Besides the jq standard library, expressions can
/// call `hash`, which replaces a value with the hex SHA-256 of its JSON text: a
/// string is digested with its quotes, so `"1"` and `1` get different hashes.
///
/// # Examples
///
/// ```
/// use hitbox_http::predicates::body::JqExpression;
///
/// // Compile a jq expression
/// let expr = JqExpression::compile(".user.id").unwrap();
///
/// // Apply to JSON data
/// let json = serde_json::json!({"user": {"id": 42}});
/// let result = expr.apply(json);
/// assert_eq!(result, Some(serde_json::json!(42)));
/// ```
///
/// # Errors
///
/// [`compile`](Self::compile) returns [`JqExpressionError`] if the jq
/// expression does not parse or compile.
#[derive(Clone)]
pub struct JqExpression {
    expression: Arc<str>,
    filter: Arc<jaq_core::Filter<JqData>>,
}

impl JqExpression {
    /// Compiles a jq expression into a reusable filter.
    ///
    /// # Arguments
    ///
    /// * `expression` — A jq filter expression (e.g., `.user.id`, `.items[] | .name`)
    ///
    /// # Errors
    ///
    /// Returns [`JqExpressionError`] if the expression does not parse or
    /// compile, for example when it calls a function that does not exist.
    pub fn compile(expression: &str) -> Result<Self, JqExpressionError> {
        let rejected = |reason: String| JqExpressionError {
            expression: expression.to_owned(),
            reason,
        };
        let program = File {
            code: expression,
            path: (),
        };
        let defs = jaq_core::defs()
            .chain(jaq_std::defs())
            .chain(jaq_json::defs());
        let loader = Loader::new(defs);
        let arena = Arena::default();
        let modules = loader
            .load(&arena, program)
            .map_err(|errors| rejected(load_reason(&errors)))?;
        let funs = jaq_core::funs()
            .chain(jaq_std::funs())
            .chain(jaq_json::funs().filter(|(name, ..)| *name != "fromjson"))
            .chain(hitbox_funs());
        let filter = Compiler::default()
            .with_funs(funs)
            .compile(modules)
            .map_err(|e| rejected(format!("it does not compile: {e:?}")))?;
        Ok(Self {
            expression: expression.into(),
            filter: Arc::new(filter),
        })
    }

    /// Returns the expression source this filter was compiled from.
    pub fn as_str(&self) -> &str {
        &self.expression
    }

    /// Applies the filter to a JSON value and returns the result.
    ///
    /// Returns `None` if the filter produces `null`, no output, or an error.
    /// If the filter produces multiple values, they are returned as a JSON array.
    pub fn apply(&self, input: Value) -> Option<Value> {
        self.apply_val(json_to_val(&input))
    }

    /// [`apply`](Self::apply) on an already parsed jq value.
    pub(crate) fn apply_val(&self, input: Val) -> Option<Value> {
        outputs_to_json(&self.try_outputs(input).ok()?)
    }

    /// Every value the filter outputs for `input`, or how it stopped at run time.
    ///
    /// The reason is a fixed phrase: see [`run_error_reason`].
    pub(crate) fn try_outputs(&self, input: Val) -> Result<Vec<Val>, &'static str> {
        self.run(input)
            .collect::<Result<_, _>>()
            .map_err(run_error_reason)
    }

    /// Runs the filter on `input`, yielding each output value or error.
    fn run(&self, input: Val) -> ValXs<'_, Val> {
        let ctx = Ctx::<JqData>::new(&self.filter.lut, Vars::new([]));
        self.filter.id.run((ctx, input))
    }
}

impl Debug for JqExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("JqExpression")
            .field(&self.expression)
            .finish()
    }
}

/// A jq expression that does not parse or compile.
///
/// [`JqExpression::compile`] returns it, so an expression read from a
/// configuration file can be rejected with a message that names it.
///
/// # Examples
///
/// ```
/// use hitbox_http::jq::JqExpression;
///
/// let error = JqExpression::compile(".user |").unwrap_err();
///
/// assert_eq!(error.expression(), ".user |");
/// assert!(error.to_string().starts_with("invalid jq expression `.user |`: "));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JqExpressionError {
    expression: String,
    reason: String,
}

impl JqExpressionError {
    /// Returns the expression that was rejected.
    pub fn expression(&self) -> &str {
        &self.expression
    }
}

impl fmt::Display for JqExpressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid jq expression `{}`: {}",
            self.expression, self.reason
        )
    }
}

impl std::error::Error for JqExpressionError {}

/// Says how a filter stopped at run time, without the values involved.
///
/// jaq's error messages quote the values that a filter failed on, such as
/// `cannot index "…" with 0`, and those values come from the request or
/// response body. The reason goes into predicate failures, which are logged, so
/// it names the kind of stop only. The same goes for the exit code of `halt`
/// and the value given to `error`.
fn run_error_reason(exn: Exn<'_, Val>) -> &'static str {
    match exn.get_err() {
        Ok(_) => "failed at run time",
        Err(exn) => match exn.get_halt() {
            Ok(_) => "halted",
            Err(_) => "stopped at run time",
        },
    }
}

/// Says why the jq loader rejected an expression.
///
/// The loader reads no modules, so an `include` or `import` fails as an
/// input/output error of the module. That is not a syntax error, and the message
/// names the modules instead.
fn load_reason(errors: &LoadErrors<&str, ()>) -> String {
    let modules: Vec<&str> = errors
        .iter()
        .flat_map(|(_, error)| match error {
            LoadError::Io(modules) => modules.iter().map(|(name, _)| *name).collect(),
            LoadError::Lex(_) | LoadError::Parse(_) => Vec::new(),
        })
        .collect();
    if modules.is_empty() {
        format!("it does not parse: {errors:?}")
    } else {
        format!(
            "it includes or imports a module ({}), and hitbox loads no jq modules",
            modules.join(", ")
        )
    }
}

/// Functions hitbox adds to the jq standard library.
///
/// Generic over the data type, like jaq's own function tables, so the
/// function pointers type-check for any data whose values are [`Val`].
fn hitbox_funs<D: for<'a> DataT<V<'a> = Val>>() -> impl Iterator<Item = Fun<D>> {
    // hash: hex SHA-256 of the input's JSON text, the text a key holds
    let hash: RunPtr<D> = |cv| {
        bome(
            hash_input(&cv.1)
                .map(|input| Val::utf8_str(hash_bytes(&input)))
                .map_err(|NoDecimalValue| Error::str("cannot hash a number that is not finite")),
        )
    };
    // fromjson: the function of jaq, with an error for a text that is too deep
    let fromjson: RunPtr<D> = |(_, input)| {
        let text = match input.try_as_utf8_bytes_owned() {
            Ok(text) if too_deep(&text) => return bome(Err(Error::str("JSON is nested too deep"))),
            Ok(text) => text,
            Err(error) => return bome(Err(error)),
        };
        let values = bytes_valrs(text, |text| {
            Box::new(read::parse_many(text).map(move |value| {
                value.map_err(|e| Error::str(format_args!("cannot parse {input} as JSON: {e}")))
            }))
        });
        Box::new(values.map(|value| value.map_err(Exn::from)))
    };
    [
        native::run::<D>(("hash", v(0), hash)),
        native::run::<D>(("fromjson", v(0), fromjson)),
    ]
    .into_iter()
}

/// The bytes `hash` digests: the JSON text of every value, `null` included
/// (see [`json_text`]). So `null` is digested as `null` and the string "null"
/// as `"null"`, and values of different JSON types get different hashes.
fn hash_input(val: &Val) -> Result<Vec<u8>, NoDecimalValue> {
    json_text(val)
}

/// A jq number that has no exact decimal value: NaN or an infinity, which only
/// a computation in the filter can give.
#[derive(Debug)]
pub(crate) struct NoDecimalValue;

/// The exact decimal value of a jq number.
///
/// jaq keeps every number it reads from JSON exactly (an integer, a big
/// integer, or the decimal text), so the value does not depend on how
/// `serde_json` is built: one value gives one key in every build.
pub(crate) fn decimal(num: &Num) -> Result<Decimal, NoDecimalValue> {
    match num {
        Num::Int(i) => Decimal::parse(&i.to_string()),
        Num::BigInt(i) => Decimal::parse(&i.to_string()),
        Num::Dec(text) => Decimal::parse(text),
        Num::Float(f) => Decimal::from_f64(*f),
    }
    .ok_or(NoDecimalValue)
}

/// The key text of a number: one text per exact decimal value, so `1`, `1.0`
/// and `1e0` give one key and `1e-400` and `0` give two.
fn number_text(num: &Num) -> Result<String, NoDecimalValue> {
    decimal(num).map(|value| value.to_string())
}

/// The key value of a jq output: its JSON text (see [`json_text`]), so a string
/// is quoted (`"US"`) and values of different JSON types never share a key. A
/// top-level `null` has no value.
pub(crate) fn key_value(val: &Val) -> Result<Option<KeyValue>, NoDecimalValue> {
    match val {
        Val::Null => Ok(None),
        other => json_text(other).map(|text| Some(KeyValue::from(text))),
    }
}

/// The text of a jq string for a tag: without the quotes and escapes of its key
/// value, so it equals the tag that other extractors give for the same text.
/// `None` for a value whose tag shows its key value, and for a string that is
/// not UTF-8, which has no tag.
pub(crate) fn tag_text(val: &Val) -> Option<String> {
    match val {
        Val::TStr(s) | Val::BStr(s) => String::from_utf8(s.to_vec()).ok(),
        _ => None,
    }
}

/// The key part name of an object field: the key as plain text, not quoted, or
/// `None` for a key that is not UTF-8, because names are text.
pub(crate) fn key_name(key: &Val) -> Option<String> {
    match key {
        Val::TStr(s) | Val::BStr(s) => String::from_utf8(s.to_vec()).ok(),
        other => String::from_utf8(json_text(other).ok()?).ok(),
    }
}

/// The JSON text of `val` (see [`write_json`]): the text of key values and of
/// `hash` input.
fn json_text(val: &Val) -> Result<Vec<u8>, NoDecimalValue> {
    let mut out = Vec::new();
    write_json(val, &mut out)?;
    Ok(out)
}

/// Writes `val` as compact JSON: strings with the escapes of `serde_json`, but
/// with the bytes of strings that are not UTF-8 kept instead of replaced, and
/// numbers as the text of their exact decimal value (see [`number_text`]), so
/// different values give different keys and equal values one key.
fn write_json(val: &Val, out: &mut Vec<u8>) -> Result<(), NoDecimalValue> {
    match val {
        Val::Null => out.extend_from_slice(b"null"),
        Val::Bool(true) => out.extend_from_slice(b"true"),
        Val::Bool(false) => out.extend_from_slice(b"false"),
        Val::Num(num) => out.extend_from_slice(number_text(num)?.as_bytes()),
        Val::TStr(s) | Val::BStr(s) => write_json_string(s, out),
        Val::Arr(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_json(item, out)?;
            }
            out.push(b']');
        }
        Val::Obj(map) => {
            out.push(b'{');
            for (i, (key, value)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                match key {
                    Val::TStr(s) | Val::BStr(s) => write_json_string(s, out),
                    // A key that is not a string becomes the text of its JSON
                    other => {
                        let mut text = Vec::new();
                        write_json(other, &mut text)?;
                        write_json_string(&text, out);
                    }
                }
                out.push(b':');
                write_json(value, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// Writes a JSON string with the escapes `serde_json` uses: `"`, `\` and
/// control characters. Every other byte is written as it is, so a string that
/// is not UTF-8 keeps its bytes, and two different strings never give one text.
fn write_json_string(bytes: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &byte in bytes {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0C => out.extend_from_slice(b"\\f"),
            0x00..=0x1F => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.extend_from_slice(b"\\u00");
                out.push(HEX[usize::from(byte >> 4)]);
                out.push(HEX[usize::from(byte & 0xF)]);
            }
            _ => out.push(byte),
        }
    }
    out.push(b'"');
}

/// The recursion limit of `serde_json`: a JSON text with so many arrays and
/// objects, one in the other, is not read.
const DEPTH_LIMIT: usize = 128;

/// Says whether the nesting of `text` reaches [`DEPTH_LIMIT`].
///
/// The reader of jaq calls itself for each array and object and has no limit,
/// so a deep text overflows the stack, and that aborts the process. Brackets in
/// strings and in `#` comments do not count: that reader skips both.
fn too_deep(text: &[u8]) -> bool {
    let mut depth = 0usize;
    let mut bytes = text.iter();
    while let Some(byte) = bytes.next() {
        match byte {
            b'[' | b'{' => {
                depth += 1;
                if depth == DEPTH_LIMIT {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'"' => loop {
                match bytes.next() {
                    Some(b'\\') => _ = bytes.next(),
                    Some(b'"') | None => break,
                    Some(_) => {}
                }
            },
            b'#' => _ = bytes.find(|byte| **byte == b'\n'),
            _ => {}
        }
    }
    false
}

/// A subject's body parsed for jq, kept in its [`Extensions`].
///
/// `None` records that the body is not JSON, so that is not re-checked either.
#[derive(Clone)]
pub(crate) struct ParsedBody(Option<Val>);

impl ParsedBody {
    /// Returns `body` parsed as JSON, parsing it only on the first call for a subject.
    ///
    /// Every jq predicate and extractor evaluating the same subject shares one
    /// parse. Callers pass the fully buffered body, which does not change
    /// during evaluation.
    pub(crate) fn get_or_parse(extensions: &mut Extensions, body: &[u8]) -> Option<Val> {
        if let Some(ParsedBody(val)) = extensions.get::<Self>() {
            return val.clone();
        }
        let val = if too_deep(body) {
            None
        } else {
            read::parse_single(body).ok()
        };
        extensions.insert(Self(val.clone()));
        val
    }

    /// Drops the parsed body once a subject leaves cache evaluation, so it is
    /// not carried upstream or back to the client.
    pub(crate) fn remove(extensions: &mut Extensions) {
        extensions.remove::<Self>();
    }
}

/// The outputs of a filter as one JSON value: `None` for no output or a single
/// `null`, one value as it is, and several values as an array.
///
/// Strings that are not UTF-8 get replacement characters, and numbers without
/// a JSON form become `null`, as in [`val_to_json`].
fn outputs_to_json(values: &[Val]) -> Option<Value> {
    match values {
        [] | [Val::Null] => None,
        [value] => Some(val_to_json(value)),
        values => Some(Value::Array(values.iter().map(val_to_json).collect())),
    }
}

/// A value that a jq comparison cannot read exactly: text that is not UTF-8,
/// which a lossy copy could make equal to other text, or a number that has no
/// exact decimal value (NaN or an infinity).
#[derive(Debug)]
pub(crate) struct NotExact;

/// A JSON value for jq comparisons: numbers are exact decimal values, so `1`,
/// `1.0` and `1e0` are equal and `1e-400` and `0` are not, in every build of
/// `serde_json`.
#[derive(Debug, PartialEq)]
pub(crate) enum ExactValue {
    Null,
    Bool(bool),
    Number(Decimal),
    String(String),
    Array(Vec<ExactValue>),
    Object(BTreeMap<String, ExactValue>),
}

impl ExactValue {
    /// An expected value. A number is read from its `serde_json` text: the text
    /// as written with `arbitrary_precision`; otherwise a 64-bit integer as it
    /// is, and any other number as the shortest text of its `f64`, which keeps
    /// the value as written only up to 15 significant digits
    /// (`1.0000000000000001` becomes `1.0`).
    pub(crate) fn from_json(value: &Value) -> Result<Self, NotExact> {
        Ok(match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(Decimal::parse(&n.to_string()).ok_or(NotExact)?),
            Value::String(s) => Self::String(s.clone()),
            Value::Array(items) => Self::Array(
                items
                    .iter()
                    .map(Self::from_json)
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(map) => Self::Object(
                map.iter()
                    .map(|(key, value)| Ok((key.clone(), Self::from_json(value)?)))
                    .collect::<Result<_, _>>()?,
            ),
        })
    }

    fn from_val(val: &Val) -> Result<Self, NotExact> {
        Ok(match val {
            Val::Null => Self::Null,
            Val::Bool(b) => Self::Bool(*b),
            Val::Num(num) => Self::Number(decimal(num).map_err(|NoDecimalValue| NotExact)?),
            Val::TStr(s) | Val::BStr(s) => Self::String(exact_text(s)?),
            Val::Arr(items) => {
                Self::Array(items.iter().map(Self::from_val).collect::<Result<_, _>>()?)
            }
            Val::Obj(map) => Self::Object(
                map.iter()
                    .map(|(key, value)| Ok((exact_key(key)?, Self::from_val(value)?)))
                    .collect::<Result<_, _>>()?,
            ),
        })
    }
}

/// The outputs of a filter as one value for a comparison, in the shape of
/// [`outputs_to_json`]: `None` for no output or a single `null`.
pub(crate) fn exact_outputs(values: &[Val]) -> Result<Option<ExactValue>, NotExact> {
    Ok(match values {
        [] | [Val::Null] => None,
        [value] => Some(ExactValue::from_val(value)?),
        values => Some(ExactValue::Array(
            values
                .iter()
                .map(ExactValue::from_val)
                .collect::<Result<_, _>>()?,
        )),
    })
}

fn exact_text(bytes: &[u8]) -> Result<String, NotExact> {
    str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| NotExact)
}

/// An object key as text; jq keys are strings, so any other key is not exact.
fn exact_key(key: &Val) -> Result<String, NotExact> {
    match key {
        Val::TStr(s) | Val::BStr(s) => exact_text(s),
        _ => Err(NotExact),
    }
}

/// Converts a jq value to JSON for [`JqExpression::apply`], the way jaq-json 1
/// did: numbers that do not fit an `isize` go through `serde_json`, so their
/// form depends on how `serde_json` is built. Keys do not use this; they read
/// numbers as exact decimal values (see [`write_json`]).
fn val_to_json(val: &Val) -> Value {
    match val {
        Val::Null => Value::Null,
        Val::Bool(b) => Value::Bool(*b),
        Val::Num(num) => num_to_json(num),
        Val::TStr(s) | Val::BStr(s) => Value::String(String::from_utf8_lossy(s).into_owned()),
        Val::Arr(items) => Value::Array(items.iter().map(val_to_json).collect()),
        Val::Obj(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key_to_string(key), val_to_json(value)))
                .collect(),
        ),
    }
}

fn num_to_json(num: &Num) -> Value {
    num_to_number(num).map_or(Value::Null, Value::Number)
}

fn num_to_number(num: &Num) -> Option<Number> {
    match num {
        Num::Int(i) => Some(Number::from(*i)),
        Num::Float(f) => Number::from_f64(*f),
        Num::BigInt(i) => Number::from_str(&i.to_string()).ok(),
        Num::Dec(literal) => Number::from_str(literal).ok(),
    }
}

fn key_to_string(key: &Val) -> String {
    match key {
        Val::TStr(s) | Val::BStr(s) => String::from_utf8_lossy(s).into_owned(),
        other => val_to_json(other).to_string(),
    }
}

/// Converts JSON to a jq value with jaq-json 1's number handling: integers that
/// fit an `isize` stay integers, other numbers keep `serde_json`'s rendering.
fn json_to_val(value: &Value) -> Val {
    match value {
        Value::Null => Val::Null,
        Value::Bool(b) => Val::Bool(*b),
        Value::Number(n) => Val::Num(
            n.as_i64()
                .and_then(|i| isize::try_from(i).ok())
                .map_or_else(|| Num::Dec(Rc::new(n.to_string())), Num::Int),
        ),
        Value::String(s) => Val::from(s.clone()),
        Value::Array(items) => Val::Arr(Rc::new(items.iter().map(json_to_val).collect())),
        Value::Object(map) => Val::Obj(Rc::new(
            map.iter()
                .map(|(key, value)| (Val::from(key.clone()), json_to_val(value)))
                .collect(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::BufferedBody;
    use crate::extractors::NeutralExtractor;
    use crate::extractors::body::{BodyExtraction, BodyExtractor};
    use crate::predicates::NeutralRequestPredicate;
    use crate::predicates::body::{BodyPredicate, JqOperation, Operation};
    use crate::{CacheableHttpRequest, CacheableHttpResponse, CacheableSubject};
    use bytes::Bytes;
    use hitbox::Extractor;
    use hitbox::predicate::{Predicate, PredicateResult};
    use http_body_util::Empty;

    fn complete(body: &'static [u8]) -> BufferedBody<Empty<Bytes>> {
        BufferedBody::Complete {
            data: Some(Bytes::from_static(body)),
            trailers: None,
        }
    }

    fn request(body: &'static [u8]) -> CacheableHttpRequest<Empty<Bytes>> {
        CacheableHttpRequest::from_request(http::Request::new(complete(body)))
    }

    fn parse(json: &str) -> Val {
        read::parse_single(json.as_bytes()).unwrap()
    }

    #[test]
    fn expression_that_does_not_parse_is_an_error() {
        let error = JqExpression::compile(".user |").unwrap_err();
        assert_eq!(error.expression(), ".user |");
        let message = error.to_string();
        assert!(
            message.starts_with("invalid jq expression `.user |`: it does not parse: "),
            "{message}"
        );
    }

    #[test]
    fn expression_that_includes_a_module_is_not_a_parse_error() {
        // The expression is valid jq; the loader reads no modules
        let error = JqExpression::compile(r#"include "helpers"; ."#).unwrap_err();
        let message = error.to_string();
        assert!(!message.contains("does not parse"), "{message}");
        assert!(
            message.contains("includes or imports a module"),
            "{message}"
        );
        assert!(message.contains("helpers"), "{message}");
    }

    #[test]
    fn expression_with_an_unknown_function_is_an_error() {
        let error = JqExpression::compile("nope(.user)").unwrap_err();
        assert_eq!(error.expression(), "nope(.user)");
        let message = error.to_string();
        assert!(
            message.starts_with("invalid jq expression `nope(.user)`: it does not compile: "),
            "{message}"
        );
    }

    #[test]
    fn parsed_body_is_parsed_once_per_subject() {
        let mut extensions = Extensions::new();
        let first = ParsedBody::get_or_parse(&mut extensions, br#"{"a": 1}"#);
        // Same subject, so the stored parse is returned and these bytes are ignored.
        let second = ParsedBody::get_or_parse(&mut extensions, br#"{"a": 2}"#);
        assert_eq!(first, Some(parse(r#"{"a": 1}"#)));
        assert_eq!(second, first);
    }

    #[test]
    fn parsed_body_remembers_invalid_json() {
        let mut extensions = Extensions::new();
        assert_eq!(ParsedBody::get_or_parse(&mut extensions, b"not json"), None);
        assert_eq!(ParsedBody::get_or_parse(&mut extensions, b"{}"), None);
    }

    /// The reader of jaq overflowed the stack on such a body, and the process
    /// aborted.
    #[test]
    fn deeply_nested_body_is_not_json() {
        let body = "[".repeat(30_000) + &"]".repeat(30_000);
        let parsed = ParsedBody::get_or_parse(&mut Extensions::new(), body.as_bytes());
        assert_eq!(parsed, None);
    }

    #[test]
    fn too_deep_counts_what_the_reader_of_jaq_enters() {
        let nested = |depth| "[".repeat(depth) + &"]".repeat(depth);
        let deep = nested(128);
        let siblings = ["[{}]"; 128].join(",");
        for text in [
            nested(127),
            format!("[{siblings}]"),
            format!(r#""\"{deep}""#), // an escaped quote does not end the string
        ] {
            assert!(!too_deep(text.as_bytes()), "{text}");
        }
        for text in [
            r#"{"a":"#.repeat(128),
            format!("# \"\n{deep}"), // a quote in a comment does not start a string
            format!(r#"["\\",{deep}]"#), // an escaped backslash does not escape the quote
        ] {
            assert!(too_deep(text.as_bytes()), "{text}");
        }
    }

    #[tokio::test]
    async fn extractor_reuses_body_parsed_by_predicate() {
        let predicate = NeutralRequestPredicate::new().body(Operation::Jq {
            filter: JqExpression::compile(".user.id").unwrap(),
            operation: JqOperation::Exist,
        });
        let PredicateResult::Match(subject) = predicate
            .check(request(br#"{"user": {"id": 42}}"#))
            .await
            .unwrap()
        else {
            panic!("expected the jq predicate to match");
        };

        // Swap the stored parse: the extractor must read it instead of the body.
        let (mut parts, body) = subject.into_parts();
        assert!(parts.extensions.get::<ParsedBody>().is_some());
        parts
            .extensions
            .insert(ParsedBody(Some(parse(r#"{"user": {"id": 7}}"#))));
        let subject = CacheableHttpRequest::from_parts(parts, body);

        let extractor = NeutralExtractor::new().body(BodyExtraction::Jq(
            JqExpression::compile(".user.id").unwrap(),
        ));
        let (_, key) = extractor.get(subject).await.unwrap().into_cache_key();
        let parts: Vec<_> = key.parts().map(|p| (p.key(), p.value_str())).collect();
        assert_eq!(parts, [("body", Some("7"))]);
    }

    #[test]
    fn into_request_and_into_response_drop_parsed_body() {
        let (mut parts, body) = request(b"{}").into_parts();
        ParsedBody::get_or_parse(&mut parts.extensions, b"{}");
        let request = CacheableHttpRequest::from_parts(parts, body).into_request();
        assert!(request.extensions().get::<ParsedBody>().is_none());

        let response = CacheableHttpResponse::from_response(http::Response::new(complete(b"{}")));
        let (mut parts, body) = response.into_parts();
        ParsedBody::get_or_parse(&mut parts.extensions, b"{}");
        let response = CacheableHttpResponse::from_parts(parts, body).into_response();
        assert!(response.extensions().get::<ParsedBody>().is_none());
    }

    /// The reader of jaq overflowed the stack on such a string too. The brackets
    /// after a bad escape are not counted, but the filter stops at the escape.
    #[test]
    fn string_of_brackets_is_an_error() {
        let brackets = "[".repeat(30_000);
        for text in [format!(r#""\q{brackets}"#), brackets] {
            for filter in ["fromjson", "tonumber", "toboolean"] {
                let filter = JqExpression::compile(filter).unwrap();
                assert_eq!(filter.apply(text.as_str().into()), None);
            }
        }
    }

    #[test]
    fn fromjson_gives_every_value_of_the_string() {
        let filter = JqExpression::compile("fromjson").unwrap();
        let values = filter.apply("1 [2]".into());
        assert_eq!(values, Some(serde_json::json!([1, [2]])));
    }

    /// The public `apply` returns numbers as `serde_json` parses them.
    #[test]
    fn apply_renders_numbers_like_serde_json() {
        let literals = [
            "0",
            "-1",
            "42",
            "1.5",
            "1.50",
            "1.0",
            "-0.0",
            "1e2",
            "1E-3",
            "0.1",
            "9223372036854775807",
            "9223372036854775808",
            "18446744073709551615",
            "18446744073709551616",
            "123456789012345678901234567890",
            "1e308",
        ];
        for literal in literals {
            let expected: Value = serde_json::from_str(literal).unwrap();
            assert_eq!(val_to_json(&parse(literal)), expected, "{literal}");
        }
    }

    /// Keys and `hash` read a number as its exact decimal value, the same in
    /// every build: one text per value.
    #[test]
    fn numbers_render_as_their_exact_decimal_value() {
        for (literal, text) in [
            ("0", "0"),
            ("-0.0", "0"),
            ("-1", "-1"),
            ("42", "42"),
            ("1.0", "1"),
            ("1.5", "1.5"),
            ("1.50", "1.5"),
            ("1e2", "100"),
            ("1E-3", "0.001"),
            ("0.1", "0.1"),
            ("9223372036854775808", "9223372036854775808"),
            ("18446744073709551617", "18446744073709551617"),
            ("1e21", "1e+21"),
            ("1e400", "1e+400"),
            ("1e-400", "1e-400"),
            ("1.00000000000000001", "1.00000000000000001"),
        ] {
            let val = parse(literal);
            assert_eq!(hash_input(&val).unwrap(), text.as_bytes(), "{literal}");
            assert_eq!(
                key_value(&val).unwrap(),
                Some(KeyValue::from(text.as_bytes())),
                "{literal}"
            );
        }
    }

    /// NaN and the infinities have no decimal value: no key text and no hash.
    #[test]
    fn numbers_that_are_not_finite_have_no_key_text() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let val = Val::Num(Num::Float(value));
            assert!(key_value(&val).is_err(), "{value}");
            assert!(hash_input(&val).is_err(), "{value}");
            let array = Val::Arr(Rc::new(vec![Val::from(1isize), val]));
            assert!(key_value(&array).is_err(), "{value}");
        }
    }
}
