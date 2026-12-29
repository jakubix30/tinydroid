//! Multi-pass Windows OCR (`Windows.Media.Ocr`) helper — zero external downloads/binaries.
//! Runs up to 3 passes automatically so text on light, dark, colored, or small UI buttons is detected:
//!   1. Raw frame
//!   2. Grayscale high-contrast inverted (catches light text on dark/colored backgrounds)
//!   3. 2x upscaled frame (catches tiny text labels)
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug)]
pub struct OcrMatch {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub cx: i32,
    pub cy: i32,
    pub pass: u8,
}

#[cfg(windows)]
const PS_OCR_SCRIPT: &str = r#"
param([string]$ImgPath, [string]$Query, [string]$Lang)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.SoftwareBitmap, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Storage.Streams.RandomAccessStreamReference, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Storage.StorageFile, Windows.Foundation, ContentType=WindowsRuntime]

function Await($op, $type) {
  $m = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
  $task = $m.MakeGenericMethod($type).Invoke($null, @($op))
  $task.Wait() | Out-Null
  return $task.Result
}

function Run-Ocr([string]$path, [double]$scale, [int]$passNum) {
  $file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($path)) ([Windows.Storage.StorageFile])
  $stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
  $decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
  $bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
  $engine = $null
  if ($Lang) {
    $l = New-Object Windows.Globalization.Language($Lang)
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($l)
  }
  if (-not $engine) {
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
  }
  if (-not $engine) {
    $l = New-Object Windows.Globalization.Language('en-US')
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($l)
  }
  $res = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
  $stream.Dispose()
  $hits = @()
  $q = $Query.ToLowerInvariant()
  foreach ($line in $res.Lines) {
    $lt = $line.Text
    if ($lt -and $lt.ToLowerInvariant().Contains($q)) {
      $minX = 999999; $minY = 999999; $maxX = 0; $maxY = 0
      foreach ($w in $line.Words) {
        $r = $w.BoundingRect
        if ($r.X -lt $minX) { $minX = $r.X }
        if ($r.Y -lt $minY) { $minY = $r.Y }
        if (($r.X + $r.Width) -gt $maxX) { $maxX = $r.X + $r.Width }
        if (($r.Y + $r.Height) -gt $maxY) { $maxY = $r.Y + $r.Height }
      }
      $x = [int][math]::Round($minX / $scale)
      $y = [int][math]::Round($minY / $scale)
      $bw = [int][math]::Round(($maxX - $minX) / $scale)
      $bh = [int][math]::Round(($maxY - $minY) / $scale)
      $clean = ($lt -replace "`t|`r|`n", ' ').Trim()
      $hits += "$passNum`t$x`t$y`t$bw`t$bh`t$clean"
    }
  }
  return $hits
}

function Save-Preprocessed([string]$srcPath, [string]$dstPath, [double]$scale, [bool]$invertContrast) {
  $src = [System.Drawing.Bitmap]::FromFile($srcPath)
  $nw = [int][math]::Round($src.Width * $scale)
  $nh = [int][math]::Round($src.Height * $scale)
  $dst = New-Object System.Drawing.Bitmap($nw, $nh)
  $g = [System.Drawing.Graphics]::FromImage($dst)
  $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
  if ($invertContrast) {
    $cm = New-Object System.Drawing.Imaging.ColorMatrix
    $cm.Matrix00 = -0.36; $cm.Matrix01 = -0.36; $cm.Matrix02 = -0.36
    $cm.Matrix10 = -0.71; $cm.Matrix11 = -0.71; $cm.Matrix12 = -0.71
    $cm.Matrix20 = -0.09; $cm.Matrix21 = -0.09; $cm.Matrix22 = -0.09
    $cm.Matrix40 = 1.08;  $cm.Matrix41 = 1.08;  $cm.Matrix42 = 1.08
    $attr = New-Object System.Drawing.Imaging.ImageAttributes
    $attr.SetColorMatrix($cm)
    $rect = New-Object System.Drawing.Rectangle(0, 0, $nw, $nh)
    $g.DrawImage($src, $rect, 0, 0, $src.Width, $src.Height, [System.Drawing.GraphicsUnit]::Pixel, $attr)
  } else {
    $g.DrawImage($src, 0, 0, $nw, $nh)
  }
  $g.Dispose(); $src.Dispose()
  $dst.Save($dstPath, [System.Drawing.Imaging.ImageFormat]::Png)
  $dst.Dispose()
}

# Pass 1: raw full-res frame
$h = Run-Ocr $ImgPath 1.0 1
if ($h.Count -gt 0) { $h -join "`n"; exit 0 }

# Pass 2: high-contrast inverted grayscale (light text on dark/colored backgrounds)
$tmp2 = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "td_ocr_p2_$PID.png")
Save-Preprocessed $ImgPath $tmp2 1.0 $true
try {
  $h = Run-Ocr $tmp2 1.0 2
  if ($h.Count -gt 0) { $h -join "`n"; exit 0 }
} finally { Remove-Item -Force -ErrorAction SilentlyContinue $tmp2 }

# Pass 3: 2x upscale (small text / icons)
$tmp3 = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "td_ocr_p3_$PID.png")
Save-Preprocessed $ImgPath $tmp3 2.0 $false
try {
  $h = Run-Ocr $tmp3 2.0 3
  if ($h.Count -gt 0) { $h -join "`n"; exit 0 }
} finally { Remove-Item -Force -ErrorAction SilentlyContinue $tmp3 }
"#;

#[cfg(windows)]
pub fn find_text_in_png(png_path: &Path, query: &str, lang: Option<&str>) -> Result<Vec<OcrMatch>, String> {
    let script_path = std::env::temp_dir().join("td_windows_ocr.ps1");
    if !script_path.exists() {
        std::fs::write(&script_path, PS_OCR_SCRIPT).map_err(|e| format!("write ocr script: {e}"))?;
    }
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &script_path.to_string_lossy(),
        "-ImgPath",
        &png_path.to_string_lossy(),
        "-Query",
        query,
    ]);
    if let Some(l) = lang.filter(|s| !s.is_empty()) {
        cmd.args(["-Lang", l]);
    }
    let out = cmd.output().map_err(|e| format!("spawn powershell ocr: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut matches = vec![];
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 6 {
            continue;
        }
        let pass = cols[0].parse().unwrap_or(1);
        let x: i32 = cols[1].parse().unwrap_or(0);
        let y: i32 = cols[2].parse().unwrap_or(0);
        let w: i32 = cols[3].parse().unwrap_or(0);
        let h: i32 = cols[4].parse().unwrap_or(0);
        matches.push(OcrMatch {
            text: cols[5..].join("\t"),
            x,
            y,
            w,
            h,
            cx: x + w / 2,
            cy: y + h / 2,
            pass,
        });
    }
    Ok(matches)
}

#[cfg(not(windows))]
pub fn find_text_in_png(_png_path: &Path, _query: &str, _lang: Option<&str>) -> Result<Vec<OcrMatch>, String> {
    Err("Windows OCR is only available on Windows".into())
}
