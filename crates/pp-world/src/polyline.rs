//! Allocation-free planar corridor queries over caller-owned world coordinates.

/// Finite axis-aligned bounds in world-space X/Z metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanarAabb {
    extents: [f64; 4],
}

impl PlanarAabb {
    /// Validates ordered finite extents `[min_x, max_x, min_z, max_z]`.
    pub const fn new(extents: [f64; 4]) -> Option<Self> {
        let [min_x, max_x, min_z, max_z] = extents;
        if !min_x.is_finite()
            || !max_x.is_finite()
            || !min_z.is_finite()
            || !max_z.is_finite()
            || min_x > max_x
            || min_z > max_z
        {
            return None;
        }
        Some(Self { extents })
    }

    /// Returns the validated extents in X/Z order.
    pub const fn extents(self) -> [f64; 4] {
        self.extents
    }

    /// Squared point-to-box distance (zero inside). Invalid or overflowing
    /// query coordinates produce infinity.
    #[inline]
    pub fn distance_squared(self, px: f64, pz: f64) -> f64 {
        if !px.is_finite() || !pz.is_finite() {
            return f64::INFINITY;
        }
        let [min_x, max_x, min_z, max_z] = self.extents;
        let dx_box = if px < min_x {
            min_x - px
        } else if px > max_x {
            px - max_x
        } else {
            0.0
        };
        let dz_box = if pz < min_z {
            min_z - pz
        } else if pz > max_z {
            pz - max_z
        } else {
            0.0
        };
        dx_box * dx_box + dz_box * dz_box
    }

    fn contains(self, point: [f64; 2]) -> bool {
        let [min_x, max_x, min_z, max_z] = self.extents;
        point[0] >= min_x && point[0] <= max_x && point[1] >= min_z && point[1] <= max_z
    }
}

/// Closest segment and its clamped interpolation parameter. Equal distances
/// select the first segment in input order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PolylineHit {
    pub segment_index: usize,
    pub t: f64,
    pub distance_squared: f64,
}

/// A borrowed, prevalidated planar polyline with conservative enclosing bounds.
///
/// Construction validates points and segment arithmetic once. Queries use a
/// constant-cost AABB gate followed by an ordered linear segment scan, without
/// allocating or recomputing the bounds. This is a geometric corridor query,
/// not a route graph or a spatial index.
#[derive(Debug, Clone, Copy)]
pub struct PolylineField<'a> {
    points: &'a [[f64; 2]],
    bounds: PlanarAabb,
}

impl<'a> PolylineField<'a> {
    /// Derives enclosing bounds. Fewer than two points, nonfinite vertices,
    /// or segments whose squared lengths overflow are invalid.
    pub fn new(points: &'a [[f64; 2]]) -> Option<Self> {
        let &[x, z] = points.first()?;
        let mut extents = [x, x, z, z];
        for &[x, z] in points {
            if !x.is_finite() || !z.is_finite() {
                return None;
            }
            extents[0] = extents[0].min(x);
            extents[1] = extents[1].max(x);
            extents[2] = extents[2].min(z);
            extents[3] = extents[3].max(z);
        }
        Self::with_bounds(points, PlanarAabb::new(extents)?)
    }

    /// Uses caller-supplied conservative bounds, rejecting any point exterior
    /// to them. Loose enclosing bounds are valid and may be useful as a
    /// pre-authored broad-phase descriptor.
    pub fn with_bounds(points: &'a [[f64; 2]], bounds: PlanarAabb) -> Option<Self> {
        if points.len() < 2 || points.iter().any(|&p| !bounds.contains(p)) {
            return None;
        }
        for seg in points.windows(2) {
            let dx = seg[1][0] - seg[0][0];
            let dz = seg[1][1] - seg[0][1];
            if !(dx * dx + dz * dz).is_finite() {
                return None;
            }
        }
        Some(Self { points, bounds })
    }

