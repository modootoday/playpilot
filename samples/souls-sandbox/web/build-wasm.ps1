# Builds the optimized WebGPU + WASM (SIMD128) bundle for PlayPilot: Ashen Gate.
param(
    [switch]$SkipOptimize
)

$ErrorActionPreference = "Stop"

$WebDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$SampleDir = Split-Path -Parent $WebDir
$RepoRoot = Split-Path -Parent (Split-Path -Parent $SampleDir)
$ManifestPath = Join-Path $RepoRoot "Cargo.toml"
$PkgDir = Join-Path $WebDir "pkg"
$TargetWasm = Join-Path $RepoRoot "target\wasm32-unknown-unknown\wasm-release\souls_sandbox_core.wasm"

$env:RUSTFLAGS = "-C target-feature=+simd128"
Write-Host "Building souls-sandbox (wasm32-unknown-unknown, profile=wasm-release, SIMD128)..."
cargo build `
    --manifest-path $ManifestPath `
    -p souls-sandbox `
    --target wasm32-unknown-unknown `
    --profile wasm-release `
    --lib `
    --no-default-features `
    --features web-demo

if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed with exit code $LASTEXITCODE"
}

if (!(Test-Path $TargetWasm)) {
    throw "Expected WASM artifact not found: $TargetWasm"
}

New-Item -ItemType Directory -Force -Path $PkgDir | Out-Null

$BindgenExe = $null
$BindgenCmd = Get-Command wasm-bindgen -ErrorAction SilentlyContinue
if ($BindgenCmd) {
    $BindgenExe = $BindgenCmd.Source
}

$LockPath = Join-Path $RepoRoot "Cargo.lock"
$ExpectedBindgenVer = $null
if (Test-Path $LockPath) {
    $LockText = [System.IO.File]::ReadAllText($LockPath)
    if ($LockText -match 'name = "wasm-bindgen"\r?\nversion = "([^"]+)"') {
        $ExpectedBindgenVer = $Matches[1]
    }
}

if (-not $BindgenExe -and $ExpectedBindgenVer -and $env:LOCALAPPDATA) {
    $CacheRoot = Join-Path $env:LOCALAPPDATA ".wasm-pack"
    if (Test-Path $CacheRoot) {
        $Candidates = Get-ChildItem $CacheRoot -Recurse -Filter "wasm-bindgen.exe" -ErrorAction SilentlyContinue
        foreach ($Cand in $Candidates) {
            $Ver = (& $Cand.FullName --version) -replace '^wasm-bindgen\s+', ''
            if ($Ver.Trim() -eq $ExpectedBindgenVer) {
                $BindgenExe = $Cand.FullName
                break
            }
        }
    }
}

if ($BindgenExe) {
    $InstalledVer = (& $BindgenExe --version) -replace '^wasm-bindgen\s+', ''
    if ($ExpectedBindgenVer -and $InstalledVer.Trim() -ne $ExpectedBindgenVer) {
        throw "wasm-bindgen CLI version mismatch: found $InstalledVer, Cargo.lock requires $ExpectedBindgenVer. Run: cargo install wasm-bindgen-cli --version $ExpectedBindgenVer"
    }
    Write-Host "Running wasm-bindgen CLI ($InstalledVer) -> $PkgDir"
    & $BindgenExe --target web --no-typescript --out-dir $PkgDir --out-name souls_sandbox $TargetWasm
    if ($LASTEXITCODE -ne 0) {
        throw "wasm-bindgen failed with exit code $LASTEXITCODE"
    }
} elseif (Get-Command wasm-pack -ErrorAction SilentlyContinue) {
    Write-Host "wasm-bindgen CLI not found; invoking wasm-pack build (note: wasm-pack 0.13.1 passes --release, so wasm-release profile cannot be combined with it)..."
    wasm-pack build $SampleDir `
        --target web `
        --no-typescript `
        --out-dir $PkgDir `
        --out-name souls_sandbox `
        --mode no-install `
        -- --no-default-features --features web-demo
    if ($LASTEXITCODE -ne 0) {
        $Hint = if ($ExpectedBindgenVer) { " Install matching CLI via: cargo install wasm-bindgen-cli --version $ExpectedBindgenVer" } else { "" }
        throw "wasm-pack build failed with exit code $LASTEXITCODE.$Hint"
    }
} else {
    $Hint = if ($ExpectedBindgenVer) { " Install via: cargo install wasm-bindgen-cli --version $ExpectedBindgenVer" } else { "" }
    throw "Neither wasm-bindgen nor wasm-pack is installed on PATH.$Hint"
}

$OutWasm = Join-Path $PkgDir "souls_sandbox_bg.wasm"
if (-not (Test-Path $OutWasm)) {
    throw "Expected generated WASM bundle not found: $OutWasm"
}

$WasmOpt = Get-Command wasm-opt -ErrorAction SilentlyContinue
if (-not $SkipOptimize -and $WasmOpt) {
    Write-Host "Running wasm-opt -O3 --enable-simd..."
    $OptTmp = "$OutWasm.opt"
    & $WasmOpt.Source -O3 --enable-simd -o $OptTmp $OutWasm
    if ($LASTEXITCODE -ne 0) {
        Remove-Item -Force -ErrorAction SilentlyContinue $OptTmp
        Write-Warning "wasm-opt exited with code $LASTEXITCODE; keeping LLVM wasm-release output (upgrade Binaryen >= 119 for post-link SIMD128 pass)."
    } else {
        Move-Item -Force $OptTmp $OutWasm
    }
} elseif (-not $SkipOptimize) {
    Write-Host "Note: wasm-opt not found on PATH; skipping post-link SIMD optimization."
}

$RawBytes = (Get-Item $OutWasm).Length
$GzipStream = [System.IO.MemoryStream]::new()
$RawFile = [System.IO.File]::OpenRead($OutWasm)
try {
    $Gz = [System.IO.Compression.GZipStream]::new($GzipStream, [System.IO.Compression.CompressionLevel]::Optimal, $true)
    try {
        $RawFile.CopyTo($Gz)
    } finally {
        $Gz.Dispose()
    }
} finally {
    $RawFile.Dispose()
}
$GzipBytes = $GzipStream.Length
$GzipStream.Dispose()

$RawMiB = [Math]::Round($RawBytes / 1MB, 2)
$GzipMiB = [Math]::Round($GzipBytes / 1MB, 2)
Write-Host ("Bundle ready: {0}" -f $OutWasm)
Write-Host ("  raw:  {0:N0} bytes ({1:F2} MiB)" -f $RawBytes, $RawMiB)
Write-Host ("  gzip: {0:N0} bytes ({1:F2} MiB)" -f $GzipBytes, $GzipMiB)
