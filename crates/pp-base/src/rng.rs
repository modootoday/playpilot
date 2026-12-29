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
}
