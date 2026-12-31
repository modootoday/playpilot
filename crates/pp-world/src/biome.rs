//! Checked game-independent shaping of ordered biome scores.

/// Squares and normalizes a fixed-size ordered array of nonnegative finite
/// scores. Uses the caller's minimum accepted **squared** total, with a
/// strict `total > min_total` cutoff.
///
/// Accepted values are approximately a partition of unity in f64. No
/// reordering, reciprocal multiplication, scaling, or allocation is used;
/// the exact ordered multiply, accumulate and divide operations are exposed
/// to deterministic terrain consumers. Equal input scores stay equal.
///
/// Returns `None` for an empty array, negative/nonfinite score or threshold,
/// overflow of a square or sum, or a total <= threshold (including zero
/// and underflow to zero). Signed zero is accepted as nonnegative. A caller
/// owns its invalid/degenerate fallback policy rather than receiving a
/// partially normalized vector. This is distinct from the fixed four-lane
/// linear f32 heightmap biome API.
#[inline]
pub fn normalize_squared_weights<const N: usize>(
    raw: [f64; N],
    min_total: f64,
) -> Option<[f64; N]> {
    if N == 0 || !min_total.is_finite() || min_total < 0.0 {
        return None;
    }
    let mut shaped = [0.0_f64; N];
    let mut sum = 0.0_f64;
    for (slot, &v) in shaped.iter_mut().zip(raw.iter()) {
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        let s = v * v;
        if !s.is_finite() {
            return None;
        }
        *slot = s;
        sum += s;
    }
    if !sum.is_finite() || sum <= min_total {
        return None;
    }
    for slot in &mut shaped {
        *slot /= sum;
    }
    Some(shaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_empty_or_degenerate_totals() {
        assert_eq!(normalize_squared_weights([], 0.0), None);
        assert_eq!(normalize_squared_weights([0.0, -0.0], 0.0), None);
        assert_eq!(normalize_squared_weights([f64::MIN_POSITIVE], 0.0), None);
        assert_eq!(normalize_squared_weights([1e-7, 0.0], 1e-12), None);
        assert_eq!(normalize_squared_weights([1.0, 2.0], 5.0), None);
        assert_eq!(normalize_squared_weights([1.0, 2.0], 5.00001), None);
        assert!(normalize_squared_weights([1.0, 2.0], 4.99999).is_some());
        assert_eq!(normalize_squared_weights([f64::NAN, 1.0], 0.0), None);
        assert_eq!(normalize_squared_weights([f64::INFINITY, 1.0], 0.0), None);
        assert_eq!(normalize_squared_weights([1.0, -0.01], 0.0), None);
        assert_eq!(normalize_squared_weights([f64::MAX, 1.0], 0.0), None);
        assert_eq!(normalize_squared_weights([1e154, 1e154], 0.0), None);
        for min in [-1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(normalize_squared_weights([1.0], min), None);
        }
        assert_eq!(
            normalize_squared_weights([1.0, -0.0], -0.0),
            Some([1.0, 0.0])
        );
        assert_eq!(normalize_squared_weights([0.125], 0.0), Some([1.0]));
    }

    #[test]
    fn ordered_weights_match_independent_profiles() {
        const EXPECTED: [f64; 3] = [1.0 / 9.0, 4.0 / 9.0, 4.0 / 9.0];
        assert_eq!(
            normalize_squared_weights([1.0, 2.0, 2.0], 0.0),
            Some(EXPECTED)
        );
        assert_eq!(
            normalize_squared_weights([4.0, 8.0, 8.0], 0.0),
            Some(EXPECTED)
        );
        // Independent arbitrary external five-palette terrain: three
        // analytic ramps, a dry-region floor and a fixed wet-region score.
        let mut count = 0usize;
        let mut max_sum_error = 0.0f64;
        let mut max_scale_error = 0.0f64;
        for i in 0..=1000 {
            let t = f64::from(i) / 1000.0;
            let raw = [1.0 - t, t, 1.0 - (2.0 * t - 1.0).abs(), 0.09, 0.21];
            let Some(w) = normalize_squared_weights(raw, 0.0) else {
                panic!("positive profile")
            };
            let norm = raw.iter().fold(0.0_f64, |h, v| h.hypot(*v));
            let reference = raw.map(|v| (v / norm).powi(2));
            for (got, expected) in w.into_iter().zip(reference) {
                assert!((0.0..=1.0).contains(&got));
                assert!((got - expected).abs() < 1e-14);
            }
            let error = (w.into_iter().sum::<f64>() - 1.0).abs();
            max_sum_error = max_sum_error.max(error);
            let Some(scaled) = normalize_squared_weights(raw.map(|v| v * 3.7), 0.0) else {
                panic!("positive scale")
            };
            for (a, b) in w.into_iter().zip(scaled) {
                max_scale_error = max_scale_error.max((a - b).abs());
            }
            assert_eq!(w[0].partial_cmp(&w[1]), raw[0].partial_cmp(&raw[1]));
            count += 1;
        }
        assert!(max_sum_error < 1e-14 && max_scale_error < 1e-14);
        let mixed = [0.125, 0.5, 2.0, 4.0, 0.0, 2.0, 0.25];
        let Some(w) = normalize_squared_weights(mixed, 0.0) else {
            panic!("finite seven-profile")
        };
        assert_eq!(w[2], w[5]);
        assert_eq!(w[4], 0.0);
        assert!((w.into_iter().sum::<f64>() - 1.0).abs() < 1e-14);
        println!(
            "generic biome profile samples={count}, max partition error={max_sum_error:e}, max positive-scale error={max_scale_error:e}"
        );
    }
}
