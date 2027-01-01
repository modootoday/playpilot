---
id: sot:playpilot/aaa-development-organization
title: AAA-oriented engine and demo development organization
status: active
created: 2027-01-01T16:00:00Z
updated: 2027-01-01T16:00:00Z
owners: [role:engine-owner]
tags: [organization, responsibilities, engine-first, demo, quality, governance]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-intent
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - sot:playpilot/agent-governance
    - sot:playpilot/ai-provider-isolation
    - sot:playpilot/agy-automated-development
    - sot:playpilot/public-surface
    - sot:playpilot/release-and-versioning
---

# AAA-oriented engine and demo development organization

Version 0.1.0. Target functional organization for PlayPilot engine capability and an original high-fidelity playable vertical slice. Adopting the organization document establishes responsibility definitions only, not actual recruitment, activated agent identities, access rights, additional provider ownership, spending, release authority, or a guaranteed AAA commercial game's scope, schedule, fidelity or certification.

## Rule

### 1. Purpose, capacity and authority

1. Organize exactly five working teams of six positions each: one working lead and five specialist roles per team, making 5 leads + 25 specialists = 30 positions. These are target role definitions, not an assertion that 30 people or agents are staffed or simultaneously available. No additional executive, deputy, producer, QA, outsourced or support headcount is assumed.
2. The repository owner remains product sponsor and existing approval authority, outside the 30-position operating design unless the owner explicitly occupies one of the named positions. No role assignment confers credentials or authority to act externally.
3. Engine-first separation is binding: reusable Rust engine mechanisms remain game-agnostic in `crates/pp-*`; offline generic cooking lives in `tools/pp-cook`; original game-specific progression, authored world/populations/art/characters and playability validation stay in isolated `samples/`. Ring 0 through 4 dependencies and backend/C-ABI seams remain as in [[sot:playpilot/crate-architecture]]. In particular, `pp-render` and `pp-world` do not import each other; Ring-4 consumers bridge them through accepted contracts.
4. AAA-oriented engineering and visual fidelity are targets for a bounded polished original vertical slice. Full AAA content volume, platform certification, market-ready release, broad performance, complete physics/ecology, hiring, costs and delivery dates remain separate decisions and cannot be inferred from this chart.

### 2. Thirty positions and primary accountabilities

A role has one primary team and one accountable work area. Secondary collaboration is expected but does not create a second primary path owner or unleased writer.

