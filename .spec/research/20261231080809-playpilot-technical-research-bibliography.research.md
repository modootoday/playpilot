---
id: research:playpilot/20261231080809
title: PlayPilot technical research bibliography
status: active
created: 2026-12-31T08:08:09Z
updated: 2026-12-31T16:06:22Z
tags: [research, bibliography, rendering, terrain, physics, ai, navigation]
verify: [manual]
rel:
  depends_on: [sot:playpilot/product-intent, sot:playpilot/crate-architecture, sot:playpilot/runtime-and-scripting-invariants, sot:playpilot/seoul-scale-open-world]
---

# PlayPilot technical research bibliography

## Question

Which research and technical references have been recovered for PlayPilot, and how do their methods relate to existing implementation or proposed work?

## Method

Research cutoff: 2026-12-31. This is a non-normative engineering source register, not an engine specification, a claim of complete correspondence, implementation proof, or permission to change contracts. See [[sot:playpilot/product-intent]], [[sot:playpilot/crate-architecture]], [[sot:playpilot/runtime-and-scripting-invariants]], and [[sot:playpilot/seoul-scale-open-world]] for existing contracts. Associated project decisions and validation history are recorded separately in [[research:playpilot/20261231080810]] (an informational cross-reference).

The register contains **98 unique reference IDs**: **69 paper or author-record entries and 29 grouped official, standard or practitioner-document entries**. These are not 98 verified full-text papers. The original audited 95-ID register is retained historically; three consulted document families were added after that cutoff. One ID corresponds to a work or a grouped documentation family; aliases of the same source are not additional papers. R = considered research reference, P = prospective engineering candidate, E = related public implementation evidence. R does not establish that full text was available or that the work was reproduced; P is neither a committed requirement nor a measured result. A dash in DOI means not independently established here, not that no DOI exists. Unresolved metadata is explicitly marked provisional. Primary-author/publisher references take priority; source-specific numerical claims describe the original reported conditions, not PlayPilot performance. Do not copy paper prose, images, code, or proprietary assets.

## Findings

## 1. Primary research papers / author-hosted records
Columns: canonical ID | title — author, publication year | verified DOI | direct source | mechanism / scope limit | status.

