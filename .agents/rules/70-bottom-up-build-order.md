# Bottom-up build order

Implement **inner -> outer** along the acyclic dependency rings defined in [[sot:playpilot/crate-architecture]]:

1. Ring 0: `pp-base`
2. Ring 1: `pp-jobs`, `pp-ecs`, `pp-assets`
3. Ring 2: `pp-rhi`, `pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`, `pp-script`, `pp-io`
4. Ring 3: `pp-render`, `pp-world`
5. Ring 4: `pp-editor`, `tools/pp-cook`, `samples/*`

Build and test each lower ring before wiring consumers in higher rings.
