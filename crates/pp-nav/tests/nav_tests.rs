#![forbid(unsafe_code)]

use std::ffi::c_void;
use std::mem::{align_of, offset_of, size_of};

use pp_base::{EngineError, EngineResult, Vec3};
use pp_nav::{
    NAV_C_ABI_VERSION, NavAgentParams, NavBackend, NavBackendKind, NavBuildConfig, NavCAbiVTable,
    NavCrowd, NavPolyDesc, NavStatus, build_navmesh_from_triangles,
};
use proptest::prelude::*;

/// Helper appending a walkable CCW quad (`+Y` normal) given corners in order:
/// `a` (back-left), `b` (front-left), `c` (front-right), `d` (back-right).
fn push_quad(
    positions: &mut Vec<Vec3>,
    indices: &mut Vec<u32>,
    a: Vec3,
    b: Vec3,
    c: Vec3,
    d: Vec3,
) {
    let base = positions.len() as u32;
    positions.extend_from_slice(&[a, b, c, d]);
    // CCW when viewed from +Y: (b - a) x (c - a) has +Y component when a->b->c turns left.
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Builds a flat rectangular grid of quads in the XZ plane at elevation `y`.
fn build_flat_grid(
    cols: u32,
    rows: u32,
    cell_size: f32,
    y: f32,
    config: NavBuildConfig,
) -> EngineResult<pp_nav::NavMesh3D> {
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let x0 = c as f32 * cell_size;
            let x1 = (c + 1) as f32 * cell_size;
            let z0 = r as f32 * cell_size;
            let z1 = (r + 1) as f32 * cell_size;
            push_quad(
                &mut positions,
                &mut indices,
                Vec3::new(x0, y, z0),
                Vec3::new(x0, y, z1),
                Vec3::new(x1, y, z1),
                Vec3::new(x1, y, z0),
            );
        }
    }
    build_navmesh_from_triangles(&positions, &indices, config)
}

/// Builds a stacked floor (`y = 0`) + bridge (`y = 3`) + ceiling underside (`y = 2.8`)
/// connected by two gentle ramps (`x` width = 2, length = 6, rise = 3 -> slope ~26.6 deg).
fn build_stacked_bridge_mesh() -> EngineResult<pp_nav::NavMesh3D> {
    let mut positions = Vec::new();
    let mut indices = Vec::new();

    // Lower floor split along x in [0, 10], z steps of 2.
    for z in 0..6 {
        let z0 = z as f32 * 2.0;
        let z1 = (z + 1) as f32 * 2.0;
        push_quad(
            &mut positions,
            &mut indices,
            Vec3::new(0.0, 0.0, z0),
            Vec3::new(0.0, 0.0, z1),
            Vec3::new(10.0, 0.0, z1),
            Vec3::new(10.0, 0.0, z0),
        );
    }
    // Matching apron quads on x in [10, 12], z in [0, 4], y = 0.
    for z in 0..2 {
        let z0 = z as f32 * 2.0;
        let z1 = (z + 1) as f32 * 2.0;
        push_quad(
            &mut positions,
            &mut indices,
            Vec3::new(10.0, 0.0, z0),
            Vec3::new(10.0, 0.0, z1),
            Vec3::new(12.0, 0.0, z1),
            Vec3::new(12.0, 0.0, z0),
        );
    }
    // Ramp climbing from z=4 (y=0) to z=10 (y=3) across x in [10, 12].
    // Slope: atan(3/6) = 26.57 degrees (walkable under 45 deg limit).
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(10.0, 0.0, 4.0),
        Vec3::new(10.0, 3.0, 10.0),
        Vec3::new(12.0, 3.0, 10.0),
        Vec3::new(12.0, 0.0, 4.0),
    );
    // Landing at y=3, x in [10, 12], z in [10, 12].
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(10.0, 3.0, 10.0),
        Vec3::new(10.0, 3.0, 12.0),
        Vec3::new(12.0, 3.0, 12.0),
        Vec3::new(12.0, 3.0, 10.0),
    );
    // Elevated bridge directly above lower floor: x in [2, 10], z in [10, 12], y = 3.
    for seg in (2..10).step_by(2) {
        let x0 = seg as f32;
        let x1 = (seg + 2) as f32;
        push_quad(
            &mut positions,
            &mut indices,
            Vec3::new(x0, 3.0, 10.0),
            Vec3::new(x0, 3.0, 12.0),
            Vec3::new(x1, 3.0, 12.0),
            Vec3::new(x1, 3.0, 10.0),
        );
    }
    // Downward-facing bridge underside (must be excluded by slope filter).
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(2.0, 2.8, 10.0),
        Vec3::new(10.0, 2.8, 10.0),
        Vec3::new(10.0, 2.8, 12.0),
        Vec3::new(2.0, 2.8, 12.0),
    );

    build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default())
}

