//! Deterministic seeded PRNG (SplitMix64 seeding + Xoshiro256** generator).

use crate::error::{EngineError, EngineResult};

/// Serializable state snapshot of a [`SeededRng`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RngSnapshot {
    state: [u64; 4],
}

impl RngSnapshot {
    /// Returns the raw Xoshiro256** state words.
    #[inline]
    pub const fn state(&self) -> [u64; 4] {
        self.state
    }

    /// Reconstructs a snapshot from raw state words, rejecting the invalid all-zero state.
    #[inline]
    pub fn from_state(state: [u64; 4]) -> EngineResult<Self> {
        if state == [0; 4] {
            return Err(EngineError::InvalidArgument(
                "RNG state cannot be all zeros".to_owned(),
            ));
        }
        Ok(Self { state })
    }

    /// Serializes the snapshot state as 32 deterministic little-endian bytes.
    #[inline]
    pub const fn to_le_bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        let mut i = 0;
        while i < 4 {
            let b = self.state[i].to_le_bytes();
            let base = i * 8;
            out[base] = b[0];
            out[base + 1] = b[1];
            out[base + 2] = b[2];
            out[base + 3] = b[3];
            out[base + 4] = b[4];
            out[base + 5] = b[5];
            out[base + 6] = b[6];
            out[base + 7] = b[7];
            i += 1;
        }
        out
    }

    /// Deserializes a snapshot from 32 little-endian bytes, rejecting all-zero state.
    pub fn from_le_bytes(bytes: [u8; 32]) -> EngineResult<Self> {
        let mut state = [0u64; 4];
        for (i, word) in state.iter_mut().enumerate() {
            let start = i * 8;
            let chunk: [u8; 8] = bytes[start..start + 8]
                .try_into()
                .map_err(|_| EngineError::InvalidArgument("invalid RNG byte slice".to_owned()))?;
            *word = u64::from_le_bytes(chunk);
        }
        Self::from_state(state)
    }

    /// Computes a deterministic 64-bit FNV-1a digest over this snapshot state.
    #[inline]
    pub fn digest(&self) -> u64 {
        crate::hash::fnv1a_64(&self.to_le_bytes())
    }
}

/// Deterministic pseudorandom number generator with snapshot and restore support.
///
/// Suitable for reproducible simulations, replay streams, and lockstep networking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeededRng {
    state: [u64; 4],
}

impl SeededRng {
    /// Creates a new generator seeded via SplitMix64 expansion.
    pub fn new(seed: u64) -> Self {
        let mut sm = seed;
        let mut state = [0u64; 4];
        for word in &mut state {
            *word = splitmix64(&mut sm);
        }
        if state == [0; 4] {
            state[0] = 1;
        }
        Self { state }
    }

