//! Canonical non-cryptographic FNV-1a hashing primitives shared across PlayPilot crates.

/// Offset basis for 32-bit FNV-1a.
pub const FNV1A_32_OFFSET_BASIS: u32 = 0x811c_9dc5;
/// Prime multiplier for 32-bit FNV-1a.
pub const FNV1A_32_PRIME: u32 = 0x0100_0193;

/// Offset basis for 64-bit FNV-1a.
pub const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// Prime multiplier for 64-bit FNV-1a.
pub const FNV1A_64_PRIME: u64 = 0x0100_0000_01b3;

/// Computes the 32-bit FNV-1a hash of `bytes`.
#[inline]
pub const fn fnv1a_32(bytes: &[u8]) -> u32 {
    fnv1a_32_extend(FNV1A_32_OFFSET_BASIS, bytes)
}

/// Extends an existing 32-bit FNV-1a hash state with additional `bytes`.
#[inline]
pub const fn fnv1a_32_extend(mut hash: u32, bytes: &[u8]) -> u32 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(FNV1A_32_PRIME);
        i += 1;
    }
    hash
}

/// Computes the 64-bit FNV-1a hash of `bytes`.
#[inline]
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    fnv1a_64_extend(FNV1A_64_OFFSET_BASIS, bytes)
}

/// Extends an existing 64-bit FNV-1a hash state with additional `bytes`.
#[inline]
pub const fn fnv1a_64_extend(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
        i += 1;
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_32_matches_standard_test_vectors() {
        assert_eq!(fnv1a_32(b""), 0x811c_9dc5);
        assert_eq!(fnv1a_32(b"a"), 0xe40c_292c);
        assert_eq!(fnv1a_32(b"foobar"), 0xbf9c_f968);
    }

    #[test]
    fn fnv1a_64_matches_standard_test_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn streaming_extend_matches_single_pass_hash() {
        let full = b"playpilot-engine-kernel";
        let (a, b) = full.split_at(9);
        assert_eq!(fnv1a_32_extend(fnv1a_32(a), b), fnv1a_32(full));
        assert_eq!(fnv1a_64_extend(fnv1a_64(a), b), fnv1a_64(full));
    }
}
