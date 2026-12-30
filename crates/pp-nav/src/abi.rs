//! C-ABI-ready descriptors and function-table seam for swappable navigation
//! backends such as the built-in 3D navmesh or an external Recast integration.

use core::ffi::c_void;

use pp_base::{EngineError, EngineResult};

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

impl NavStatus {
    /// Returns `true` when the status represents success.
    #[inline]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Converts this status code into an [`EngineResult`].
    pub fn into_result(self, context: &str) -> EngineResult<()> {
        match self {
            Self::Ok => Ok(()),
            Self::NotFound => Err(EngineError::NotFound(context.to_owned())),
            Self::InvalidArgument => Err(EngineError::InvalidArgument(context.to_owned())),
            Self::BufferTooSmall => Err(EngineError::OutOfCapacity(context.to_owned())),
            Self::Unsupported => Err(EngineError::InvalidArgument(format!(
                "unsupported: {context}"
            ))),
            Self::InternalError => Err(EngineError::Internal(context.to_owned())),
        }
    }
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

impl NavPolyDesc {
    /// Validates polygon vertex count, finite centroid, and finite non-zero normal.
    pub fn validate(&self) -> EngineResult<()> {
        if self.vertex_count < 3 {
            return Err(EngineError::InvalidArgument(
                "nav polygon vertex_count must be >= 3".to_owned(),
            ));
        }
        if self.center.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "nav polygon center must be finite".to_owned(),
            ));
        }
        if self.normal.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "nav polygon normal must be finite".to_owned(),
            ));
        }
        let len_sq = self.normal[0] * self.normal[0]
            + self.normal[1] * self.normal[1]
            + self.normal[2] * self.normal[2];
        if len_sq <= 1.0e-12 || !len_sq.is_finite() {
            return Err(EngineError::InvalidArgument(
                "nav polygon normal must be non-zero".to_owned(),
            ));
        }
        Ok(())
    }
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

impl NavAgentParams {
    /// Validates all crowd steering and collision parameters.
    pub fn validate(&self) -> EngineResult<()> {
        if !self.radius.is_finite() || self.radius <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent radius must be finite and > 0".to_owned(),
            ));
        }
        if !self.height.is_finite() || self.height <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent height must be finite and > 0".to_owned(),
            ));
        }
        if !self.max_speed.is_finite() || self.max_speed <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent max_speed must be finite and > 0".to_owned(),
            ));
        }
        if !self.max_acceleration.is_finite() || self.max_acceleration <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent max_acceleration must be finite and > 0".to_owned(),
            ));
        }
        if !self.separation_weight.is_finite() || self.separation_weight < 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent separation_weight must be finite and >= 0".to_owned(),
            ));
        }
        if !self.arrival_tolerance.is_finite() || self.arrival_tolerance < 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent arrival_tolerance must be finite and >= 0".to_owned(),
            ));
        }
        if !self.avoidance_horizon.is_finite() || self.avoidance_horizon < 0.0 {
            return Err(EngineError::InvalidArgument(
                "nav agent avoidance_horizon must be finite and >= 0".to_owned(),
            ));
        }
        Ok(())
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

    /// Validates header ABI version and presence of every required callback slot.
    pub fn validate(&self) -> EngineResult<()> {
        if self.abi_version != NAV_C_ABI_VERSION {
            return Err(EngineError::InvalidArgument(format!(
                "nav C-ABI version mismatch: expected {NAV_C_ABI_VERSION}, got {}",
                self.abi_version
            )));
        }
        let checks: [(&str, bool); 4] = [
            ("poly_count", self.poly_count.is_some()),
            ("find_nearest_poly", self.find_nearest_poly.is_some()),
            ("sample_height", self.sample_height.is_some()),
            ("find_path", self.find_path.is_some()),
        ];
        for (name, present) in checks {
            if !present {
                return Err(EngineError::InvalidArgument(format!(
                    "nav C-ABI vtable missing required slot '{name}'"
                )));
            }
        }
        Ok(())
    }
}

impl Default for NavCAbiVTable {
    fn default() -> Self {
        Self::empty(NavBackendKind::Builtin)
    }
}

/// C-ABI function pointer releasing a foreign navigation backend context.
pub type NavDestroyFn = unsafe extern "C" fn(ctx: *mut c_void);

/// Complete dynamic plug-in instance returned by foreign `pp-nav` shared libraries.
///
/// Wraps [`NavCAbiVTable`] without altering its layout so existing conformance tests
/// and static tables remain byte-for-byte compatible.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NavPluginInstance {
    /// ABI version, expected to match [`NAV_C_ABI_VERSION`].
    pub abi_version: u32,
    /// Must equal `core::mem::size_of::<NavPluginInstance>() as u32`.
    pub struct_size: u32,
    /// Opaque foreign backend instance pointer passed as the first argument to every hook.
    pub ctx: *mut c_void,
    /// Cleanup callback executed strictly before unloading the OS shared library.
    pub destroy_nav: Option<NavDestroyFn>,
    /// Underlying navigation callback table.
    pub vtable: NavCAbiVTable,
}

impl NavPluginInstance {
    /// Constructs an empty plug-in instance tagged with `backend_kind` and [`NAV_C_ABI_VERSION`].
    #[inline]
    pub const fn empty(backend_kind: NavBackendKind) -> Self {
        Self {
            abi_version: NAV_C_ABI_VERSION,
            struct_size: core::mem::size_of::<Self>() as u32,
            ctx: core::ptr::null_mut(),
            destroy_nav: None,
            vtable: NavCAbiVTable::empty(backend_kind),
        }
    }