### Geometry, terrain, vegetation, rendering
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| GEO-001 | Surface Simplification Using Quadric Error Metrics — Garland & Heckbert, 1997 | — | https://publications.ri.cmu.edu/surface-simplification-using-quadric-error-metrics | QEM simplification; protect attributes, boundaries and silhouette separately | R/P |
| GEO-002 | View-Dependent Refinement of Progressive Meshes — Hoppe, 1997 | — | https://hhoppe.com/proj/vdrpm/ | projected error; cited as future simplification context by #107, not implemented there; no automatic WebGPU portability | R/P |
| GEO-003 | Geometry Clipmaps: Terrain Rendering Using Nested Regular Grids — Losasso & Hoppe, 2004 | — | https://hhoppe.com/proj/geomclipmap/ | nested regular grids; external 40 GB US dataset, 100× compression, flight 60 fps in original implementation; not PP result | R; related E #91 |
| GEO-004 | Terrain Rendering Using GPU-Based Geometry Clipmaps — Asirvatham & Hoppe, 2005 | — | https://hhoppe.com/proj/gpugcm/ | GPU clipmap updates; portability and synchronization need validation | R; related E #91 |
| GEO-005 | Hierarchical Z-Buffer Visibility — Greene et al., 1993 | — | https://www.cs.princeton.edu/courses/archive/spr01/cs598b/papers/greene93.pdf | conservative occlusion hierarchy; opaque coverage and depth convention matter | R/P |
| VEG-001 | Real-Time Grass (and Other Procedural Objects) on Terrain — Papavasiliou, 2015 | — | https://jcgt.org/published/0004/01/02/ | terrain-controlled distribution; #106 bounded rooted tufts and #107 visibility context, not original tessellation/geometry-shader method | R; related E #106/#107 |
| VEG-002 | Instant Animated Grass — Habel et al., 2007 | — | https://www.cg.tuwien.ac.at/research/publications/2007/Habel_2007_IAG/ | virtual billboard ray tracing; trade geometry for fragment work | R/P |
| VEG-003 | Real-time Realistic Rendering and Lighting of Forests — Bruneton & Neyret, 2012 | 10.1111/j.1467-8659.2012.03016.x | https://doi.org/10.1111/j.1467-8659.2012.03016.x ; https://rex-radar.inria.fr/report/2012/maverick/uid83.html | near z-fields and distant shader maps; abstract/institution record, runtime not verified | R/P |
| VEG-004 | Billboard Clouds for Extreme Model Simplification — Décoret et al., 2003 | — | https://graphics.cs.yale.edu/publications/billboard-clouds-extreme-model-simplification ; https://groups.csail.mit.edu/graphics/pubs/cgg-2003.pdf | textured planar approximation; one model 5,138 polygons to 32 billboards, not FPS or bytes ratio | R/P |
| VEG-005 | Hashed Alpha Testing — Wyman & McGuire, 2017 | — | https://research.nvidia.com/labs/rtr/publication/wyman2017hashed/ | alpha coverage/noise; temporal stability must be measured | R/P |
| VEG-006 | Physically Guided Animation of Trees — Habel, Kusternig & Wimmer, 2009 | — | https://www.cg.tuwien.ac.at/research/publications/2009/Habel_09_PGT/ | wind coherence and distance bands; no extrapolation | R/P |
| VEG-007 | Responsive Real-Time Grass Rendering for General 3D Scenes — Jahrmann & Wimmer, 2017 | — | https://www.cg.tuwien.ac.at/research/publications/2017/JAHRMANN-2017-RRTG/ | scalable blade rendering; benchmark only on actual adapters | R/P |
| VEG-008 | Rendering Forest Scenes in Real-Time — Decaudin & Neyret, 2004 | — | https://diglib.eg.org/items/3c60ca3a-63b0-4a34-8e07-3bd2908aff7b | historical explicit #103 reference; coarse forest proxy related, not full method | R; related E #103 |
| VEG-009 | Rendering grass in real time with dynamic lighting — Boulanger, Pattanaik & Bouatouch, 2009 | 10.1109/MCG.2009.14 | https://pubmed.ncbi.nlm.nih.gov/19363956/ ; https://stars.library.ucf.edu/facultybib2000/1371/ ; https://doi.org/10.1109/MCG.2009.14 | distance-aware representation; #106 mesh and terrain material approximation, not the original lit volume slices or complete system | R; related E #106 |
| IMG-001 | A Survey of Temporal Antialiasing Techniques — Yang et al., 2020 | 10.1111/cgf.14018 | https://doi.org/10.1111/cgf.14018 | temporal history, reprojection; survey, no proof of PP TAA | R |
| IMG-002 | FLIP: A Difference Evaluator for Alternating Images — Andersson et al., 2020 | — | https://research.nvidia.com/publication/flip | image difference metric; supplement motion and ROI tests | R/P |
| ATM-001 | Precomputed Atmospheric Scattering — Bruneton & Neyret, 2008 | — | https://diglib.eg.org/items/0af15b7c-795a-4cca-97d3-4cc9b99126e4 | multi-scattering/precomputation; compare only under matching physical assumptions | R; related E #102 |
| ATM-002 | A Scalable and Production Ready Sky and Atmosphere Rendering Technique — Hillaire, 2020 | — | https://diglib.eg.org/items/8a3e5350-18b3-46bd-9274-3add5af88c75 | scalable atmospheric LUTs; not evidence PP uses full model | R; related E #102 |
| ATM-003 | Display of the Earth Taking into Account Atmospheric Scattering — Nishita et al., 1993 | — | https://ndlsearch.ndl.go.jp/books/R100000136-I1574231875716675456 | historical atmospheric scattering; metadata only, original full text not opened | R |

### Supplementary primary sources for named methods observed in code
These are newly consulted candidate primary references, not recovered historical citations. A named algorithm in code does not prove exact paper adoption or reproduce the paper's performance.
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| GEO-006 | Continuous Distance-Dependent Level of Detail for Rendering Heightmaps — Strugar, 2009 | 10.1080/2151237X.2009.10129287 | https://www.tandfonline.com/doi/abs/10.1080/2151237X.2009.10129287 ; https://github.com/fstrugar/CDLOD | terrain quadtree distance LOD, source name mapped to baked_world, not exact adoption | R |
| IMG-003 | Microfacet Models for Refraction through Rough Surfaces — Walter et al., 2007 | — | https://www.cs.cornell.edu/~srm/publications/EGSR07-btdf.html | GGX distribution; existing shader naming not proof of exact BSDF | R |
| IMG-004 | Understanding the Masking-Shadowing Function in Microfacet-Based BRDFs — Heitz, 2014 | — | https://jcgt.org/published/0003/02/03/ | Smith masking; evaluate normalization and conventions | R |
| IMG-005 | Practical Realtime Strategies for Accurate Indirect Occlusion — Jimenez et al., 2016 | — | https://research.activision.com/publications/archives/atvi-tr-16-01practical-realtime-strategies-for-accurate-indirect-occlusion | GTAO, reported 0.5 ms PS4 1080p in original conditions only, not PP | R |
| IMG-006 | Parallel-Split Shadow Maps for Large-Scale Virtual Environments — Zhang et al., 2006 | — | https://research.cuhk.edu.hk/en/publications/parallel-split-shadow-maps-for-large-scale-virtual-environments-2/ ; https://developer.nvidia.com/gpugems/gpugems3/part-ii-light-and-shadows/chapter-10-parallel-split-shadow-maps-programmable-gpus | cascades/splits; compare stability/cost, no current performance asserted | R |
| PHY-012 | Computer Experiments on Classical Fluids. I. Thermodynamical Properties of Lennard-Jones Molecules — Verlet, 1967 | 10.1103/PhysRev.159.98 | https://journals.aps.org/pr/abstract/10.1103/PhysRev.159.98 | original molecular integration; not cloth or spring-bone simulation validation | R |

