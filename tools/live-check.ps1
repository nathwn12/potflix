param(
  [string]$File,
  [string]$Exe,
  [string]$PotPlayer = 'C:\Program Files\DAUM\PotPlayer\PotPlayerMini64.exe',
  [int]$CardTimeoutSeconds = 90,
  [int]$ClearTimeoutSeconds = 60,
  [switch]$KeepLog
)
$ErrorActionPreference = 'Stop'

$script:FailPrefix = 'LIVE-CHECK-FAIL: '

$script:AppProc = $null
$script:PlayerLaunched = $false
$script:LogPath = $null
$script:LogBase = $null
$script:Evidence = [System.Collections.Generic.List[string]]::new()

function Add-Evidence([string]$Line) {
  $script:Evidence.Add($Line)
}

function Read-CompleteLogLines([string]$Path) {
  try {
    $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
    try {
      $len = [int]$fs.Length
      $buf = [byte[]]::new($len)
      $read = 0
      while ($read -lt $len) {
        $n = $fs.Read($buf, $read, $len - $read)
        if ($n -le 0) { break }
        $read += $n
      }
    } finally {
      $fs.Dispose()
    }
  } catch {
    return $null
  }
  $text = [System.Text.Encoding]::UTF8.GetString($buf, 0, $read)
  $parts = [regex]::Split($text, "\r?\n")
  $n = $parts.Count - 1
  if ($n -le 0) { return @() }
  return @($parts[0..($n - 1)])
}

function Read-NewLogLines([string]$Path, [int]$FromIndex) {
  $all = Read-CompleteLogLines $Path
  if ($null -eq $all -or $FromIndex -ge $all.Count) { return @() }
  return @($all[$FromIndex..($all.Count - 1)])
}

function Add-LogContext([int]$Count) {
  $all = Read-CompleteLogLines $script:LogPath
  if ($null -eq $all -or $all.Count -eq 0) { return }
  $from = [Math]::Max(0, $all.Count - $Count)
  foreach ($line in @($all[$from..($all.Count - 1)])) { Add-Evidence "log: $line" }
}
function Test-PotflixLockHeld {
  $client = New-Object System.Net.Sockets.TcpClient
  try {
    $iar = $client.BeginConnect('127.0.0.1', 17843, $null, $null)
    if (-not $iar.AsyncWaitHandle.WaitOne(1000)) { return $false }
    $client.EndConnect($iar)
    return $true
  } catch {
    return $false
  } finally {
    $client.Close()
  }
}

function Wait-ProcessGoneByName([string]$Name, [int]$TimeoutSeconds) {
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  while ($true) {
    if (-not (Get-Process -Name $Name -ErrorAction SilentlyContinue)) { return $true }
    if ((Get-Date) -ge $deadline) { return $false }
    Start-Sleep -Milliseconds 250
  }
}

function Close-PotPlayerGently([int]$TimeoutSeconds) {
  & taskkill.exe /IM PotPlayerMini64.exe 2>$null | Out-Null
  return (Wait-ProcessGoneByName -Name 'PotPlayerMini64' -TimeoutSeconds $TimeoutSeconds)
}

function Stop-StartedApp {
  if ($null -eq $script:AppProc) { return }
  $p = $script:AppProc
  if ($p.HasExited) { return }
  Write-Host "[live-check] cleanup: stopping potflix (pid $($p.Id))"
  try {
    Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
    [void]$p.WaitForExit(10000)
    if (-not $p.HasExited) {
      Write-Host "CLEANUP: potflix pid $($p.Id) did not exit after Stop-Process." -ForegroundColor Yellow
    }
  } catch {
    Write-Host "CLEANUP: stopping potflix failed: $($_.Exception.Message)" -ForegroundColor Yellow
  }
}

