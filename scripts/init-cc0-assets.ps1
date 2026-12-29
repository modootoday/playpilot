# Initialize PlayPilot's pinned CC0-1.0 external test-asset gitlinks shallowly.
# For KhronosGroup/glTF-Sample-Assets, applies a strict sparse-checkout allowlist
# containing only verified CC0-1.0 models (never downloads the full 1.8 GiB repo).
$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $RepoRoot
try {
    $submodules = @(
        @{
            Path   = "third_party/gltf-sample-assets"
            Url    = "https://github.com/KhronosGroup/glTF-Sample-Assets.git"
            Commit = "6927e3f720516e33929f0361d564a2c075f4b3d2"
            Sparse = @(
                "Models/FlightHelmet",
                "Models/BoomBox",
                "Models/Lantern",
                "Models/ToyCar",
                "Models/SimpleSkin",
                "LICENSES"
            )
        },
        @{
            Path   = "third_party/universal-animation-library"
            Url    = "https://github.com/J-Ponzo/gltf-universal-animation-library.git"
            Commit = "e24c23cf2a1323488a3faa226ea7ea21f644b73e"
            Sparse = @()
        },
        @{
            Path   = "third_party/cc0-rigged-characters"
            Url    = "https://github.com/Vuena/free-low-poly-characters-cc0.git"
            Commit = "2c7dcbfcbbc7ebd977e2713c8effc4a635acd363"
            Sparse = @()
        }
    )

    foreach ($sm in $submodules) {
        $target = Join-Path $RepoRoot $sm.Path
        if (-not (Test-Path (Join-Path $target ".git"))) {
            if (Test-Path $target) {
                Remove-Item -Recurse -Force $target
            }
            if ($sm.Sparse.Count -gt 0) {
                Write-Host "Cloning (sparse, blobless) $($sm.Path)..."
                git clone --depth 1 --filter=blob:none --no-checkout $sm.Url $target | Out-Null
                git -C $target sparse-checkout init --cone
                git -C $target sparse-checkout set @($sm.Sparse)
            } else {
                Write-Host "Cloning (shallow) $($sm.Path)..."
                git clone --depth 1 --no-checkout $sm.Url $target | Out-Null
            }
            git -C $target fetch --depth 1 origin $sm.Commit
            git -C $target checkout --detach $sm.Commit
        } else {
            $head = (git -C $target rev-parse HEAD).Trim()
            if ($head -ne $sm.Commit) {
                Write-Host "Updating $($sm.Path) to $($sm.Commit)..."
                git -C $target fetch --depth 1 origin $sm.Commit
                git -C $target checkout --detach $sm.Commit
            }
            if ($sm.Sparse.Count -gt 0) {
                git -C $target sparse-checkout set @($sm.Sparse)
            }
        }
        $verified = (git -C $target rev-parse HEAD).Trim()
        Write-Host "Ready: $($sm.Path) @ $verified"
    }
} finally {
    Pop-Location
}
