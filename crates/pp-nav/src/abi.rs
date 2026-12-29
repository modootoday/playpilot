//! C-ABI-ready descriptors and function-table seam for swappable navigation
//! backends such as the built-in 3D navmesh or an external Recast integration.

use core::ffi::c_void;

/// Current C-ABI contract version for [`NavCAbiVTable`].
pub const NAV_C_ABI_VERSION: u32 = 1;

/// Identifier for a concrete navigation backend implementation.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NavBackendKind {
    /// PlayPilot built-in 3D navmesh, A*, and SSFA funnel backend.
    #[default]
    Builtin = 0,
    /// External Recast/Detour-compatible backend wired through [`NavCAbiVTable`].
    Recast = 1,
}

/// Result status code returned across the C-ABI navigation boundary.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NavStatus {
    /// Operation succeeded.
    #[default]
    Ok = 0,
    /// No matching polygon or path was found.
    NotFound = 1,
    /// One or more arguments were invalid or null.
    InvalidArgument = 2,
    /// Caller-supplied output buffer was too small for the result.
    BufferTooSmall = 3,
    /// The backend does not support the requested operation.
    Unsupported = 4,
    /// An internal backend failure occurred.
    InternalError = 5,
}

/// C-ABI descriptor summarizing a single navigation polygon.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NavPolyDesc {
    /// Stable polygon index within the owning navmesh.
    pub index: u32,
    /// Number of vertices in the polygon (3 for triangular meshes).
    pub vertex_count: u32,
    /// Engine-defined navigation area identifier.
    pub area_id: u32,
    /// Bitmask of polygon traversal flags.
    pub flags: u32,
    /// Polygon centroid in 3D world space `[x, y, z]`.
    pub center: [f32; 3],
    /// Upward-facing unit surface normal `[nx, ny, nz]`.
    pub normal: [f32; 3],
}

/// C-ABI steering and collision parameters for a crowd navigation agent.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavAgentParams {
    /// Horizontal bounding radius in meters.
    pub radius: f32,
    /// Vertical height in meters (used to separate stacked layers).
    pub height: f32,
    /// Maximum horizontal movement speed in meters per second.
    pub max_speed: f32,
    /// Maximum horizontal acceleration in meters per second squared.
    pub max_acceleration: f32,
    /// Multiplier for pairwise separation steering forces.
    pub separation_weight: f32,
    /// Distance threshold for considering a target reached.
    pub arrival_tolerance: f32,
    /// Predictive time horizon in seconds for velocity-obstacle avoidance.
    pub avoidance_horizon: f32,
    /// Reserved agent capability or filter flags.
    pub flags: u32,
}

impl Default for NavAgentParams {
    fn default() -> Self {
        Self {
            radius: 0.4,
            height: 1.8,
            max_speed: 3.5,
            max_acceleration: 12.0,
            separation_weight: 2.0,
            arrival_tolerance: 0.25,
            avoidance_horizon: 1.5,
            flags: 0,
        }
    }
}

/// C-ABI function pointer returning the number of polygons in a nav backend.
pub type NavPolyCountFn = unsafe extern "C" fn(ctx: *const c_void) -> u32;

/// C-ABI function pointer finding the nearest polygon and snapped point to `query_pos`.
pub type NavFindNearestPolyFn = unsafe extern "C" fn(
    ctx: *const c_void,
    query_pos: *const [f32; 3],
    max_distance: f32,
    out_poly_index: *mut u32,
    out_closest: *mut [f32; 3],
) -> NavStatus;

/// C-ABI function pointer sampling the surface height on `poly_index` at `xz_pos`.
pub type NavSampleHeightFn = unsafe extern "C" fn(
    ctx: *const c_void,
    poly_index: u32,
    xz_pos: *const [f32; 2],
    out_height: *mut f32,
) -> NavStatus;

/// C-ABI function pointer computing a 3D waypoint path from `start` to `goal`.
pub type NavFindPathFn = unsafe extern "C" fn(
    ctx: *const c_void,
    start: *const [f32; 3],
    goal: *const [f32; 3],
    out_waypoints: *mut [f32; 3],
    max_waypoints: u32,
    out_count: *mut u32,
) -> NavStatus;

/// C-ABI virtual function table enabling runtime swapping between built-in and
/// external (e.g., Recast) navigation backends.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NavCAbiVTable {
    /// ABI version, expected to match [`NAV_C_ABI_VERSION`].
    pub abi_version: u32,
    /// Identifies the concrete backend backing this table.
    pub backend_kind: NavBackendKind,
    /// Optional callback returning polygon count.
    pub poly_count: Option<NavPolyCountFn>,
    /// Optional callback locating the nearest polygon to a 3D position.
    pub find_nearest_poly: Option<NavFindNearestPolyFn>,
    /// Optional callback sampling surface elevation on a specific polygon.
    pub sample_height: Option<NavSampleHeightFn>,
    /// Optional callback finding a smooth 3D path between two points.
    pub find_path: Option<NavFindPathFn>,
}

impl NavCAbiVTable {
    /// Constructs an empty vtable tagged with `backend_kind` and [`NAV_C_ABI_VERSION`].
    #[inline]
    pub const fn empty(backend_kind: NavBackendKind) -> Self {
        Self {
            abi_version: NAV_C_ABI_VERSION,
            backend_kind,
            poly_count: None,
            find_nearest_poly: None,
            sample_height: None,
            find_path: None,
        }
    }

    /// Returns `true` when the table matches [`NAV_C_ABI_VERSION`] and populates
    /// every required navigation callback.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.abi_version == NAV_C_ABI_VERSION
            && self.poly_count.is_some()
            && self.find_nearest_poly.is_some()
            && self.sample_height.is_some()
            && self.find_path.is_some()
    }
}

impl Default for NavCAbiVTable {
    fn default() -> Self {
        Self::empty(NavBackendKind::Builtin)
    }
}
