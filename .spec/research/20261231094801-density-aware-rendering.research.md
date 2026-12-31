---
id: research:playpilot/20261231094801
title: Density-aware vegetation and scene HLOD research addendum
status: active
created: 2026-12-31T09:48:01Z
updated: 2026-12-31T09:48:01Z
tags: [research, rendering, vegetation, density, hlod, culling]
verify: [manual]
rel:
  depends_on: [research:playpilot/20261231080809, sot:playpilot/crate-architecture, sot:playpilot/seoul-scale-open-world]
---

# Density-aware vegetation and scene HLOD research addendum

## Question

Which methods can improve visible near grass, distant forest and later urban scene representation while preserving bounded, deterministic streaming and the portable rendering baseline?

## Method

Non-normative candidate-only primary source and author metadata survey, not a complete literature review, historical adoption claim, reproduced result or authorization to change engine contracts. The baseline register [[research:playpilot/20261231080809]] retains its 95 IDs. This addendum adds 19 distinct candidate source families: 16 academic/author works, two original developer talks and one pinned API documentation family. Existing families GEO-005, VEG-005, VEG-001, GEO-002 and VEG-003 are not duplicated. The Haar/Aaltonen talk is registered once, and Khronos extension and WebGPU revision references below are aliases, not new works.

## Findings

### Vegetation and density candidates

