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
        let points =
            [tri[0], tri[1], tri[2]].map(|i| Vec3::from_array(ring.vertices[i as usize].position));
        let normal = (points[1] - points[0]).cross(points[2] - points[0]);
        if tri.iter().all(|&i| (i as usize) < grid) {
            assert!(normal.y > 0.0);
        } else {
            let center = (points[0] + points[1] + points[2]) / 3.0;
            assert!(normal.dot(Vec3::new(center.x, 0.0, center.z)) > 0.0);
        }
    }
}

#[test]
fn default_nine_ring_geometry_is_constant_and_ccw() -> EngineResult<()> {
    let config = GeoClipmapConfig::default();
    let mut clipmap = GeoClipmap::new(config)?;
    let built = clipmap.update(&surface, [12345.5, -7654.0], 2, false)?;
    assert_eq!(built, (0..9).collect::<Vec<_>>());
    let triangle_counts: Vec<_> = clipmap
        .rings()
        .iter()
        .map(GeoClipmapRing::triangle_count)
        .collect();
    assert_eq!(triangle_counts[0], 4992);
    assert_eq!(&triangle_counts[1..], &[4024; 8]);
    for ring in clipmap.rings() {
        validate_geometry(ring, config.grid_cells);
    }
    let triangles = triangle_counts.iter().sum::<usize>();
    let bytes = clipmap
        .rings()
        .iter()
        .map(|r| r.vertices.len() * std::mem::size_of_val(&r.vertices[0]) + r.indices.len() * 4)
        .sum::<usize>();
    assert_eq!(triangles, 37_184);
    assert!(bytes < 2_500_000);
    let clone = clipmap.clone();
    assert!(
        clipmap
            .update(&surface, [12345.5, -7654.0], 2, false)?
            .is_empty()
    );
    assert_eq!(clipmap.rings(), clone.rings());
    eprintln!("clipmap {triangles} triangles, {bytes} vertex/index bytes");
    Ok(())
}

#[test]
fn budget_anchor_snap_and_coverage_fallback_are_transactional() -> EngineResult<()> {
    let config = GeoClipmapConfig::default();
    assert_eq!(config.snapped_anchor(0, [2.0, -2.0])?, [4.0, -4.0]);
    let mut clipmap = GeoClipmap::new(config)?;
    clipmap.update(&surface, [0.0, 0.0], 2, false)?;
    assert_eq!(clipmap.update(&surface, [2.1, 0.0], 1, false)?, vec![0]);
    let dirty = clipmap.update(&surface, [6.1, 0.0], 1, false)?;
    assert_eq!(dirty, vec![1]);
    assert_eq!(clipmap.update(&surface, [6.1, 0.0], 1, false)?, vec![0]);
    for pair in clipmap.rings().windows(2) {
        let margin = f64::from(config.overlap_cells) * pair[1].step;
        assert!((pair[0].anchor.x - pair[1].anchor.x).abs() <= margin);
        assert!((pair[0].anchor.z - pair[1].anchor.z).abs() <= margin);
    }
    let previous = clipmap.rings().to_vec();
    let bad = |x: f64, z: f64| if x > 300.0 { f64::NAN } else { surface(x, z) };
    assert!(clipmap.update(&bad, [2048.0, -2048.0], 2, true).is_err());
    assert_eq!(clipmap.rings(), previous);
    assert_eq!(
        clipmap.update(&surface, [-2048.0, 2048.0], 2, false)?.len(),
        9
    );
    Ok(())
}

