//! Reading and printing sizes in bytes, like upstream's `tools/humanize`.
//!
//! `kb`, `mb`, and so on are powers of 1000, and `kib`, `mib`, and so on
//! powers of 1024. Sizes are printed in powers of 1000.

/// The units [`parse_byte_unit`] knows, in lowercase, with their sizes in
/// bytes.
const UNITS: [(&str, u64); 12] = [
    ("", 1),
    ("b", 1),
    ("kib", 1 << 10),
    ("mib", 1 << 20),
    ("gib", 1 << 30),
    ("tib", 1 << 40),
    ("pib", 1 << 50),
    ("kb", 1000),
    ("mb", 1000 * 1000),
    ("gb", 1000 * 1000 * 1000),
    ("tb", 1000 * 1000 * 1000 * 1000),
    ("pb", 1000 * 1000 * 1000 * 1000 * 1000),
];

/// The unit of each power of 1000, for [`format_bytes`].
const SUFFIXES: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];

/// Why a size or a unit couldn't be parsed, in upstream's words.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ParseBytesError {
    /// The number isn't one. The message is Go's, from `strconv`.
    #[error("strconv.ParseFloat: parsing {0:?}: invalid syntax")]
    Number(String),
    #[error("unknown unit: {0:?}")]
    Unit(String),
    #[error("number of bytes too large")]
    TooLarge,
}

/// Parse a size such as `500`, `1.5mb`, `2 GiB`, or `1,000`.
///
/// It's a number, in which commas are ignored, then an optional unit for
/// [`parse_byte_unit`]. Without a number it's zero.
pub fn parse_bytes(s: &str) -> Result<u64, ParseBytesError> {
    let is_number = |c: char| c.is_ascii_digit() || c == '.' || c == ',';
    let split = s.find(|c| !is_number(c)).unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let number = number.replace(',', "");
    let number: f64 = if number.is_empty() {
        0.0
    } else {
        number
            .parse()
            .map_err(|_| ParseBytesError::Number(number.clone()))?
    };
    let bytes = number * parse_byte_unit(unit)? as f64;
    if bytes >= u64::MAX as f64 {
        return Err(ParseBytesError::TooLarge);
    }
    Ok(bytes as u64)
}

/// The size in bytes of a unit such as `kb` or `MiB`, in any case, with
/// spaces around it ignored. An empty unit is one byte.
pub fn parse_byte_unit(unit: &str) -> Result<u64, ParseBytesError> {
    let unit = unit.trim().to_lowercase();
    UNITS
        .iter()
        .find(|(name, _)| *name == unit)
        .map(|(_, bytes)| *bytes)
        .ok_or(ParseBytesError::Unit(unit))
}

/// Format a size with the largest unit it fills, such as `999 B`,
/// `2.5 KB`, and `12 MB`.
pub fn format_bytes(bytes: u64) -> String {
    let mut power = 0;
    let mut unit: u64 = 1;
    while power + 1 < SUFFIXES.len() && bytes / unit >= 1000 {
        unit *= 1000;
        power += 1;
    }
    format!("{} {}", format_bytes_unit(bytes, unit), SUFFIXES[power])
}

/// Format a size as a number of `unit` bytes, without naming the unit.
///
/// It's rounded to a whole number, or to one decimal if that's under 10
/// and the unit isn't bytes.
pub fn format_bytes_unit(bytes: u64, unit: u64) -> String {
    let rounded = if bytes < 10 {
        bytes as f64
    } else {
        (bytes as f64 / unit as f64 * 10.0 + 0.5).floor() / 10.0
    };
    if rounded < 10.0 && unit > 1 {
        format!("{rounded:.1}")
    } else {
        format!("{rounded:.0}")
    }
}

