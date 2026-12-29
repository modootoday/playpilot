param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("claude", "codex", "antigravity")]
    [string]$Provider,

    [Parameter(Mandatory = $true)]
    [string]$Dest,

    [ValidateSet("copy", "worktree")]
    [string]$Mode = "copy",

    [string]$ProjectName = "",
    [string]$BranchSlug = "provider-task",
    [string]$BaseRef = "origin/main"
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$KitDir = Join-Path $RepoRoot (Join-Path "providers" $Provider)

if (-not (Test-Path $KitDir)) {
    throw "Provider kit directory not found: $KitDir"
}

$PrefixMap = @{
    claude      = "claude"
    codex       = "codex"
    antigravity = "agy"
}
$BranchPrefix = $PrefixMap[$Provider]

if ($Mode -eq "copy") {
    New-Item -ItemType Directory -Force -Path $Dest | Out-Null
    Copy-Item -Path (Join-Path $KitDir "*") -Destination $Dest -Recurse -Force

    $DestProviders = Join-Path $Dest "providers"
    $DestScripts = Join-Path $Dest "scripts"
    New-Item -ItemType Directory -Force -Path $DestProviders | Out-Null
    New-Item -ItemType Directory -Force -Path $DestScripts | Out-Null
    Copy-Item -Path (Join-Path $RepoRoot "providers\ownership.json") -Destination (Join-Path $DestProviders "ownership.json") -Force
    Copy-Item -Path (Join-Path $RepoRoot "scripts\check-provider-scope.py") -Destination (Join-Path $DestScripts "check-provider-scope.py") -Force

    if ($ProjectName -ne "") {
        $TextFiles = Get-ChildItem -Path $Dest -Recurse -File | Where-Object { $_.Extension -in @(".md", ".toml", ".json") -and $_.Name -ne "ownership.json" }
        foreach ($f in $TextFiles) {
            $raw = [System.IO.File]::ReadAllText($f.FullName)
            $updated = $raw.Replace("PlayPilot", $ProjectName)
            if ($updated -ne $raw) {
                [System.IO.File]::WriteAllText($f.FullName, $updated, [System.Text.UTF8Encoding]::new($false))
            }
        }
    }

    Write-Host "Copied '$Provider' entry kit into: $Dest"
    Write-Host "  Included: providers/$Provider/*, providers/ownership.json, scripts/check-provider-scope.py"
} else {
    $Branch = "$BranchPrefix/feat/$BranchSlug"
    Push-Location $RepoRoot
    try {
        git worktree add -b $Branch $Dest $BaseRef
    } finally {
        Pop-Location
    }
    Write-Host "Created isolated worktree for '$Provider' at: $Dest"
    Write-Host "  Branch: $Branch (base: $BaseRef)"
}

switch ($Provider) {
    "claude"      { Write-Host "Next: Set-Location '$Dest'; claude" }
    "codex"       { Write-Host "Next: Set-Location '$Dest'; codex" }
    "antigravity" { Write-Host "Next: Open '$Dest' in Antigravity" }
}
