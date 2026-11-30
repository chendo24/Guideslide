# Start Guideslide (release build indien aanwezig, anders bouwen en starten)
$ErrorActionPreference = "Stop"

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath) {
    $env:PATH = "$userPath;$env:PATH"
}

$exe = Join-Path $PSScriptRoot "target\release\guideslide.exe"
if (-not (Test-Path $exe)) {
    Write-Host "Guideslide wordt gebouwd (release)..." -ForegroundColor Cyan
    cargo build --release
}

if (Test-Path $exe) {
    Start-Process -FilePath $exe
} else {
    Write-Error "Kan guideslide.exe niet vinden."
}
