//! Char-boundary-safe string helpers.
//!
//! Byte-index slicing on `&str` panics when the index lands inside a
//! multi-byte UTF-8 char. Crawl content is arbitrary text (accents, CJK),
//! so every truncation of page-derived strings must round the index down
//! to a char boundary. Found the hard way via peptidewiki.net (2026-12-05):
//! `&lower[..300]` panicked inside 'ó' at a byte boundary.

/// Prefix of `s` that is at most `max` bytes AND ends on a char boundary.
pub fn safe_prefix(s: &str, max: usize) -> &str {
    let mut cut = max.min(s.len());
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

#[cfg(test)]
mod tests {
    use super::safe_prefix;

    #[test]
    fn truncates_ascii_exactly() {
        assert_eq!(safe_prefix("abcdef", 3), "abc");
    }

    #[test]
    fn multibyte_char_at_boundary_does_not_panic() {
        // 'ó' occupies bytes 0..2; cutting at 1 must fall back to empty.
        assert_eq!(safe_prefix("óx", 1), "");
        assert_eq!(safe_prefix("óx", 2), "ó");
    }

    #[test]
    fn max_beyond_len_returns_whole() {
        assert_eq!(safe_prefix("áb", 100), "áb");
    }

    #[test]
    fn cjk_content_does_not_panic() {
        let s = "日本語テスト".repeat(50);
        let _ = safe_prefix(&s, 300);
    }
}