| Candidate | Primary reference | Observed finding | Application / limit |
|---|---|---|---|
| DVEG-001 | Bridson, 2007, Fast Poisson Disk Sampling in Arbitrary Dimensions, [author PDF](https://www.cs.ubc.ca/~rbridson/docs/bridson-siggraph07-poissondisk.pdf); DOI not verified | grid cell size r/√n, active list; minimum r spacing, linear complexity under fixed candidate attempts | deterministic species/root placement baseline; not intrinsically progressive or seam safe; bounded halo and ownership required |
| DVEG-002 | Wei, 2010, Multi-Class Blue Noise Sampling, [author page](https://www.liyiwei.org/papers/noise-sig10/); DOI not verified | individual classes and unions have blue-noise properties; hard-disk spacing control and soft-disk count control | root/species spacing; soft count control does not enforce gameplay road mask or hard physical spacing automatically |
| DVEG-003 | Christensen, Kensler & Kilpatrick, 2018, Progressive Multi-Jittered Sample Sequences, [publisher DOI](https://doi.org/10.1111/cgf.13472), [Eurographics original](https://diglib.eg.org/server/api/core/bitstreams/dc4202f8-2f3d-4de4-a7be-1ee4016a47c3/content#page=1), [author PDF](https://research.pixar.com/docs/2018.Others.CKK.pdf) | growing nested stratification; figure compares prefixes 4,16,64,256,1024, blue-noise and interleaved variants | ordered density prefixes/coverage sampling, originally integration rather than plant placement; hard species spacing separate |
| DVEG-004 | Gilet, Meyer & Neyret, 2005, Point-based rendering of trees, [INRIA author record](https://evasion.inrialpes.fr/Publications/2005/GMN05/index.html); DOI not verified | triangle+point vegetation blocks in grid, global block LOD and local refinement by lower expected visibility of rear/interior foliage | canopy partition/cluster budgeting; heuristic is not conservative occlusion, cannot remove front silhouette or physical roots |
| DVEG-005 | Gumbau, Chover, Remolar & Rebollo, 2011, View-dependent pruning for real-time rendering of trees, [publisher](https://doi.org/10.1016/j.cag.2010.11.014) | less-visible foliage uses coarser multiresolution geometry; intended for parallel processing | per-crown front/interior refinement with stable clusters; camera-dependent popping and GPU support must be tested |
| DVEG-006 | Bao, Li, Zhang & Dong, 2012, Large-scale forest rendering: Real-time, realistic, and progressive, [publisher](https://doi.org/10.1016/j.cag.2012.01.005) | progressive simple-to-complex LOD transfer, leaf phyllotaxy geometry/texture, shadow-map LOD, instancing; paper highlights one million trees | support hierarchical residency/caster quality, not author hardware FPS or PP one-million target; abstract only for scale |
| DVEG-007 | Enderton, Sintorn, Shirley & Luebke, 2011, Stochastic Transparency, [author record](https://research.nvidia.com/index.php/publication/2011-08_stochastic-transparency), [original IEEE PDF via author](https://research.nvidia.com/sites/default/files/pubs/2011-08_Stochastic-Transparency/stochtransp-tvcg.pdf#page=1), [DOI](https://doi.org/10.1109/TVCG.2010.123) | random subpixel sample coverage proportional to alpha, correct expected composite, fixed storage without sorting, introduces noise | optional stochastic transition/coverage experiment, not exact deterministic pixel preservation; no assumed TAA/MSAA |
| DVEG-008 | Laine & Karras, 2011, Stratified Sampling for Stochastic Transparency, [author](https://research.nvidia.com/publication/2011-06_stratified-sampling-stochastic-transparency), [DOI](https://doi.org/10.1111/j.1467-8659.2011.01978.x) | spatial and alpha-domain stratification reduces variance while preserving expectation | compare complementary masks and variance; no noise-free single sample guarantee |
| DVEG-009 | Wolfe, Morrical, Akenine-Möller & Ramamoorthi, 2022, Spatiotemporal Blue Noise Masks, [author](https://research.nvidia.com/publication/2022-07_spatiotemporal-blue-noise-masks), [PDF](https://cseweb.ucsd.edu/~ravir/stbn.pdf); DOI not verified | spatial+temporal blue-noise spectra support improved temporal-filter convergence; independent masks can be noisy over time | only after actual history/reprojection baseline; keep world root identity independent of frame mask; reset invalid history, stateless fallback |
| DVEG-010 | Boulos et al., 2008, Raytracing Prefiltered Occlusion for Aggregate Geometry, [Stanford author PDF](https://graphics.stanford.edu/~boulos/papers/prefilter_rt08.pdf); DOI/full author list pending | figure: ordinary BVH 4 rays/shading point112s noisy, prefiltered9 rays74s less noise, ordinary25 rays704s similar noise, particular offline scene | cell aggregate opacity for distant canopy shadow approximation; not raster/modern WebGPU performance, no raytracing dependency required |

### Scene hierarchy and visibility candidates

| ID | Work | Primary source | Relevance and limits |
| --- | --- | --- | --- |
| DHLOD-001 | HLODs for Faster Display of Large Static and Dynamic Environments — Carl Erikson, Dinesh Manocha, William V. Baxter III, 2001 | https://gamma-web.iacs.umd.edu/POWERPLANT/papers/erikson2001.pdf (publisher DOI 10.1145/364338.364376 candidate; publisher reader unavailable, exact DOI not independently confirmed) | Automatic branch-level scene simplification instead of individually reducing every building. Authors' 82,361,612-triangle / 126,630-object tanker at 1–8 fps on SGI Infinite Reality, static memory typically 2× original (dynamic up to 6×). Historical measurements are not modern device or PlayPilot results. Full paper accessible via university copy. |
| DHLOD-002 | Visual Navigation of Large Environments Using Textured Clusters — Paulo Maciel, Peter Shirley, 1995 | https://www.cs.princeton.edu/courses/archive/spr01/cs598b/papers/maciel95.pdf | Hierarchical meta-object textured representations and a selected representation per visible group; model geometry and image planes trade parallax, occlusion, fragment cost. DOI not independently established. |
| DHLOD-003 | Coherent Hierarchical Culling: Hardware Occlusion Queries Made Useful — Jiří Bittner, Michael Wimmer, Harald Piringer, Werner Purgathofer, 2004 | https://www.cg.tuwien.ac.at/research/publications/2004/Bittner-2004-CHC/ ; DOI candidate https://doi.org/10.1111/j.1467-8659.2004.00793.x (not independently accessible; author record verified) | Temporal/spatial coherence reduces query waits by interleaving previous visible nodes and front-to-back hierarchy. Do not mistake prior visibility for current proof; original query architecture is not a browser guarantee. |
| DHLOD-004 | Visibility Preprocessing with Occluder Fusion for Urban Walkthroughs — Peter Wonka, Michael Wimmer, Dieter Schmalstieg, 2000 | https://www.cg.tuwien.ac.at/research/publications/2000/wonka-2000-VisP/ (ISBN 3-211-83535-0; DOI not established) | Conservative view-cell potentially visible sets, 8-million-polygon Vienna demo, offline 2.5D scene assumptions; not transferable to all caves/aerial viewpoints/dynamic doors. |
| DHLOD-005 | Progressive Meshes — Hugues Hoppe, SIGGRAPH 1996 | https://www.hhoppe.com/proj/pm/ | Distinct from existing GEO-002 view-dependent 1997 paper. Progressive transmission, refinement, appearance attribute preservation; use discrete cooked mesh LODs first, runtime geomorph only with validated seams. DOI not independently established. |
| DHLOD-006 | Out-of-Core Simplification of Large Polygonal Models — Peter Lindstrom, SIGGRAPH 2000 | https://www.cs.princeton.edu/courses/archive/spr01/cs598b/papers/lindstrom00.pdf | Out-of-core vertex clustering + error quadrics, useful for bounded offline cook of large city blocks; source mesh attribute/topology safeguards and error oracle remain necessary. DOI not independently established. |
| DHLOD-007 | GPU-Driven Rendering Pipelines — Haar and Aaltonen, SIGGRAPH course 2015 | https://advances.realtimerendering.com/s2015/index.html ; https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf | Original production talk, modular buildings and cluster culling with indirect draws. Native async compute, virtual texturing, multi-draw assumptions must not be imposed on WebGPU. |
| DHLOD-008 | A Deep Dive into Nanite Virtualized Geometry — Epic developers, SIGGRAPH course 2021 | https://advances.realtimerendering.com/s2021/ ; https://advances.realtimerendering.com/s2021/Karis_Nanite_SIGGRAPH_Advances_2021_final.pdf | Distinct from rolling DOC-010; rigid geometry hierarchy and page/cluster culling; do not reproduce full system or claim Nanite-equivalent throughput, unsupported hardware or software rasterization. |

The proposed DOI for the 2001 HLOD paper is not independently confirmed; use its author-hosted paper. The two developer talks are not academic paper counts, and the Nanite 2021 talk is distinct from rolling product documentation DOC-010.

### Pinned API and aliases

| ID | Reference | Relevance and boundary |
| --- | --- | --- |
| DAPI-001 | [wgpu 30.0.1 Features](https://docs.rs/wgpu/30.0.1/wgpu/struct.Features.html) | Exact inspected version. Optional timestamp and indirect capabilities depend on the actual adapter; native multi-draw indirect count, experimental mesh shaders and arbitrary in-pass timestamps are not portable baseline assumptions. |

Existing DOC-004 revision alias: [W3C WebGPU CRD, 2026-11-16](https://www.w3.org/TR/2026/CRD-webgpu-20261116/). Without the optional indirect-first-instance feature, nonzero firstInstance in an indirect draw is a no-op. The default 128 MiB storage-buffer binding size is not an engine GPU budget. Existing DOC-001/003 extension aliases: [KHR_mesh_quantization](https://github.com/KhronosGroup/glTF/blob/main/extensions/2.0/Khronos/KHR_mesh_quantization/README.md), [KHR_meshopt_compression](https://github.com/KhronosGroup/glTF/blob/main/extensions/2.0/Khronos/KHR_meshopt_compression/README.md); transport compression and selected vertex layout examples are not actual GPU residency measurements.

### Implementation candidates (unmeasured)

- Separate canonical world population from visible representation: immutable f64 root or building ID, seed/rank, bounded cell/halo ownership and masks; deterministic nested prefixes rather than camera reseeding. Record accepted roots/m², resident/selected/submitted roots and actual visible pixel coverage separately.
- Establish matched high-detail crops and measure geometry versus density independently. Preserve root grounding, canopy gaps, heights, directional silhouettes and near interaction. For unresolved far grass use terrain color/roughness coverage; a coverage estimate from independent random overlap is not a general correlated vegetation model.
- Build game-agnostic tile/block/cluster/asset HLOD: cook modular leaves, parent error and bounds, dependencies and coverage ownership. Preserve rooflines, street openings, landmark topology and caster/alpha boundaries; atomically replace a parent only when children are resident. Projected error and hysteresis are candidates, not a pixel-equivalence proof. Explicitly keep gameplay collision/nav/root identity independent of camera LOD.
- Reuse exact dirty-row uploads and conservative per-pass visibility from integrated #104/#107. Only investigate Hi-Z after actual bottleneck evidence: conventional depth farthest reduction is max, reverse depth farthest reduction is min; uncovered or stale data fails open, not opaque occluders inferred from alpha foliage bounds. Count prepass/pyramid overhead. GPU compaction/indirect draws require feature checks, bounded bins and overflow fallback; no mandatory multi-draw, mesh shader, async compute, TAA or virtual-geometry format.
- Measure exact scene, seed, adapter, driver, browser, resolution, FOV, DPR and wind; compare native and actual browser separately. Track candidate/selected/submitted rows, cull reason, draw/triangle counts per pass, write calls and bytes, decoded/allocated/resident storage separately, actual optional GPU timestamps versus CPU and end-to-end readbacks. Proposed silhouette/coverage/temporal acceptance belongs to separate matched-representation experiments and is not a new normative threshold. No unbounded stress or unsupported device claim.

## Evidence and boundary

Integrated evidence through #107 is in [[research:playpilot/20261231080810]]. #103 canopy mask IoU and coverage are approximate and not accepted dense-forest targets; #104 demonstrates exact static-row preparation rather than geometry reduction; #106 adds bounded sparse rooted tufts and approximate terrain cover; #107 proves one high fixture is off-frustum and six full/selected native image pairs identical, without a universal FPS benefit. These support scoped experiments, not adoption of the 19 source families. Current shape experiment is a shared tuft geometry change at fixed root population, not a new density/LOD contract. Future near child density, forest/city HLOD and GPU visibility remain candidates. No code/assets copied from reference works.