extern "C" fn dummy_poly_count(_ctx: *const c_void) -> u32 {
    0
}

extern "C" fn dummy_find_nearest(
    _ctx: *const c_void,
    _query_pos: *const [f32; 3],
    _max_distance: f32,
    _out_poly_index: *mut u32,
    _out_closest: *mut [f32; 3],
) -> NavStatus {
    NavStatus::NotFound
}

extern "C" fn dummy_sample_height(
    _ctx: *const c_void,
    _poly_index: u32,
    _xz_pos: *const [f32; 2],
    _out_height: *mut f32,
) -> NavStatus {
    NavStatus::NotFound
}

extern "C" fn dummy_find_path(
    _ctx: *const c_void,
    _start: *const [f32; 3],
    _goal: *const [f32; 3],
    _out_waypoints: *mut [f32; 3],
    _max_waypoints: u32,
    _out_count: *mut u32,
) -> NavStatus {
    NavStatus::Unsupported
}

#[test]
fn c_abi_layouts_and_vtable_contract() {
    assert_eq!(size_of::<NavBackendKind>(), 4);
    assert_eq!(align_of::<NavBackendKind>(), 4);
    assert_eq!(NavBackendKind::Builtin as u32, 0);
    assert_eq!(NavBackendKind::Recast as u32, 1);

    assert_eq!(size_of::<NavStatus>(), 4);
    assert_eq!(align_of::<NavStatus>(), 4);
    assert_eq!(NavStatus::Ok as u32, 0);
    assert_eq!(NavStatus::NotFound as u32, 1);
    assert_eq!(NavStatus::InvalidArgument as u32, 2);
    assert_eq!(NavStatus::BufferTooSmall as u32, 3);
    assert_eq!(NavStatus::Unsupported as u32, 4);
    assert_eq!(NavStatus::InternalError as u32, 5);

    assert_eq!(size_of::<NavPolyDesc>(), 40);
    assert_eq!(align_of::<NavPolyDesc>(), 4);
    assert_eq!(offset_of!(NavPolyDesc, index), 0);
    assert_eq!(offset_of!(NavPolyDesc, vertex_count), 4);
    assert_eq!(offset_of!(NavPolyDesc, area_id), 8);
    assert_eq!(offset_of!(NavPolyDesc, flags), 12);
    assert_eq!(offset_of!(NavPolyDesc, center), 16);
    assert_eq!(offset_of!(NavPolyDesc, normal), 28);

    assert_eq!(size_of::<NavAgentParams>(), 32);
    assert_eq!(align_of::<NavAgentParams>(), 4);
    assert_eq!(offset_of!(NavAgentParams, radius), 0);
    assert_eq!(offset_of!(NavAgentParams, height), 4);
    assert_eq!(offset_of!(NavAgentParams, max_speed), 8);
    assert_eq!(offset_of!(NavAgentParams, max_acceleration), 12);
    assert_eq!(offset_of!(NavAgentParams, separation_weight), 16);
    assert_eq!(offset_of!(NavAgentParams, arrival_tolerance), 20);
    assert_eq!(offset_of!(NavAgentParams, avoidance_horizon), 24);
    assert_eq!(offset_of!(NavAgentParams, flags), 28);

    let ptr_size = size_of::<usize>();
    assert_eq!(size_of::<NavCAbiVTable>(), 8 + 4 * ptr_size);
    assert_eq!(align_of::<NavCAbiVTable>(), ptr_size.max(4));
    assert_eq!(offset_of!(NavCAbiVTable, abi_version), 0);
    assert_eq!(offset_of!(NavCAbiVTable, backend_kind), 4);
    assert_eq!(offset_of!(NavCAbiVTable, poly_count), 8);
    assert_eq!(offset_of!(NavCAbiVTable, find_nearest_poly), 8 + ptr_size);
    assert_eq!(offset_of!(NavCAbiVTable, sample_height), 8 + 2 * ptr_size);
    assert_eq!(offset_of!(NavCAbiVTable, find_path), 8 + 3 * ptr_size);

    let empty = NavCAbiVTable::empty(NavBackendKind::Recast);
    assert_eq!(empty.abi_version, NAV_C_ABI_VERSION);
    assert_eq!(empty.backend_kind, NavBackendKind::Recast);
    assert!(!empty.is_complete());

    let wired = NavCAbiVTable {
        abi_version: NAV_C_ABI_VERSION,
        backend_kind: NavBackendKind::Builtin,
        poly_count: Some(dummy_poly_count),
        find_nearest_poly: Some(dummy_find_nearest),
        sample_height: Some(dummy_sample_height),
        find_path: Some(dummy_find_path),
    };
    assert!(wired.is_complete());
}