### Animal / procedural articulation
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| ANI-001 | Realistic Modeling of Bird Flight Animations — Wu & Popović, 2003 | — | https://grail.cs.washington.edu/projects/flight/wu2003realistic.pdf | offline flight optimization, 3.8–6.7 s clips took 218–324 min on Pentium4 2.8 GHz, not realtime | R/P |
| ANI-002 | Mixed gaits in small avian terrestrial locomotion — Andrada et al., 2015 | 10.1038/srep13636 | https://pubmed.ncbi.nlm.nih.gov/26333477/ | five-species gait study; metadata/abstract only, no extrapolation | R |
| ANI-003 | Bipedal locomotion: effects of speed, size and limb posture in birds and humans — Gatesy & Biewener, 1991 | 10.1111/j.1469-7998.1991.tb04794.x | https://doi.org/10.1111/j.1469-7998.1991.tb04794.x | treadmill seven bird species 0.045–90 kg; speed/posture/duty factor, not universal animation | R/P |
| ANI-004 | Procedural locomotion of multilegged characters in dynamic environments — Karim, Gaudin, Meyer, Buendia & Bouakaz, 2013 (online 2012) | 10.1002/cav.1467 | https://doi.org/10.1002/cav.1467 | controller/gait/path/footprint modules; reported author system not PP | R/P |
| ANI-005 | Locomotion Skills for Simulated Quadrupeds — Coros, Karpathy, Jones, Reveret & van de Panne, 2011 | — | https://www.cs.ubc.ca/~van/papers/2011-TOG-quadruped/index.html | contact/gait control; requires species and motion calibration | R/P |
| ANI-006 | FABRIK: A fast, iterative solver for the Inverse Kinematics problem — Aristidou & Lasenby, 2011 | 10.1016/j.gmod.2011.05.003 | https://doi.org/10.1016/j.gmod.2011.05.003 ; https://andreasaristidou.com/publications/papers/FABRIK.pdf | position-based IK; joint constraints and foot contacts require independent tests | R/P |
| ANI-007 | Wing Rotation and the Aerodynamic Basis of Insect Flight — Dickinson, Lehmann & Sane, 1999 | 10.1126/science.284.5422.1954 | https://authors.library.caltech.edu/records/k0ywt-79d59 | measured insect aerodynamics are species/conditions dependent; metadata, not full text | R |

