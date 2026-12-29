#!/usr/bin/env python3
"""Enforce permanent 3-provider AI file ownership boundaries (Claude / Codex / Antigravity)."""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

DEFAULT_MANIFEST = Path(__file__).resolve().parent.parent / "providers" / "ownership.json"


def glob_to_regex(pattern: str) -> re.Pattern[str]:
    """Translate a POSIX-style glob supporting '*', '**', and '?' into a regex."""
    norm = pattern.replace("\\", "/")
    out = ["^"]
    i = 0
    n = len(norm)
    while i < n:
        ch = norm[i]
        if ch == "*":
            if i + 1 < n and norm[i + 1] == "*":
                if i + 2 < n and norm[i + 2] == "/":
                    out.append("(?:.*/)?")
                    i += 3
                else:
                    out.append(".*")
                    i += 2
            else:
                out.append("[^/]*")
                i += 1
        elif ch == "?":
            out.append("[^/]")
            i += 1
        else:
            out.append(re.escape(ch))
            i += 1
    out.append("$")
    return re.compile("".join(out))


def load_manifest(path: Path) -> dict:
    with path.open("r", encoding="utf-8") as fh:
        data = json.load(fh)
    if data.get("schema_version") != 1 or "providers" not in data:
        raise ValueError(f"Unsupported ownership manifest schema in {path}")
    return data


def compile_rules(manifest: dict) -> dict[str, list[re.Pattern[str]]]:
    compiled: dict[str, list[re.Pattern[str]]] = {}
    for name, cfg in manifest["providers"].items():
        compiled[name] = [glob_to_regex(g) for g in cfg["owned_globs"]]
    return compiled


def owners_of(path: str, compiled: dict[str, list[re.Pattern[str]]]) -> list[str]:
    norm = path.replace("\\", "/")
    while norm.startswith("./"):
        norm = norm[2:]
    return [name for name, patterns in compiled.items() if any(p.match(norm) for p in patterns)]


def list_tracked_non_gitlink_files(repo_root: Path) -> list[str]:
    """Return all tracked regular files, skipping gitlink submodules (mode 160000)."""
    proc = subprocess.run(
        ["git", "ls-files", "--stage"],
        cwd=repo_root,
        check=True,
        capture_output=True,
        text=True,
    )
    files: list[str] = []
    for line in proc.stdout.splitlines():
        if not line:
            continue
        meta, rel = line.split("\t", 1)
        mode = meta.split()[0]
        if mode == "160000":
            continue
        files.append(rel.replace("\\", "/"))
    return sorted(files)


def validate_manifest(repo_root: Path, manifest: dict) -> int:
    compiled = compile_rules(manifest)
    files = list_tracked_non_gitlink_files(repo_root)
    counts = {name: 0 for name in manifest["providers"]}
    overlaps: list[tuple[str, list[str]]] = []
    unowned: list[str] = []

    for rel in files:
        matched = owners_of(rel, compiled)
        if len(matched) == 0:
            unowned.append(rel)
        elif len(matched) > 1:
            overlaps.append((rel, matched))
        else:
            counts[matched[0]] += 1

    print(
        "Ownership manifest counts (tracked files, excluding gitlinks): "
        + ", ".join(f"{k}={v}" for k, v in counts.items())
        + f", total={len(files)}"
    )

    if overlaps:
        print(f"ERROR: {len(overlaps)} overlapping file(s):", file=sys.stderr)
        for rel, matched in overlaps[:30]:
            print(f"  OVERLAP {rel} -> {', '.join(matched)}", file=sys.stderr)
    if unowned:
        print(f"ERROR: {len(unowned)} unowned file(s):", file=sys.stderr)
        for rel in unowned[:30]:
            print(f"  UNOWNED {rel}", file=sys.stderr)

    return 1 if (overlaps or unowned) else 0


def infer_provider_from_branch(branch: str, manifest: dict) -> str | None:
    for name, cfg in manifest["providers"].items():
        prefix = cfg["branch_prefix"]
        if branch.startswith(prefix):
            return name
    return None


def diff_changed_paths(repo_root: Path, base: str, head: str) -> list[str]:
    proc = subprocess.run(
        ["git", "diff", "--name-only", f"{base}...{head}"],
        cwd=repo_root,
        check=True,
        capture_output=True,
        text=True,
    )
    return [line.strip().replace("\\", "/") for line in proc.stdout.splitlines() if line.strip()]


def commit_messages_contain(repo_root: Path, base: str, head: str, token: str) -> bool:
    proc = subprocess.run(
        ["git", "log", "--format=%B", f"{base}..{head}"],
        cwd=repo_root,
        check=True,
        capture_output=True,
        text=True,
    )
    return token in proc.stdout


