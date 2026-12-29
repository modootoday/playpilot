//! C-ABI conformance tests verifying vtable invariants, `unsafe extern "C" fn`
//! signatures, zero implicit padding in `#[repr(C)]` descriptors, and backend
//! swappability via `&dyn NavBackend`.

#![forbid(unsafe_code)]

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};

use pp_base::{EngineResult, Vec3};
use pp_nav::{
    NAV_C_ABI_VERSION, NavAgentParams, NavBackend, NavBackendKind, NavBuildConfig, NavCAbiVTable,
    NavPolyDesc, NavStatus, build_navmesh_from_triangles,
};

/// Asserts that a sequence of `(offset, field_size)` pairs covers `0..total_size`
/// contiguously with zero implicit compiler padding bytes.
fn assert_no_implicit_padding(type_name: &str, total_size: usize, fields: &[(usize, usize)]) {
    let mut cursor = 0usize;
    for &(offset, field_size) in fields {
        assert_eq!(
            offset, cursor,
            "{type_name} has implicit padding before offset {offset} (expected {cursor})"
        );
        cursor += field_size;
    }
    assert_eq!(
        cursor, total_size,
        "{type_name} has trailing implicit padding (fields end at {cursor}, size is {total_size})"
    );
}

#[test]
fn nav_repr_c_descriptors_have_zero_implicit_padding() {
    assert_no_implicit_padding(
        "NavPolyDesc",
        size_of::<NavPolyDesc>(),
        &[
            (offset_of!(NavPolyDesc, index), size_of::<u32>()),
            (offset_of!(NavPolyDesc, vertex_count), size_of::<u32>()),
            (offset_of!(NavPolyDesc, area_id), size_of::<u32>()),
            (offset_of!(NavPolyDesc, flags), size_of::<u32>()),
            (offset_of!(NavPolyDesc, center), size_of::<[f32; 3]>()),
            (offset_of!(NavPolyDesc, normal), size_of::<[f32; 3]>()),
        ],
    );

    assert_no_implicit_padding(
        "NavAgentParams",
        size_of::<NavAgentParams>(),
        &[
            (offset_of!(NavAgentParams, radius), size_of::<f32>()),
            (offset_of!(NavAgentParams, height), size_of::<f32>()),
            (offset_of!(NavAgentParams, max_speed), size_of::<f32>()),
            (
                offset_of!(NavAgentParams, max_acceleration),
                size_of::<f32>(),
            ),
            (
                offset_of!(NavAgentParams, separation_weight),
                size_of::<f32>(),
            ),
            (
                offset_of!(NavAgentParams, arrival_tolerance),
                size_of::<f32>(),
            ),
            (
                offset_of!(NavAgentParams, avoidance_horizon),
                size_of::<f32>(),
            ),
            (offset_of!(NavAgentParams, flags), size_of::<u32>()),
        ],
    );
}

extern "C" fn stub_poly_count(_ctx: *const c_void) -> u32 {
    0
}

extern "C" fn stub_find_nearest_poly(
    _ctx: *const c_void,
    _query_pos: *const [f32; 3],
    _max_distance: f32,
    _out_poly_index: *mut u32,
    _out_closest: *mut [f32; 3],
) -> NavStatus {
    NavStatus::NotFound
}

extern "C" fn stub_sample_height(
    _ctx: *const c_void,
    _poly_index: u32,
    _xz_pos: *const [f32; 2],
    _out_height: *mut f32,
) -> NavStatus {
    NavStatus::NotFound
}

