//! Small pieces of wording more than one view says.

/// A count and its noun: `1 take`, `0 takes`.
pub fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

#[cfg(test)]
mod tests {
    use super::plural;

    #[test]
    fn exactly_one_is_singular() {
        assert_eq!(plural(1, "take"), "1 take");
    }

    #[test]
    fn zero_and_many_are_plural() {
        assert_eq!(plural(0, "take"), "0 takes");
        assert_eq!(plural(2, "take"), "2 takes");
        assert_eq!(plural(11, "recording"), "11 recordings");
    }
}