#[test]
fn slope_filtering_rejects_walls_and_ceilings() {
    let mut positions = Vec::new();
    let mut indices = Vec::new();

    // 1) Flat walkable quad (0 deg slope) -> 2 tris.
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 2.0),
        Vec3::new(2.0, 0.0, 2.0),
        Vec3::new(2.0, 0.0, 0.0),
    );
    // 2) Walkable 30 deg ramp -> 2 tris.
    let ramp_y = 2.0 * 30.0_f32.to_radians().tan();
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(0.0, 0.0, 2.0),
        Vec3::new(0.0, ramp_y, 4.0),
        Vec3::new(2.0, ramp_y, 4.0),
        Vec3::new(2.0, 0.0, 2.0),
    );
    // 3) Steep 60 deg slope -> rejected.
    let steep_y = 2.0 * 60.0_f32.to_radians().tan();
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(0.0, 0.0, 6.0),
        Vec3::new(0.0, steep_y, 8.0),
        Vec3::new(2.0, steep_y, 8.0),
        Vec3::new(2.0, 0.0, 6.0),
    );
    // 4) Vertical wall (90 deg) -> rejected.
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(4.0, 0.0, 0.0),
        Vec3::new(4.0, 2.0, 0.0),
        Vec3::new(4.0, 2.0, 2.0),
        Vec3::new(4.0, 0.0, 2.0),
    );
    // 5) Downward-facing ceiling (-Y normal) -> rejected.
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(0.0, 3.0, 0.0),
        Vec3::new(2.0, 3.0, 0.0),
        Vec3::new(2.0, 3.0, 2.0),
        Vec3::new(0.0, 3.0, 2.0),
    );

    let mesh = build_navmesh_from_triangles(
        &positions,
        &indices,
        NavBuildConfig {
            max_slope_deg: 45.0,
            weld_tolerance: 1e-3,
            area_id: 7,
        },
    );
    assert!(mesh.is_ok());
    let Ok(mesh) = mesh else { return };

    assert_eq!(mesh.poly_count(), 4);
    for poly in mesh.polys() {
        assert!(poly.normal.y >= 45.0_f32.to_radians().cos() - 1e-5);
        assert_eq!(poly.area_id, 7);
        let desc = poly.to_abi_desc();
        assert_eq!(desc.index, poly.index);
        assert_eq!(desc.vertex_count, 3);
        assert_eq!(desc.area_id, 7);
    }

    // Invalid configs must return InvalidArgument.
    assert!(matches!(
        build_navmesh_from_triangles(
            &positions,
            &indices,
            NavBuildConfig {
                max_slope_deg: 90.0,
                ..NavBuildConfig::default()
            }
        ),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        build_navmesh_from_triangles(
            &positions,
            &indices,
            NavBuildConfig {
                weld_tolerance: 0.0,
                ..NavBuildConfig::default()
            }
        ),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        build_navmesh_from_triangles(&positions, &[0, 1], NavBuildConfig::default()),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        build_navmesh_from_triangles(&positions, &[0, 1, 999], NavBuildConfig::default()),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        build_navmesh_from_triangles(
            &[Vec3::new(f32::NAN, 0.0, 0.0), Vec3::X, Vec3::Z],
            &[0, 1, 2],
            NavBuildConfig::default()
        ),
        Err(EngineError::InvalidArgument(_))
    ));
}

