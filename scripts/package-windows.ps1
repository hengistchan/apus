<#
.SYNOPSIS
    Builds and packages Apus for Windows into a standalone .zip archive under dist/windows/.
.DESCRIPTION
    Compiles `apus-app` in release mode and copies only Windows runtime artifacts
    (executable, licenses, README, and nsh.json) into `dist/windows/Apus-<version>-windows-x64.zip`.
    Never bundles macOS-only assets or scripts.
#>
[CmdletBinding()]
param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    $CargoToml = Get-Content -Path (Join-Path $RepoRoot "Cargo.toml") -Raw
    if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine workspace version from Cargo.toml"
    }

    if (-not $SkipBuild) {
        Write-Host "Building apus-app (release, target=$Target)..."
        cargo build --release -p apus-app --target $Target
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }

    $BinaryPath = Join-Path $RepoRoot "target\$Target\release\apus-app.exe"
    if (-not (Test-Path $BinaryPath)) {
        throw "Expected release binary not found at $BinaryPath"
    }

    $DistDir = Join-Path $RepoRoot "dist\windows"
    $StageDir = Join-Path $DistDir "Apus-$Version-windows"
    $ZipPath = Join-Path $DistDir "Apus-$Version-windows-$Target.zip"

    if (Test-Path $StageDir) {
        Remove-Item -Recurse -Force $StageDir
    }
    if (Test-Path $ZipPath) {
        Remove-Item -Force $ZipPath
    }

    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

    Copy-Item -Path $BinaryPath -Destination (Join-Path $StageDir "Apus.exe")
    Copy-Item -Path (Join-Path $RepoRoot "nsh.json") -Destination $StageDir
    Copy-Item -Path (Join-Path $RepoRoot "LICENSE-MIT") -Destination $StageDir
    Copy-Item -Path (Join-Path $RepoRoot "LICENSE-APACHE") -Destination $StageDir
    Copy-Item -Path (Join-Path $RepoRoot "README.md") -Destination $StageDir

    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -Force
    Write-Host "Packaged Windows archive: $ZipPath"
} finally {
    Pop-Location
}
