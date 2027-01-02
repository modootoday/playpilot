//! Seoul-scale dark-fantasy open world ("The Ashen Reach" — `603.98 km^2`)
//! featuring zero-allocation `O(1)` analytical terrain evaluation, 9-ring
//! camera-snapped concentric Geo-Clipmap generation, `f64` floating-origin
//! shifting, bounded `7x7` cell prop streaming, macro-sightline megastructures,
//! Sites of Grace fast-travel catalog, and deterministic World Tour smoke testing.

use core::f64::consts::TAU;
use std::sync::OnceLock;

use pp_base::{DVec3, EngineError, EngineResult, Vec3};
use pp_render::{MeshData, PbrVertex};
use pp_world::terrain_ops::{lerp, smooth_max, smooth_min, smooth_terrace, smootherstep_edges};
use pp_world::{
    BoundedCellWriter, CellGridStreamer, FiniteCellGrid, GeoClipmap, GeoClipmapConfig,
    GeoClipmapRing, PlanarAabb, PolylineField, normalize_squared_weights,
};

// ---------------------------------------------------------------------------
// Canonical World Dimensions (`24,576 m x 24,576 m = 603.98 km^2`, ~Seoul)
// ---------------------------------------------------------------------------

/// Edge length of "The Ashen Reach" continent in meters (`24.576 km`).
pub const WORLD_SPAN_M: f64 = 24_576.0;
/// Half-span from world origin `(0, 0)` to each border in meters (`12.288 km`).
pub const WORLD_HALF_SPAN_M: f64 = WORLD_SPAN_M * 0.5;
/// Exact continental footprint in square kilometers (`603.9798 km^2`).
pub const WORLD_AREA_KM2: f64 = (WORLD_SPAN_M * WORLD_SPAN_M) / 1_000_000.0;
/// Water plane altitude of the meandering Ashen Rift River.
pub const RIVER_WATER_LEVEL_M: f64 = -18.0;
/// Radius around `(0, 0)` where the handcrafted Ashen Gate sanctuary is exact.
pub const SANCTUARY_CORE_RADIUS_M: f64 = 92.0;
/// Outer blend radius where sanctuary terrain merges smoothly into the continent.
pub const SANCTUARY_BLEND_RADIUS_M: f64 = 240.0;
/// Grid snap increment for the `f64 -> f32` floating-origin shift anchor.
pub const RENDER_ORIGIN_SNAP_M: f64 = 512.0;
/// Maximum allowed distance from snapped `render_origin` along X/Z (`sqrt(2) * 256`).
pub const MAX_ORIGIN_OFFSET_M: f64 = 370.0;

// ---------------------------------------------------------------------------
// Concentric Geo-Clipmap Configuration (`O(1)` Constant Terrain Geometry)
// ---------------------------------------------------------------------------

/// Number of nested camera-snapped concentric clipmap rings (`2 m .. 512 m` spacing).
pub const CLIPMAP_RING_COUNT: usize = 9;
/// Cells per side on each clipmap ring (`48 x 48` grid; outer rings hollow out center).
pub const CLIPMAP_GRID_N: u32 = 48;
/// Base cell spacing of inner ring `0` in meters.
pub const CLIPMAP_BASE_STEP_M: f64 = 2.0;
/// Maximum dirty rings rebuilt per normal frame (amortized; full rebuild on warp/init).
pub const CLIPMAP_MAX_REBUILDS_PER_FRAME: usize = 3;

// ---------------------------------------------------------------------------
// Bounded Logical Cell Streaming (`192 x 192 = 36,864` cells, `7 x 7` active)
// ---------------------------------------------------------------------------

/// Logical streaming cell edge size in meters.
pub const CELL_SIZE_M: f64 = 128.0;
/// Cells per continent edge (`24,576 / 128 = 192`).
pub const CELL_GRID_DIM: i32 = 192;
/// Total logical streaming cells across the continent (`192 * 192 = 36,864`).
pub const TOTAL_WORLD_CELLS: u32 = (CELL_GRID_DIM * CELL_GRID_DIM) as u32;
/// Half-radius in cells of the active square streaming window (`3 -> 7x7 = 49` cells).
pub const STREAM_WINDOW_RADIUS_CELLS: i32 = 3;
/// Maximum active streamed cells (`(2*3+1)^2 = 49`).
pub const MAX_ACTIVE_CELLS: usize = 49;
/// Hard cap on materialized cell props at any moment.
pub const MAX_STREAMED_PROPS: usize = 220;

// ---------------------------------------------------------------------------
// 7 Interconnected Regions
// ---------------------------------------------------------------------------

/// Canonical regions across the `604 km^2` continent of *The Ashen Reach*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum RegionId {
    AshenGateSanctuary = 0,
    CrownspireHighlands = 1,
    TheSunkenIsle = 2,
    VerdantCanopySpire = 3,
    MireOfWeepingBells = 4,
    CindersteppeCitadel = 5,
    DuskcragCaldera = 6,
}

impl RegionId {
    /// Total distinct regions in the canon.
    pub const COUNT: usize = 7;

    /// Canonical English display name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AshenGateSanctuary => "Ashen Gate Sanctuary",
            Self::CrownspireHighlands => "Crownspire Highlands",
            Self::TheSunkenIsle => "The Sunken Isle",
            Self::VerdantCanopySpire => "Verdant Canopy Spire",
            Self::MireOfWeepingBells => "Mire of Weeping Bells",
            Self::CindersteppeCitadel => "Cindersteppe Citadel",
            Self::DuskcragCaldera => "Duskcrag Caldera",
        }
    }

    /// Suggested atmosphere mood index inside `MOOD_LIST` (`0..=4`).
    pub const fn default_mood_index(self) -> usize {
        match self {
            Self::AshenGateSanctuary => 0,  // Twilight
            Self::CrownspireHighlands => 2, // Ashen Dawn
            Self::TheSunkenIsle => 0,       // Twilight
            Self::VerdantCanopySpire => 1,  // Golden Canopy
            Self::MireOfWeepingBells => 4,  // Abyssal Night
            Self::CindersteppeCitadel => 3, // Bloodmoon
            Self::DuskcragCaldera => 3,     // Bloodmoon
        }
    }

    /// Index in `0..7` for discovery arrays.
    pub const fn index(self) -> usize {
        self as usize
    }
}

// ---------------------------------------------------------------------------
// Traversal Modes
// ---------------------------------------------------------------------------

/// Player traversal speed tier across the `604 km^2` open world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum TravelMode {
    /// Standard ground combat & exploration (`4.2 - 6.6 m/s`).
    #[default]
    Foot = 0,
    /// Fast spectral mount crossing valleys and viaducts (`32 - 55 m/s`).
    SpectralSteed = 1,
    /// Free 3D aerial World Tour flight (`140 - 360 m/s`).
    AerialTour = 2,
}

impl TravelMode {
    /// Cycles `Foot -> SpectralSteed -> AerialTour -> Foot`.
    pub const fn next(self) -> Self {
        match self {
            Self::Foot => Self::SpectralSteed,
            Self::SpectralSteed => Self::AerialTour,
            Self::AerialTour => Self::Foot,
        }
    }

    /// Converts from a UI mode index (`0`, `1`, `2`).
    pub const fn from_index(idx: u8) -> Self {
        match idx {
            1 => Self::SpectralSteed,
            2 => Self::AerialTour,
            _ => Self::Foot,
        }
    }

    /// Short UI label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Foot => "On Foot",
            Self::SpectralSteed => "Spectral Steed",
            Self::AerialTour => "Aerial Tour",
        }
    }

    /// Base movement speed in meters/second.
    pub const fn base_speed_mps(self) -> f64 {
        match self {
            Self::Foot => 4.2,
            Self::SpectralSteed => 32.0,
            Self::AerialTour => 140.0,
        }
    }

    /// Sprint / boost movement speed in meters/second.
    pub const fn sprint_speed_mps(self) -> f64 {
        match self {
            Self::Foot => 6.6,
            Self::SpectralSteed => 55.0,
            Self::AerialTour => 360.0,
        }
    }
}

// ---------------------------------------------------------------------------
// 9 Canonical Sites of Grace (Fast-Travel Network)
// ---------------------------------------------------------------------------

/// Fast-travel Site of Grace waypoint anchored across *The Ashen Reach*.
#[derive(Debug, Clone, Copy)]
pub struct GraceWaypoint {
    pub id: &'static str,
    pub name: &'static str,
    pub region: RegionId,
    pub xz: [f64; 2],
    /// Initial player/camera yaw in radians (`0` faces `+Z`, `PI` faces `-Z` north).
    pub yaw_rad: f32,
}

/// Nine Sites of Grace spanning all seven regions of the `604 km^2` continent.
pub const GRACE_WAYPOINTS: [GraceWaypoint; 9] = [
    GraceWaypoint {
        id: "grace_ashen_gate",
        name: "Ashen Gate Overlook",
        region: RegionId::AshenGateSanctuary,
        xz: [0.0, 21.8],
        yaw_rad: core::f32::consts::PI,
    },
    GraceWaypoint {
        id: "grace_crownspire",
        name: "Crownspire Terrace",
        region: RegionId::CrownspireHighlands,
        xz: [-640.0, -7_420.0],
        yaw_rad: 0.12,
    },
    GraceWaypoint {
        id: "grace_north_watch",
        name: "Northern Watchtower",
        region: RegionId::CrownspireHighlands,
        xz: [4_800.0, -8_200.0],
        yaw_rad: 0.45,
    },
    GraceWaypoint {
        id: "grace_great_viaduct",
        name: "Great Rift Viaduct",
        region: RegionId::TheSunkenIsle,
        xz: [220.0, 2_400.0],
        yaw_rad: core::f32::consts::PI,
    },
    GraceWaypoint {
        id: "grace_sunken_isle",
        name: "Sunken Isle Crossing",
        region: RegionId::TheSunkenIsle,
        xz: [-3_200.0, 2_150.0],
        yaw_rad: 2.35,
    },
    GraceWaypoint {
        id: "grace_canopy_root",
        name: "Canopy Root Shrine",
        region: RegionId::VerdantCanopySpire,
        xz: [7_200.0, -1_600.0],
        yaw_rad: -1.45,
    },
    GraceWaypoint {
        id: "grace_weeping_belfry",
        name: "Weeping Belfry Causeway",
        region: RegionId::MireOfWeepingBells,
        xz: [-8_100.0, 680.0],
        yaw_rad: 1.50,
    },
    GraceWaypoint {
        id: "grace_cindersteppe",
        name: "Cindersteppe Bastion",
        region: RegionId::CindersteppeCitadel,
        xz: [6_200.0, 6_600.0],
        yaw_rad: -2.45,
    },
    GraceWaypoint {
        id: "grace_duskcrag",
        name: "Duskcrag Rim",
        region: RegionId::DuskcragCaldera,
        xz: [-2_100.0, 8_400.0],
        yaw_rad: core::f32::consts::PI - 0.16,
    },
];

// ---------------------------------------------------------------------------
// 10 Always-Visible Macro-Sightline Megastructures
// ---------------------------------------------------------------------------

/// Archetype of a monumental continental landmark visible across kilometers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandmarkKind {
    RadiantWorldTree,
    ObsidianCitadel,
    GildedSpire,
    SunkenBelltower,
    GreatViaduct,
    WeepingBelfry,
    CalderaMonolith,
    Watchtower,
}

/// Static descriptor for a continent-spanning sightline landmark.
#[derive(Debug, Clone, Copy)]
pub struct MacroLandmarkDef {
    pub id: &'static str,
    pub name: &'static str,
    pub region: RegionId,
    pub kind: LandmarkKind,
    pub xz: [f64; 2],
    pub height_m: f32,
    pub radius_m: f32,
    pub yaw_rad: f32,
}

/// Ten colossal landmarks defining the skyline silhouette from any vantage point.
pub const MACRO_LANDMARKS: [MacroLandmarkDef; 10] = [
    MacroLandmarkDef {
        id: "lm_world_tree",
        name: "Colossal Radiant World Tree",
        region: RegionId::VerdantCanopySpire,
        kind: LandmarkKind::RadiantWorldTree,
        xz: [7_800.0, -2_100.0],
        height_m: 720.0,
        radius_m: 260.0,
        yaw_rad: 0.35,
    },
    MacroLandmarkDef {
        id: "lm_crownspire_citadel",
        name: "Crownspire Obsidian Citadel",
        region: RegionId::CrownspireHighlands,
        kind: LandmarkKind::ObsidianCitadel,
        xz: [-800.0, -7_800.0],
        height_m: 280.0,
        radius_m: 150.0,
        yaw_rad: 0.0,
    },
    MacroLandmarkDef {
        id: "lm_gilded_spire",
        name: "Gilded Spire of Cinders",
        region: RegionId::CindersteppeCitadel,
        kind: LandmarkKind::GildedSpire,
        xz: [6_800.0, 6_400.0],
        height_m: 555.0,
        radius_m: 96.0,
        yaw_rad: 0.42,
    },
    MacroLandmarkDef {
        id: "lm_sunken_belltower",
        name: "Sunken Isle Belltower",
        region: RegionId::TheSunkenIsle,
        kind: LandmarkKind::SunkenBelltower,
        xz: [-3_200.0, 2_150.0],
        height_m: 185.0,
        radius_m: 72.0,
        yaw_rad: 0.80,
    },
    MacroLandmarkDef {
        id: "lm_viaduct_west",
        name: "Western Rift Viaduct",
        region: RegionId::TheSunkenIsle,
        kind: LandmarkKind::GreatViaduct,
        xz: [-3_200.0, 2_700.0],
        height_m: 92.0,
        radius_m: 420.0,
        yaw_rad: 0.0,
    },
    MacroLandmarkDef {
        id: "lm_viaduct_central",
        name: "Great Rift Viaduct",
        region: RegionId::TheSunkenIsle,
        kind: LandmarkKind::GreatViaduct,
        xz: [220.0, 2_450.0],
        height_m: 112.0,
        radius_m: 520.0,
        yaw_rad: 0.08,
    },
    MacroLandmarkDef {
        id: "lm_viaduct_east",
        name: "Eastern Canopy Viaduct",
        region: RegionId::TheSunkenIsle,
        kind: LandmarkKind::GreatViaduct,
        xz: [4_600.0, 2_950.0],
        height_m: 104.0,
        radius_m: 460.0,
        yaw_rad: -0.14,
    },
    MacroLandmarkDef {
        id: "lm_weeping_belfry",
        name: "Weeping Bell Belfry",
        region: RegionId::MireOfWeepingBells,
        kind: LandmarkKind::WeepingBelfry,
        xz: [-8_400.0, 400.0],
        height_m: 165.0,
        radius_m: 64.0,
        yaw_rad: -0.25,
    },
    MacroLandmarkDef {
        id: "lm_caldera_monolith",
        name: "Duskcrag Caldera Monolith",
        region: RegionId::DuskcragCaldera,
        kind: LandmarkKind::CalderaMonolith,
        xz: [-2_200.0, 8_600.0],
        height_m: 240.0,
        radius_m: 84.0,
        yaw_rad: 0.15,
    },
    MacroLandmarkDef {
        id: "lm_north_watchtower",
        name: "Northern Watchtower",
        region: RegionId::CrownspireHighlands,
        kind: LandmarkKind::Watchtower,
        xz: [4_800.0, -8_200.0],
        height_m: 170.0,
        radius_m: 54.0,
        yaw_rad: -0.50,
    },
];

// ---------------------------------------------------------------------------
// Deterministic Analytical World Field (`O(1)` Zero-Allocation `f64`)
// ---------------------------------------------------------------------------

/// Biome shading surface sample emitted by [`SeoulScaleWorldField::sample_surface`].
#[derive(Debug, Clone, Copy)]
pub struct WorldSurfaceSample {
    pub height: f64,
    pub normal: Vec3,
    pub albedo: [f32; 3],
    pub roughness: f32,
    pub ao: f32,
    pub region: RegionId,
}

// Authored game corridors are immutable input data, not engine policy.
type RoadChain = (&'static [[f64; 2]], [f64; 4]);
const TRIBUTARY_AUTHORED_BOUNDS: [[f64; 4]; 3] = [
    [-1_100.0, 820.0, -6_200.0, 2_800.0],
    [4_400.0, 7_000.0, -3_200.0, 2_800.0],
    [-2_600.0, -1_400.0, 1_200.0, 7_400.0],
];
// The eastern tributary's generated endpoint is above the authored 2800 m
// window. Preserve that existing gameplay activation policy explicitly;
// this is not a conservative geometry bound and must not be used as one.
const EASTERN_TRIBUTARY_ACTIVATION: Option<PlanarAabb> =
    PlanarAabb::new(TRIBUTARY_AUTHORED_BOUNDS[1]);

struct TributaryPoints {
    western: [[f64; 2]; 5],
    eastern: [[f64; 2]; 4],
    southern: [[f64; 2]; 4],
}

impl TributaryPoints {
    fn new() -> Self {
        Self {
            western: [
                [-1_100.0, -6_200.0],
                [-650.0, -4_100.0],
                [520.0, -1_900.0],
                [820.0, 250.0],
                [650.0, SeoulScaleWorldField::river_center_z(650.0)],
            ],
            eastern: [
                [7_000.0, -3_200.0],
                [5_900.0, -1_200.0],
                [4_950.0, 900.0],
                [4_400.0, SeoulScaleWorldField::river_center_z(4_400.0)],
            ],
            southern: [
                [-2_600.0, 7_400.0],
                [-2_050.0, 5_600.0],
                [-1_600.0, 3_900.0],
                [-1_400.0, SeoulScaleWorldField::river_center_z(-1_400.0)],
            ],
        }
    }
}

fn tributary_points() -> &'static TributaryPoints {
    static POINTS: OnceLock<TributaryPoints> = OnceLock::new();
    POINTS.get_or_init(TributaryPoints::new)
}

fn tributary_fields() -> &'static [Option<PolylineField<'static>>; 3] {
    static FIELDS: OnceLock<[Option<PolylineField<'static>>; 3]> = OnceLock::new();
    FIELDS.get_or_init(|| {
        let p = tributary_points();
        [
            PlanarAabb::new(TRIBUTARY_AUTHORED_BOUNDS[0])
                .and_then(|bounds| PolylineField::with_bounds(&p.western, bounds)),
            PolylineField::new(&p.eastern),
            PlanarAabb::new(TRIBUTARY_AUTHORED_BOUNDS[2])
                .and_then(|bounds| PolylineField::with_bounds(&p.southern, bounds)),
        ]
    })
}

#[inline]
fn tributary_distances(wx: f64, wz: f64, cap: f64) -> [f64; 3] {
    let [west, east, south] = *tributary_fields();
    let distance = |field: Option<PolylineField<'_>>| {
        field.map_or(f64::INFINITY, |field| {
            field.distance_squared_capped(wx, wz, cap)
        })
    };
    [
        distance(west),
        if EASTERN_TRIBUTARY_ACTIVATION.is_some_and(|window| window.distance_squared(wx, wz) < cap)
        {
            distance(east)
        } else {
            f64::INFINITY
        },
        distance(south),
    ]
}