### Rigid-body dynamics / collisions / constraints
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| PHY-001 | I-COLLIDE: An Interactive and Exact Collision Detection System for Large-Scale Environments — Cohen et al., 1995 | — | https://www.cs.princeton.edu/courses/archive/spr01/cs598b/papers/cohen95.pdf | broad/narrow phases; oracle required | R/P |
| PHY-002 | A Fast Procedure for Computing the Distance Between Complex Objects in Three-Dimensional Space — Gilbert, Johnson & Keerthi, 1988 | — | https://graphics.stanford.edu/courses/cs164-09-spring/Handouts/paper_GJKoriginal.pdf | convex distance; penetration/manifold separate | R/P |
| PHY-003 | C2A: Controlled Conservative Advancement for Continuous Collision Detection of Polygonal Models — Tang et al., 2009 | — | https://graphics.ewha.ac.kr/projects/details/c2a/ | conservative continuous collision; eligible corpus and tolerances | R/P |
| PHY-004 | A Large Scale Benchmark and an Inclusion-Based Algorithm for Continuous Collision Detection — Wang, Ferguson, Schneider, Jiang, Attene & Panozzo, 2021 | 10.1145/3460775 | https://continuous-collision-detection.github.io/tight_inclusion/ ; https://continuous-collision-detection.github.io/tight_inclusion/CCD-benchmark-paper-350ppi.pdf | benchmark/robust CCD; no universal guarantee | R/P |
| PHY-005 | An Implicit Time-Stepping Scheme for Rigid Body Dynamics with Inelastic Collisions and Coulomb Friction — Stewart & Trinkle, 1996 | 10.1002/(SICI)1097-0207(19960815)39:15<2673::AID-NME972>3.0.CO;2-I | https://doi.org/10.1002/%28SICI%291097-0207%2819960815%2939%3A15%3C2673%3A%3AAID-NME972%3E3.0.CO%3B2-I | nonsmooth contact/friction; validate conditions | R/P |
| PHY-006 | XPBD: Position-Based Simulation of Compliant Constrained Dynamics — Macklin et al., 2016 | — | https://mmacklin.com/xpbd.pdf | compliance, timestep/iteration effects | R/P |
| PHY-007 | Small Steps in Physics Simulation — Macklin et al., 2019 | — | https://mmacklin.com/smallsteps.pdf | substeps versus iterations; evaluate equal time budget | R/P |
| PHY-008 | Detailed Rigid Body Simulation with Extended Position Based Dynamics — Müller et al., 2020 | — | https://diglib.eg.org/items/114b20b0-8543-4c54-bd04-42ee60c71946 | rigid XPBD; preserve backend contracts | R/P |
| PHY-009 | Augmented Vertex Block Descent — Giles, Diaz & Yuksel, 2025 | — | https://graphics.cs.utah.edu/research/projects/avbd/ | author RTX4090 110k blocks/4 iterations, 3.5 ms solver, 9.8 ms incl collision; no PP or full-frame claim | R |
| PHY-010 | Large Steps in Cloth Simulation — Baraff & Witkin, 1998 | — | https://publications.ri.cmu.edu/large-steps-in-cloth-simulation | implicit cloth, not current strand approximation | R/P |
| PHY-011 | Discrete Elastic Rods — Bergou et al., 2008 | — | https://www.cs.columbia.edu/cg/rods/index.html | bending/twisting, hair/tails/ropes; cost/testing | R/P |
| FLU-001 | Particle-Based Fluid Simulation for Interactive Applications — Müller, Charypar & Gross, 2003 | — | https://diglib.eg.org/items/fb9edf26-94b0-4302-8cfc-52632841cae7 | SPH local fluid; not global CFD default | R/P |
| FLU-002 | Position Based Fluids — Macklin & Müller, 2013 | — | https://blog.mmacklin.com/position-based-fluids/ | density constraint; volume/conservation tests | R/P |
| FLU-003 | Stable Fluids — Stam, 1999 | — | https://www.josstam.com/publications | publication index, stable advection does not imply conservation/accuracy | R |
| FLU-004 | Shallow-water simulation — exact title/year/authors pending verification | — | https://diglib.eg.org/items/d0320015-4b07-416b-8f41-047485c9f7f3 | lake-at-rest, positivity, volume; reader unavailable on recheck | R/P |
| FLU-005 | A Fast Variational Framework for Accurate Solid-Fluid Coupling — Batty, Bertails & Bridson, 2007 | — | https://www.cs.ubc.ca/~rbridson/docs/batty-siggraph2007-variationalcoupling.pdf | two-way coupling; explicitly separate cosmetic one-way approximation | R/P |

