# SoT Version vs Cargo release

A body line `Version x.y.z` inside a SoT tracks **document revisions only** — never the published Cargo crate version or git tag release.

## Rules

- Bump SoT `Version` only when normative MUST/MAY meaning changes (`+0.0.1` additive, `+0.1.0` superseding).
- For typos, cross-links, or status refreshes, update frontmatter `updated:` only.
- Product releases follow strict SemVer 2.0.0 (`0.y.z`, `-alpha.N`, `-beta.N`, `-rc.N`, `1.0.0+` GA) via workspace `Cargo.toml` and immutable `v*` git tags (Level `A2`). Owning SoT: [[sot:playpilot/release-and-versioning]]; rule `85-semver-and-release-policy`.
