//! Validates PlayPilot's pinned `CC0-1.0` external `gitlink` manifest, enforces
//! the mixed-license allowlist, and cooks all 7 real CC0 high-res PBR and rigged
//! skeletal glTF/GLB assets through `pp-cook` + `pp-assets`.

use std::fs;
use std::path::{Path, PathBuf};

use pp_assets::{
    AssetId, AssetKind, PakWriter, decode_animation, decode_mesh, decode_skeleton, decode_texture,
    encode_animation, encode_mesh, encode_skeleton, encode_texture, evaluate_skin_matrices,
};
use pp_cook::cook_gltf_file;

fn workspace_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or(manifest_dir)
}

#[test]
fn cc0_manifest_and_gitmodules_match_with_strict_allowlist() {
    let root = workspace_root();
    let gitmodules = fs::read_to_string(root.join(".gitmodules")).expect(".gitmodules exists");
    let manifest = fs::read_to_string(root.join("third_party/cc0-manifest.toml"))
        .expect("third_party/cc0-manifest.toml exists");

    for expected_sub in [
        "third_party/gltf-sample-assets",
        "third_party/universal-animation-library",
        "third_party/cc0-rigged-characters",
    ] {
        assert!(
            gitmodules.contains(expected_sub),
            ".gitmodules missing submodule {expected_sub}"
        );
        assert!(
            manifest.contains(expected_sub),
            "cc0-manifest.toml missing submodule {expected_sub}"
        );
    }

    // Ensure none of the blocked non-CC0 Khronos models appear in the [[assets]] entries.
    let assets_section = manifest
        .split("[[assets]]")
        .skip(1)
        .collect::<Vec<_>>()
        .join("\n");
    for disallowed in [
        "DamagedHelmet",
        "Sponza",
        "BrainStem",
        "Models/Fox",
        "RiggedFigure",
        "RiggedSimple",
        "RecursiveSkeletons",
    ] {
        assert!(
            !assets_section.contains(disallowed),
            "disallowed non-CC0 asset '{disallowed}' leaked into [[assets]] allowlist"
        );
    }

    let cc0_count = assets_section.matches("license = \"CC0-1.0\"").count();
    assert_eq!(
        cc0_count, 7,
        "expected all 7 allowlisted assets to declare CC0-1.0"
    );
}

struct Cc0AssetCase {
    id: &'static str,
    rel_path: &'static str,
    license_proof: &'static str,
    expect_min_meshes: usize,
    expect_min_textures: usize,
    expect_skinned: bool,
    expect_min_anims: usize,
}

const CC0_CASES: [Cc0AssetCase; 7] = [
    Cc0AssetCase {
        id: "flight-helmet",
        rel_path: "third_party/gltf-sample-assets/Models/FlightHelmet/glTF/FlightHelmet.gltf",
        license_proof: "third_party/gltf-sample-assets/Models/FlightHelmet/README.md",
        expect_min_meshes: 6,
        expect_min_textures: 10,
        expect_skinned: false,
        expect_min_anims: 0,
    },
    Cc0AssetCase {
        id: "boom-box",
        rel_path: "third_party/gltf-sample-assets/Models/BoomBox/glTF-Binary/BoomBox.glb",
        license_proof: "third_party/gltf-sample-assets/Models/BoomBox/README.md",
        expect_min_meshes: 1,
        expect_min_textures: 3,
        expect_skinned: false,
        expect_min_anims: 0,
    },
    Cc0AssetCase {
        id: "lantern",
        rel_path: "third_party/gltf-sample-assets/Models/Lantern/glTF-Binary/Lantern.glb",
        license_proof: "third_party/gltf-sample-assets/Models/Lantern/README.md",
        expect_min_meshes: 3,
        expect_min_textures: 3,
        expect_skinned: false,
        expect_min_anims: 0,
    },
    Cc0AssetCase {
        id: "toy-car",
        rel_path: "third_party/gltf-sample-assets/Models/ToyCar/glTF-Binary/ToyCar.glb",
        license_proof: "third_party/gltf-sample-assets/Models/ToyCar/README.md",
        expect_min_meshes: 3,
        expect_min_textures: 3,
        expect_skinned: false,
        expect_min_anims: 0,
    },
    Cc0AssetCase {
        id: "simple-skin",
        rel_path: "third_party/gltf-sample-assets/Models/SimpleSkin/glTF/SimpleSkin.gltf",
        license_proof: "third_party/gltf-sample-assets/Models/SimpleSkin/README.md",
        expect_min_meshes: 1,
        expect_min_textures: 0,
        expect_skinned: true,
        expect_min_anims: 1,
    },
    Cc0AssetCase {
        id: "universal-animation-library",
        rel_path: "third_party/universal-animation-library/glTF/AnimationLibrary_Godot_Standard.gltf",
        license_proof: "third_party/universal-animation-library/LICENSE",
        expect_min_meshes: 1,
        expect_min_textures: 0,
        expect_skinned: true,
        expect_min_anims: 10,
    },
    Cc0AssetCase {
        id: "blocky-knight",
        rel_path: "third_party/cc0-rigged-characters/GLB/blocky_03_knight.glb",
        license_proof: "third_party/cc0-rigged-characters/LICENSE",
        expect_min_meshes: 1,
        expect_min_textures: 1,
        expect_skinned: true,
        expect_min_anims: 5,
    },
];

