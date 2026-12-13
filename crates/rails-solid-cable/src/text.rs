//! UTF-8 byte-boundary clipping and PostgreSQL NUL-byte sanitization helpers.
//!
//! Two recurring traps at the Ruby / Rust / PostgreSQL boundary:
//! - Naive byte slicing (`&s[..n]` in Rust panics; `byteslice` in Ruby or `cut -c` under
//!   `LANG=C` splits multi-byte UTF-8 letters into invalid UTF-8).
//! - Rust `String` and Ruby `String` both accept `\0` (`\u0000` in JSON) as valid UTF-8,
//!   but PostgreSQL `text` and `jsonb` reject `0x00` and roll back the entire transaction.

use std::borrow::Cow;

/// Return the longest valid UTF-8 prefix of `input` whose length in bytes is `<= max_bytes`.
pub fn clip_utf8(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    &input[..input.floor_char_boundary(max_bytes)]
}

/// Remove NUL (`\0`) bytes before writing untrusted UTF-8 strings into PostgreSQL `text`/`jsonb`.
/// Returns a borrowed slice when no NUL byte is present (zero allocation on the common path).
pub fn strip_pg_nul(input: &str) -> Cow<'_, str> {
    if input.as_bytes().contains(&0) {
        Cow::Owned(input.replace('\0', ""))
    } else {
        Cow::Borrowed(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_utf8_never_splits_multibyte_characters() {
        // Two shifted runs of 2-byte Cyrillic letters so every even/odd limit hits inside a char
        // in one of the runs (catches byte-level cuts like `cut -c` under LANG=C).
        let even = "а".repeat(200);
        let odd = format!("x{}", "а".repeat(200));
        for limit in [0, 1, 2, 3, 299, 300, 301] {
            for sample in [&even, &odd] {
                let clipped = clip_utf8(sample, limit);
                assert!(clipped.len() <= limit);
                assert!(sample.starts_with(clipped));
                // Next character, if any, would exceed `limit`.
                if let Some(next_ch) = sample[clipped.len()..].chars().next() {
                    assert!(clipped.len() + next_ch.len_utf8() > limit);
                }
            }
        }
        // 3-byte CJK and 4-byte emoji boundaries.
        assert_eq!(clip_utf8("雪雪", 2), "");
        assert_eq!(clip_utf8("雪雪", 3), "雪");
        assert_eq!(clip_utf8("雪雪", 5), "雪");
        assert_eq!(clip_utf8("🦀ok", 3), "");
        assert_eq!(clip_utf8("🦀ok", 4), "🦀");
    }

    #[test]
    fn strip_pg_nul_borrows_clean_text_and_strips_embedded_nuls() {
        assert!(matches!(
            strip_pg_nul("clean 雪"),
            Cow::Borrowed("clean 雪")
        ));
        assert_eq!(strip_pg_nul("a\0b\0雪").as_ref(), "ab雪");
    }
}
