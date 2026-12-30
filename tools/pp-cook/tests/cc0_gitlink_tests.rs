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
            "{}: {base_triangles} triangles -> {reduced_triangles}, {} clips, {} unsupported channels",
            case.id,
            scene.animations.len(),
            scene.unsupported_animation_channels
        );
        if case.id == "universal-animation-library" {
            assert_eq!(scene.animations.len(), 46);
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
        if matches!(case.id, "lantern" | "toy-car") {
            drop(scene);
            verify_real_node_assembly(&asset_path, case.id);
        }
    }
}

/// Reference multiplication uses the source glTF's own local matrix accessor
/// and a separate scalar column/row multiply, not the cooker hierarchy helper.
fn reference_world(doc: &gltf::Document, index: usize) -> [f64; 16] {
    let mut parents = vec![None; doc.nodes().len()];
    for node in doc.nodes() {
        for child in node.children() {
            parents[child.index()] = Some(node.index());
        }
    }
    let mut chain = vec![index];
    while let Some(parent) = parents[*chain.last().unwrap()] {
        chain.push(parent);
    }
    let mut world = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    for idx in chain.into_iter().rev() {
        let local = doc.nodes().nth(idx).unwrap().transform().matrix();
        world = std::array::from_fn(|i| {
            let column = i / 4;
            let row = i % 4;
            (0..4)
                .map(|k| world[k * 4 + row] * f64::from(local[column][k]))
                .sum()
        });
    }
    world
}

fn transformed_bounds(
    matrix: &[f64; 16],
    mesh: &pp_assets::MeshAssetChunk,
) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for vertex in &mesh.vertices {
        let p = vertex.pos.map(f64::from);
        for axis in 0..3 {
            let v = matrix[axis] * p[0]
                + matrix[4 + axis] * p[1]
                + matrix[8 + axis] * p[2]
                + matrix[12 + axis];
            min[axis] = min[axis].min(v);
            max[axis] = max[axis].max(v);
        }
    }
    (min, max)
}

struct OwnedFixture(PathBuf);
impl Drop for OwnedFixture {
    fn drop(&mut self) {
        if let (Ok(path), Ok(root)) = (self.0.canonicalize(), std::env::temp_dir().canonicalize())
            && path.parent() == Some(root.as_path())
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("playpilot_node_world_"))
        {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn verify_real_node_assembly(asset_path: &Path, id: &str) {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "playpilot_node_world_{}_{}",
        std::process::id(),
        unique
    ));
    fs::create_dir(&dir).expect("fresh fixture");
    let fixture = OwnedFixture(dir);
    let input = fixture.0.join("src");
    fs::create_dir(&input).unwrap();
    let name = asset_path.file_name().unwrap();
    fs::copy(asset_path, input.join(name)).unwrap();
    let output = fixture.0.join("scene.pppak");
    pp_cook::cook_directory(&pp_cook::CookConfig::new(&input, &output)).expect("cook actual model");
    pp_cook::verify_pak_file(&output).expect("verify actual pack");
    let bundle = pp_assets::PakSceneBundle::open_file(&output).unwrap();
    let binding_id = AssetId::from_path(&format!("{}.ppbindings", name.to_string_lossy()));
    let bindings = bundle.bindings_with_transforms(binding_id).unwrap();
    let source = gltf::Gltf::open(asset_path).unwrap();
    let mesh_nodes: Vec<_> = source
        .document
        .nodes()
        .filter(|node| node.mesh().is_some())
        .collect();
    assert_eq!(mesh_nodes.len(), 3);
    assert_eq!(bindings.bindings.nodes.len(), mesh_nodes.len());
    let mut max_matrix_error = 0.0f64;
    let mut max_bound_error = 0.0f64;
    let mut translations = Vec::new();
    let mut assembly_differs = false;
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-5 * a.abs().max(b.abs()).max(1.0);
    let identity = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    for instance in bindings.node_instances() {
        let node_index = instance.binding.node_index as usize;
        let source_node = source.document.nodes().nth(node_index).unwrap();
        let expected = reference_world(&source.document, node_index);
        let actual = instance
            .world_transform
            .expect("newly cooked PPSB v2 matrix");
        for (&a, &b) in actual.iter().zip(&expected) {
            assert!(
                close(a, b),
                "{id} node {node_index}: {actual:?} != {expected:?}"
            );
            max_matrix_error = max_matrix_error.max((a - b).abs());
        }
        let source_mesh = source_node.mesh().expect("mesh node");
        assert_eq!(
            instance.binding.meshes.len(),
            source_mesh.primitives().len()
        );
        let stem = Path::new(name).file_stem().unwrap().to_string_lossy();
        let first_index: usize = source
            .document
            .meshes()
            .take(source_mesh.index())
            .map(|m| m.primitives().len())
            .sum();
        for (primitive, &mesh_id) in instance.binding.meshes.iter().enumerate() {
            assert_eq!(
                mesh_id,
                AssetId::from_path(&format!("{stem}_{}.ppmesh", first_index + primitive))
            );
            let pp_assets::CookedAsset::Mesh(mesh) = bundle.decode(mesh_id).unwrap() else {
                panic!("expected mesh");
            };
            let (actual_min, actual_max) = transformed_bounds(actual, &mesh);
            let (expected_min, expected_max) = transformed_bounds(&expected, &mesh);
            let (identity_min, identity_max) = transformed_bounds(&identity, &mesh);
            for (a, b) in actual_min
                .into_iter()
                .chain(actual_max)
                .zip(expected_min.into_iter().chain(expected_max))
            {
                assert!(close(a, b), "independent world geometry bounds");
                max_bound_error = max_bound_error.max((a - b).abs());
            }
            assembly_differs |= actual_min
                .into_iter()
                .chain(actual_max)
                .zip(identity_min.into_iter().chain(identity_max))
                .any(|(a, b)| !close(a, b));
        }
        translations.push([actual[12], actual[13], actual[14]]);
        if id == "toy-car" {
            assert!((actual[0] - 1e-4).abs() < 1e-8);
            assert!((actual[6] - 1e-4).abs() < 1e-8);
            assert!((actual[9] + 1e-4).abs() < 1e-8);
            assert!(actual[5].abs() < 1e-8 && actual[10].abs() < 1e-8);
        }
    }
    assert!(
        assembly_differs,
        "legacy identity geometry must differ for {id}"
    );
    if id == "lantern" {
        for (p, expected) in translations.iter().zip([
            [3.82315421, 13.01603, 0.],
            [9.582001, 21.0378723, 0.],
            [9.582007, 18.0091515, 0.],
        ]) {
            assert!(p.iter().copied().zip(expected).all(|(a, b)| close(a, b)));
        }
    }
    eprintln!(
        "{id} PPSB v2 pack: {} mesh nodes, max matrix error {max_matrix_error:.9}, max world-bound error {max_bound_error:.9}, translation {translations:?}",
        mesh_nodes.len()
    );
}

