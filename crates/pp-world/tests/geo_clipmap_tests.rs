use pp_base::{DVec3, EngineResult, Vec3};
use pp_world::{GeoClipmap, GeoClipmapConfig, GeoClipmapRing, build_geo_clipmap_ring};

fn surface(x: f64, z: f64) -> f64 {
    100.0 + x * 0.125 - z * 0.25
}

fn validate_geometry(ring: &GeoClipmapRing, n: u32) {
    assert_eq!(ring.vertices.len(), ((n + 1) * (n + 1) + 8 * n) as usize);
    assert!(ring.vertices.iter().all(|v| {
        Vec3::from_array(v.position).is_finite()
            && (Vec3::from_array(v.normal).length() - 1.0).abs() < 1e-5
    }));
    assert!(
        ring.indices
            .iter()
            .all(|&i| (i as usize) < ring.vertices.len())
    );
    let grid = ((n + 1) * (n + 1)) as usize;
    let expected = Vec3::new(-0.125, 1.0, 0.25).normalize();
    for v in &ring.vertices[..grid] {
        assert!((Vec3::from_array(v.normal) - expected).length() < 1e-6);
    }
    let (triangles, remainder) = ring.indices.as_chunks::<3>();
    assert!(remainder.is_empty());
    for tri in triangles {
        let points = tri.map(|i| Vec3::from_array(ring.vertices[i as usize].position));
        let normal = (points[1] - points[0]).cross(points[2] - points[0]);
        if tri.iter().all(|&i| (i as usize) < grid) {
            assert!(normal.y > 0.0);
        } else {
            let center = (points[0] + points[1] + points[2]) / 3.0;
            assert!(normal.dot(Vec3::new(center.x, 0.0, center.z)) > 0.0);
        }
    }
}

fn assert_seam(fine: &GeoClipmapRing, coarse: &GeoClipmapRing, config: GeoClipmapConfig, tol: f64) {
    let n = config.grid_cells as usize;
    let stride = n + 1;
    let half = n as f64 * 0.5;
    let hole = n as i32 / 4;
    let Some([ox, oz]) = coarse.inner_hole_offset else {
        panic!("coarse hole missing")
    };
    assert!((coarse.anchor.x + f64::from(ox) * coarse.step - fine.anchor.x).abs() < tol);
    assert!((coarse.anchor.z + f64::from(oz) * coarse.step - fine.anchor.z).abs() < tol);
    // Check actual index topology: exactly the moving hole is excluded.
    let mut cells = vec![0u8; n * n];
    let grid = stride * stride;
    let (triangles, remainder) = coarse.indices.as_chunks::<3>();
    assert!(remainder.is_empty());
    for tri in triangles
        .iter()
        .filter(|tri| tri.iter().all(|&i| (i as usize) < grid))
    {
        let a = tri.iter().copied().min().unwrap_or_default() as usize;
        let x = a % stride;
        let z = a / stride;
        cells[z * n + x] += 1;
    }
    for (i, count) in cells.iter().enumerate() {
        let x = (i % n) as i32 - n as i32 / 2;
        let z = (i / n) as i32 - n as i32 / 2;
        let excluded = x >= ox - hole && x < ox + hole && z >= oz - hole && z < oz + hole;
        assert_eq!(*count, if excluded { 0 } else { 2 });
    }
    for q in 0..=n {
        for idx in [q, n * stride + q, q * stride, q * stride + n] {
            let v = fine.vertices[idx];
            let wx = fine.anchor.x + f64::from(v.position[0]);
            let wz = fine.anchor.z + f64::from(v.position[2]);
            let x = (wx - coarse.anchor.x) / coarse.step + half;
            let z = (wz - coarse.anchor.z) / coarse.step + half;
            // On a coarse hole edge at least one coordinate is an exact lattice vertex.
            assert!((x - x.round()).abs() < tol || (z - z.round()).abs() < tol);
            let cx = (x.floor() as usize).min(n - 1);
            let cz = (z.floor() as usize).min(n - 1);
            let tx = x - cx as f64;
            let tz = z - cz as f64;
            let a = cz * stride + cx;
            let weights = if tx <= tz {
                [(a, 1.0 - tz), (a + stride, tz - tx), (a + stride + 1, tx)]
            } else {
                [(a, 1.0 - tx), (a + stride + 1, tz), (a + 1, tx - tz)]
            };
            let local = weights
                .iter()
                .map(|&(i, w)| f64::from(coarse.vertices[i].position[1]) * w)
                .sum::<f64>();
            let coarse_y = coarse.anchor.y + local;
            let fine_y = fine.anchor.y + f64::from(v.position[1]);
            assert!(
                (fine_y - coarse_y).abs() < tol,
                "level {} height {} != {}",
                fine.level,
                fine_y,
                coarse_y
            );
            let coarse_normal = weights
                .iter()
                .map(|&(i, w)| Vec3::from_array(coarse.vertices[i].normal) * (w as f32))
                .sum::<Vec3>()
                .normalize();
            assert!((Vec3::from_array(v.normal) - coarse_normal).length() < 1e-5);
        }
    }
}

