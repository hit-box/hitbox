use jaq_json::Val;

const MAX_DEPTH: usize = 127;

pub(super) fn read(text: &[u8]) -> Option<Val> {
    if within_depth_limit(text) {
        jaq_json::read::parse_single(text).ok()
    } else {
        None
    }
}

pub(super) fn within_depth_limit(text: &[u8]) -> bool {
    let mut depth = 0usize;
    let mut bytes = text.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'"' => {
                while let Some(byte) = bytes.next() {
                    match byte {
                        b'\\' => {
                            bytes.next();
                        }
                        b'"' => break,
                        _ => {}
                    }
                }
            }
            b'#' => {
                bytes.position(|byte| byte == b'\n');
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jaq(text: &[u8]) -> Option<Val> {
        jaq_json::read::parse_single(text).ok()
    }

    #[test]
    fn json_reads_as_in_the_reader_of_jaq() {
        let texts: [&[u8]; 6] = [
            br#" {"n": [0, -0, 9223372036854775808, 1.50, 1E+2, -1.5e-400], "a": 1, "a": [true, {}]} "#,
            br#""\" \\ \/ \b \f \n \r \t \u00e9 \ud83d\ude00""#,
            b"\"\xc3\xa9, and not UTF-8: \xff\"",
            // Not JSON for both readers
            b"\"\\ud83d\"",
            b"[1,]",
            b"1.",
        ];
        for text in texts {
            let (ours, theirs) = (format!("{:?}", read(text)), format!("{:?}", jaq(text)));
            assert_eq!(ours, theirs, "{}", String::from_utf8_lossy(text));
        }
    }

    #[test]
    fn jaq_json_extensions_still_parse() {
        for text in "NaN|[Infinity]|+1|01|# comment\n1|b\"bytes\"|{1: 2}".split('|') {
            assert!(read(text.as_bytes()).is_some(), "{text}");
        }
    }

    #[test]
    fn nesting_stops_where_serde_json_stops() {
        for depth in [1, 126, 127, 128, 129, 30_000] {
            for (open, inner, close) in [("[", "", "]"), ("[", "1", "]"), ("{\"a\":", "1", "}")] {
                let text = format!("{}{inner}{}", open.repeat(depth), close.repeat(depth));
                let expected = serde_json::from_str::<serde_json::Value>(&text).is_ok();
                let ours = read(text.as_bytes()).is_some();
                assert_eq!(ours, expected, "{open} at {depth}");
            }
        }
        // Text that never closes its brackets is refused at the same depth
        assert_eq!(read("[".repeat(1 << 20).as_bytes()), None);
    }

    #[test]
    fn ignores_brackets_in_strings_and_comments() {
        let brackets = "[{".repeat(MAX_DEPTH);
        for text in [
            format!(r#""{brackets}""#),
            format!(r#"b"{brackets}""#),
            format!(r#""escaped quote: \"{brackets}""#),
            format!("# quote: \"{brackets}\n0"),
        ] {
            assert!(read(text.as_bytes()).is_some(), "{text}");
        }
    }

    #[test]
    fn counts_nesting_after_strings_and_comments() {
        let nested = format!("{}0{}", "{\"a\":[".repeat(64), "]}".repeat(64));
        for text in [
            format!(r#"["escaped backslash: \\",{nested}]"#),
            format!("# quote: \"\n{nested}"),
        ] {
            assert!(!within_depth_limit(text.as_bytes()), "{text}");
        }
    }
}