#[test]
fn local_geometry_and_bias_preserve_f64_world_anchor() -> EngineResult<()> {
    let config = GeoClipmapConfig::default();
    let start = [1.0e12 + 13.0, -1.0e12 - 13.0];
    let field = |x: f64, z: f64| 1.0e12 + (x - 1.0e12) * 0.125 - (z + 1.0e12) * 0.25;
    let ring = build_geo_clipmap_ring(config, &field, 1, start)?;
    let render_origin = DVec3::new(1.0e12, 1.0e12, -1.0e12);
    let shift = ring.translation_from(render_origin)?;
    assert_eq!(shift, (ring.anchor - render_origin).as_vec3());
    let center = (config.grid_cells / 2 * (config.grid_cells + 2)) as usize;
    let v = ring.vertices[center];
    assert_eq!(v.position[0], 0.0);
    assert_eq!(v.position[2], 0.0);
    assert!((f64::from(v.position[1]) + config.overlap_bias_per_step * ring.step).abs() < 1e-6);
    let adjacent = ring.vertices[center + 1];
    assert_eq!(adjacent.position[0], ring.step as f32);
    assert!((adjacent.position[1] - v.position[1] - 0.5).abs() < 1e-6);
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
    Ok(())
}

#[test]
fn nonplanar_incremental_motion_retains_overlap_with_two_ring_budget() -> EngineResult<()> {
    let config = GeoClipmapConfig {
        grid_cells: 16,
        ring_count: 4,
        ..GeoClipmapConfig::default()
    };
    let field = |x: f64, z: f64| (x * 0.03).sin() * 0.4 + (z * 0.05).cos() * 0.6;
    let mut clipmap = GeoClipmap::new(config)?;
    clipmap.update(&field, [0.0, 0.0], 2, false)?;
    for i in 1..=100 {
        let x = f64::from(i) * 0.7;
        let z = -x * 0.45;
        let changes = clipmap.update(&field, [x, z], 2, false)?;
        assert!(
            changes.len() <= 2,
            "normal movement exceeded budget {changes:?}"
        );
        for pair in clipmap.rings().windows(2) {
            let fine = &pair[0];
            let coarse = &pair[1];
            let fine_half = f64::from(config.grid_cells) * fine.step * 0.5;
            let hole = f64::from(config.grid_cells / 4 - config.overlap_cells) * coarse.step;
            assert!((fine.anchor.x - coarse.anchor.x).abs() + hole <= fine_half);
            assert!((fine.anchor.z - coarse.anchor.z).abs() + hole <= fine_half);
            let fine_drop =
                (fine.step * config.skirt_depth_per_step).max(config.minimum_skirt_depth);
            let stride = (config.grid_cells + 1) as usize;
            // Compare actual fine perimeter vertices with the coarse interpolated
            // surface. For this smooth bounded-relief field, vertical mismatch
            // remains less than the configured skirt depth; arbitrary cliffs
            // would require an appropriate larger skirt or stitching policy.
            for q in 0..=config.grid_cells as usize {
                for index in [
                    q,
                    config.grid_cells as usize * stride + q,
                    q * stride,
                    q * stride + config.grid_cells as usize,
                ] {
                    let p = fine.vertices[index].position;
                    let wx = fine.anchor.x + f64::from(p[0]);
                    let wz = fine.anchor.z + f64::from(p[2]);
                    let x =
                        (wx - coarse.anchor.x) / coarse.step + f64::from(config.grid_cells) * 0.5;
                    let z =
                        (wz - coarse.anchor.z) / coarse.step + f64::from(config.grid_cells) * 0.5;
                    let cx = (x.floor() as usize).min(config.grid_cells as usize - 1);
                    let cz = (z.floor() as usize).min(config.grid_cells as usize - 1);
                    let tx = x - cx as f64;
                    let tz = z - cz as f64;
                    let y = |i: usize| f64::from(coarse.vertices[i].position[1]) + coarse.anchor.y;
                    let a = cz * stride + cx;
                    let coarse_y = if tx <= tz {
                        y(a) * (1.0 - tz) + y(a + stride) * (tz - tx) + y(a + stride + 1) * tx
                    } else {
                        y(a) * (1.0 - tx) + y(a + stride + 1) * tz + y(a + 1) * (tx - tz)
                    };
                    let fine_y = fine.anchor.y + f64::from(p[1]);
                    assert!((fine_y - coarse_y).abs() < fine_drop);
                }
            }
        }
    }
    Ok(())
}
