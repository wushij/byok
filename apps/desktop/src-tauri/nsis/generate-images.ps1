# 根据 ../icons/icon-source.png 生成 Windows NSIS 安装器/卸载器专属 BMP 位图。
# 输出为 24 位 BMP（NSIS 默认兼容格式）：
#   - header.bmp  (150x57)：安装与卸载向导右上角顶栏图标（纯白底无缝融合）
#   - sidebar.bmp (164x314)：欢迎页与完成页左侧品牌边栏
#
# 用法：在 apps/desktop/src-tauri/nsis 目录下运行 pwsh -File generate-images.ps1

param(
    [string]$SourceIcon = (Join-Path $PSScriptRoot "..\icons\icon-source.png"),
    [string]$OutDir = $PSScriptRoot,
    [string]$PreviewDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Drawing

if (-not (Test-Path -LiteralPath $SourceIcon)) {
    throw "未找到源图标：$SourceIcon"
}

$src = [System.Drawing.Image]::FromFile((Resolve-Path -LiteralPath $SourceIcon))

function Configure-Graphics([System.Drawing.Graphics]$g) {
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    # 暗底白字使用灰度抗锯齿，避免 ClearType 产生红蓝彩边。
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
}

# 1. header.bmp (150x57, 24bpp RGB)
$headerW = 150
$headerH = 57
$header = New-Object System.Drawing.Bitmap($headerW, $headerH, [System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
$hg = [System.Drawing.Graphics]::FromImage($header)
Configure-Graphics $hg
$hg.Clear([System.Drawing.Color]::White)

$iconSize = 44
$iconX = $headerW - $iconSize - 12
$iconY = [int][Math]::Floor(($headerH - $iconSize) / 2)
$hg.DrawImage($src, $iconX, $iconY, $iconSize, $iconSize)
$hg.Dispose()

$headerPath = Join-Path $OutDir "header.bmp"
$header.Save($headerPath, [System.Drawing.Imaging.ImageFormat]::Bmp)
if ($PreviewDir) {
    $header.Save((Join-Path $PreviewDir "nsis-header-preview.png"), [System.Drawing.Imaging.ImageFormat]::Png)
}
$header.Dispose()

# 2. sidebar.bmp (164x314, 24bpp RGB)
$sideW = 164
$sideH = 314
$side = New-Object System.Drawing.Bitmap($sideW, $sideH, [System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
$sg = [System.Drawing.Graphics]::FromImage($side)
Configure-Graphics $sg

# 深曜石黑渐变底（与 icon-source.png 黑底翠绿双链环色调统一）
$bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.Point(0, 0)),
    (New-Object System.Drawing.Point(0, $sideH)),
    [System.Drawing.Color]::FromArgb(255, 24, 26, 29),
    [System.Drawing.Color]::FromArgb(255, 11, 12, 14)
)
$sg.FillRectangle($bgBrush, 0, 0, $sideW, $sideH)
$bgBrush.Dispose()

# 图标背后的大半径柔和翡翠微光（克制低透明度，避免色带）
$glowPath = New-Object System.Drawing.Drawing2D.GraphicsPath
$glowPath.AddEllipse(-90, -20, 344, 300)
$glowBrush = New-Object System.Drawing.Drawing2D.PathGradientBrush($glowPath)
$glowBrush.CenterColor = [System.Drawing.Color]::FromArgb(30, 16, 224, 130)
$glowBrush.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 18, 20, 22))
$sg.FillPath($glowBrush, $glowPath)
$glowBrush.Dispose()
$glowPath.Dispose()

# 右侧 1px 柔和分割线
$dividerPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(26, 255, 255, 255), 1)
$sg.DrawLine($dividerPen, ($sideW - 1), 0, ($sideW - 1), $sideH)
$dividerPen.Dispose()

# 居中绘制 BYOK 图标（细边框微提层 + 柔和阴影）
$sideIconSize = 76
$sideIconX = [int][Math]::Floor(($sideW - $sideIconSize) / 2)
$sideIconY = 94
$shadowBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(110, 0, 0, 0))
$sg.FillEllipse($shadowBrush, ($sideIconX + 8), ($sideIconY + 64), ($sideIconSize - 16), 16)
$shadowBrush.Dispose()
$sg.DrawImage($src, $sideIconX, $sideIconY, $sideIconSize, $sideIconSize)

# 品牌字标（纯白锐利）
$fontFamily = New-Object System.Drawing.FontFamily("Segoe UI")
$titleFont = New-Object System.Drawing.Font($fontFamily, 14, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Point)
$titleBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(245, 250, 250, 250))
$sf = New-Object System.Drawing.StringFormat
$sf.Alignment = [System.Drawing.StringAlignment]::Center
$sf.LineAlignment = [System.Drawing.StringAlignment]::Near
$sg.DrawString("BYOK", $titleFont, $titleBrush, [float]($sideW / 2), 188.0, $sf)
$titleFont.Dispose()
$titleBrush.Dispose()

# 极细翡翠绿至柔白渐变短线呼应双链环
$barBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.Point(64, 218)),
    (New-Object System.Drawing.Point(100, 218)),
    [System.Drawing.Color]::FromArgb(220, 16, 224, 130),
    [System.Drawing.Color]::FromArgb(220, 240, 244, 242)
)
$sg.FillRectangle($barBrush, 64, 218, 36, 2)
$barBrush.Dispose()

$sf.Dispose()
$fontFamily.Dispose()
$sg.Dispose()

$sidePath = Join-Path $OutDir "sidebar.bmp"
$side.Save($sidePath, [System.Drawing.Imaging.ImageFormat]::Bmp)
if ($PreviewDir) {
    $side.Save((Join-Path $PreviewDir "nsis-sidebar-preview.png"), [System.Drawing.Imaging.ImageFormat]::Png)
}
$side.Dispose()
$src.Dispose()

Write-Output "已生成 $headerPath 与 $sidePath"
