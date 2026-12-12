<#
.SYNOPSIS
    Build, test, and package Go for Buddy on Windows.

.DESCRIPTION
    Native Windows build script for rust/crates/winshell (GoForBuddy.exe).
    Verifies version alignment across Cargo.toml, app.manifest, and app.rc,
    optionally runs workspace tests/fmt/clippy, builds GoForBuddy.exe into
    build\GoForBuddy.exe, and packages a portable zip into dist\.

.EXAMPLE
    .\scripts\build-windows.ps1
    .\scripts\build-windows.ps1 -Test -Package
    .\scripts\build-windows.ps1 -Clean
    .\scripts\build-windows.ps1 -Clean -SkipBuild
    .\scripts\build-windows.ps1 -Run
#>
[CmdletBinding()]
param(
    [switch]$Clean,
    [switch]$Test,
    [switch]$Package,
    [switch]$Run,
    [switch]$DebugBuild,
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$Root = (Get-Item (Join-Path $PSScriptRoot "..")).FullName
$RustDir = Join-Path $Root "rust"
$BuildDir = Join-Path $Root "build"
$DotBuildDir = Join-Path $Root ".build"
$DistDir = Join-Path $Root "dist"
$RustTargetDir = Join-Path $RustDir "target"
$OutExe = Join-Path $BuildDir "GoForBuddy.exe"

# Ensure user-local rustup/cargo binaries are on PATH.
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if ((Test-Path $CargoBin) -and ($env:PATH -notlike "*$CargoBin*")) {
    $env:PATH = "$CargoBin;$env:PATH"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo not found on PATH. Install Rust via winget install --source winget Rustlang.Rustup and run 'rustup default stable'."
}

# Verify version consistency across Cargo.toml, app.manifest, and app.rc.
$CargoToml = Get-Content -Raw (Join-Path $RustDir "Cargo.toml")
$ManifestXml = Get-Content -Raw (Join-Path $RustDir "crates\winshell\assets\app.manifest")
$RcText = Get-Content -Raw (Join-Path $RustDir "crates\winshell\assets\app.rc")

if ($CargoToml -notmatch '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') {
    throw "Could not read [workspace.package].version from rust\Cargo.toml"
}
$Version = $Matches[1]

if ($ManifestXml -notmatch 'version="(\d+\.\d+\.\d+)\.0"') {
    throw "Could not read assemblyIdentity version from app.manifest"
}
$ManifestVersion = $Matches[1]

if ($RcText -notmatch 'VALUE\s+"FileVersion",\s*"([^"]+)"') {
    throw "Could not read FileVersion from app.rc"
}
$RcFileVersion = $Matches[1]

if ($RcText -notmatch 'VALUE\s+"ProductVersion",\s*"([^"]+)"') {
    throw "Could not read ProductVersion from app.rc"
}
$RcProductVersion = $Matches[1]

if ($Version -ne $ManifestVersion -or $Version -ne $RcFileVersion -or $Version -ne $RcProductVersion) {
    throw "Version mismatch: Cargo.toml=$Version, app.manifest=$ManifestVersion, app.rc=$RcFileVersion/$RcProductVersion"
}

Write-Host "==> Go for Buddy v$Version (Windows)"

# When building from a WSL UNC share (\\wsl.localhost\...), place Cargo's
# target directory on native NTFS unless the caller explicitly overrode it.
if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    if ($Root.StartsWith("\\")) {
        $env:CARGO_TARGET_DIR = Join-Path $env:USERPROFILE ".cache\gfb-target"
        Write-Host "    UNC workspace detected; using CARGO_TARGET_DIR=$env:CARGO_TARGET_DIR"
    }
    $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RustDir "target" }
} else {
    $TargetDir = $env:CARGO_TARGET_DIR
}

$env:NO_PROXY = "127.0.0.1,localhost"
$env:no_proxy = "127.0.0.1,localhost"

function Invoke-Cargo {
    param([string[]]$CargoArgs)
    Write-Host "--> cargo $($CargoArgs -join ' ')"
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo $($CargoArgs -join ' ') failed with exit code $LASTEXITCODE"
    }
}