/// `done` as a whole percentage of `total`, rounded down, as a progress
/// meter shows it. Nothing out of nothing is 100.
pub fn percent(done: u64, total: u64) -> u32 {
    (u128::from(done) * 100)
        .checked_div(u128::from(total))
        .map_or(100, |percent| percent as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases of upstream's `TestParseBytes`.
    #[test]
    fn parse_bytes_reads_both_kinds_of_unit() {
        let binary = ["kib", "mib", "gib", "tib", "pib"];
        let decimal = ["kb", "mb", "gb", "tb", "pb"];
        assert_eq!(parse_bytes(""), Ok(0));
        assert_eq!(parse_bytes("10"), Ok(10));
        for unit in ["b", "B", " b", " B"] {
            assert_eq!(parse_bytes(&format!("10{unit}")), Ok(10), "{unit:?}");
        }
        for (power, (binary, decimal)) in binary.iter().zip(decimal).enumerate() {
            let power = power as u32 + 1;
            for space in ["", " "] {
                for unit in [binary.to_string(), binary.to_uppercase()] {
                    let size = format!("20{space}{unit}");
                    assert_eq!(parse_bytes(&size), Ok(20 * 1024u64.pow(power)), "{size}");
                }
                for unit in [decimal.to_string(), decimal.to_uppercase()] {
                    let size = format!("20{space}{unit}");
                    assert_eq!(parse_bytes(&size), Ok(20 * 1000u64.pow(power)), "{size}");
                }
            }
        }
    }

    #[test]
    fn parse_bytes_reads_fractions_and_commas() {
        assert_eq!(parse_bytes("1.5mb"), Ok(1_500_000));
        assert_eq!(parse_bytes("2.45kib"), Ok(2508));
        assert_eq!(parse_bytes("1,000"), Ok(1000));
        assert_eq!(parse_bytes("1,000.5kb"), Ok(1_000_500));
        assert_eq!(parse_bytes("kb"), Ok(0));
    }

    #[test]
    fn parse_bytes_rejects_what_upstream_rejects() {
        let message = |size| parse_bytes(size).unwrap_err().to_string();
        assert_eq!(message("1k"), "unknown unit: \"k\"");
        assert_eq!(message("1 M"), "unknown unit: \"m\"");
        assert_eq!(message("nonsense"), "unknown unit: \"nonsense\"");
        assert_eq!(message("-1"), "unknown unit: \"-1\"");
        assert_eq!(
            parse_byte_unit("imag"),
            Err(ParseBytesError::Unit("imag".into()))
        );
        assert_eq!(
            message("1.5.3mb"),
            "strconv.ParseFloat: parsing \"1.5.3\": invalid syntax"
        );
        assert_eq!(
            parse_bytes("99999999999999999999pb"),
            Err(ParseBytesError::TooLarge)
        );
    }

    /// The cases of upstream's `TestFormatBytes`.
    #[test]
    fn format_bytes_uses_powers_of_1000() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1), "1 B");
        assert_eq!(format_bytes(999), "999 B");
        for (power, suffix) in SUFFIXES.iter().enumerate().skip(1) {
            let unit = 1000u64.pow(power as u32);
            assert_eq!(format_bytes(unit), format!("1.0 {suffix}"));
            assert_eq!(format_bytes(unit * 149 / 100), format!("1.5 {suffix}"));
            assert_eq!(format_bytes(unit * 151 / 100), format!("1.5 {suffix}"));
            assert_eq!(format_bytes(unit * 13 / 10), format!("1.3 {suffix}"));
        }
        assert_eq!(format_bytes(12_345), "12 KB");
        assert_eq!(format_bytes(999_999), "1000 KB");
        assert_eq!(format_bytes(u64::MAX), "18447 PB");
    }

    /// The cases of upstream's `TestFormatBytesUnit`, and what
    /// `migrate info --unit` shows for some sizes.
    #[test]
    fn format_bytes_unit_rounds_like_upstream() {
        assert_eq!(format_bytes_unit(1_500_000, 1000), "1500");
        assert_eq!(format_bytes_unit(1_500_000, 1024), "1465");
        assert_eq!(format_bytes_unit(12_345, 1000), "12");
        assert_eq!(format_bytes_unit(2500, 1000), "2.5");
        assert_eq!(format_bytes_unit(2500, 1024), "2.4");
        assert_eq!(format_bytes_unit(999, 1000), "1.0");
        assert_eq!(format_bytes_unit(999, 1), "999");
        // Under ten bytes, upstream shows the bytes whatever the unit.
        assert_eq!(format_bytes_unit(5, 1000), "5.0");
        assert_eq!(format_bytes_unit(5, 1), "5");
    }
}