function Restore-LogIfUnchanged {
  if ($KeepLog) {
    Write-Host "[live-check] log kept (-KeepLog): $($script:LogPath)"
    return
  }
  if ($null -eq $script:LogBase) { return }
  if (-not $script:LogBase.Existed) {
    Write-Host '[live-check] potflix-debug.log did not exist before this run; left as-is'
    return
  }
  if ($script:LogBase.Length -lt 0 -or -not $script:LogBase.Hash) {
    Write-Host 'WARNING: no usable pre-run log snapshot; log left as-is.' -ForegroundColor Yellow
    return
  }
  try {
    $fs = [System.IO.File]::Open($script:LogPath, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::ReadWrite)
    try {
      if ($fs.Length -lt $script:LogBase.Length) {
        Write-Host 'WARNING: potflix-debug.log shrank since launch (rotated?); not trimming.' -ForegroundColor Yellow
        return
      }
      $buf = [byte[]]::new([int]$script:LogBase.Length)
      $read = 0
      while ($read -lt $buf.Length) {
        $n = $fs.Read($buf, $read, $buf.Length - $read)
        if ($n -le 0) { break }
        $read += $n
      }
      $sha = [System.Security.Cryptography.SHA256]::Create()
      try { $hash = [BitConverter]::ToString($sha.ComputeHash($buf)) } finally { $sha.Dispose() }
      if ($hash -ne $script:LogBase.Hash) {
        Write-Host 'WARNING: potflix-debug.log changed beyond appends (rotated?); not trimming.' -ForegroundColor Yellow
        return
      }
      $fs.SetLength($script:LogBase.Length)
      Write-Host "[live-check] log trimmed back to its pre-run length ($($script:LogBase.Length) bytes)"
    } finally {
      $fs.Dispose()
    }
  } catch {
    Write-Host "WARNING: could not trim the log ($($_.Exception.Message)); left as-is." -ForegroundColor Yellow
  }
}

function Fail([string]$Message) {
  throw ([System.Exception]::new($script:FailPrefix + $Message))
}

if ($MyInvocation.InvocationName -eq '.') { return }


if ($null -ne $IsWindows -and -not $IsWindows) {
  Write-Host 'PRECONDITION FAILED: live-check.ps1 runs on Windows only.' -ForegroundColor Red
  exit 2
}

if ($CardTimeoutSeconds -lt 1 -or $ClearTimeoutSeconds -lt 1) {
  Write-Host 'PRECONDITION FAILED: -CardTimeoutSeconds and -ClearTimeoutSeconds must be at least 1.' -ForegroundColor Red
  exit 2
}

$scriptDir = $PSScriptRoot
if (-not $scriptDir) { $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path }
if (-not $Exe) { $Exe = Join-Path $scriptDir '..\dist\potflix.exe' }
$exePath = [System.IO.Path]::GetFullPath($Exe)
if (-not (Test-Path -LiteralPath $exePath)) {
  Write-Host "PRECONDITION FAILED: potflix.exe not found at $exePath" -ForegroundColor Red
  Write-Host 'Build it first: powershell -ExecutionPolicy Bypass -File tools\rust-build.ps1'
  exit 2
}

if (-not $File) {
  Write-Host 'USAGE: powershell -ExecutionPolicy Bypass -File tools\live-check.ps1 -File <media-file>' -ForegroundColor Red
  Write-Host 'Pass the media file to play with -File.'
  exit 2
}

if (-not (Test-Path -LiteralPath $File)) {
  Write-Host "PRECONDITION FAILED: media file not found: $File" -ForegroundColor Red
  Write-Host 'Pass an existing media file with -File.'
  exit 2
}

$sep = [char]92
$pipeDir = $sep + 'pipe'
$pipeServer = $sep + $sep + '.' + $pipeDir
$pipe = $pipeServer + $sep + 'discord-ipc-0'
if (-not (Test-Path -LiteralPath $pipe)) {
  Write-Host ('PRECONDITION FAILED: Discord IPC pipe ' + $pipe + ' not found.') -ForegroundColor Red
  Write-Host 'Start Discord first; this script never touches Discord itself.'
  exit 2
}