### Road networks and procedural settlements
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| CITY-001 | Procedural Generation of Roads — Galin et al., 2010 | 10.1111/j.1467-8659.2009.01612.x | https://diglib.eg.org/items/0aba12a9-bdbc-43a2-982c-5d1a9a43a2ba | anisotropic shortest path with terrain, water, obstacles; grading and geometry constraints | R/P |
| CITY-002 | Authoring Hierarchical Road Networks — Galin et al., 2011 | 10.1111/j.1467-8659.2011.02055.x | https://onlinelibrary.wiley.com/doi/abs/10.1111/j.1467-8659.2011.02055.x | non-Euclidean graph and merged junction paths; hierarchy | R/P |
| CITY-003 | Procedural Modeling of Cities — Parish & Müller, 2001 | 10.1145/383259.383292 | https://people.eecs.berkeley.edu/~sequin/CS285/PAPERS/Parish_Muller01.pdf | L-system, global goals/local constraints, lots and buildings | R/P |
| CITY-004 | Interactive Procedural Street Modeling — Chen, Esch, Wonka, Müller & Zhang, 2008 | 10.1145/1360612.1360702 | https://www2.cs.uh.edu/~chengu/Publications/streetModeling/street_modeling.html | tensor field guidance; author reasonable-complexity city <5 min plus 30–60 min manual fine tuning, not PP runtime | R/P |
| CITY-005 | Procedural Generation of Parcels in Urban Modeling — Vanegas et al., 2012 | 10.1111/j.1467-8659.2012.03047.x | https://diglib.eg.org/items/ce1eac67-658d-41b2-b937-15396114c1b2 ; https://www.cs.purdue.edu/cgvlab/www/resources/papers/Vanegas-Eurographics-2012-Procedural_Generation_of_Parcels_in_Urban_Modeling.pdf | OBB/skeleton subdivision, persistent edit mapping; lot access and geometry need tests | R/P |
| CITY-006 | Procedural Modeling of Buildings — Müller, Wonka, Haegler, Ulmer & Van Gool, 2006 | — | https://www.research-collection.ethz.ch/entities/publication/6c6b0884-3dce-408c-af17-48a1e699b588 | CGA hierarchical shape grammar, no proprietary assets | R/P |
| CITY-007 | Adaptive Precision Floating-Point Arithmetic and Fast Robust Geometric Predicates — Shewchuk, 1997 | — | https://www.cs.cmu.edu/~quake/robust.html | adaptive determinant signs, topology; f64 alone insufficient | R/P |
| CITY-008 | A Formal Basis for the Heuristic Determination of Minimum Cost Paths — Hart, Nilsson & Raphael, 1968 | 10.1109/TSSC.1968.300136 | https://ai.stanford.edu/~nilsson/OnlinePubs-Nils/PublishedPapers/astar.pdf | A* under explicit heuristic/graph conditions; use Dijkstra oracle | R/P |

### NPC / behavior / navigation
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| NPC-001 | Behavior Trees in Robotics and AI — Colledanchise & Ögren, 2017 preprint | — | https://arxiv.org/abs/1709.00084 | reactive hierarchical behavior composition, not complete NPC behavior | R/P |
| NPC-002 | Applying Goal-Oriented Action Planning to Games — Orkin, 2004 | — | https://cdn.aaai.org/Workshops/2004/WS-04-04/WS04-04-006.pdf | state/action/goal planning; bounded search, no universal optimum | R/P |
| NPC-003 | Near Optimal Hierarchical Path-Finding — Botea, Müller & Schaeffer, 2004 | — | https://webdocs.cs.ualberta.ca/~jonathan/PREVIOUS/Papers/ai.2004.html | HPA* author grid experiments up to 10× faster and within 1% path optimality, not PP layered nav result | R/P |
| NPC-004 | Reciprocal n-body collision avoidance — van den Berg et al., 2011 | — | https://gamma.cs.unc.edu/ORCA/publications/ORCA.pdf | cooperative disc/velocity constraints, not guaranteed with arbitrary acceleration or uncooperative agents | R/P |

### Caves / implicit geometry
| ID | Work | DOI | Source | Mechanism / limit | Status |
|---|---|---|---|---|---|
| CAVE-001 | Synthesizing Geologically Coherent Cave Networks — Paris, Peytavie, Guérin, Collon & Galin, 2021 | 10.1111/cgf.14420 | https://doi.org/10.1111/cgf.14420 ; https://perso.liris.cnrs.fr/apeytavi/website/publication/hal-03331697/ | cave topology/geology generation candidate; no PP validation | R/P |
| CAVE-002 | Procedural generation of 3D karst caves with speleothems — Franke & Müller, 2022 | 10.1016/j.cag.2021.10.002 | https://doi.org/10.1016/j.cag.2021.10.002 | procedural subterranean geometry; no physical geology fidelity claim | R/P |
| CAVE-003 | Cellular Automata for Real-Time Generation of Infinite Cave Levels — Johnson et al., 2010 | — | https://pure.itu.dk/en/publications/cellular-automata-for-real-time-generation-of-infinite-cave-level/ | 2D CA only; not 3D connectivity proof | R/P |
| CAVE-004 | Procedural Generation of 3D Caves for Games on the GPU — Mark et al., 2015 | — | https://lup.lub.lu.se/record/5464981 | 3D caves; GPU author implementation not PP or WebGPU | R/P |
| CAVE-005 | Marching Cubes: A High Resolution 3D Surface Construction Algorithm — Lorensen & Cline, 1987 | 10.1145/37402.37422 | https://dl.acm.org/doi/10.1145/37402.37422 | scalar density isosurface; ambiguities and seams require explicit handling | R/P |
| CAVE-006 | The Asymptotic Decider — Nielson & Hamann, 1991 | — | https://cgl.ethz.ch/teaching/scivis_common/Literature/TheAsymptoticDecider.pdf | shared-face ambiguity resolution; degeneracies need tests | R/P |
| CAVE-007 | Efficient Implementation of Marching Cubes' Cases with Topological Guarantees — Lewiner et al., 2003 | — | https://thomas.lewiner.org/pdfs/marching_cubes_jgt.pdf | MC33 topology consistency; same canonical samples | R/P |
| CAVE-008 | Dual Contouring of Hermite Data — Ju et al., 2002 | 10.1145/566654.566586 | https://doi.org/10.1145/566654.566586 | sharp feature preservation and QEF; manifold/degenerate guarantees not presumed | R/P |
| CAVE-009 | The Transvoxel Algorithm — Lengyel, 2010 | — | https://transvoxel.org/ | transition cells across mixed resolutions; defer until equal-resolution seam proof | R/P |