| ID | Position | Primary output / accountability |
|---|---|---|
| **E1-01** | Technical Director / Engine Lead | Working lead; reusable runtime architecture, ring and seam review, exact interface handoffs, engine acceptance. |
| E1-02 | Core Runtime, ECS and Memory Engineer | `pp-base`, `pp-ecs`: numeric contracts, handles, allocators, ECS data ownership, transforms and lifecycle. |
| E1-03 | Physics and Simulation Engineer | `pp-physics`: generic contacts, query/collision/constraint models and reproducible numerical tests; backend seam. |
| E1-04 | Platform, RHI and API Engineer | `pp-rhi`, `pp-io`: native/WASM adapter boundaries, GPU resources, window/input/platform HAL and generic I/O. |
| E1-05 | Jobs, Determinism and Scripting Engineer | `pp-jobs`, `pp-script`: scheduling, fixed-tick/replay execution, safe Luau host seam, memory/time/fault budgets. |
| E1-06 | Asset Runtime and Diagnostics Engineer | `pp-assets`: GUID/pack reader and runtime cache/residency contracts, common diagnostics; interface with cooker and editor. |
| **E2-01** | Graphics Director / Rendering Lead | Working lead; generic graphics architecture, visual standard and measured device budgets; approves renderer-side technical acceptance. |
| E2-02 | GPU and Render Graph Engineer | `pp-render`: generic frame/pass scheduling, pipeline/resource binding and readback; RHI interface with E1-04. |
| E2-03 | Lighting, Atmosphere and Shadow Engineer | `pp-render`: light/sky/fog/shadow and HDR/finite controls, measurable rendering transitions. |
| E2-04 | Geometry, LOD and Visibility Engineer | `pp-render`: representation, culling, draw batching, geometry quality and GPU-side streaming interfaces. |
| E2-05 | Material and Technical Environment Artist | `pp-render`: generic material/shader and vegetation representation; reusable technical fixtures and art-facing contracts, not sample-specific population authority. |
| E2-06 | VFX and Graphics Performance Engineer | `pp-render`: effects/particles/postprocessing, reproducible per-pass profiling and optimization; independently verified by P1. |
| **W1-01** | World Director / Environment Lead | Working lead; canonical world data and authored landscape quality, terrain/biome/population and level-scope governance. |
| W1-02 | Procedural Terrain and Hydrology Engineer | `pp-world`: generic terrain fields, topology, water/cave representation and numerical invariants; sample terrain inputs isolated. |
| W1-03 | Settlement, Road and Land-use Systems Engineer | `pp-world`: generic spatial corridors/partition/route substrate, canonical deterministic keys; sample-specific settlement/road layout. |
| W1-04 | Vegetation and Ecosystem Technical Designer | `pp-world`: generic population and streaming/readiness mechanisms; sample-specific biome distributions, forest/meadow/litter authoring and actual coverage tests. |
| W1-05 | Environment and Prop Artist | Sample original environmental assets/material inputs, modular structures and prop/landmark placement; works within tool and renderer budgets. |
| W1-06 | Level Design and World Authoring Specialist | Sample authored traversal routes, coherent environment composition, obstacle/terrain data and tool workflow acceptance; hands reusable tool requests to P1. |
| **G1-01** | Gameplay Director / Systems Lead | Working lead; coherent player experience, civilian NPC and character interaction, playability acceptance and game-specific systems. |
| G1-02 | Player and Gameplay Systems Engineer | Sample player controller, movement, interaction and gameplay state; uses generic E1/G1 engine contracts, no hard-coded title logic in engine. |
| G1-03 | NPC AI and Navigation Engineer | `pp-nav`: generic path, navigation and bounded civilian behavior primitives; authored sample NPC schedules/interactions/replays separate. |
| G1-04 | Animation, IK and Rig Technology Engineer | `pp-anim`: generic skeletal motion, pose/IK and secondary motion; sample character/animal playback and validation integration. |
| G1-05 | Character Artist and Animator | Original sample models/rigs/animation and technical art, provenance, shape/LOD budget and locomotion acceptance with G1-04/E2. |
| G1-06 | Interaction, Systems and Narrative Designer | Sample authored civilian interactions, story/quests, progression, encounter-free environmental/player goals, usability and reproducible gameplay acceptance. |
| **P1-01** | Executive Producer / Demo Integration Lead | Working lead; vertical-slice delivery, team dependency queue, quality/readiness checkpoint, product and release evidence coordination; not automatic merge or publish authority. |
| P1-02 | Editor, Cooker and Build Pipeline Engineer | `pp-editor`, `tools/pp-cook`, generic CLI/player/editor tools and build/CI plumbing; interface with E1-06 formats; release evidence preparation only. |
| P1-03 | Independent QA and Replay Engineer | Independent functional/numerical acceptance, test oracle and regression/replay artifacts, proof coverage review and STOP for unmet criteria. |
| P1-04 | Platform, Performance and Accessibility QA Engineer | Independent native/optional browser/platform compatibility and measured frame/cost/visual/input/accessibility validation, resource/provenance checks. |
| P1-05 | UI/UX and Demo Experience Designer | Sample HUD and user experience, demo/showcase integration and site presentation/copy; technical build with P1-02. |
| P1-06 | Audio Systems and Sound Designer | `pp-audio`: generic spatial DSP/mixer/backend and tests; original sample audio content, authored events and integration/listening controls. |

Each bold row is one working lead. Each team has exactly six rows. Leads retain implementation/review work when needed but assign independent reviewers when authoring. P1-02 carries a broad tools+pipeline scope intentionally; do not assume concurrent capacity for unrelated editor, cooker and release overhauls. The P1 lead coordinates delivery workload and E1-06 owns runtime pack reading, so critical tool/runtime work can be sequenced without duplicating primary ownership. P1-06 owns both generic audio and sample audio content with an explicit engine/sample boundary. W1-05 and W1-06 are the environment art/level capacity; G1-05 is the dedicated character art/animation capacity; G1-06 combines systems/narrative design, P1-05 combines UX/demo presentation and P1-06 combines audio engineering/content. P1-03 and P1-04 remain two independent QA positions, not extra content labor. No separate full cinematic, voice-over, music production, localization, online services, security team, marketing, console certification or large narrative studio is assumed. Sequence broad roles instead of scheduling simultaneous overhauls; scope down cinematics and other nonessential production until actual capacity and the vertical slice are established.