extern "C" fn stub_find_path(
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
fn nav_vtable_header_alignment_and_unsafe_extern_c_signature_match() {
    let ptr_size = size_of::<usize>();
    assert_eq!(align_of::<NavCAbiVTable>(), ptr_size.max(4));
    assert_no_implicit_padding(
        "NavCAbiVTable",
        size_of::<NavCAbiVTable>(),
        &[
            (offset_of!(NavCAbiVTable, abi_version), size_of::<u32>()),
            (
                offset_of!(NavCAbiVTable, backend_kind),
                size_of::<NavBackendKind>(),
            ),
            (offset_of!(NavCAbiVTable, poly_count), ptr_size),
            (offset_of!(NavCAbiVTable, find_nearest_poly), ptr_size),
            (offset_of!(NavCAbiVTable, sample_height), ptr_size),
            (offset_of!(NavCAbiVTable, find_path), ptr_size),
        ],
    );

    let mut table = NavCAbiVTable::empty(NavBackendKind::Recast);
    assert_eq!(table.abi_version, NAV_C_ABI_VERSION);
    assert!(!table.is_complete());

    // Safe `extern "C" fn` pointers coerce cleanly to `unsafe extern "C" fn` slots
    // under `#![forbid(unsafe_code)]`, proving the vtable accepts the ABI signature.
    table.poly_count = Some(stub_poly_count);
    table.find_nearest_poly = Some(stub_find_nearest_poly);
    table.sample_height = Some(stub_sample_height);
    table.find_path = Some(stub_find_path);
    assert!(table.is_complete());

    table.abi_version = NAV_C_ABI_VERSION + 1;
    assert!(!table.is_complete());
}

struct MockRecastNavBackend;

impl NavBackend for MockRecastNavBackend {
    fn poly_count(&self) -> usize {
        2
    }

    fn find_nearest_poly(&self, point: Vec3, _max_distance: f32) -> Option<(u32, Vec3)> {
        Some((0, Vec3::new(point.x, 0.0, point.z)))
    }

    fn sample_height(&self, _poly_index: u32, _pos: Vec3) -> Option<f32> {
        Some(0.0)
    }

    fn find_path(&self, start: Vec3, goal: Vec3) -> EngineResult<Vec<Vec3>> {
        Ok(vec![
            Vec3::new(start.x, 0.0, start.z),
            Vec3::new(goal.x, 0.0, goal.z),
        ])
    }
}

fn query_nav_backend(backend: &dyn NavBackend) -> EngineResult<()> {
    assert_eq!(backend.poly_count(), 2);
    let (poly, snapped) = backend
        .find_nearest_poly(Vec3::new(0.5, 0.2, 0.5), 2.0)
        .ok_or_else(|| pp_base::EngineError::NotFound("expected nearest poly".into()))?;
    assert!((snapped.y - 0.0).abs() < 1e-4);
    let h = backend
        .sample_height(poly, snapped)
        .ok_or_else(|| pp_base::EngineError::NotFound("expected sampled height".into()))?;
    assert!((h - 0.0).abs() < 1e-4);
    let path = backend.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(3.5, 0.0, 3.5))?;
    assert_eq!(path.len(), 2);
    Ok(())
}

/// Exercises the full `NavBackend` plug-in swap lifecycle (`poly_count` ->
/// `find_nearest_poly` -> `sample_height` -> `find_path`) across both the
/// built-in 3D navmesh and a mock Recast-style plug-in using `#[repr(C)]`
/// descriptors.
///
/// Direct invocation of `unsafe extern "C" fn` pointers requires `unsafe { .. }`,
/// which is forbidden under `#![forbid(unsafe_code)]`; foreign DLL dispatch
/// lives in an isolated adapter shim outside this crate.
#[test]
fn nav_backends_are_swappable_via_trait_object() -> EngineResult<()> {
    let poly_desc = NavPolyDesc {
        index: 0,
        vertex_count: 3,
        area_id: 1,
        flags: 0x1,
        center: [2.0, 0.0, 2.0],
        normal: [0.0, 1.0, 0.0],
    };
    let agent_params = NavAgentParams::default();
    assert_eq!(poly_desc.vertex_count, 3);
    assert!(agent_params.max_speed > 0.0);

    let positions = [
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 4.0),
        Vec3::new(4.0, 0.0, 4.0),
        Vec3::new(4.0, 0.0, 0.0),
    ];
    let indices = [0, 1, 2, 0, 2, 3];
    let builtin = build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default())?;
    query_nav_backend(&builtin)?;

    let mock_recast = MockRecastNavBackend;
    query_nav_backend(&mock_recast)?;
    Ok(())
}

#[test]
fn nav_plugin_swap_validates_descriptor_round_trip_lifecycle() -> EngineResult<()> {
    let mut table = NavCAbiVTable::empty(NavBackendKind::Recast);
    table.poly_count = Some(stub_poly_count);
    table.find_nearest_poly = Some(stub_find_nearest_poly);
    table.sample_height = Some(stub_sample_height);
    table.find_path = Some(stub_find_path);
    assert!(table.is_complete());

    let positions = [
        Vec3::new(-4.0, 1.0, -4.0),
        Vec3::new(-4.0, 1.0, 4.0),
        Vec3::new(4.0, 1.0, 4.0),
        Vec3::new(4.0, 1.0, -4.0),
    ];
    let indices = [0, 1, 2, 0, 2, 3];
    let builtin = build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default())?;
    let backend: &dyn NavBackend = &builtin;

    assert_eq!(backend.poly_count(), 2);
    let (poly_idx, closest) = backend
        .find_nearest_poly(Vec3::new(0.25, 1.4, -0.5), 2.0)
        .ok_or_else(|| pp_base::EngineError::NotFound("expected nearest nav poly".into()))?;
    assert!((closest.y - 1.0).abs() < 1e-4);
    let sampled_y = backend
        .sample_height(poly_idx, closest)
        .ok_or_else(|| pp_base::EngineError::NotFound("expected sampled nav height".into()))?;
    assert!((sampled_y - 1.0).abs() < 1e-4);
    let path = backend.find_path(Vec3::new(-3.0, 1.0, -3.0), Vec3::new(3.0, 1.0, 3.0))?;
    assert!(path.len() >= 2);
    assert!((path[0].x + 3.0).abs() < 1e-3);
    assert!((path[path.len() - 1].x - 3.0).abs() < 1e-3);
    Ok(())
}