#[test]
fn cc0_gitlink_assets_cook_deterministically_and_evaluate_skin_poses() {
    let root = workspace_root();
    let require_assets = std::env::var("PLAYPILOT_REQUIRE_CC0_ASSETS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let first_missing = CC0_CASES.iter().find(|c| !root.join(c.rel_path).exists());
    if let Some(missing) = first_missing {
        if require_assets {
            panic!(
                "PLAYPILOT_REQUIRE_CC0_ASSETS=1 but missing '{}' — run scripts/init-cc0-assets",
                missing.rel_path
            );
        }
        eprintln!(
            "Skipping CC0 asset cook test (submodules not initialized; missing {}). Run scripts/init-cc0-assets to enable.",
            missing.rel_path
        );
        return;
    }

    for case in CC0_CASES {
        let proof_text = fs::read_to_string(root.join(case.license_proof))
            .unwrap_or_else(|e| panic!("failed reading license proof {}: {e}", case.license_proof));
        let lower = proof_text.to_ascii_lowercase();
        assert!(
            lower.contains("creative commons zero")
                || lower.contains("cc0 1.0")
                || lower.contains("cc0-1.0"),
            "license proof '{}' for '{}' does not declare CC0",
            case.license_proof,
            case.id
        );

        let asset_path = root.join(case.rel_path);
        let scene = cook_gltf_file(&asset_path)
            .unwrap_or_else(|e| panic!("cook_gltf_file failed for '{}': {e}", case.id));
        assert!(
            scene.meshes.len() >= case.expect_min_meshes,
            "{}: meshes {} < {}",
            case.id,
            scene.meshes.len(),
            case.expect_min_meshes
        );
        assert!(
            scene.textures.len() >= case.expect_min_textures,
            "{}: textures {} < {}",
            case.id,
            scene.textures.len(),
            case.expect_min_textures
        );

        let mut pak_a = PakWriter::new();
        let mut pak_b = PakWriter::new();

        assert_eq!(scene.meshes.len(), scene.mesh_info.len());
        assert_eq!(scene.meshes.len(), scene.mesh_lods.len());
        let mut base_triangles = 0;
        let mut reduced_triangles = 0;
        for (mi, mesh) in scene.meshes.iter().enumerate() {
            let info = &scene.mesh_info[mi];
            let levels = &scene.mesh_lods[mi];
            assert_eq!(info.triangles_per_level.len(), 1 + levels.len());
            assert_eq!(info.triangles_per_level[0], mesh.indices.len() / 3);
            base_triangles += info.triangles_per_level[0];
            reduced_triangles += info.triangles_per_level[levels.len()];
            let replay = pp_cook::generate_mesh_lods(mesh).expect("replay LOD build");
            assert_eq!(replay.len(), levels.len());
            for (i, level) in levels.iter().enumerate() {
                assert!(level.indices.len() / 3 < info.triangles_per_level[i]);
                assert_eq!(level.indices.len() / 3, info.triangles_per_level[i + 1]);
                let encoded = encode_mesh(level).expect("encode LOD");
                assert_eq!(encoded, encode_mesh(&replay[i]).expect("replay bytes"));
                assert_eq!(decode_mesh(&encoded).expect("decode LOD"), *level);
            }
            assert!(!mesh.vertices.is_empty(), "{}: empty mesh {mi}", case.id);
            for v in &mesh.vertices {
                assert!(
                    v.pos.iter().all(|c| c.is_finite())
                        && v.normal.iter().all(|c| c.is_finite())
                        && v.tangent.iter().all(|c| c.is_finite()),
                    "{}: non-finite vertex attributes",
                    case.id
                );
                if mesh.skinned {
                    let wsum: f32 = v.weights.iter().sum();
                    assert!(
                        wsum.is_finite() && (wsum == 0.0 || (wsum - 1.0).abs() < 1e-3),
                        "{}: unnormalized skin weights sum={wsum}",
                        case.id
                    );
                }
            }
            let encoded = encode_mesh(mesh).expect("encode mesh");
            let decoded = decode_mesh(&encoded).expect("decode mesh");
            assert_eq!(decoded.vertices.len(), mesh.vertices.len());
            let logical = format!("cc0/{}/mesh_{mi}.ppmesh", case.id);
            let aid = AssetId::from_path(&logical);
            pak_a
                .add_entry(aid, AssetKind::Mesh, &logical, encoded.clone())
                .expect("pak_a mesh");
            pak_b
                .add_entry(aid, AssetKind::Mesh, &logical, encoded)
                .expect("pak_b mesh");
        }

        // Round-trip first texture chunk to confirm PPTX integrity without inflating runtime.
        if let Some(tex) = scene.textures.first() {
            let encoded = encode_texture(&tex.chunk).expect("encode tex");
            let decoded = decode_texture(&encoded).expect("decode tex");
            assert_eq!(decoded.width, tex.chunk.width);
            assert_eq!(decoded.height, tex.chunk.height);
        }

        eprintln!(
            "{}: {base_triangles} triangles -> {reduced_triangles}, {} clips, {} unsupported channels, {} approximate STEP channels",
            case.id,
            scene.animations.len(),
            scene.unsupported_animation_channels,
            scene.approximate_step_channels
        );
        if case.id == "universal-animation-library" {
            // Pinned fixture: preserve the established direct API clips and
            // expose the non-exact STEP tracks instead of dropping them.
            assert_eq!(scene.animations.len(), 46);
            assert_eq!(scene.approximate_step_channels, 263);
        }
        if case.expect_skinned {
            assert!(
                scene.meshes.iter().any(|m| m.skinned),
                "{}: expected at least one skinned mesh",
                case.id
            );
            assert!(
                !scene.skeletons.is_empty(),
                "{}: expected at least one skeleton",
                case.id
            );
            let skel = &scene.skeletons[0];
            let sbytes = encode_skeleton(skel).expect("encode skeleton");
            let sdec = decode_skeleton(&sbytes).expect("decode skeleton");
            assert_eq!(sdec.joints.len(), skel.joints.len());
            let slog = format!("cc0/{}/rig.ppskel", case.id);
            let sid = AssetId::from_path(&slog);
            pak_a
                .add_entry(sid, AssetKind::Skeleton, &slog, sbytes.clone())
                .expect("pak_a skel");
            pak_b
                .add_entry(sid, AssetKind::Skeleton, &slog, sbytes)
                .expect("pak_b skel");

            assert!(
                scene.animations.len() >= case.expect_min_anims,
                "{}: animations {} < {}",
                case.id,
                scene.animations.len(),
                case.expect_min_anims
            );
            assert_eq!(scene.animations.len(), scene.animation_skins.len());
            for (ai, clip) in scene.animations.iter().enumerate() {
                let skel = &scene.skeletons[scene.animation_skins[ai]];
                let mut reversed = skel.clone();
                let last = (skel.joints.len() - 1) as u16;
                reversed.joints.reverse();
                for joint in &mut reversed.joints {
                    joint.parent = joint.parent.map(|index| last - index);
                }
                let rebound =
                    pp_cook::retarget_clip(skel, &reversed, clip.clone()).expect("rebind clip");
                let restored =
                    pp_cook::retarget_clip(&reversed, skel, rebound.clone()).expect("restore clip");
                assert_eq!(&restored, clip);
                let abytes = encode_animation(clip).expect("encode anim");
                let adec = decode_animation(&abytes).expect("decode anim");
                assert_eq!(adec.name, clip.name);
                for t in [0.0_f32, 0.25_f32, 0.5_f32] {
                    let mats = evaluate_skin_matrices(skel, Some(clip), t)
                        .expect("evaluate_skin_matrices");
                    let other =
                        evaluate_skin_matrices(&reversed, Some(&rebound), t).expect("rebound pose");
                    assert!(mats.iter().eq(other.iter().rev()));
                    assert_eq!(mats.len(), skel.joints.len());
                    assert!(mats.iter().all(|m| m.is_finite()));
                }
                let alog = format!("cc0/{}/anim_{ai}.ppanim", case.id);
                let aid = AssetId::from_path(&alog);
                pak_a
                    .add_entry(aid, AssetKind::Animation, &alog, abytes.clone())
                    .expect("pak_a anim");
                pak_b
                    .add_entry(aid, AssetKind::Animation, &alog, abytes)
                    .expect("pak_b anim");
            }
        }

        // Byte-identical deterministic pak output across two runs.
        assert_eq!(
            pak_a.finish().expect("build pak_a"),
            pak_b.finish().expect("build pak_b"),
            "{}: non-deterministic pak bytes",
            case.id
        );
    }
}