#[test]
fn default_nine_ring_geometry_is_constant_and_ccw() -> EngineResult<()> {
    let config = GeoClipmapConfig::default();
    let mut clipmap = GeoClipmap::new(config)?;
    let built = clipmap.update(&surface, [12345.5, -7654.0], 3, false)?;
    assert_eq!(built, (0..9).collect::<Vec<_>>());
    let triangle_counts: Vec<_> = clipmap
        .rings()
        .iter()
        .map(GeoClipmapRing::triangle_count)
        .collect();
    assert_eq!(triangle_counts[0], 4992);
    assert_eq!(&triangle_counts[1..], &[3840; 8]);
    for ring in clipmap.rings() {
        validate_geometry(ring, config.grid_cells);
    }
    let triangles = triangle_counts.iter().sum::<usize>();
    let bytes = clipmap
        .rings()
        .iter()
        .map(|r| r.vertices.len() * std::mem::size_of_val(&r.vertices[0]) + r.indices.len() * 4)
        .sum::<usize>();
    assert_eq!(triangles, 35_712);
    assert!(bytes < 2_500_000);
    let clone = clipmap.clone();
    assert!(
        clipmap
            .update(&surface, [12345.5, -7654.0], 3, false)?
            .is_empty()
    );
    assert_eq!(clipmap.rings(), clone.rings());
    eprintln!("geomorph clipmap {triangles} triangles, {bytes} vertex/index bytes");
    Ok(())
}

#[test]
fn unchanged_successor_hole_rebuilds_atomically_and_rolls_back() -> EngineResult<()> {
    let config = GeoClipmapConfig::default();
    assert_eq!(config.snapped_anchor(0, [2.0, -2.0])?, [4.0, -4.0]);
    let mut clipmap = GeoClipmap::new(config)?;
    clipmap.update(&surface, [0.0, 0.0], 3, false)?;
    let old = clipmap.rings().to_vec();
    assert!(clipmap.update(&surface, [2.1, 0.0], 1, false)?.is_empty());
    assert_eq!(clipmap.rings(), old);
    assert_eq!(clipmap.update(&surface, [2.1, 0.0], 2, false)?, vec![0, 1]);
    assert_eq!(clipmap.rings()[1].anchor, old[1].anchor);
    assert_eq!(clipmap.rings()[1].inner_hole_offset, Some([1, 0]));
    assert_seam(&clipmap.rings()[0], &clipmap.rings()[1], config, 1e-4);
    let previous = clipmap.rings().to_vec();
    let bad = |x: f64, z: f64| if x > 300.0 { f64::NAN } else { surface(x, z) };
    assert!(clipmap.update(&bad, [2048.0, -2048.0], 3, true).is_err());
    assert_eq!(clipmap.rings(), previous);
    assert_eq!(
        clipmap.update(&surface, [-2048.0, 2048.0], 3, false)?.len(),
        9
    );
    Ok(())
}

