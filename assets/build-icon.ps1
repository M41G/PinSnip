# Rebuilds pinsnip.ico from the two SVGs: the simplified one for 16-24 px, the full one above.
# Renders with headless Edge; every icon entry is stored as PNG (supported since Vista).
# Run  node assets/shrink-icon.js  afterwards: it cuts the icon to under half the size.
$here = $PSScriptRoot
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
$work = Join-Path $env:TEMP ("pinsnip-icon-" + [guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null

function Render-Svg([string]$svg, [int]$size) {
    $png = Join-Path $work "$size.png"
    $page = Join-Path $work "$size.html"
    $src = ([uri](Join-Path $here $svg)).AbsoluteUri
    "<html><body style='margin:0;background:transparent'><img src='$src' style='display:block;width:${size}px;height:${size}px'></body></html>" |
        Set-Content $page -Encoding utf8
    & $edge --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 --default-background-color=00000000 `
        "--user-data-dir=$work\profile" "--window-size=$size,$size" "--screenshot=$png" ([uri]$page).AbsoluteUri 2>$null | Out-Null
    for ($wait = 0; -not (Test-Path $png) -and $wait -lt 50; $wait++) { Start-Sleep -Milliseconds 100 }  # msedge.exe may return first
    Start-Sleep -Milliseconds 200
    , [IO.File]::ReadAllBytes($png)   # leading comma: return the byte[] whole, not unrolled
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 256
$images = foreach ($size in $sizes) {
    $svg = if ($size -le 24) { "pinsnip-icon-small.svg" } else { "pinsnip-icon.svg" }
    , (Render-Svg $svg $size)
}
foreach ($image in $images) { if ($image.Length -lt 100) { throw "render failed" } }

$out = New-Object IO.MemoryStream
$writer = New-Object IO.BinaryWriter $out
$writer.Write([uint16]0); $writer.Write([uint16]1); $writer.Write([uint16]$sizes.Count)   # ICONDIR
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {                                               # ICONDIRENTRY
    $side = [byte]($sizes[$i] % 256)                                                    # 0 means 256
    $writer.Write($side); $writer.Write($side); $writer.Write([byte]0); $writer.Write([byte]0)
    $writer.Write([uint16]1); $writer.Write([uint16]32)
    $writer.Write([uint32]$images[$i].Length); $writer.Write([uint32]$offset)
    $offset += $images[$i].Length
}
foreach ($image in $images) { $writer.Write($image) }
[IO.File]::WriteAllBytes((Join-Path $here "pinsnip.ico"), $out.ToArray())
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
"pinsnip.ico: $($sizes -join ', ') px, $($out.Length) bytes"
