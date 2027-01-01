//! Explicit read-only native route queries over the current Active authored
//! heightfield working set. No script, physics tick, mesh inference or cache.
use std::path::Path;

use pp_assets::{AssetKind, PakReader, PakSceneBundle};
use pp_base::{DVec3, EngineError, EngineResult, Vec3};
use pp_nav::{NavBuildConfig, build_navmesh_from_triangles};
use pp_world::{BakedWorld, BakedWorldLoader, ChunkCoord, ChunkState, ResidentTerrain};

use crate::ProjectRunConfig;

const MAX_CHUNKS: usize = 64;
const MAX_TRIANGLES: usize = 65_536;
const MAX_VERTICES: usize = MAX_TRIANGLES * 2;
const MAX_WAYPOINTS: usize = MAX_TRIANGLES + 1;
const WELD: f32 = 0.001;
const CAST_ERROR: f64 = WELD as f64 / 8.0;
const MAX_LOCAL: f64 = 4096.0;

/// Explicit finite route request; not a persisted project setting. Coordinates
/// are absolute meters. This first bounded on-demand graph accepts at most
/// 64 terrain chunks, 65,536 input triangles and 65,537 waypoints. Local
/// components must be within 4096 m and round-trip through f32 within 1/8 of
/// the 1 mm weld tolerance. These are implementation limits, not global
/// navigation or path-quality guarantees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerrainRouteRequest {
    pub start: [f64; 3],
    pub goal: [f64; 3],
    pub max_snap: f64,
    pub max_slope_deg: f32,
    pub max_triangles: usize,
    pub max_waypoints: usize,
}

/// Actual Active input coordinates and counts for the transient graph, with
/// absolute unsmoothed surface waypoints. No obstacle/agent clearance or
/// shortest-path guarantee; results refer only to this query snapshot.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TerrainRoute {
    pub active_chunks: Vec<[i32; 2]>,
    pub input_triangles: usize,
    pub input_vertices: usize,
    pub walkable_polygons: usize,
    pub waypoints: Vec<[f64; 3]>,
}

fn invalid(message: &str) -> EngineError {
    EngineError::InvalidArgument(message.into())
}
fn missing(message: &str) -> EngineError {
    EngineError::NotFound(message.into())
}
fn capacity(message: &str) -> EngineError {
    EngineError::OutOfCapacity(message.into())
}

fn validate(request: &TerrainRouteRequest) -> EngineResult<()> {
    if !request
        .start
        .iter()
        .chain(&request.goal)
        .all(|v| v.is_finite())
        || !request.max_snap.is_finite()
        || !(0.0..=MAX_LOCAL).contains(&request.max_snap)
        || !request.max_slope_deg.is_finite()
        || !(0.0..90.0).contains(&request.max_slope_deg)
    {
        return Err(invalid(
            "terrain route requires finite points, snap in [0,4096] m and slope in [0,90) degrees",
        ));
    }
    if !(1..=MAX_TRIANGLES).contains(&request.max_triangles)
        || !(1..=MAX_WAYPOINTS).contains(&request.max_waypoints)
    {
        return Err(capacity(
            "terrain route triangle/waypoint limits outside supported bounds",
        ));
    }
    Ok(())
}

fn local_point(world: DVec3, origin: DVec3) -> EngineResult<Vec3> {
    let local = world - origin;
    let cast = local.as_vec3();
    if !local.is_finite()
        || local.abs().max_element() > MAX_LOCAL
        || !cast.is_finite()
        || (cast.as_dvec3() - local).abs().max_element() > CAST_ERROR
    {
        return Err(invalid(
            "terrain route local coordinate exceeds precision or extent limit",
        ));
    }
    // Check the absolute origin round trip too, including f64 cancellation.
    if (origin + cast.as_dvec3() - world).abs().max_element() > CAST_ERROR {
        return Err(invalid(
            "terrain route absolute coordinate exceeds round-trip precision",
        ));
    }
    Ok(cast)
}