### 3. Repository responsibility map

Functional assignments below supplement path leases and do not replace current provider or branch policy. All 14 engine crates are assigned exactly once at primary-accountability level.

| Primary team/role | Existing path | Expected responsibility and boundary |
|---|---|---|
| E1-02 | `crates/pp-base/**`, `crates/pp-ecs/**` | Ring 0/1 core and data/runtime contracts. |
| E1-03 | `crates/pp-physics/**` | Ring 2 generic physics and typed backend seam. |
| E1-04 | `crates/pp-rhi/**`, `crates/pp-io/**` | Ring 2 platform/RHI/native/WASM and I/O seam. |
| E1-05 | `crates/pp-jobs/**`, `crates/pp-script/**` | Ring 1 jobs, Ring 2 sandbox runtime. |
| E1-06 | `crates/pp-assets/**` | Ring 1 pack/codec reader and asset runtime. |
| E2-01 | `crates/pp-render/**` | Ring 3 generic renderer, assigns a sole implementer E2-02 through E2-06 per slice. |
| W1-01 | `crates/pp-world/**` | Ring 3 generic world, one designated W1-02 through W1-04 writer per slice. |
| G1-03 | `crates/pp-nav/**` | Ring 2 generic navigation including ABI where authorized. |
| G1-04 | `crates/pp-anim/**` | Ring 2 generic animation and rig mechanisms. |
| P1-02 | `crates/pp-editor/**`, `tools/pp-cook/**` | Ring 4 native player/editor/CLI and offline cooker; generic external-project bridge, not title-specific scene data. |
| P1-06 | `crates/pp-audio/**` | Ring 2 generic audio, platform adapter behind seam. |
| P1-01 | `samples/pbr-showcase/**`, `samples/souls-sandbox/**` | Ring 4 sample integration; W1/G1/P1 content and E2 technical fixture contributions assigned by exclusive file/subsystem leases, P1-01 accountable for integration and exact playable deliverable. |
| P1-02 | `site/**`, `.github/**`, `scripts/**`, `docs/**`, `.spec/evidence/**`, `third_party/**` | Technical delivery, build, documentation and asset provenance; P1-05 authored experience/public content, P1-03/04 review. No authority to alter governing files or publish. |
| E1-01 and P1-01 coordination | Root manifests/lockfile/toolchain, `.spec/`, `.agents/`, provider routers, root OSS policy | Existing repository-owner/integrator authority only; this functional map assigns review coordination not duplicated primary ownership, write rights or state changes. A1/A2 gates and Specfold source rules stay binding. |

Observed sample named components include `samples/souls-sandbox/src/open_world.rs` (W1 authored space), `game/combat_live.rs` (G1 gameplay and simulation bridge), `game/renderer_bridge.rs` (E2 presentation handoff inside sample integration lease), `game/world_builder.rs` (W1 authored scene and P1 tool integration), and `game/mod.rs` (P1 sample native/web entry and shared test integration). These are not exclusive new provider path boundaries; P1-01 coordinates one writer per affected file and independent verifier before merge. A source contract change must go through owning engine team in accepted dependency order; title-specific logic stays at sample boundary.

### 4. Decision rights and RACI

R = performs work under an assigned lease; A = accountable for domain correctness, exactly one lead per artifact; C = consulted before a contract change; V = independent verifier; I = informed. Domain acceptance is distinct from integration authority and owner approval. The five leads form a coordination council as existing role time, not additional headcount.

| Deliverable | E1 | E2 | W1 | G1 | P1 | Owner |
|---|---|---|---|---|---|---|
| Engine runtime/seam/format-reader contract | A/R | C | C | C | V/C | I or required A1/A2 approval |
| Generic visual/rendering contract | C | A/R | C | C | V | I or required approval |
| Canonical world/data/population contract | C | C | A/R | C | V | I or required approval |
| Nav/animation/playability/interaction contract | C | C | C | A/R | V | I or required approval |
| Cooker/editor/CI, exact playable demo, release evidence | C | C | C | C | A/R | Existing final approval where applicable |
| Audio mechanism/content acceptance | C | C | C | C | A/R (P1-06; P1-03/04 independent) | I or required approval |
| Actual A0 integration | C | C | C | C | V/coordination | Existing governance; only current authorized P-codex integrator executes |
| Normative A1 / consequential A2 actions | C | C | C | C | V/coordination | Existing owner gate; no substitute team approval |