$existingPlayers = @(Get-Process -Name PotPlayerMini64 -ErrorAction SilentlyContinue)
if ($existingPlayers.Count -gt 0) {
  Write-Host "PRECONDITION FAILED: PotPlayerMini64 is already running (pid $($existingPlayers[0].Id))." -ForegroundColor Red
  Write-Host 'Close PotPlayer first; this check must own the player it closes.'
  exit 2
}

if (Test-PotflixLockHeld) {
  Write-Host 'PRECONDITION FAILED: a Potflix instance already holds the single-instance lock 127.0.0.1:17843.' -ForegroundColor Red
  Write-Host 'Exit Potflix from its tray menu, then rerun; this script never kills a running instance.'
  exit 2
}
$script:LogPath = Join-Path (Split-Path -Parent $exePath) 'potflix-debug.log'
$script:LogBase = [pscustomobject]@{ Existed = $false; Lines = 0; Length = [long]-1; Hash = $null }
if (Test-Path -LiteralPath $script:LogPath) {
  $before = Read-CompleteLogLines $script:LogPath
  if ($null -eq $before) { $before = @() }
  $script:LogBase.Existed = $true
  $script:LogBase.Lines = $before.Count
  try {
    $bytes = [System.IO.File]::ReadAllBytes($script:LogPath)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $script:LogBase.Hash = [BitConverter]::ToString($sha.ComputeHash($bytes)) } finally { $sha.Dispose() }
    $script:LogBase.Length = [long]$bytes.Length
  } catch {
    Write-Host "WARNING: could not snapshot the log for a later trim ($($_.Exception.Message))." -ForegroundColor Yellow
  }
}

Write-Host '[live-check] Potflix live end-to-end check: player closed -> card cleared'
Write-Host "  app:  $exePath"
Write-Host "  file: $File"