#[test]
fn stacked_bridge_layers_stay_distinct_and_connect_via_ramp() {
    let mesh = build_stacked_bridge_mesh();
    assert!(mesh.is_ok());
    let Ok(mesh) = mesh else { return };

    // 6 floor quads + 2 apron quads + 1 ramp quad + 1 landing quad + 4 bridge quads = 14 quads = 28 tris.
    // The downward underside quad at y = 2.8 must be rejected.
    assert_eq!(mesh.poly_count(), 28);

    // Query directly on the lower floor underneath the bridge vs. on top of the bridge.
    let floor_hit = mesh.find_nearest_poly(Vec3::new(5.0, 0.2, 11.0), 2.0);
    let bridge_hit = mesh.find_nearest_poly(Vec3::new(5.0, 3.1, 11.0), 2.0);
    assert!(floor_hit.is_some());
    assert!(bridge_hit.is_some());
    let (Some((floor_poly, floor_pt)), Some((bridge_poly, bridge_pt))) = (floor_hit, bridge_hit)
    else {
        return;
    };

    assert_ne!(floor_poly, bridge_poly);
    assert!((floor_pt.y - 0.0).abs() < 1e-4);
    assert!((bridge_pt.y - 3.0).abs() < 1e-4);

    assert_eq!(
        mesh.sample_height(floor_poly, Vec3::new(5.0, 0.0, 11.0)),
        Some(0.0)
    );
    assert_eq!(
        mesh.sample_height(bridge_poly, Vec3::new(5.0, 3.0, 11.0)),
        Some(3.0)
    );

    // Verify path from under the bridge (y=0) routes out, across apron, up ramp, to bridge top (y=3).
    let path = mesh.find_path(Vec3::new(5.0, 0.0, 11.0), Vec3::new(5.0, 3.0, 11.0));
    assert!(path.is_ok());
    let Ok(path) = path else { return };
    assert!(
        path.len() >= 4,
        "expected smooth multi-layer path, got {path:?}"
    );
    let first = path.first().copied();
    let last = path.last().copied();
    assert!(first.is_some_and(|p| p.distance(Vec3::new(5.0, 0.0, 11.0)) < 1e-3));
    assert!(last.is_some_and(|p| p.distance(Vec3::new(5.0, 3.0, 11.0)) < 1e-3));

    // Ensure the path actually traverses the ramp (x >= 10) and rises monotonically to y = 3.
    assert!(path.iter().any(|p| p.x >= 9.99));
    assert!(
        path.iter().any(|p| p.y > 0.5 && p.y < 2.5)
            || path.windows(2).any(|w| w[0].y < 0.1 && w[1].y > 2.9)
    );
    let max_y = path.iter().fold(f32::NEG_INFINITY, |acc, p| acc.max(p.y));
    let min_y = path.iter().fold(f32::INFINITY, |acc, p| acc.min(p.y));
    assert!(min_y >= -1e-4 && max_y <= 3.0 + 1e-4);

    // Sample midpoint on the ramp surface.
    let ramp_hit = mesh.find_nearest_poly(Vec3::new(11.0, 1.5, 7.0), 1.0);
    assert!(ramp_hit.is_some());
    if let Some((ramp_poly, _)) = ramp_hit {
        let h = mesh.sample_height(ramp_poly, Vec3::new(11.0, 0.0, 7.0));
        assert!(h.is_some_and(|y| (y - 1.5).abs() < 1e-3));
    }
}