fn road_fields() -> &'static [Option<PolylineField<'static>>; 6] {
    static FIELDS: OnceLock<[Option<PolylineField<'static>>; 6]> = OnceLock::new();
    FIELDS.get_or_init(|| {
        ROAD_CHAINS.map(|(points, extents)| {
            PlanarAabb::new(extents).and_then(|bounds| PolylineField::with_bounds(points, bounds))
        })
    })
}

const ROAD_CHAINS: [RoadChain; 6] = [
    // Central Spine: Crownspire -> Ashen Gate -> Great Rift Viaduct -> Duskcrag
    (
        &[
            [-640.0, -7_420.0],
            [-320.0, -3_800.0],
            [0.0, 21.8],
            [140.0, 1_200.0],
            [220.0, 2_400.0],
            [-800.0, 5_400.0],
            [-2_100.0, 8_400.0],
        ],
        [-2_100.0, 220.0, -7_420.0, 8_400.0],
    ),
    // Northern Crest: Crownspire -> Northern Watchtower
    (
        &[[-640.0, -7_420.0], [2_050.0, -7_900.0], [4_800.0, -8_200.0]],
        [-640.0, 4_800.0, -8_200.0, -7_420.0],
    ),
    // Eastern Canopy Road: Northern Watchtower -> Canopy Root -> Cindersteppe
    (
        &[
            [4_800.0, -8_200.0],
            [6_250.0, -4_800.0],
            [7_200.0, -1_600.0],
            [4_600.0, 2_950.0],
            [6_200.0, 6_600.0],
        ],
        [4_600.0, 7_200.0, -8_200.0, 6_600.0],
    ),
    // Western Causeway: Ashen Gate -> Sunken Isle -> Weeping Belfry
    (
        &[
            [0.0, 21.8],
            [-1_650.0, 1_100.0],
            [-3_200.0, 2_150.0],
            [-5_650.0, 1_380.0],
            [-8_100.0, 680.0],
        ],
        [-8_100.0, 0.0, 21.8, 2_150.0],
    ),
    // Southern Arc: Duskcrag -> Cindersteppe
    (
        &[[-2_100.0, 8_400.0], [2_100.0, 7_600.0], [6_200.0, 6_600.0]],
        [-2_100.0, 6_200.0, 6_600.0, 8_400.0],
    ),
    // Cross-Valley Link: Ashen Gate -> Canopy Root
    (
        &[[0.0, 21.8], [3_600.0, -780.0], [7_200.0, -1_600.0]],
        [0.0, 7_200.0, -1_600.0, 21.8],
    ),
];

/// Pure deterministic analytical field evaluator for *The Ashen Reach*.
pub struct SeoulScaleWorldField;

impl SeoulScaleWorldField {
    /// Centerline `Z` coordinate of the meandering **Ashen Rift River** at `wx`.
    #[inline]
    pub fn river_center_z(wx: f64) -> f64 {
        2_450.0 + 820.0 * (wx * 0.00034).sin() - 360.0 * (wx * 0.00072 + 0.55).cos()
    }

    /// Half-width in meters of the Ashen Rift River channel at `wx`.
    #[inline]
    pub fn river_half_width(wx: f64) -> f64 {
        let estuary = smootherstep_edges(-2_000.0, -9_500.0, wx) * 280.0;
        540.0 + 95.0 * (wx * 0.00051 + 1.1).sin() + estuary
    }

    /// Returns a normalized polyline sampling the river centerline for `WorldAtlasHud`.
    pub fn river_polyline_norm(samples: usize) -> Vec<[f32; 2]> {
        let count = samples.max(4);
        let mut pts = Vec::with_capacity(count);
        for i in 0..count {
            let t = i as f64 / (count - 1) as f64;
            let wx = -WORLD_HALF_SPAN_M + t * WORLD_SPAN_M;
            let wz = Self::river_center_z(wx);
            pts.push(world_to_norm_xz(wx, wz));
        }
        pts
    }

    /// Evaluates a smooth domain-warped seven-biome weight vector for
    /// geomorphology and PBR palettes. Finite valid scores are an approximate
    /// partition of unity; invalid/degenerate input selects the sanctuary lane.
    pub fn sample_biome_weights(wx: f64, wz: f64) -> [f64; RegionId::COUNT] {
        // The three-octave noise lattice addresses adjacent i64 cells. Keep
        // out-of-range coordinates away from integer saturation/overflow;
        // this numerical guard is far beyond the authored world extent.
        const LATTICE_LIMIT: f64 = (i64::MAX as f64 * 0.5) / (0.00014 * 2.03 * 2.03);
        let normalized = if wx.abs() <= LATTICE_LIMIT && wz.abs() <= LATTICE_LIMIT {
            normalize_squared_weights(Self::raw_biome_scores(wx, wz), 1e-12)
        } else {
            None
        };
        match normalized {
            Some(weights) => weights,
            None => {
                let mut fallback = [0.0_f64; RegionId::COUNT];
                fallback[0] = 1.0;
                fallback
            }
        }
    }

    fn raw_biome_scores(wx: f64, wz: f64) -> [f64; RegionId::COUNT] {
        // Gentle domain warp eliminates geometric arcs and straight borders.
        let warp_x = (fbm_2d(wx * 0.00014 + 11.7, wz * 0.00014 - 4.3, 3) - 0.5) * 1_900.0;
        let warp_z = (fbm_2d(wx * 0.00014 - 6.1, wz * 0.00014 + 9.4, 3) - 0.5) * 1_900.0;
        let qx = wx + warp_x;
        let qz = wz + warp_z;

        let gauss = |dx: f64, dz: f64, sx: f64, sz: f64| -> f64 {
            let ex = dx / sx;
            let ez = dz / sz;
            (-(ex * ex + ez * ez)).exp()
        };

        // 0. Ashen Gate Sanctuary near (0, 0).
        let s_sanctuary = gauss(wx, wz, 920.0, 920.0) * 1.45;
        // 1. Crownspire Highlands across the northern alpine belt.
        let s_crown = gauss(qx + 600.0, qz + 7_600.0, 5_600.0, 4_200.0) * 1.35
            + smootherstep_edges(-1_200.0, -5_600.0, qz) * 0.85;
        // 2. The Sunken Isle along the central river corridor.
        let rz = Self::river_center_z(wx);
        let rw = Self::river_half_width(wx) + 860.0;
        let river_band = (-((wz - rz) / rw).powi(2)).exp();
        let river_mid = 1.0 - smootherstep_edges(3_800.0, 7_600.0, wx.abs());
        let s_sunken = river_band * river_mid * 1.25;
        // 3. Verdant Canopy Spire eastern highlands.
        let s_canopy = gauss(qx - 7_600.0, qz + 1_600.0, 4_400.0, 4_600.0) * 1.35;
        // 4. Mire of Weeping Bells western flooded estuary.
        let s_mire = gauss(qx + 8_400.0, qz - 700.0, 4_200.0, 4_800.0) * 1.35;
        // 5. Cindersteppe Citadel southeastern basalt terraces.
        let s_cinder = gauss(qx - 6_600.0, qz - 6_500.0, 4_400.0, 4_200.0) * 1.35;
        // 6. Duskcrag Caldera southern volcanic massif.
        let s_dusk = gauss(qx + 2_200.0, qz - 8_400.0, 4_800.0, 4_000.0) * 1.35;

        [
            s_sanctuary + 0.04,
            s_crown + 0.02,
            s_sunken + 0.02,
            s_canopy + 0.02,
            s_mire + 0.02,
            s_cinder + 0.02,
            s_dusk + 0.02,
        ]
    }

    /// Classifies the canonical [`RegionId`] owning world position `(wx, wz)`.
    pub fn region_at(wx: f64, wz: f64) -> RegionId {
        if wx.hypot(wz) <= 480.0 {
            return RegionId::AshenGateSanctuary;
        }
        let weights = Self::sample_biome_weights(wx, wz);
        let mut best_idx = 0_usize;
        let mut best_w = -1.0_f64;
        for (idx, &w) in weights.iter().enumerate() {
            if w > best_w {
                best_w = w;
                best_idx = idx;
            }
        }
        match best_idx {
            1 => RegionId::CrownspireHighlands,
            2 => RegionId::TheSunkenIsle,
            3 => RegionId::VerdantCanopySpire,
            4 => RegionId::MireOfWeepingBells,
            5 => RegionId::CindersteppeCitadel,
            6 => RegionId::DuskcragCaldera,
            _ => RegionId::AshenGateSanctuary,
        }
    }

    /// Three authored tributary gorge fields; the eastern activation window
    /// limits its connection to the main river.
    fn sample_tributary_carve(wx: f64, wz: f64) -> f64 {
        const MAX_R: f64 = 560.0;
        const MAX_R_SQ: f64 = MAX_R * MAX_R;
        let [west, east, south] = tributary_distances(wx, wz, MAX_R_SQ);
        let d2 = west.min(east).min(south);
        if d2 >= MAX_R_SQ {
            return 0.0;
        }
        (1.0 - smootherstep_edges(110.0, MAX_R, d2.sqrt())) * 68.0
    }

    /// Continuous roadbed weight in `[0.0, 1.0]` along the continental stone-causeway
    /// spline network connecting all nine Sites of Grace and the three Great Rift Viaducts.
    pub fn sample_road_factor(wx: f64, wz: f64) -> f64 {
        if wx.hypot(wz) < SANCTUARY_CORE_RADIUS_M {
            return 0.0;
        }
        const MAX_R: f64 = 56.0;
        const MAX_R_SQ: f64 = MAX_R * MAX_R;
        let mut best_d2 = f64::INFINITY;
        for field in road_fields().iter().flatten() {
            let d2 = field.distance_squared_capped(wx, wz, MAX_R_SQ);
            if d2 < best_d2 {
                best_d2 = d2;
            }
        }
        // Keep exact 1.0 near every Grace waypoint anchor.
        for wp in &GRACE_WAYPOINTS {
            if wp.id != "grace_ashen_gate" {
                let dx = wx - wp.xz[0];
                let dz = wz - wp.xz[1];
                let d2 = dx * dx + dz * dz;
                if d2 < best_d2 {
                    best_d2 = d2;
                }
            }
        }
        if best_d2 >= MAX_R_SQ {
            0.0
        } else {
            1.0 - smootherstep_edges(18.0, MAX_R, best_d2.sqrt())
        }
    }

    /// Evaluates continental elevation together with shared `biome_weights` and `road_factor`
    /// so clipmap meshing computes each feature once per vertex.
    fn sample_continental_with_meta(wx: f64, wz: f64) -> (f64, [f64; RegionId::COUNT], f64) {
        let warp_x = (fbm_2d(wx * 0.00018 + 3.1, wz * 0.00018 - 1.7, 3) - 0.5) * 1_650.0;
        let warp_z = (fbm_2d(wx * 0.00018 - 7.4, wz * 0.00018 + 5.2, 3) - 0.5) * 1_650.0;
        let qx = wx + warp_x;
        let qz = wz + warp_z;

        let road_f = Self::sample_road_factor(wx, wz);
        let detail_damp = 1.0 - road_f * 0.65;

        let macro_hills = (fbm_2d(qx * 0.00024, qz * 0.00024, 5) - 0.25) * 150.0;
        let medium_detail = (fbm_2d(wx * 0.0014 + 19.3, wz * 0.0014 - 11.8, 4) - 0.5) * 48.0;
        let fine_crag =
            (fbm_2d(wx * 0.0068 - 4.2, wz * 0.0068 + 8.7, 3) - 0.5) * 12.0 * detail_damp;
        let ridge = ridged_fbm_2d(qx * 0.00030, qz * 0.00030, 5);

        let w = Self::sample_biome_weights(wx, wz);

        // Per-biome continuous height profiles blended via partition-of-unity weights `w`.
        let h_sanctuary = 11.5 + medium_detail * 0.28 + fine_crag * 0.35;

        let d_crown = ((wx + 800.0) / 5_200.0).hypot((wz + 7_800.0) / 3_600.0);
        let crown_spire =
            (1.0 - smootherstep_edges(0.0, 2_400.0, (wx + 800.0).hypot(wz + 7_800.0))).powf(1.85)
                * 290.0;
        let crown_env = (1.0 - smootherstep_edges(0.15, 1.15, d_crown)).powi(2);
        let h_crown =
            95.0 + macro_hills * 0.9 + ridge * 390.0 + crown_env * 160.0 + crown_spire + fine_crag;

        let h_sunken = 14.0 + macro_hills * 0.38 + medium_detail * 0.45 + fine_crag * 0.5;

        let d_tree = (wx - 7_800.0).hypot(wz + 2_100.0);
        let tree_knoll = (1.0 - smootherstep_edges(220.0, 2_400.0, d_tree)) * 165.0;
        let h_canopy = 68.0 + macro_hills * 0.72 + medium_detail * 0.65 + tree_knoll + fine_crag;

        let h_mire = 4.5 + (macro_hills * 0.22) + medium_detail * 0.35 + fine_crag * 0.25;

        let raw_cinder = 88.0 + macro_hills * 0.75 + ridge * 135.0;
        let h_cinder = smooth_terrace(raw_cinder, 42.0, 0.45) + medium_detail * 0.42 + fine_crag;

        // Duskcrag volcanic caldera ring peaking around ~620 m with gentle central bowl.
        let d_cald = (wx + 2_200.0).hypot(wz - 8_600.0);
        let rim_ring = (-((d_cald - 1_350.0) / 1_150.0).powi(2)).exp() * 240.0;
        let bowl_dip = (1.0 - smootherstep_edges(200.0, 1_100.0, d_cald)) * 95.0;
        let h_dusk = 120.0 + macro_hills * 0.85 + ridge * 260.0 + rim_ring - bowl_dip + fine_crag;

        let h_base = w[0] * h_sanctuary
            + w[1] * h_crown
            + w[2] * h_sunken
            + w[3] * h_canopy
            + w[4] * h_mire
            + w[5] * h_cinder
            + w[6] * h_dusk;

        // Connect highlands to central river through smooth-min tributary gorges.
        let trib_carve = Self::sample_tributary_carve(wx, wz);
        let mut h = smooth_min(h_base, (h_base - trib_carve).max(-12.0), 38.0);

        // Raise a gentle natural plateau around the starting Ashen Gate sanctuary `(0, 0)`.
        let d_origin = wx.hypot(wz);
        let origin_plateau = 1.0 - smootherstep_edges(140.0, 780.0, d_origin);
        h = lerp(h, 10.5 + fine_crag * 0.30, origin_plateau * 0.90);

        // Smooth continental rim elevation framing the outer world boundary (`11.1..12.3 km`).
        let edge_dist = wx.abs().max(wz.abs());
        let rim = smootherstep_edges(11_100.0, 12_288.0, edge_dist);
        h += rim * (85.0 + ridge * 110.0);

        // Carve the meandering Ashen Rift River trench down to -24 m bed with C2 banks.
        let river_z = Self::river_center_z(wx);
        let half_w = Self::river_half_width(wx);
        let d_river = (wz - river_z).abs();
        if d_river < half_w + 680.0 {
            let bank_t = smootherstep_edges(half_w * 0.52, half_w + 680.0, d_river);
            let bed_h = -24.0 + (fbm_2d(wx * 0.004, wz * 0.004, 2) - 0.5) * 2.4;
            h = lerp(bed_h, h, bank_t);
        }

        // Raise Sunken Isle of Cinders organically out of the river via smooth-max.
        let d_isle = ((wx + 3_200.0) / 920.0).hypot((wz - 2_150.0) / 460.0);
        if d_isle < 1.45 {
            let isle_t = 1.0 - smootherstep_edges(0.28, 1.35, d_isle);
            let isle_target = 15.0 + medium_detail * 0.28;
            h = smooth_max(h, lerp(-24.0, isle_target, isle_t), 6.0);
        }

        // Soft upper bound via smooth-min avoids artificial flat plateau clipping on peaks.
        (smooth_min(h.max(-25.5), 915.0, 48.0), w, road_f)
    }

    /// Pure `f64` continental elevation with continuous 7-biome geomorphology blending,
    /// hydrological tributary valleys, meandering river channel, and smooth extrema.
    pub fn sample_continental_height(wx: f64, wz: f64) -> f64 {
        Self::sample_continental_with_meta(wx, wz).0
    }

    /// Evaluates open-world height together with shared `biome_weights` and `road_factor`.
    pub fn sample_height_and_meta(
        wx: f64,
        wz: f64,
        sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>,
    ) -> (f64, [f64; RegionId::COUNT], f64) {
        if let Some(local_fn) = sanctuary_fn {
            let d = wx.hypot(wz);
            if d <= SANCTUARY_CORE_RADIUS_M {
                let mut w = [0.0_f64; RegionId::COUNT];
                w[0] = 1.0;
                return (f64::from(local_fn(wx as f32, wz as f32)), w, 0.0);
            }
            let (continental, w, road_f) = Self::sample_continental_with_meta(wx, wz);
            if d < SANCTUARY_BLEND_RADIUS_M {
                let t = smootherstep_edges(SANCTUARY_CORE_RADIUS_M, SANCTUARY_BLEND_RADIUS_M, d);
                let local_h = f64::from(local_fn(
                    wx.clamp(-127.0, 127.0) as f32,
                    wz.clamp(-127.0, 127.0) as f32,
                ));
                return (lerp(local_h, continental, t), w, road_f);
            }
            return (continental, w, road_f);
        }
        Self::sample_continental_with_meta(wx, wz)
    }

    /// Evaluates exact open-world height, seamlessly delegating to `sanctuary_fn`
    /// inside `(0, 0)` Ashen Gate Sanctuary (`r <= 92 m` exact, `92..240 m` C2 blend).
    pub fn sample_height(wx: f64, wz: f64, sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>) -> f64 {
        Self::sample_height_and_meta(wx, wz, sanctuary_fn).0
    }

    /// Shades PBR surface attributes from pre-evaluated height, normal, weights, and road factor.
    fn shade_surface_from_meta(
        wx: f64,
        wz: f64,
        h: f64,
        normal: Vec3,
        avg_nb: f64,
        w: [f64; RegionId::COUNT],
        road_f: f64,
    ) -> WorldSurfaceSample {
        let slope = (1.0 - normal.y.clamp(0.0, 1.0)).clamp(0.0, 1.0);

        // Dominant region label for HUD telemetry.
        let mut best_idx = 0_usize;
        let mut best_w = -1.0_f64;
        for (idx, &wi) in w.iter().enumerate() {
            if wi > best_w {
                best_w = wi;
                best_idx = idx;
            }
        }
        let region = if wx.hypot(wz) <= 480.0 {
            RegionId::AshenGateSanctuary
        } else {
            match best_idx {
                1 => RegionId::CrownspireHighlands,
                2 => RegionId::TheSunkenIsle,
                3 => RegionId::VerdantCanopySpire,
                4 => RegionId::MireOfWeepingBells,
                5 => RegionId::CindersteppeCitadel,
                6 => RegionId::DuskcragCaldera,
                _ => RegionId::AshenGateSanctuary,
            }
        };

        // Partition-of-unity weighted PBR palettes across all 7 biomes.
        const MEADOW: [[f32; 3]; RegionId::COUNT] = [
            [0.15, 0.16, 0.08], // Ashen Gate Sanctuary
            [0.14, 0.15, 0.12], // Crownspire Highlands
            [0.13, 0.15, 0.11], // The Sunken Isle
            [0.24, 0.21, 0.08], // Verdant Canopy Spire
            [0.08, 0.11, 0.10], // Mire of Weeping Bells
            [0.15, 0.11, 0.09], // Cindersteppe Citadel
            [0.11, 0.08, 0.08], // Duskcrag Caldera
        ];
        const ROCK: [[f32; 3]; RegionId::COUNT] = [
            [0.13, 0.14, 0.16],
            [0.16, 0.17, 0.20],
            [0.12, 0.13, 0.15],
            [0.16, 0.14, 0.11],
            [0.10, 0.11, 0.13],
            [0.12, 0.10, 0.10],
            [0.09, 0.08, 0.10],
        ];
        const PEAK: [[f32; 3]; RegionId::COUNT] = [
            [0.46, 0.45, 0.43],
            [0.54, 0.56, 0.60],
            [0.44, 0.44, 0.44],
            [0.46, 0.40, 0.24],
            [0.22, 0.23, 0.25],
            [0.34, 0.26, 0.22],
            [0.32, 0.27, 0.28],
        ];

        let mut meadow = [0.0_f32; 3];
        let mut rock = [0.0_f32; 3];
        let mut peak = [0.0_f32; 3];
        for (i, &wi) in w.iter().enumerate() {
            let wf = wi as f32;
            for (slot, &src) in meadow.iter_mut().zip(MEADOW[i].iter()) {
                *slot += src * wf;
            }
            for (slot, &src) in rock.iter_mut().zip(ROCK[i].iter()) {
                *slot += src * wf;
            }
            for (slot, &src) in peak.iter_mut().zip(PEAK[i].iter()) {
                *slot += src * wf;
            }
        }

        let road_color = [0.20_f32, 0.18, 0.15];
        let silt = [0.055_f32, 0.060, 0.068];
        let wet_t =
            1.0 - smootherstep_edges(RIVER_WATER_LEVEL_M - 1.5, RIVER_WATER_LEVEL_M + 9.0, h);
        let rock_t = smootherstep_edges(0.13, 0.44, f64::from(slope));
        let snow_t = smootherstep_edges(280.0, 470.0, h)
            * (1.0 - smootherstep_edges(0.32, 0.62, f64::from(slope)));
        let road_t = if h > RIVER_WATER_LEVEL_M + 2.0 {
            road_f * (1.0 - rock_t * 0.6)
        } else {
            0.0
        };

        let mix3 = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
            [
                a[0] + (b[0] - a[0]) * t,
                a[1] + (b[1] - a[1]) * t,
                a[2] + (b[2] - a[2]) * t,
            ]
        };

        let mut albedo = mix3(meadow, rock, rock_t as f32);
        albedo = mix3(albedo, peak, snow_t as f32);
        albedo = mix3(albedo, road_color, road_t as f32 * 0.72);
        albedo = mix3(albedo, silt, wet_t as f32);

        let roughness = (0.90 - rock_t as f32 * 0.10 - wet_t as f32 * 0.42 - road_t as f32 * 0.08)
            .clamp(0.32, 0.96);
        let concavity = ((avg_nb - h) * 0.18).clamp(-0.18, 0.38) as f32;
        let ao = (1.0 - concavity - slope * 0.16).clamp(0.45, 1.0);

        WorldSurfaceSample {
            height: h,
            normal,
            albedo,
            roughness,
            ao,
            region,
        }
    }

    /// Samples elevation, smooth analytical normal, continuously blended 7-biome
    /// PBR vertex color, roughness, and ambient occlusion (zero straight-line seams).
    pub fn sample_surface(
        wx: f64,
        wz: f64,
        eps: f64,
        sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>,
    ) -> WorldSurfaceSample {
        let e = eps.max(0.5);
        let (h, w, road_f) = Self::sample_height_and_meta(wx, wz, sanctuary_fn);
        let hl = Self::sample_height(wx - e, wz, sanctuary_fn);
        let hr = Self::sample_height(wx + e, wz, sanctuary_fn);
        let hd = Self::sample_height(wx, wz - e, sanctuary_fn);
        let hu = Self::sample_height(wx, wz + e, sanctuary_fn);

        let raw_n = Vec3::new((hl - hr) as f32, (2.0 * e) as f32, (hd - hu) as f32);
        let normal = if raw_n.length_squared() > 1e-8 && raw_n.is_finite() {
            raw_n.normalize()
        } else {
            Vec3::Y
        };
        let avg_nb = 0.25 * (hl + hr + hd + hu);
        Self::shade_surface_from_meta(wx, wz, h, normal, avg_nb, w, road_f)
    }
}

// Shared vista vegetation density: the same continuous exclusions and biome
// weights drive individual roots and approximate distant ground material.
// No extra terrain evaluations are required when called from the ring cache.
// Keep the authored sanctuary core intact; both material and root admission share this boundary.
const GRASS_CORE_RADIUS_M: f64 = SANCTUARY_CORE_RADIUS_M;
const GRASS_FULL_DENSITY_RADIUS_M: f64 = 160.0;

pub(crate) fn grass_cover_density(
    x: f64,
    z: f64,
    height: f64,
    normal: Vec3,
    weights: [f64; RegionId::COUNT],
    road: f64,
) -> f64 {
    if !height.is_finite()
        || !normal.is_finite()
        || !road.is_finite()
        || weights.iter().any(|w| !w.is_finite())
        || x.hypot(z) <= GRASS_CORE_RADIUS_M
        || height <= RIVER_WATER_LEVEL_M + 2.5
    {
        return 0.0;
    }
    let slope = f64::from(1.0 - normal.y.clamp(0.0, 1.0));
    let wet = smootherstep_edges(RIVER_WATER_LEVEL_M + 2.5, RIVER_WATER_LEVEL_M + 9.0, height);
    let rock = 1.0 - smootherstep_edges(0.13, 0.28, slope);
    let snow = 1.0 - smootherstep_edges(280.0, 470.0, height);
    let road = 1.0 - smootherstep_edges(0.05, 0.25, road);
    let sanctuary =
        smootherstep_edges(GRASS_CORE_RADIUS_M, GRASS_FULL_DENSITY_RADIUS_M, x.hypot(z));
    let biome: f64 = weights
        .iter()
        .zip([0.65, 0.55, 0.70, 0.85, 0.30, 0.25, 0.08])
        .map(|(w, v)| w * v)
        .sum();
    let patch = 0.30 + 0.70 * value_noise_2d(x / 27.0, z / 27.0);
    (wet * rock * snow * road * sanctuary * biome * patch).clamp(0.0, 1.0)
}

#[cfg(all(test, not(target_arch = "wasm32"), feature = "native-demo"))]
pub(crate) fn test_grass_cover_density(
    x: f64,
    z: f64,
    height: f64,
    normal: Vec3,
    weights: [f64; RegionId::COUNT],
    road: f64,
) -> f64 {
    grass_cover_density(x, z, height, normal, weights, road)
}

/// Render-only authored area response and dry/litter profile; never used for root admission.
fn biome_ground_profile(density: f32, weights: [f64; RegionId::COUNT]) -> [f32; 2] {
    if density < 0.0 || !density.is_finite() || weights.iter().any(|w| !w.is_finite()) {
        return [0.0; 2];
    }
    let suitability: f64 = weights
        .iter()
        .zip([1.0, 0.75, 0.9, 0.65, 0.5, 0.42, 0.2])
        .map(|(a, b)| a * b)
        .sum();
    let dry: f64 = weights
        .iter()
        .zip([0.15, 0.35, 0.18, 0.65, 0.55, 0.8, 0.9])
        .map(|(a, b)| a * b)
        .sum();
    let d = f64::from(density.clamp(0.0, 1.0));
    [
        ((1.0 - (1.0 - d) * (1.0 - d) * (1.0 - d)) * suitability).clamp(0.0, 1.0) as f32,
        dry.clamp(0.0, 1.0) as f32,
    ]
}

fn grass_palette(weights: [f64; RegionId::COUNT]) -> [f32; 3] {
    let palette = [
        [0.17, 0.21, 0.08],
        [0.19, 0.23, 0.12],
        [0.17, 0.24, 0.10],
        [0.30, 0.28, 0.11],
        [0.10, 0.17, 0.09],
        [0.24, 0.17, 0.08],
        [0.14, 0.11, 0.07],
    ];
    let mut color = [0.0; 3];
    for (w, rgb) in weights.into_iter().zip(palette) {
        for (c, v) in color.iter_mut().zip(rgb) {
            *c += w as f32 * v;
        }
    }
    color
}

// ---------------------------------------------------------------------------
// Floating-Origin Coordinate Helpers (`f64` canonical -> `f32` render space)
// ---------------------------------------------------------------------------

/// Snaps canonical `f64` world position to the `512 m` floating-origin grid.
#[inline]
pub fn snap_render_origin(world_pos: DVec3) -> Option<DVec3> {
    pp_world::snap_xz_origin(world_pos, RENDER_ORIGIN_SNAP_M)
}

/// Converts a world `(wx, wz)` position into normalized atlas map coordinates `[0..1, 0..1]`.
#[inline]
pub fn world_to_norm_xz(wx: f64, wz: f64) -> [f32; 2] {
    let u = ((wx + WORLD_HALF_SPAN_M) / WORLD_SPAN_M).clamp(0.0, 1.0) as f32;
    let v = ((wz + WORLD_HALF_SPAN_M) / WORLD_SPAN_M).clamp(0.0, 1.0) as f32;
    [u, v]
}

// ---------------------------------------------------------------------------
// Concentric Camera-Snapped Geo-Clipmap (`9` Rings, `N = 48`)
// ---------------------------------------------------------------------------

/// Sample-only material adapter over the engine's single clipmap implementation.
#[derive(Debug, Clone)]
pub struct SampleClipmap {
    geometry: GeoClipmap,
    meshes: Vec<Option<MeshData>>,
    last_field_evaluations: usize,
    surface_revision: u64,
    grass_cover: bool,
}

type TerrainMeta = (f64, [f64; RegionId::COUNT], f64);
type TerrainMetaCache = std::collections::HashMap<(u64, u64), TerrainMeta>;

fn coordinate_key(x: f64, z: f64) -> (u64, u64) {
    // Treat signed zero as the same world point.
    let bits = |v: f64| if v == 0.0 { 0 } else { v.to_bits() };
    (bits(x), bits(z))
}

impl SampleClipmap {
    /// Initializes an empty clipmap, with no duplicated anchor scheduler.
    pub fn new() -> EngineResult<Self> {
        Ok(Self {
            geometry: GeoClipmap::new(GeoClipmapConfig::default())?,
            meshes: vec![None; CLIPMAP_RING_COUNT],
            last_field_evaluations: 0,
            surface_revision: 0,
            grass_cover: false,
        })
    }

    /// Update engine geometry and sample material meshes as one CPU transaction.
    /// The temporary memo is shared across dirty rings and dropped at the end;
    /// no stale samples survive terrain edits or coordinate changes.
    pub fn refresh(
        &mut self,
        camera: [f64; 2],
        budget: usize,
        force: bool,
        sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
    ) -> EngineResult<Vec<usize>> {
        self.refresh_with_cover(camera, budget, force, sanctuary, self.grass_cover)
    }

    /// Stage cover materials with the same dependency group as terrain geometry.
    pub fn refresh_with_cover(
        &mut self,
        camera: [f64; 2],
        budget: usize,
        force: bool,
        sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
        grass_cover: bool,
    ) -> EngineResult<Vec<usize>> {
        let force = force || grass_cover != self.grass_cover;
        let config = GeoClipmapConfig::default();
        if !force
            && self.geometry.rings().len() == CLIPMAP_RING_COUNT
            && self.geometry.rings().iter().all(|ring| {
                config
                    .snapped_anchor(ring.level, camera)
                    .is_ok_and(|target| target == [ring.anchor.x, ring.anchor.z])
            })
        {
            self.last_field_evaluations = 0;
            return Ok(Vec::new());
        }
        let meta = std::cell::RefCell::new(TerrainMetaCache::new());
        let field = |x: f64, z: f64| {
            meta.borrow_mut()
                .entry(coordinate_key(x, z))
                .or_insert_with(|| SeoulScaleWorldField::sample_height_and_meta(x, z, sanctuary))
                .0
        };
        let mut staged = self.geometry.clone();
        let dirty = staged.update(&field, camera, budget, force)?;
        let meta = meta.into_inner();
        let mut shaded = Vec::with_capacity(dirty.len());
        for &level in &dirty {
            let index = level as usize;
            shaded.push((
                index,
                shade_ring(&staged.rings()[index], &meta, grass_cover)?,
            ));
        }
        self.geometry = staged;
        self.grass_cover = grass_cover;
        if !dirty.is_empty() {
            self.surface_revision = self.surface_revision.wrapping_add(1);
        }
        for (index, mesh) in shaded {
            self.meshes[index] = Some(mesh);
        }
        self.last_field_evaluations = meta.len();
        Ok(dirty.into_iter().map(|level| level as usize).collect())
    }

    /// Material cover mode of the committed CPU mesh.
    pub fn grass_cover(&self) -> bool {
        self.grass_cover
    }

    /// Actual geometry committed by the engine.
    pub fn rings(&self) -> &[GeoClipmapRing] {
        self.geometry.rings()
    }

    /// Increases only when a new committed terrain surface is published.
    pub fn surface_revision(&self) -> u64 {
        self.surface_revision
    }

    /// Committed surface height across all rings, excluding moving holes.
    pub fn surface_height_at(&self, wx: f64, wz: f64) -> Option<f64> {
        self.geometry.surface_height_at(wx, wz)
    }

    /// Render-ready mesh for an actual committed level.
    pub fn mesh(&self, level: usize) -> Option<&MeshData> {
        self.meshes.get(level).and_then(Option::as_ref)
    }

    /// Number of unique expensive field evaluations in the latest refresh.
    pub fn last_field_evaluations(&self) -> usize {
        self.last_field_evaluations
    }

    /// Count triangles from committed engine geometry, not a shadow counter.
    pub fn total_triangles(&self) -> u32 {
        self.rings()
            .iter()
            .map(|ring| ring.triangle_count() as u32)
            .sum()
    }

    /// Exact rendered triangle-plane height inside the committed solid center.
    /// Outside that footprint callers must use the analytical terrain field.
    pub fn rendered_ground_y(&self, wx: f64, wz: f64) -> Option<f64> {
        let ring = self.rings().first()?;
        let n = CLIPMAP_GRID_N as usize;
        let half = n as f64 * 0.5;
        let x = (wx - ring.anchor.x) / ring.step + half;
        let z = (wz - ring.anchor.z) / ring.step + half;
        if !x.is_finite() || !z.is_finite() || x < 0.0 || z < 0.0 || x > n as f64 || z > n as f64 {
            return None;
        }
        let ix = (x.floor() as usize).min(n - 1);
        let iz = (z.floor() as usize).min(n - 1);
        let tx = x - ix as f64;
        let tz = z - iz as f64;
        let stride = n + 1;
        let a = iz * stride + ix;
        let h00 = f64::from(ring.vertices[a].position[1]);
        let h10 = f64::from(ring.vertices[a + 1].position[1]);
        let h01 = f64::from(ring.vertices[a + stride].position[1]);
        let h11 = f64::from(ring.vertices[a + stride + 1].position[1]);
        let local = if tx <= tz {
            h00 + (h01 - h00) * tz + (h11 - h01) * tx
        } else {
            h00 + (h10 - h00) * tx + (h11 - h10) * tz
        };
        Some(ring.anchor.y + local)
    }
}