fn sample(t: &ResidentTerrain<'_>, x: u32, z: u32) -> DVec3 {
    let spacing = f64::from(t.sample_spacing);
    DVec3::new(
        t.corner_world[0] + f64::from(x) * spacing,
        f64::from(t.heights[z as usize * t.width as usize + x as usize]),
        t.corner_world[1] + f64::from(z) * spacing,
    )
}

// Require exact matching authored boundary coordinates and samples for
// cardinal/diagonal neighbors before any tolerant 3D welding. A diagonal
// contact can share only a point, never a shared-edge portal.
fn check_seam(
    a: (ChunkCoord, ResidentTerrain<'_>),
    b: (ChunkCoord, ResidentTerrain<'_>),
) -> EngineResult<()> {
    let (ac, a) = a;
    let (bc, b) = b;
    let dx = i64::from(bc.x) - i64::from(ac.x);
    let dz = i64::from(bc.z) - i64::from(ac.z);
    let end_a = sample(&a, a.width - 1, a.depth - 1);
    let end_b = sample(&b, b.width - 1, b.depth - 1);
    if dx.abs() > 1 || dz.abs() > 1 {
        let gap_x = (b.corner_world[0] - end_a.x).max(a.corner_world[0] - end_b.x);
        let gap_z = (b.corner_world[1] - end_a.z).max(a.corner_world[1] - end_b.z);
        if gap_x.max(gap_z) <= f64::from(WELD) * 2.0 {
            return Err(invalid(
                "terrain route distinct non-neighbor chunks overlap or approach weld distance",
            ));
        }
        return Ok(());
    }
    if a.width != b.width || a.depth != b.depth || a.sample_spacing != b.sample_spacing {
        return Err(invalid(
            "terrain route incompatible neighboring sample grids",
        ));
    }
    let ax = if dx > 0 { a.width - 1 } else { 0 };
    let bx = if dx > 0 { 0 } else { b.width - 1 };
    let az = if dz > 0 { a.depth - 1 } else { 0 };
    let bz = if dz > 0 { 0 } else { b.depth - 1 };
    let matches = if dx == 0 {
        (0..a.width).all(|x| sample(&a, x, az) == sample(&b, x, bz))
    } else if dz == 0 {
        (0..a.depth).all(|z| sample(&a, ax, z) == sample(&b, bx, z))
    } else {
        sample(&a, ax, az) == sample(&b, bx, bz)
    };
    if !matches {
        return Err(invalid(
            "terrain route incompatible authored seam coordinates or heights",
        ));
    }
    Ok(())
}

pub(crate) fn query_active_terrain_route(
    loader: &BakedWorldLoader,
    request: &TerrainRouteRequest,
) -> EngineResult<TerrainRoute> {
    validate(request)?;
    let mut terrain = Vec::new();
    terrain
        .try_reserve_exact(MAX_CHUNKS)
        .map_err(|_| capacity("terrain route chunk allocation"))?;
    let (mut vertices, mut triangles) = (0usize, 0usize);
    for (coord, state) in loader.resident_chunks() {
        if state != ChunkState::Active {
            continue;
        }
        let Some(t) = loader.resident_terrain(coord)? else {
            continue;
        };
        if terrain.len() == MAX_CHUNKS {
            return Err(capacity("terrain route exceeds Active terrain chunk limit"));
        }
        if f64::from(t.sample_spacing) <= f64::from(WELD) * 4.0 {
            return Err(invalid(
                "terrain route sample spacing too small for weld tolerance",
            ));
        }
        let v = (t.width as usize)
            .checked_mul(t.depth as usize)
            .ok_or_else(|| capacity("terrain route vertex count overflow"))?;
        let n = ((t.width - 1) as usize)
            .checked_mul((t.depth - 1) as usize)
            .and_then(|n| n.checked_mul(2))
            .ok_or_else(|| capacity("terrain route triangle count overflow"))?;
        vertices = vertices
            .checked_add(v)
            .ok_or_else(|| capacity("terrain route vertex count overflow"))?;
        triangles = triangles
            .checked_add(n)
            .ok_or_else(|| capacity("terrain route triangle count overflow"))?;
        if triangles > request.max_triangles || vertices > MAX_VERTICES {
            return Err(capacity("terrain route geometry exceeds query limits"));
        }
        terrain.push((coord, t));
    }
    terrain.sort_by_key(|(coord, _)| *coord);
    let (_, first) = terrain
        .first()
        .ok_or_else(|| missing("no committed Active terrain for route"))?;
    let origin = sample(first, 0, 0);
    for (i, &a) in terrain.iter().enumerate() {
        for &b in &terrain[i + 1..] {
            check_seam(a, b)?;
        }
    }
    let start = local_point(DVec3::from_array(request.start), origin)?;
    let goal = local_point(DVec3::from_array(request.goal), origin)?;
    let mut positions = Vec::new();
    positions
        .try_reserve_exact(vertices)
        .map_err(|_| capacity("terrain route vertex allocation"))?;
    let mut indices = Vec::new();
    indices
        .try_reserve_exact(triangles * 3)
        .map_err(|_| capacity("terrain route index allocation"))?;
    for &(_, t) in &terrain {
        let base = positions.len() as u32; // checked bounded vertex count
        let spacing = f64::from(t.sample_spacing);
        for z in 0..t.depth {
            for x in 0..t.width {
                let world = sample(&t, x, z);
                // Reject collapsed/rounded-away world grid increments even
                // when the final local f32 coordinate could appear finite.
                if (x > 0 && ((world.x - sample(&t, x - 1, z).x) - spacing).abs() > CAST_ERROR)
                    || (z > 0 && ((world.z - sample(&t, x, z - 1).z) - spacing).abs() > CAST_ERROR)
                {
                    return Err(invalid(
                        "terrain route authored grid loses absolute world spacing",
                    ));
                }
                positions.push(local_point(world, origin)?);
            }
        }
        for z in 0..t.depth - 1 {
            for x in 0..t.width - 1 {
                let a = base + z * t.width + x;
                let b = a + 1;
                let c = a + t.width;
                let d = c + 1;
                // Same original upward triangles/diagonal as physical heightfield.
                indices.extend([a, c, d, a, d, b]);
            }
        }
    }
    let mesh = build_navmesh_from_triangles(
        &positions,
        &indices,
        NavBuildConfig {
            max_slope_deg: request.max_slope_deg,
            weld_tolerance: WELD,
            ..NavBuildConfig::default()
        },
    )?;
    let path = mesh.find_surface_path_bounded(
        start,
        goal,
        request.max_snap as f32,
        request.max_waypoints,
    )?;
    let mut waypoints = Vec::new();
    waypoints
        .try_reserve_exact(path.len())
        .map_err(|_| capacity("terrain route output allocation"))?;
    for point in path {
        let world = origin + point.as_dvec3();
        if !world.is_finite()
            || ((world - origin) - point.as_dvec3()).abs().max_element() > CAST_ERROR
        {
            return Err(invalid(
                "terrain route waypoint loses absolute world precision",
            ));
        }
        waypoints.push(world.to_array());
    }
    let a = DVec3::from_array(
        *waypoints
            .first()
            .ok_or_else(|| missing("empty terrain route"))?,
    );
    let b = DVec3::from_array(*waypoints.last().unwrap());
    if a.distance(DVec3::from_array(request.start)) > request.max_snap
        || b.distance(DVec3::from_array(request.goal)) > request.max_snap
    {
        return Err(missing(
            "terrain route absolute endpoints exceed snap limit",
        ));
    }
    Ok(TerrainRoute {
        active_chunks: terrain.iter().map(|(c, _)| [c.x, c.z]).collect(),
        input_triangles: triangles,
        input_vertices: vertices,
        walkable_polygons: mesh.poly_count(),
        waypoints,
    })
}

/// Read a baked pack and query the committed Active terrain selected by the
/// existing native stream radii and budget. No LiveProjectSession, Lua VM,
/// physics tick, rendering, or filesystem write is performed.
pub fn query_pak_terrain_route(
    path: impl AsRef<Path>,
    camera: [f64; 3],
    stream_budget_bytes: u64,
    request: &TerrainRouteRequest,
) -> EngineResult<TerrainRoute> {
    validate(request)?;
    ProjectRunConfig {
        camera_position: camera,
        stream_budget_bytes,
        ..ProjectRunConfig::default()
    }
    .validate()?;
    let reader = PakReader::open_file(path)?;
    let id = reader
        .list_entries()
        .into_iter()
        .find(|entry| {
            entry.kind == AssetKind::Raw
                && Path::new(&entry.name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ppworld"))
        })
        .map(|entry| entry.id)
        .ok_or_else(|| missing("pack has no baked world"))?;
    let bundle = PakSceneBundle::from_reader(reader)?;
    let world = BakedWorld::from_pack(&bundle, id)?;
    let cell = world.cell_size;
    let mut loader = BakedWorldLoader::new(
        world,
        bundle,
        stream_budget_bytes,
        cell * 1.5,
        cell * 3.0,
        cell * 4.5,
    )?;
    loader.update(camera[0], camera[2])?;
    query_active_terrain_route(&loader, request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LiveProjectSession;
    use pp_assets::{AssetId, PakWriter, encode_heightfield};
    use pp_world::{BAKED_WORLD_VERSION, BakedTerrain, BakedWorldChunk};
    use std::path::PathBuf;

    const A: [f32; 9] = [0., 2., 4., 1., 5., 5., 2., 3., 6.];
    const B: [f32; 9] = [4., 6., 8., 5., 8., 9., 6., 7., 10.];

    struct Pack(PathBuf);
    impl Drop for Pack {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn fixture(chunks: &[([i32; 2], u32, f32, Vec<f32>)], cell: f64) -> EngineResult<Pack> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| EngineError::Internal(e.to_string()))?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "pp-terrain-route-{}-{stamp}.pppak",
            std::process::id()
        ));
        let mut writer = PakWriter::new();
        let mut meta = Vec::new();
        for (i, (coord, n, spacing, heights)) in chunks.iter().enumerate() {
            let name = format!("terrain/{i}.ppfh");
            let id = AssetId::from_path(&name);
            writer.add_entry(
                id,
                AssetKind::Heightfield,
                &name,
                encode_heightfield(*n, *n, heights)?,
            )?;
            meta.push(BakedWorldChunk {
                coord: *coord,
                terrain: Some(BakedTerrain {
                    heightfield: id,
                    sample_spacing: *spacing,
                }),
                visual_assets: Vec::new(),
                active_assets: Vec::new(),
            });
        }
        if !meta.is_empty() {
            let name = "world/route.ppworld";
            let world = BakedWorld {
                version: BAKED_WORLD_VERSION,
                cell_size: cell,
                chunks: meta,
            };
            writer.add_entry(
                AssetId::from_path(name),
                AssetKind::Raw,
                name,
                serde_json::to_vec(&world).unwrap(),
            )?;
        } else {
            writer.add_entry(
                AssetId::from_path("misc.raw"),
                AssetKind::Raw,
                "misc.raw",
                vec![0],
            )?;
        }
        std::fs::write(&path, writer.finish()?).map_err(|e| EngineError::Io(e.to_string()))?;
        Ok(Pack(path))
    }

    fn request(origin: DVec3) -> TerrainRouteRequest {
        TerrainRouteRequest {
            start: (origin + DVec3::new(16., 2.75, 24.)).to_array(),
            goal: (origin + DVec3::new(112., 8., 24.)).to_array(),
            max_snap: 0.05,
            max_slope_deg: 45.,
            max_triangles: 64,
            max_waypoints: 32,
        }
    }

    #[test]
    fn terrain_route_live_physics_matches_nonplanar_corridor_at_large_signed_origin()
    -> EngineResult<()> {
        let pack = fixture(
            &[
                ([-5000, 6000], 3, 32., A.to_vec()),
                ([-4999, 6000], 3, 32., B.to_vec()),
            ],
            64.,
        )?;
        let origin = DVec3::new(-320000., 0., 384000.);
        let cfg = ProjectRunConfig {
            camera_position: (origin + DVec3::new(64., 2., 32.)).to_array(),
            ..ProjectRunConfig::default()
        };
        let mut session = LiveProjectSession::open_pak_file_selected_lods(&pack.0, &cfg)?;
        // Existing live orbit starts around zero and clamps distance. Set the
        // real camera target nearby, not a production override of that policy.
        *session.camera_mut() = crate::OrbitCamera::from_eye_and_target(
            cfg.camera_position,
            origin + DVec3::new(64., 0., 36.),
        );
        let req = request(origin);
        assert!(session.query_active_terrain_route(&req).is_err());
        session.step_fixed_tick()?;
        let actual = session.query_active_terrain_route(&req)?;
        let standalone =
            query_pak_terrain_route(&pack.0, cfg.camera_position, cfg.stream_budget_bytes, &req)?;
        assert_eq!(actual, standalone);
        assert_eq!(actual.active_chunks, vec![[-5000, 6000], [-4999, 6000]]);
        assert_eq!(actual.input_triangles, 16);
        assert_eq!(actual.input_vertices, 18);
        assert_eq!(actual.walkable_polygons, 16);
        let points: Vec<_> = actual
            .waypoints
            .iter()
            .map(|p| DVec3::from_array(*p))
            .collect();
        let canonical = fixture(
            &[([0, 0], 3, 32., A.to_vec()), ([1, 0], 3, 32., B.to_vec())],
            64.,
        )?;
        let local = query_pak_terrain_route(
            &canonical.0,
            [64., 2., 32.],
            cfg.stream_budget_bytes,
            &request(DVec3::ZERO),
        )?;
        for (world, base) in points.iter().zip(&local.waypoints) {
            assert_eq!((*world - origin).to_array(), *base);
        }
        assert_eq!(points.len(), local.waypoints.len());
        let mut error = 0.0_f64;
        let mut samples = 0;
        for segment in points.windows(2) {
            for step in 0..=16 {
                let p = segment[0].lerp(segment[1], f64::from(step) / 16.);
                let hit = session
                    .terrain_test_ray(DVec3::new(p.x, 40., p.z))?
                    .ok_or_else(|| missing("physical route sample missed actual collider"))?;
                assert_eq!(hit.body, pp_physics::PhysicsRawHandle::INVALID);
                assert!((hit.point[0] - p.x).abs() < 0.001 && (hit.point[2] - p.z).abs() < 0.001);
                error = error.max((hit.point[1] - p.y).abs());
                samples += 1;
            }
        }
        assert!(error < 0.02, "actual physics ray mismatch {error}");
        println!(
            "actual typed selected-mode live route at signed origin {origin:?}, exact translated local route, {samples} physical downward ray samples along every segment, maximum ground error {error}"
        );
        Ok(())
    }

    #[test]
    fn terrain_route_checked_seams_bounds_and_disconnected_domains() -> EngineResult<()> {
        let cfg = ProjectRunConfig::default();
        let query = |pack: &Pack, req: &TerrainRouteRequest| {
            query_pak_terrain_route(&pack.0, [64., 2., 32.], cfg.stream_budget_bytes, req)
        };
        let req = request(DVec3::ZERO);
        let mut bad = B;
        bad[3] += 0.0005;
        let mismatch = fixture(
            &[([0, 0], 3, 32., A.to_vec()), ([1, 0], 3, 32., bad.to_vec())],
            64.,
        )?;
        assert!(
            query(&mismatch, &req)
                .unwrap_err()
                .to_string()
                .contains("incompatible authored seam")
        );
        let levels = fixture(
            &[([0, 0], 3, 32., A.to_vec()), ([1, 0], 5, 16., vec![4.; 25])],
            64.,
        )?;
        assert!(
            query(&levels, &req)
                .unwrap_err()
                .to_string()
                .contains("incompatible neighboring sample grids")
        );
        let near_spacing = f32::from_bits(32.0_f32.to_bits() + 1);
        let gap = fixture(
            &[
                ([0, 0], 3, near_spacing, A.to_vec()),
                ([1, 0], 3, near_spacing, B.to_vec()),
            ],
            64.,
        )?;
        assert!(
            query(&gap, &req)
                .unwrap_err()
                .to_string()
                .contains("incompatible authored seam")
        );
        let diagonal = fixture(
            &[([0, 0], 3, 32., vec![0.; 9]), ([1, 1], 3, 32., vec![0.; 9])],
            64.,
        )?;
        let diagonal_req = TerrainRouteRequest {
            start: [16., 0., 16.],
            goal: [112., 0., 112.],
            ..req
        };
        assert!(
            query_pak_terrain_route(
                &diagonal.0,
                [64., 2., 64.],
                cfg.stream_budget_bytes,
                &diagonal_req
            )
            .unwrap_err()
            .to_string()
            .contains("no navigable path")
        );
        let no_world = fixture(&[], 64.)?;
        assert!(
            query(&no_world, &req)
                .unwrap_err()
                .to_string()
                .contains("no baked world")
        );
        let valid = fixture(
            &[([0, 0], 3, 32., A.to_vec()), ([1, 0], 3, 32., B.to_vec())],
            64.,
        )?;
        assert!(
            query_pak_terrain_route(&valid.0, [400., 2., 32.], cfg.stream_budget_bytes, &req)
                .unwrap_err()
                .to_string()
                .contains("no committed Active")
        );
        assert!(
            query(
                &valid,
                &TerrainRouteRequest {
                    goal: [1e30, 0., 0.],
                    ..req
                }
            )
            .unwrap_err()
            .to_string()
            .contains("extent limit")
        );
        assert!(
            query(
                &valid,
                &TerrainRouteRequest {
                    max_snap: f64::INFINITY,
                    ..req
                }
            )
            .is_err()
        );
        assert!(
            query(
                &valid,
                &TerrainRouteRequest {
                    max_triangles: 15,
                    ..req
                }
            )
            .is_err()
        );
        assert!(
            query(
                &valid,
                &TerrainRouteRequest {
                    max_waypoints: 7,
                    ..req
                }
            )
            .is_err()
        );
        assert!(
            query(
                &valid,
                &TerrainRouteRequest {
                    max_slope_deg: 0.,
                    ..req
                }
            )
            .is_err()
        );
        let zero = TerrainRouteRequest {
            start: [16., 2.75, 24.],
            goal: [16., 2.75, 24.],
            max_snap: 0.,
            max_waypoints: 1,
            ..req
        };
        assert_eq!(query(&valid, &zero)?.waypoints, vec![[16., 2.75, 24.]]);
        let off = TerrainRouteRequest {
            start: [16., 2.76, 24.],
            ..zero
        };
        assert!(query(&valid, &off).is_err());
        let oversized = fixture(&[([0, 0], 3, 4096., A.to_vec())], 8192.)?;
        assert!(
            query_pak_terrain_route(
                &oversized.0,
                [4096., 2., 4096.],
                cfg.stream_budget_bytes,
                &req
            )
            .unwrap_err()
            .to_string()
            .contains("extent limit")
        );
        println!(
            "actual typed route rejected sub-weld seam height mismatch, unequal resolution, tolerated overlap, diagonal-only disconnected, no-world/no-Active, extent, invalid snap and graph/output/slope caps; zero snap exact only"
        );
        Ok(())
    }
}