def check_paths(
    provider: str,
    paths: list[str],
    manifest: dict,
    override_active: bool,
) -> int:
    if provider not in manifest["providers"]:
        print(f"ERROR: unknown provider '{provider}'", file=sys.stderr)
        return 2

    compiled = compile_rules(manifest)
    violations: list[tuple[str, list[str]]] = []
    for rel in paths:
        if not rel or rel.startswith("third_party/") and rel != "third_party/cc0-manifest.toml":
            continue
        matched = owners_of(rel, compiled)
        if matched != [provider]:
            violations.append((rel, matched))

    if not violations:
        print(f"PASS: all {len(paths)} changed path(s) belong to provider '{provider}'.")
        return 0

    if override_active:
        print(
            f"WARN: '{manifest['override_trailer']}' accepted for provider '{provider}' "
            f"across {len(violations)} cross-boundary file(s):"
        )
        for rel, matched in violations:
            owner_txt = ", ".join(matched) if matched else "UNOWNED"
            print(f"  OVERRIDE {rel} (owner: {owner_txt})")
        return 0

    print(
        f"ERROR: provider '{provider}' attempted to modify {len(violations)} foreign/unowned file(s):",
        file=sys.stderr,
    )
    for rel, matched in violations:
        owner_txt = ", ".join(matched) if matched else "UNOWNED"
        print(
            f"  DENIED {rel} -> owned by [{owner_txt}], not [{provider}]. "
            "Write a handoff ticket or obtain owner override trailer.",
            file=sys.stderr,
        )
    return 1


def run_self_test(manifest: dict) -> int:
    compiled = compile_rules(manifest)
    cases = [
        ("crates/pp-render/src/shaders/pbr_scene.wgsl", ["claude"]),
        ("crates/pp-anim/src/pose.rs", ["claude"]),
        ("crates/pp-editor/src/panels.rs", ["claude"]),
        ("samples/pbr-showcase/src/main.rs", ["claude"]),
        ("site/assets/css/playpilot.css", ["claude"]),
        ("tools/pp-cook/src/gltf_cook.rs", ["codex"]),
        ("crates/pp-render/src/graph.rs", ["codex"]),
        ("crates/pp-assets/src/rig_codec.rs", ["codex"]),
        ("crates/pp-world/src/terrain.rs", ["codex"]),
        ("crates/pp-nav/src/path.rs", ["codex"]),
        ("crates/pp-base/src/lib.rs", ["antigravity"]),
        ("crates/pp-ecs/src/lib.rs", ["antigravity"]),
        ("crates/pp-rhi/src/abi.rs", ["antigravity"]),
        ("crates/pp-physics/src/lib.rs", ["antigravity"]),
        ("Cargo.toml", ["antigravity"]),
        (".github/workflows/ci.yml", ["antigravity"]),
        ("site/docs/getting-started.md", ["antigravity"]),
    ]
    failures: list[str] = []
    for path, expected in cases:
        actual = owners_of(path, compiled)
        if actual != expected:
            failures.append(f"{path}: expected {expected}, got {actual}")

    if failures:
        print("SELF-TEST FAILED:", file=sys.stderr)
        for msg in failures:
            print(f"  {msg}", file=sys.stderr)
        return 1

    assert check_paths("claude", ["crates/pp-base/src/lib.rs"], manifest, False) == 1
    assert check_paths("claude", ["tools/pp-cook/src/gltf_cook.rs"], manifest, False) == 1
    assert check_paths("codex", ["crates/pp-render/src/shaders/pbr_scene.wgsl"], manifest, False) == 1
    assert check_paths("codex", ["Cargo.toml"], manifest, False) == 1
    assert check_paths("antigravity", ["crates/pp-render/src/shaders/pbr_scene.wgsl"], manifest, False) == 1
    assert check_paths("antigravity", ["tools/pp-cook/src/gltf_cook.rs"], manifest, False) == 1
    assert check_paths("antigravity", ["tools/pp-cook/src/gltf_cook.rs"], manifest, True) == 0

    print(f"PASS: self-test verified {len(cases)} ownership cases and 7 deny/override assertions.")
    return 0


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--validate-manifest", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--provider", choices=["claude", "codex", "antigravity"])
    parser.add_argument("--branch", help="Branch name (e.g. claude/feat/sky-clouds)")
    parser.add_argument("--base", default="origin/main")
    parser.add_argument("--head", default="HEAD")
    parser.add_argument("--paths", nargs="*", help="Explicit file paths to check")
    parser.add_argument("--allow-override", action="store_true")
    parser.add_argument("--override-env", help="Env var name containing PR body text")
    parser.add_argument("--override-text-file", type=Path, help="File containing PR body text")
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    manifest = load_manifest(args.manifest)
    trailer = manifest["override_trailer"]
    rc = 0

    if args.validate_manifest:
        if validate_manifest(args.repo_root, manifest) != 0:
            rc = 1

    if args.self_test:
        if run_self_test(manifest) != 0:
            rc = 1

    provider = args.provider
    if not provider and args.branch:
        provider = infer_provider_from_branch(args.branch, manifest)
        if not provider:
            print(f"INFO: branch '{args.branch}' has no provider prefix; skipping scope check.")
            return rc

    if provider:
        if args.paths is not None:
            changed = args.paths
        else:
            changed = diff_changed_paths(args.repo_root, args.base, args.head)

        override_active = False
        if args.allow_override:
            if args.override_env and trailer in os.environ.get(args.override_env, ""):
                override_active = True
            if (
                not override_active
                and args.override_text_file
                and args.override_text_file.exists()
                and trailer in args.override_text_file.read_text(encoding="utf-8")
            ):
                override_active = True
            if not override_active and args.paths is None:
                override_active = commit_messages_contain(args.repo_root, args.base, args.head, trailer)

        if check_paths(provider, changed, manifest, override_active) != 0:
            rc = 1

    return rc


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
