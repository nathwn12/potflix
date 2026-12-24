param(
  [switch]$Build,
  [switch]$Selftest
)
$ErrorActionPreference = 'Stop'

function Get-Literal([string]$Path) {
  return [WildcardPattern]::Escape($Path)
}

$parityCorpora = @('tools\titles-sample4.txt', 'tools\titles-sample.txt')

function Test-ParityHash([string]$Expected, [string]$ActualPath) {
  if (-not (Test-Path -LiteralPath $ActualPath)) {
    Write-Host "  no output produced at $ActualPath"
    return $false
  }
  $actual = (Get-FileHash -LiteralPath $ActualPath -Algorithm SHA256).Hash
  if ($actual -eq $Expected.ToUpperInvariant()) {
    Write-Host "  match $actual"
    return $true
  }
  Write-Host "  expected $($Expected.ToUpperInvariant())"
  Write-Host "  actual   $actual ($ActualPath)"
  return $false
}

function Assert-SelftestExe([string]$Exe) {
  if (-not (Test-Path -LiteralPath $Exe)) {
    Write-Host "CHECK FAILED: selftest ($Exe not found - run with -Build to produce it)" -ForegroundColor Red
    exit 1
  }
}

function Invoke-TitlecleanParity([string]$Root, [string]$RustDir) {
  Write-Host '[check] titleclean parity'

  $oracle = Join-Path $RustDir 'parity-golden.sha256'
  if (-not (Test-Path -LiteralPath $oracle)) {
    Write-Host "CHECK FAILED: titleclean parity ($oracle not found)" -ForegroundColor Red
    exit 1
  }
  $expected = @{}
  foreach ($line in [IO.File]::ReadAllLines($oracle)) {
    $t = $line.Trim()
    if ($t -eq '' -or $t.StartsWith('#')) { continue }
    if ($t -notmatch '^([0-9A-Fa-f]{64})\s+(\S.*)$') {
      Write-Host "CHECK FAILED: titleclean parity ($oracle malformed data line: $t)" -ForegroundColor Red
      exit 1
    }
    $expected[$Matches[2].Trim().Replace('\', '/')] = $Matches[1].ToUpperInvariant()
  }
  if ($expected.Count -eq 0) {
    Write-Host "CHECK FAILED: titleclean parity ($oracle has no data lines)" -ForegroundColor Red
    exit 1
  }
  foreach ($corpus in $parityCorpora) {
    if (-not (Test-Path -LiteralPath (Join-Path $Root $corpus))) {
      Write-Host "CHECK FAILED: titleclean parity ($corpus not found)" -ForegroundColor Red
      exit 1
    }
    if (-not $expected.ContainsKey($corpus.Replace('\', '/'))) {
      Write-Host "CHECK FAILED: titleclean parity ($oracle has no hash for $corpus)" -ForegroundColor Red
      exit 1
    }
  }

  $parityDir = Join-Path $Root 'build\parity'
  if (-not (Test-Path -LiteralPath $parityDir -PathType Container)) {
    New-Item -ItemType Directory -Force -Path (Get-Literal $parityDir) | Out-Null
  }

  Push-Location (Get-Literal $RustDir)
  try {
    cargo build --release --locked -p titleclean --bin titleclean
    $buildCode = $LASTEXITCODE
  } finally {
    Pop-Location
  }
  if ($buildCode -ne 0) {
    Write-Host "CHECK FAILED: titleclean parity (cargo build exited $buildCode)" -ForegroundColor Red
    exit 1
  }
  $bin = Join-Path $RustDir 'target\release\titleclean.exe'

  Push-Location (Get-Literal $Root)
  try {
    $mismatch = ''
    foreach ($corpus in $parityCorpora) {
      $out = Join-Path $parityDir ('actual-' + [IO.Path]::GetFileNameWithoutExtension($corpus) + '.tsv')
      Write-Host "  titleclean -corpus $corpus -out build\parity\$([IO.Path]::GetFileName($out))"
      & $bin -corpus $corpus -out $out
      if ($LASTEXITCODE -ne 0) {
        Write-Host "CHECK FAILED: titleclean parity (titleclean exited $LASTEXITCODE for $corpus)" -ForegroundColor Red
        exit 1
      }
      if (-not (Test-ParityHash $expected[$corpus.Replace('\', '/')] $out)) {
        if ($mismatch -eq '') { $mismatch = $corpus }
      }
    }
  } finally {
    Pop-Location
  }
  if ($mismatch -ne '') {
    Write-Host "CHECK FAILED: titleclean parity (hash mismatch for $mismatch - expected and actual above)" -ForegroundColor Red
    exit 1
  }
}

if ($MyInvocation.InvocationName -eq '.') { return }

$root = Split-Path (Split-Path $MyInvocation.MyCommand.Path -Parent) -Parent
$rustDir = Join-Path $root 'rust'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  Write-Host 'ERROR: cargo not found on PATH (Potflix builds with a Rust toolchain).' -ForegroundColor Red
  exit 2
}

Write-Host '[check] icon'
$icon = Join-Path $root 'assets\icon.ico'
if (-not (Test-Path -LiteralPath $icon)) {
  Write-Host "CHECK FAILED: icon ($icon not found)" -ForegroundColor Red
  exit 1
}

Push-Location (Get-Literal $rustDir)
try {
  Write-Host '[check] clippy'
  cargo clippy --workspace --all-targets -- -D warnings
  if ($LASTEXITCODE -ne 0) {
    Write-Host "CHECK FAILED: clippy (exit $LASTEXITCODE)" -ForegroundColor Red
    exit 1
  }

  Write-Host '[check] rustfmt'
  cargo fmt --all --check
  if ($LASTEXITCODE -ne 0) {
    Write-Host "CHECK FAILED: rustfmt (exit $LASTEXITCODE)" -ForegroundColor Red
    exit 1
  }

  Write-Host '[check] test'
  & (Join-Path $root 'tools\rust-test.ps1') -MaxJobs 8
  if ($LASTEXITCODE -ne 0) {
    Write-Host "CHECK FAILED: test (exit $LASTEXITCODE)" -ForegroundColor Red
    exit 1
  }
} finally {
  Pop-Location
}

Invoke-TitlecleanParity -Root $root -RustDir $rustDir

if ($Build) {
  Write-Host '[check] build'
  try {
    $LASTEXITCODE = 0
    & (Join-Path $root 'tools\rust-build.ps1')
  } catch {
    Write-Host 'CHECK FAILED: build' -ForegroundColor Red
    Write-Host $_.Exception.Message
    exit 1
  }
  if ($LASTEXITCODE -ne 0) {
    Write-Host "CHECK FAILED: build (exit $LASTEXITCODE)" -ForegroundColor Red
    exit 1
  }
}

if ($Selftest) {
  $exe = Join-Path $root 'dist\potflix.exe'
  Write-Host '[check] selftest'
  Assert-SelftestExe $exe

  if (-not $Build) {
    $exeTime = (Get-Item -LiteralPath $exe).LastWriteTimeUtc
    $newest = Get-ChildItem -LiteralPath $rustDir -Recurse -Filter *.rs -File |
      Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    if ($newest -and $newest.LastWriteTimeUtc -gt $exeTime) {
      [Console]::Error.WriteLine("WARNING: $exe is older than $($newest.FullName); run with -Build to self-test the current source.")
    }
  }

  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $exe
  $psi.Arguments = '--selftest'
  $psi.WorkingDirectory = $root
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true

  $proc = New-Object System.Diagnostics.Process
  $proc.StartInfo = $psi
  [void]$proc.Start()
  $outTask = $proc.StandardOutput.ReadToEndAsync()
  $errTask = $proc.StandardError.ReadToEndAsync()
  if (-not $proc.WaitForExit(120000)) {
    try { $proc.Kill() } catch { }
    Write-Host 'CHECK FAILED: selftest (timeout)' -ForegroundColor Red
    exit 1
  }
  $code = $proc.ExitCode
  $outText = $outTask.Result
  $errText = $errTask.Result
  $tail = (($outText + "`n" + $errText) -split "`r?`n" | Where-Object { $_ -ne '' } | Select-Object -Last 15) -join "`n"

  if ($code -ne 0) {
    Write-Host "CHECK FAILED: selftest (exit $code)" -ForegroundColor Red
    if ($tail) { Write-Host $tail }
    exit 1
  }
  if ($outText -notmatch 'M1 SELFTEST PASS') {
    Write-Host "CHECK FAILED: selftest (missing 'M1 SELFTEST PASS')" -ForegroundColor Red
    if ($outText -match 'Potflix is already running\.' -or $errText -match 'Potflix is already running\.') {
      Write-Host 'a Potflix instance already holds 127.0.0.1:17843 - exit it and rerun.' -ForegroundColor Yellow
    }
    if ($tail) { Write-Host $tail }
    exit 1
  }
}

Write-Host 'CHECK PASSED' -ForegroundColor Green
exit 0
