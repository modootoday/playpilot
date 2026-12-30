//! Swappable 3D navigation mesh, SSFA funnel pathfinding, and crowd steering
//! for the PlayPilot engine.

#![cfg_attr(not(feature = "c-abi-plugin"), forbid(unsafe_code))]

pub mod abi;
pub mod crowd;
pub mod mesh;
pub mod path;

pub use abi::{
    NAV_C_ABI_VERSION, NavAgentParams, NavBackendKind, NavCAbiVTable, NavDestroyFn,
    NavPluginInstance, NavPolyDesc, NavStatus,
};
pub use crowd::{AgentHandle, NavAgent, NavCrowd};
pub use mesh::{NavBuildConfig, NavMesh3D, NavPoly3D, NavPortal, build_navmesh_from_triangles};
pub use path::NavBackend;

#[cfg(all(
    feature = "c-abi-plugin",
    any(windows, unix),
    not(target_arch = "wasm32")
))]
pub mod plugin;
#[cfg(all(
    feature = "c-abi-plugin",
    any(windows, unix),
    not(target_arch = "wasm32")
))]
pub use plugin::{CAbiNavPlugin, NAV_PLUGIN_CREATE_SYMBOL};