## 2. Developer documentation, standards, course / engineering references (not primary peer-reviewed papers)
| ID | Title / maintainer / year | Direct source | Mechanism / limitations | Status |
|---|---|---|---|---|
| DOC-001 | meshoptimizer — zeux, rolling | https://github.com/zeux/meshoptimizer | cache/fetch, LOD, codecs; typical optimized index stream 1–1.2 B/tri vs raw u16 6 B/tri, sparse LOD may ~2 B/index; not whole asset or GPU memory | R/P |
| DOC-002 | KTX2 / Basis Universal — Khronos 2021 | https://www.khronos.org/news/press/khronos-ktx-2-0-textures-enable-compact-visually-rich-gltf-3d-assets ; https://github.com/KhronosGroup/glTF/blob/main/extensions/2.0/Khronos/KHR_texture_basisu/README.md ; https://github.com/KhronosGroup/3D-Formats-Guidelines/blob/main/KTXArtistGuide.md | texture memory and supported formats; actual fallback needed | R/P |
| DOC-003 | glTF 2.0, Khronos + EXT_mesh_gpu_instancing | https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html ; https://github.com/KhronosGroup/glTF/blob/main/extensions/2.0/Vendor/EXT_mesh_gpu_instancing/README.md ; https://www.khronos.org/gltf/pbr | standard transforms/skin/STEP/PBR/instances; not exact PP binary format | R; related E #82/#100 |
| DOC-004 | WebGPU — W3C 2026 CRD / rolling | https://www.w3.org/TR/2026/CRD-webgpu-20260521/ ; https://www.w3.org/TR/webgpu/ | optional GPU timers and indirect-first-instance, no assumed mesh shaders | R/P |
| DOC-005 | Toward Photorealism in Virtual Botany — Whatley, GPU Gems 2, 2005 | https://developer.nvidia.com/gpugems/gpugems2/part-i-geometric-complexity/chapter-1-toward-photorealism-virtual-botany | practical vegetation workflow | R |
| DOC-006 | Computing Alpha Mipmaps — Castaño, date pending | https://www.ludicon.com/castano/blog/articles/computing-alpha-mipmaps/ | alpha coverage across mips; cutoff/discrete terminal mips | R/P |
| DOC-007 | Impostor Baker — Epic UE5.9 | https://dev.epicgames.com/documentation/unreal-engine/impostor-baker-plugin-in-unreal-engine | example 8 tri/9 vertices vs 72/81; 144 capture views in Fortnite; 3-view/mobile one sample; expensive parallax; not PP metrics | R/P |
| DOC-008 | SpeedTree Runtime SDK 10 LOD and culling — Unity | https://docs.unity.com/en-us/speedtree-runtime-sdk/10/level-of-detail ; https://docs.unity.com/en-us/speedtree-runtime-sdk/10/culling-and-population-procedure | leaf/branch transitions and per-view culling; #107 related conservative visibility context, not SpeedTree integration | R; related E #107 |
| DOC-009 | Impostor Creator — UNIGINE, rolling | https://developer.unigine.com/en/docs/latest/editor2/tools/impostors_creator/?lang=en&subnavSort=none&subnavView=brief | depth/atlas options; not license to copy content | R/P |
| DOC-010 | World Partition HLOD / Nanite-enabled Content — Epic, rolling | https://dev.epicgames.com/documentation/unreal-engine/world-partition-hierarchical-level-of-detail-in-unreal-engine ; https://dev.epicgames.com/documentation/unreal-engine/working-with-naniteenabled-content | proxy merging, vegetation aggregate/overdraw; no Nanite portability claim | R/P |
| DOC-011 | Vegetation Procedural Animation and Shading in Crysis — GPU Gems 3, 2007 | https://developer.nvidia.com/gpugems/gpugems3/part-iii-rendering/chapter-16-vegetation-procedural-animation-and-shading-crysis | coherent wind and leaves; test own shader cost | R/P |
| DOC-012 | Physically Based Modeling course — Witkin/Baraff | https://www.cs.cmu.edu/~baraff/sigcourse/ | analytical dynamics and constraints | R |
| DOC-013 | Solver2D; Simulation Islands; Determinism — Catto, 2023–24 | https://box2d.org/posts/2024/02/solver2d/ ; https://box2d.org/posts/2023/10/simulation-islands/ ; https://box2d.org/posts/2024/08/determinism/ | solver comparison, independent islands, determinism; 2D observations not 3D guarantee | R/P |
| DOC-014 | Dam Break — Clawpack/PyClaw | https://www.clawpack.org/gallery/pyclaw/gallery/dam_break.html | reference example, positivity/volume tests | R/P |
| DOC-015 | Vehicle Terrain — Project Chrono | https://api.chrono.projectchrono.org/vehicle_terrain.html | terrain interface concepts; no vehicle module presence inferred | R |
| DOC-016 | ASAM OpenDRIVE v1.9.0, 2026 — ASAM | https://publications.pages.asam.net/standards/ASAM_OpenDRIVE/ASAM_OpenDRIVE_Specification/v1.9.0/specification/09_geometries/09_02_road_reference_line.html | reference-line geometry and lane links; optional conceptual reference, not a format adoption | R/P |
| DOC-017 | 3D Tiles 1.1 — OGC, 2023 | https://docs.ogc.org/cs/22-025r4/22-025r4.html | HLOD geometric error, bounds, refinement, SSE; not a required wire format | R/P |
| DOC-018 | Recast Navigation introduction / Detour navmesh — project docs, rolling | https://recastnav.com/md_Docs_2__1__Introduction.html | multispan and off-mesh links; compatibility reference not proof of full embedded Recast | R/P |
| DOC-019 | StateTree / Smart Objects / AI Perception / Mass Gameplay — Epic, rolling | https://dev.epicgames.com/documentation/en-us/unreal-engine/overview-of-state-tree-in-unreal-engine ; https://dev.epicgames.com/documentation/unreal-engine/smart-objects-in-unreal-engine-overview ; https://dev.epicgames.com/documentation/en-us/unreal-engine/ai-perception-in-unreal-engine ; https://dev.epicgames.com/documentation/en-us/unreal-engine/overview-of-mass-gameplay-in-unreal-engine | layered behavior, affordances, perception, simulation/representation LOD; not adoption or licensed content | R/P |
| DOC-020 | Fix Your Timestep! — Fiedler, practitioner article | https://gafferongames.com/post/fix_your_timestep/ | bounded fixed timestep, accumulator; avoid spiral of death | R/P |
| DOC-021 | Generating Complex Procedural Terrains Using the GPU — Geiss, GPU Gems 3, 2007 | https://developer.nvidia.com/gpugems/gpugems3/part-i-geometry/chapter-1-generating-complex-procedural-terrains-using-gpu | implicit density and mesh generation; no assumption of geometry shaders on WebGPU | R/P |
| DOC-022 | Precomputed Atmospheric Scattering implementation derivation — Bruneton, author docs | https://ebruneton.github.io/precomputed_atmospheric_scattering/atmosphere/functions.glsl.html | explicitly cited in PR #102; not full adoption | R; related E #102 |
| DOC-023 | Advanced Character Physics — Jakobsen, 2001 | https://www.gamedeveloper.com/programming/advanced-character-physics | developer application of positional constraints; separate from PHY-012 original molecular dynamics | R |
| DOC-024 | Inertialization: High Performance Animation Transitions — Bollo, GDC 2018 | https://gdcvault.com/play/1025165/Inertialization-High-Performance-Animation-Transitions | animation transition technique, existing named method not verified exact paper adoption | R |
| DOC-025 | Simple Stupid Funnel Algorithm — Mononen, 2010 | https://digestingduck.blogspot.com/2010/03/simple-stupid-funnel-algorithm.html | author engineering walkthrough for portal funnel; validate actual path geometry | R |
| DOC-026 | Rendering Countless Blades of Waving Grass — Pelzer, GPU Gems, 2004 | https://developer.nvidia.com/gpugems/gpugems/part-i-natural-effects/chapter-7-rendering-countless-blades-waving-grass | clustered blades and wind; #106 explicit inspiration for procedural tuft mesh, not textured cluster representation or copied code | R; related E #106 |
| DOC-027 | Effective Water Simulation from Physical Models — Finch, GPU Gems, 2004 | https://developer.nvidia.com/gpugems/gpugems/part-i-natural-effects/chapter-1-effective-water-simulation-physical-models | #110 summed wave normal derivative context, not original geometry displacement or normal texture | R; related E #110 |
| DOC-028 | Physically Based Rendering, fourth edition, Specular Reflection and Transmission — Pharr, Jakob, Humphreys | https://pbr-book.org/4ed/Reflection_Models/Specular_Reflection_and_Transmission ; third edition water IOR alias https://pbr-book.org/3ed-2018/Reflection_Models/Specular_Reflection_and_Transmission | #110 dielectric Fresnel/IOR context, not full transmission | R; related E #110 |
| DOC-029 | Cascaded Shadow Maps — Microsoft Learn | https://learn.microsoft.com/windows/win32/dxtecharts/cascaded-shadow-maps | #112 cascade blend bands and filter/projection padding context, not copied implementation | R; related E #112 |