#[test]
fn astar_and_ssfa_smooth_open_and_l_shaped_corridors() {
    let grid = build_flat_grid(6, 6, 2.0, 0.0, NavBuildConfig::default());
    assert!(grid.is_ok());
    let Ok(grid) = grid else { return };

    // On an open flat grid, SSFA collapses the entire diagonal corridor to [start, goal].
    let start = Vec3::new(0.5, 0.0, 0.5);
    let goal = Vec3::new(11.5, 0.0, 11.5);
    let path = grid.find_path(start, goal);
    assert!(path.is_ok());
    let Ok(path) = path else { return };
    assert_eq!(
        path.len(),
        2,
        "open grid should funnel to 2 waypoints: {path:?}"
    );
    assert!(path[0].distance(start) < 1e-4);
    assert!(path[1].distance(goal) < 1e-4);

    // Build an L-shaped corridor with a sharp 90-degree inner corner at (4, 0, 4).
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    for x in 0..5 {
        let x0 = x as f32 * 2.0;
        let x1 = (x + 1) as f32 * 2.0;
        push_quad(
            &mut positions,
            &mut indices,
            Vec3::new(x0, 0.0, 0.0),
            Vec3::new(x0, 0.0, 4.0),
            Vec3::new(x1, 0.0, 4.0),
            Vec3::new(x1, 0.0, 0.0),
        );
    }
    for z in 2..6 {
        let z0 = z as f32 * 2.0;
        let z1 = (z + 1) as f32 * 2.0;
        for x in 2..4 {
            let x0 = x as f32 * 2.0;
            let x1 = (x + 1) as f32 * 2.0;
            push_quad(
                &mut positions,
                &mut indices,
                Vec3::new(x0, 0.0, z0),
                Vec3::new(x0, 0.0, z1),
                Vec3::new(x1, 0.0, z1),
                Vec3::new(x1, 0.0, z0),
            );
        }
    }
    let l_mesh = build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default());
    assert!(l_mesh.is_ok());
    let Ok(l_mesh) = l_mesh else { return };

    let l_start = Vec3::new(0.5, 0.0, 1.0);
    let l_goal = Vec3::new(6.0, 0.0, 11.5);
    let l_path = l_mesh.find_path(l_start, l_goal);
    assert!(l_path.is_ok());
    let Ok(l_path) = l_path else { return };
    assert_eq!(
        l_path.len(),
        3,
        "L-corridor should hug inner corner: {l_path:?}"
    );
    assert!(l_path[0].distance(l_start) < 1e-4);
    assert!(l_path[1].distance(Vec3::new(4.0, 0.0, 4.0)) < 1e-3);
    assert!(l_path[2].distance(l_goal) < 1e-4);

    // Disconnected islands must return NotFound.
    push_quad(
        &mut positions,
        &mut indices,
        Vec3::new(30.0, 0.0, 30.0),
        Vec3::new(30.0, 0.0, 34.0),
        Vec3::new(34.0, 0.0, 34.0),
        Vec3::new(34.0, 0.0, 30.0),
    );
    let split = build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default());
    assert!(split.is_ok());
    if let Ok(split) = split {
        assert!(matches!(
            split.find_path(Vec3::new(1.0, 0.0, 1.0), Vec3::new(32.0, 0.0, 32.0)),
            Err(EngineError::NotFound(_))
        ));
    }
}

#[test]
fn crowd_head_on_avoidance_and_arrival() {
    let arena = build_flat_grid(8, 8, 2.0, 0.0, NavBuildConfig::default());
    assert!(arena.is_ok());
    let Ok(arena) = arena else { return };

    let mut crowd = NavCrowd::new();
    let params = NavAgentParams {
        radius: 0.5,
        max_speed: 3.5,
        max_acceleration: 14.0,
        separation_weight: 2.5,
        arrival_tolerance: 0.3,
        avoidance_horizon: 1.8,
        ..NavAgentParams::default()
    };

    let Ok(a) = crowd.add_agent(Vec3::new(2.0, 0.0, 8.0), params) else {
        return;
    };
    let Ok(b) = crowd.add_agent(Vec3::new(14.0, 0.0, 8.0), params) else {
        return;
    };

    assert!(
        crowd
            .set_target(a, Vec3::new(14.0, 0.0, 8.0), &arena)
            .is_ok()
    );
    assert!(
        crowd
            .set_target(b, Vec3::new(2.0, 0.0, 8.0), &arena)
            .is_ok()
    );

    let mut min_dist = f32::INFINITY;
    let mut max_lateral = 0.0_f32;
    let dt = 1.0 / 60.0;

    for _ in 0..420 {
        assert!(crowd.update(dt, &arena).is_ok());
        if let (Some(ag_a), Some(ag_b)) = (crowd.get_agent(a), crowd.get_agent(b)) {
            let d = (ag_a.position.x - ag_b.position.x).hypot(ag_a.position.z - ag_b.position.z);
            min_dist = min_dist.min(d);
            max_lateral = max_lateral
                .max((ag_a.position.z - 8.0).abs())
                .max((ag_b.position.z - 8.0).abs());
            if ag_a.arrived && ag_b.arrived {
                break;
            }
        }
    }

    let (Some(ag_a), Some(ag_b)) = (crowd.get_agent(a), crowd.get_agent(b)) else {
        return;
    };
    assert!(ag_a.arrived, "agent A did not arrive: {:?}", ag_a.position);
    assert!(ag_b.arrived, "agent B did not arrive: {:?}", ag_b.position);
    assert!(
        min_dist >= params.radius * 2.0 - 1e-3,
        "agents overlapped: min_dist = {min_dist}"
    );
    assert!(
        max_lateral > 0.25,
        "agents failed to deflect laterally when passing head-on: max_lateral = {max_lateral}"
    );
}

