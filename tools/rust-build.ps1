param(
  [string]$Out = "",
  [switch]$Dist
)
$ErrorActionPreference = 'Stop'

$root = Split-Path (Split-Path $MyInvocation.MyCommand.Path -Parent) -Parent
if ([string]::IsNullOrWhiteSpace($Out)) { $Out = Join-Path $root 'dist\potflix.exe' }
$Out = [IO.Path]::GetFullPath($Out)
New-Item -ItemType Directory -Force (Split-Path $Out -Parent) | Out-Null

$profile = if ($Dist) { 'dist' } else { 'release' }
Push-Location (Join-Path $root 'rust')
try {
  cargo build --workspace --profile $profile --locked
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }
  Copy-Item (Join-Path $root "rust\target\$profile\potflix.exe") $Out -Force
} finally {
  Pop-Location
}
Write-Host "BUILT: $Out"
Get-Item $Out | Select-Object Name, Length
