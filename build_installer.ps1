# Génère l'exécutable optimisé Rscan.exe puis compile l'installateur Windows (dist\Rscan-Setup-0.2.3.exe)
$ErrorActionPreference = "Stop"

$tcRoot = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu"
$binDir = "$tcRoot\lib\rustlib\x86_64-pc-windows-gnu\bin"
$cleanPath = ($env:PATH -split ';' | Where-Object { $_ -notmatch 'C:\\MinGW' }) -join ';'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$tcRoot\bin;$binDir;$cleanPath"

Set-Location $PSScriptRoot

function Try-SignFile([string]$FilePath) {
    $cert = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert -ErrorAction SilentlyContinue |
        Where-Object { $_.Subject -like "*CN=ADT*" } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1
    if ($cert) {
        Write-Host "Signature Authenticode ($($cert.Subject)) : $FilePath" -ForegroundColor Yellow
        Set-AuthenticodeSignature -FilePath $FilePath -Certificate $cert -HashAlgorithm SHA256 -TimestampServer "http://timestamp.digicert.com" | Out-Null
    }
}

Write-Host "1/2 Compilation de Rscan (mode release + icône Windows embarquée)..." -ForegroundColor Cyan
cargo build --release
Try-SignFile "$PSScriptRoot\target\release\rscan.exe"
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

$setupExe = "$PSScriptRoot\dist\Rscan-Setup-0.2.3.exe"
Try-SignFile $setupExe

Write-Host "`nInstallateur prêt : $setupExe" -ForegroundColor Green