#[test]
fn crowd_four_way_crossing_and_multi_layer_elevation_tracking() {
    let arena = build_flat_grid(8, 8, 2.0, 0.0, NavBuildConfig::default());
    assert!(arena.is_ok());
    let Ok(arena) = arena else { return };

    let mut crowd = NavCrowd::new();
    let params = NavAgentParams {
        radius: 0.45,
        max_speed: 3.5,
        max_acceleration: 14.0,
        arrival_tolerance: 0.35,
        ..NavAgentParams::default()
    };
    let starts = [
        Vec3::new(2.0, 0.0, 2.0),
        Vec3::new(14.0, 0.0, 2.0),
        Vec3::new(2.0, 0.0, 14.0),
        Vec3::new(14.0, 0.0, 14.0),
    ];
    let goals = [
        Vec3::new(14.0, 0.0, 14.0),
        Vec3::new(2.0, 0.0, 14.0),
        Vec3::new(14.0, 0.0, 2.0),
        Vec3::new(2.0, 0.0, 2.0),
    ];

    let mut handles = Vec::new();
    for (s, g) in starts.into_iter().zip(goals) {
        let Ok(h) = crowd.add_agent(s, params) else {
            return;
        };
        assert!(crowd.set_target(h, g, &arena).is_ok());
        handles.push(h);
    }

    for _ in 0..600 {
        assert!(crowd.update(1.0 / 60.0, &arena).is_ok());
        for i in 0..handles.len() {
            for j in (i + 1)..handles.len() {
                if let (Some(ai), Some(aj)) =
                    (crowd.get_agent(handles[i]), crowd.get_agent(handles[j]))
                {
                    let d = (ai.position.x - aj.position.x).hypot(ai.position.z - aj.position.z);
                    assert!(
                        d >= params.radius * 2.0 - 1e-3,
                        "overlap {d} between {i} and {j}"
                    );
                }
            }
        }
        if handles
            .iter()
            .all(|&h| crowd.get_agent(h).is_some_and(|a| a.arrived))
        {
            break;
        }
    }
    assert!(
        handles
            .iter()
            .all(|&h| crowd.get_agent(h).is_some_and(|a| a.arrived))
    );

    // Multi-layer elevation tracking: walk an agent up the ramp onto the bridge.
    let bridge = build_stacked_bridge_mesh();
    assert!(bridge.is_ok());
    let Ok(bridge) = bridge else { return };

    let mut bridge_crowd = NavCrowd::new();
    let Ok(climber) = bridge_crowd.add_agent(Vec3::new(11.0, 0.0, 2.0), params) else {
        return;
    };
    let Ok(walker_below) = bridge_crowd.add_agent(Vec3::new(5.0, 0.0, 11.0), params) else {
        return;
    };
    assert!(
        bridge_crowd
            .set_target(climber, Vec3::new(5.0, 3.0, 11.0), &bridge)
            .is_ok()
    );

    let mut saw_mid_ramp_height = false;
    for _ in 0..600 {
        assert!(bridge_crowd.update(1.0 / 60.0, &bridge).is_ok());
        if let Some(c) = bridge_crowd.get_agent(climber) {
            if c.position.y > 0.75 && c.position.y < 2.25 {
                saw_mid_ramp_height = true;
            }
            if c.arrived {
                break;
            }
        }
    }
    let (Some(climber_end), Some(below_end)) = (
        bridge_crowd.get_agent(climber),
        bridge_crowd.get_agent(walker_below),
    ) else {
        return;
    };
    assert!(
        saw_mid_ramp_height,
        "climber never sampled mid-ramp elevation"
    );
    assert!(climber_end.arrived);
    assert!((climber_end.position.y - 3.0).abs() < 1e-2);
    assert!((below_end.position.y - 0.0).abs() < 1e-2);

    // Removing an agent invalidates its handle.
    assert!(bridge_crowd.remove_agent(walker_below).is_some());
    assert!(bridge_crowd.get_agent(walker_below).is_none());
    assert!(matches!(
        bridge_crowd.clear_target(walker_below),
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        bridge_crowd.update(-0.1, &bridge),
        Err(EngineError::InvalidArgument(_))
    ));
}