P1-03/04 can independently STOP a change with failed, missing, stale or unverified acceptance evidence. They do not waive criteria. If either is the author, a separate qualified reviewer outside the writing role must verify. Role assignment does not appoint a new integrator, alter repository authorization, reactivate other providers, revive inactive branches, approve payments, authorize deployment, or create any release entitlement.

### 5. Cross-team handoffs (examples)

- E1-06 -> P1-02 -> E2/W1/G1: versioned generic pack/asset contracts and independent reader/writer fixtures; cooker produces validated reproducible packs, runtime resolves typed assets; invalid/corrupt input and ownership/ref-count/release controls, actual source and independently verified artifact hashes.
- W1 -> E2/G1: canonical world root keys, masks/heights/committed revision, terrain and navigation inputs. E2 consumes immutable positions to choose appearance and budgets; G1 consumes authoritative route/terrain state. Neither changes root IDs or gameplay topology from render LOD. A forest stand's crown projection, eye geometry, screen pixels and detected field support are distinct measurements.
- G1 -> E1/P1: sample interaction/replay steps, civilian route and animation state, precise tick and failure seed. E1 maintains reusable physics/scripting invariants, G1 validates actual behavior in sample. P1-03 independently checks failure reproduction/negative control.
- E2/G1/W1 -> P1-02/03/04: original/licensed model/rig/material/audio/scene inputs, actual device and budgets, matched camera/time screenshots, explicit field/geometry and visibility controls. P1 proves asset cook/build/boot/sample execution and measured regressions; separate hardware runtime and public delivery verification.
- P1-06 <- G1/W1: typed authored ambient/interaction events and environmental state. Generic audio mixing/spatial response stays in `pp-audio`, title cues stay in samples. P1-04 validates actual audio output where available; headless buffer tests alone do not establish listening quality.

Each handoff packet contains task ID, role/team, exact base/head/tree and leased paths, observed need or independent strict RED, expected artifact and falsification criteria, typed input/output contracts, units/precision/masks/seed, measured budget and limits, actual commands/exit code/artifact SHA, independent verifier, unresolved risks and applicable approval class. Existing previous expectations remain unchanged unless exact separately approved replacements follow causal evidence. Preserve original failed and diagnostic evidence; no success relabeling or test bypass.

### 6. Work cadence, release and scope

Use a single integration queue, one writer per leased path, disjoint independent research/design where possible, and working lead review before independent verification. Small active backlog per team, daily asynchronous status on exact scope/evidence/blockers, weekly integrated playable vertical-slice review, and release readiness checkpoint only on actual evidence. Current maximum of three open PRs and protected squash-only strict main remain binding. Role labels do not create 30 parallel tool slots or widen active provider permissions.

Follow existing Specfold context/check/guard, branch naming, conventional commits, game-agnostic dependency rings, headless 60 Hz simulation, f64 world/f32 camera-relative rendering, typed C-ABI seams, sandbox budgets, approved source and permissive license/CC0 test-asset rules. Keep all tracked text English. User-facing conversation language is Korean under existing SoT.

Recommended initial vertical slice: one original playable environment loop with meadow, forest edge/core, path and small settlement; a bounded player controller and civilian NPC interactions/schedules, coherent UI/environmental sound, authorable reproducible cooked packs and deterministic save/load/replay. Optional cave only if core route and data integrity prove. Avoid simultaneous expansion into full AAA world volume, exhaustive creature ecosystems, cinematic/narrative breadth, network services, certification or every research candidate. No rendering/gameplay claims beyond measured scope.

Stage gates: preproduction -> reproducible prototype -> integrated vertical slice -> measured performance/stability -> release candidate/soak -> separately authorized release. Every stage requires exact artifacts and acceptance evidence, not calendar completion or number of papers. Default headless tests remain required; native GPU/audio/device and browser tests are separate opt-in evidence. Current historical architecture/release contracts and pre-release compatibility rules govern changes even where unnecessary legacy can be removed. No unrelated normative changes or current feature amendments are authorized by this document.