    /// Returns `true` when the header matches [`NAV_C_ABI_VERSION`] and exact struct size.
    #[inline]
    pub const fn is_header_valid(&self) -> bool {
        self.abi_version == NAV_C_ABI_VERSION
            && self.struct_size as usize == core::mem::size_of::<Self>()
    }

    /// Returns `true` when the header, destroy hook, and all vtable callbacks are populated.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.is_header_valid() && self.destroy_nav.is_some() && self.vtable.is_complete()
    }

    /// Validates header ABI version, struct size, `destroy_nav`, and every vtable callback slot.
    pub fn validate(&self) -> EngineResult<()> {
        if self.abi_version != NAV_C_ABI_VERSION {
            return Err(EngineError::InvalidArgument(format!(
                "nav plugin ABI version mismatch: expected {NAV_C_ABI_VERSION}, got {}",
                self.abi_version
            )));
        }
        if self.struct_size as usize != core::mem::size_of::<Self>() {
            return Err(EngineError::InvalidArgument(format!(
                "nav plugin struct size mismatch: expected {}, got {}",
                core::mem::size_of::<Self>(),
                self.struct_size
            )));
        }
        if self.destroy_nav.is_none() {
            return Err(EngineError::InvalidArgument(
                "nav plugin instance missing required slot 'destroy_nav'".to_owned(),
            ));
        }
        self.vtable.validate()
    }
}

impl Default for NavPluginInstance {
    fn default() -> Self {
        Self::empty(NavBackendKind::Builtin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn stub_destroy_nav(_ctx: *mut c_void) {}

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
    fn nav_status_and_descriptors_validate() {
        assert!(NavStatus::Ok.is_ok());
        assert!(NavStatus::Ok.into_result("ok").is_ok());
        assert!(!NavStatus::NotFound.is_ok());
        assert!(matches!(
            NavStatus::NotFound.into_result("missing"),
            Err(EngineError::NotFound(_))
        ));
        assert!(matches!(
            NavStatus::BufferTooSmall.into_result("small"),
            Err(EngineError::OutOfCapacity(_))
        ));

        let valid_poly = NavPolyDesc {
            index: 0,
            vertex_count: 3,
            area_id: 1,
            flags: 1,
            center: [1.0, 0.0, 1.0],
            normal: [0.0, 1.0, 0.0],
        };
        assert!(valid_poly.validate().is_ok());
        assert!(
            NavPolyDesc {
                vertex_count: 2,
                ..valid_poly
            }
            .validate()
            .is_err()
        );
        assert!(
            NavPolyDesc {
                normal: [0.0, 0.0, 0.0],
                ..valid_poly
            }
            .validate()
            .is_err()
        );
        assert!(
            NavPolyDesc {
                center: [f32::NAN, 0.0, 0.0],
                ..valid_poly
            }
            .validate()
            .is_err()
        );

        let params = NavAgentParams::default();
        assert!(params.validate().is_ok());
        assert!(
            NavAgentParams {
                radius: 0.0,
                ..params
            }
            .validate()
            .is_err()
        );
        assert!(
            NavAgentParams {
                max_speed: -1.0,
                ..params
            }
            .validate()
            .is_err()
        );
        assert!(
            NavAgentParams {
                separation_weight: -0.5,
                ..params
            }
            .validate()
            .is_err()
        );

        let mut table = NavCAbiVTable::empty(NavBackendKind::Recast);
        assert!(table.validate().is_err());
        table.poly_count = Some(stub_poly_count);
        table.find_nearest_poly = Some(stub_find_nearest_poly);
        table.sample_height = Some(stub_sample_height);
        table.find_path = Some(stub_find_path);
        assert!(table.validate().is_ok());

        table.abi_version = NAV_C_ABI_VERSION + 1;
        assert!(table.validate().is_err());
    }

    #[test]
    fn nav_plugin_instance_layout_and_validation() {
        let ptr_size = core::mem::size_of::<usize>();
        let expected_size = 8 + 2 * ptr_size + core::mem::size_of::<NavCAbiVTable>();
        assert_eq!(core::mem::size_of::<NavPluginInstance>(), expected_size);
        assert_eq!(core::mem::align_of::<NavPluginInstance>(), ptr_size.max(4));
        assert_eq!(core::mem::offset_of!(NavPluginInstance, abi_version), 0);
        assert_eq!(core::mem::offset_of!(NavPluginInstance, struct_size), 4);
        assert_eq!(core::mem::offset_of!(NavPluginInstance, ctx), 8);
        assert_eq!(
            core::mem::offset_of!(NavPluginInstance, destroy_nav),
            8 + ptr_size
        );
        assert_eq!(
            core::mem::offset_of!(NavPluginInstance, vtable),
            8 + 2 * ptr_size
        );

        let mut inst = NavPluginInstance::empty(NavBackendKind::Recast);
        assert!(inst.is_header_valid());
        assert!(!inst.is_complete());
        assert!(inst.validate().is_err());

        inst.destroy_nav = Some(stub_destroy_nav);
        assert!(inst.validate().is_err());

        inst.vtable.poly_count = Some(stub_poly_count);
        inst.vtable.find_nearest_poly = Some(stub_find_nearest_poly);
        inst.vtable.sample_height = Some(stub_sample_height);
        inst.vtable.find_path = Some(stub_find_path);
        assert!(inst.is_complete());
        assert!(inst.validate().is_ok());

        inst.struct_size = 4;
        assert!(inst.validate().is_err());
    }
}
