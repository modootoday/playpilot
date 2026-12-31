//! Seoul-scale dark-fantasy open world ("The Ashen Reach" — `603.98 km^2`)
//! featuring zero-allocation `O(1)` analytical terrain evaluation, 9-ring
//! camera-snapped concentric Geo-Clipmap generation, `f64` floating-origin
//! shifting, bounded `7x7` cell prop streaming, macro-sightline megastructures,
//! Sites of Grace fast-travel catalog, and deterministic World Tour smoke testing.

use core::f64::consts::TAU;

use pp_base::{DVec3, Vec3};
use pp_render::{MeshData, PbrVertex};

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
#[cfg(target_arch = "wasm32")]
pub const CLIPMAP_MAX_REBUILDS_PER_FRAME: usize = 1;
/// Maximum dirty rings rebuilt per normal frame (amortized; full rebuild on warp/init).
#[cfg(not(target_arch = "wasm32"))]
pub const CLIPMAP_MAX_REBUILDS_PER_FRAME: usize = 2;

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
        let estuary = smootherstep_f64(-2_000.0, -9_500.0, wx) * 280.0;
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

    /// Evaluates a smooth domain-warped 7-biome partition-of-unity weight vector
    /// (`w_i in [0, 1]`, `sum(w_i) == 1.0`) driving both geomorphology and PBR palettes.
    pub fn sample_biome_weights(wx: f64, wz: f64) -> [f64; RegionId::COUNT] {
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
            + smootherstep_f64(-1_200.0, -5_600.0, qz) * 0.85;
        // 2. The Sunken Isle along the central river corridor.
        let rz = Self::river_center_z(wx);
        let rw = Self::river_half_width(wx) + 860.0;
        let river_band = (-((wz - rz) / rw).powi(2)).exp();
        let river_mid = 1.0 - smootherstep_f64(3_800.0, 7_600.0, wx.abs());
        let s_sunken = river_band * river_mid * 1.25;
        // 3. Verdant Canopy Spire eastern highlands.
        let s_canopy = gauss(qx - 7_600.0, qz + 1_600.0, 4_400.0, 4_600.0) * 1.35;
        // 4. Mire of Weeping Bells western flooded estuary.
        let s_mire = gauss(qx + 8_400.0, qz - 700.0, 4_200.0, 4_800.0) * 1.35;
        // 5. Cindersteppe Citadel southeastern basalt terraces.
        let s_cinder = gauss(qx - 6_600.0, qz - 6_500.0, 4_400.0, 4_200.0) * 1.35;
        // 6. Duskcrag Caldera southern volcanic massif.
        let s_dusk = gauss(qx + 2_200.0, qz - 8_400.0, 4_800.0, 4_000.0) * 1.35;

        let raw = [
            s_sanctuary + 0.04,
            s_crown + 0.02,
            s_sunken + 0.02,
            s_canopy + 0.02,
            s_mire + 0.02,
            s_cinder + 0.02,
            s_dusk + 0.02,
        ];
        // Mild sharpening keeps biomes distinct while remaining C2-smooth everywhere.
        let mut shaped = [0.0_f64; RegionId::COUNT];
        let mut sum = 0.0_f64;
        for (slot, &v) in shaped.iter_mut().zip(raw.iter()) {
            let s = v * v;
            *slot = s;
            sum += s;
        }
        if sum > 1e-12 {
            for slot in &mut shaped {
                *slot /= sum;
            }
        } else {
            shaped[0] = 1.0;
        }
        shaped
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

    /// Three meandering tributary gorges connecting highlands smoothly into the main river.
    fn sample_tributary_carve(wx: f64, wz: f64) -> f64 {
        const G1: [[f64; 2]; 5] = [
            [-1_100.0, -6_200.0],
            [-650.0, -4_100.0],
            [520.0, -1_900.0],
            [820.0, 250.0],
            [650.0, 1_558.29],
        ];
        const G2: [[f64; 2]; 4] = [
            [7_000.0, -3_200.0],
            [5_900.0, -1_200.0],
            [4_950.0, 900.0],
            [4_400.0, 1_750.0],
        ];
        const G3: [[f64; 2]; 4] = [
            [-2_600.0, 7_400.0],
            [-2_050.0, 5_600.0],
            [-1_600.0, 3_900.0],
            [-1_400.0, 2_050.0],
        ];
        const MAX_R: f64 = 560.0;
        const MAX_R_SQ: f64 = MAX_R * MAX_R;
        let g1_pts = [
            G1[0],
            G1[1],
            G1[2],
            G1[3],
            [650.0, Self::river_center_z(650.0)],
        ];
        let g2_pts = [
            G2[0],
            G2[1],
            G2[2],
            [4_400.0, Self::river_center_z(4_400.0)],
        ];
        let g3_pts = [
            G3[0],
            G3[1],
            G3[2],
            [-1_400.0, Self::river_center_z(-1_400.0)],
        ];
        let d2 = dist_sq_to_polyline_aabb(
            wx,
            wz,
            &g1_pts,
            [-1_100.0, 820.0, -6_200.0, 2_800.0],
            MAX_R_SQ,
        )
        .min(dist_sq_to_polyline_aabb(
            wx,
            wz,
            &g2_pts,
            [4_400.0, 7_000.0, -3_200.0, 2_800.0],
            MAX_R_SQ,
        ))
        .min(dist_sq_to_polyline_aabb(
            wx,
            wz,
            &g3_pts,
            [-2_600.0, -1_400.0, 1_200.0, 7_400.0],
            MAX_R_SQ,
        ));
        if d2 >= MAX_R_SQ {
            return 0.0;
        }
        (1.0 - smootherstep_f64(110.0, MAX_R, d2.sqrt())) * 68.0
    }

    /// Continuous roadbed weight in `[0.0, 1.0]` along the continental stone-causeway
    /// spline network connecting all nine Sites of Grace and the three Great Rift Viaducts.
    pub fn sample_road_factor(wx: f64, wz: f64) -> f64 {
        if wx.hypot(wz) < SANCTUARY_CORE_RADIUS_M {
            return 0.0;
        }
        const MAX_R: f64 = 56.0;
        const MAX_R_SQ: f64 = MAX_R * MAX_R;
        type RoadChain = (&'static [[f64; 2]], [f64; 4]);
        const ROADS: [RoadChain; 6] = [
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
        let mut best_d2 = f64::INFINITY;
        for &(chain, aabb) in &ROADS {
            let d2 = dist_sq_to_polyline_aabb(wx, wz, chain, aabb, MAX_R_SQ);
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
            1.0 - smootherstep_f64(18.0, MAX_R, best_d2.sqrt())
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
        let crown_spire = (1.0 - smootherstep_f64(0.0, 2_400.0, (wx + 800.0).hypot(wz + 7_800.0)))
            .powf(1.85)
            * 290.0;
        let crown_env = (1.0 - smootherstep_f64(0.15, 1.15, d_crown)).powi(2);
        let h_crown =
            95.0 + macro_hills * 0.9 + ridge * 390.0 + crown_env * 160.0 + crown_spire + fine_crag;

        let h_sunken = 14.0 + macro_hills * 0.38 + medium_detail * 0.45 + fine_crag * 0.5;

        let d_tree = (wx - 7_800.0).hypot(wz + 2_100.0);
        let tree_knoll = (1.0 - smootherstep_f64(220.0, 2_400.0, d_tree)) * 165.0;
        let h_canopy = 68.0 + macro_hills * 0.72 + medium_detail * 0.65 + tree_knoll + fine_crag;

        let h_mire = 4.5 + (macro_hills * 0.22) + medium_detail * 0.35 + fine_crag * 0.25;

        let raw_cinder = 88.0 + macro_hills * 0.75 + ridge * 135.0;
        let h_cinder =
            smooth_terrace_f64(raw_cinder, 42.0, 0.45) + medium_detail * 0.42 + fine_crag;

        // Duskcrag volcanic caldera ring peaking around ~620 m with gentle central bowl.
        let d_cald = (wx + 2_200.0).hypot(wz - 8_600.0);
        let rim_ring = (-((d_cald - 1_350.0) / 1_150.0).powi(2)).exp() * 240.0;
        let bowl_dip = (1.0 - smootherstep_f64(200.0, 1_100.0, d_cald)) * 95.0;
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
        let mut h = smin_f64(h_base, (h_base - trib_carve).max(-12.0), 38.0);

        // Raise a gentle natural plateau around the starting Ashen Gate sanctuary `(0, 0)`.
        let d_origin = wx.hypot(wz);
        let origin_plateau = 1.0 - smootherstep_f64(140.0, 780.0, d_origin);
        h = lerp_f64(h, 10.5 + fine_crag * 0.30, origin_plateau * 0.90);

        // Smooth continental rim elevation framing the outer world boundary (`11.1..12.3 km`).
        let edge_dist = wx.abs().max(wz.abs());
        let rim = smootherstep_f64(11_100.0, 12_288.0, edge_dist);
        h += rim * (85.0 + ridge * 110.0);

        // Carve the meandering Ashen Rift River trench down to -24 m bed with C2 banks.
        let river_z = Self::river_center_z(wx);
        let half_w = Self::river_half_width(wx);
        let d_river = (wz - river_z).abs();
        if d_river < half_w + 680.0 {
            let bank_t = smootherstep_f64(half_w * 0.52, half_w + 680.0, d_river);
            let bed_h = -24.0 + (fbm_2d(wx * 0.004, wz * 0.004, 2) - 0.5) * 2.4;
            h = lerp_f64(bed_h, h, bank_t);
        }

        // Raise Sunken Isle of Cinders organically out of the river via smooth-max.
        let d_isle = ((wx + 3_200.0) / 920.0).hypot((wz - 2_150.0) / 460.0);
        if d_isle < 1.45 {
            let isle_t = 1.0 - smootherstep_f64(0.28, 1.35, d_isle);
            let isle_target = 15.0 + medium_detail * 0.28;
            h = smax_f64(h, lerp_f64(-24.0, isle_target, isle_t), 6.0);
        }

        // Soft upper bound via smooth-min avoids artificial flat plateau clipping on peaks.
        (smin_f64(h.max(-25.5), 915.0, 48.0), w, road_f)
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
                let t = smootherstep_f64(SANCTUARY_CORE_RADIUS_M, SANCTUARY_BLEND_RADIUS_M, d);
                let local_h = f64::from(local_fn(
                    wx.clamp(-127.0, 127.0) as f32,
                    wz.clamp(-127.0, 127.0) as f32,
                ));
                return (lerp_f64(local_h, continental, t), w, road_f);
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
        let wet_t = 1.0 - smootherstep_f64(RIVER_WATER_LEVEL_M - 1.5, RIVER_WATER_LEVEL_M + 9.0, h);
        let rock_t = smootherstep_f64(0.13, 0.44, f64::from(slope));
        let snow_t = smootherstep_f64(280.0, 470.0, h)
            * (1.0 - smootherstep_f64(0.32, 0.62, f64::from(slope)));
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

// ---------------------------------------------------------------------------
// Floating-Origin Coordinate Helpers (`f64` canonical -> `f32` render space)
// ---------------------------------------------------------------------------

/// Snaps canonical `f64` world position to the `512 m` floating-origin grid.
#[inline]
pub fn snap_render_origin(world_pos: DVec3) -> DVec3 {
    DVec3::new(
        (world_pos.x / RENDER_ORIGIN_SNAP_M).round() * RENDER_ORIGIN_SNAP_M,
        0.0,
        (world_pos.z / RENDER_ORIGIN_SNAP_M).round() * RENDER_ORIGIN_SNAP_M,
    )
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

/// Tracks the snapped `f64` anchors of all 9 nested Geo-Clipmap terrain rings.
#[derive(Debug, Clone)]
pub struct ConcentricClipmapState {
    anchors_xz: [[f64; 2]; CLIPMAP_RING_COUNT],
    initialized: bool,
    pending_mask: u16,
    last_tri_counts: [u32; CLIPMAP_RING_COUNT],
}

impl Default for ConcentricClipmapState {
    fn default() -> Self {
        Self::new()
    }
}

impl ConcentricClipmapState {
    /// Creates an uninitialized clipmap state ready for its first full ring build.
    pub const fn new() -> Self {
        Self {
            anchors_xz: [[0.0; 2]; CLIPMAP_RING_COUNT],
            initialized: false,
            pending_mask: 0,
            last_tri_counts: [0; CLIPMAP_RING_COUNT],
        }
    }

    /// Cell spacing in meters of clipmap ring `ring_idx` (`2, 4, 8, ..., 512 m`).
    #[inline]
    pub const fn ring_step(ring_idx: usize) -> f64 {
        CLIPMAP_BASE_STEP_M * (1_u64 << ring_idx) as f64
    }

    /// Computes the quantized anchor coordinate for `ring_idx` so vertices never swim.
    #[inline]
    pub fn snapped_anchor(ring_idx: usize, cam_xz: [f64; 2]) -> [f64; 2] {
        let snap = Self::ring_step(ring_idx) * 2.0;
        [
            (cam_xz[0] / snap).round() * snap,
            (cam_xz[1] / snap).round() * snap,
        ]
    }

    /// Returns the current world-space `(X, Z)` anchor of `ring_idx`.
    #[inline]
    pub fn anchor(&self, ring_idx: usize) -> [f64; 2] {
        self.anchors_xz.get(ring_idx).copied().unwrap_or([0.0, 0.0])
    }

    /// Total triangles across all 9 active clipmap rings.
    pub fn total_triangles(&self) -> u32 {
        self.last_tri_counts.iter().copied().sum()
    }

    /// Records the triangle count emitted for `ring_idx`.
    pub fn set_ring_triangles(&mut self, ring_idx: usize, tris: u32) {
        if let Some(slot) = self.last_tri_counts.get_mut(ring_idx) {
            *slot = tris;
        }
    }

    /// Computes the exact integer cell offset of ring `ring_idx - 1`'s center relative
    /// to ring `ring_idx`'s anchor (`[-1..=1, -1..=1]`), ensuring zero seam gap when
    /// adjacent rings snap on staggered `2 * step_k` grids.
    #[inline]
    pub fn inner_hole_offset(&self, ring_idx: usize) -> [i32; 2] {
        if ring_idx == 0 || ring_idx >= CLIPMAP_RING_COUNT {
            return [0, 0];
        }
        let step = Self::ring_step(ring_idx);
        let prev = self.anchors_xz[ring_idx - 1];
        let curr = self.anchors_xz[ring_idx];
        [
            (((prev[0] - curr[0]) / step).round() as i32).clamp(-1, 1),
            (((prev[1] - curr[1]) / step).round() as i32).clamp(-1, 1),
        ]
    }

    /// Updates ring anchors toward `cam_xz`, returning up to `max_rebuilds` dirty rings
    /// (closest rings prioritized first). Deferred rings persist in `pending_mask` so
    /// no anchor or inner-hole alignment update is ever silently dropped.
    pub fn update_anchors(&mut self, cam_xz: [f64; 2], max_rebuilds: usize) -> Vec<usize> {
        if !self.initialized {
            self.initialized = true;
            self.pending_mask = 0;
            for (ring_idx, slot) in self.anchors_xz.iter_mut().enumerate() {
                *slot = Self::snapped_anchor(ring_idx, cam_xz);
            }
            return (0..CLIPMAP_RING_COUNT).collect();
        }
        let budget = max_rebuilds.max(1);
        for (ring_idx, &curr) in self.anchors_xz.iter().enumerate() {
            let next = Self::snapped_anchor(ring_idx, cam_xz);
            let moved = (next[0] - curr[0]).abs() > 1e-3 || (next[1] - curr[1]).abs() > 1e-3;
            if moved {
                self.pending_mask |= 1_u16 << ring_idx;
            }
        }
        let mut dirty = Vec::with_capacity(budget);
        for ring_idx in 0..CLIPMAP_RING_COUNT {
            if dirty.len() >= budget {
                break;
            }
            let bit = 1_u16 << ring_idx;
            if (self.pending_mask & bit) != 0 {
                let next = Self::snapped_anchor(ring_idx, cam_xz);
                let prev = self.anchors_xz[ring_idx];
                let shifted = (next[0] - prev[0]).abs() > 1e-3 || (next[1] - prev[1]).abs() > 1e-3;
                self.anchors_xz[ring_idx] = next;
                self.pending_mask &= !bit;
                if shifted && ring_idx + 1 < CLIPMAP_RING_COUNT {
                    self.pending_mask |= 1_u16 << (ring_idx + 1);
                }
                dirty.push(ring_idx);
            }
        }
        dirty
    }

    /// Forces all 9 rings to snap to `cam_xz` immediately (used after fast-travel warps).
    pub fn force_rebuild_all(&mut self, cam_xz: [f64; 2]) -> Vec<usize> {
        self.initialized = true;
        self.pending_mask = 0;
        for (ring_idx, slot) in self.anchors_xz.iter_mut().enumerate() {
            *slot = Self::snapped_anchor(ring_idx, cam_xz);
        }
        (0..CLIPMAP_RING_COUNT).collect()
    }
}

/// Evaluates the exact rendered Ring-0 triangle-plane height at `(wx, wz)` using
/// PlayPilot's canonical quad diagonal `(i00, i01, i11)` / `(i00, i11, i10)` (`step = 2 m`).
pub fn sample_clipmap_ring0_triangle_y(
    wx: f64,
    wz: f64,
    anchor0: [f64; 2],
    sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>,
) -> f64 {
    let step = CLIPMAP_BASE_STEP_M;
    let fx = (wx - anchor0[0]) / step;
    let fz = (wz - anchor0[1]) / step;
    let ix = fx.floor();
    let iz = fz.floor();
    let tx = (fx - ix).clamp(0.0, 1.0);
    let tz = (fz - iz).clamp(0.0, 1.0);
    let x0 = anchor0[0] + ix * step;
    let z0 = anchor0[1] + iz * step;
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

/// Builds one camera-snapped Geo-Clipmap ring mesh in ring-local `f32` coordinates
/// relative to `anchor_xz`, centering its inner `24 x 24` hole at `inner_hole_offset`
/// and morphing its outer `4`-cell perimeter onto ring `k + 1`'s exact coarse edges.
pub fn build_clipmap_ring_mesh(
    ring_idx: usize,
    anchor_xz: [f64; 2],
    inner_hole_offset: [i32; 2],
    sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>,
) -> MeshData {
    let n = CLIPMAP_GRID_N;
    let half_n = (n / 2) as i32; // 24
    let step = ConcentricClipmapState::ring_step(ring_idx);
    let inner_hole_half = 12_i32; // exact match to ring k-1's outer boundary (±24 * step/2)
    let skirt_drop = if ring_idx + 1 < CLIPMAP_RING_COUNT {
        (step * 0.12).max(1.2) as f32
    } else {
        (step * 0.75).max(2.0) as f32
    };

    let stride = (n + 1) as usize;
    let p_stride = (n + 3) as usize; // 51x51 padded height cache for zero-resample normals
    let [ox, oz] = inner_hole_offset;
    let mut heights = vec![0.0_f64; p_stride * p_stride];
    let mut metas = vec![([0.0_f64; RegionId::COUNT], 0.0_f64); stride * stride];

    // Pass 1: Evaluate each grid height once across the padded `(N+3) x (N+3)` cache.
    for pz in 0..p_stride {
        let iz = pz as i32 - 1 - half_n;
        let wz = anchor_xz[1] + f64::from(iz) * step;
        let in_z = pz >= 1 && pz <= n as usize + 1;
        for px in 0..p_stride {
            let ix = px as i32 - 1 - half_n;
            // Skip strictly interior hole samples never touched by active quads or normals.
            if ring_idx > 0 && ix > ox - 10 && ix < ox + 10 && iz > oz - 10 && iz < oz + 10 {
                continue;
            }
            let wx = anchor_xz[0] + f64::from(ix) * step;
            let in_x = px >= 1 && px <= n as usize + 1;
            if in_x && in_z {
                let (h, w, road_f) =
                    SeoulScaleWorldField::sample_height_and_meta(wx, wz, sanctuary_fn);
                heights[pz * p_stride + px] = h;
                metas[(pz - 1) * stride + (px - 1)] = (w, road_f);
            } else {
                heights[pz * p_stride + px] =
                    SeoulScaleWorldField::sample_height(wx, wz, sanctuary_fn);
            }
        }
    }

    let mut vertices = Vec::with_capacity(stride * stride + (n as usize) * 8);
    let mut indices = Vec::with_capacity((n as usize) * (n as usize) * 6);
    let span_world = WORLD_SPAN_M as f32;
    let two_step = (2.0 * step) as f32;
    let morph_outer = ring_idx + 1 < CLIPMAP_RING_COUNT;

    for vz in 0..stride {
        let iz = vz as i32 - half_n;
        let lz = (f64::from(iz) * step) as f32;
        let wz = anchor_xz[1] + f64::from(iz) * step;
        let v_uv = ((wz + WORLD_HALF_SPAN_M) as f32 / span_world).clamp(0.0, 1.0);
        for vx in 0..stride {
            let ix = vx as i32 - half_n;
            let lx = (f64::from(ix) * step) as f32;
            let wx = anchor_xz[0] + f64::from(ix) * step;
            let u_uv = ((wx + WORLD_HALF_SPAN_M) as f32 / span_world).clamp(0.0, 1.0);

            if ring_idx > 0 && ix > ox - 10 && ix < ox + 10 && iz > oz - 10 && iz < oz + 10 {
                vertices.push(PbrVertex::new(
                    [lx, 0.0, lz],
                    [0.0, 1.0, 0.0],
                    [0.1, 0.1, 0.1, 1.0],
                    [u_uv, v_uv, 0.9, 0.02],
                    [0.0, 0.0, 0.0],
                    1.0,
                ));
                continue;
            }

            let h = heights[(vz + 1) * p_stride + (vx + 1)];
            let hl = heights[(vz + 1) * p_stride + vx];
            let hr = heights[(vz + 1) * p_stride + vx + 2];
            let hd = heights[vz * p_stride + vx + 1];
            let hu = heights[(vz + 2) * p_stride + vx + 1];
            let raw_n = Vec3::new((hl - hr) as f32, two_step, (hd - hu) as f32);
            let normal = if raw_n.length_squared() > 1e-8 && raw_n.is_finite() {
                raw_n.normalize()
            } else {
                Vec3::Y
            };
            let avg_nb = 0.25 * (hl + hr + hd + hu);
            let (w, road_f) = metas[vz * stride + vx];
            let sample =
                SeoulScaleWorldField::shade_surface_from_meta(wx, wz, h, normal, avg_nb, w, road_f);
            vertices.push(PbrVertex::new(
                [lx, sample.height as f32, lz],
                sample.normal.to_array(),
                [
                    sample.albedo[0].clamp(0.01, 1.0),
                    sample.albedo[1].clamp(0.01, 1.0),
                    sample.albedo[2].clamp(0.01, 1.0),
                    1.0,
                ],
                [u_uv, v_uv, sample.roughness, 0.02],
                [0.0, 0.0, 0.0],
                sample.ao,
            ));
        }
    }

    // Pass 2: Zero-resample CDLOD outer perimeter morph using cached even-even neighbors.
    if morph_outer {
        for vz in 0..stride {
            let iz = vz as i32 - half_n;
            let odd_z = (iz & 1) != 0;
            for vx in 0..stride {
                let ix = vx as i32 - half_n;
                let edge_dist = ix.abs().max(iz.abs());
                if edge_dist <= 20 {
                    continue;
                }
                let odd_x = (ix & 1) != 0;
                if !odd_x && !odd_z {
                    continue;
                }
                let (ia, ib) = if odd_x && odd_z {
                    ((vz - 1) * stride + (vx - 1), (vz + 1) * stride + (vx + 1))
                } else if odd_x {
                    (vz * stride + (vx - 1), vz * stride + (vx + 1))
                } else {
                    ((vz - 1) * stride + vx, (vz + 1) * stride + vx)
                };
                let morph = smootherstep_f64(20.0, 24.0, f64::from(edge_dist)) as f32;
                let va = vertices[ia];
                let vb = vertices[ib];
                let v = &mut vertices[vz * stride + vx];
                let ty = 0.5 * (va.pos[1] + vb.pos[1]);
                v.pos[1] += (ty - v.pos[1]) * morph;
                let tn = (Vec3::from_array(va.normal) + Vec3::from_array(vb.normal))
                    .normalize_or(Vec3::Y);
                let mn = Vec3::from_array(v.normal)
                    .lerp(tn, morph)
                    .normalize_or(Vec3::Y);
                v.normal = mn.to_array();
                for ((slot, &ac), &bc) in v
                    .color
                    .iter_mut()
                    .take(3)
                    .zip(va.color.iter())
                    .zip(vb.color.iter())
                {
                    let tc = 0.5 * (ac + bc);
                    *slot += (tc - *slot) * morph;
                }
            }
        }
    }

    let stride_u = n + 1;
    let [ox, oz] = inner_hole_offset;
    for cz in 0..n {
        let iz = cz as i32 - half_n;
        for cx in 0..n {
            let ix = cx as i32 - half_n;
            if ring_idx > 0
                && ix >= ox - inner_hole_half
                && ix < ox + inner_hole_half
                && iz >= oz - inner_hole_half
                && iz < oz + inner_hole_half
            {
                continue;
            }
            let i00 = cz * stride_u + cx;
            let i10 = i00 + 1;
            let i01 = i00 + stride_u;
            let i11 = i01 + 1;
            indices.extend_from_slice(&[i00, i01, i11, i00, i11, i10]);
        }
    }

    // Add outer perimeter downward skirts so silhouette edges never expose sky cracks.
    let mut push_skirt_edge = |a_idx: u32, b_idx: u32, flip: bool| {
        let va = vertices[a_idx as usize];
        let vb = vertices[b_idx as usize];
        let mut da = va;
        let mut db = vb;
        da.pos[1] -= skirt_drop;
        db.pos[1] -= skirt_drop;
        let base = vertices.len() as u32;
        vertices.push(da);
        vertices.push(db);
        if flip {
            indices.extend_from_slice(&[a_idx, base, base + 1, a_idx, base + 1, b_idx]);
        } else {
            indices.extend_from_slice(&[a_idx, b_idx, base + 1, a_idx, base + 1, base]);
        }
    };
    for k in 0..n {
        push_skirt_edge(k, k + 1, false); // north edge (-Z outward)
        push_skirt_edge(n * stride_u + k, n * stride_u + k + 1, true); // south edge (+Z outward)
        push_skirt_edge(k * stride_u, (k + 1) * stride_u, true); // west edge (-X outward)
        push_skirt_edge(k * stride_u + n, (k + 1) * stride_u + n, false); // east edge (+X outward)
    }

    MeshData { vertices, indices }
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

/// Deterministic cell-hashed prop streamer holding at most `49` cells and `220` props.
#[derive(Debug, Clone)]
pub struct CellPropStreamer {
    center_cell: Option<[i32; 2]>,
    active_cells: u32,
    props: Vec<StreamedProp>,
}

impl Default for CellPropStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl CellPropStreamer {
    /// Creates an empty streamer ready to materialize cells around the player.
    pub fn new() -> Self {
        Self {
            center_cell: None,
            active_cells: 0,
            props: Vec::with_capacity(MAX_STREAMED_PROPS),
        }
    }

    /// Converts canonical `(wx, wz)` to logical cell coordinates `(cx, cz)`.
    #[inline]
    pub fn world_to_cell(wx: f64, wz: f64) -> [i32; 2] {
        let half_dim = CELL_GRID_DIM / 2;
        [
            (wx / CELL_SIZE_M).floor() as i32 + half_dim,
            (wz / CELL_SIZE_M).floor() as i32 + half_dim,
        ]
    }

    /// Number of currently materialized streaming cells (`<= 49`).
    #[inline]
    pub fn active_cell_count(&self) -> u32 {
        self.active_cells
    }

    /// Slice of currently materialized biome props (`<= 220`).
    #[inline]
    pub fn props(&self) -> &[StreamedProp] {
        &self.props
    }

    /// Rebuilds the active `7 x 7` window ONLY when the player crosses a `128 m` cell boundary.
    pub fn update(&mut self, wx: f64, wz: f64, sanctuary_fn: Option<&dyn Fn(f32, f32) -> f32>) {
        let cell = Self::world_to_cell(wx, wz);
        if self.center_cell == Some(cell) {
            return;
        }
        self.center_cell = Some(cell);
        self.props.clear();
        self.active_cells = 0;

        let half_dim = CELL_GRID_DIM / 2;
        let r = STREAM_WINDOW_RADIUS_CELLS;
        for dz in -r..=r {
            for dx in -r..=r {
                let cx = cell[0] + dx;
                let cz = cell[1] + dz;
                if cx < 0 || cz < 0 || cx >= CELL_GRID_DIM || cz >= CELL_GRID_DIM {
                    continue;
                }
                self.active_cells += 1;

                // Leave the handcrafted `(0, 0)` sanctuary clear of procedural clutter.
                let rel_x = cx - half_dim;
                let rel_z = cz - half_dim;
                if rel_x.abs() <= 1 && rel_z.abs() <= 1 {
                    continue;
                }

                let mut seed = splitmix64(
                    ((cx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                        ^ ((cz as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
                        ^ 0xA54E_6A7E_2026,
                );
                let count = 2 + (seed % 4) as usize;
                for _ in 0..count {
                    if self.props.len() >= MAX_STREAMED_PROPS {
                        return;
                    }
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
                    self.props.push(StreamedProp {
                        kind,
                        world_pos: DVec3::new(px, py, pz),
                        yaw_rad: fyaw as f32,
                        scale,
                        tint,
                    });
                }
            }
        }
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

/// Runs a deterministic headless tour visiting all 9 Sites of Grace, all 7 regions,
/// and 200 spline checkpoints across the `603.98 km^2` continent.
pub fn run_world_tour_smoke() -> WorldTourSmokeReport {
    let mut regions_seen = [false; RegionId::COUNT];
    let mut clipmap = ConcentricClipmapState::new();
    let mut streamer = CellPropStreamer::new();
    let mut max_active_cells = 0_u32;
    let mut max_streamed_props = 0_usize;
    let mut max_origin_err_m = 0.0_f64;
    let mut elev_min_m = f64::INFINITY;
    let mut elev_max_m = f64::NEG_INFINITY;
    let mut tour_distance_m = 0.0_f64;
    let mut prev_pos: Option<DVec3> = None;
    let mut digest = 0xCBF2_9CE4_8422_2325_u64;

    let mut visit = |wx: f64,
                     wz: f64,
                     clipmap: &mut ConcentricClipmapState,
                     streamer: &mut CellPropStreamer| {
        let h = SeoulScaleWorldField::sample_height(wx, wz, None);
        if h.is_finite() {
            elev_min_m = elev_min_m.min(h);
            elev_max_m = elev_max_m.max(h);
        }
        let region = SeoulScaleWorldField::region_at(wx, wz);
        regions_seen[region.index()] = true;

        let pos = DVec3::new(wx, h, wz);
        let origin = snap_render_origin(pos);
        let err = (pos.x - origin.x).hypot(pos.z - origin.z);
        if err.is_finite() {
            max_origin_err_m = max_origin_err_m.max(err);
        }
        if let Some(p) = prev_pos {
            tour_distance_m += p.distance(pos);
        }
        prev_pos = Some(pos);

        let _ = clipmap.update_anchors([wx, wz], CLIPMAP_MAX_REBUILDS_PER_FRAME);
        streamer.update(wx, wz, None);
        max_active_cells = max_active_cells.max(streamer.active_cell_count());
        max_streamed_props = max_streamed_props.max(streamer.props().len());

        let q = (h * 100.0).round() as i64 as u64;
        digest ^= q;
        digest = digest.wrapping_mul(0x1000_0000_01B3);
        digest ^= region.index() as u64;
        digest = digest.wrapping_mul(0x1000_0000_01B3);
    };

    // Visit every Site of Grace waypoint.
    for wp in &GRACE_WAYPOINTS {
        visit(wp.xz[0], wp.xz[1], &mut clipmap, &mut streamer);
    }

    // Also traverse the full closed-loop aerial Auto-Tour spline.
    for step in 0..=200 {
        let t = step as f64 / 200.0;
        let (eye, _) = sample_auto_tour_spline(t);
        visit(eye.x, eye.z, &mut clipmap, &mut streamer);
    }

    // Sample peak and riverbed extremes explicitly.
    for &(wx, wz) in &[(-800.0, -7_800.0), (220.0, 2_450.0), (-2_200.0, 8_600.0)] {
        let h = SeoulScaleWorldField::sample_height(wx, wz, None);
        elev_min_m = elev_min_m.min(h);
        elev_max_m = elev_max_m.max(h);
    }

    // Compute exact clipmap ring triangle count once (constant across the whole continent).
    let mut clipmap_tris = 0_u32;
    for ring_idx in 0..CLIPMAP_RING_COUNT {
        let mesh = build_clipmap_ring_mesh(ring_idx, [0.0, 0.0], [0, 0], None);
        clipmap_tris = clipmap_tris.saturating_add((mesh.indices.len() / 3) as u32);
    }

    WorldTourSmokeReport {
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
    }
}

// ---------------------------------------------------------------------------
// Pure Deterministic Hash Noise & Math Helpers
// ---------------------------------------------------------------------------

#[inline]
const fn splitmix64(mut x: u64) -> u64 {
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
    lerp_f64(lerp_f64(n00, n10, ux), lerp_f64(n01, n11, ux), uz)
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
fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
fn smootherstep_f64(e0: f64, e1: f64, x: f64) -> f64 {
    let denom = e1 - e0;
    let t = if denom.abs() > 1e-9 {
        ((x - e0) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn smin_f64(a: f64, b: f64, k: f64) -> f64 {
    let h = (0.5 + 0.5 * (b - a) / k.max(1e-6)).clamp(0.0, 1.0);
    lerp_f64(b, a, h) - k * h * (1.0 - h)
}

#[inline]
fn smax_f64(a: f64, b: f64, k: f64) -> f64 {
    -smin_f64(-a, -b, k)
}

#[inline]
fn smooth_terrace_f64(h: f64, step: f64, sharpness: f64) -> f64 {
    let s = step.max(1.0);
    let q = h / s;
    let f = q.fract();
    let base = q - f;
    let smoothed = if f >= 0.0 {
        lerp_f64(f, f * f * (3.0 - 2.0 * f), sharpness.clamp(0.0, 1.0))
    } else {
        let p = f + 1.0;
        lerp_f64(p, p * p * (3.0 - 2.0 * p), sharpness.clamp(0.0, 1.0)) - 1.0
    };
    (base + smoothed) * s
}

#[inline]
fn dist_sq_to_polyline_aabb(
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
    fn world_tour_smoke_is_deterministic_and_within_invariants() {
        let a = run_world_tour_smoke();
        let b = run_world_tour_smoke();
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
    fn clipmap_ring_meshes_are_finite_and_ccw() {
        let mut clipmap = ConcentricClipmapState::new();
        let _ = clipmap.force_rebuild_all([3_421.0, -5_189.0]);
        for ring_idx in 0..CLIPMAP_RING_COUNT {
            let anchor = clipmap.anchor(ring_idx);
            let hole = clipmap.inner_hole_offset(ring_idx);
            let mesh = build_clipmap_ring_mesh(ring_idx, anchor, hole, None);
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
        assert!(
            max_delta < 0.08,
            "detected sharp biome color jump: max_delta={max_delta}"
        );
    }

    #[test]
    fn clipmap_ring_boundaries_match_coarser_ring_without_cracks() {
        let mut clipmap = ConcentricClipmapState::new();
        let _ = clipmap.force_rebuild_all([1_237.0, -3_491.0]);
        for k in 0..CLIPMAP_RING_COUNT - 1 {
            let step = ConcentricClipmapState::ring_step(k);
            let a_fine = clipmap.anchor(k);
            let fine = build_clipmap_ring_mesh(k, a_fine, clipmap.inner_hole_offset(k), None);
            let step_c = ConcentricClipmapState::ring_step(k + 1);
            let a_coarse = clipmap.anchor(k + 1);
            let stride = (CLIPMAP_GRID_N + 1) as usize;
            let half = (CLIPMAP_GRID_N / 2) as i32;

            for vz in 0..=CLIPMAP_GRID_N {
                let iz = vz as i32 - half;
                for vx in 0..=CLIPMAP_GRID_N {
                    let ix = vx as i32 - half;
                    if ix.abs() != half && iz.abs() != half {
                        continue;
                    }
                    let v = fine.vertices[vz as usize * stride + vx as usize];
                    let wx = a_fine[0] + f64::from(v.pos[0]);
                    let wz = a_fine[1] + f64::from(v.pos[2]);
                    // Evaluate exact triangle-plane height on coarse ring `k + 1`.
                    let fx = (wx - a_coarse[0]) / step_c;
                    let fz = (wz - a_coarse[1]) / step_c;
                    let cix = fx.floor();
                    let ciz = fz.floor();
                    let tx = (fx - cix).clamp(0.0, 1.0);
                    let tz = (fz - ciz).clamp(0.0, 1.0);
                    let x0 = a_coarse[0] + cix * step_c;
                    let z0 = a_coarse[1] + ciz * step_c;
                    let h00 = SeoulScaleWorldField::sample_height(x0, z0, None);
                    let h10 = SeoulScaleWorldField::sample_height(x0 + step_c, z0, None);
                    let h01 = SeoulScaleWorldField::sample_height(x0, z0 + step_c, None);
                    let h11 = SeoulScaleWorldField::sample_height(x0 + step_c, z0 + step_c, None);
                    let y_coarse = if tx <= tz {
                        h00 + (h01 - h00) * tz + (h11 - h01) * tx
                    } else {
                        h00 + (h10 - h00) * tx + (h11 - h10) * tz
                    };
                    let err = (f64::from(v.pos[1]) - y_coarse).abs();
                    assert!(
                        err < 0.05,
                        "clipmap seam gap ring {k}->{}: step={step} err={err:.4} at ({wx},{wz})",
                        k + 1
                    );
                }
            }
        }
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