#[test]
fn nav_backend_trait_object_is_swappable() {
    struct MockRecastBackend;
    impl NavBackend for MockRecastBackend {
        fn poly_count(&self) -> usize {
            1
        }
        fn find_nearest_poly(&self, point: Vec3, _max_distance: f32) -> Option<(u32, Vec3)> {
            Some((0, Vec3::new(point.x, 1.0, point.z)))
        }
        fn sample_height(&self, _poly_index: u32, _pos: Vec3) -> Option<f32> {
            Some(1.0)
        }
        fn find_path(&self, start: Vec3, goal: Vec3) -> EngineResult<Vec<Vec3>> {
            Ok(vec![
                Vec3::new(start.x, 1.0, start.z),
                Vec3::new(goal.x, 1.0, goal.z),
            ])
        }
    }

    let backend: Box<dyn NavBackend> = Box::new(MockRecastBackend);
    assert_eq!(backend.poly_count(), 1);
    let path = backend.find_path(Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0));
    assert!(path.is_ok());
    if let Ok(path) = path {
        assert_eq!(
            path,
            vec![Vec3::new(0.0, 1.0, 0.0), Vec3::new(4.0, 1.0, 0.0)]
        );
    }
}

proptest! {
    #[test]
    fn random_grid_paths_are_finite_and_bounded(
        sx in 0.2_f32..9.8_f32,
        sz in 0.2_f32..9.8_f32,
        gx in 0.2_f32..9.8_f32,
        gz in 0.2_f32..9.8_f32,
    ) {
        let mesh = build_flat_grid(5, 5, 2.0, 0.5, NavBuildConfig::default());
        prop_assert!(mesh.is_ok());
        if let Ok(mesh) = mesh {
            let start = Vec3::new(sx, 0.5, sz);
            let goal = Vec3::new(gx, 0.5, gz);
            let path = mesh.find_path(start, goal);
            prop_assert!(path.is_ok());
            if let Ok(path) = path {
                prop_assert!(!path.is_empty());
                for pt in &path {
                    prop_assert!(pt.is_finite());
                    prop_assert!((pt.y - 0.5).abs() < 1e-4);
                }
                prop_assert!(path[path.len() - 1].distance(goal) < 1e-3);
            }
        }
    }
}

#[test]
fn obstacle_carving_is_reversible_and_layer_local() -> EngineResult<()> {
    let mut mesh = build_stacked_bridge_mesh()?;
    let lower = Vec3::new(5.0, 0.0, 11.0);
    let upper = Vec3::new(5.0, 3.0, 11.0);
    let before = mesh.find_nearest_poly(lower, 0.01);
    assert!(before.is_some());
    assert!(mesh.find_nearest_poly(upper, 0.01).is_some());
    mesh.set_obstacles(&[(lower, 0.5, 1.5)])?;
    assert!(mesh.find_nearest_poly(lower, 0.01).is_none());
    assert!(mesh.find_nearest_poly(upper, 0.01).is_some());
    assert!(mesh.set_obstacles(&[(lower, f32::NAN, 1.0)]).is_err());
    assert!(mesh.find_nearest_poly(lower, 0.01).is_none());
    mesh.set_obstacles(&[])?;
    assert_eq!(mesh.find_nearest_poly(lower, 0.01), before);
    Ok(())
}
#[test]
fn carved_strip_blocks_corridor_until_cleared() -> EngineResult<()> {
    let mut mesh = build_flat_grid(7, 1, 1.0, 0.0, NavBuildConfig::default())?;
    let a = Vec3::new(0.25, 0.0, 0.5);
    let b = Vec3::new(6.75, 0.0, 0.5);
    let path = mesh.find_path(a, b)?;
    mesh.set_obstacles(&[(Vec3::new(3.5, 0.0, 0.5), 0.25, 1.0)])?;
    assert!(mesh.find_path(a, b).is_err());
    mesh.set_obstacles(&[])?;
    assert_eq!(mesh.find_path(a, b)?, path);
    Ok(())
}

#[test]
fn bake_rejects_overflow_and_duplicate_faces() {
    for (v, indices) in [
        (
            [Vec3::ZERO, Vec3::Z * f32::MAX, Vec3::X * f32::MAX],
            vec![0, 1, 2],
        ),
        ([Vec3::ZERO, Vec3::Z, Vec3::X], vec![0, 1, 2, 1, 2, 0]),
    ] {
        assert!(build_navmesh_from_triangles(&v, &indices, NavBuildConfig::default()).is_err());
    }
}

