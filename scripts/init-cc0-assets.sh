#!/usr/bin/env bash
set -euo pipefail

# Initialize PlayPilot's pinned CC0-1.0 external test-asset gitlinks shallowly.
# For KhronosGroup/glTF-Sample-Assets, applies a strict sparse-checkout allowlist
# containing only verified CC0-1.0 models (never downloads the full 1.8 GiB repo).

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

sync_submodule() {
  local path="$1"
  local url="$2"
  local commit="$3"
  shift 3
  local sparse=("$@")

  if [[ ! -e "$path/.git" ]]; then
    rm -rf "$path"
    if [[ ${#sparse[@]} -gt 0 ]]; then
      echo "Cloning (sparse, blobless) $path..."
      git clone --depth 1 --filter=blob:none --no-checkout "$url" "$path"
      git -C "$path" sparse-checkout init --cone
      git -C "$path" sparse-checkout set "${sparse[@]}"
    else
      echo "Cloning (shallow) $path..."
      git clone --depth 1 --no-checkout "$url" "$path"
    fi
    git -C "$path" fetch --depth 1 origin "$commit"
    git -C "$path" checkout --detach "$commit"
  else
    local head
    head="$(git -C "$path" rev-parse HEAD)"
    if [[ "$head" != "$commit" ]]; then
      echo "Updating $path to $commit..."
      git -C "$path" fetch --depth 1 origin "$commit"
      git -C "$path" checkout --detach "$commit"
    fi
    if [[ ${#sparse[@]} -gt 0 ]]; then
      git -C "$path" sparse-checkout set "${sparse[@]}"
    fi
  fi

  echo "Ready: $path @ $(git -C "$path" rev-parse HEAD)"
}

sync_submodule \
  "third_party/gltf-sample-assets" \
  "https://github.com/KhronosGroup/glTF-Sample-Assets.git" \
  "6927e3f720516e33929f0361d564a2c075f4b3d2" \
  "Models/FlightHelmet" \
  "Models/BoomBox" \
  "Models/Lantern" \
  "Models/ToyCar" \
  "Models/SimpleSkin" \
  "LICENSES"

sync_submodule \
  "third_party/universal-animation-library" \
  "https://github.com/J-Ponzo/gltf-universal-animation-library.git" \
  "e24c23cf2a1323488a3faa226ea7ea21f644b73e"

sync_submodule \
  "third_party/cc0-rigged-characters" \
  "https://github.com/Vuena/free-low-poly-characters-cc0.git" \
  "2c7dcbfcbbc7ebd977e2713c8effc4a635acd363"
