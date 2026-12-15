//! Exact decimal values of JSON and jq numbers.
//!
//! Body keys and jq comparisons read a number as its exact decimal value, so
//! that `1`, `1.0` and `1e0` are one value while `1e-400` and `0` stay two. The
//! value comes from the number's own text or digits, never from `serde_json`,
//! whose `arbitrary_precision` feature would change the result.

use std::fmt::{self, Display, Write};
use std::str;

/// The exact value of a finite decimal number: `digits × 10^exponent`.
///
/// Normalized, so that equal values are equal structs: `digits` has no leading
/// or trailing zeros, and zero has no digits, exponent 0 and no sign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Decimal {
    negative: bool,
    digits: Vec<u8>,
    exponent: i64,
}

impl Decimal {
    /// Parses decimal number text: an optional `-` or `+`, digits with an
    /// optional `.`, and an optional exponent (`e` or `E`, an optional sign,
    /// digits). Returns `None` for other text, and for an exponent that does
    /// not fit an `i64`.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let mut at = 0;
        let negative = match bytes.first() {
            Some(b'-') => {
                at += 1;
                true
            }
            Some(b'+') => {
                at += 1;
                false
            }
            _ => false,
        };
        let mut digits = Vec::new();
        let mut fraction_len: i64 = 0;
        let mut seen_digit = false;
        let mut in_fraction = false;
        while let Some(&byte) = bytes.get(at) {
            match byte {
                b'0'..=b'9' => {
                    seen_digit = true;
                    digits.push(byte);
                    if in_fraction {
                        fraction_len = fraction_len.checked_add(1)?;
                    }
                }
                b'.' if !in_fraction => in_fraction = true,
                _ => break,
            }
            at += 1;
        }
        if !seen_digit {
            return None;
        }
        let mut exponent: i64 = 0;
        if let Some(b'e' | b'E') = bytes.get(at) {
            at += 1;
            let exponent_negative = match bytes.get(at) {
                Some(b'-') => {
                    at += 1;
                    true
                }
                Some(b'+') => {
                    at += 1;
                    false
                }
                _ => false,
            };
            let start = at;
            while let Some(&byte @ b'0'..=b'9') = bytes.get(at) {
                exponent = exponent
                    .checked_mul(10)?
                    .checked_add(i64::from(byte - b'0'))?;
                at += 1;
            }
            if at == start {
                return None;
            }
            if exponent_negative {
                exponent = -exponent;
            }
        }
        if at != bytes.len() {
            return None;
        }
        Self::normalized(negative, digits, exponent.checked_sub(fraction_len)?)
    }

    /// The value of a finite `f64`, as its shortest decimal text that reads
    /// back as the same `f64`. Returns `None` for NaN and the infinities.
    pub(crate) fn from_f64(value: f64) -> Option<Self> {
        if !value.is_finite() {
            return None;
        }
        Self::parse(&format!("{value:e}"))
    }

    fn normalized(negative: bool, mut digits: Vec<u8>, mut exponent: i64) -> Option<Self> {
        let leading = digits.iter().take_while(|&&d| d == b'0').count();
        digits.drain(..leading);
        let trailing = digits.iter().rev().take_while(|&&d| d == b'0').count();
        digits.truncate(digits.len() - trailing);
        if digits.is_empty() {
            return Some(Self {
                negative: false,
                digits,
                exponent: 0,
            });
        }
        exponent = exponent.checked_add(i64::try_from(trailing).ok()?)?;
        // Keep the position of the decimal point in range for `Display`
        i64::try_from(digits.len()).ok()?.checked_add(exponent)?;
        Some(Self {
            negative,
            digits,
            exponent,
        })
    }
}