A0, A1, A2 authority remains exactly governed by [[sot:playpilot/ai-provider-isolation]], [[sot:playpilot/agy-automated-development]], and [[sot:playpilot/release-and-versioning]]. P-codex remains sole active repository owner and authorized A0 integrator; A1 requires owner review, A2 requires explicit owner sign-off. No direct main push. Integrator must independently verify exact reviewed head/current base, current full required gates, protected checks and zero unresolved regression/private-leak defect. Do not change prior test thresholds or hashes without separate exact approval. A failed required check blocks; a separately authorized same-head retry, if permitted under existing process, retains the failed evidence and must produce actual required success. Deployment/delivery verification is separate from browser/device execution and release authority. No unverified FPS/VRAM/AAA parity statements.

## Why

The organization balances two reusable engineering functions (engine foundation, graphics) with two world/game content functions (world, gameplay) and one integrated tools/production/quality function. The current repository already exposes distinct engine layers, sample bridges and a cooker/editor/public delivery path. Dedicated world/game roles avoid burying user-visible experience in a purely subsystem-driven team; explicit core/tool/audio ownership prevents uncovered dependencies. An independent QA function reduces self-verification risk without doubling every specialist. This is a proposed role model selected for a small original vertical slice, not evidence of the staffing or internal organization of any third-party studio.

Role specialization reference context (first-party public role and workflow descriptions, not staffing benchmarks or adopted dependencies): Ubisoft [game job roles](https://www.ubisoft.com/en-us/company/careers/locations/articles/our-job-roles), Epic [career paths](https://www.epicgames.com/site/earlycareers/career-paths), Epic [test automation](https://dev.epicgames.com/documentation/unreal-engine/horde-test-automation-tutorial-for-unreal-engine?lang=en-US), Epic [performance profiling](https://dev.epicgames.com/documentation/unreal-engine/introduction-to-performance-profiling-and-configuration-in-unreal-engine), FromSoftware's official [role descriptions](https://careers.fromsoftware.jp/jp/job_desc.html) and [production process](https://careers.fromsoftware.jp/jp/howtomake.html), Unity's official [real-time production cycle](https://learn.unity.com/tutorial/the-real-time-production-cycle) and [milestones](https://learn.unity.com/course/design-and-publish-your-original-game-unity-usc-games-unlocked/unit/milestones), and FromSoftware's CEDEC [open-field development session](https://cedec.cesa.or.jp/2022/session/detail/193.html). These sources motivate specialization and integrated validation only. The exact 30-position allocation is PlayPilot's own design choice under the owner's headcount constraint.

## Verification

1. Count exact role IDs: E1, E2, W1, G1, P1 each has 01 lead + 02-06 specialists, unique total30 and no hidden additional seats; all 14 engine crates + cooker + sample/editor/player/site responsibility mapped once at primary level. Roles do not modify current provider ownership or merge authority.
2. Verify current owning SoTs, source contracts, path map and protected branch/approval governance remain unmodified by adoption. No external action, role credential, hiring or release is represented as executed.
3. For organizational document integration: exact owner-approved A1 review, `specfold context <path>`, `specfold check`, `specfold guard`, `git diff --check`, `git diff --cached --check` actual exit0 and valid English canonical links. No code-test success implied by organizational document alone.
4. For code changes continue existing exact local cumulative gates (including `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, strict Web target lint, `cargo test --workspace`, feature-specific native/GPU/editor/ABI/physics/audio/navigation controls, actual explicit fixture handoff, dependency/license gates and headless smokes); preserve exact historical expectations and measured fixture artifacts. Actual required hosted CI/CodeQL/Arks terminal SUCCESS and exact current reviewed head/base under existing owner requirements; no neutral/skipped substitutions.
5. For demo/integration claims require artifact-bound independent actual observations: reproducible native/render/cook/boot/run behavior, same-source numerical and visual controls, measured target device budgets including resource lifecycle (tracked bytes not total VRAM), authored provenance, accessibility and human game-feel separated from automation. Optional browser/device/audio output is not verified unless actually exercised. Public delivery and release sign-off remain separate current-authority gates.