Push-Location $RustDir
try {
    if ($Clean) {
        $running = Get-Process -Name "GoForBuddy" -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $OutExe }
        if ($running) {
            Write-Host "--> Stopping running build\GoForBuddy.exe"
            $running | Stop-Process -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 300
        }

        $CleanPaths = @(
            $BuildDir,
            $DotBuildDir,
            $DistDir,
            $RustTargetDir
        )
        $WinCacheTarget = Join-Path $env:USERPROFILE ".cache\gfb-target"
        if ($CleanPaths -notcontains $WinCacheTarget) {
            $CleanPaths += $WinCacheTarget
        }
        if ($TargetDir -and ($CleanPaths -notcontains $TargetDir)) {
            $CleanPaths += $TargetDir
        }

        foreach ($Path in $CleanPaths) {
            if (Test-Path $Path) {
                Write-Host "--> Removing $Path"
                Remove-Item -Recurse -Force $Path
            }
        }
        Write-Host "==> Clean complete."
    }

    if ($Test) {
        Invoke-Cargo @("test", "--workspace", "--locked")
        Invoke-Cargo @("fmt", "--", "--check")
        Invoke-Cargo @("clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings")
    }

    if (-not $SkipBuild) {
        # Stop running instance from build\GoForBuddy.exe if present so overwrite succeeds.
        $running = Get-Process -Name "GoForBuddy" -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $OutExe }
        if ($running) {
            Write-Host "--> Stopping running build\GoForBuddy.exe"
            $running | Stop-Process -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 300
        }

        if ($DebugBuild) {
            Invoke-Cargo @("build", "--locked", "--bin", "GoForBuddy")
            $ProfileDir = "debug"
        } else {
            Invoke-Cargo @("build", "--release", "--locked", "--bin", "GoForBuddy")
            $ProfileDir = "release"
        }

        $BuiltExe = Join-Path $TargetDir "$ProfileDir\GoForBuddy.exe"
        if (-not (Test-Path $BuiltExe)) {
            throw "Expected binary not found at $BuiltExe"
        }

        New-Item -ItemType Directory -Force -Path $BuildDir | Out-Null
        Copy-Item -Force $BuiltExe $OutExe
        $ExeInfo = Get-Item $OutExe
        $SizeMB = [math]::Round($ExeInfo.Length / 1MB, 2)
        Write-Host "==> Built: $OutExe ($($ExeInfo.Length) bytes / $SizeMB MB)"
    }
} finally {
    Pop-Location
}

if ($Package) {
    if (-not (Test-Path $OutExe)) {
        throw "Binary not found at $OutExe. Run without -SkipBuild first."
    }

    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $ZipName = "GoForBuddy-$Version-windows-x64-portable.zip"
    $ZipPath = Join-Path $DistDir $ZipName
    $StageDir = Join-Path $BuildDir "portable-stage"

    if (Test-Path $StageDir) {
        Remove-Item -Recurse -Force $StageDir
    }
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

    try {
        Copy-Item -Force $OutExe (Join-Path $StageDir "GoForBuddy.exe")
        New-Item -ItemType File -Force -Path (Join-Path $StageDir "GoForBuddy.portable") | Out-Null
        if (Test-Path $ZipPath) {
            Remove-Item -Force $ZipPath
        }
        Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipPath -Force
    } finally {
        if (Test-Path $StageDir) {
            Remove-Item -Recurse -Force $StageDir
        }
    }

    $ZipInfo = Get-Item $ZipPath
    $ZipMB = [math]::Round($ZipInfo.Length / 1MB, 2)
    $Hash = (Get-FileHash -Algorithm SHA256 -Path $ZipPath).Hash.ToLowerInvariant()
    Write-Host "==> Packaged: $ZipPath ($($ZipInfo.Length) bytes / $ZipMB MB)"
    Write-Host "    SHA256: $Hash"
}

if ($Run) {
    if (-not (Test-Path $OutExe)) {
        throw "Binary not found at $OutExe."
    }
    Write-Host "--> Launching $OutExe"
    Start-Process -FilePath $OutExe
}