#[test]
fn offset_quadrants_and_large_world_reconstruct_actual_seams() -> EngineResult<()> {
    let config = GeoClipmapConfig {
        ring_count: 3,
        ..GeoClipmapConfig::default()
    };
    let field = |x: f64, z: f64| (x * 0.03).sin() * 5.0 + (z * 0.05).cos() * 7.0;
    for camera in [[2.1, 2.1], [-2.1, 2.1], [2.1, -2.1], [-2.1, -2.1]] {
        let fine = build_geo_clipmap_ring(config, &field, 0, camera)?;
        let coarse = build_geo_clipmap_ring(config, &field, 1, camera)?;
        assert_eq!(
            coarse.inner_hole_offset,
            Some(camera.map(|v| v.signum() as i32))
        );
        assert_seam(&fine, &coarse, config, 1e-4);
    }
    let start = [1.0e12 + 13.0, -1.0e12 - 13.0];
    let high = |x: f64, z: f64| {
        1.0e12 + (x - 1.0e12) * 0.125 - (z + 1.0e12) * 0.25 + ((x - 1.0e12) * 0.03).sin() * 0.4
    };
    let fine = build_geo_clipmap_ring(config, &high, 0, start)?;
    let coarse = build_geo_clipmap_ring(config, &high, 1, start)?;
    let render_origin = DVec3::new(1.0e12, 1.0e12, -1.0e12);
    assert_eq!(
        fine.translation_from(render_origin)?,
        (fine.anchor - render_origin).as_vec3()
    );
    assert_seam(&fine, &coarse, config, 0.001);
    assert!(build_geo_clipmap_ring(config, &surface, 0, [f64::MAX, 0.0]).is_err());
    assert!(build_geo_clipmap_ring(config, &surface, 9, [0.0, 0.0]).is_err());
    assert!(
        GeoClipmap::new(GeoClipmapConfig {
            grid_cells: 7,
            ..config
        })
        .is_err()
    );
    assert!(
        GeoClipmap::new(GeoClipmapConfig {
            ring_count: 255,
            ..config
        })
        .is_err()
    );
    assert!(
        GeoClipmap::new(GeoClipmapConfig {
            morph_width_cells: 12,
            ..config
        })
        .is_err()
    );
    Ok(())
}

#[test]
fn nonplanar_motion_keeps_exact_coarse_edges_and_three_ring_budget() -> EngineResult<()> {
    // Disable skirts: this verifies the actual geomorphed seam, not concealment.
    let config = GeoClipmapConfig {
        grid_cells: 16,
        ring_count: 4,
        morph_width_cells: 2,
        skirt_depth_per_step: 0.0,
        minimum_skirt_depth: 0.0,
        ..GeoClipmapConfig::default()
    };
    let field = |x: f64, z: f64| (x * 0.03).sin() * 0.4 + (z * 0.05).cos() * 0.6;
    let mut clipmap = GeoClipmap::new(config)?;
    clipmap.update(&field, [0.0, 0.0], 3, false)?;
    for i in 1..=100 {
        let x = f64::from(i) * 0.7;
        let z = -x * 0.45;
        let changes = clipmap.update(&field, [x, z], 3, false)?;
        assert!(
            changes.len() <= 3,
            "normal movement exceeded budget {changes:?}"
        );
        for pair in clipmap.rings().windows(2) {
            assert_seam(&pair[0], &pair[1], config, 1e-5);
        }
    }
    for _ in 0..4 {
        assert!(clipmap.update(&field, [70.0, -31.5], 3, false)?.len() <= 3);
    }
    for ring in clipmap.rings() {
        assert_eq!(
            [ring.anchor.x, ring.anchor.z],
            config.snapped_anchor(ring.level, [70.0, -31.5])?
        );
        assert_eq!(ring.vertices.len(), 289);
    }
    Ok(())
}

