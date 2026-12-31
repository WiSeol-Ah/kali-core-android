//! Output-tail capping. Keeps the newest bytes and cuts on a char boundary so
//! the stored tail is always valid UTF-8.
//!
//! Author: WeSeol-Ah

pub const MAX_TAIL_BYTES: usize = 256 * 1024;

/// Returns the trailing `cap` bytes of `input` plus whether anything was cut.
pub fn cap(input: &str, limit: usize) -> (String, bool) {
    if input.len() <= limit {
        return (input.to_string(), false);
    }
    let mut start = input.len() - limit;
    while start < input.len() && !input.is_char_boundary(start) {
        start += 1;
    }
    (input[start..].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_input_untouched() {
        let (out, cut) = cap("abc", 16);
        assert_eq!(out, "abc");
        assert!(!cut);
    }

    #[test]
    fn keeps_the_end() {
        let (out, cut) = cap("0123456789", 4);
        assert_eq!(out, "6789");
        assert!(cut);
    }

    #[test]
    fn boundary_stays_valid_utf8() {
        // 2-byte chars; limit 5 lands mid-character.
        let (out, cut) = cap("ééééé", 5);
        assert!(cut);
        assert!(out.chars().all(|c| c == 'é'));
        assert!(out.len() <= 5);
    }

    #[test]
    fn zero_limit_returns_empty() {
        let (out, cut) = cap("abc", 0);
        assert_eq!(out, "");
        assert!(cut);
    }

    #[test]
    fn default_cap_is_256k() {
        assert_eq!(MAX_TAIL_BYTES, 262_144);
    }
}
