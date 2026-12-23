# Génère l'exécutable optimisé Rscan.exe puis compile l'installateur Windows (dist\Rscan-Setup-0.1.0.exe)
$ErrorActionPreference = "Stop"

$tcRoot = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu"
$binDir = "$tcRoot\lib\rustlib\x86_64-pc-windows-gnu\bin"
$cleanPath = ($env:PATH -split ';' | Where-Object { $_ -notmatch 'C:\\MinGW' }) -join ';'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$tcRoot\bin;$binDir;$cleanPath"

Set-Location $PSScriptRoot

Write-Host "1/2 Compilation de Rscan (mode release + icône Windows embarquée)..." -ForegroundColor Cyan
cargo build --release
Copy-Item "$PSScriptRoot\target\release\rscan.exe" "$PSScriptRoot\Rscan.exe" -Force

$isccCandidates = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
)
$iscc = $isccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) {
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($cmd) { $iscc = $cmd.Source }
}
if (-not $iscc) {
    throw "ISCC.exe (Inno Setup 6) est introuvable."
}

Write-Host "2/2 Génération de l'installateur Windows via Inno Setup..." -ForegroundColor Cyan
& $iscc "$PSScriptRoot\installer\rscan.iss"

Write-Host "`nInstallateur prêt : $PSScriptRoot\dist\Rscan-Setup-0.2.0.exe" -ForegroundColor Green