fn shade_ring(
    ring: &GeoClipmapRing,
    meta: &TerrainMetaCache,
    grass_cover: bool,
) -> EngineResult<MeshData> {
    let n = CLIPMAP_GRID_N as usize;
    let stride = n + 1;
    let grid_count = stride * stride;
    let sample = |ix: i32, iz: i32| -> EngineResult<TerrainMeta> {
        let x = ring.anchor.x + f64::from(ix) * ring.step;
        let z = ring.anchor.z + f64::from(iz) * ring.step;
        meta.get(&coordinate_key(x, z)).copied().ok_or_else(|| {
            EngineError::Internal("missing cached sample terrain metadata".to_owned())
        })
    };
    let mut vertices = Vec::with_capacity(ring.vertices.len());
    for (idx, v) in ring.vertices[..grid_count].iter().enumerate() {
        let ix = (idx % stride) as i32 - n as i32 / 2;
        let iz = (idx / stride) as i32 - n as i32 / 2;
        let wx = ring.anchor.x + f64::from(ix) * ring.step;
        let wz = ring.anchor.z + f64::from(iz) * ring.step;
        let (h, w, road) = sample(ix, iz)?;
        let avg_nb = (sample(ix - 1, iz)?.0
            + sample(ix + 1, iz)?.0
            + sample(ix, iz - 1)?.0
            + sample(ix, iz + 1)?.0)
            * 0.25;
        let normal = Vec3::from_array(v.normal);
        let mut shade =
            SeoulScaleWorldField::shade_surface_from_meta(wx, wz, h, normal, avg_nb, w, road);
        let mut ground_profile = [0.0, 0.0];
        if grass_cover {
            let density = grass_cover_density(wx, wz, h, normal, w, road) as f32;
            ground_profile = biome_ground_profile(density, w);
            let color = grass_palette(w);
            for (value, target) in shade.albedo.iter_mut().zip(color) {
                *value += (target - *value) * density * 0.72;
            }
            shade.roughness += (0.96 - shade.roughness) * density;
        }
        // Explicit generated-terrain profile UVs; the built-in renderer
        // reconstructs canonical texture coordinates from world position.
        vertices.push(PbrVertex::new(
            v.position,
            v.normal,
            [
                shade.albedo[0].clamp(0.01, 1.0),
                shade.albedo[1].clamp(0.01, 1.0),
                shade.albedo[2].clamp(0.01, 1.0),
                1.0,
            ],
            [ground_profile[0], ground_profile[1], shade.roughness, 0.02],
            [0.0, 0.0, 0.0],
            shade.ao,
        ));
    }
    // Preserve the sample's color-only transition. Geometry and normals are
    // already exact engine results; no second mesh/height morph is performed.
    if ring.level + 1 < CLIPMAP_RING_COUNT as u32 {
        for z in 0..=n {
            for x in 0..=n {
                let edge = (x as i32 - n as i32 / 2)
                    .abs()
                    .max((z as i32 - n as i32 / 2).abs());
                if edge <= 20 || (x % 2 == 0 && z % 2 == 0) {
                    continue;
                }
                let dx = x % 2;
                let dz = z % 2;
                let a = vertices[(z - dz) * stride + x - dx].color;
                let b = vertices[(z + dz) * stride + x + dx].color;
                let t = smootherstep_edges(20.0, 24.0, f64::from(edge)) as f32;
                for (c, (a, b)) in vertices[z * stride + x]
                    .color
                    .iter_mut()
                    .zip(a.into_iter().zip(b))
                    .take(3)
                {
                    *c += (0.5 * (a + b) - *c) * t;
                }
                if grass_cover {
                    let a = vertices[(z - dz) * stride + x - dx].uv_rough_metal[2];
                    let b = vertices[(z + dz) * stride + x + dx].uv_rough_metal[2];
                    let roughness = &mut vertices[z * stride + x].uv_rough_metal[2];
                    *roughness += (0.5 * (a + b) - *roughness) * t;
                    for lane in 0..2 {
                        let a = vertices[(z - dz) * stride + x - dx].uv_rough_metal[lane];
                        let b = vertices[(z + dz) * stride + x + dx].uv_rough_metal[lane];
                        let value = &mut vertices[z * stride + x].uv_rough_metal[lane];
                        *value += (0.5 * (a + b) - *value) * t;
                    }
                }
            }
        }
    }
    // Engine skirts are emitted in north/south/west/east segment pairs.
    // Use the same material attributes as the corresponding grid vertex.
    for (idx, v) in ring.vertices[grid_count..].iter().enumerate() {
        let segment = idx / 8;
        let endpoint = idx % 2;
        let parent = match (idx % 8) / 2 {
            0 => segment + endpoint,
            1 => n * stride + segment + endpoint,
            2 => (segment + endpoint) * stride,
            _ => (segment + endpoint) * stride + n,
        };
        let mut shaded = vertices[parent];
        shaded.pos = v.position;
        shaded.normal = v.normal;
        vertices.push(shaded);
    }
    Ok(MeshData {
        vertices,
        indices: ring.indices.clone(),
    })
}

/// Analytical triangle-plane fallback outside the committed solid mesh.
/// Use the same global ring-zero lattice and diagonal as the engine.
pub fn sample_unloaded_ground_y(
    wx: f64,
    wz: f64,
    sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>,
) -> f64 {
    let step = CLIPMAP_BASE_STEP_M;
    let x0 = (wx / step).floor() * step;
    let z0 = (wz / step).floor() * step;
    let tx = ((wx - x0) / step).clamp(0.0, 1.0);
    let tz = ((wz - z0) / step).clamp(0.0, 1.0);
    let h00 = SeoulScaleWorldField::sample_height(x0, z0, sanctuary_fn);
    let h10 = SeoulScaleWorldField::sample_height(x0 + step, z0, sanctuary_fn);
    let h01 = SeoulScaleWorldField::sample_height(x0, z0 + step, sanctuary_fn);
    let h11 = SeoulScaleWorldField::sample_height(x0 + step, z0 + step, sanctuary_fn);
    if tx <= tz {
        h00 + (h01 - h00) * tz + (h11 - h01) * tx
    } else {
        h00 + (h10 - h00) * tx + (h11 - h10) * tz
    }
}

// ---------------------------------------------------------------------------
// Bounded `O(1)` Cell Prop Streamer (`7 x 7 = 49` active cells, `<= 220` props)
// ---------------------------------------------------------------------------

/// Prop archetype instantiated by deterministic cell hashing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPropKind {
    SpectralTree,
    GothicPillar,
    RuinedArch,
    BasaltMonolith,
    RoadBrazier,
}

/// One materialized world prop inside the active `7 x 7` cell window.
#[derive(Debug, Clone, Copy)]
pub struct StreamedProp {
    pub kind: StreamPropKind,
    pub world_pos: DVec3,
    pub yaw_rad: f32,
    pub scale: f32,
    pub tint: [f32; 4],
}

/// Deterministic cell-hashed prop streamer holding at most 49 visited cells
/// and 220 props. The engine owns checked window order and bounded output;
/// the sample owns generation policy and preallocated storage.
#[derive(Debug, Clone)]
pub struct CellPropStreamer {
    grid_streamer: CellGridStreamer,
    props: Vec<StreamedProp>,
    #[cfg(test)]
    last_probe_stats: CellProbeStats,
    #[cfg(test)]
    last_visited: [[i32; 2]; MAX_ACTIVE_CELLS],
    #[cfg(test)]
    last_visited_len: usize,
}

const PROP_CELL_GRID: FiniteCellGrid =
    match FiniteCellGrid::new(CELL_SIZE_M, [CELL_GRID_DIM; 2], [CELL_GRID_DIM / 2; 2]) {
        Some(grid) => grid,
        None => panic!("invalid authored cell grid"),
    };

const PROP_GRID_STREAMER: CellGridStreamer = match CellGridStreamer::new(
    PROP_CELL_GRID,
    STREAM_WINDOW_RADIUS_CELLS as u32,
    MAX_ACTIVE_CELLS as u32,
    MAX_STREAMED_PROPS,
) {
    Some(streamer) => streamer,
    None => panic!("invalid authored cell window"),
};

impl Default for CellPropStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl CellPropStreamer {
    /// Creates an empty streamer ready to materialize cells around the player.
    pub fn new() -> Self {
        Self {
            grid_streamer: PROP_GRID_STREAMER,
            props: Vec::with_capacity(MAX_STREAMED_PROPS),
            #[cfg(test)]
            last_probe_stats: CellProbeStats::default(),
            #[cfg(test)]
            last_visited: [[0; 2]; MAX_ACTIVE_CELLS],
            #[cfg(test)]
            last_visited_len: 0,
        }
    }

    /// Converts canonical world X/Z to checked logical cell coordinates.
    /// A finite representable center may lie outside the finite grid.
    #[inline]
    pub fn world_to_cell(wx: f64, wz: f64) -> Option<[i32; 2]> {
        PROP_CELL_GRID.world_to_cell([wx, wz])
    }

    #[inline]
    fn center_cell(&self) -> Option<[i32; 2]> {
        self.grid_streamer.center_cell()
    }

    /// Number of actually visited cells, not nominal near ownership (<=49).
    #[inline]
    pub fn active_cell_count(&self) -> u32 {
        self.grid_streamer.visited_cells()
    }

    /// Slice of currently materialized biome props (<=220).
    #[inline]
    pub fn props(&self) -> &[StreamedProp] {
        &self.props
    }

    /// Rebuilds the clipped window only on a changed valid center.
    /// Invalid/unrepresentable coordinates retain the previous state.
    pub fn update(&mut self, wx: f64, wz: f64, sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>) {
        let mut stats = CellProbeStats::default();
        #[cfg(test)]
        let mut visited = [[0; 2]; MAX_ACTIVE_CELLS];
        #[cfg(test)]
        let mut visited_len = 0usize;
        let updated = self
            .grid_streamer
            .update([wx, wz], &mut self.props, |[cx, cz], writer| {
                #[cfg(test)]
                {
                    visited[visited_len] = [cx, cz];
                    visited_len += 1;
                }
                append_cell_props(cx, cz, sanctuary_fn, writer, &mut stats)
            });
        #[cfg(not(test))]
        let _ = updated;
        #[cfg(test)]
        if updated.is_some() {
            self.last_probe_stats = stats;
            self.last_visited = visited;
            self.last_visited_len = visited_len;
        }
    }
}

/// Counts generation work, not GPU visibility.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CellProbeStats {
    slots: usize,
    surface_samples: usize,
}