#[test]
fn padded_cache_visits_each_coordinate_once_and_preserves_coarse_derivatives() -> EngineResult<()> {
    use std::{cell::RefCell, collections::BTreeSet};

    let field = |x: f64, z: f64| (x * 0.017).sin() * 9.0 + (z * 0.023).cos() * 7.0;
    let config = GeoClipmapConfig::default();
    let mut total = 0;
    for level in 0..config.ring_count {
        let sampled = RefCell::new(BTreeSet::new());
        let counted = |x: f64, z: f64| {
            assert!(sampled.borrow_mut().insert((x.to_bits(), z.to_bits())));
            field(x, z)
        };
        let ring = build_geo_clipmap_ring(config, &counted, level, [-12345.25, 8765.5])?;
        let expected = if level + 1 < config.ring_count {
            2701
        } else {
            2601
        };
        assert_eq!(sampled.borrow().len(), expected);
        total += expected;

        // Independent numerical oracle at even corners and odd edge midpoints.
        // The outer ring differentiates at its own step, all morphing rings
        // use the actual next-coarser lattice's full step.
        let n = config.grid_cells as usize;
        let stride = n + 1;
        let radius = if level + 1 < config.ring_count {
            ring.step * 2.0
        } else {
            ring.step
        };
        let normal_at = |x: f64, z: f64| {
            DVec3::new(
                field(x - radius, z) - field(x + radius, z),
                2.0 * radius,
                field(x, z - radius) - field(x, z + radius),
            )
            .normalize()
        };
        for (x, z) in [(0, 0), (n, n), (0, n), (n, 0), (1, 0), (0, n - 1)] {
            let v = ring.vertices[z * stride + x];
            let wx = ring.anchor.x + f64::from(v.position[0]);
            let wz = ring.anchor.z + f64::from(v.position[2]);
            let dx = if level + 1 < config.ring_count && x % 2 == 1 {
                ring.step
            } else {
                0.0
            };
            let dz = if level + 1 < config.ring_count && z % 2 == 1 {
                ring.step
            } else {
                0.0
            };
            let expected_normal =
                (normal_at(wx - dx, wz - dz) + normal_at(wx + dx, wz + dz)).normalize();
            let expected_height = (field(wx - dx, wz - dz) + field(wx + dx, wz + dz)) * 0.5;
            assert!((Vec3::from_array(v.normal) - expected_normal.as_vec3()).length() < 1e-6);
            assert!((ring.anchor.y + f64::from(v.position[1]) - expected_height).abs() < 1e-5);
        }
    }
    assert_eq!(total, 24_209);
    eprintln!("nine-ring padded cache: {total} field evaluations (previous source count 165654)");

    // The generic maximum grid also has a bounded, duplicate-free halo.
    let large = GeoClipmapConfig {
        grid_cells: 256,
        ring_count: 2,
        ..config
    };
    let sampled = RefCell::new(BTreeSet::new());
    let large_field = |x: f64, z: f64| {
        assert!(sampled.borrow_mut().insert((x.to_bits(), z.to_bits())));
        surface(x, z)
    };
    build_geo_clipmap_ring(large, &large_field, 0, [1.0e12, -1.0e12])?;
    assert_eq!(sampled.borrow().len(), 67_597);
    Ok(())
}

#[test]
fn nonfinite_coarse_halo_preserves_committed_rings() -> EngineResult<()> {
    let config = GeoClipmapConfig::default();
    let mut clipmap = GeoClipmap::new(config)?;
    clipmap.update(&surface, [0.0, 0.0], 3, false)?;
    let previous = clipmap.rings().to_vec();
    // This point is outside the fine padded grid, but required by the
    // coarse derivative at the fine ring's east boundary.
    let bad = |x: f64, z: f64| {
        if x == 52.0 && z == 0.0 {
            f64::NAN
        } else {
            surface(x, z)
        }
    };
    assert!(clipmap.update(&bad, [0.0, 0.0], 3, true).is_err());
    assert_eq!(clipmap.rings(), previous);
    Ok(())
}

// Independent ray/triangle oracle from actual submitted index triples, not the
// regular-grid indexing or hole predicate used by surface_height_at.
fn indexed_surface(clipmap: &GeoClipmap, grid: u32, x: f64, z: f64) -> Option<f64> {
    let grid_vertices = ((grid + 1) * (grid + 1)) as usize;
    for ring in clipmap.rings() {
        let p = [x - ring.anchor.x, z - ring.anchor.z];
        for tri in ring.indices.as_chunks::<3>().0 {
            if tri.iter().any(|&i| i as usize >= grid_vertices) {
                continue;
            }
            let [a, b, c] = tri.map(|i| ring.vertices[i as usize].position.map(f64::from));
            let cross = |u: [f64; 2], v: [f64; 2]| u[0] * v[1] - u[1] * v[0];
            let u = [b[0] - a[0], b[2] - a[2]];
            let v = [c[0] - a[0], c[2] - a[2]];
            let w = [p[0] - a[0], p[1] - a[2]];
            let det = cross(u, v);
            if det == 0.0 {
                continue;
            }
            let wb = cross(w, v) / det;
            let wc = cross(u, w) / det;
            let wa = 1.0 - wb - wc;
            if wa >= -1e-9 && wb >= -1e-9 && wc >= -1e-9 {
                return Some(ring.anchor.y + wa * a[1] + wb * b[1] + wc * c[1]);
            }
        }
    }
    None
}