### Recovered source provenance

The bounded public audit at main `79a2048d9743f331641c86b3150da3b8b17a60a9` covered 41 tracked .spec/docs/README documents, 119 targeted source/workflow files and PR body metadata through #104. It found no prior tracked research directory, and found explicit historical paper/reference citations in PR [#102](https://github.com/modootoday/playpilot/pull/102) (Bruneton and Neyret 2008 / author implementation derivation, Hillaire 2020) and [#103](https://github.com/modootoday/playpilot/pull/103) (Bruneton and Neyret 2012, Decaudin and Neyret 2004, Hoppe, GPU Gems virtual botany): six work/reference families; DOC-022 is an implementation alias of ATM-001. The other entries are research candidates or conceptual method mappings, not established historical citations in earlier development. No exhaustive claim about every private conversation or unseen source. Subsequent [#106](https://github.com/modootoday/playpilot/pull/106) explicitly cites VEG-001, VEG-009 (DOI alias), and DOC-026. [#107](https://github.com/modootoday/playpilot/pull/107) explicitly cites DOC-008 and VEG-001 as method context, and GEO-002 as future context only. These are already registered source families, not additional works or reproduced algorithms. The 19 additional candidate families for density and HLOD are separately registered in [[research:playpilot/20261231094801]]; the original 95-ID accounting and audit cutoff are historical. Later #108 cites VEG-001, VEG-009 and DOC-026 as related tuft-shape context, #109 cites DHLOD-001/002 from the separate addendum, #110 cites new DOC-027/028, #111 cites existing DOC-021, #112 cites existing IMG-006 and new DOC-029, and #113 cites CITY-001 as roadmap context (not an implemented route planner). #114–117 add no new explicit reference families. The current register has 98 IDs; the separate 19-family density addendum is not duplicated.

