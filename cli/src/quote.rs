//! Quoting of file names and values for output, as Go and Git do it.

use std::borrow::Cow;

/// Quote `s` like Go's `%q`, which upstream prints config values with.
pub(crate) fn go_quote(s: &str) -> String {
    go_quote_bytes(s.as_bytes())
}

/// Quote `bytes` like Go's `%q`, which escapes each byte that isn't part
/// of valid UTF-8 as `\xNN`. Upstream prints file names this way.
pub(crate) fn go_quote_bytes(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in bytes.utf8_chunks() {
        quote_chars(&mut out, chunk.valid());
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out.push('"');
    out
}

/// Quote a file name as Git prints it without `-z`, which upstream passes
/// on.
///
/// A name with a control character, `"` or `\\` is put in quotes, with C
/// escapes. So is one with a byte above 0x7f when `quote_path` is set, as
/// `core.quotepath` sets it by default. Other names are left as they are.
pub(crate) fn git_quote(name: &[u8], quote_path: bool) -> Cow<'_, [u8]> {
    let special = |b: u8| b < 0x20 || b == b'"' || b == b'\\' || b == 0x7f;
    let needs_escape = |b: u8| special(b) || (quote_path && b > 0x7f);
    if !name.iter().any(|&b| needs_escape(b)) {
        return name.into();
    }
    let mut out = vec![b'"'];
    for &b in name {
        match b {
            0x07 => out.extend_from_slice(b"\\a"),
            0x08 => out.extend_from_slice(b"\\b"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            0x0b => out.extend_from_slice(b"\\v"),
            0x0c => out.extend_from_slice(b"\\f"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b if needs_escape(b) => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
            b => out.push(b),
        }
    }
    out.push(b'"');
    out.into()
}

/// Append `s` to `out` with Go's `%q` escapes, without the quotes.
fn quote_chars(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{b}' => out.push_str("\\v"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_control() => {
                let n = u32::from(c);
                if n < 0x80 {
                    out.push_str(&format!("\\x{n:02x}"));
                } else {
                    out.push_str(&format!("\\u{n:04x}"));
                }
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_quote_quotes_like_git() {
        assert_eq!(git_quote(b"a b.bin", true), b"a b.bin".as_slice());
        assert_eq!(
            git_quote("caf\u{e9}".as_bytes(), true),
            br#""caf\303\251""#.as_slice()
        );
        assert_eq!(
            git_quote("caf\u{e9}".as_bytes(), false),
            "caf\u{e9}".as_bytes()
        );
        assert_eq!(git_quote(b"\xffa", false), b"\xffa".as_slice());
        assert_eq!(
            git_quote(b"a\"b\\c\td\x01\x7f", false),
            br#""a\"b\\c\td\001\177""#.as_slice()
        );
    }

    #[test]
    fn go_quote_escapes_like_go() {
        assert_eq!(go_quote("http://a"), r#""http://a""#);
        assert_eq!(go_quote_bytes(b"\xffa\xc3.bin"), r#""\xffa\xc3.bin""#);
        assert_eq!(go_quote("a\"b\\c\nd\u{7}\u{1}é"), r#""a\"b\\c\nd\a\x01é""#);
        assert_eq!(
            go_quote("\r\t\u{8}\u{b}\u{c}\u{7f}\u{85}😀"),
            r#""\r\t\b\v\f\x7f\u0085😀""#
        );
    }
}