    pub const fn bounds(self) -> PlanarAabb {
        self.bounds
    }

    /// Strictly capped nearest-segment query. Returns no hit for invalid input,
    /// a nonpositive/nonfinite squared cutoff, or distance >= cutoff.
    /// Segments with squared length <= 1e-9 use their first endpoint.
    #[inline]
    pub fn nearest_capped(self, px: f64, pz: f64, max_r_sq: f64) -> Option<PolylineHit> {
        if !max_r_sq.is_finite()
            || max_r_sq <= 0.0
            || self.bounds.distance_squared(px, pz) >= max_r_sq
        {
            return None;
        }
        let mut best = max_r_sq;
        let mut hit = None;
        for (segment_index, seg) in self.points.windows(2).enumerate() {
            let ax = seg[0][0];
            let az = seg[0][1];
            let bx = seg[1][0];
            let bz = seg[1][1];
            let abx = bx - ax;
            let abz = bz - az;
            let len_sq = abx * abx + abz * abz;
            let t = if len_sq > 1e-9 {
                (((px - ax) * abx + (pz - az) * abz) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dx = px - (ax + abx * t);
            let dz = pz - (az + abz * t);
            let d2 = dx * dx + dz * dz;
            if d2 < best {
                best = d2;
                hit = Some(PolylineHit {
                    segment_index,
                    t,
                    distance_squared: d2,
                });
            }
        }
        hit
    }

    /// Distance-only convenience using infinity as the no-hit sentinel.
    #[inline]
    pub fn distance_squared_capped(self, px: f64, pz: f64, max_r_sq: f64) -> f64 {
        self.nearest_capped(px, pz, max_r_sq)
            .map_or(f64::INFINITY, |hit| hit.distance_squared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_cutoff_ties_degenerate_and_invalid_inputs() {
        let points = [[-4.0, -3.0], [0.0, -3.0], [4.0, -3.0]];
        let Some(field) = PolylineField::new(&points) else {
            panic!("valid field")
        };
        assert_eq!(field.bounds().extents(), [-4.0, 4.0, -3.0, -3.0]);
        assert_eq!(
            field.nearest_capped(0.0, 0.0, 9.00001),
            Some(PolylineHit {
                segment_index: 0,
                t: 1.0,
                distance_squared: 9.0
            })
        );
        assert_eq!(field.distance_squared_capped(0.0, 0.0, 9.0), f64::INFINITY);
        assert_eq!(
            field.distance_squared_capped(0.0, 0.0, 8.99999),
            f64::INFINITY
        );
        assert_eq!(field.distance_squared_capped(-5.0, -3.0, 2.0), 1.0);
        assert_eq!(
            field.distance_squared_capped(0.0, f64::NAN, 1.0),
            f64::INFINITY
        );
        assert_eq!(
            field.distance_squared_capped(f64::MAX, f64::MAX, 1.0),
            f64::INFINITY
        );
        for cap in [0.0, -1.0, f64::INFINITY, f64::NAN] {
            assert_eq!(field.distance_squared_capped(0.0, -3.0, cap), f64::INFINITY);
        }
        let repeated = [[-2.0, 5.0], [-2.0, 5.0], [-1.99999, 5.0]];
        let Some(degenerate) = PolylineField::new(&repeated) else {
            panic!("repeated points valid")
        };
        let hit = degenerate.nearest_capped(-1.99999, 5.0, 1.0);
        assert_eq!(hit.map(|h| (h.segment_index, h.t)), Some((0, 0.0)));
        assert!(degenerate.distance_squared_capped(-1.99999, 5.0, 1.0) > 0.0);
        assert!(PolylineField::new(&[]).is_none());
        assert!(PolylineField::new(&[[0.0, 0.0]]).is_none());
        assert!(PolylineField::new(&[[0.0, 0.0], [f64::NAN, 1.0]]).is_none());
        assert!(PolylineField::new(&[[-f64::MAX, 0.0], [f64::MAX, 0.0]]).is_none());
        assert!(PlanarAabb::new([1.0, 0.0, 0.0, 1.0]).is_none());
        assert!(PlanarAabb::new([0.0, f64::INFINITY, 0.0, 1.0]).is_none());
        let Some(tight) = PlanarAabb::new([-3.0, 3.0, -3.0, 0.0]) else {
            panic!("valid box")
        };
        assert!(PolylineField::with_bounds(&points, tight).is_none());
        let Some(loose) = PlanarAabb::new([-10.0, 10.0, -8.0, 8.0]) else {
            panic!("valid box")
        };
        let Some(wide) = PolylineField::with_bounds(&points, loose) else {
            panic!("valid enclosing box")
        };
        assert_eq!(
            wide.nearest_capped(0.0, 0.0, 10.0),
            field.nearest_capped(0.0, 0.0, 10.0)
        );
    }

    #[test]
    fn independent_segment_oracle_and_external_authored_corridors() {
        let road = [[-40.0, -9.0], [-5.0, -9.0], [5.0, 5.0], [40.0, 21.0]];
        let stream = [[-14.0, 30.0], [0.0, 0.0], [14.0, -30.0]];
        let Some(road_field) = PolylineField::new(&road) else {
            panic!("valid external road")
        };
        let Some(stream_field) = PolylineField::new(&stream) else {
            panic!("valid external stream")
        };
        // A separate authored scene can use the same geometry for unrelated
        // distance-based terrain policies, with no built-in world constants.
        let road_weight =
            |x, z| (1.0 - road_field.distance_squared_capped(x, z, 100.0).sqrt() / 10.0).max(0.0);
        let stream_carve = |x, z| {
            (1.0 - stream_field.distance_squared_capped(x, z, 25.0).sqrt() / 5.0).max(0.0) * 3.0
        };
        assert_eq!(road_weight(-40.0, -9.0), 1.0);
        assert_eq!(road_weight(-40.0, -19.0), 0.0);
        assert_eq!(stream_carve(0.0, 0.0), 3.0);
        assert_eq!(stream_carve(100.0, 100.0), 0.0);

        let mut count = 0usize;
        for (points, field) in [
            (road.as_slice(), road_field),
            (stream.as_slice(), stream_field),
        ] {
            for ix in -80..=80 {
                for iz in -40..=40 {
                    let (x, z) = (f64::from(ix) * 0.65, f64::from(iz) * 0.75);
                    // Independent geometric oracle: project onto a unit axis,
                    // clamp to physical segment length, then use hypot.
                    let mut best = f64::INFINITY;
                    for segment in points.windows(2) {
                        let (dx, dz) =
                            (segment[1][0] - segment[0][0], segment[1][1] - segment[0][1]);
                        let length = dx.hypot(dz);
                        let (ux, uz) = (dx / length, dz / length);
                        let along = ((x - segment[0][0]) * ux + (z - segment[0][1]) * uz)
                            .clamp(0.0, length);
                        let d =
                            (x - segment[0][0] - along * ux).hypot(z - segment[0][1] - along * uz);
                        best = best.min(d * d);
                    }
                    let got = field.distance_squared_capped(x, z, 137.0);
                    if best < 137.0 {
                        assert!((got - best).abs() < 1e-10);
                    } else {
                        assert_eq!(got, f64::INFINITY);
                    }
                    count += 1;
                }
            }
        }
        let translated = road.map(|[x, z]| [x + 1e12, z - 1e12]);
        let Some(large) = PolylineField::new(&translated) else {
            panic!("finite translated field")
        };
        assert_eq!(
            road_field.nearest_capped(-20.0, -8.0, 10.0),
            large.nearest_capped(1e12 - 20.0, -1e12 - 8.0, 10.0)
        );
        println!("independent external corridor oracle samples={count}");
    }
}
