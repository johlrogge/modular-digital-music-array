//! What a purge freed, in words.

use recordings_protocol::PurgeTotals;

use crate::text::plural;

/// What a purge freed, as the node counted it: "freed 1.4 GB: 2 takes; 1 kept because other
/// recordings use them".
pub fn freed_text(totals: &PurgeTotals) -> String {
    let kept = match totals.takes_kept_shared {
        0 => String::new(),
        n => format!("; {n} kept because other recordings use them"),
    };
    format!(
        "freed {}: {}{kept}",
        totals.freed,
        plural(totals.takes_deleted, "take")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage_primitives::ByteSize;

    #[test]
    fn freed_text_says_the_bytes_the_takes_and_the_takes_kept() {
        let totals = PurgeTotals {
            freed: ByteSize::new(1_400_000_000),
            takes_deleted: 2,
            takes_kept_shared: 1,
        };
        assert_eq!(
            freed_text(&totals),
            "freed 1.4 GB: 2 takes; 1 kept because other recordings use them"
        );
    }

    #[test]
    fn freed_text_leaves_out_what_was_not_kept_and_counts_one_take() {
        let totals = PurgeTotals {
            freed: ByteSize::new(50_000_000),
            takes_deleted: 1,
            takes_kept_shared: 0,
        };
        assert_eq!(freed_text(&totals), "freed 50 MB: 1 take");
    }
}
