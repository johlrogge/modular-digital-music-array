//! Content tags: a short hash of bytes, used as a cache-busting URL segment.

pub const FNV_OFFSET: u32 = 0x811c_9dc5;

/// Fold `bytes` into a 32-bit FNV-1a state.
pub fn fnv1a(mut hash: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// 8-hex hash of every entry's path, length and body, so renames and moved bytes change the tag too.
pub fn tag_of<'a>(entries: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut hash = FNV_OFFSET;
    for (path, body) in entries {
        hash = fnv1a(hash, path.as_bytes());
        hash = fnv1a(hash, &(body.len() as u64).to_le_bytes());
        hash = fnv1a(hash, body);
    }
    format!("{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_matches_reference_vectors() {
        assert_eq!(fnv1a(FNV_OFFSET, b""), 0x811c_9dc5);
        assert_eq!(fnv1a(FNV_OFFSET, b"a"), 0xe40c_292c);
        assert_eq!(fnv1a(FNV_OFFSET, b"foobar"), 0xbf9c_f968);
        assert_eq!(fnv1a(fnv1a(FNV_OFFSET, b"foo"), b"bar"), 0xbf9c_f968);
    }

    #[test]
    fn tag_depends_on_names_and_on_where_bytes_sit() {
        let tag =
            |entries: &[(&str, &str)]| tag_of(entries.iter().map(|(p, b)| (*p, b.as_bytes())));
        assert_eq!(tag(&[("a.js", "x")]), tag(&[("a.js", "x")]));
        assert_ne!(tag(&[("a.js", "x")]), tag(&[("a.js", "y")]));
        assert_ne!(tag(&[("a.js", "x")]), tag(&[("b.js", "x")]));
        assert_ne!(
            tag(&[("a.js", "xy"), ("b.js", "")]),
            tag(&[("a.js", "x"), ("b.js", "y")])
        );
        assert_eq!(tag(&[]).len(), 8);
    }
}
