//! Whether to print trace lines.
//!
//! Every crate asks here, so that a value means the same everywhere.

/// Whether `GIT_TRACE` asks for trace lines.
pub fn enabled() -> bool {
    flag("GIT_TRACE")
}

/// Whether the environment variable `name` turns something on, as
/// `GIT_TRACE` and `GIT_CURL_VERBOSE` do.
///
/// Any value does except empty, `0`, `false`, `no`, or `off`, ignoring
/// case and surrounding whitespace.
pub fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| is_on(&value.to_string_lossy()))
}

fn is_on(value: &str) -> bool {
    let value = value.trim().to_lowercase();
    !matches!(value.as_str(), "" | "0" | "false" | "no" | "off")
}

#[cfg(test)]
mod tests {
    use super::is_on;

    #[test]
    fn off_values_are_off_in_any_case() {
        for value in ["", " ", "0", "false", "FALSE", "no", "Off", " off "] {
            assert!(!is_on(value), "{value:?}");
        }
    }

    #[test]
    fn anything_else_is_on() {
        for value in ["1", "2", "true", "yes", "/tmp/trace.log"] {
            assert!(is_on(value), "{value:?}");
        }
    }
}
