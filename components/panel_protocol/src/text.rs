//! String truncation for the wire (ADR-023 §8).

use heapless::String;

const ELLIPSIS: char = '…';

/// Fit `text` into `N` bytes. Control characters become spaces. Text that fits is kept
/// verbatim; otherwise it is cut at a char boundary to `N - 3` bytes and "…" (3 bytes in
/// UTF-8) is appended. When `N < 3` the ellipsis cannot fit, so the text is only cut.
pub fn truncated<const N: usize>(text: &str) -> String<N> {
    let clean = |c: char| if c.is_control() { ' ' } else { c };
    let mut out = String::new();

    let total: usize = text.chars().map(|c| clean(c).len_utf8()).sum();
    if total <= N {
        for c in text.chars() {
            let _ = out.push(clean(c));
        }
        return out;
    }

    let budget = if N >= ELLIPSIS.len_utf8() {
        N - ELLIPSIS.len_utf8()
    } else {
        N
    };
    let mut used = 0;
    for c in text.chars().map(clean) {
        if used + c.len_utf8() > budget {
            break;
        }
        let _ = out.push(c);
        used += c.len_utf8();
    }
    if N >= ELLIPSIS.len_utf8() {
        let _ = out.push(ELLIPSIS);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_that_fits_exactly_is_verbatim() {
        assert_eq!(truncated::<8>("12345678").as_str(), "12345678");
    }

    #[test]
    fn one_byte_over_is_cut_with_an_ellipsis() {
        let out = truncated::<8>("123456789");
        assert_eq!(out.as_str(), "12345…");
        assert_eq!(out.len(), 8);
    }

    #[test]
    fn the_cut_falls_on_a_char_boundary() {
        // budget is 5 bytes: "abcd" is 4, the two-byte "é" would make 6.
        let out = truncated::<8>("abcdéfghij");
        assert_eq!(out.as_str(), "abcd…");
    }

    #[test]
    fn a_multibyte_char_that_fits_the_budget_is_kept() {
        // budget is 5 bytes: "abc" + "é" is exactly 5.
        assert_eq!(truncated::<8>("abcdéfghij").len(), 7);
        assert_eq!(truncated::<8>("abcéfghij").as_str(), "abcé…");
    }

    #[test]
    fn multibyte_text_that_fits_is_verbatim() {
        assert_eq!(truncated::<5>("aéé").as_str(), "aéé");
    }

    #[test]
    fn control_characters_become_spaces() {
        assert_eq!(truncated::<16>("a\tb\nc\0d").as_str(), "a b c d");
        // A two-byte C1 control shrinks to one byte and so can make text fit.
        assert_eq!(truncated::<3>("a\u{85}b").as_str(), "a b");
    }

    #[test]
    fn control_characters_are_replaced_in_truncated_text_too() {
        assert_eq!(truncated::<8>("a\nb\nc\nd\ne\nf").as_str(), "a b c…");
    }

    #[test]
    fn a_capacity_too_small_for_the_ellipsis_only_cuts() {
        assert_eq!(truncated::<2>("abcdef").as_str(), "ab");
        assert_eq!(truncated::<0>("abc").as_str(), "");
    }

    #[test]
    fn empty_text_stays_empty() {
        assert_eq!(truncated::<4>("").as_str(), "");
    }
}