    /// Generates the next uniformly distributed 64-bit integer.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let result = self.state[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.state[1] << 17;

        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);

        result
    }

    /// Generates the next uniformly distributed 32-bit integer using the upper bits.
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Generates a uniform `f32` in the half-open interval `[0.0, 1.0)`.
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        const SCALE: f32 = 1.0 / ((1u32 << 24) as f32);
        ((self.next_u64() >> 40) as f32) * SCALE
    }

    /// Generates a uniform `f64` in the half-open interval `[0.0, 1.0)`.
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * SCALE
    }

    /// Generates an unbiased uniform `u64` in `[0, upper_exclusive)`.
    ///
    /// Returns [`EngineError::InvalidArgument`] when `upper_exclusive == 0`.
    pub fn gen_range_u64(&mut self, upper_exclusive: u64) -> EngineResult<u64> {
        if upper_exclusive == 0 {
            return Err(EngineError::InvalidArgument(
                "range upper bound must be greater than zero".to_owned(),
            ));
        }
        let threshold = upper_exclusive.wrapping_neg() % upper_exclusive;
        loop {
            let value = self.next_u64();
            if value >= threshold {
                return Ok(value % upper_exclusive);
            }
        }
    }

    /// Captures the exact internal generator state for replay or rollback.
    #[inline]
    pub const fn snapshot(&self) -> RngSnapshot {
        RngSnapshot { state: self.state }
    }

    /// Restores the generator to a previously captured [`RngSnapshot`].
    #[inline]
    pub fn restore(&mut self, snapshot: RngSnapshot) {
        self.state = snapshot.state;
    }

    /// Advances the generator state by $2^{128}$ steps using the canonical Xoshiro256**
    /// jump polynomial, yielding a non-overlapping sub-stream for parallel simulation.
    pub fn jump(&mut self) {
        const JUMP: [u64; 4] = [
            0x180e_c6d3_3cfd_0aba,
            0xd5a6_1266_f0c9_392c,
            0xa958_2618_e03f_c9aa,
            0x39ab_dc45_29b1_661c,
        ];
        let mut s = [0u64; 4];
        for jump_word in JUMP {
            for bit in 0..64u32 {
                if (jump_word & (1u64 << bit)) != 0 {
                    s[0] ^= self.state[0];
                    s[1] ^= self.state[1];
                    s[2] ^= self.state[2];
                    s[3] ^= self.state[3];
                }
                let _ = self.next_u64();
            }
        }
        self.state = s;
    }

    /// Forks a deterministic child stream starting at the current position and jumps
    /// `self` ahead by $2^{128}$ steps so parent and child never overlap.
    pub fn fork_stream(&mut self) -> Self {
        let child = self.clone();
        self.jump();
        child
    }

    /// Generates an unbiased boolean using the highest-entropy bit.
    #[inline]
    pub fn next_bool(&mut self) -> bool {
        (self.next_u64() >> 63) != 0
    }

    /// Generates a uniform `f32` in `[min, max)`.
    ///
    /// Returns [`EngineError::InvalidArgument`] unless both bounds are finite and `min < max`.
    pub fn gen_range_f32(&mut self, min: f32, max: f32) -> EngineResult<f32> {
        if !min.is_finite() || !max.is_finite() || min >= max {
            return Err(EngineError::InvalidArgument(
                "f32 range bounds must be finite with min < max".to_owned(),
            ));
        }
        Ok(min + (max - min) * self.next_f32())
    }

    /// Generates a uniform `f64` in `[min, max)`.
    ///
    /// Returns [`EngineError::InvalidArgument`] unless both bounds are finite and `min < max`.
    pub fn gen_range_f64(&mut self, min: f64, max: f64) -> EngineResult<f64> {
        if !min.is_finite() || !max.is_finite() || min >= max {
            return Err(EngineError::InvalidArgument(
                "f64 range bounds must be finite with min < max".to_owned(),
            ));
        }
        Ok(min + (max - min) * self.next_f64())
    }

    /// Deterministically shuffles `slice` in place using Fisher-Yates.
    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        let len = slice.len();
        if len <= 1 {
            return;
        }
        for i in (1..len).rev() {
            if let Ok(j) = self.gen_range_u64((i + 1) as u64) {
                slice.swap(i, j as usize);
            }
        }
    }
}

