$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo test --offline
    if ($LASTEXITCODE -ne 0) { throw 'DSP-Tests fehlgeschlagen' }
    cargo build --offline
    if ($LASTEXITCODE -ne 0) { throw 'Build fehlgeschlagen' }
    & '.\target\debug\earguard.exe' --simulate
    if ($LASTEXITCODE -ne 0) { throw 'Simulation fehlgeschlagen' }
} finally {
    Pop-Location
}
