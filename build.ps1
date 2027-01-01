# Builds the engine and the window. Everything that is downloaded stays in this folder.
$ErrorActionPreference = 'Stop'
$env:CARGO_HOME = "$PSScriptRoot\.cargo-home"
Push-Location $PSScriptRoot
try {
    cargo build --release -p dm-service
    if ($LASTEXITCODE -ne 0) { throw 'cargo' }
    dotnet build app\App.csproj -c Release -p:Platform=x64 -v q -nologo
    if ($LASTEXITCODE -ne 0) { throw 'dotnet' }
} finally { Pop-Location }
