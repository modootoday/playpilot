//! Swappable 3D navigation mesh, SSFA funnel pathfinding, and crowd steering
//! for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod abi;
pub mod crowd;
pub mod mesh;
pub mod path;

pub use abi::{
    NAV_C_ABI_VERSION, NavAgentParams, NavBackendKind, NavCAbiVTable, NavPolyDesc, NavStatus,
};
pub use crowd::{AgentHandle, NavAgent, NavCrowd};
pub use mesh::{NavBuildConfig, NavMesh3D, NavPoly3D, NavPortal, build_navmesh_from_triangles};
pub use path::NavBackend;