#[test]
fn crowd_replays_1024_agents_on_two_decks() -> EngineResult<()> {
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    for y in [0.0, 5.0] {
        push_quad(
            &mut positions,
            &mut indices,
            Vec3::new(0.0, y, 0.0),
            Vec3::new(0.0, y, 128.0),
            Vec3::new(128.0, y, 128.0),
            Vec3::new(128.0, y, 0.0),
        );
    }
    let mesh = build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default())?;
    let replay = || -> EngineResult<u64> {
        let mut crowd = NavCrowd::new();
        let params = NavAgentParams {
            radius: 0.25,
            max_speed: 3.0,
            max_acceleration: 12.0,
            avoidance_horizon: 0.5,
            ..Default::default()
        };
        let mut handles = Vec::new();
        for deck in [0.0, 5.0] {
            for row in 0..32 {
                for column in 0..16 {
                    let x = 2.0 + 8.0 * column as f32;

                    let side = if row % 2 == 0 { 1.0 } else { -1.0 };
                    let center = Vec3::new(x + 2.0, deck, 4.0 + 8.0 * (row / 2) as f32);
                    let start = center - Vec3::X * (side * 1.5);
                    let h = crowd.add_agent(start, params)?;
                    handles.push(h);
                    crowd.set_target(h, center + Vec3::X * (side * 1.5), &mesh)?;
                }
            }
        }
        let mut digest = 0u64;
        for _ in 0..180 {
            crowd.update(1.0 / 60.0, &mesh)?;
            for row_pair in handles.as_chunks::<32>().0 {
                for i in 0..16 {
                    let left = crowd.get_agent(row_pair[i]).expect("live");
                    let right = crowd.get_agent(row_pair[i + 16]).expect("live");
                    assert!(left.position.distance(right.position) >= 2.0 * params.radius - 0.0001);
                }
            }
            for (_, agent) in crowd.iter() {
                assert!(agent.position.is_finite());
                assert!((agent.position.y - agent.target.expect("target").y).abs() < 1e-4);
                for value in agent.position.to_array() {
                    digest = pp_base::hash::fnv1a_64_extend(digest, &value.to_le_bytes());
                }
            }
        }
        assert_eq!(crowd.iter().filter(|(_, a)| a.arrived).count(), 1024);
        Ok(digest)
    };
    assert_eq!(replay()?, replay()?);
    Ok(())
}

#[test]
fn bounded_surface_path_uses_existing_corridor_without_changing_default_snap() -> EngineResult<()> {
    let mesh = build_flat_grid(3, 1, 2., 0., NavBuildConfig::default())?;
    let start = Vec3::new(0.5, 0., 0.5);
    let goal = Vec3::new(5.5, 0., 1.5);
    let distant = Vec3::new(-100., 3., 1.);
    let legacy = mesh.find_path(distant, goal)?;
    assert!(
        mesh.find_surface_path_bounded(distant, goal, 0.1, 32)
            .is_err()
    );
    assert_eq!(mesh.find_path(distant, goal)?, legacy);
    let bounded = mesh.find_surface_path_bounded(start, goal, 0., 32)?;
    assert_eq!(bounded.first(), Some(&start));
    assert_eq!(bounded.last(), Some(&goal));
    assert!(bounded.len() > 2);
    assert!(
        bounded
            .iter()
            .all(|p| p.y == 0. && p.x >= 0. && p.x <= 6. && p.z >= 0. && p.z <= 2.)
    );
    assert_eq!(
        mesh.find_surface_path_bounded(start, goal, 0., 32)?,
        bounded
    );
    assert!(matches!(
        mesh.find_surface_path_bounded(start, goal, 0., bounded.len() - 1),
        Err(EngineError::OutOfCapacity(_))
    ));
    assert_eq!(
        mesh.find_surface_path_bounded(start, start, 0., 1)?,
        vec![start]
    );
    assert!(
        mesh.find_surface_path_bounded(start, goal, f32::INFINITY, 32)
            .is_err()
    );
    assert!(
        mesh.find_surface_path_bounded(start, goal, -0.1, 32)
            .is_err()
    );
    assert!(mesh.find_surface_path_bounded(start, goal, 0., 0).is_err());
    let tiny = start + Vec3::Y * 1e-30;
    assert!(mesh.find_nearest_poly(tiny, 0.).is_some()); // old f32 squared underflow
    assert!(mesh.find_surface_path_bounded(tiny, goal, 0., 32).is_err());
    println!(
        "actual old infinity snap retained; bounded rejection and deterministic {}-point portal route, output cap/zero snap/invalid checks",
        bounded.len()
    );
    Ok(())
}
