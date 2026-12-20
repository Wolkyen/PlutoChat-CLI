#Requires -Version 5.1
$ErrorActionPreference = "Stop"

# PlutoChat CLI installer for Windows
# Builds from source and sets up `pluto`, `plutochat`, and `plutocli` in your user PATH.

$RepoDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$InstallDir = Join-Path $env:LOCALAPPDATA "PlutoChat\bin"

function Write-Info($msg) { Write-Host "==> $msg" -ForegroundColor Cyan }
function Write-Ok($msg)   { Write-Host "==> $msg" -ForegroundColor Green }

# Add default cargo bin to PATH for current session
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBin) {
    $env:PATH = "$CargoBin;$env:PATH"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Info "Rust (cargo) not found. Installing via winget..."
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        winget install --id Rustlang.Rustup -e --accept-source-agreements --accept-package-agreements
        $env:PATH = "$CargoBin;$env:PATH"
    } else {
        Write-Error "Please install Rust from https://rustup.rs and re-run .\install.ps1"
        exit 1
    }
}

Write-Info "Building PlutoChat CLI (release)..."
Push-Location $RepoDir
try {
    cargo build --release
} finally {
    Pop-Location
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$BuiltExe = Join-Path $RepoDir "target\release\plutochat.exe"

foreach ($name in @("plutochat.exe", "pluto.exe", "plutocli.exe")) {
    Copy-Item -Force $BuiltExe (Join-Path $InstallDir $name)
}

# Add InstallDir to User PATH if not already present
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (-not $UserPath) { $UserPath = "" }
$PathEntries = $UserPath -split ";" | Where-Object { $_ -ne "" }
if ($PathEntries -notcontains $InstallDir) {
    $NewPath = ($PathEntries + $InstallDir) -join ";"
    [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
    $env:PATH = "$InstallDir;$env:PATH"
    Write-Host "Added $InstallDir to your User PATH. Restart your terminal if commands are not immediately found." -ForegroundColor Yellow
}

Write-Ok "Installed commands to $InstallDir:"
Write-Host "  - pluto"
Write-Host "  - plutochat"
Write-Host "  - plutocli"
Write-Host ""
Write-Host "Run 'pluto' to get started."