/// Appends the original canonical slot stream in its original order.
/// True means the caller's exact global cap interrupted candidate enumeration.
fn append_cell_props(
    cx: i32,
    cz: i32,
    sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>,
    props: &mut BoundedCellWriter<'_, StreamedProp>,
    stats: &mut CellProbeStats,
) -> bool {
    if !(0..CELL_GRID_DIM).contains(&cx) || !(0..CELL_GRID_DIM).contains(&cz) {
        return false;
    }
    let half_dim = CELL_GRID_DIM / 2;
    // Leave the handcrafted `(0, 0)` sanctuary clear of procedural clutter.
    let rel_x = cx - half_dim;
    let rel_z = cz - half_dim;
    if rel_x.abs() <= 1 && rel_z.abs() <= 1 {
        return false;
    }

    let mut seed = splitmix64(
        ((cx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ ((cz as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
            ^ 0xA54E_6A7E_2026,
    );
    let count = 2 + (seed % 4) as usize;
    for _ in 0..count {
        if props.is_full() {
            return true;
        }
        stats.slots += 1;
        seed = splitmix64(seed);
        let fx = (seed & 0xFFFF) as f64 / 65_535.0;
        seed = splitmix64(seed);
        let fz = (seed & 0xFFFF) as f64 / 65_535.0;
        seed = splitmix64(seed);
        let fyaw = ((seed & 0xFFFF) as f64 / 65_535.0) * TAU;
        seed = splitmix64(seed);
        let fscale = (seed & 0xFFFF) as f64 / 65_535.0;
        seed = splitmix64(seed);
        let pick = (seed % 100) as u32;

        let px = (rel_x as f64 + 0.08 + fx * 0.84) * CELL_SIZE_M;
        let pz = (rel_z as f64 + 0.08 + fz * 0.84) * CELL_SIZE_M;
        // Keep props clear of continental stone-causeway roadbeds.
        if SeoulScaleWorldField::sample_road_factor(px, pz) > 0.25 {
            continue;
        }
        stats.surface_samples += 1;
        let surf = SeoulScaleWorldField::sample_surface(px, pz, 2.5, sanctuary_fn);
        let py = surf.height;
        if py < RIVER_WATER_LEVEL_M + 2.5 || surf.normal.y < 0.72 {
            continue;
        }

        // Ecotone probabilistic biome selection from smooth partition-of-unity weights.
        let bw = SeoulScaleWorldField::sample_biome_weights(px, pz);
        let u_biome = (seed & 0xFFFF) as f64 / 65_535.0;
        let mut acc = 0.0_f64;
        let mut chosen = 0_usize;
        for (idx, &wi) in bw.iter().enumerate() {
            acc += wi;
            if u_biome <= acc {
                chosen = idx;
                break;
            }
        }
        let (kind, scale, tint) = match chosen {
            3 => {
                if pick < 68 {
                    (
                        StreamPropKind::SpectralTree,
                        (1.1 + fscale * 1.1) as f32,
                        [1.15, 0.96, 0.56, 1.0],
                    )
                } else {
                    (
                        StreamPropKind::GothicPillar,
                        (1.2 + fscale * 0.8) as f32,
                        [0.95, 0.88, 0.72, 1.0],
                    )
                }
            }
            5 | 6 => {
                if pick < 55 {
                    (
                        StreamPropKind::BasaltMonolith,
                        (1.8 + fscale * 2.2) as f32,
                        [0.32, 0.27, 0.26, 1.0],
                    )
                } else if pick < 85 {
                    (
                        StreamPropKind::RuinedArch,
                        (1.1 + fscale * 0.7) as f32,
                        [0.52, 0.42, 0.36, 1.0],
                    )
                } else {
                    (StreamPropKind::RoadBrazier, 1.25, [1.0, 0.85, 0.62, 1.0])
                }
            }
            4 => {
                if pick < 60 {
                    (
                        StreamPropKind::GothicPillar,
                        (1.4 + fscale * 1.2) as f32,
                        [0.52, 0.58, 0.62, 1.0],
                    )
                } else {
                    (
                        StreamPropKind::SpectralTree,
                        (0.95 + fscale * 0.9) as f32,
                        [0.45, 0.56, 0.52, 1.0],
                    )
                }
            }
            1 => {
                if pick < 45 {
                    (
                        StreamPropKind::BasaltMonolith,
                        (2.2 + fscale * 2.4) as f32,
                        [0.56, 0.58, 0.64, 1.0],
                    )
                } else if pick < 80 {
                    (
                        StreamPropKind::SpectralTree,
                        (0.9 + fscale * 0.85) as f32,
                        [0.72, 0.76, 0.82, 1.0],
                    )
                } else {
                    (
                        StreamPropKind::RuinedArch,
                        (1.2 + fscale * 0.9) as f32,
                        [0.70, 0.72, 0.78, 1.0],
                    )
                }
            }
            _ => {
                if pick < 48 {
                    (
                        StreamPropKind::SpectralTree,
                        (0.95 + fscale * 0.85) as f32,
                        [0.86, 0.82, 0.68, 1.0],
                    )
                } else if pick < 78 {
                    (
                        StreamPropKind::RuinedArch,
                        (1.0 + fscale * 0.6) as f32,
                        [0.78, 0.76, 0.72, 1.0],
                    )
                } else {
                    (
                        StreamPropKind::GothicPillar,
                        (1.0 + fscale * 0.7) as f32,
                        [0.76, 0.74, 0.70, 1.0],
                    )
                }
            }
        };
        if props
            .push(StreamedProp {
                kind,
                world_pos: DVec3::new(px, py, pz),
                yaw_rad: fyaw as f32,
                scale,
                tint,
            })
            .is_err()
        {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Bounded camera-local vista vegetation. The original sanctuary pool is
// separate. Stable world cells are retained only in the active window.
const GRASS_CELL_M: f64 = 16.0;
const GRASS_CELL_RADIUS: i32 = 4;
const GRASS_CELL_LIMIT: usize = 81;
const GRASS_CELL_BUDGET: usize = 8;
const GRASS_SLOTS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq)]
struct GrassRoot {
    slot: usize,
    xz: [f64; 2],
    scale: f32,
    height: f32,
    yaw: f32,
    phase: f32,
    color: [f32; 3],
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GrassUpdateReceipt {
    pub cells: usize,
    pub filled_cells: usize,
    pub field_evaluations: usize,
    pub projected_roots: usize,
    pub rows: usize,
}

/// Renderer-neutral sample grass row, also available to headless builds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VistaGrassRow {
    pub position: Vec3,
    pub scale: f32,
    pub height_mul: f32,
    pub yaw: f32,
    pub phase: f32,
    pub color: [f32; 3],
    pub tip_boost: f32,
}

#[derive(Debug, Default)]
pub struct VistaGrass {
    cells: std::collections::BTreeMap<[i32; 2], Vec<GrassRoot>>,
    rows: Vec<VistaGrassRow>,
    projected_revision: Option<u64>,
    origin: Option<DVec3>,
    receipt: GrassUpdateReceipt,
    medium: MediumGrass,
    projected_cells: std::collections::BTreeMap<[i32; 2], std::ops::Range<usize>>,
}
fn canonical_grass_candidate(
    cell: [i32; 2],
    slot: usize,
    sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
    field_evaluations: &mut usize,
) -> Option<GrassRoot> {
    // 8 x 8 strata, two independent candidates per stratum.
    let key = splitmix64(
        (cell[0] as u64).wrapping_mul(0x9e3779b97f4a7c15)
            ^ (cell[1] as u64).wrapping_mul(0xd6e8feb86659fd93)
            ^ (slot as u64).wrapping_mul(0xa0761d6478bd642f),
    );
    let rand = |i| (splitmix64(key ^ i) >> 11) as f64 / ((1_u64 << 53) as f64);
    let x = (f64::from(cell[0]) + (f64::from((slot % 8) as u32) + rand(1)) / 8.0) * GRASS_CELL_M;
    let z =
        (f64::from(cell[1]) + (f64::from(((slot / 8) % 8) as u32) + rand(2)) / 8.0) * GRASS_CELL_M;
    if x.abs() > WORLD_HALF_SPAN_M
        || z.abs() > WORLD_HALF_SPAN_M
        || x.hypot(z) <= GRASS_CORE_RADIUS_M
    {
        return None;
    }
    let (h, w, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, sanctuary);
    *field_evaluations += 1;
    // Flat terrain supplies an upper bound on the final density:
    // the slope factor can only reduce it. Reject improbable roots
    // before four additional analytical height evaluations.
    let threshold = rand(3);
    if !h.is_finite()
        || !road.is_finite()
        || threshold >= grass_cover_density(x, z, h, Vec3::Y, w, road)
    {
        return None;
    }
    let hl = SeoulScaleWorldField::sample_height(x - 1.0, z, sanctuary);
    let hr = SeoulScaleWorldField::sample_height(x + 1.0, z, sanctuary);
    let hd = SeoulScaleWorldField::sample_height(x, z - 1.0, sanctuary);
    let hu = SeoulScaleWorldField::sample_height(x, z + 1.0, sanctuary);
    *field_evaluations += 4;
    let n = Vec3::new((hl - hr) as f32, 2.0, (hd - hu) as f32).normalize();
    let density = grass_cover_density(x, z, h, n, w, road);
    if !n.is_finite() || !density.is_finite() || threshold >= density {
        return None;
    }
    let c = grass_palette(w);
    Some(GrassRoot {
        slot,
        xz: [x, z],
        scale: (0.7 + 0.5 * rand(4)) as f32,
        height: (0.45 + 0.4 * rand(5)) as f32,
        yaw: (TAU * rand(6)) as f32,
        phase: (TAU * rand(7)) as f32,
        color: c.map(|v| (v * 2.5).clamp(0.0, 1.0)),
    })
}

const MEDIUM_GRASS_RADIUS: i32 = 12;
const MEDIUM_GRASS_CELL_LIMIT: usize = 625;
const MEDIUM_GRASS_BUDGET: usize = 8;
const MEDIUM_GRASS_ROOTS: usize = 2;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MediumGrassReceipt {
    pub cells: usize,
    pub filled_cells: usize,
    pub field_evaluations: usize,
    pub derived_cells: usize,
    pub projected_roots: usize,
    pub parent_cells: usize,
    pub near_ready_cells: usize,
    pub fallback_cells: usize,
    pub rows: usize,
}

#[derive(Debug, Default)]
struct MediumGrass {
    cells: std::collections::BTreeMap<[i32; 2], Vec<GrassRoot>>,
    rows: Vec<VistaGrassRow>,
    near_rows: Vec<VistaGrassRow>,
    revision: Option<u64>,
    origin: Option<DVec3>,
    center: Option<[i32; 2]>,
    receipt: MediumGrassReceipt,
}

fn grass_cell_in(cell: [i32; 2], center: [i32; 2], radius: i32) -> bool {
    cell.iter()
        .zip(center)
        .all(|(v, c)| (*v - c).abs() <= radius)
}

fn medium_rank(cell: [i32; 2], slot: usize) -> (u64, usize) {
    (
        splitmix64(
            (cell[0] as u64).wrapping_mul(0x9e3779b97f4a7c15)
                ^ (cell[1] as u64).wrapping_mul(0xd6e8feb86659fd93)
                ^ (slot as u64).wrapping_mul(0xa0761d6478bd642f)
                ^ 0x8cb92baa3f3d8dd7,
        ),
        slot,
    )
}

fn medium_from_near(cell: [i32; 2], roots: &[GrassRoot]) -> Vec<GrassRoot> {
    let mut selected = roots.to_vec();
    selected.sort_unstable_by_key(|r| medium_rank(cell, r.slot));
    selected.truncate(MEDIUM_GRASS_ROOTS);
    selected
}

// A missing committed surface is not a confirmed empty cell. Reject the
// complete projection; below-water accepted roots simply emit no rows.
fn project_grass_cell(
    roots: &[GrassRoot],
    clipmap: &SampleClipmap,
    origin: DVec3,
    projected_roots: &mut usize,
) -> Option<Vec<VistaGrassRow>> {
    let mut result = Vec::with_capacity(roots.len());
    for root in roots {
        *projected_roots += 1;
        let y = clipmap.surface_height_at(root.xz[0], root.xz[1])?;
        if !y.is_finite() {
            return None;
        }
        if y <= RIVER_WATER_LEVEL_M + 2.5 {
            continue;
        }
        let position = (DVec3::new(root.xz[0], y, root.xz[1]) - origin).as_vec3();
        if !position.is_finite() {
            return None;
        }
        result.push(VistaGrassRow {
            position,
            scale: root.scale,
            height_mul: root.height,
            yaw: root.yaw,
            phase: root.phase,
            color: root.color,
            tip_boost: 0.35,
        });
    }
    Some(result)
}
impl VistaGrass {
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }

    pub fn rows(&self) -> &[VistaGrassRow] {
        &self.rows
    }
    pub fn receipt(&self) -> GrassUpdateReceipt {
        self.receipt
    }

    pub fn medium_rows(&self) -> &[VistaGrassRow] {
        &self.medium.rows
    }
    /// Clearance is unknown until every intersected canonical near parent has
    /// a complete committed projection. Check readiness before any rejection.
    #[cfg(any(feature = "native-demo", feature = "web-demo"))]
    pub(crate) fn patch_old_clearance(
        &self,
        x: f64,
        z: f64,
        clearance: f64,
        revision: u64,
    ) -> Option<bool> {
        if self.projected_revision != Some(revision) {
            return None;
        }
        let min = [
            ((x - clearance) / GRASS_CELL_M).floor() as i32,
            ((z - clearance) / GRASS_CELL_M).floor() as i32,
        ];
        let max = [
            ((x + clearance) / GRASS_CELL_M).floor() as i32,
            ((z + clearance) / GRASS_CELL_M).floor() as i32,
        ];
        let mut clear = true;
        for iz in min[1]..=max[1] {
            for ix in min[0]..=max[0] {
                let cell = [ix, iz];
                if !self.projected_cells.contains_key(&cell) {
                    return None;
                }
                let roots = self.cells.get(&cell)?;
                clear &= !roots
                    .iter()
                    .any(|r| (r.xz[0] - x).hypot(r.xz[1] - z) < clearance);
            }
        }
        Some(clear)
    }

    #[cfg(all(test, not(target_arch = "wasm32"), feature = "native-demo"))]
    pub(crate) fn test_patch_parent_ready(&self, cell: [i32; 2], revision: u64) -> bool {
        self.projected_revision == Some(revision) && self.projected_cells.contains_key(&cell)
    }

    #[cfg(all(test, not(target_arch = "wasm32"), feature = "native-demo"))]
    pub(crate) fn test_patch_old_clearance(
        &self,
        x: f64,
        z: f64,
        clearance: f64,
        revision: u64,
    ) -> Option<bool> {
        if self.projected_revision != Some(revision) {
            return None;
        }
        let min = [
            ((x - clearance) / GRASS_CELL_M).floor() as i32,
            ((z - clearance) / GRASS_CELL_M).floor() as i32,
        ];
        let max = [
            ((x + clearance) / GRASS_CELL_M).floor() as i32,
            ((z + clearance) / GRASS_CELL_M).floor() as i32,
        ];
        for iz in min[1]..=max[1] {
            for ix in min[0]..=max[0] {
                let cell = [ix, iz];
                if !self.projected_cells.contains_key(&cell) {
                    return None;
                }
                let roots = self.cells.get(&cell)?;
                if roots
                    .iter()
                    .any(|root| (root.xz[0] - x).hypot(root.xz[1] - z) < clearance)
                {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    pub fn owned_near_rows(&self) -> &[VistaGrassRow] {
        &self.medium.near_rows
    }
    pub fn medium_receipt(&self) -> MediumGrassReceipt {
        self.medium.receipt
    }

    /// Two explicit geometry tiers, one owner per cell. A caller publishes
    /// both batches only after the committed terrain upload succeeds.
    pub fn update_with_medium(
        &mut self,
        camera: [f64; 2],
        origin: DVec3,
        clipmap: &SampleClipmap,
        sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
        settle: bool,
    ) -> bool {
        if !origin.is_finite()
            || camera
                .iter()
                .any(|v| !v.is_finite() || v.abs() > WORLD_HALF_SPAN_M)
        {
            let changed = !self.medium.rows.is_empty() || !self.medium.near_rows.is_empty();
            self.invalidate();
            return changed;
        }
        let center = camera.map(|v| (v / GRASS_CELL_M).floor() as i32);
        let medium = &mut self.medium;
        let mut receipt = MediumGrassReceipt::default();
        let old_count = medium.cells.len();
        medium
            .cells
            .retain(|cell, _| grass_cell_in(*cell, center, MEDIUM_GRASS_RADIUS));
        let mut dirty = old_count != medium.cells.len() || medium.center != Some(center);
        // Derive outgoing parents before the old near window is evicted.
        for (&cell, roots) in &self.cells {
            if !grass_cell_in(cell, center, GRASS_CELL_RADIUS)
                && grass_cell_in(cell, center, MEDIUM_GRASS_RADIUS)
                && !medium.cells.contains_key(&cell)
            {
                medium.cells.insert(cell, medium_from_near(cell, roots));
                receipt.derived_cells += 1;
                dirty = true;
            }
        }
        let near_changed = self.update(camera, origin, clipmap, sanctuary, settle);
        let medium = &mut self.medium;
        let mut missing = Vec::with_capacity(MEDIUM_GRASS_CELL_LIMIT);
        for z in -MEDIUM_GRASS_RADIUS..=MEDIUM_GRASS_RADIUS {
            for x in -MEDIUM_GRASS_RADIUS..=MEDIUM_GRASS_RADIUS {
                let cell = [center[0] + x, center[1] + z];
                if !grass_cell_in(cell, center, GRASS_CELL_RADIUS)
                    && !medium.cells.contains_key(&cell)
                {
                    missing.push((x * x + z * z, cell));
                }
            }
        }
        missing.sort_unstable();
        for (_, cell) in missing.into_iter().take(if settle {
            MEDIUM_GRASS_CELL_LIMIT
        } else {
            MEDIUM_GRASS_BUDGET
        }) {
            let mut slots: [usize; GRASS_SLOTS] = std::array::from_fn(|i| i);
            slots.sort_unstable_by_key(|&slot| medium_rank(cell, slot));
            let selected = slots
                .into_iter()
                .filter_map(|slot| {
                    canonical_grass_candidate(cell, slot, sanctuary, &mut receipt.field_evaluations)
                })
                .take(MEDIUM_GRASS_ROOTS)
                .collect();
            medium.cells.insert(cell, selected);
            receipt.filled_cells += 1;
            dirty = true;
        }
        dirty |= near_changed
            || self.receipt.filled_cells != 0
            || medium.revision != Some(clipmap.surface_revision())
            || medium.origin != Some(origin);
        let changed = if dirty {
            let mut near_rows = Vec::new();
            let mut rows = Vec::new();
            for range in self.projected_cells.values() {
                near_rows.extend_from_slice(&self.rows[range.clone()]);
            }
            for (&cell, roots) in &medium.cells {
                if self.projected_cells.contains_key(&cell) {
                    continue;
                }
                if let Some(projected) =
                    project_grass_cell(roots, clipmap, origin, &mut receipt.projected_roots)
                {
                    receipt.parent_cells += 1;
                    if grass_cell_in(cell, center, GRASS_CELL_RADIUS) {
                        receipt.fallback_cells += 1;
                    }
                    rows.extend(projected);
                }
            }
            receipt.near_ready_cells = self.projected_cells.len();
            let changed = medium.rows != rows || medium.near_rows != near_rows;
            medium.rows = rows;
            medium.near_rows = near_rows;
            medium.revision = Some(clipmap.surface_revision());
            medium.origin = Some(origin);
            medium.center = Some(center);
            changed
        } else {
            receipt.parent_cells = medium.receipt.parent_cells;
            receipt.near_ready_cells = medium.receipt.near_ready_cells;
            receipt.fallback_cells = medium.receipt.fallback_cells;
            false
        };
        receipt.cells = medium.cells.len();
        receipt.rows = medium.rows.len();
        debug_assert!(
            receipt.cells <= MEDIUM_GRASS_CELL_LIMIT
                && receipt.rows <= MEDIUM_GRASS_CELL_LIMIT * MEDIUM_GRASS_ROOTS
        );
        medium.receipt = receipt;
        changed
    }
    /// Returns whether the uploaded rows must change. The normal path evaluates
    /// no more than eight new cells; explicit settle finishes only this window.
    /// Stationary committed geometry does not reprobe the field or upload rows.
    pub fn update(
        &mut self,
        camera: [f64; 2],
        origin: DVec3,
        clipmap: &SampleClipmap,
        sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
        settle: bool,
    ) -> bool {
        self.receipt = GrassUpdateReceipt::default();
        if !origin.is_finite()
            || camera
                .iter()
                .any(|v| !v.is_finite() || v.abs() > WORLD_HALF_SPAN_M)
        {
            let changed = !self.rows.is_empty();
            self.invalidate();
            return changed;
        }
        let center = camera.map(|v| (v / GRASS_CELL_M).floor() as i32);
        let before = self.cells.len();
        self.cells.retain(|cell, _| {
            cell.iter()
                .zip(center)
                .all(|(v, c)| (*v - c).abs() <= GRASS_CELL_RADIUS)
        });
        let mut changed = before != self.cells.len();
        let mut missing = Vec::with_capacity(GRASS_CELL_LIMIT);
        for z in -GRASS_CELL_RADIUS..=GRASS_CELL_RADIUS {
            for x in -GRASS_CELL_RADIUS..=GRASS_CELL_RADIUS {
                let cell = [center[0] + x, center[1] + z];
                if !self.cells.contains_key(&cell) {
                    missing.push((x * x + z * z, cell));
                }
            }
        }
        missing.sort_unstable();
        for (_, cell) in missing.into_iter().take(if settle {
            GRASS_CELL_LIMIT
        } else {
            GRASS_CELL_BUDGET
        }) {
            let mut roots = Vec::new();
            for slot in 0..GRASS_SLOTS {
                if let Some(root) = canonical_grass_candidate(
                    cell,
                    slot,
                    sanctuary,
                    &mut self.receipt.field_evaluations,
                ) {
                    roots.push(root);
                }
            }
            changed = true;
            self.cells.insert(cell, roots);
            self.receipt.filled_cells += 1;
        }
        if changed
            || self.projected_revision != Some(clipmap.surface_revision())
            || self.origin != Some(origin)
        {
            let mut rows = Vec::new();
            self.projected_cells.clear();
            for (&cell, roots) in &self.cells {
                let start = rows.len();
                let mut ready = true;
                for root in roots {
                    self.receipt.projected_roots += 1;
                    let Some(y) = clipmap.surface_height_at(root.xz[0], root.xz[1]) else {
                        ready = false;
                        continue;
                    };
                    if !y.is_finite() {
                        ready = false;
                    }
                    if y > RIVER_WATER_LEVEL_M + 2.5 {
                        let position = (DVec3::new(root.xz[0], y, root.xz[1]) - origin).as_vec3();
                        if !position.is_finite() {
                            ready = false;
                            continue;
                        }
                        rows.push(VistaGrassRow {
                            position,
                            scale: root.scale,
                            height_mul: root.height,
                            yaw: root.yaw,
                            phase: root.phase,
                            color: root.color,
                            tip_boost: 0.35,
                        });
                    }
                }
                if ready {
                    self.projected_cells.insert(cell, start..rows.len());
                }
            }
            self.projected_revision = Some(clipmap.surface_revision());
            self.origin = Some(origin);
            changed = self.rows != rows;
            self.rows = rows;
        }
        self.receipt.cells = self.cells.len();
        self.receipt.rows = self.rows.len();
        changed
    }
}

// ---------------------------------------------------------------------------
// Bounded distant forest representation across fixed 1024m cells.
// ---------------------------------------------------------------------------
const FOREST_TILE_CELLS: i32 = 8;
const FOREST_TILES_PER_SIDE: i32 = CELL_GRID_DIM / FOREST_TILE_CELLS;
const FOREST_TILE_M: f64 = CELL_SIZE_M * FOREST_TILE_CELLS as f64;
const FOREST_MAX_REFINED_TILES: usize = 25;
const FOREST_FINE_ENTER_M: f64 = 1400.0;
const FOREST_FINE_EXIT_M: f64 = 1800.0;
const FOREST_MEDIUM_CELL_BUDGET: usize = 64;
const FOREST_COARSE_TILE_BUDGET: usize = 24;
const FAR_ROOTS_PER_QUADRANT: usize = 4;

// One independently bounded, near-camera visual stand layer; the old mixed
// props and distant catalogue remain intact. One immutable candidate slot per
// signed half-open 16m cell. No new full-detail trees or far representatives.
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_CELL_M: f64 = 16.0;
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_RADIUS: i32 = 12;
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_MAX_CELLS: usize = 625;
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_FILL_BUDGET: usize = 8;
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_CLEARANCE_M: f64 = 7.0;
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_OLD_CLEARANCE_M: f64 = 5.0;
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
const STAND_ADMISSION: f64 = 0.75;

#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StandRoot {
    pub key: [i32; 2],
    pub world_pos: DVec3,
    pub yaw_rad: f32,
    pub scale: f32,
    pub tint: [f32; 4],
}

#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct StandReceipt {
    pub cells: usize,
    pub filled: usize,
    pub neighbor_proposals: usize,
    pub field_probes: usize,
    pub old_parent_probes: usize,
    pub old_parent_cells: usize,
    pub projected: usize,
    pub rows: usize,
}

#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
#[derive(Debug, Default)]
pub(crate) struct ForestStand {
    cells: std::collections::BTreeMap<[i32; 2], Option<StandRoot>>,
    old_parents: std::collections::BTreeMap<[i32; 2], Vec<StreamedProp>>,
    projected: Vec<StandRoot>,
    last_near: Option<[i32; 2]>,
    last_revision: Option<u64>,
    receipt: StandReceipt,
}

#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
fn stand_proposal(key: [i32; 2]) -> ([f64; 2], u64) {
    let seed = splitmix64(
        (key[0] as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (key[1] as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ 0xF05E_A702_2027,
    );
    let unit = |h: u64| (h >> 11) as f64 / ((1u64 << 53) as f64);
    (
        [
            (f64::from(key[0]) + unit(splitmix64(seed))) * STAND_CELL_M,
            (f64::from(key[1]) + unit(splitmix64(seed ^ 0xA3E5))) * STAND_CELL_M,
        ],
        seed,
    )
}

// Conservative symmetric Matérn-II thinning against all potential slots,
// even when a neighboring proposal is later biome-rejected. This may leave
// gaps, but the stable ordering cannot create a cross-cell conflict and does
// not depend on the camera, cache contents, iteration order, or terrain state.
#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
fn stand_spaced(key: [i32; 2], p: [f64; 2], priority: u64, receipt: &mut StandReceipt) -> bool {
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx == 0 && dz == 0 {
                continue;
            }
            let other = [key[0] + dx, key[1] + dz];
            let (q, rank) = stand_proposal(other);
            receipt.neighbor_proposals += 1;
            if (rank, other) < (priority, key)
                && (p[0] - q[0]).hypot(p[1] - q[1]) < STAND_CLEARANCE_M
            {
                return false;
            }
        }
    }
    true
}

#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
fn stand_candidate(
    key: [i32; 2],
    strength: f64,
    stand: &mut ForestStand,
    sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
) -> Option<StandRoot> {
    let (p, seed) = stand_proposal(key);
    let [x, z] = p;
    let cell = CellPropStreamer::world_to_cell(x, z)?;
    if !(-WORLD_HALF_SPAN_M..WORLD_HALF_SPAN_M).contains(&x)
        || !(-WORLD_HALF_SPAN_M..WORLD_HALF_SPAN_M).contains(&z)
        || x.hypot(z) <= SANCTUARY_BLEND_RADIUS_M
        // Reserve the authored colossal tree's declared footprint; this is
        // not a general landmark-radius or mesh collision policy.
        || MACRO_LANDMARKS.iter().any(|lm| lm.kind == LandmarkKind::RadiantWorldTree && (x-lm.xz[0]).hypot(z-lm.xz[1]) <= f64::from(lm.radius_m))
        || cell.iter().any(|v| !(0..CELL_GRID_DIM).contains(v))
    {
        return None;
    }
    if !stand_spaced(key, p, seed, &mut stand.receipt) {
        return None;
    }
    let weights = SeoulScaleWorldField::sample_biome_weights(x, z);
    let suitability = weights
        .iter()
        .zip([0.09, 0.16, 0.24, 1.0, 0.38, 0.018, 0.012])
        .map(|(w, d)| w * d)
        .sum::<f64>();
    let patch = 0.4 + 0.6 * value_noise_2d(x / 112. + 17.0, z / 112. - 31.0);
    let acceptance = (splitmix64(seed ^ 0x47B1) >> 11) as f64 / ((1u64 << 53) as f64);
    if acceptance >= suitability * patch * strength {
        return None;
    }
    if SeoulScaleWorldField::sample_road_factor(x, z) > 0.25 {
        return None;
    }
    stand.receipt.field_probes += 1;
    let surf = SeoulScaleWorldField::sample_surface(x, z, 2.5, sanctuary);
    if !surf.height.is_finite()
        || surf.height < RIVER_WATER_LEVEL_M + 2.5
        || !surf.normal.is_finite()
        || surf.normal.y < 0.72
    {
        return None;
    }
    // Exclude every canonical old prop in overlapping parent cells, not only
    // the old visible capped prefix. Cached full old enumeration stays bounded.
    let min =
        CellPropStreamer::world_to_cell(x - STAND_OLD_CLEARANCE_M, z - STAND_OLD_CLEARANCE_M)?;
    let max =
        CellPropStreamer::world_to_cell(x + STAND_OLD_CLEARANCE_M, z + STAND_OLD_CLEARANCE_M)?;
    for cz in min[1]..=max[1] {
        for cx in min[0]..=max[0] {
            let old = stand.old_parents.entry([cx, cz]).or_insert_with(|| {
                let mut props = Vec::with_capacity(5);
                let mut stats = CellProbeStats::default();
                append_cell_props(
                    cx,
                    cz,
                    sanctuary,
                    &mut BoundedCellWriter::new(&mut props, usize::MAX),
                    &mut stats,
                );
                stand.receipt.old_parent_probes += stats.surface_samples;
                props
            });
            if old
                .iter()
                .any(|q| (q.world_pos.x - x).hypot(q.world_pos.z - z) < STAND_OLD_CLEARANCE_M)
            {
                return None;
            }
        }
    }
    let unit = |h: u64| (h >> 11) as f64 / ((1u64 << 53) as f64);
    Some(StandRoot {
        key,
        world_pos: DVec3::new(x, surf.height, z),
        yaw_rad: (unit(splitmix64(seed ^ 0x25B3)) * TAU) as f32,
        scale: (1.1 + 0.55 * unit(splitmix64(seed ^ 0x81C7))) as f32,
        tint: [0.86, 0.82, 0.68, 1.0],
    })
}

#[cfg(any(test, feature = "native-demo", feature = "web-demo"))]
impl ForestStand {
    pub(crate) fn roots(&self) -> &[StandRoot] {
        &self.projected
    }
    #[cfg(test)]
    pub(crate) fn receipt(&self) -> StandReceipt {
        self.receipt
    }
    // A pending or failed GPU terrain publication hides projected rows but
    // does not discard the immutable canonical cache. Reproject after ack.
    pub(crate) fn suspend_projection(&mut self) {
        self.projected.clear();
        self.last_revision = None;
        self.receipt = StandReceipt {
            cells: self.cells.len(),
            old_parent_cells: self.old_parents.len(),
            ..Default::default()
        };
    }
    pub(crate) fn invalidate(&mut self) {
        *self = Self::default();
    }
    pub(crate) fn update(
        &mut self,
        cam: [f64; 2],
        near: &CellPropStreamer,
        clip: &SampleClipmap,
        sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
        settle: bool,
    ) {
        self.receipt = StandReceipt::default();
        if cam
            .iter()
            .any(|v| !v.is_finite() || v.abs() > WORLD_HALF_SPAN_M + STAND_CELL_M)
        {
            self.invalidate();
            return;
        }
        let Some(near_cell) = near.center_cell() else {
            self.invalidate();
            return;
        };
        let center = cam.map(|v| (v / STAND_CELL_M).floor() as i32);
        let old_len = self.cells.len();
        self.cells.retain(|key, _| {
            (key[0] - center[0]).abs() <= STAND_RADIUS && (key[1] - center[1]).abs() <= STAND_RADIUS
        });
        let parent = center.map(|v| v.div_euclid(8) + CELL_GRID_DIM / 2);
        self.old_parents
            .retain(|key, _| (key[0] - parent[0]).abs() <= 3 && (key[1] - parent[1]).abs() <= 3);
        let mut pending = Vec::with_capacity(STAND_MAX_CELLS);
        for z in center[1] - STAND_RADIUS..=center[1] + STAND_RADIUS {
            for x in center[0] - STAND_RADIUS..=center[0] + STAND_RADIUS {
                let key = [x, z];
                if !self.cells.contains_key(&key) {
                    let dx = x - center[0];
                    let dz = z - center[1];
                    pending.push((dx * dx + dz * dz, key));
                }
            }
        }
        pending.sort_unstable();
        let mut changed = old_len != self.cells.len() || self.last_near != Some(near_cell);
        for (_, key) in pending.into_iter().take(if settle {
            STAND_MAX_CELLS
        } else {
            STAND_FILL_BUDGET
        }) {
            let root = stand_candidate(key, STAND_ADMISSION, self, sanctuary);
            self.cells.insert(key, root);
            self.receipt.filled += 1;
            changed = true;
        }
        debug_assert!(self.cells.len() <= STAND_MAX_CELLS && self.old_parents.len() <= 49);
        let revision = clip.surface_revision();
        if changed || self.last_revision != Some(revision) {
            self.projected.clear();
            for mut root in self.cells.values().flatten().copied() {
                self.receipt.projected += 1;
                let p = root.world_pos;
                // The old distant catalogue owns only outside the nominal old
                // near window. Reserve a clearance halo entirely within that
                // same window, independent of its actual capped near prefix.
                if ![-STAND_OLD_CLEARANCE_M, STAND_OLD_CLEARANCE_M]
                    .into_iter()
                    .all(|dx| {
                        [-STAND_OLD_CLEARANCE_M, STAND_OLD_CLEARANCE_M]
                            .into_iter()
                            .all(|dz| near_owns(p + DVec3::new(dx, 0., dz), near_cell))
                    })
                {
                    continue;
                }
                if near.props().iter().any(|q| {
                    (q.world_pos.x - p.x).hypot(q.world_pos.z - p.z) < STAND_OLD_CLEARANCE_M
                }) {
                    continue;
                }
                if let Some(y) = clip.surface_height_at(p.x, p.z)
                    && y.is_finite()
                    && y >= RIVER_WATER_LEVEL_M + 2.5
                {
                    root.world_pos.y = y;
                    self.projected.push(root);
                }
            }
        }
        self.last_near = Some(near_cell);
        self.last_revision = Some(revision);
        self.receipt.cells = self.cells.len();
        self.receipt.old_parent_cells = self.old_parents.len();
        self.receipt.rows = self.projected.len();
    }
}
/// Opaque shared canopy proxies, not a count of full-detail individual trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForestDetail {
    Medium,
    Far,
}

/// One canonical root and low-detail canopy instance.
#[derive(Debug, Clone, Copy)]
pub struct ForestProxy {
    pub world_pos: DVec3,
    pub yaw_rad: f32,
    pub scale: f32,
    pub tint: [f32; 4],
    pub detail: ForestDetail,
}

/// Actual CPU generation and committed-surface projection work for one update.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ForestUpdateReceipt {
    pub coarse_tiles: usize,
    pub catalog_tiles_ready: usize,
    pub catalog_tiles_total: usize,
    pub refined_tiles: usize,
    /// Complete children retained while their coarse fallback is pending.
    pub retained_children: usize,
    /// Domains with neither a ready parent nor complete children.
    pub unavailable_tiles: usize,
    pub medium_cells_evaluated: usize,
    pub candidate_slots: usize,
    pub surface_samples: usize,
    pub projected_roots: usize,
    pub medium_instances: usize,
    pub far_instances: usize,
}

#[derive(Debug, Clone)]
struct ForestTile {
    x: i32,
    z: i32,
    far: Vec<ForestProxy>,
    initialized: bool,
    medium: Vec<ForestProxy>,
    refined: bool,
    progress: usize,
}
impl ForestTile {
    fn coverage(&self) -> pp_world::CoverageReadiness {
        pp_world::CoverageReadiness {
            parent_ready: self.initialized,
            children_complete: self.refined,
        }
    }

    fn min_cell(&self) -> [i32; 2] {
        [self.x * FOREST_TILE_CELLS, self.z * FOREST_TILE_CELLS]
    }
    fn distance(&self, cam: [f64; 2]) -> f64 {
        let lo_x = f64::from(self.x) * FOREST_TILE_M - WORLD_HALF_SPAN_M;
        let lo_z = f64::from(self.z) * FOREST_TILE_M - WORLD_HALF_SPAN_M;
        let dx = (lo_x - cam[0])
            .max(cam[0] - (lo_x + FOREST_TILE_M))
            .max(0.0);
        let dz = (lo_z - cam[1])
            .max(cam[1] - (lo_z + FOREST_TILE_M))
            .max(0.0);
        dx.hypot(dz)
    }
    fn intersects_near(&self, near: [i32; 2]) -> bool {
        let [x, z] = self.min_cell().map(i64::from);
        let [nx, nz] = near.map(i64::from);
        let r = i64::from(STREAM_WINDOW_RADIUS_CELLS);
        let size = i64::from(FOREST_TILE_CELLS);
        x <= nx + r && x + size > nx - r && z <= nz + r && z + size > nz - r
    }
}
fn forest_proxy(p: StreamedProp, detail: ForestDetail) -> ForestProxy {
    ForestProxy {
        world_pos: p.world_pos,
        yaw_rad: p.yaw_rad,
        scale: p.scale,
        tint: p.tint,
        detail,
    }
}
fn near_owns(pos: DVec3, near: [i32; 2]) -> bool {
    CellPropStreamer::world_to_cell(pos.x, pos.z).is_some_and(|cell| {
        FiniteCellGrid::nominal_contains(near, STREAM_WINDOW_RADIUS_CELLS as u32, cell)
    })
}

// Deterministic stratified representative groves: one sampled canonical 128m
// cell per 512m quadrant, from the original biome tree slot distribution.
// Additional small root proxies represent local aggregate canopy coverage,
// not individual tree identities; they retain realistic tree heights.
fn coarse_forest_tile(
    x: i32,
    z: i32,
    sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
    stats: &mut CellProbeStats,
) -> ForestTile {
    let mut far = Vec::new();
    let mut scratch = Vec::with_capacity(5);
    for qz in 0..2 {
        for qx in 0..2 {
            let cell_x = x * FOREST_TILE_CELLS + qx * 4;
            let cell_z = z * FOREST_TILE_CELLS + qz * 4;
            let mut seed = splitmix64(
                (cell_x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    ^ (cell_z as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
                    ^ 0xF041_2026,
            );
            let cx = cell_x + (seed & 3) as i32;
            let cz = cell_z + ((seed >> 2) & 3) as i32;
            scratch.clear();
            append_cell_props(
                cx,
                cz,
                sanctuary,
                &mut BoundedCellWriter::new(&mut scratch, usize::MAX),
                stats,
            );
            let trees: Vec<_> = scratch
                .iter()
                .copied()
                .filter(|p| p.kind == StreamPropKind::SpectralTree)
                .collect();
            let mut roots = 0;
            for tree in &trees {
                if roots >= FAR_ROOTS_PER_QUADRANT {
                    break;
                }
                far.push(forest_proxy(*tree, ForestDetail::Far));
                roots += 1;
                // Spread two additional low-poly crowns around the canonical
                // representative, each grounded independently. This avoids
                // giant stretched tree trunks and broad floating patches.
                for _ in 0..2 {
                    if roots >= FAR_ROOTS_PER_QUADRANT {
                        break;
                    }
                    seed = splitmix64(seed);
                    let a = (seed & 0xffff) as f64 / 65535.0 * TAU;
                    seed = splitmix64(seed);
                    let r = 22.0 + (seed & 0xffff) as f64 / 65535.0 * 34.0;
                    let px = tree.world_pos.x + a.cos() * r;
                    let pz = tree.world_pos.z + a.sin() * r;
                    let Some(cell) = CellPropStreamer::world_to_cell(px, pz) else {
                        continue;
                    };
                    if !(cell_x..cell_x + 4).contains(&cell[0])
                        || !(cell_z..cell_z + 4).contains(&cell[1])
                    {
                        continue;
                    }
                    let half = CELL_GRID_DIM / 2;
                    if (cell[0] - half).abs() <= 1 && (cell[1] - half).abs() <= 1 {
                        continue;
                    }
                    if SeoulScaleWorldField::sample_road_factor(px, pz) > 0.25 {
                        continue;
                    }
                    stats.surface_samples += 1;
                    let surface = SeoulScaleWorldField::sample_surface(px, pz, 2.5, sanctuary);
                    if surface.height < RIVER_WATER_LEVEL_M + 2.5 || surface.normal.y < 0.72 {
                        continue;
                    }
                    let mut p = *tree;
                    p.world_pos = DVec3::new(px, surface.height, pz);
                    p.yaw_rad = a as f32;
                    p.scale *= 0.9;
                    far.push(forest_proxy(p, ForestDetail::Far));
                    roots += 1;
                }
            }
        }
    }
    ForestTile {
        x,
        z,
        far,
        initialized: true,
        medium: Vec::new(),
        refined: false,
        progress: 0,
    }
}

/// Cached canonical forest catalog. The coarse tile lattice is fixed for the
/// continent; medium child cells are refined within a bounded work budget.
/// An entire refined tile replaces its coarse representation atomically.
#[derive(Debug, Clone, Default)]
pub struct DistantForest {
    tiles: Vec<ForestTile>,
    selected: Vec<ForestProxy>,
    projected: Vec<ForestProxy>,
    last_near: Option<[i32; 2]>,
    last_revision: Option<u64>,
    receipt: ForestUpdateReceipt,
}

impl DistantForest {
    /// Discard cached field-dependent selection after a terrain edit.
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }

    /// Current committed grounded canopy roots, excluding near cell ownership.
    pub fn proxies(&self) -> &[ForestProxy] {
        &self.projected
    }
    #[cfg(test)]
    pub(crate) fn omitted_by_previous_near_rule(&self, proxy: &ForestProxy) -> bool {
        if proxy.detail != ForestDetail::Far {
            return false;
        }
        let Some([x, z]) = CellPropStreamer::world_to_cell(proxy.world_pos.x, proxy.world_pos.z)
        else {
            return false;
        };
        let tile = [
            x.div_euclid(FOREST_TILE_CELLS),
            z.div_euclid(FOREST_TILE_CELLS),
        ];
        self.last_near.is_some_and(|near| {
            self.tiles
                .iter()
                .any(|t| [t.x, t.z] == tile && t.intersects_near(near))
        })
    }

    /// Actual last update's work and resulting submitted representation counts.
    pub fn receipt(&self) -> ForestUpdateReceipt {
        self.receipt
    }

    /// Update the stable catalogue and bounded child selection. On first vista
    /// initialize the finite tile lattice; regular updates generate at most
    /// 24 coarse tiles and 64 medium cells, while explicit settle fills pending tiles.
    /// Reproject roots only on selection or actual committed surface revision.
    pub fn update(
        &mut self,
        cam: [f64; 2],
        near: &CellPropStreamer,
        clipmap: &SampleClipmap,
        sanctuary: Option<&dyn Fn(f32, f32) -> f32>,
        settle: bool,
    ) {
        self.receipt = ForestUpdateReceipt::default();
        if cam
            .iter()
            .any(|v| !v.is_finite() || v.abs() > WORLD_HALF_SPAN_M + FOREST_TILE_M)
        {
            self.selected.clear();
            self.projected.clear();
            self.last_near = None;
            self.last_revision = None;
            return;
        }
        let Some(near_cell) = near.center_cell() else {
            self.selected.clear();
            self.projected.clear();
            self.last_near = None;
            self.last_revision = None;
            return;
        };
        let mut probes = CellProbeStats::default();
        let mut changed = self.last_near != Some(near_cell);
        if self.tiles.is_empty() {
            for z in 0..FOREST_TILES_PER_SIDE {
                for x in 0..FOREST_TILES_PER_SIDE {
                    self.tiles.push(ForestTile {
                        x,
                        z,
                        far: Vec::new(),
                        initialized: false,
                        medium: Vec::new(),
                        refined: false,
                        progress: 0,
                    });
                }
            }
            changed = true;
        }
        let mut wanted: Vec<_> = self
            .tiles
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let d = t.distance(cam);
                let needed = t.intersects_near(near_cell);
                let limit = if t.refined || t.progress > 0 {
                    FOREST_FINE_EXIT_M
                } else {
                    FOREST_FINE_ENTER_M
                };
                (needed || d <= limit).then_some((i, needed, d))
            })
            .collect();
        wanted.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.total_cmp(&b.2)).then(a.0.cmp(&b.0)));
        wanted.truncate(FOREST_MAX_REFINED_TILES);
        let mut wanted_mask = vec![false; self.tiles.len()];
        for (i, _, _) in &wanted {
            wanted_mask[*i] = true;
        }
        // Publish a bounded progressive coarse catalogue, nearest non-refined
        // tiles first; settled screenshots may finish the finite catalogue.
        let mut pending: Vec<_> = self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.initialized)
            .map(|(i, t)| {
                (
                    i,
                    !wanted_mask[i] && t.refined,
                    wanted_mask[i],
                    t.distance(cam),
                )
            })
            .collect();
        // Release occupied child slots only after a complete parent can take
        // over. Prioritize these parents within the existing coarse budget.
        pending.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then(a.2.cmp(&b.2))
                .then(a.3.total_cmp(&b.3))
                .then(a.0.cmp(&b.0))
        });
        let coarse_budget = if settle {
            self.tiles.len()
        } else {
            FOREST_COARSE_TILE_BUDGET
        };
        for (i, _, _, _) in pending.into_iter().take(coarse_budget) {
            let t = &mut self.tiles[i];
            let coarse = coarse_forest_tile(t.x, t.z, sanctuary, &mut probes);
            t.far = coarse.far;
            t.initialized = true;
            self.receipt.coarse_tiles += 1;
            changed |= !t.refined;
        }
        for (i, t) in self.tiles.iter_mut().enumerate() {
            if !wanted_mask[i] && (t.refined || t.progress > 0) {
                if t.coverage().select(false) == pp_world::CoverageTier::Children {
                    self.receipt.retained_children += 1;
                    continue;
                }
                changed |= t.refined;
                t.refined = false;
                t.progress = 0;
                t.medium = Vec::new();
            }
        }
        let cells_per_tile = (FOREST_TILE_CELLS * FOREST_TILE_CELLS) as usize;
        let mut budget = if settle {
            FOREST_MAX_REFINED_TILES * cells_per_tile
        } else {
            FOREST_MEDIUM_CELL_BUDGET
        };
        let mut scratch = Vec::with_capacity(5);
        let mut occupied = self.tiles.iter().filter(|t| t.progress > 0).count();
        for (i, _, _) in wanted {
            let t = &mut self.tiles[i];
            if !t.refined && t.progress == 0 && budget > 0 {
                if occupied >= FOREST_MAX_REFINED_TILES {
                    continue;
                }
                occupied += 1;
            }
            while !t.refined && budget > 0 {
                let [ox, oz] = t.min_cell();
                let cx = ox + (t.progress % FOREST_TILE_CELLS as usize) as i32;
                let cz = oz + (t.progress / FOREST_TILE_CELLS as usize) as i32;
                scratch.clear();
                append_cell_props(
                    cx,
                    cz,
                    sanctuary,
                    &mut BoundedCellWriter::new(&mut scratch, usize::MAX),
                    &mut probes,
                );
                t.medium.extend(
                    scratch
                        .iter()
                        .copied()
                        .filter(|p| p.kind == StreamPropKind::SpectralTree)
                        .map(|p| forest_proxy(p, ForestDetail::Medium)),
                );
                t.progress += 1;
                budget -= 1;
                self.receipt.medium_cells_evaluated += 1;
                if t.progress == cells_per_tile {
                    t.refined = true;
                    changed = true;
                }
            }
            if budget == 0 {
                break;
            }
        }
        if changed {
            self.selected.clear();
            for (i, t) in self.tiles.iter().enumerate() {
                let roots = match t.coverage().select(wanted_mask[i]) {
                    pp_world::CoverageTier::Parent => &t.far,
                    pp_world::CoverageTier::Children => &t.medium,
                    pp_world::CoverageTier::Unavailable => continue,
                };
                // A partially overlapping parent still covers non-near root
                // domains. Near ownership is independent of the camera and
                // applies to either representation, including aggregate roots.
                self.selected.extend(
                    roots
                        .iter()
                        .copied()
                        .filter(|p| !near_owns(p.world_pos, near_cell)),
                );
            }
        }
        let rev = clipmap.surface_revision();
        if changed || self.last_revision != Some(rev) {
            self.projected.clear();
            for mut p in self.selected.iter().copied() {
                self.receipt.projected_roots += 1;
                if let Some(y) = clipmap.surface_height_at(p.world_pos.x, p.world_pos.z)
                    && y >= RIVER_WATER_LEVEL_M + 1.0
                {
                    p.world_pos.y = y;
                    self.projected.push(p);
                }
            }
            self.last_revision = Some(rev);
        }
        self.last_near = Some(near_cell);
        self.receipt.catalog_tiles_ready = self.tiles.iter().filter(|t| t.initialized).count();
        self.receipt.catalog_tiles_total = self.tiles.len();
        self.receipt.refined_tiles = self.tiles.iter().filter(|t| t.refined).count();
        self.receipt.unavailable_tiles = self
            .tiles
            .iter()
            .filter(|t| !t.initialized && !t.refined)
            .count();
        self.receipt.candidate_slots = probes.slots;
        self.receipt.surface_samples = probes.surface_samples;
        self.receipt.medium_instances = self
            .projected
            .iter()
            .filter(|p| p.detail == ForestDetail::Medium)
            .count();
        self.receipt.far_instances = self.projected.len() - self.receipt.medium_instances;
    }
}