#[inline]
const fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn zero_range_and_zero_snapshot_return_errors() {
        let mut rng = SeededRng::new(1);
        assert!(matches!(
            rng.gen_range_u64(0),
            Err(EngineError::InvalidArgument(_))
        ));
        assert!(matches!(
            RngSnapshot::from_state([0; 4]),
            Err(EngineError::InvalidArgument(_))
        ));
    }

    #[test]
    fn same_seed_produces_identical_sequence_and_different_seeds_diverge() {
        let mut a = SeededRng::new(0x1234_5678_9abc_def0);
        let mut b = SeededRng::new(0x1234_5678_9abc_def0);
        let mut c = SeededRng::new(0x1234_5678_9abc_def1);
        for _ in 0..128 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let seq_a: Vec<u64> = (0..8).map(|_| a.next_u64()).collect();
        let seq_c: Vec<u64> = (0..8).map(|_| c.next_u64()).collect();
        assert_ne!(seq_a, seq_c);
    }

    #[test]
    fn float_outputs_stay_within_unit_half_open_interval() {
        let mut rng = SeededRng::new(42);
        for _ in 0..10_000 {
            let f = rng.next_f32();
            let d = rng.next_f64();
            assert!((0.0..1.0).contains(&f));
            assert!((0.0..1.0).contains(&d));
        }
    }

    proptest! {
        #[test]
        fn snapshot_restore_is_bit_identical(seed in any::<u64>(), warmup in 0usize..64, steps in 1usize..64) {
            let mut rng = SeededRng::new(seed);
            for _ in 0..warmup {
                let _ = rng.next_u64();
            }
            let snap = rng.snapshot();
            let first: Vec<u64> = (0..steps).map(|_| rng.next_u64()).collect();

            rng.restore(snap);
            let second: Vec<u64> = (0..steps).map(|_| rng.next_u64()).collect();
            prop_assert_eq!(&first, &second);

            let restored_snap = RngSnapshot::from_state(snap.state()).unwrap();
            let mut other = SeededRng::new(0);
            other.restore(restored_snap);
            let third: Vec<u64> = (0..steps).map(|_| other.next_u64()).collect();
            prop_assert_eq!(&second, &third);
        }

        #[test]
        fn gen_range_u64_stays_in_bounds(seed in any::<u64>(), upper in 1u64..=10_000) {
            let mut rng = SeededRng::new(seed);
            for _ in 0..32 {
                let v = rng.gen_range_u64(upper).unwrap();
                prop_assert!(v < upper);
            }
        }
    }

    #[test]
    fn snapshot_le_bytes_and_digest_round_trip() {
        let mut rng = SeededRng::new(0xfeed_face_cafe_babe);
        let _ = rng.next_u64();
        let snap = rng.snapshot();
        let bytes = snap.to_le_bytes();
        let decoded = RngSnapshot::from_le_bytes(bytes).unwrap();
        assert_eq!(snap, decoded);
        assert_eq!(snap.digest(), decoded.digest());
        assert!(matches!(
            RngSnapshot::from_le_bytes([0u8; 32]),
            Err(EngineError::InvalidArgument(_))
        ));
    }

    #[test]
    fn fork_stream_is_deterministic_and_diverges_from_parent() {
        let mut p1 = SeededRng::new(777);
        let mut c1 = p1.fork_stream();
        let mut p2 = SeededRng::new(777);
        let mut c2 = p2.fork_stream();

        let p1_seq: Vec<u64> = (0..16).map(|_| p1.next_u64()).collect();
        let c1_seq: Vec<u64> = (0..16).map(|_| c1.next_u64()).collect();
        let p2_seq: Vec<u64> = (0..16).map(|_| p2.next_u64()).collect();
        let c2_seq: Vec<u64> = (0..16).map(|_| c2.next_u64()).collect();

        assert_eq!(p1_seq, p2_seq);
        assert_eq!(c1_seq, c2_seq);
        assert_ne!(p1_seq, c1_seq);
        // Child starts at the original parent state before jump.
        let mut baseline = SeededRng::new(777);
        let base_seq: Vec<u64> = (0..16).map(|_| baseline.next_u64()).collect();
        assert_eq!(c1_seq, base_seq);
    }

    #[test]
    fn range_floats_bool_and_shuffle_are_valid_and_deterministic() {
        let mut rng_a = SeededRng::new(12345);
        let mut rng_b = SeededRng::new(12345);
        assert!(matches!(
            rng_a.gen_range_f32(5.0, 5.0),
            Err(EngineError::InvalidArgument(_))
        ));
        assert!(matches!(
            rng_a.gen_range_f32(f32::NAN, 1.0),
            Err(EngineError::InvalidArgument(_))
        ));
        assert!(matches!(
            rng_a.gen_range_f64(2.0, -1.0),
            Err(EngineError::InvalidArgument(_))
        ));
        assert!(matches!(
            rng_a.gen_range_f64(0.0, f64::INFINITY),
            Err(EngineError::InvalidArgument(_))
        ));

        for _ in 0..256 {
            let f = rng_a.gen_range_f32(-3.0, 7.0).unwrap();
            let d = rng_a.gen_range_f64(10.0, 20.0).unwrap();
            let _ = rng_a.next_bool();
            assert!((-3.0..7.0).contains(&f));
            assert!((10.0..20.0).contains(&d));
            let _ = rng_b.gen_range_f32(-3.0, 7.0).unwrap();
            let _ = rng_b.gen_range_f64(10.0, 20.0).unwrap();
            let _ = rng_b.next_bool();
        }

        let mut items_a: Vec<u32> = (0..64).collect();
        let mut items_b: Vec<u32> = (0..64).collect();
        rng_a.shuffle(&mut items_a);
        rng_b.shuffle(&mut items_b);
        assert_eq!(items_a, items_b);
        let original: Vec<u32> = (0..64).collect();
        assert_ne!(items_a, original);
        items_a.sort_unstable();
        assert_eq!(items_a, original);
    }
}