#[test]
fn committed_surface_query_matches_actual_indexed_triangles_across_moving_holes() -> EngineResult<()>
{
    let config = GeoClipmapConfig {
        grid_cells: 12,
        ring_count: 4,
        base_step: 0.3,
        morph_width_cells: 2,
        ..Default::default()
    };
    let mut clipmap = GeoClipmap::new(config)?;
    assert!(clipmap.surface_height_at(0.0, 0.0).is_none());
    let field =
        |x: f64, z: f64| 40.0 + (x * 0.7).sin() * 2.0 + (z * 0.4).cos() * 1.3 + x * z * 0.002;
    let mut checks = 0;
    let mut worst = 0.0_f64;
    for i in 0..100 {
        let camera = [-5.0 + f64::from(i) * 0.093, 3.0 - f64::from(i) * 0.071];
        clipmap.update(&field, camera, 3, i == 0)?;
        for ring in clipmap.rings() {
            let n = config.grid_cells as usize;
            let stride = n + 1;
            // Sample both diagonals/centers and exact outer or moving-hole
            // boundary coordinates from actual stored f32 positions.
            for &(cx, cz, tx, tz) in &[
                (0, 0, 0.0, 0.0),
                (0, 0, 0.25, 0.75),
                (n - 1, n - 1, 1.0, 1.0),
                (n / 2, n / 2, 0.75, 0.25),
                (n / 4, n / 4, 0.0, 0.0),
                (n - 1, 0, 0.5, 0.5),
            ] {
                let a = ring.vertices[cz * stride + cx].position;
                let b = ring.vertices[cz * stride + cx + 1].position;
                let d = ring.vertices[(cz + 1) * stride + cx].position;
                let x = ring.anchor.x + f64::from(a[0]) + (f64::from(b[0]) - f64::from(a[0])) * tx;
                let z = ring.anchor.z + f64::from(a[2]) + (f64::from(d[2]) - f64::from(a[2])) * tz;
                let expected = indexed_surface(&clipmap, config.grid_cells, x, z);
                let actual = clipmap.surface_height_at(x, z);
                match (expected, actual) {
                    (Some(e), Some(a)) => {
                        let err = (e - a).abs();
                        worst = worst.max(err);
                        assert!(err < 1e-6, "x={x} z={z} expected={e} actual={a}");
                        checks += 1;
                    }
                    (None, None) => {}
                    pair => panic!("surface coverage mismatch {pair:?} x={x} z={z}"),
                }
            }
        }
    }
    let outer = clipmap
        .rings()
        .last()
        .ok_or_else(|| pp_base::EngineError::Internal("missing ring".into()))?;
    let x = outer.anchor.x + f64::from(outer.vertices[config.grid_cells as usize].position[0]);
    assert!(clipmap.surface_height_at(x, outer.anchor.z).is_some());
    assert!(clipmap.surface_height_at(x + 1.0, outer.anchor.z).is_none());
    assert!(clipmap.surface_height_at(f64::NAN, 0.0).is_none());
    let old_z = outer.anchor.z;
    clipmap.update(&field, [10000.0, -10000.0], 3, true)?;
    assert!(clipmap.surface_height_at(x, old_z).is_none());
    assert!(clipmap.surface_height_at(10000.0, -10000.0).is_some());
    assert!(checks > 2000);
    eprintln!(
        "committed surface indexed oracle {checks} points across 100 shifts, max error {worst:.9}m"
    );
    Ok(())
}