// ---------------------------------------------------------------------------
// Closed-Loop Aerial Auto-Tour Spline Across All 7 Regions
// ---------------------------------------------------------------------------

/// Panoramic waypoint circuit (`~52 km` loop) touring every region and landmark.
pub const AUTO_TOUR_NODES: [[f64; 3]; 8] = [
    [0.0, 260.0, 1_450.0],       // Ashen Gate & Central River approach
    [2_600.0, 420.0, 3_600.0],   // Great Rift Viaduct panorama
    [7_000.0, 560.0, 1_600.0],   // Radiant World Tree canopy orbit
    [5_200.0, 620.0, -6_200.0],  // Northern Watchtower & eastern massif
    [-800.0, 960.0, -6_400.0],   // Crownspire Obsidian Citadel summit pass
    [-6_800.0, 360.0, -1_200.0], // Mire of Weeping Bells estuary
    [-3_200.0, 290.0, 2_800.0],  // Sunken Isle Belltower crossing
    [-1_800.0, 740.0, 7_600.0],  // Duskcrag Caldera northern panorama
];

/// Samples the closed smooth Catmull-Rom aerial sightseeing spline at `t` in `[0, 1)`.
pub fn sample_auto_tour_spline(t: f64) -> (DVec3, DVec3) {
    let n = AUTO_TOUR_NODES.len();
    let wrapped = t.rem_euclid(1.0) * n as f64;
    let i1 = wrapped.floor() as usize % n;
    let u = wrapped - wrapped.floor();
    let i0 = (i1 + n - 1) % n;
    let i2 = (i1 + 1) % n;
    let i3 = (i1 + 2) % n;

    let p = catmull_rom_3d(
        DVec3::from_array(AUTO_TOUR_NODES[i0]),
        DVec3::from_array(AUTO_TOUR_NODES[i1]),
        DVec3::from_array(AUTO_TOUR_NODES[i2]),
        DVec3::from_array(AUTO_TOUR_NODES[i3]),
        u,
    );
    let next_wrapped = (t + 0.015).rem_euclid(1.0) * n as f64;
    let j1 = next_wrapped.floor() as usize % n;
    let ju = next_wrapped - next_wrapped.floor();
    let ahead = catmull_rom_3d(
        DVec3::from_array(AUTO_TOUR_NODES[(j1 + n - 1) % n]),
        DVec3::from_array(AUTO_TOUR_NODES[j1]),
        DVec3::from_array(AUTO_TOUR_NODES[(j1 + 1) % n]),
        DVec3::from_array(AUTO_TOUR_NODES[(j1 + 2) % n]),
        ju,
    );
    let ground = SeoulScaleWorldField::sample_height(p.x, p.z, None);
    let eye = DVec3::new(p.x, p.y.max(ground + 85.0), p.z);
    let target = DVec3::new(ahead.x, (ahead.y - 45.0).max(ground + 20.0), ahead.z);
    (eye, target)
}

// ---------------------------------------------------------------------------
// Deterministic Headless World Tour Smoke Report (`--world-tour-smoke`)
// ---------------------------------------------------------------------------

/// Summary metrics emitted by [`run_world_tour_smoke`].
#[derive(Debug, Clone, PartialEq)]
pub struct WorldTourSmokeReport {
    pub area_km2: f64,
    pub span_m: f64,
    pub regions_visited: u32,
    pub graces_checked: u32,
    pub tour_distance_km: f64,
    pub elev_min_m: f64,
    pub elev_max_m: f64,
    pub max_active_cells: u32,
    pub max_streamed_props: usize,
    pub clipmap_tris: u32,
    pub max_origin_err_m: f64,
    pub digest: u64,
}

// Explicit diagnostic only: validate declared endpoint connectivity, without
// altering the tour, field, report, terrain or runtime traversal.
fn validate_authored_road_network() -> EngineResult<pp_world::road_network::RoadNetwork> {
    use pp_world::road_network::{RoadNetwork, RoadNetworkLimits};
    let chains = ROAD_CHAINS.map(|(points, _)| points);
    let fail = |e| EngineError::InvalidArgument(format!("authored road topology: {e:?}"));
    let graph = RoadNetwork::from_chains(
        &chains,
        RoadNetworkLimits {
            max_occurrences: 128,
            max_work: 2048,
            max_route_points: 128,
        },
    )
    .map_err(fail)?;
    let anchor = GRACE_WAYPOINTS[0].xz;
    for wp in &GRACE_WAYPOINTS {
        let route = graph.shortest_route(anchor, wp.xz).map_err(fail)?;
        if route.points.first() != Some(&anchor)
            || route.points.last() != Some(&wp.xz)
            || !route.horizontal_length.is_finite()
        {
            return Err(EngineError::InvalidArgument(
                "invalid authored road route endpoints".into(),
            ));
        }
    }
    Ok(graph)
}

/// Runs a deterministic headless tour visiting all 9 Sites of Grace, all 7 regions,
/// and 200 spline checkpoints across the `603.98 km^2` continent.
pub fn run_world_tour_smoke() -> EngineResult<WorldTourSmokeReport> {
    validate_authored_road_network()?;
    let mut regions_seen = [false; RegionId::COUNT];
    let mut clipmap = SampleClipmap::new()?;
    let mut streamer = CellPropStreamer::new();
    let mut max_active_cells = 0_u32;
    let mut max_streamed_props = 0_usize;
    let mut max_origin_err_m = 0.0_f64;
    let mut elev_min_m = f64::INFINITY;
    let mut elev_max_m = f64::NEG_INFINITY;
    let mut tour_distance_m = 0.0_f64;
    let mut prev_pos: Option<DVec3> = None;
    let mut digest = 0xCBF2_9CE4_8422_2325_u64;

    let mut visit = |wx: f64, wz: f64, streamer: &mut CellPropStreamer| -> EngineResult<()> {
        let h = SeoulScaleWorldField::sample_height(wx, wz, None);
        if h.is_finite() {
            elev_min_m = elev_min_m.min(h);
            elev_max_m = elev_max_m.max(h);
        }
        let region = SeoulScaleWorldField::region_at(wx, wz);
        regions_seen[region.index()] = true;

        let pos = DVec3::new(wx, h, wz);
        let origin = snap_render_origin(pos)
            .ok_or_else(|| EngineError::InvalidArgument("invalid tour origin".into()))?;
        let err = (pos.x - origin.x).hypot(pos.z - origin.z);
        if err.is_finite() {
            max_origin_err_m = max_origin_err_m.max(err);
        }
        if let Some(p) = prev_pos {
            tour_distance_m += p.distance(pos);
        }
        prev_pos = Some(pos);

        streamer.update(wx, wz, None);
        max_active_cells = max_active_cells.max(streamer.active_cell_count());
        max_streamed_props = max_streamed_props.max(streamer.props().len());

        let q = (h * 100.0).round() as i64 as u64;
        digest ^= q;
        digest = digest.wrapping_mul(0x1000_0000_01B3);
        digest ^= region.index() as u64;
        digest = digest.wrapping_mul(0x1000_0000_01B3);
        Ok(())
    };

    // Visit every Site of Grace waypoint.
    for wp in &GRACE_WAYPOINTS {
        visit(wp.xz[0], wp.xz[1], &mut streamer)?;
        clipmap.refresh(wp.xz, CLIPMAP_MAX_REBUILDS_PER_FRAME, true, None)?;
    }

    // Also traverse the full closed-loop aerial Auto-Tour spline.
    for step in 0..=200 {
        let t = step as f64 / 200.0;
        let (eye, _) = sample_auto_tour_spline(t);
        visit(eye.x, eye.z, &mut streamer)?;
    }

    // Sample peak and riverbed extremes explicitly.
    for &(wx, wz) in &[(-800.0, -7_800.0), (220.0, 2_450.0), (-2_200.0, 8_600.0)] {
        let h = SeoulScaleWorldField::sample_height(wx, wz, None);
        elev_min_m = elev_min_m.min(h);
        elev_max_m = elev_max_m.max(h);
    }

    // Count the actual engine meshes from the final committed waypoint.
    let clipmap_tris = clipmap.total_triangles();

    Ok(WorldTourSmokeReport {
        area_km2: WORLD_AREA_KM2,
        span_m: WORLD_SPAN_M,
        regions_visited: regions_seen.iter().filter(|&&v| v).count() as u32,
        graces_checked: GRACE_WAYPOINTS.len() as u32,
        tour_distance_km: tour_distance_m / 1000.0,
        elev_min_m,
        elev_max_m,
        max_active_cells,
        max_streamed_props,
        clipmap_tris,
        max_origin_err_m,
        digest,
    })
}

// ---------------------------------------------------------------------------
// Pure Deterministic Hash Noise & Math Helpers
// ---------------------------------------------------------------------------