Examples of method names in code, not evidence of historical paper adoption: FABRIK and Verlet/inertialization in pp-anim; A*, funnel and velocity-obstacle variant in pp-nav; GGX/Smith and Rayleigh/Henyey-Greenstein in pp-render; geo clipmaps and CDLOD in pp-world; glTF 2.0 in pp-cook. The implementation and validation ledger is separately grounded in actual PRs. In particular, current aerial perspective is a flat path-averaged single-scattering approximation, projected tree proxies are not billboard clouds or full multiscale canopy lighting, and bounded vista grass geometry and approximate terrain material cover are now implemented in #106, and conservative vista grass frustum selection in #107. Higher apparent grass density, deeper forest representation, HLOD, NPCs, cities and caves remain candidate improvements. Individual distant grass visibility is not universally established.

### Unresolved bibliography and boundaries

FLU-004 title/year/authors are unverified, and the linked reader was unavailable on recheck. Treat it as a provisional reference target; do not cite a numerical or title claim from it. Exact dates for DOC-006 and some rolling product documentation are not established. Metadata-only records are marked as such. Prior mentions of Epic pose warping, ACL, significance budgets, NASA lift/drag and PBRT phase functions have no established exact reviewed versions in this bounded source set; retrieve and verify before assigning citations. No reference implies a new dependency, source or asset import, platform-support promise, release, or license change.
