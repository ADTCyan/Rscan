# Script de compilation et lancement optimisé pour Rscan
$ErrorActionPreference = "Stop"

$tcRoot = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu"
$binDir = "$tcRoot\lib\rustlib\x86_64-pc-windows-gnu\bin"
$cleanPath = ($env:PATH -split ';' | Where-Object { $_ -notmatch 'C:\\MinGW' }) -join ';'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$tcRoot\bin;$binDir;$cleanPath"

Set-Location $PSScriptRoot
cargo build --release

Copy-Item "$PSScriptRoot\target\release\rscan.exe" "$PSScriptRoot\Rscan.exe" -Force
Write-Host "`nCompilation terminée : $PSScriptRoot\Rscan.exe" -ForegroundColor Green
Start-Process "$PSScriptRoot\Rscan.exe"
