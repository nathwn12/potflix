Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'


function Add-RoundRect($gp, $x, $y, $w, $h, $r) {
  $d = $r * 2
  $gp.AddArc($x, $y, $d, $d, 180, 90)
  $gp.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
  $gp.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
  $gp.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
  $gp.CloseFigure()
}

function New-Icon($size, $path, $kind) {
  $k = $size / 512.0
  $bmp = New-Object System.Drawing.Bitmap($size, $size)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
  $g.Clear([System.Drawing.Color]::Transparent)
  $red = New-Object System.Drawing.SolidBrush([System.Drawing.ColorTranslator]::FromHtml('#E5343F'))
  $white = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)

  $tile = New-Object System.Drawing.Drawing2D.GraphicsPath
  Add-RoundRect $tile (40*$k) (40*$k) (432*$k) (432*$k) (96*$k)
  $g.FillPath($red, $tile)
  $tile.Dispose()

  if ($kind -eq 'logo') {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $p.AddLine(159*$k, 386*$k, 159*$k, 126*$k)
    $p.AddLine(159*$k, 126*$k, 288*$k, 126*$k)
    $p.AddArc(223*$k, 126*$k, 130*$k, 130*$k, 270, 180)
    $p.AddLine(288*$k, 256*$k, 223*$k, 256*$k)
    $p.AddLine(223*$k, 256*$k, 223*$k, 386*$k)
    $p.CloseFigure()
    $g.FillPath($white, $p)
    $p.Dispose()
    $notch = [System.Drawing.PointF[]]@(
      [System.Drawing.PointF]::new([float](246.4*$k), [float](149.4*$k)),
      [System.Drawing.PointF]::new([float](246.4*$k), [float](232.6*$k)),
      [System.Drawing.PointF]::new([float](329.6*$k), [float](191*$k))
    )
    $g.FillPolygon($red, $notch)
    $g.Flush()
    $rect = New-Object System.Drawing.Rectangle(0, 0, $bmp.Width, $bmp.Height)
    $ldata = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
      $stride = $ldata.Stride
      $bytes = New-Object byte[] ($stride * $bmp.Height)
      [System.Runtime.InteropServices.Marshal]::Copy($ldata.Scan0, $bytes, 0, $bytes.Length)
      $aMinX = $bmp.Width; $aMaxX = -1; $aMinY = $bmp.Height; $aMaxY = -1
      $wMinX = $bmp.Width; $wMaxX = -1; $wMinY = $bmp.Height; $wMaxY = -1
      for ($yy = 0; $yy -lt $bmp.Height; $yy++) {
        $row = $yy * $stride
        for ($xx = 0; $xx -lt $bmp.Width; $xx++) {
          $ii = $row + $xx * 4
          $bv = $bytes[$ii]; $gv = $bytes[$ii+1]; $rv = $bytes[$ii+2]; $av = $bytes[$ii+3]
          if ($av -gt 8) {
            if ($xx -lt $aMinX) { $aMinX = $xx }
            if ($xx -gt $aMaxX) { $aMaxX = $xx }
            if ($yy -lt $aMinY) { $aMinY = $yy }
            if ($yy -gt $aMaxY) { $aMaxY = $yy }
            if ($rv -gt 230 -and $gv -gt 230 -and $bv -gt 230) {
              if ($xx -lt $wMinX) { $wMinX = $xx }
              if ($xx -gt $wMaxX) { $wMaxX = $xx }
              if ($yy -lt $wMinY) { $wMinY = $yy }
              if ($yy -gt $wMaxY) { $wMaxY = $yy }
            }
          }
        }
      }
    } finally {
      $bmp.UnlockBits($ldata)
    }
    $mL = $wMinX - $aMinX; $mR = $aMaxX - $wMaxX; $mT = $wMinY - $aMinY; $mB = $aMaxY - $wMaxY
    $aCx = ($aMinX + $aMaxX) / 2.0; $wCx = ($wMinX + $wMaxX) / 2.0
    $aCy = ($aMinY + $aMaxY) / 2.0; $wCy = ($wMinY + $wMaxY) / 2.0
    Write-Host "centred $path tile x[$aMinX..$aMaxX] y[$aMinY..$aMaxY], white x[$wMinX..$wMaxX] y[$wMinY..$wMaxY] margins L=$mL R=$mR T=$mT B=$mB"
    if (([Math]::Abs($wCx - $aCx) -gt 1) -or ([Math]::Abs($wCy - $aCy) -gt 1) -or ([Math]::Abs($mL - $mR) -gt 1) -or ([Math]::Abs($mT - $mB) -gt 1)) {
      throw "OFF-CENTRE mark in ${path}: tile x[$aMinX..$aMaxX] y[$aMinY..$aMaxY], white x[$wMinX..$wMaxX] y[$wMinY..$wMaxY] margins L=$mL R=$mR T=$mT B=$mB centres alpha=($aCx,$aCy) white=($wCx,$wCy)"
    }
  } elseif ($kind -eq 'play') {
    $tri = [System.Drawing.PointF[]]@(
      [System.Drawing.PointF]::new([float](216*$k), [float](176*$k)),
      [System.Drawing.PointF]::new([float](216*$k), [float](336*$k)),
      [System.Drawing.PointF]::new([float](336*$k), [float](256*$k))
    )
    $g.FillPolygon($white, $tri)
  } elseif ($kind -eq 'pause') {
    $g.FillRectangle($white, 196*$k, 176*$k, 56*$k, 160*$k)
    $g.FillRectangle($white, 260*$k, 176*$k, 56*$k, 160*$k)
  } else {
    $g.FillRectangle($white, 186*$k, 186*$k, 140*$k, 140*$k)
  }
  $g.Dispose(); $red.Dispose(); $white.Dispose()
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
  Write-Host "wrote $path"
}

$root = Split-Path $MyInvocation.MyCommand.Path -Parent | Split-Path -Parent
New-Icon 256 "$root\src\main\resources\icon.png" 'logo'
New-Icon 1024 "$root\assets\discord\logo.png" 'logo'
New-Icon 512 "$root\assets\discord\play.png" 'play'
New-Icon 512 "$root\assets\discord\pause.png" 'pause'
New-Icon 512 "$root\assets\discord\stop.png" 'stop'
