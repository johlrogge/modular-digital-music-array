//! Small pieces of wording more than one view says.

/// A count and its noun: `1 take`, `0 takes`.
pub(crate) fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}