#[inline]
pub(crate) const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[inline]
fn hash_2d(ix: i64, iz: i64) -> f64 {
    let h = splitmix64(
        (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (iz as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93),
    );
    (h >> 11) as f64 / ((1_u64 << 53) as f64)
}

fn value_noise_2d(x: f64, z: f64) -> f64 {
    let ix = x.floor() as i64;
    let iz = z.floor() as i64;
    let fx = x - x.floor();
    let fz = z - z.floor();
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uz = fz * fz * (3.0 - 2.0 * fz);
    let n00 = hash_2d(ix, iz);
    let n10 = hash_2d(ix + 1, iz);
    let n01 = hash_2d(ix, iz + 1);
    let n11 = hash_2d(ix + 1, iz + 1);
    lerp(lerp(n00, n10, ux), lerp(n01, n11, ux), uz)
}

fn fbm_2d(x: f64, z: f64, octaves: usize) -> f64 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for _ in 0..octaves {
        sum += value_noise_2d(x * freq, z * freq) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.03;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

fn ridged_fbm_2d(x: f64, z: f64, octaves: usize) -> f64 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for _ in 0..octaves {
        let n = 1.0 - (value_noise_2d(x * freq, z * freq) * 2.0 - 1.0).abs();
        sum += (n * n) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.07;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

#[inline]
fn catmull_rom_3d(p0: DVec3, p1: DVec3, p2: DVec3, p3: DVec3, t: f64) -> DVec3 {
    let t2 = t * t;
    let t3 = t2 * t;
    (p1 * 2.0
        + (p2 - p0) * t
        + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * t2
        + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * t3)
        * 0.5
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biome_ground_profile_actual_regions_and_hard_masks() {
        let meadow = SeoulScaleWorldField::sample_biome_weights(-160., -24.);
        let canopy = SeoulScaleWorldField::sample_biome_weights(7600., -1600.);
        let arid = SeoulScaleWorldField::sample_biome_weights(6600., 6500.);
        assert!(meadow[0] > 0.9 && canopy[3] > 0.5 && arid[5] > 0.5);
        let m = biome_ground_profile(0.6, meadow);
        let f = biome_ground_profile(0.6, canopy);
        let a = biome_ground_profile(0.6, arid);
        assert!(m[0] > f[0] && f[0] > a[0] && m[1] < f[1] && f[1] < a[1]);
        for w in [meadow, canopy, arid] {
            let no_cover = biome_ground_profile(0., w);
            assert_eq!(no_cover[0], 0.0);
            assert_eq!(no_cover[1], biome_ground_profile(0.6, w)[1]);
            assert_eq!(biome_ground_profile(f32::NAN, w), [0.; 2]);
            for (x, z, h, n, road) in [
                (0., 0., 20., Vec3::Y, 0.),
                (-160., -24., -18., Vec3::Y, 0.),
                (-160., -24., 500., Vec3::Y, 0.),
                (-160., -24., 20., Vec3::X, 0.),
                (-160., -24., 20., Vec3::Y, 1.),
            ] {
                assert_eq!(
                    biome_ground_profile(grass_cover_density(x, z, h, n, w, road) as f32, w),
                    no_cover
                );
            }
        }
        // Equal-admission profiles isolate the authored response; also sample
        // actual terrain in each region without claiming observed ecology.
        let mut actual = Vec::new();
        for (x, z) in [(-160., -24.), (7600., -1600.), (6600., 6500.)] {
            let mut best = (0.0, [0.; 2], [x, z]);
            for dx in [-128., 0., 128.] {
                for dz in [-128., 0., 128.] {
                    let xx = x + dx;
                    let zz = z + dz;
                    let s = SeoulScaleWorldField::sample_surface(xx, zz, 1., None);
                    let (_, w, road) = SeoulScaleWorldField::sample_height_and_meta(xx, zz, None);
                    let d = grass_cover_density(xx, zz, s.height, s.normal, w, road);
                    if d > best.0 {
                        best = (d, biome_ground_profile(d as f32, w), [xx, zz]);
                    }
                }
            }
            assert!(
                best.0 > 0.0 && best.1[0] > 0.0 && best.1.iter().all(|v| (0.0..=1.0).contains(v))
            );
            actual.push(best);
        }
        eprintln!(
            "biome ground equal-admission meadow/canopy/arid {m:?}/{f:?}/{a:?}, actual field samples {actual:?}"
        );
    }

    #[test]
    fn snapped_sample_origin_preserves_authored_world_and_relative_bits() -> EngineResult<()> {
        let mut count = 0;
        let mut max_delta = 0.0_f64;
        let mut check = |eye: DVec3, target: DVec3| -> EngineResult<()> {
            let old = DVec3::new(
                (eye.x / RENDER_ORIGIN_SNAP_M).round() * RENDER_ORIGIN_SNAP_M,
                0.0,
                (eye.z / RENDER_ORIGIN_SNAP_M).round() * RENDER_ORIGIN_SNAP_M,
            );
            let new = snap_render_origin(eye)
                .ok_or_else(|| EngineError::InvalidArgument("fixture origin".into()))?;
            assert_eq!(
                new.to_array().map(f64::to_bits),
                old.to_array().map(f64::to_bits)
            );
            for pos in [eye, target] {
                assert_eq!(
                    (pos - new).as_vec3().to_array().map(f32::to_bits),
                    (pos - old).as_vec3().to_array().map(f32::to_bits)
                );
            }
            max_delta = max_delta.max((eye.x - new.x).hypot(eye.z - new.z));
            count += 1;
            Ok(())
        };
        for wp in GRACE_WAYPOINTS {
            let h = SeoulScaleWorldField::sample_height(wp.xz[0], wp.xz[1], None);
            let eye = DVec3::new(wp.xz[0], h, wp.xz[1]);
            check(eye, eye + DVec3::new(4.0, 2.0, -3.0))?;
        }
        for step in 0..=200 {
            let (eye, target) = sample_auto_tour_spline(f64::from(step) / 200.0);
            check(eye, target)?;
        }
        for x in -24..=24 {
            for z in -24..=24 {
                let eye = DVec3::new(f64::from(x) * 511.75, 143.0, f64::from(z) * 511.75);
                check(eye, eye + DVec3::new(13.25, -2.5, 8.75))?;
            }
        }
        assert!(max_delta <= 370.0);
        assert!(snap_render_origin(DVec3::new(f64::INFINITY, 0.0, 0.0)).is_none());
        eprintln!(
            "sample snapped origin: {count} exact origins and relative eye/target bits, max horizontal offset {max_delta:.9} m"
        );
        Ok(())
    }

    #[inline]
    fn legacy_distance_reference(
        px: f64,
        pz: f64,
        pts: &[[f64; 2]],
        aabb: [f64; 4],
        max_r_sq: f64,
    ) -> f64 {
        let [min_x, max_x, min_z, max_z] = aabb;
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
        if dx_box * dx_box + dz_box * dz_box >= max_r_sq {
            return f64::INFINITY;
        }
        let mut best = max_r_sq;
        for seg in pts.windows(2) {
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
            }
        }
        if best < max_r_sq { best } else { f64::INFINITY }
    }

    #[test]
    fn all_authored_corridors_preserve_original_distance_bits() {
        assert!(road_fields().iter().all(Option::is_some));
        assert!(tributary_fields().iter().all(Option::is_some));
        let p = TributaryPoints::new();
        let cached = tributary_points();
        assert_eq!(p.western, cached.western);
        assert_eq!(p.eastern, cached.eastern);
        assert_eq!(p.southern, cached.southern);
        let old_trib = [
            p.western.as_slice(),
            p.eastern.as_slice(),
            p.southern.as_slice(),
        ];
        let Some(east) = tributary_fields()[1] else {
            panic!("valid eastern geometry")
        };
        let [ex, ez] = p.eastern[3];
        assert!(ez > TRIBUTARY_AUTHORED_BOUNDS[1][3] + 560.0);
        assert_eq!(east.distance_squared_capped(ex, ez, 560.0 * 560.0), 0.0);
        assert_eq!(tributary_distances(ex, ez, 560.0 * 560.0)[1], f64::INFINITY);
        assert_eq!(SeoulScaleWorldField::sample_tributary_carve(ex, ez), 0.0);
        let mut probes = Vec::new();
        for ix in -32..=32 {
            for iz in -32..=32 {
                probes.push([f64::from(ix) * 384.0, f64::from(iz) * 384.0]);
            }
        }
        for (points, _) in ROAD_CHAINS
            .into_iter()
            .chain(old_trib.into_iter().zip(TRIBUTARY_AUTHORED_BOUNDS))
        {
            for seg in points.windows(2) {
                for t in [0.0, 0.125, 0.5, 0.875, 1.0] {
                    let x = seg[0][0] + (seg[1][0] - seg[0][0]) * t;
                    let z = seg[0][1] + (seg[1][1] - seg[0][1]) * t;
                    for d in [-560.0, -56.0, -18.0, -0.001, 0.0, 0.001, 18.0, 56.0, 560.0] {
                        probes.push([x + d, z]);
                        probes.push([x, z + d]);
                    }
                }
            }
        }
        for z in [2800.0, 3359.999, 3360.0, 3360.001, ez] {
            probes.push([ex, z]);
        }
        let mut per_chain = 0usize;
        for [x, z] in probes.iter().copied() {
            for ((points, aabb), field) in ROAD_CHAINS.into_iter().zip(road_fields()) {
                let old = legacy_distance_reference(x, z, points, aabb, 56.0 * 56.0);
                let new = field.map_or(f64::INFINITY, |f| {
                    f.distance_squared_capped(x, z, 56.0 * 56.0)
                });
                assert_eq!(old.to_bits(), new.to_bits(), "road at {x}, {z}");
                per_chain += 1;
            }
            let distances = tributary_distances(x, z, 560.0 * 560.0);
            for (i, (points, aabb)) in old_trib
                .into_iter()
                .zip(TRIBUTARY_AUTHORED_BOUNDS)
                .enumerate()
            {
                let old = legacy_distance_reference(x, z, points, aabb, 560.0 * 560.0);
                assert_eq!(
                    old.to_bits(),
                    distances[i].to_bits(),
                    "tributary {i} at {x}, {z}"
                );
                per_chain += 1;
            }
        }
        println!(
            "actual corridor parity: probes={} chain queries={per_chain}, eastern endpoint={ez:.12} activation max=2800.0, generic distance=0 masked no-match",
            probes.len()
        );
    }

    #[test]
    fn corridor_field_bitwise_snapshot() {
        use std::{hint::black_box, time::Instant};
        let mut points = Vec::new();
        for ix in -32..=32 {
            for iz in -32..=32 {
                points.push([f64::from(ix) * 384.0, f64::from(iz) * 384.0]);
            }
        }
        for wp in &GRACE_WAYPOINTS {
            for dx in [-56.0, -18.0, 0.0, 18.0, 56.0] {
                for dz in [-560.0, -56.0, 0.0, 56.0, 560.0] {
                    points.push([wp.xz[0] + dx, wp.xz[1] + dz]);
                }
            }
        }
        for x in [650.0, 4400.0, -1400.0] {
            let z = SeoulScaleWorldField::river_center_z(x);
            for dx in [-560.0, -110.0, 0.0, 110.0, 560.0] {
                for dz in [-560.0, -110.0, 0.0, 110.0, 560.0] {
                    points.push([x + dx, z + dz]);
                }
            }
        }
        for z in [2800.0, 3359.999, 3360.0, 3360.001] {
            points.push([4400.0, z]);
        }
        let sanctuary = |x: f32, z: f32| 4.25 + x * 0.01 - z * 0.005;
        let mut hash = 0xcbf29ce484222325_u64;
        let mut mix = |v: u64| {
            for b in v.to_le_bytes() {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        let vector_path = std::env::var_os("PLAYPILOT_GRASS_FIELD_VECTOR");
        let mut vector = String::from(
            "x,z,closure,road,tributary,height,meta_road,w0,w1,w2,w3,w4,w5,w6,surface_height,nx,ny,nz,r,g,b,roughness,ao,region,grass_density\n",
        );
        let mut non_grass_hash = 0xcbf29ce484222325_u64;
        let mut grass_hash = 0xcbf29ce484222325_u64;
        let hash_word = |hash: &mut u64, v: u64| {
            for b in v.to_le_bytes() {
                *hash ^= u64::from(b);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        let mut vector_rows = 0usize;
        let mut roads = 0usize;
        let mut tributaries = 0usize;
        for &[x, z] in &points {
            let r = SeoulScaleWorldField::sample_road_factor(x, z);
            let t = SeoulScaleWorldField::sample_tributary_carve(x, z);
            roads += usize::from(r > 0.0);
            tributaries += usize::from(t > 0.0);
            mix(r.to_bits());
            mix(t.to_bits());
            for (closure_index, local) in [None, Some(&sanctuary as &dyn Fn(f32, f32) -> f32)]
                .into_iter()
                .enumerate()
            {
                let (h, weights, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, local);
                let s = SeoulScaleWorldField::sample_surface(x, z, 2.5, local);
                mix(h.to_bits());
                mix(road.to_bits());
                for w in weights {
                    mix(w.to_bits());
                }
                mix(s.height.to_bits());
                for n in s.normal.to_array() {
                    mix(u64::from(n.to_bits()));
                }
                for c in s.albedo {
                    mix(u64::from(c.to_bits()));
                }
                mix(u64::from(s.roughness.to_bits()));
                mix(u64::from(s.ao.to_bits()));
                mix(s.region.index() as u64);
                let density = grass_cover_density(x, z, h, s.normal, weights, road).to_bits();
                mix(density);
                let mut lanes = vec![
                    x.to_bits(),
                    z.to_bits(),
                    closure_index as u64,
                    r.to_bits(),
                    t.to_bits(),
                    h.to_bits(),
                    road.to_bits(),
                ];
                lanes.extend(weights.map(f64::to_bits));
                lanes.push(s.height.to_bits());
                lanes.extend(s.normal.to_array().map(|n| u64::from(n.to_bits())));
                lanes.extend(s.albedo.map(|c| u64::from(c.to_bits())));
                lanes.extend([
                    u64::from(s.roughness.to_bits()),
                    u64::from(s.ao.to_bits()),
                    s.region.index() as u64,
                ]);
                assert_eq!(lanes.len(), 24);
                for &lane in &lanes {
                    hash_word(&mut non_grass_hash, lane);
                }
                hash_word(&mut grass_hash, density);
                vector_rows += 1;
                if vector_path.is_some() {
                    use std::fmt::Write;
                    for lane in lanes {
                        write!(&mut vector, "{lane:016x},").unwrap();
                    }
                    writeln!(&mut vector, "{density:016x}").unwrap();
                }
            }
        }
        assert_eq!(vector_rows, 9058);
        if let Some(path) = vector_path {
            std::fs::write(path, &vector).expect("write exact test-only field vector");
        }
        println!(
            "field separate lane digests rows={vector_rows} non_grass=0x{non_grass_hash:016x} grass_density=0x{grass_hash:016x}"
        );
        let mut durations = Vec::new();
        let mut value = 0.0;
        for _ in 0..5 {
            let start = Instant::now();
            for &[x, z] in &points {
                value += black_box(SeoulScaleWorldField::sample_road_factor(
                    black_box(x),
                    black_box(z),
                ));
                value += black_box(SeoulScaleWorldField::sample_tributary_carve(
                    black_box(x),
                    black_box(z),
                ));
            }
            durations.push(start.elapsed().as_micros());
        }
        black_box(value);
        println!(
            "corridor field exact platform snapshot points={} roads={roads} tributaries={tributaries} hash=0x{hash:016x} query batch five samples us={durations:?}",
            points.len()
        );
        assert!(roads > 0 && tributaries > 0);
        assert_eq!(
            SeoulScaleWorldField::sample_tributary_carve(
                4400.0,
                SeoulScaleWorldField::river_center_z(4400.0)
            ),
            0.0
        );
    }

    #[test]
    fn world_tour_smoke_is_deterministic_and_within_invariants() -> EngineResult<()> {
        let a = run_world_tour_smoke()?;
        let b = run_world_tour_smoke()?;
        assert_eq!(a.digest, b.digest);
        assert!(a.area_km2 >= 600.0 && a.area_km2 <= 605.0);
        assert_eq!(a.regions_visited, RegionId::COUNT as u32);
        assert_eq!(a.graces_checked, GRACE_WAYPOINTS.len() as u32);
        assert!(
            a.tour_distance_km > 35.0,
            "tour dist {}",
            a.tour_distance_km
        );
        assert!(
            a.elev_max_m - a.elev_min_m > 650.0,
            "elev range {}..{}",
            a.elev_min_m,
            a.elev_max_m
        );
        assert!(a.max_active_cells <= MAX_ACTIVE_CELLS as u32);
        assert!(a.max_streamed_props <= MAX_STREAMED_PROPS);
        assert!(a.max_origin_err_m <= MAX_ORIGIN_OFFSET_M);
        assert!(a.clipmap_tris > 20_000 && a.clipmap_tris < 65_000);
        Ok(())
    }

    #[test]
    fn sanctuary_blend_and_river_carving_are_exact() {
        let mock_local = |_x: f32, _z: f32| 4.25_f32;
        assert_eq!(
            SeoulScaleWorldField::sample_height(0.0, 0.0, Some(&mock_local)),
            4.25
        );
        assert_eq!(
            SeoulScaleWorldField::sample_height(50.0, -30.0, Some(&mock_local)),
            4.25
        );
        let river_z = SeoulScaleWorldField::river_center_z(220.0);
        let bed_y = SeoulScaleWorldField::sample_height(220.0, river_z, None);
        assert!(bed_y < RIVER_WATER_LEVEL_M, "river bed {bed_y} above water");
        let isle_y = SeoulScaleWorldField::sample_height(-3_200.0, 2_150.0, None);
        assert!(
            isle_y > RIVER_WATER_LEVEL_M + 10.0,
            "sunken isle {isle_y} submerged"
        );
    }

    #[test]
    fn clipmap_ring_meshes_are_finite_and_ccw() -> EngineResult<()> {
        let mut clipmap = SampleClipmap::new()?;
        clipmap.refresh([3_421.0, -5_189.0], 3, true, None)?;
        for ring_idx in 0..CLIPMAP_RING_COUNT {
            let mesh = clipmap
                .mesh(ring_idx)
                .ok_or_else(|| EngineError::Internal("missing shaded ring".to_owned()))?;
            assert!(!mesh.vertices.is_empty());
            assert_eq!(mesh.indices.len() % 3, 0);
            for v in &mesh.vertices {
                assert!(v.pos.iter().all(|c| c.is_finite()));
                assert!(v.normal.iter().all(|c| c.is_finite()));
                assert!(v.normal[1] > 0.0);
            }
            for &idx in &mesh.indices {
                assert!((idx as usize) < mesh.vertices.len());
            }
        }
        Ok(())
    }

    #[test]
    fn actual_biome_weights_keep_original_ordered_bits() {
        use std::{hint::black_box, time::Instant};
        // Test-only arithmetic reference to the original seven-lane loop.
        let original = |raw: [f64; RegionId::COUNT]| {
            let mut shaped = [0.0_f64; RegionId::COUNT];
            let mut sum = 0.0_f64;
            for (slot, &v) in shaped.iter_mut().zip(raw.iter()) {
                let s = v * v;
                *slot = s;
                sum += s;
            }
            assert!(sum > 1e-12 && sum.is_finite());
            for slot in &mut shaped {
                *slot /= sum;
            }
            (shaped, sum)
        };
        let mut probes = Vec::new();
        for ix in -32..=32 {
            for iz in -32..=32 {
                probes.push([f64::from(ix) * 384.0, f64::from(iz) * 384.0]);
            }
        }
        for wp in &GRACE_WAYPOINTS {
            probes.push(wp.xz);
        }
        for step in 0..400 {
            let x = -6000.0 + f64::from(step) * 32.0;
            probes.push([x, 1200.0]);
            probes.push([x + 16.0, 1200.0]);
        }
        let mut min_total = f64::INFINITY;
        let mut max_error = 0.0f64;
        for &[x, z] in &probes {
            let raw = SeoulScaleWorldField::raw_biome_scores(x, z);
            let (expected, total) = original(raw);
            let actual = SeoulScaleWorldField::sample_biome_weights(x, z);
            min_total = min_total.min(total);
            max_error = max_error.max((actual.into_iter().sum::<f64>() - 1.0).abs());
            assert_eq!(
                actual.map(f64::to_bits),
                expected.map(f64::to_bits),
                "weight bits at ({x}, {z})"
            );
        }
        assert!(min_total >= 0.004 - 1e-15);
        assert!(max_error < 1e-9);
        let sanctuary = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        for invalid in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            -f64::MAX,
        ] {
            assert_eq!(
                SeoulScaleWorldField::sample_biome_weights(invalid, 0.0),
                sanctuary
            );
            assert_eq!(
                SeoulScaleWorldField::sample_biome_weights(0.0, invalid),
                sanctuary
            );
        }
        let mut times = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            for &[x, z] in &probes {
                black_box(
                    original(SeoulScaleWorldField::raw_biome_scores(
                        black_box(x),
                        black_box(z),
                    ))
                    .0,
                );
            }
            let old = start.elapsed().as_micros();
            let start = Instant::now();
            for &[x, z] in &probes {
                black_box(SeoulScaleWorldField::sample_biome_weights(
                    black_box(x),
                    black_box(z),
                ));
            }
            times.push([old, start.elapsed().as_micros()]);
        }
        println!(
            "actual biome raw/normalized parity {} points / {} lanes, minimum squared total={min_total:.12}, max partition error={max_error:e}; paired debug CPU batches old/new us={times:?}",
            probes.len(),
            probes.len() * RegionId::COUNT
        );
    }

    #[test]
    fn biome_weights_form_smooth_partition_of_unity() {
        let mut dominant = [false; RegionId::COUNT];
        for iz in -10..=10 {
            for ix in -10..=10 {
                let wx = f64::from(ix) * 1_100.0;
                let wz = f64::from(iz) * 1_100.0;
                let w = SeoulScaleWorldField::sample_biome_weights(wx, wz);
                let sum: f64 = w.iter().sum();
                assert!((sum - 1.0).abs() < 1e-9, "weights sum {sum} at ({wx},{wz})");
                for &wi in &w {
                    assert!((0.0..=1.0).contains(&wi));
                }
            }
        }
        for wp in &GRACE_WAYPOINTS {
            dominant[wp.region.index()] = true;
            assert_eq!(
                SeoulScaleWorldField::region_at(wp.xz[0], wp.xz[1]),
                wp.region,
                "grace {} misclassified",
                wp.id
            );
        }
        assert!(dominant.iter().all(|&d| d));

        // Verify zero sharp color jump across biome transition transects (16 m step).
        let mut max_delta = 0.0_f32;
        for step in 0..400 {
            let x0 = -6_000.0 + f64::from(step) * 32.0;
            let s0 = SeoulScaleWorldField::sample_surface(x0, 1_200.0, 2.0, None);
            let s1 = SeoulScaleWorldField::sample_surface(x0 + 16.0, 1_200.0, 2.0, None);
            let d = ((s0.albedo[0] - s1.albedo[0]).powi(2)
                + (s0.albedo[1] - s1.albedo[1]).powi(2)
                + (s0.albedo[2] - s1.albedo[2]).powi(2))
            .sqrt();
            max_delta = max_delta.max(d);
        }
        println!("existing biome 441-grid/400-transect max color delta={max_delta:.8}");
        assert!(
            max_delta < 0.08,
            "detected sharp biome color jump: max_delta={max_delta}"
        );
    }

    #[test]
    fn clipmap_ring_boundaries_match_coarser_ring_without_cracks() -> EngineResult<()> {
        let mut clipmap = SampleClipmap::new()?;
        clipmap.refresh([1_237.0, -3_491.0], 3, true, None)?;
        for (k, pair) in clipmap.rings().windows(2).enumerate() {
            let fine = &pair[0];
            let coarse = &pair[1];
            let stride = CLIPMAP_GRID_N as usize + 1;
            let half = CLIPMAP_GRID_N as f64 / 2.0;
            let mesh = clipmap
                .mesh(k)
                .ok_or_else(|| EngineError::Internal("missing shaded ring".to_owned()))?;
            for q in 0..stride {
                for i in [
                    q,
                    (stride - 1) * stride + q,
                    q * stride,
                    q * stride + stride - 1,
                ] {
                    let v = fine.vertices[i];
                    assert_eq!(mesh.vertices[i].pos, v.position);
                    assert_eq!(mesh.vertices[i].normal, v.normal);
                    let wx = fine.anchor.x + f64::from(v.position[0]);
                    let wz = fine.anchor.z + f64::from(v.position[2]);
                    let x = (wx - coarse.anchor.x) / coarse.step + half;
                    let z = (wz - coarse.anchor.z) / coarse.step + half;
                    let cx = x.floor() as usize;
                    let cz = z.floor() as usize;
                    let tx = x - cx as f64;
                    let tz = z - cz as f64;
                    let a = cz * stride + cx;
                    let weights = if tx <= tz {
                        [(a, 1.0 - tz), (a + stride, tz - tx), (a + stride + 1, tx)]
                    } else {
                        [(a, 1.0 - tx), (a + stride + 1, tz), (a + 1, tx - tz)]
                    };
                    let y = weights
                        .iter()
                        .map(|&(idx, w)| f64::from(coarse.vertices[idx].position[1]) * w)
                        .sum::<f64>()
                        + coarse.anchor.y;
                    assert!((fine.anchor.y + f64::from(v.position[1]) - y).abs() < 0.001);
                    let normal = weights
                        .iter()
                        .map(|&(idx, w)| Vec3::from_array(coarse.vertices[idx].normal) * w as f32)
                        .sum::<Vec3>()
                        .normalize();
                    assert!((Vec3::from_array(v.normal) - normal).length() < 1e-5);
                }
            }
        }
        assert_eq!(clipmap.total_triangles(), 35_712);
        assert!(clipmap.last_field_evaluations() < 24_209);
        Ok(())
    }

    #[test]
    fn sample_clipmap_streams_cached_geometry_and_rolls_back_on_invalid_field() -> EngineResult<()>
    {
        let mut clipmap = SampleClipmap::new()?;
        let sanctuary = |x: f32, z: f32| x * 0.125 + z * 0.25 + 2.0;
        let initial = clipmap.refresh([0.0, 0.0], 3, false, Some(&sanctuary))?;
        assert_eq!(initial.len(), CLIPMAP_RING_COUNT);
        let evaluated = clipmap.last_field_evaluations();
        assert!(evaluated < 24_209);
        eprintln!("sample initial shared metadata evaluations={evaluated}");
        let mut updates = 0;
        for i in 1..=100 {
            let camera = [f64::from(i) * 0.25, -f64::from(i) * 0.125];
            let changed = clipmap.refresh(camera, 3, false, Some(&sanctuary))?;
            assert!(changed.len() <= 3);
            updates += changed.len();
            for level in changed {
                let ring = &clipmap.rings()[level];
                let mesh = clipmap
                    .mesh(level)
                    .ok_or_else(|| EngineError::Internal("missing dirty mesh".into()))?;
                assert_eq!(mesh.indices, ring.indices);
                assert_eq!(mesh.vertices[0].pos, ring.vertices[0].position);
                assert_eq!(mesh.vertices[0].normal, ring.vertices[0].normal);
            }
        }
        assert!(updates > 0);
        let camera = [25.0, -12.5];
        for _ in 0..CLIPMAP_RING_COUNT {
            clipmap.refresh(camera, 3, false, Some(&sanctuary))?;
        }
        assert!(
            clipmap
                .refresh(camera, 3, false, Some(&sanctuary))?
                .is_empty()
        );
        assert_eq!(clipmap.last_field_evaluations(), 0);
        let ring = &clipmap.rings()[0];
        let stride = CLIPMAP_GRID_N as usize + 1;
        let vertex = ring.vertices[17 * stride + 21];
        let wx = ring.anchor.x + f64::from(vertex.position[0]);
        let wz = ring.anchor.z + f64::from(vertex.position[2]);
        assert_eq!(
            clipmap.rendered_ground_y(wx, wz),
            Some(ring.anchor.y + f64::from(vertex.position[1]))
        );
        assert!(clipmap.rendered_ground_y(1.0e6, 1.0e6).is_none());
        let previous = clipmap.clone();
        let bad = |_: f32, _: f32| f32::NAN;
        assert!(clipmap.refresh([0.0, 0.0], 3, true, Some(&bad)).is_err());
        assert_eq!(clipmap.rings(), previous.rings());
        for level in 0..CLIPMAP_RING_COUNT {
            assert_eq!(clipmap.mesh(level), previous.mesh(level));
        }
        assert_eq!(
            clipmap.refresh([-4300.0, 5700.0], 3, true, None)?.len(),
            CLIPMAP_RING_COUNT
        );
        assert_eq!(clipmap.total_triangles(), 35_712);
        eprintln!("sample clipmap 100 normal steps: {updates} dependency updates, full warp 9");
        Ok(())
    }

    #[test]
    fn authored_road_topology_independent_capability_preflight() {
        // Diagnostic only: independent bounded Floyd-Warshall oracle over the
        // actual authored coordinates. Production PolylineField is not a graph.
        type Point = [f64; 2];
        type Graph = (
            Vec<Point>,
            Vec<(usize, usize)>,
            Vec<Vec<f64>>,
            Vec<Vec<Option<usize>>>,
        );
        let canonical = |p: Point| p.map(|v| if v == 0. { 0. } else { v });
        let graph = |chains: &[&[Point]], cap: usize| -> Option<Graph> {
            let count = chains
                .iter()
                .try_fold(0usize, |n, c| n.checked_add(c.len()))?;
            if count > cap || count > 128 || chains.iter().any(|c| c.len() < 2) {
                return None;
            }
            let mut nodes: Vec<_> = chains
                .iter()
                .flat_map(|c| c.iter().copied())
                .map(canonical)
                .collect();
            if nodes.iter().flatten().any(|v| !v.is_finite()) {
                return None;
            }
            nodes.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
            nodes.dedup();
            let id = |p: Point| nodes.iter().position(|&q| q == canonical(p)).unwrap();
            let mut edges = Vec::new();
            for chain in chains {
                for seg in chain.windows(2) {
                    let a = id(seg[0]);
                    let b = id(seg[1]);
                    let d = (seg[0][0] - seg[1][0]).hypot(seg[0][1] - seg[1][1]);
                    if a == b || !d.is_finite() || d <= 0. {
                        return None;
                    }
                    edges.push((a.min(b), a.max(b)));
                }
            }
            edges.sort_unstable();
            edges.dedup();
            let n = nodes.len();
            let mut d = vec![vec![f64::INFINITY; n]; n];
            let mut next = vec![vec![None; n]; n];
            for i in 0..n {
                d[i][i] = 0.;
                next[i][i] = Some(i);
            }
            for &(i, j) in &edges {
                let w = (nodes[i][0] - nodes[j][0]).hypot(nodes[i][1] - nodes[j][1]);
                d[i][j] = w;
                d[j][i] = w;
                next[i][j] = Some(j);
                next[j][i] = Some(i);
            }
            for k in 0..n {
                for i in 0..n {
                    for j in 0..n {
                        let alt = d[i][k] + d[k][j];
                        if alt < d[i][j] {
                            d[i][j] = alt;
                            next[i][j] = next[i][k];
                        }
                    }
                }
            }
            Some((nodes, edges, d, next))
        };
        let route =
            |(nodes, edges, d, next): &Graph, a: Point, b: Point| -> Option<(Vec<Point>, f64)> {
                let mut i = nodes.iter().position(|&p| p == canonical(a))?;
                let j = nodes.iter().position(|&p| p == canonical(b))?;
                let cost = d[i][j];
                if !cost.is_finite() {
                    return None;
                }
                let mut path = vec![nodes[i]];
                while i != j {
                    let k = next[i][j]?;
                    assert!(edges.contains(&(i.min(k), i.max(k))));
                    i = k;
                    path.push(nodes[i]);
                    if path.len() > nodes.len() {
                        return None;
                    }
                }
                Some((path, cost))
            };
        let chains: Vec<_> = ROAD_CHAINS.iter().map(|(points, _)| *points).collect();
        let occurrences: usize = chains.iter().map(|c| c.len()).sum();
        let g = graph(&chains, 26).unwrap();
        let actual = validate_authored_road_network().unwrap();
        assert_eq!(actual.nodes(), g.0);
        assert_eq!(actual.edges(), g.1);
        assert_eq!(actual.point_occurrences(), 26);
        assert_eq!(actual.component_count(), 1);
        for &a in actual.nodes() {
            for &b in actual.nodes() {
                let expected = route(&g, a, b).unwrap();
                let result = actual.shortest_route(a, b).unwrap();
                assert!((result.horizontal_length - expected.1).abs() < 1e-9);
                assert_eq!(result.points.first(), Some(&a));
                assert_eq!(result.points.last(), Some(&b));
                let mut independent_length = 0.;
                for (i, point) in result.points.iter().enumerate() {
                    assert!(!result.points[..i].contains(point));
                }
                if a == b {
                    assert_eq!(result.points, vec![a]);
                }
                for seg in result.points.windows(2) {
                    let i = actual.nodes().iter().position(|p| *p == seg[0]).unwrap();
                    let j = actual.nodes().iter().position(|p| *p == seg[1]).unwrap();
                    assert!(actual.edges().contains(&(i.min(j), i.max(j))));
                    let p = g.0[i];
                    let q = g.0[j];
                    assert!(g.1.contains(&(i.min(j), i.max(j))));
                    independent_length += (p[0] - q[0]).hypot(p[1] - q[1]);
                }
                assert!((independent_length - result.horizontal_length).abs() < 1e-9);
            }
        }
        eprintln!(
            "actual production authored road graph all 361 ordered endpoint pairs match independent Floyd-Warshall lengths"
        );
        let (nodes, edges, d, _) = &g;
        let comps = (0..nodes.len())
            .filter(|&i| (0..i).all(|j| !d[i][j].is_finite()))
            .count();
        let degree = |p: Point| {
            let id = nodes.iter().position(|&q| q == p).unwrap();
            edges.iter().filter(|&&(a, b)| a == id || b == id).count()
        };
        assert_eq!(
            (
                occurrences,
                nodes.len(),
                edges.len(),
                comps,
                edges.len() + comps - nodes.len()
            ),
            (26, 19, 20, 1, 2)
        );
        assert_eq!(
            (
                degree([0., 21.8]),
                degree([7200., -1600.]),
                degree([-8100., 680.])
            ),
            (4, 3, 1)
        );
        assert!(GRACE_WAYPOINTS.iter().all(|w| nodes.contains(&w.xz)));
        let start = [-640., -7420.];
        let end = [6200., 6600.];
        let (points, length) = route(&g, start, end).unwrap();
        assert_eq!(
            points,
            vec![
                start,
                [2050., -7900.],
                [4800., -8200.],
                [6250., -4800.],
                [7200., -1600.],
                [4600., 2950.],
                end
            ]
        );
        assert!((length - 21758.878179275078).abs() < 1e-9);
        let produced = actual.shortest_route(start, end).unwrap();
        assert_eq!(produced.points, points);
        assert!((produced.horizontal_length - length).abs() < 1e-9);
        assert_eq!(
            actual.shortest_route(end, start).unwrap().points,
            points.iter().copied().rev().collect::<Vec<_>>()
        );
        let reverse = route(&g, end, start).unwrap();
        assert_eq!(reverse.0, points.iter().copied().rev().collect::<Vec<_>>());
        assert_eq!(route(&g, start, start).unwrap(), (vec![start], 0.));
        assert!(route(&g, start, [123., 456.]).is_none());
        let reverse_chains: Vec<Vec<Point>> = chains
            .iter()
            .rev()
            .map(|c| c.iter().copied().rev().collect())
            .collect();
        let refs: Vec<_> = reverse_chains.iter().map(Vec::as_slice).collect();
        assert_eq!(graph(&refs, 26).unwrap(), g);
        assert!(graph(&chains, 25).is_none());
        eprintln!(
            "actual authored ROAD_CHAINS: occurrences={occurrences}, nodes={}, edges={}, components={comps}, cycles=2, Grace={}, degree 4/3/1, independent planar route={points:?}, length={length:.12}, reverse={:.12}",
            nodes.len(),
            edges.len(),
            GRACE_WAYPOINTS.len(),
            reverse.1
        );
        let main = [[-4., 0.], [4., 0.]];
        let split = [[-4., 0.], [0., 0.], [4., 0.]];
        let branch = [[0., -3.], [0., 0.]];
        let cross = [[0., -3.], [0., 3.]];
        let cross_split = [[0., -3.], [-0., 0.], [0., 3.]];
        let t0 = graph(&[&main, &branch], 8).unwrap();
        let t1 = graph(&[&split, &branch], 8).unwrap();
        let x0 = graph(&[&main, &cross], 8).unwrap();
        let x1 = graph(&[&split, &cross_split], 8).unwrap();
        assert!(route(&t0, branch[0], main[0]).is_none());
        assert_eq!(route(&t1, branch[0], main[0]).unwrap().1, 7.);
        assert!(route(&x0, main[0], cross[1]).is_none());
        assert_eq!(route(&x1, main[0], cross[1]).unwrap().1, 7.);
        // The actual existing geometric query gives zero distance for each
        // touching/crossing chain in both topologies, without a route contract.
        for c in [
            &main[..],
            &split[..],
            &branch[..],
            &cross[..],
            &cross_split[..],
        ] {
            assert_eq!(
                PolylineField::new(c)
                    .unwrap()
                    .distance_squared_capped(0., 0., 1.),
                0.
            );
        }
        let rev = [[4., 0.], [-4., 0.]];
        let duplicate = graph(&[&main, &rev], 4).unwrap();
        assert_eq!((duplicate.0.len(), duplicate.1.len()), (2, 1));
        assert!(graph(&[&main, &rev], 3).is_none());
        let seam0 = [[-1., -1.], [-0., 0.]];
        let seam1 = [[0., -0.], [1., 1.]];
        assert!(route(&graph(&[&seam0, &seam1], 4).unwrap(), seam0[0], seam1[1]).is_some());
        let seam_offset = [[f64::from_bits(1), 0.], [1., 1.]];
        assert!(
            route(
                &graph(&[&seam0, &seam_offset], 4).unwrap(),
                seam0[0],
                seam_offset[1]
            )
            .is_none()
        );
        let collapsed = [[0., 0.], [-0., 0.]];
        assert!(graph(&[&collapsed], 2).is_none());
        assert!(
            PolylineField::new(&collapsed).is_some(),
            "existing degenerate geometry contract unchanged"
        );
        let invalid = [[0., 0.], [f64::NAN, 1.]];
        let overflow = [[-f64::MAX, 0.], [f64::MAX, 0.]];
        assert!(graph(&[&invalid], 2).is_none());
        assert!(graph(&[&overflow], 2).is_none());
        eprintln!(
            "actual PolylineField crossing zero distance for five chains; independent diagnostic T/X unsplit disconnected, split planar7; oriented duplicate dedup, one-bit seam nonweld, signed zero connects, invalid/cap/degenerate diagnostic rejects. The original PolylineField remains geometry-only; the separate authored network consumer is tested against this independent oracle."
        );
    }

    #[test]
    fn roads_and_tributaries_connect_regions_continuously() {
        for wp in &GRACE_WAYPOINTS {
            if wp.id != "grace_ashen_gate" {
                let rf = SeoulScaleWorldField::sample_road_factor(wp.xz[0], wp.xz[1]);
                assert!(rf > 0.95, "grace {} not connected to road ({rf})", wp.id);
            }
        }
        let mut s = CellPropStreamer::new();
        s.update(220.0, 2_400.0, None);
        for p in s.props() {
            let rf = SeoulScaleWorldField::sample_road_factor(p.world_pos.x, p.world_pos.z);
            assert!(
                rf <= 0.25,
                "streamed prop spawned on roadbed ({rf}) at {:?}",
                p.world_pos
            );
        }
    }

    #[test]
    fn finite_cell_streamer_preserves_original_visited_prefix_and_raw_props() -> EngineResult<()> {
        use std::time::Instant;
        // Independent original valid-domain floor / nested traversal reference.
        let old_center = |x: f64, z: f64| {
            [
                (x / CELL_SIZE_M).floor() as i32 + CELL_GRID_DIM / 2,
                (z / CELL_SIZE_M).floor() as i32 + CELL_GRID_DIM / 2,
            ]
        };
        let old_visit =
            |center: [i32; 2], cap: usize, sanctuary: Option<&dyn Fn(f32, f32) -> f32>| {
                let mut visited = Vec::new();
                let mut props = Vec::with_capacity(cap);
                let mut stats = CellProbeStats::default();
                'rows: for dz in -STREAM_WINDOW_RADIUS_CELLS..=STREAM_WINDOW_RADIUS_CELLS {
                    for dx in -STREAM_WINDOW_RADIUS_CELLS..=STREAM_WINDOW_RADIUS_CELLS {
                        let [cx, cz] = [center[0] + dx, center[1] + dz];
                        if cx < 0 || cz < 0 || cx >= CELL_GRID_DIM || cz >= CELL_GRID_DIM {
                            continue;
                        }
                        visited.push([cx, cz]);
                        if append_cell_props(
                            cx,
                            cz,
                            sanctuary,
                            &mut BoundedCellWriter::new(&mut props, cap),
                            &mut stats,
                        ) {
                            break 'rows;
                        }
                    }
                }
                (visited, props, stats)
            };
        let bits = |p: &StreamedProp| {
            [
                p.kind as u64,
                p.world_pos.x.to_bits(),
                p.world_pos.y.to_bits(),
                p.world_pos.z.to_bits(),
                u64::from(p.yaw_rad.to_bits()),
                u64::from(p.scale.to_bits()),
                u64::from(p.tint[0].to_bits()),
                u64::from(p.tint[1].to_bits()),
                u64::from(p.tint[2].to_bits()),
                u64::from(p.tint[3].to_bits()),
            ]
        };
        let mut streamer = CellPropStreamer::new();
        let capacity = streamer.props.capacity();
        let pointer = streamer.props.as_ptr();
        let mut total_visited = 0usize;
        let mut total_slots = 0usize;
        let mut total_surfaces = 0usize;
        let mut total_props = 0usize;
        let mut rebuilds = 0usize;
        let mut noops = 0usize;
        let mut old_us = 0u128;
        let mut new_us = 0u128;
        let probes = [
            [0.0, 0.0],
            [0.5, 0.5],
            [-0.001, -0.001],
            [-128.0, 127.999],
            [-128.001, 128.0],
            [128.0, 128.0],
            [127.999, 128.0],
            [-1250.0, 4100.0],
            [2600.0, 3600.0],
            [-8000.0, 5500.0],
            [7800.0, -2100.0],
            [12287.999, 12287.999],
            [12288.0, 12288.0],
            [12416.0, 12416.0],
            [13000.0, 13000.0],
            [-12288.0, -12288.0],
            [-12288.001, -12288.001],
            [-12416.0, -12416.0],
            [-13000.0, -13000.0],
            [-1250.0, 4100.0],
            [-1250.01, 4100.01],
            [0.0, 0.0],
        ];
        for [x, z] in probes {
            let center = old_center(x, z);
            assert_eq!(CellPropStreamer::world_to_cell(x, z), Some(center));
            let previous = streamer.center_cell();
            if previous == Some(center) {
                let before = streamer.props().iter().map(bits).collect::<Vec<_>>();
                let forbidden = |_: f32, _: f32| -> f32 { panic!("stationary field callback") };
                streamer.update(x, z, Some(&forbidden));
                assert_eq!(streamer.last_visited_len, 0);
                assert_eq!(streamer.last_probe_stats, CellProbeStats::default());
                assert_eq!(
                    streamer.props().iter().map(bits).collect::<Vec<_>>(),
                    before
                );
                noops += 1;
            } else {
                let clock = Instant::now();
                let (visited, props, stats) = old_visit(center, MAX_STREAMED_PROPS, None);
                old_us += clock.elapsed().as_micros();
                let clock = Instant::now();
                streamer.update(x, z, None);
                new_us += clock.elapsed().as_micros();
                assert_eq!(streamer.center_cell(), Some(center));
                assert_eq!(streamer.active_cell_count(), visited.len() as u32);
                assert_eq!(&streamer.last_visited[..streamer.last_visited_len], visited);
                assert_eq!(streamer.last_probe_stats, stats);
                assert_eq!(
                    streamer.props().iter().map(bits).collect::<Vec<_>>(),
                    props.iter().map(bits).collect::<Vec<_>>()
                );
                total_visited += visited.len();
                total_slots += stats.slots;
                total_surfaces += stats.surface_samples;
                total_props += props.len();
                rebuilds += 1;
            }
            assert_eq!(streamer.props.capacity(), capacity);
            assert_eq!(streamer.props.as_ptr(), pointer);
        }
        let previous = streamer.center_cell();
        let before = streamer.props().iter().map(bits).collect::<Vec<_>>();
        let visited = streamer.active_cell_count();
        for invalid in [f64::NAN, f64::INFINITY, -f64::INFINITY, f64::MAX] {
            assert_eq!(CellPropStreamer::world_to_cell(invalid, 0.0), None);
            streamer.update(invalid, 0.0, None);
            assert_eq!(streamer.center_cell(), previous);
            assert_eq!(streamer.active_cell_count(), visited);
            assert_eq!(
                streamer.props().iter().map(bits).collect::<Vec<_>>(),
                before
            );
        }
        // Reuse the actual game callback with reduced caps to force genuine
        // mid-cell interruption without modifying the production 220 cap.
        for cap in [0usize, 1, 2, 3, 5, 17, 220] {
            let world = [-1250.0, 4100.0];
            let center = old_center(world[0], world[1]);
            let (expected_cells, expected_props, expected_stats) = old_visit(center, cap, None);
            let mut state = CellGridStreamer::new(
                PROP_CELL_GRID,
                STREAM_WINDOW_RADIUS_CELLS as u32,
                MAX_ACTIVE_CELLS as u32,
                cap,
            )
            .ok_or_else(|| EngineError::Internal("valid test cell grid".into()))?;
            let mut items = Vec::with_capacity(cap);
            let mut stats = CellProbeStats::default();
            let mut cells = Vec::new();
            assert_eq!(
                state.update(world, &mut items, |[x, z], writer| {
                    cells.push([x, z]);
                    append_cell_props(x, z, None, writer, &mut stats)
                }),
                Some(true)
            );
            assert_eq!(cells, expected_cells);
            assert_eq!(state.visited_cells(), expected_cells.len() as u32);
            assert_eq!(stats, expected_stats);
            assert_eq!(
                items.iter().map(bits).collect::<Vec<_>>(),
                expected_props.iter().map(bits).collect::<Vec<_>>()
            );
            assert!(items.len() <= cap);
            if cap <= 17 {
                assert_eq!(items.len(), cap);
                assert!(state.visited_cells() < MAX_ACTIVE_CELLS as u32);
                assert!(FiniteCellGrid::nominal_contains(
                    center,
                    STREAM_WINDOW_RADIUS_CELLS as u32,
                    [center[0] + 3, center[1] + 3]
                ));
            }
            println!(
                "real cap fixture cap={cap} visited={} props={} slots={} surfaces={}",
                state.visited_cells(),
                items.len(),
                stats.slots,
                stats.surface_samples
            );
        }
        println!(
            "actual cell parity rebuilds={rebuilds} noops={noops} cells={total_visited} slots={total_slots} surface_samples={total_surfaces} raw_props={total_props}, retained capacity={capacity}, old/new callback batches {old_us}/{new_us}us"
        );
        Ok(())
    }

    #[test]
    fn near_prop_ordered_snapshot_is_stable() {
        // A stable ordered receipt of the original near generator. Quantize
        // world transforms below their practical render precision to avoid
        // platform math-library last-bit noise; preserve type, order and tint.
        let mut hash = 0xcbf29ce484222325_u64;
        let mut mix = |v: u64| {
            for b in v.to_le_bytes() {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        let mut stream = CellPropStreamer::new();
        let probes = [
            (0.0, 0.0),
            (-1250.0, 4100.0),
            (2600.0, 3600.0),
            (-8000.0, 5500.0),
            (7800.0, -2100.0),
            (12000.0, 12000.0),
            (-12000.0, -12000.0),
            (128.0, 0.0),
        ];
        let mut counts = Vec::new();
        for (x, z) in probes {
            stream.update(x, z, None);
            mix(u64::from(stream.active_cell_count()));
            mix(stream.props().len() as u64);
            counts.push(stream.props().len());
            for prop in stream.props() {
                mix(prop.kind as u64);
                for v in prop.world_pos.to_array() {
                    mix((v * 1000.0).round() as i64 as u64);
                }
                mix((f64::from(prop.yaw_rad) * 100000.0).round() as i64 as u64);
                mix((f64::from(prop.scale) * 100000.0).round() as i64 as u64);
                for c in prop.tint {
                    mix(u64::from(c.to_bits()));
                }
            }
        }
        eprintln!("near prop original ordered snapshot hash=0x{hash:016x}, counts={counts:?}");
        assert_eq!(hash, 0xec5bbb212a4d4788);
        assert_eq!(counts, [109, 168, 38, 165, 155, 123, 112, 111]);
    }

    #[test]
    fn forest_stand_canonical_spacing_biome_budget_and_revisit() -> EngineResult<()> {
        use std::collections::{BTreeMap, BTreeSet};
        let mut counts = Vec::new();
        for (label, center) in [
            ("C", [384., -384.]),
            ("A", [8576., -1664.]),
            ("B", [8448., 1920.]),
        ] {
            let keys: Vec<_> = (0..24)
                .flat_map(|z| {
                    (0..24).map(move |x| {
                        [
                            (center[0] / 16.) as i32 - 8 + x,
                            (center[1] / 16.) as i32 - 8 + z,
                        ]
                    })
                })
                .collect();
            let evaluate = |strength: f64, reverse: bool| {
                let mut cache = ForestStand::default();
                let mut result = BTreeMap::new();
                let order = if reverse {
                    keys.iter().rev().copied().collect::<Vec<_>>()
                } else {
                    keys.clone()
                };
                for key in order {
                    if let Some(root) = stand_candidate(key, strength, &mut cache, None) {
                        result.insert(key, root);
                    }
                }
                result
            };
            let low = evaluate(0.5, false);
            let mid = evaluate(STAND_ADMISSION, false);
            let high = evaluate(1., false);
            assert_eq!(mid, evaluate(STAND_ADMISSION, true));
            assert!(
                low.keys().all(|k| mid.contains_key(k)) && mid.keys().all(|k| high.contains_key(k))
            );
            let vals: Vec<_> = mid.values().collect();
            let mut min_distance = f64::INFINITY;
            for (i, p) in vals.iter().enumerate() {
                let w = p.world_pos;
                assert!(w.x.hypot(w.z) > SANCTUARY_BLEND_RADIUS_M);
                assert!(
                    w.x >= f64::from(p.key[0]) * 16.
                        && w.x < f64::from(p.key[0] + 1) * 16.
                        && w.z >= f64::from(p.key[1]) * 16.
                        && w.z < f64::from(p.key[1] + 1) * 16.
                );
                assert!(
                    SeoulScaleWorldField::sample_road_factor(w.x, w.z) <= 0.25
                        && w.y >= RIVER_WATER_LEVEL_M + 2.5
                );
                assert!(
                    SeoulScaleWorldField::sample_surface(w.x, w.z, 2.5, None)
                        .normal
                        .y
                        >= 0.72
                );
                for q in vals.iter().skip(i + 1) {
                    let d = (w.x - q.world_pos.x).hypot(w.z - q.world_pos.z);
                    min_distance = min_distance.min(d);
                    assert!(d >= STAND_CLEARANCE_M);
                }
            }
            eprintln!(
                "stand {label} actual 24x24 proposal sensitivity strength .5/.75/1 = {}/{}/{}, minimum pair spacing {min_distance}",
                low.len(),
                mid.len(),
                high.len()
            );
            counts.push(mid.len());
        }
        assert!(counts[0] < counts[1] && counts[2] < counts[1]);
        // Fixed actual negative proposal classes; the field/masks are not
        // synthetic and the legacy sampler remains completely unchanged.
        let mut rejected = [0usize; 5];
        for (label, center) in [
            (0, [0., 0.]),
            (1, [7800., -2100.]),
            (2, [7200., -1600.]),
            (3, [8448., 2112.]),
            (4, [12288., 12288.]),
        ] {
            let center = center.map(|v: f64| (v / 16.).floor() as i32);
            let mut cache = ForestStand::default();
            for dz in -2..=2 {
                for dx in -2..=2 {
                    let key = [center[0] + dx, center[1] + dz];
                    let ([x, z], _) = stand_proposal(key);
                    let hard = match label {
                        0 => x.hypot(z) <= SANCTUARY_BLEND_RADIUS_M,
                        1 => (x - 7800.).hypot(z + 2100.) <= 260.,
                        2 => SeoulScaleWorldField::sample_road_factor(x, z) > 0.25,
                        3 => {
                            SeoulScaleWorldField::sample_height(x, z, None)
                                < RIVER_WATER_LEVEL_M + 2.5
                        }
                        _ => x.abs() >= WORLD_HALF_SPAN_M || z.abs() >= WORLD_HALF_SPAN_M,
                    };
                    if hard {
                        assert!(stand_candidate(key, 1., &mut cache, None).is_none());
                        rejected[label] += 1;
                    }
                }
            }
        }
        assert!(rejected.iter().all(|n| *n > 0));
        eprintln!(
            "stand actual hard rejected proposals sanctuary/colossal footprint/road/wet/world edge={rejected:?}"
        );
        let center = [8576., -1664.];
        let mut near = CellPropStreamer::new();
        near.update(center[0], center[1], None);
        let mut clip = SampleClipmap::new()?;
        clip.refresh(center, 3, true, None)?;
        let mut stand = ForestStand::default();
        stand.update(center, &near, &clip, None, false);
        let first = stand.receipt();
        assert_eq!(first.filled, 8);
        assert!(
            first.neighbor_proposals <= 64
                && first.field_probes <= 8
                && first.old_parent_probes <= 8 * 4 * 5
        );
        for _ in 0..80 {
            stand.update(center, &near, &clip, None, false);
            let r = stand.receipt();
            assert!(
                r.filled <= 8
                    && r.cells <= 625
                    && r.old_parent_cells <= 49
                    && r.rows <= 625
                    && r.neighbor_proposals <= 64
                    && r.field_probes <= 8
            );
        }
        assert_eq!(stand.receipt().cells, 625);
        assert_eq!(stand.receipt().filled, 0);
        assert_eq!(stand.receipt().projected, 0);
        let original = stand.roots().to_vec();
        assert!(!original.is_empty());
        let keys = original.iter().map(|p| p.key).collect::<BTreeSet<_>>();
        assert_eq!(keys.len(), original.len());
        for root in &original {
            assert_eq!(
                clip.surface_height_at(root.world_pos.x, root.world_pos.z),
                Some(root.world_pos.y)
            );
            assert!(near.props().iter().all(|p| {
                (p.world_pos.x - root.world_pos.x).hypot(p.world_pos.z - root.world_pos.z)
                    >= STAND_OLD_CLEARANCE_M
            }));
        }
        let shifted = [center[0] + 16., center[1] + 16.];
        near.update(shifted[0], shifted[1], None);
        clip.refresh(shifted, 3, false, None)?;
        stand.update(shifted, &near, &clip, None, false);
        let moved = stand.receipt();
        assert!(moved.filled <= 8 && moved.cells <= 625);
        for p in stand.roots() {
            if let Some(q) = original.iter().find(|q| q.key == p.key) {
                assert_eq!(
                    (p.world_pos.x, p.world_pos.z, p.scale, p.yaw_rad),
                    (q.world_pos.x, q.world_pos.z, q.scale, q.yaw_rad)
                );
            }
        }
        near.update(center[0] + 512., center[1], None);
        clip.refresh([center[0] + 512., center[1]], 3, true, None)?;
        stand.update([center[0] + 512., center[1]], &near, &clip, None, false);
        assert!(stand.receipt().cells <= 8);
        near.update(center[0], center[1], None);
        clip.refresh(center, 3, true, None)?;
        stand.update(center, &near, &clip, None, true);
        assert_eq!(stand.roots(), original);
        stand.update(center, &near, &clip, None, false);
        assert_eq!(stand.receipt().projected, 0);
        assert_eq!(stand.receipt().filled, 0);
        let old_revision = clip.surface_revision();
        clip.refresh(center, 3, true, None)?;
        assert!(clip.surface_revision() != old_revision);
        stand.update(center, &near, &clip, None, false);
        assert_eq!(stand.receipt().filled, 0);
        assert!(stand.receipt().projected > 0);
        assert_eq!(stand.roots(), original);
        stand.suspend_projection();
        assert!(stand.roots().is_empty());
        assert_eq!(stand.receipt().cells, 625);
        stand.update(center, &near, &clip, None, false);
        assert_eq!(stand.receipt().filled, 0);
        assert_eq!(stand.roots(), original);
        stand.update([f64::NAN, 0.], &near, &clip, None, false);
        assert!(stand.roots().is_empty());
        stand.update(center, &near, &clip, None, true);
        assert_eq!(stand.roots(), original);
        stand.invalidate();
        assert!(stand.roots().is_empty());
        eprintln!(
            "stand actual first={first:?} moved={moved:?}, settled roots={}, warp/revisit exact, no duplicate canonical owners",
            original.len()
        );
        Ok(())
    }
    // Fixed, bounded preflight for the actual legacy population support.
    #[test]
    fn forest_population_native_preflight_field_and_roots() -> EngineResult<()> {
        use std::collections::BTreeMap;
        for (label, center) in [
            ("C", [384., -384.]),
            ("A", [8576., -1664.]),
            ("B", [8448., 1920.]),
        ] {
            let mut clip = SampleClipmap::new()?;
            clip.refresh(center, 3, true, None)?;
            let lo = [center[0] - 128., center[1] - 128.];
            let hi = [center[0] + 256., center[1] + 256.];
            let eligible = |x: f64, z: f64| {
                let s = SeoulScaleWorldField::sample_surface(x, z, 2.5, None);
                SeoulScaleWorldField::sample_road_factor(x, z) <= 0.25
                    && s.height >= RIVER_WATER_LEVEL_M + 2.5
                    && s.normal.y >= 0.72
            };
            let seam = |v: f64| v.rem_euclid(128.).min(128. - v.rem_euclid(128.)) < 10.24;
            let mut eligible_counts = [0usize; 3];
            let mut committed = 0;
            let mut weights = [0.; RegionId::COUNT];
            for iz in 0..48 {
                for ix in 0..48 {
                    let x = lo[0] + 4. + 8. * f64::from(ix);
                    let z = lo[1] + 4. + 8. * f64::from(iz);
                    if clip.surface_height_at(x, z).is_some() {
                        committed += 1;
                    }
                    if eligible(x, z) {
                        eligible_counts[0] += 1;
                        eligible_counts[1] += usize::from(seam(x));
                        eligible_counts[2] += usize::from(seam(z));
                        for (sum, w) in weights
                            .iter_mut()
                            .zip(SeoulScaleWorldField::sample_biome_weights(x, z))
                        {
                            *sum += w;
                        }
                    }
                }
            }
            let mut all = Vec::new();
            let mut stats = CellProbeStats::default();
            for iz in 0..3 {
                for ix in 0..3 {
                    let [cx, cz] = CellPropStreamer::world_to_cell(
                        lo[0] + 128. * f64::from(ix),
                        lo[1] + 128. * f64::from(iz),
                    )
                    .unwrap();
                    assert!(!append_cell_props(
                        cx,
                        cz,
                        None,
                        &mut BoundedCellWriter::new(&mut all, usize::MAX),
                        &mut stats
                    ));
                }
            }
            let mut near = CellPropStreamer::new();
            near.update(center[0], center[1], None);
            let within = |p: &StreamedProp| {
                p.world_pos.x >= lo[0]
                    && p.world_pos.x < hi[0]
                    && p.world_pos.z >= lo[1]
                    && p.world_pos.z < hi[1]
            };
            let mut kinds = BTreeMap::new();
            for p in &all {
                *kinds.entry(format!("{:?}", p.kind)).or_insert(0usize) += 1;
            }
            let actual_trees: Vec<_> = near
                .props()
                .iter()
                .filter(|p| within(p) && matches!(p.kind, StreamPropKind::SpectralTree))
                .collect();
            let seam_trees = [
                actual_trees.iter().filter(|p| seam(p.world_pos.x)).count(),
                actual_trees.iter().filter(|p| seam(p.world_pos.z)).count(),
            ];
            let s = SeoulScaleWorldField::sample_surface(center[0], center[1], 2.5, None);
            eprintln!(
                "forest preflight {label} center={center:?} eligible={eligible_counts:?}/2304 committed={committed} eligible_weights={weights:?} raw_kinds={kinds:?} raw_slots={} surface_samples={} actual_window_props={} actual_roi_trees={} seam_trees={seam_trees:?} center_h={} center_normal={:?} center_road={} center_biome={:?} center_committed={:?}",
                stats.slots,
                stats.surface_samples,
                near.props().len(),
                actual_trees.len(),
                s.height,
                s.normal,
                SeoulScaleWorldField::sample_road_factor(center[0], center[1]),
                SeoulScaleWorldField::sample_biome_weights(center[0], center[1]),
                clip.surface_height_at(center[0], center[1])
            );
        }
        Ok(())
    }
    #[test]
    fn distant_forest_is_bounded_grounded_and_stable_across_streaming() -> EngineResult<()> {
        use std::collections::{BTreeMap, BTreeSet};
        use std::time::Instant;
        let mut near = CellPropStreamer::new();
        let mut clipmap = SampleClipmap::new()?;
        let mut forest = DistantForest::default();
        let start = [-1250.0, 4100.0];
        near.update(start[0], start[1], None);
        clipmap.refresh(start, 3, true, None)?;
        let validate = |forest: &DistantForest,
                        near: &CellPropStreamer,
                        clipmap: &SampleClipmap| {
            let r = forest.receipt();
            assert!(r.refined_tiles <= FOREST_MAX_REFINED_TILES);
            assert!(
                r.far_instances
                    <= FOREST_TILES_PER_SIDE as usize
                        * FOREST_TILES_PER_SIDE as usize
                        * 4
                        * FAR_ROOTS_PER_QUADRANT
            );
            assert!(r.medium_instances <= FOREST_MAX_REFINED_TILES * 64 * 5);
            let near_cell = near
                .center_cell()
                .ok_or_else(|| EngineError::Internal("near missing".into()))?;
            let mut identities = BTreeSet::new();
            let mut tiles = BTreeMap::new();
            for p in forest.proxies() {
                assert!(p.world_pos.is_finite() && p.scale.is_finite() && p.scale > 0.0);
                assert!(!near_owns(p.world_pos, near_cell));
                assert!(
                    p.world_pos.x.abs() <= WORLD_HALF_SPAN_M
                        && p.world_pos.z.abs() <= WORLD_HALF_SPAN_M
                );
                assert!(p.world_pos.y >= RIVER_WATER_LEVEL_M + 1.0);
                assert!(
                    SeoulScaleWorldField::sample_road_factor(p.world_pos.x, p.world_pos.z) <= 0.25
                );
                assert!(identities.insert((p.world_pos.x.to_bits(), p.world_pos.z.to_bits())));
                let [x, z] = CellPropStreamer::world_to_cell(p.world_pos.x, p.world_pos.z)
                    .ok_or_else(|| EngineError::Internal("invalid proxy cell".into()))?;
                if let Some(detail) =
                    tiles.insert([x / FOREST_TILE_CELLS, z / FOREST_TILE_CELLS], p.detail)
                {
                    assert_eq!(detail, p.detail);
                }
                let h = clipmap
                    .surface_height_at(p.world_pos.x, p.world_pos.z)
                    .ok_or_else(|| {
                        EngineError::Internal("root outside committed terrain".into())
                    })?;
                assert!((p.world_pos.y - h).abs() < 1e-9);
            }
            Ok::<(), EngineError>(())
        };
        let started = Instant::now();
        forest.update(start, &near, &clipmap, None, false);
        let first_ms = started.elapsed().as_secs_f64() * 1000.0;
        let first = forest.receipt();
        assert_eq!(first.coarse_tiles, FOREST_COARSE_TILE_BUDGET);
        assert!(first.medium_cells_evaluated <= FOREST_MEDIUM_CELL_BUDGET);
        assert!(first.far_instances > 0);
        let mut frames = 1;
        let mut max_update_ms = first_ms;
        let mut total_probes = first.surface_samples;
        while forest.receipt().catalog_tiles_ready < forest.receipt().catalog_tiles_total
            || forest.receipt().medium_cells_evaluated > 0
        {
            let started = Instant::now();
            forest.update(start, &near, &clipmap, None, false);
            max_update_ms = max_update_ms.max(started.elapsed().as_secs_f64() * 1000.0);
            let r = forest.receipt();
            total_probes += r.surface_samples;
            assert!(
                r.coarse_tiles <= FOREST_COARSE_TILE_BUDGET
                    && r.medium_cells_evaluated <= FOREST_MEDIUM_CELL_BUDGET
            );
            frames += 1;
            assert!(frames <= 40, "catalog never settled");
        }
        validate(&forest, &near, &clipmap)?;
        let first_settled = forest.receipt();
        assert!(first_settled.far_instances > 100 && first_settled.medium_instances > 0);
        let identities = |forest: &DistantForest| {
            forest
                .proxies()
                .iter()
                .map(|p| {
                    (
                        p.world_pos.x.to_bits(),
                        p.world_pos.z.to_bits(),
                        p.world_pos.y.to_bits(),
                        p.detail,
                    )
                })
                .collect::<Vec<_>>()
        };
        let original = identities(&forest);
        let mut stationary_max = 0.0_f64;
        for _ in 0..100 {
            let t = Instant::now();
            forest.update(start, &near, &clipmap, None, false);
            stationary_max = stationary_max.max(t.elapsed().as_secs_f64() * 1000.0);
            let r = forest.receipt();
            assert_eq!(
                (r.candidate_slots, r.surface_samples, r.projected_roots),
                (0, 0, 0)
            );
            assert_eq!(identities(&forest), original);
        }
        let mut movement_max = 0.0_f64;
        let mut peak_projection = 0;
        for i in 1..=12 {
            let cam = [
                start[0] + f64::from(i) * 128.0,
                start[1] - f64::from(i) * 48.0,
            ];
            near.update(cam[0], cam[1], None);
            clipmap.refresh(cam, 3, false, None)?;
            let t = Instant::now();
            forest.update(cam, &near, &clipmap, None, false);
            movement_max = movement_max.max(t.elapsed().as_secs_f64() * 1000.0);
            let r = forest.receipt();
            peak_projection = peak_projection.max(r.projected_roots);
            assert!(r.medium_cells_evaluated <= FOREST_MEDIUM_CELL_BUDGET && r.coarse_tiles == 0);
            validate(&forest, &near, &clipmap)?;
        }
        // A camera and near cell window may disagree (e.g. teleport); near
        // ownership is always the actual near stream, not the current camera.
        near.update(0.0, 0.0, None);
        forest.update(start, &near, &clipmap, None, false);
        validate(&forest, &near, &clipmap)?;
        forest.update([f64::NAN, 0.0], &near, &clipmap, None, false);
        assert!(forest.proxies().is_empty());
        forest.update(start, &near, &clipmap, None, false);
        validate(&forest, &near, &clipmap)?;
        let warp = [7800.0, -2100.0];
        near.update(warp[0], warp[1], None);
        clipmap.refresh(warp, 3, true, None)?;
        forest.update(warp, &near, &clipmap, None, true);
        validate(&forest, &near, &clipmap)?;
        assert_eq!(forest.receipt().coarse_tiles, 0);
        forest.invalidate();
        forest.update(warp, &near, &clipmap, None, false);
        assert_eq!(forest.receipt().coarse_tiles, FOREST_COARSE_TILE_BUDGET);
        validate(&forest, &near, &clipmap)?;
        eprintln!(
            "forest bounded progressive first={first_ms:.2}ms ({first:?}), settled in {frames} updates, total surface_samples={total_probes}, max build update={max_update_ms:.2}ms, stationary max={stationary_max:.3}ms / zero probes and projections, movement max={movement_max:.2}ms / peak projections={peak_projection}, settled={first_settled:?}"
        );
        Ok(())
    }

    #[test]
    fn forest_coverage_keeps_ready_parent_and_reserves_reverse_fallback() -> EngineResult<()> {
        use std::collections::{BTreeMap, BTreeSet};
        let mut near = CellPropStreamer::new();
        let mut clipmap = SampleClipmap::new()?;
        let mut forest = DistantForest::default();
        let start = [-1250.0, 4100.0];
        near.update(start[0], start[1], None);
        clipmap.refresh(start, 3, true, None)?;
        // Cold progression produces a complete medium tile while its parent
        // is still uninitialized. A distant move must produce its fallback
        // before releasing those children, using no extra budget.
        forest.update(start, &near, &clipmap, None, false);
        let old = forest
            .tiles
            .iter()
            .position(|t| t.refined && !t.initialized)
            .ok_or_else(|| {
                EngineError::Internal("expected completed children with pending parent".into())
            })?;
        let warp = [8192.0, -8192.0];
        near.update(warp[0], warp[1], None);
        clipmap.refresh(warp, 3, true, None)?;
        forest.update(warp, &near, &clipmap, None, false);
        assert!(forest.tiles[old].initialized);
        assert_eq!(
            forest.tiles[old].coverage().select(false),
            pp_world::CoverageTier::Parent
        );
        assert!(forest.receipt().coarse_tiles <= FOREST_COARSE_TILE_BUDGET);
        assert!(forest.receipt().medium_cells_evaluated <= FOREST_MEDIUM_CELL_BUDGET);
        // Settle the real catalogue, then move the near window and camera
        // to a different tile boundary. The new selection keeps non-near
        // parent representatives during progressive refinement.
        forest.update(warp, &near, &clipmap, None, true);
        near.update(start[0], start[1], None);
        clipmap.refresh(start, 3, true, None)?;
        forest.update(start, &near, &clipmap, None, false);
        let near_cell = near
            .center_cell()
            .ok_or_else(|| EngineError::Internal("near missing".into()))?;
        let formerly_omitted = forest
            .proxies()
            .iter()
            .filter(|p| forest.omitted_by_previous_near_rule(p))
            .count();
        assert!(formerly_omitted > 0);
        let mut roots = BTreeSet::new();
        let mut tiers = BTreeMap::new();
        for p in forest.proxies() {
            assert!(!near_owns(p.world_pos, near_cell));
            assert!(roots.insert((p.world_pos.x.to_bits(), p.world_pos.z.to_bits())));
            let [x, z] = CellPropStreamer::world_to_cell(p.world_pos.x, p.world_pos.z)
                .ok_or_else(|| EngineError::Internal("invalid proxy cell".into()))?;
            if let Some(previous) =
                tiers.insert([x / FOREST_TILE_CELLS, z / FOREST_TILE_CELLS], p.detail)
            {
                assert_eq!(previous, p.detail);
            }
            assert_eq!(
                clipmap.surface_height_at(p.world_pos.x, p.world_pos.z),
                Some(p.world_pos.y)
            );
        }
        assert!(near.active_cell_count() <= 49 && near.props().len() <= 220);
        assert_eq!(forest.receipt().unavailable_tiles, 0);
        eprintln!(
            "forest transient restored {formerly_omitted} non-near parent roots, receipt {:?}",
            forest.receipt()
        );
        forest.update(start, &near, &clipmap, None, true);
        assert!(
            !forest
                .proxies()
                .iter()
                .any(|p| forest.omitted_by_previous_near_rule(p))
        );
        // Adversarial valid-empty readiness state: all 25 slots are complete
        // children without parents, so a normal budget of 24 cannot release
        // every slot on the same update. A completed empty tier is still
        // available, and counts toward the capacity until replaced.
        let mut stress = DistantForest::default();
        for z in 0..FOREST_TILES_PER_SIDE {
            for x in 0..FOREST_TILES_PER_SIDE {
                let refined = (z * FOREST_TILES_PER_SIDE + x) < FOREST_MAX_REFINED_TILES as i32;
                stress.tiles.push(ForestTile {
                    x,
                    z,
                    far: Vec::new(),
                    initialized: false,
                    medium: Vec::new(),
                    refined,
                    progress: if refined { 64 } else { 0 },
                });
            }
        }
        near.update(warp[0], warp[1], None);
        clipmap.refresh(warp, 3, true, None)?;
        stress.update(warp, &near, &clipmap, None, false);
        assert_eq!(stress.receipt().coarse_tiles, 24);
        assert_eq!(stress.receipt().retained_children, 1);
        assert!(stress.tiles.iter().filter(|t| t.progress > 0).count() <= FOREST_MAX_REFINED_TILES);
        assert_eq!(
            stress
                .tiles
                .iter()
                .take(25)
                .filter(|t| t.coverage().select(false) == pp_world::CoverageTier::Unavailable)
                .count(),
            0
        );
        eprintln!("forest 25-slot reverse stress: {:?}", stress.receipt());
        stress.update(warp, &near, &clipmap, None, false);
        assert_eq!(stress.receipt().retained_children, 0);
        assert!(stress.tiles.iter().take(25).all(|t| t.initialized));
        Ok(())
    }

    /// Compare the approved envelope with captured pre-change field inputs.
    #[test]
    fn grass_transition_approved_capture_oracle() {
        let Some(path) = std::env::var_os("PLAYPILOT_GRASS_OLD_VECTOR") else {
            return;
        };
        let input = std::fs::read_to_string(path).unwrap();
        let mut composite = 0xcbf29ce484222325_u64;
        let mut non_grass = composite;
        let mut density = composite;
        let mix = |hash: &mut u64, word: u64| {
            for b in word.to_le_bytes() {
                *hash ^= u64::from(b);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        let mut changes = 0;
        let mut count = 0;
        for line in input.lines().skip(1) {
            let lanes: Vec<_> = line
                .split(',')
                .map(|x| u64::from_str_radix(x, 16).unwrap())
                .collect();
            assert_eq!(lanes.len(), 25);
            let [x, z] = [f64::from_bits(lanes[0]), f64::from_bits(lanes[1])];
            let h = f64::from_bits(lanes[5]);
            let n = Vec3::new(
                f32::from_bits(lanes[15] as u32),
                f32::from_bits(lanes[16] as u32),
                f32::from_bits(lanes[17] as u32),
            );
            let weights = std::array::from_fn(|i| f64::from_bits(lanes[7 + i]));
            let road = f64::from_bits(lanes[6]);
            let r = x.hypot(z);
            let proposed = if r <= 92.0 || h <= RIVER_WATER_LEVEL_M + 2.5 {
                0.0
            } else {
                let wet =
                    smootherstep_edges(RIVER_WATER_LEVEL_M + 2.5, RIVER_WATER_LEVEL_M + 9.0, h);
                let rock =
                    1.0 - smootherstep_edges(0.13, 0.28, f64::from(1.0 - n.y.clamp(0.0, 1.0)));
                let snow = 1.0 - smootherstep_edges(280.0, 470.0, h);
                let road = 1.0 - smootherstep_edges(0.05, 0.25, road);
                let regional = smootherstep_edges(92.0, 160.0, r);
                let biome: f64 = weights
                    .iter()
                    .zip([0.65, 0.55, 0.70, 0.85, 0.30, 0.25, 0.08])
                    .map(|(w, v)| w * v)
                    .sum();
                let patch = 0.30 + 0.70 * value_noise_2d(x / 27.0, z / 27.0);
                (wet * rock * snow * road * regional * biome * patch).clamp(0.0, 1.0)
            };
            assert_eq!(
                grass_cover_density(x, z, h, n, weights, road).to_bits(),
                proposed.to_bits()
            );
            if proposed.to_bits() != lanes[24] {
                assert!(r > 92.0 && r < 320.0);
                changes += 1;
                eprintln!(
                    "PROPOSED changed x={x} z={z} closure={} r={r} old={:016x} proposed={:016x} ({proposed})",
                    lanes[2],
                    lanes[24],
                    proposed.to_bits()
                );
            }
            if lanes[2] == 0 {
                mix(&mut composite, lanes[3]);
                mix(&mut composite, lanes[4]);
            }
            for &word in &lanes[5..24] {
                mix(&mut composite, word);
            }
            mix(&mut composite, proposed.to_bits());
            for &word in &lanes[..24] {
                mix(&mut non_grass, word);
            }
            mix(&mut density, proposed.to_bits());
            count += 1;
        }
        assert_eq!(count, 9058);
        assert_eq!(non_grass, 0xef387c6c66158d48);
        assert_eq!(changes, 2);
        assert_eq!(composite, 0x318f96ae046527e1);
        assert_eq!(density, 0x64bb5ada4817faad);
        eprintln!(
            "PROPOSED ONLY rows={count} changed={changes} composite={composite:016x} density={density:016x} non_grass={non_grass:016x}"
        );
    }
    #[test]
    fn grass_transition_eligible_ground_and_bounded_roots() -> EngineResult<()> {
        let weights = [1.0 / 7.0; RegionId::COUNT];
        let synthetic = |x, z| grass_cover_density(x, z, 50., Vec3::Y, weights, 0.);
        let radii = [64., 92., 102., 120., 180., 240., 320.];
        let mut synthetic_min = Vec::new();
        for r in radii {
            let values: Vec<_> = (0..16)
                .map(|i| {
                    let a = f64::from(i) * TAU / 16.;
                    synthetic(r * a.cos(), r * a.sin())
                })
                .collect();
            let minimum = values.iter().copied().fold(f64::INFINITY, f64::min);
            let maximum = values.iter().copied().fold(0.0_f64, f64::max);
            eprintln!(
                "actual eligible synthetic grass radius={r}: min={minimum} max={maximum} positive={}/16",
                values.iter().filter(|&&v| v > 0.).count()
            );
            synthetic_min.push(minimum);
        }
        #[cfg(feature = "native-demo")]
        let terrain = crate::game::world_builder::build_ashen_terrain()?;
        #[cfg(feature = "native-demo")]
        let local = |x: f32, z: f32| terrain.height_at(x, z);
        #[cfg(feature = "native-demo")]
        let sanctuary = Some(&local as &dyn Fn(f32, f32) -> f32);
        #[cfg(not(feature = "native-demo"))]
        let sanctuary = None;
        let mut eligible_positive = Vec::new();
        for r in [102., 120., 180., 240., 320.] {
            let (mut eligible, mut positive) = (0, 0);
            for i in 0..32 {
                let a = f64::from(i) * TAU / 32.;
                let (x, z) = (r * a.cos(), r * a.sin());
                let (h, w, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, sanctuary);
                let surface = SeoulScaleWorldField::sample_surface(x, z, 1., sanctuary);
                // Independently require dry, low-slope and nonroad samples;
                // all remaining biome/noise factors are strictly positive.
                if h > RIVER_WATER_LEVEL_M + 9.
                    && h < 280.
                    && surface.normal.y >= 0.87
                    && road < 0.05
                    && w.iter().sum::<f64>() > 0.
                {
                    eligible += 1;
                    let d = grass_cover_density(x, z, h, surface.normal, w, road);
                    positive += usize::from(d > 0.);
                    eprintln!(
                        "actual eligible r={r} angle={i}/32 x={x:.5} z={z:.5} h={h:.5} ny={:.5} road={road:.8} density={d:.12}",
                        surface.normal.y
                    );
                }
            }
            eprintln!(
                "actual eligible grass radius {r}: positive {positive}/{eligible}, sampled32 azimuths"
            );
            assert!(
                eligible > 0,
                "actual fixture must have eligible dry nonroad ground"
            );
            eligible_positive.push((eligible, positive));
        }
        let camera = [120., 0.];
        let mut clipmap = SampleClipmap::new()?;
        clipmap.refresh_with_cover(camera, 3, true, sanctuary, true)?;
        let origin = DVec3::ZERO;
        let mut grass = VistaGrass::default();
        grass.update(camera, origin, &clipmap, sanctuary, false);
        let first = grass.receipt();
        assert_eq!(first.filled_cells, 8);
        while grass.receipt().cells < 81 {
            grass.update(camera, origin, &clipmap, sanctuary, false);
            assert!(
                grass.receipt().filled_cells <= 8
                    && grass.receipt().field_evaluations <= 8 * 128 * 5
            );
        }
        let rows = grass.rows().to_vec();
        assert!(rows.len() <= 81 * 128);
        for row in &rows {
            let p = row.position.as_dvec3() + origin;
            assert!(p.x.hypot(p.z) > 92.);
            assert!((clipmap.surface_height_at(p.x, p.z).unwrap() - p.y).abs() < 0.003);
        }
        let mut other = VistaGrass::default();
        other.update(camera, origin, &clipmap, sanctuary, true);
        assert_eq!(other.rows(), rows);
        assert!(!grass.update(camera, origin, &clipmap, sanctuary, false));
        assert_eq!(grass.receipt().field_evaluations, 0);
        eprintln!(
            "actual transition grass camera120 first={first:?}, settled rows={} cells={}, independent repeat exact, stationary probes0",
            rows.len(),
            grass.receipt().cells
        );
        // Revisit the axial and diagonal windows with the same seed after movement.
        for camera in [[0., 120.], [84.8528137423857, 84.8528137423857], [120., 0.]] {
            clipmap.refresh_with_cover(camera, 3, true, sanctuary, true)?;
            grass.update(camera, origin, &clipmap, sanctuary, true);
            assert_eq!(grass.receipt().cells, 81);
            assert!(!grass.rows().is_empty() && grass.rows().len() <= 81 * 128);
            assert!(grass.rows().iter().all(|row| {
                let p = row.position.as_dvec3() + origin;
                p.x.hypot(p.z) > 92.
                    && (clipmap.surface_height_at(p.x, p.z).unwrap() - p.y).abs() < 0.003
            }));
            eprintln!(
                "actual transition revisit camera={camera:?} rows={}",
                grass.rows().len()
            );
        }
        assert_eq!(grass.rows(), rows);
        assert_eq!(synthetic_min[0], 0.);
        assert_eq!(synthetic_min[1], 0.);
        for (x, z) in [(92., 0.), (-92., 0.), (0., 92.), (0., -92.)] {
            assert_eq!(synthetic(x, z), 0.);
        }
        for (x, z, h, n, road) in [
            (120., 0., RIVER_WATER_LEVEL_M, Vec3::Y, 0.),
            (120., 0., 50., Vec3::X, 0.),
            (120., 0., 500., Vec3::Y, 0.),
            (120., 0., 50., Vec3::Y, 0.3),
        ] {
            assert_eq!(grass_cover_density(x, z, h, n, weights, road), 0.);
        }
        assert!(
            synthetic_min[2..].iter().all(|&v| v > 0.)
                && eligible_positive.iter().all(|&(n, p)| n == p)
                && !rows.is_empty(),
            "eligible transition should populate outside protected authored core: synthetic={synthetic_min:?}, real={eligible_positive:?}, rows={}",
            rows.len()
        );
        Ok(())
    }
    #[test]
    fn vista_grass_is_bounded_grounded_and_deterministic() -> EngineResult<()> {
        let mut clipmap = SampleClipmap::new()?;
        let mut grass = VistaGrass::default();
        let camera = [-1250.0, 4100.0];
        let origin = snap_render_origin(DVec3::new(camera[0], 0.0, camera[1]))
            .ok_or_else(|| EngineError::InvalidArgument("invalid grass fixture origin".into()))?;
        clipmap.refresh_with_cover(camera, 3, true, None, true)?;
        let cover_field_evaluations = clipmap.last_field_evaluations();
        let started = std::time::Instant::now();
        grass.update(camera, origin, &clipmap, None, false);
        let first = grass.receipt();
        let first_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(first.filled_cells, GRASS_CELL_BUDGET);
        let mut max_ms = 0.0_f64;
        while grass.receipt().cells < GRASS_CELL_LIMIT {
            let started = std::time::Instant::now();
            grass.update(camera, origin, &clipmap, None, false);
            let r = grass.receipt();
            max_ms = max_ms.max(started.elapsed().as_secs_f64() * 1000.0);
            assert!(
                r.filled_cells <= GRASS_CELL_BUDGET
                    && r.field_evaluations <= GRASS_CELL_BUDGET * GRASS_SLOTS * 5
            );
        }
        let rows = grass.rows().to_vec();
        assert!(!rows.is_empty());
        assert!(rows.len() <= GRASS_CELL_LIMIT * GRASS_SLOTS);
        for row in grass.rows() {
            let pos = row.position.as_dvec3() + origin;
            let y = clipmap.surface_height_at(pos.x, pos.z).unwrap_or(f64::NAN);
            assert!((y - pos.y).abs() < 0.003);
            assert!(pos.y > RIVER_WATER_LEVEL_M + 2.5);
        }
        assert!(!grass.update(camera, origin, &clipmap, None, false));
        assert_eq!(grass.receipt().field_evaluations, 0);
        assert_eq!(grass.receipt().projected_roots, 0);
        let mut independent = VistaGrass::default();
        independent.update(camera, origin, &clipmap, None, true);
        assert_eq!(independent.rows(), rows);
        let shifted = origin + DVec3::new(512.0, 0.0, -512.0);
        assert!(grass.update(camera, shifted, &clipmap, None, false));
        assert_eq!(grass.receipt().field_evaluations, 0);
        for (a, b) in rows.iter().zip(grass.rows()) {
            assert!((a.position - (b.position + (shifted - origin).as_vec3())).length() < 0.0002);
        }
        let moved = [camera[0] + 17.0, camera[1] - 17.0];
        clipmap.refresh_with_cover(moved, 3, false, None, true)?;
        grass.update(moved, shifted, &clipmap, None, false);
        assert!(
            grass.receipt().cells <= GRASS_CELL_LIMIT
                && grass.receipt().filled_cells <= GRASS_CELL_BUDGET
        );
        grass.update([f64::NAN, 0.0], origin, &clipmap, None, false);
        assert!(grass.rows().is_empty());
        assert!(grass.cells.is_empty());
        let weights = [1.0 / 7.0; RegionId::COUNT];
        for (x, z, h, n, road) in [
            (0.0, 0.0, 50.0, Vec3::Y, 0.0),
            (1000.0, 1000.0, RIVER_WATER_LEVEL_M, Vec3::Y, 0.0),
            (1000.0, 1000.0, 50.0, Vec3::X, 0.0),
            (1000.0, 1000.0, 500.0, Vec3::Y, 0.0),
            (1000.0, 1000.0, 50.0, Vec3::Y, 0.3),
        ] {
            assert_eq!(grass_cover_density(x, z, h, n, weights, road), 0.0);
        }
        assert_eq!(
            clipmap
                .refresh_with_cover(camera, 3, true, None, false)?
                .len(),
            9
        );
        assert_eq!(clipmap.last_field_evaluations(), cover_field_evaluations);
        assert!(!clipmap.grass_cover());
        eprintln!(
            "vista grass first {first:?} {first_ms:.2}ms; progressive peak {max_ms:.2}ms; settled rows={} terrain probes={cover_field_evaluations}, steady zero, rebase and exclusions exact",
            rows.len()
        );
        Ok(())
    }

    #[test]
    fn medium_grass_ranked_cell_handoff_and_surface_readiness() -> EngineResult<()> {
        let mut clipmap = SampleClipmap::new()?;
        let mut grass = VistaGrass::default();
        let mut old_near = VistaGrass::default();
        let camera = [-120., 0.];
        let origin = DVec3::ZERO;
        clipmap.refresh_with_cover(camera, 3, true, None, true)?;
        let check = |grass: &VistaGrass, clipmap: &SampleClipmap, origin: DVec3| {
            let r = grass.medium_receipt();
            assert!(r.cells <= 625 && r.rows <= 1250);
            let mut near = Vec::new();
            let mut parents = Vec::new();
            for range in grass.projected_cells.values() {
                near.extend_from_slice(&grass.rows[range.clone()]);
            }
            let mut probes = 0;
            for (&cell, roots) in &grass.medium.cells {
                assert!(roots.len() <= 2);
                if !grass.projected_cells.contains_key(&cell)
                    && let Some(rows) = project_grass_cell(roots, clipmap, origin, &mut probes)
                {
                    parents.extend(rows);
                }
            }
            assert_eq!(near, grass.owned_near_rows());
            assert_eq!(parents, grass.medium_rows());
            let key = |r: &VistaGrassRow| (r.position.x.to_bits(), r.position.z.to_bits());
            let near: std::collections::BTreeSet<_> = near.iter().map(key).collect();
            assert!(parents.iter().all(|r| !near.contains(&key(r))));
            for row in grass.medium_rows() {
                let p = row.position.as_dvec3() + origin;
                assert!(p.x.hypot(p.z) > 92. && p.y > RIVER_WATER_LEVEL_M + 2.5);
                assert!((clipmap.surface_height_at(p.x, p.z).unwrap() - p.y).abs() < 0.003);
            }
        };
        grass.update_with_medium(camera, origin, &clipmap, None, false);
        old_near.update(camera, origin, &clipmap, None, false);
        assert_eq!(grass.receipt(), old_near.receipt());
        assert_eq!(grass.rows(), old_near.rows());
        assert_eq!(grass.medium_receipt().filled_cells, 8);
        eprintln!(
            "medium cold near={:?} medium={:?}",
            grass.receipt(),
            grass.medium_receipt()
        );
        grass.update_with_medium(camera, origin, &clipmap, None, true);
        old_near.update(camera, origin, &clipmap, None, true);
        assert_eq!(grass.receipt(), old_near.receipt());
        assert_eq!(grass.rows(), old_near.rows());
        assert_eq!(grass.rows(), grass.owned_near_rows());
        assert_eq!(grass.medium_receipt().cells, 544);
        assert_eq!(grass.medium_receipt().near_ready_cells, 81);
        assert_eq!(grass.medium_receipt().fallback_cells, 0);
        check(&grass, &clipmap, origin);
        // Independent full acceptance enumeration and ordered top-two rank.
        for (&cell, roots) in &grass.medium.cells {
            let mut probes = 0;
            let mut all: Vec<_> = (0..128)
                .filter_map(|slot| canonical_grass_candidate(cell, slot, None, &mut probes))
                .collect();
            all.sort_by_key(|r| medium_rank(cell, r.slot));
            assert_eq!(roots, &all[..all.len().min(2)]);
        }
        eprintln!(
            "medium settled near={:?} medium={:?}",
            grass.receipt(),
            grass.medium_receipt()
        );
        let mut previous = camera;
        for moved in [[-136., 0.], [-152., 16.], [-136., 0.], camera] {
            let old = grass.cells.clone();
            clipmap.refresh_with_cover(moved, 3, false, None, true)?;
            grass.update_with_medium(moved, origin, &clipmap, None, false);
            old_near.update(moved, origin, &clipmap, None, false);
            assert_eq!(grass.receipt(), old_near.receipt());
            assert_eq!(grass.rows(), old_near.rows());
            let r = grass.medium_receipt();
            let c = moved.map(|v| (v / 16.).floor() as i32);
            assert!(r.filled_cells <= 8 && r.field_evaluations <= 8 * 128 * 5);
            assert!(r.derived_cells > 0 || previous != camera);
            assert!(r.fallback_cells > 0);
            for (&cell, roots) in &old {
                if !grass_cell_in(cell, c, 4) && grass_cell_in(cell, c, 12) {
                    assert_eq!(grass.medium.cells[&cell], medium_from_near(cell, roots));
                }
            }
            check(&grass, &clipmap, origin);
            eprintln!(
                "medium movement {previous:?}->{moved:?} near={:?} medium={r:?}",
                grass.receipt()
            );
            previous = moved;
        }
        grass.update_with_medium(camera, origin, &clipmap, None, true);
        assert!(!grass.update_with_medium(camera, origin, &clipmap, None, false));
        assert_eq!(grass.medium_receipt().field_evaluations, 0);
        assert_eq!(grass.medium_receipt().projected_roots, 0);
        let shifted = DVec3::new(512., 0., -512.);
        let before = grass.medium_rows().to_vec();
        assert!(grass.update_with_medium(camera, shifted, &clipmap, None, false));
        assert_eq!(grass.medium_receipt().field_evaluations, 0);
        for (a, b) in before.iter().zip(grass.medium_rows()) {
            assert!((a.position - (b.position + shifted.as_vec3())).length() < 0.0002);
            assert_eq!(a.scale.to_bits(), b.scale.to_bits());
        }
        check(&grass, &clipmap, shifted);
        // Actual one-ring committed fixture: its edge crosses several
        // canonical cells. Existing near partial rows remain in raw receipt,
        // but an unavailable whole cell cannot replace its prepared parent.
        let mut partial = SampleClipmap::new()?;
        partial.geometry = GeoClipmap::new(GeoClipmapConfig {
            ring_count: 1,
            ..Default::default()
        })?;
        grass.update_with_medium([-248., 0.], origin, &clipmap, None, true);
        // Choose a real committed edge that contains a ranked parent but
        // excludes another accepted child, independently before projection.
        let mut near_oracle = VistaGrass::default();
        near_oracle.update(camera, origin, &clipmap, None, true);
        let mut fixture = None;
        'find: for dx in -8..=8 {
            for dz in -8..=8 {
                let anchor = [
                    camera[0] + f64::from(dx) * 4.,
                    camera[1] + f64::from(dz) * 4.,
                ];
                partial
                    .geometry
                    .update(&|_: f64, _: f64| 50., anchor, 1, true)?;
                for (&cell, roots) in &near_oracle.cells {
                    let valid = |root: &GrassRoot| {
                        partial.surface_height_at(root.xz[0], root.xz[1]).is_some()
                    };
                    if let Some(parent) = grass.medium.cells.get(&cell)
                        && !parent.is_empty()
                        && parent.iter().all(valid)
                        && roots.iter().any(valid)
                        && roots.iter().any(|r| !valid(r))
                    {
                        fixture = Some((anchor, cell));
                        break 'find;
                    }
                }
            }
        }
        let fixture = fixture.expect("actual partial edge with prepared parent");
        eprintln!("medium partial fixture {fixture:?}");
        partial.surface_revision = clipmap.surface_revision().wrapping_add(1);
        grass.update_with_medium(camera, origin, &partial, None, true);
        let mut partial_cells = 0;
        let mut parent_ready = 0;
        let mut empty_cells = 0;
        for (&cell, roots) in &grass.cells {
            let valid = roots
                .iter()
                .filter(|r| partial.surface_height_at(r.xz[0], r.xz[1]).is_some())
                .count();
            if roots.is_empty() {
                empty_cells += 1;
                assert!(grass.projected_cells.contains_key(&cell));
            } else if valid > 0 && valid < roots.len() {
                partial_cells += 1;
                assert!(!grass.projected_cells.contains_key(&cell));
                let mut probes = 0;
                if let Some(parent) = grass.medium.cells.get(&cell)
                    && let Some(rows) = project_grass_cell(parent, &partial, origin, &mut probes)
                    && !rows.is_empty()
                {
                    parent_ready += 1;
                    assert!(rows.iter().all(|r| grass.medium_rows().contains(r)));
                }
            }
        }
        eprintln!(
            "medium actual partial cells={partial_cells} ready parent={parent_ready} empty={empty_cells} near={:?} medium={:?}",
            grass.receipt(),
            grass.medium_receipt()
        );
        assert!(partial_cells > 0 && parent_ready > 0 && empty_cells > 0);
        check(&grass, &partial, origin);
        // Real terrain revision changes projection without changing canonical
        // accepted identities; invalidation releases both logical caches.
        grass.update_with_medium(camera, origin, &clipmap, None, false);
        assert_eq!(grass.rows(), grass.owned_near_rows());
        grass.invalidate();
        assert!(grass.rows().is_empty() && grass.medium_rows().is_empty());
        grass.update_with_medium([4000., 4000.], origin, &clipmap, None, false);
        assert_eq!(grass.medium_receipt().filled_cells, 8);
        grass.update_with_medium([f64::NAN, 0.], origin, &clipmap, None, false);
        assert!(grass.cells.is_empty() && grass.medium.cells.is_empty());
        Ok(())
    }
    #[test]
    fn prop_streamer_stays_bounded_and_skips_sanctuary() {
        let mut s = CellPropStreamer::new();
        s.update(0.0, 0.0, None);
        assert!(s.active_cell_count() <= MAX_ACTIVE_CELLS as u32);
        assert!(s.props().len() <= MAX_STREAMED_PROPS);
        for p in s.props() {
            assert!(
                p.world_pos.x.abs() >= CELL_SIZE_M || p.world_pos.z.abs() >= CELL_SIZE_M,
                "prop spawned inside sanctuary core: {:?}",
                p.world_pos
            );
        }
    }
}
