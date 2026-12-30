#![forbid(unsafe_code)]

use pp_assets::*;
use pp_base::{EngineResult, fnv1a_32, fnv1a_64, hash::fnv1a_32_extend};
use proptest::prelude::*;

type Decoder = fn(&[u8]) -> EngineResult<Vec<u8>>;

fn fixtures() -> EngineResult<Vec<(Vec<u8>, Decoder)>> {
    let mut writer = PakWriter::new();
    writer.add_entry(AssetId(1), AssetKind::Raw, "one", vec![7; 8])?;
    Ok(vec![
        (writer.finish()?, |b| {
            let pak = PakReader::from_bytes(b.into())?;
            let mut output = PakWriter::new();
            for entry in pak.list_entries() {
                output.add_entry(
                    entry.id,
                    entry.kind,
                    entry.name.clone(),
                    pak.read_bytes(entry.id)?.to_vec(),
                )?;
            }
            output.finish()
        }),
        (encode_heightfield(2, 2, &[1.0, 0.0, -2.0, 0.25])?, |b| {
            let grid = decode_heightfield(b)?;
            encode_heightfield(grid.width, grid.depth, &grid.heights)
        }),
        (
            encode_mesh(&MeshAssetChunk {
                name: "mesh".into(),
                vertices: vec![MeshVertex::default(); 3],
                indices: vec![0, 1, 2],
                material_index: 0,
                bounds_center: [0.0; 3],
                bounds_radius: 1.0,
                skinned: false,
            })?,
            |b| encode_mesh(&decode_mesh(b)?),
        ),
        (
            encode_skeleton(&SkeletonAssetChunk {
                name: "root".into(),
                joints: vec![SkeletonJoint::default()],
            })?,
            |b| encode_skeleton(&decode_skeleton(b)?),
        ),
        (
            encode_animation(&AnimationClipChunk {
                name: "clip".into(),
                duration_sec: 1.0,
                channels: vec![JointAnimChannel {
                    joint_index: 0,
                    interpolation: pp_assets::JointTrackInterpolation::default(),
                    translation_times: vec![0.0, 1.0],
                    translations: vec![[0.0; 3], [1.0; 3]],
                    rotation_times: vec![],
                    rotations: vec![],
                    scale_times: vec![],
                    scales: vec![],
                }],
            })?,
            |b| encode_animation(&decode_animation(b)?),
        ),
        (
            encode_texture(&TextureAssetChunk {
                width: 2,
                height: 2,
                format: TexturePixelFormat::Rgba8Unorm,
                mips: generate_rgba8_mipmaps(2, 2, &[42; 16])?,
            })?,
            |b| encode_texture(&decode_texture(b)?),
        ),
    ])
}

#[test]
fn all_truncations_and_single_bit_corruptions_are_rejected() -> EngineResult<()> {
    for (mut bytes, decode) in fixtures()? {
        assert_eq!(decode(&bytes)?, bytes);
        for i in 0..bytes.len() {
            assert!(
                decode(&bytes[..i]).is_err(),
                "accepted prefix of length {i}"
            );
            for bit in 0..8 {
                bytes[i] ^= 1 << bit;
                assert!(decode(&bytes).is_err(), "accepted bit {bit} at {i}");
                bytes[i] ^= 1 << bit;
            }
        }
    }
    Ok(())
}

fn mutate(offset: usize, patch: &[u8], mut bytes: Vec<u8>) -> Vec<u8> {
    let pak = bytes.starts_with(&PAK_MAGIC);
    let short = bytes.starts_with(&HEIGHTFIELD_MAGIC);
    let end = bytes.len()
        - if pak {
            0
        } else if short {
            4
        } else {
            8
        };
    let start = 8 + offset % (end - 8);
    let n = (end - start).min(patch.len());
    bytes[start..start + n].copy_from_slice(&patch[..n]);
    // Use the original fixture layout even if the mutation forged an offset.
    if pak {
        let checksum = fnv1a_32_extend(fnv1a_32(&bytes[..28]), &bytes[PAK_HEADER_SIZE + 8..]);
        bytes[28..32].copy_from_slice(&checksum.to_le_bytes());
    } else if short {
        let checksum = fnv1a_32(&bytes[..end]);
        bytes[end..].copy_from_slice(&checksum.to_le_bytes());
    } else {
        let checksum = fnv1a_64(&bytes[..end]);
        bytes[end..].copy_from_slice(&checksum.to_le_bytes());
    }

    bytes
}

proptest! {
    #[test]
    fn resealed_mutations_replay_deterministically(
        offset in any::<usize>(), patch in prop::collection::vec(any::<u8>(), 1..64)
    ) {
        for (bytes, decode) in fixtures().expect("fixtures") {
            let changed = mutate(offset, &patch, bytes);
            prop_assert_eq!(decode(&changed), decode(&changed));
        }
    }
}