$scriptExit = 1
try {
  Add-Evidence "run started $(Get-Date -Format 'HH:mm:ss')"
  Add-Evidence "app:  $exePath"
  Add-Evidence "file: $File"
  Add-Evidence "log:  $($script:LogPath) (baseline $($script:LogBase.Lines) complete lines, $($script:LogBase.Length) bytes)"
  Write-Host '[live-check] launching the app (hidden window)'
  $proc = Start-Process -FilePath $exePath -WorkingDirectory (Split-Path -Parent $exePath) -WindowStyle Hidden -PassThru
  $script:AppProc = $proc
  Add-Evidence "potflix pid $($proc.Id)"

  Write-Host '[live-check] waiting for the app lock line (freshness control)'
  $seen = $script:LogBase.Lines
  $lockLine = $null
  $lockAbs = 0
  $deadline = (Get-Date).AddSeconds(20)
  while (-not $lockLine -and (Get-Date) -lt $deadline -and -not $proc.HasExited) {
    $new = Read-NewLogLines -Path $script:LogPath -FromIndex $seen
    for ($i = 0; $i -lt $new.Count; $i++) {
      if ($new[$i] -match 'instance lock acquired 127\.0\.0\.1:17843') {
        $lockLine = $new[$i]
        $lockAbs = $seen + $i + 1
        break
      }
    }
    $seen += $new.Count
    if (-not $lockLine) { Start-Sleep -Milliseconds 250 }
  }
  if (-not $lockLine) {
    Add-LogContext 8
    if ($proc.HasExited) {
      Fail "the app exited during startup (exit code $($proc.ExitCode)) before logging 'instance lock acquired 127.0.0.1:17843'."
    }
    Fail "no 'instance lock acquired 127.0.0.1:17843' line appeared within 20s of launch."
  }
  Add-Evidence "lock line (log line $lockAbs): $lockLine"
  Write-Host "  $lockLine"
  if ($proc.HasExited) {
    Fail "the app exited right after acquiring the lock (exit code $($proc.ExitCode))."
  }

  if (-not (Test-Path -LiteralPath $PotPlayer)) {
    Fail "PotPlayer not found at $PotPlayer (renamed or moved?); nothing was played, so the check cannot run."
  }
  Write-Host '[live-check] launching PotPlayer with the media file'
  Add-Evidence "player: $PotPlayer"
  try {
    Start-Process -FilePath $PotPlayer -ArgumentList ('"' + $File + '"') | Out-Null
  } catch {
    Fail "could not launch PotPlayer: $($_.Exception.Message)"
  }
  $script:PlayerLaunched = $true

  $playerProc = $null
  $deadline = (Get-Date).AddSeconds(10)
  while (-not $playerProc -and (Get-Date) -lt $deadline) {
    $playerProc = Get-Process -Name PotPlayerMini64 -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $playerProc) { Start-Sleep -Milliseconds 250 }
  }
  if (-not $playerProc) {
    Fail 'PotPlayer did not stay running after launch; nothing was played.'
  }

  Write-Host "[live-check] waiting up to ${CardTimeoutSeconds}s for the card push and its Discord ack"
  $baseNorm = (([System.IO.Path]::GetFileNameWithoutExtension($File)) -replace '[^A-Za-z0-9]', '').ToLowerInvariant()
  $cardLine = $null
  $cardAbs = 0
  $ackLine = $null
  $appDied = $false
  $deadline = (Get-Date).AddSeconds($CardTimeoutSeconds)
  while ($null -eq $ackLine -and (Get-Date) -lt $deadline) {
    $new = Read-NewLogLines -Path $script:LogPath -FromIndex $seen
    for ($i = 0; $i -lt $new.Count; $i++) {
      $line = $new[$i]
      $abs = $seen + $i + 1
      if ($null -eq $cardLine) {
        if ($line -match 'push details=\[') {
          $m = [regex]::Match($line, 'details=\[([^\]]*)\]')
          if ($m.Success) {
            $titleNorm = ($m.Groups[1].Value -replace '[^A-Za-z0-9]', '').ToLowerInvariant()
            if ($titleNorm.Length -ge 4 -and ($baseNorm.StartsWith($titleNorm) -or ($titleNorm.Length -ge 12 -and $baseNorm.Contains($titleNorm)))) {
              $cardLine = $line
              $cardAbs = $abs
              Add-Evidence "card push (log line $cardAbs): $line"
              Write-Host "  $line"
            }
          }
        }
      } elseif ($null -eq $ackLine -and $line -match 'push ack nonce=') {
        $ackLine = $line
        Add-Evidence "card ack (log line $abs): $line"
        Write-Host "  $line"
      }
    }
    $seen += $new.Count
    if ($proc.HasExited) { $appDied = $true; break }
    if ($null -eq $ackLine) { Start-Sleep -Milliseconds 250 }
  }
  if ($null -eq $ackLine) {
    Add-LogContext 8
    if ($appDied) {
      Fail "the app exited (exit code $($proc.ExitCode)) before the card was acked."
    }
    if ($cardLine) {
      Fail "the card push for '$([System.IO.Path]::GetFileName($File))' was sent but no 'push ack nonce=' followed within ${CardTimeoutSeconds}s; Discord did not accept it."
    }
    Fail "no 'push details=[' line for '$([System.IO.Path]::GetFileName($File))' within ${CardTimeoutSeconds}s; no card was pushed."
  }

  Write-Host '[live-check] closing PotPlayer: taskkill without /F (WM_CLOSE request, never a kill)'
  if (-not (Get-Process -Name PotPlayerMini64 -ErrorAction SilentlyContinue)) {
    Add-Evidence 'note: PotPlayer was already gone before the close request'
  }
  Add-Evidence "close requested $(Get-Date -Format 'HH:mm:ss')"
  if (-not (Close-PotPlayerGently -TimeoutSeconds 15)) {
    Add-LogContext 6
    Fail 'PotPlayer did not exit within 15s of the close request; not force-killed (it may be showing a dialog).'
  }
  Add-Evidence "player closed $(Get-Date -Format 'HH:mm:ss')"

  Write-Host "[live-check] waiting up to ${ClearTimeoutSeconds}s for the clear and its ack"
  $clearLine = $null
  $clearAbs = 0
  $clearAck = $null
  $clearAckAbs = 0
  $timeoutLine = $null
  $timeoutAbs = 0
  $appDied = $false
  $deadline = (Get-Date).AddSeconds($ClearTimeoutSeconds)
  while ($null -eq $clearAck -and $null -eq $timeoutLine -and (Get-Date) -lt $deadline) {
    $new = Read-NewLogLines -Path $script:LogPath -FromIndex $seen
    for ($i = 0; $i -lt $new.Count; $i++) {
      $line = $new[$i]
      $abs = $seen + $i + 1
      if ($null -eq $clearLine) {
        if ($line -match 'cleared \(') {
          $clearLine = $line
          $clearAbs = $abs
        }
      } else {
        if ($line -match 'push ack timeout nonce=') {
          $timeoutLine = $line
          $timeoutAbs = $abs
          break
        }
        if ($line -match 'push ack nonce=') {
          $clearAck = $line
          $clearAckAbs = $abs
          break
        }
      }
    }
    $seen += $new.Count
    if ($proc.HasExited) { $appDied = $true; break }
    if ($null -eq $clearAck -and $null -eq $timeoutLine) { Start-Sleep -Milliseconds 250 }
  }
  if ($null -ne $timeoutLine) {
    Add-Evidence "clear:   (log line $clearAbs) $clearLine"
    Add-Evidence "timeout: (log line $timeoutAbs) $timeoutLine"
    Add-LogContext 6
    Fail "the clear was NOT acked: 'push ack timeout nonce=' appeared between the 'cleared (' line and any ack - the stuck-card bug; the card may still be showing in Discord."
  }
  if ($null -eq $clearLine) {
    Add-LogContext 8
    if ($appDied) {
      Fail "the app exited (exit code $($proc.ExitCode)) before any 'cleared (' line."
    }
    Fail "no 'cleared (' line appeared within ${ClearTimeoutSeconds}s of the close request."
  }
  if ($null -eq $clearAck) {
    Add-LogContext 8
    if ($appDied) {
      Fail "the app exited (exit code $($proc.ExitCode)) with the clear still unacked."
    }
    Fail "the 'cleared (' line appeared but no 'push ack nonce=' followed within ${ClearTimeoutSeconds}s (unacked clear)."
  }
  Add-Evidence "clear:     (log line $clearAbs) $clearLine"
  Add-Evidence "clear ack: (log line $clearAckAbs) $clearAck"
  Write-Host "  $clearLine"
  Write-Host "  $clearAck"

  Add-Evidence 'verdict: card acked AND player closed AND clear acked (no ack timeout between clear and ack)'
  $scriptExit = 0
} catch {
  $msg = $_.Exception.Message
  if ($msg -and $msg.StartsWith($script:FailPrefix)) {
    Write-Host ('CHECK FAILED: ' + $msg.Substring($script:FailPrefix.Length)) -ForegroundColor Red
  } else {
    Write-Host "LIVE CHECK FAILED (unexpected error): $msg" -ForegroundColor Red
  }
} finally {
  if ($script:PlayerLaunched -and (Get-Process -Name PotPlayerMini64 -ErrorAction SilentlyContinue)) {
    Write-Host '[live-check] cleanup: PotPlayer still running - sending the same gentle close'
    if (-not (Close-PotPlayerGently -TimeoutSeconds 15)) {
      Write-Host 'CLEANUP: PotPlayer is still running; close it manually (never force-killed here).' -ForegroundColor Yellow
    }
  }
  Stop-StartedApp
  Restore-LogIfUnchanged
}

Write-Host ''
Write-Host '[live-check] evidence'
foreach ($e in $script:Evidence) { Write-Host "  $e" }
if ($scriptExit -eq 0) {
  Write-Host 'LIVE CHECK PASSED: card acked, PotPlayer closed gently, clear acked.' -ForegroundColor Green
} else {
  Write-Host "LIVE CHECK FAILED (exit $scriptExit): see the CHECK FAILED line above and the evidence block." -ForegroundColor Red
}
exit $scriptExit
