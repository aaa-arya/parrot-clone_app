# Builds, packages and signs the MSIX. Run from the repo root in PowerShell on Windows.
#   Prereqs: Rust (MSVC), `cargo install tauri-cli --version "^2"`, Windows SDK (makeappx, signtool),
#            a code-signing .pfx whose subject equals Publisher in packaging\AppxManifest.xml.
#   Usage:   .\packaging\build-msix.ps1 -Version 0.1.0.1 -Pfx C:\keys\sign.pfx -PfxPassword (Read-Host -AsSecureString)
param(
  [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+\.\d+$')][string]$Version,
  [Parameter(Mandatory)][string]$Pfx,
  [Parameter(Mandatory)][securestring]$PfxPassword
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\.."
$stage = Join-Path $root 'dist\msix-stage'
$out   = Join-Path $root "dist\ParrotApp-$Version-x64.msix"

Push-Location $root
try {
  cargo tauri build --no-bundle
  if ($LASTEXITCODE) { throw 'cargo tauri build failed' }

  if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
  New-Item -ItemType Directory "$stage\Assets" | Out-Null
  Copy-Item "$root\src-tauri\target\release\parrot-app-clone.exe" $stage
  Copy-Item "$root\packaging\*.png" "$stage\Assets"

  $manifest = Get-Content "$root\packaging\AppxManifest.xml" -Raw
  $manifest = $manifest -replace '(?<=<Identity [^>]*Version=")[^"]+', $Version
  Set-Content "$stage\AppxManifest.xml" $manifest -Encoding UTF8

  New-Item -ItemType Directory (Split-Path $out) -Force | Out-Null
  makeappx pack /d $stage /p $out /o
  if ($LASTEXITCODE) { throw 'makeappx failed' }

  $plain = [System.Runtime.InteropServices.Marshal]::PtrToStringAuto([System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($PfxPassword))
  signtool sign /fd SHA256 /f $Pfx /p $plain $out
  if ($LASTEXITCODE) { throw 'signtool failed' }

  $sha = (Get-FileHash $out -Algorithm SHA256).Hash.ToLower()
  Write-Host "Built $out"
  Write-Host "sha256 $sha  <- put this in latest.json for the updater"
} finally { Pop-Location }
