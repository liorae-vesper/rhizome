//! Normalizes domain names and enforces shared length limits.

/// Trims leading and trailing characters through U+0020 to match JVM string trimming.
pub(crate) fn trim_name(name: &str) -> &str {
  name.trim_matches(|character| character <= '\u{20}')
}

/// Returns a trimmed name if it contains 1–100 UTF-16 code units.
pub(crate) fn bounded_name(name: &str) -> Option<String> {
  let name = trim_name(name);
  (!name.is_empty() && name.encode_utf16().count() <= 100)
    .then(|| name.to_owned())
}