/// One text per value, in the form of JavaScript's `Number.prototype.toString`
/// applied to the exact value: plain digits from `1e-6` up to below `1e21`
/// (`30`, `1.5`, `0.000001`), an exponent outside that range (`1e+21`,
/// `-2.5e-7`).
impl Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.digits.is_empty() {
            return f.write_char('0');
        }
        if self.negative {
            f.write_char('-')?;
        }
        // Normalized digits are ASCII digits
        let digits = str::from_utf8(&self.digits).map_err(|_| fmt::Error)?;
        let k = self.digits.len() as i64;
        // The value is 0.digits × 10^n
        let n = k + self.exponent;
        if k <= n && n <= 21 {
            f.write_str(digits)?;
            for _ in 0..n - k {
                f.write_char('0')?;
            }
            Ok(())
        } else if 0 < n && n <= 21 {
            let (whole, fraction) = digits.split_at(n as usize);
            write!(f, "{whole}.{fraction}")
        } else if -6 < n && n <= 0 {
            f.write_str("0.")?;
            for _ in 0..-n {
                f.write_char('0')?;
            }
            f.write_str(digits)
        } else {
            let (first, rest) = digits.split_at(1);
            f.write_str(first)?;
            if !rest.is_empty() {
                write!(f, ".{rest}")?;
            }
            let power = n - 1;
            let sign = if power < 0 { '-' } else { '+' };
            write!(f, "e{sign}{}", power.unsigned_abs())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(number: &str) -> String {
        Decimal::parse(number).unwrap().to_string()
    }

    #[test]
    fn equal_values_written_differently_are_one_value() {
        for group in [
            &["1", "1.0", "1e0", "10e-1", "0.1e1", "1.000", "+1"][..],
            &["1.5", "1.50", "15e-1", "0.15E+1"],
            &["100", "1e2", "1E2", "100.0", "0.001e5"],
            &["0", "0.0", "-0", "-0.0", "0e10", "0e-10"],
        ] {
            let first = Decimal::parse(group[0]).unwrap();
            for number in group {
                assert_eq!(Decimal::parse(number).unwrap(), first, "{number}");
            }
        }
    }

    #[test]
    fn different_values_stay_apart() {
        for (a, b) in [
            ("1e-400", "0"),
            ("1.00000000000000001", "1"),
            ("18446744073709551617", "18446744073709551616"),
            ("1e400", "1e401"),
            ("-1", "1"),
            ("0.1", "0.10000000000000001"),
        ] {
            assert_ne!(
                Decimal::parse(a).unwrap(),
                Decimal::parse(b).unwrap(),
                "{a} {b}"
            );
        }
    }

    #[test]
    fn display_gives_one_text_per_value() {
        for (number, expected) in [
            ("30", "30"),
            ("1.0", "1"),
            ("1.50", "1.5"),
            ("-2.5", "-2.5"),
            ("1e2", "100"),
            ("123456789012345678901", "123456789012345678901"),
            ("1e21", "1e+21"),
            ("1.5e21", "1.5e+21"),
            ("0.000001", "0.000001"),
            ("1e-7", "1e-7"),
            ("-2.5e-7", "-2.5e-7"),
            ("1e400", "1e+400"),
            ("1e-400", "1e-400"),
            ("18446744073709551617", "18446744073709551617"),
            ("-0.0", "0"),
        ] {
            assert_eq!(text(number), expected, "{number}");
        }
    }

    #[test]
    fn display_reads_back_as_the_same_value() {
        for number in ["1.5e300", "-7e-300", "123.456", "0.0001234", "9e21"] {
            let value = Decimal::parse(number).unwrap();
            assert_eq!(
                Decimal::parse(&value.to_string()).unwrap(),
                value,
                "{number}"
            );
        }
    }

    #[test]
    fn text_that_is_not_a_number_has_no_value() {
        for text in [
            "",
            "-",
            ".",
            "e5",
            "1e",
            "1e+",
            "1.2.3",
            "1x",
            "0x10",
            "1e99999999999999999999",
        ] {
            assert_eq!(Decimal::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn floats_read_as_their_shortest_text() {
        assert_eq!(
            Decimal::from_f64(0.1).unwrap(),
            Decimal::parse("0.1").unwrap()
        );
        assert_eq!(
            Decimal::from_f64(1.0).unwrap(),
            Decimal::parse("1").unwrap()
        );
        assert_eq!(
            Decimal::from_f64(-0.0).unwrap(),
            Decimal::parse("0").unwrap()
        );
        assert_eq!(Decimal::from_f64(1e21).unwrap().to_string(), "1e+21");
        assert_eq!(Decimal::from_f64(f64::NAN), None);
        assert_eq!(Decimal::from_f64(f64::INFINITY), None);
        assert_eq!(Decimal::from_f64(f64::NEG_INFINITY), None);
    }
}
