//! Allocation-free f64 scalar terrain composition.
//!
//! Inputs must be finite with representable intermediate arithmetic. These
//! low-level operations do not validate or sanitize invalid inputs: IEEE
//! arithmetic and the documented clamps may propagate nonfinite values or
//! select a clamped result. No global differentiability, arbitrary-magnitude
//! precision, or physical terrain model is implied by these local formulas.

/// Linear interpolation (or extrapolation) in caller-defined scalar units.
/// Preserves the ordered expression without a fused multiply-add.
#[inline]
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Clamped quintic transition from 0 at `e0` to 1 at `e1`.
/// Descending edges intentionally reverse the transition. A denominator
/// whose absolute magnitude is at most 1e-9 produces zero.
#[inline]
pub fn smootherstep_edges(e0: f64, e1: f64, x: f64) -> f64 {
    let denom = e1 - e0;
    let t = if denom.abs() > 1e-9 {
        ((x - e0) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Polynomial smooth minimum of two scalar fields. The normal smoothing
/// radius `k` uses the same units as the inputs; for ordinary `k >= 1e-6`
/// the blend is local to their difference. Only the denominator is floored
/// at 1e-6; the original `k` weights the correction. Zero or tiny radii
/// therefore are not an exact hard minimum in general. Negative radii
/// retain the arithmetic but are not a conventional smooth minimum.
#[inline]
pub fn smooth_min(a: f64, b: f64, k: f64) -> f64 {
    let h = (0.5 + 0.5 * (b - a) / k.max(1e-6)).clamp(0.0, 1.0);
    lerp(b, a, h) - k * h * (1.0 - h)
}

/// Sign-dual of smooth_min, with the same radius contract.
#[inline]
pub fn smooth_max(a: f64, b: f64, k: f64) -> f64 {
    -smooth_min(-a, -b, k)
}

/// Terrace a scalar height using a cubic within each step. Step size is
/// clamped to at least 1 in the input's units and sharpness to [0, 1].
/// The negative interval uses truncation-based fract and a separate
/// offset, preserving the signed arithmetic across zero and step edges.
#[inline]
pub fn smooth_terrace(h: f64, step: f64, sharpness: f64) -> f64 {
    let s = step.max(1.0);
    let q = h / s;
    let f = q.fract();
    let base = q - f;
    let smoothed = if f >= 0.0 {
        lerp(f, f * f * (3.0 - 2.0 * f), sharpness.clamp(0.0, 1.0))
    } else {
        let p = f + 1.0;
        lerp(p, p * p * (3.0 - 2.0 * p), sharpness.clamp(0.0, 1.0)) - 1.0
    };
    (base + smoothed) * s
}

#[cfg(test)]
mod tests {
    use super::*;

    // Original sample expressions, independent test-only bit reference.
    fn old_lerp(a: f64, b: f64, t: f64) -> f64 {
        a + (b - a) * t
    }
    fn old_quintic(e0: f64, e1: f64, x: f64) -> f64 {
        let denom = e1 - e0;
        let t = if denom.abs() > 1e-9 {
            ((x - e0) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }
    fn old_min(a: f64, b: f64, k: f64) -> f64 {
        let h = (0.5 + 0.5 * (b - a) / k.max(1e-6)).clamp(0.0, 1.0);
        old_lerp(b, a, h) - k * h * (1.0 - h)
    }
    fn old_max(a: f64, b: f64, k: f64) -> f64 {
        -old_min(-a, -b, k)
    }
    fn old_terrace(h: f64, step: f64, sharpness: f64) -> f64 {
        let s = step.max(1.0);
        let q = h / s;
        let f = q.fract();
        let base = q - f;
        let smoothed = if f >= 0.0 {
            old_lerp(f, f * f * (3.0 - 2.0 * f), sharpness.clamp(0.0, 1.0))
        } else {
            let p = f + 1.0;
            old_lerp(p, p * p * (3.0 - 2.0 * p), sharpness.clamp(0.0, 1.0)) - 1.0
        };
        (base + smoothed) * s
    }

    #[test]
    fn preserves_original_scalar_bits_at_boundaries_and_signed_zero() {
        let delta = 1e-9_f64;
        let tiny = f64::from_bits(delta.to_bits() - 1);
        let above = f64::from_bits(delta.to_bits() + 1);
        let values = [
            -1e12, -42.0, -3.1, -1.0, -above, -delta, -tiny, -0.0, 0.0, tiny, delta, above, 0.25,
            1.0, 2.7, 42.0, 1e12,
        ];
        let weights = [-1.0, -0.0, 0.0, 0.25, 0.5, 0.75, 1.0, 2.0];
        let radii = [-3.0, -0.0, 0.0, 0.5e-6, 1e-6, 2e-6, 6.0, 38.0];
        let mut count = 0usize;
        for a in values {
            for b in values {
                for t in weights {
                    assert_eq!(lerp(a, b, t).to_bits(), old_lerp(a, b, t).to_bits());
                    assert_eq!(
                        smooth_terrace(a, b, t).to_bits(),
                        old_terrace(a, b, t).to_bits()
                    );
                    count += 2;
                }
                for x in values {
                    assert_eq!(
                        smootherstep_edges(a, b, x).to_bits(),
                        old_quintic(a, b, x).to_bits()
                    );
                    count += 1;
                }
                for k in radii {
                    assert_eq!(smooth_min(a, b, k).to_bits(), old_min(a, b, k).to_bits());
                    assert_eq!(smooth_max(a, b, k).to_bits(), old_max(a, b, k).to_bits());
                    count += 2;
                }
            }
        }
        assert_eq!(smootherstep_edges(0.0, delta, delta), 0.0);
        assert_eq!(smootherstep_edges(0.0, tiny, tiny), 0.0);
        assert_eq!(smootherstep_edges(0.0, above, above), 1.0);
        assert_eq!(smootherstep_edges(0.0, -above, -above), 1.0);
        assert_eq!(smootherstep_edges(0.0, -delta, -delta), 0.0);
        assert_eq!(smootherstep_edges(0.0, -tiny, -tiny), 0.0);
        assert_eq!(smootherstep_edges(3.0, 3.0, 10.0), 0.0);
        assert_eq!(smootherstep_edges(0.0, 1.0, 0.25), 0.103515625);
        assert_eq!(smootherstep_edges(0.0, 1.0, 0.5), 0.5);
        assert_eq!(smootherstep_edges(1.0, 0.0, 0.25), 0.896484375);
        assert_eq!(smooth_min(3.0, 3.0, -2.0), 3.5);
        assert_eq!(smooth_max(3.0, 3.0, -2.0), 2.5);
        assert!((smooth_min(0.0, 0.5e-6, 0.0) - 0.125e-6).abs() < 1e-20);
        println!("terrain scalar original-expression bit cases={count}");
    }

    fn analytic_quintic(t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        10.0 * t.powi(3) - 15.0 * t.powi(4) + 6.0 * t.powi(5)
    }

    fn analytic_smin(a: f64, b: f64, k: f64) -> f64 {
        let overlap = (k - (a - b).abs()).max(0.0);
        a.min(b) - overlap * overlap / (4.0 * k)
    }

    fn analytic_terrace(h: f64, step: f64, sharpness: f64) -> f64 {
        let s = step.max(1.0);
        let q = h / s;
        let base = q.floor();
        let f = q - base;
        let w = sharpness.clamp(0.0, 1.0);
        (base + f * (1.0 - w) + (3.0 * f.powi(2) - 2.0 * f.powi(3)) * w) * s
    }

    #[test]
    fn independent_piecewise_oracles_and_external_terrain() {
        let mut count = 0usize;
        let mut max_error = 0.0f64;
        for i in -1000..=1000 {
            let t = f64::from(i) / 500.0;
            let ascending = smootherstep_edges(-3.0, 5.0, -3.0 + 8.0 * t);
            let descending = smootherstep_edges(5.0, -3.0, 5.0 - 8.0 * t);
            for v in [ascending, descending] {
                max_error = max_error.max((v - analytic_quintic(t)).abs());
                assert!((0.0..=1.0).contains(&v));
                count += 1;
            }
            let a = t * 12.0;
            let b = 3.25 - t * 7.0;
            for k in [1e-6, 0.01, 1.5, 6.0] {
                max_error = max_error.max((smooth_min(a, b, k) - analytic_smin(a, b, k)).abs());
                max_error = max_error.max((smooth_max(a, b, k) + analytic_smin(-a, -b, k)).abs());
                count += 2;
            }
            for step in [0.2, 1.0, 4.0, 42.0] {
                for sharpness in [-0.2, 0.0, 0.4, 1.0, 1.5] {
                    max_error = max_error.max(
                        (smooth_terrace(a, step, sharpness) - analytic_terrace(a, step, sharpness))
                            .abs(),
                    );
                    count += 1;
                }
            }
            // Separate authored terrain strip: fade a bank, blend an elevated
            // terrace into a basin, then combine a low ridge. Parameters
            // belong to this fixture, not a particular game world.
            let u = smootherstep_edges(-5.0, 5.0, a);
            let bank = lerp(-4.0, 9.0, u);
            let terrace = smooth_terrace(bank, 2.0, 0.6);
            let terrain = smooth_max(smooth_min(terrace, 3.0, 1.5), -2.5, 0.8);
            let q = analytic_quintic((a + 5.0) / 10.0);
            let independent_bank = -4.0 * (1.0 - q) + 9.0 * q;
            let independent_terrace = analytic_terrace(independent_bank, 2.0, 0.6);
            let independent =
                -analytic_smin(-analytic_smin(independent_terrace, 3.0, 1.5), 2.5, 0.8);
            max_error = max_error.max((terrain - independent).abs());
            count += 1;
        }
        assert!(max_error < 1e-11, "analytic oracle max error={max_error:e}");
        println!("independent terrain operation oracle samples={count}, max error={max_error:e}");
    }
}