#[test]
fn strict_directory_cooks_actual_step_sources_deterministically()
-> Result<(), Box<dyn std::error::Error>> {
    use pp_assets::{CookedAsset, PakReader, PakSceneBundle, TrackInterpolation};
    use std::process::Command;
    let root = workspace_root();
    let paths = [
        "third_party/universal-animation-library/glTF/AnimationLibrary_Godot_Standard.gltf",
        "third_party/universal-animation-library/glTF/AnimationLibrary_Godot_Standard.bin",
        "third_party/cc0-rigged-characters/GLB/blocky_01_hero.glb",
    ];
    if paths.iter().any(|p| !root.join(p).is_file()) {
        if std::env::var("PLAYPILOT_REQUIRE_CC0_ASSETS").as_deref() == Ok("1") {
            return Err("required local STEP fixtures absent".into());
        }
        eprintln!("STEP CC0 fixtures absent; explicit strict mode refuses skip");
        return Ok(());
    }
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "playpilot_node_world_{}_step_{unique}",
        std::process::id()
    ));
    fs::create_dir(&dir)?;
    let fixture = OwnedFixture(dir);
    for name in ["a", "b"] {
        let input = fixture.0.join(name);
        fs::create_dir(&input)?;
        for p in paths {
            let source = root.join(p);
            let name = source.file_name().ok_or("missing fixture basename")?;
            fs::copy(&source, input.join(name))?;
        }
    }
    let exe = env!("CARGO_BIN_EXE_pp-cook");
    for name in ["a", "b"] {
        let input = fixture.0.join(name);
        let output = fixture.0.join(format!("{name}.pppak"));
        let r = Command::new(exe)
            .arg("cook")
            .arg("--input")
            .arg(input)
            .arg("--output")
            .arg(&output)
            .arg("--validate-refs")
            .output()?;
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        println!("{}", String::from_utf8_lossy(&r.stdout));
        assert!(
            Command::new(exe)
                .arg("verify")
                .arg("--input")
                .arg(&output)
                .status()?
                .success()
        );
    }
    let a = fs::read(fixture.0.join("a.pppak"))?;
    assert_eq!(a, fs::read(fixture.0.join("b.pppak"))?);
    let reader = PakReader::from_bytes(std::sync::Arc::from(a))?;
    let bundle = PakSceneBundle::from_reader(reader.clone())?;
    bundle.verify_bindings()?;
    // Independent source sampler-to-joint mode mapping from the actual glTF files.
    use pp_assets::{JointAnimChannel, JointTrackInterpolation};
    let docs = [
        gltf::Gltf::open(root.join(paths[0]))?,
        gltf::Gltf::open(root.join(paths[2]))?,
    ];
    let mut expected = [Vec::new(), Vec::new()];
    let external_bin = fs::read(root.join(paths[1]))?;
    let mut raw_key_count = [0usize; 2];
    for (at, doc) in docs.iter().enumerate() {
        assert_eq!(doc.document.buffers().count(), 1);
        let source_buffer = if at == 0 {
            external_bin.as_slice()
        } else {
            doc.blob.as_deref().ok_or("GLB binary absent")?
        };
        let joints: std::collections::BTreeMap<_, _> = doc
            .document
            .skins()
            .flat_map(|skin| {
                skin.joints()
                    .enumerate()
                    .map(|(i, node)| (node.index(), i as u16))
            })
            .collect();
        for anim in doc.document.animations() {
            let mut modes = std::collections::BTreeMap::<u16, JointAnimChannel>::new();
            for channel in anim.channels() {
                let joint = *joints
                    .get(&channel.target().node().index())
                    .ok_or("source animation lacks skeletal joint")?;
                let mode = match channel.sampler().interpolation() {
                    gltf::animation::Interpolation::Linear => TrackInterpolation::Linear,
                    gltf::animation::Interpolation::Step => TrackInterpolation::Step,
                    _ => return Err("unexpected source interpolation".into()),
                };
                let m = modes.entry(joint).or_insert_with(|| JointAnimChannel {
                    joint_index: joint,
                    interpolation: JointTrackInterpolation::default(),
                    translation_times: Vec::new(),
                    translations: Vec::new(),
                    rotation_times: Vec::new(),
                    rotations: Vec::new(),
                    scale_times: Vec::new(),
                    scales: Vec::new(),
                });
                let reader = channel.reader(|buffer| {
                    if buffer.index() == 0 {
                        Some(source_buffer)
                    } else {
                        None
                    }
                });
                let times: Vec<f32> = reader
                    .read_inputs()
                    .ok_or("source times missing")?
                    .collect();
                raw_key_count[at] += times.len();
                use gltf::animation::util::ReadOutputs;
                match reader.read_outputs().ok_or("source values missing")? {
                    ReadOutputs::Translations(values) => {
                        assert!(m.translation_times.is_empty());
                        m.interpolation.translation = mode;
                        m.translation_times = times;
                        m.translations = values.collect();
                    }
                    ReadOutputs::Rotations(values) => {
                        assert!(m.rotation_times.is_empty());
                        m.interpolation.rotation = mode;
                        m.rotation_times = times;
                        m.rotations = values.into_f32().collect();
                    }
                    ReadOutputs::Scales(values) => {
                        assert!(m.scale_times.is_empty());
                        m.interpolation.scale = mode;
                        m.scale_times = times;
                        m.scales = values.collect();
                    }
                    _ => return Err("unexpected source property".into()),
                }
            }
            expected[at].push(modes);
        }
    }
    let mut totals = [0usize; 2];
    let mut clips = [0usize; 2];
    let mut all_step = [0usize; 2];
    for entry in reader
        .list_entries()
        .into_iter()
        .filter(|e| e.kind == AssetKind::Animation)
    {
        let at = usize::from(entry.name.starts_with("blocky_01_hero"));
        let exact = decode_animation(reader.read_bytes(entry.id)?)?;
        let clip_index: usize = entry
            .name
            .rsplit_once(".clip")
            .ok_or("missing clip path suffix")?
            .1
            .strip_suffix(".ppan")
            .ok_or("missing clip extension")?
            .parse()?;
        let actual: std::collections::BTreeMap<_, _> = exact
            .channels
            .iter()
            .map(|ch| (ch.joint_index, ch.clone()))
            .collect();
        assert_eq!(&actual, &expected[at][clip_index]);
        clips[at] += 1;
        for ch in &exact.channels {
            let m = ch.interpolation;
            for (mode, varying) in [
                (
                    m.translation,
                    ch.translations.windows(2).any(|v| v[0] != v[1]),
                ),
                (m.rotation, ch.rotations.windows(2).any(|v| v[0] != v[1])),
                (m.scale, ch.scales.windows(2).any(|v| v[0] != v[1])),
            ] {
                if mode == TrackInterpolation::Step {
                    all_step[at] += 1;
                    if varying {
                        totals[at] += 1;
                    }
                }
            }
        }
        assert!(matches!(bundle.decode(entry.id)?, CookedAsset::Animation(a) if a == exact));
    }
    println!(
        "STEP fixtures clips {clips:?}, all explicit STEP tracks {all_step:?}, varying STEP tracks {totals:?}, pack {} bytes",
        reader.as_bytes().len()
    );
    println!("Raw glTF key times and decoded values matched exactly: {raw_key_count:?}");
    assert_eq!(totals, [263, 77]);
    assert_eq!(clips, [46, 10]);
    assert_eq!(all_step, [3405, 526]);
    Ok(())
}
