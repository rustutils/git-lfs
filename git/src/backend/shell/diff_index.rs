//! Parse `git diff-index -z`.

use crate::diff_index::DiffEntry;

/// One record of `git diff-index -z` output, before its names are
/// decoded.
struct RawEntry<'a> {
    dst_mode: &'a str,
    src_sha: &'a str,
    dst_sha: &'a str,
    status: char,
    similarity: Option<u16>,
    src_name: &'a [u8],
    /// The new path, for a rename or copy.
    dst_name: Option<&'a [u8]>,
}

/// Split `git diff-index -z` output into records.
///
/// Each record is `:<src-mode> <dst-mode> <src-sha> <dst-sha> <status>`,
/// then a NUL and the path, then for a rename or copy another NUL and the
/// new path. Each record ends in NUL.
fn parse_raw(bytes: &[u8]) -> Result<Vec<RawEntry<'_>>, String> {
    // Drop the final NUL so splitting doesn't yield an empty last token.
    let trimmed = bytes.strip_suffix(b"\0").unwrap_or(bytes);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut tokens = trimmed.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(meta) = tokens.next() {
        let meta_s = std::str::from_utf8(meta).map_err(|e| format!("non-utf8 metadata: {e}"))?;
        let body = meta_s
            .strip_prefix(':')
            .ok_or_else(|| format!("missing ':' in {meta_s:?}"))?;
        let parts: Vec<&str> = body.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!(
                "expected 5 metadata fields in {meta_s:?}, got {}",
                parts.len()
            ));
        }
        let status_field = parts[4];
        let status = status_field
            .chars()
            .next()
            .ok_or_else(|| format!("empty status in {meta_s:?}"))?;
        let similarity = status_field.get(1..).and_then(|n| n.parse::<u16>().ok());

        let src_name = tokens
            .next()
            .ok_or_else(|| format!("missing src name for {meta_s:?}"))?;
        let dst_name = if matches!(status, 'R' | 'C') {
            Some(
                tokens
                    .next()
                    .ok_or_else(|| format!("missing dst name for {status} record {meta_s:?}"))?,
            )
        } else {
            None
        };

        entries.push(RawEntry {
            dst_mode: parts[1],
            src_sha: parts[2],
            dst_sha: parts[3],
            status,
            similarity,
            src_name,
            dst_name,
        });
    }
    Ok(entries)
}

/// Parse `git diff-index -z` output.
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<DiffEntry>, String> {
    let lossy = |name: &[u8]| String::from_utf8_lossy(name).into_owned();
    Ok(parse_raw(bytes)?
        .into_iter()
        .map(|raw| DiffEntry {
            dst_mode: raw.dst_mode.to_owned(),
            src_sha: raw.src_sha.to_owned(),
            dst_sha: raw.dst_sha.to_owned(),
            status: raw.status,
            similarity: raw.similarity,
            src_name: lossy(raw.src_name),
            dst_name: raw.dst_name.map(lossy),
            src_name_bytes: raw.src_name.to_vec(),
            dst_name_bytes: raw.dst_name.map(<[u8]>::to_vec),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_input() {
        assert!(parse(b"").unwrap().is_empty());
        assert!(parse(b"\0").unwrap().is_empty());
    }

    #[test]
    fn parse_modification() {
        let raw = b":100644 100644 abc 123 M\0file.txt\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.src_sha, "abc");
        assert_eq!(e.dst_sha, "123");
        assert_eq!(e.status, 'M');
        assert_eq!(e.similarity, None);
        assert_eq!(e.src_name, "file.txt");
        assert_eq!(e.dst_name, None);
    }

    #[test]
    fn parse_addition_has_zero_src_sha() {
        let raw = b":000000 100644 0000000 1234567 A\0new.bin\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries[0].status, 'A');
        assert_eq!(entries[0].src_sha, "0000000");
        assert_eq!(entries[0].dst_sha, "1234567");
    }

    #[test]
    fn parse_rename_with_score_and_two_paths() {
        let raw = b":100644 100644 abc 123 R86\0old/path.txt\0new/path.txt\0";
        let entries = parse(raw).unwrap();
        let e = &entries[0];
        assert_eq!(e.status, 'R');
        assert_eq!(e.similarity, Some(86));
        assert_eq!(e.src_name, "old/path.txt");
        assert_eq!(e.dst_name.as_deref(), Some("new/path.txt"));
        assert_eq!(e.path(), "new/path.txt");
    }

    #[test]
    fn parse_multiple_records() {
        let raw = b":100644 100644 a 1 M\0a.txt\0\
                   :100644 100644 b 2 M\0b.txt\0\
                   :100644 100644 c 3 R100\0c.txt\0d.txt\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].src_name, "a.txt");
        assert_eq!(entries[1].src_name, "b.txt");
        assert_eq!(entries[2].status, 'R');
        assert_eq!(entries[2].dst_name.as_deref(), Some("d.txt"));
    }

    #[test]
    fn parse_path_with_embedded_special_chars() {
        // With -z, paths are emitted raw, including newlines and tabs
        // that would normally be quote-escaped without -z.
        let raw = b":100644 100644 a 1 M\0name with\nnewline\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries[0].src_name, "name with\nnewline");
    }

    #[test]
    fn parse_missing_colon_errors() {
        let raw = b"100644 100644 a 1 M\0file\0";
        assert!(parse(raw).is_err());
    }

    #[test]
    fn parse_truncated_record_errors() {
        // Status R, but no dst name follows, so it's malformed.
        let raw = b":100644 100644 a 1 R86\0only-src\0";
        assert!(parse(raw).is_err());
    }
}
