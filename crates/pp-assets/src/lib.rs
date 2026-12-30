//! Asset identification, deterministic binary containers, heightfield codecs,
//! LRU memory budgeting, and priority streaming for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod baked_world;
pub mod budget;
pub mod guid;
pub mod heightfield;
pub mod material_codec;
pub mod mesh_codec;
pub mod pak;
pub mod rig_codec;
pub mod scene_bundle;
pub mod stream;
pub mod tex_codec;

pub use budget::LruBudget;
pub use guid::{AssetId, AssetKind, AssetRegistry, normalize_logical_path};
pub use heightfield::{
    HEIGHTFIELD_CHECKSUM_SIZE, HEIGHTFIELD_HEADER_SIZE, HEIGHTFIELD_MAGIC, HEIGHTFIELD_VERSION,
    HeightfieldChunk, decode_heightfield, encode_heightfield,
};
pub use material_codec::{
    AnimationAssetBinding, MaterialAlphaMode, MaterialAssetChunk, MeshAssetBinding,
    NodeWorldTransform, SceneAssetBindings, SceneAssetBindingsWithTransforms, SceneNodeBinding,
    SceneNodeInstance, decode_material, decode_scene_bindings,
    decode_scene_bindings_with_transforms, encode_material, encode_scene_bindings,
    encode_scene_bindings_with_transforms, validate_node_world_transform,
};
pub use mesh_codec::{
    MAX_MESH_INDICES, MAX_MESH_NAME_BYTES, MAX_MESH_VERTICES, MESH_CHECKSUM_SIZE, MESH_HEADER_SIZE,
    MESH_MAGIC, MESH_VERSION, MESH_VERTEX_STRIDE, MeshAssetChunk, MeshVertex, decode_mesh,
    encode_mesh,
};
pub use pak::{PAK_HEADER_SIZE, PAK_MAGIC, PAK_VERSION, PakEntry, PakReader, PakWriter};
pub use rig_codec::{
    ANIM_INTERPOLATION_VERSION, ANIM_MAGIC, ANIM_VERSION, AnimationClipChunk,
    AnimationClipWithInterpolation, JointAnimChannel, JointTrackInterpolation, MAX_ANIM_CHANNELS,
    MAX_ANIM_KEYFRAMES, MAX_RIG_NAME_BYTES, MAX_SKELETON_JOINTS, NO_PARENT_JOINT,
    RIG_CHECKSUM_SIZE, SKELETON_MAGIC, SKELETON_VERSION, SkeletonAssetChunk, SkeletonJoint,
    TrackInterpolation, decode_animation, decode_animation_with_interpolation, decode_skeleton,
    encode_animation, encode_animation_with_interpolation, encode_skeleton, evaluate_skin_matrices,
    evaluate_skin_matrices_with_interpolation, validate_animation, validate_skeleton,
};
pub use scene_bundle::{
    AssetEviction, CookedAsset, PakSceneBundle, PakStreamingResolver, ResolverReport, SelectedMesh,
};
pub use stream::{HotReloadEvent, NoopReloadSource, ReloadSource, StepReport, StreamingLoader};
pub use tex_codec::{
    MAX_TEX_DIMENSION, TEX_CHECKSUM_SIZE, TEX_HEADER_SIZE, TEX_MAGIC, TEX_VERSION,
    TextureAssetChunk, TexturePixelFormat, decode_texture, encode_texture, full_mip_count,
    generate_rgba8_mipmaps,
};

fn codec_buffer<T>(capacity: usize) -> pp_base::EngineResult<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(capacity).map_err(|_| {
        pp_base::EngineError::OutOfCapacity("asset buffer allocation failed".into())
    })?;
    Ok(buffer)
}

#[test]
fn impossible_buffer_returns_capacity_error() {
    assert!(matches!(
        codec_buffer::<u64>(usize::MAX),
        Err(pp_base::EngineError::OutOfCapacity(_))
    ));
}
