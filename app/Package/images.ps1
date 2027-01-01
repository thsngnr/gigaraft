# Makes the pictures of the package from the sizes in Gigaraft.ico. Nothing is scaled: every size was drawn by itself.
Add-Type -AssemblyName System.Drawing
$ico = [IO.File]::ReadAllBytes("$PSScriptRoot\..\Assets\Gigaraft.ico")
$frames = @{}
for ($i = 0; $i -lt [BitConverter]::ToInt16($ico, 4); $i++) {
    $at = 6 + 16 * $i
    $size = if ($ico[$at] -eq 0) { 256 } else { [int]$ico[$at] }
    $start = [BitConverter]::ToInt32($ico, $at + 12)
    if ($size -eq 256) {
        $length = [BitConverter]::ToInt32($ico, $at + 8)
        $frames[$size] = [Drawing.Bitmap]::new([IO.MemoryStream]::new($ico, $start, $length))
        continue
    }
    $picture = [Drawing.Bitmap]::new($size, $size, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    for ($y = 0; $y -lt $size; $y++) {
        for ($x = 0; $x -lt $size; $x++) {
            $color = [BitConverter]::ToInt32($ico, $start + 40 + 4 * (($size - 1 - $y) * $size + $x))
            $picture.SetPixel($x, $y, [Drawing.Color]::FromArgb($color))
        }
    }
    $frames[$size] = $picture
}
function Save-Picture($name, $canvas, $size) {
    $picture = [Drawing.Bitmap]::new($canvas, $canvas, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $graphics = [Drawing.Graphics]::FromImage($picture)
    $corner = [int](($canvas - $size) / 2)
    $graphics.DrawImageUnscaled($frames[$size], $corner, $corner)
    $graphics.Dispose()
    $picture.Save("$PSScriptRoot\$name.png", [Drawing.Imaging.ImageFormat]::Png)
}
Save-Picture 'StoreLogo.scale-100' 50 48
Save-Picture 'StoreLogo.scale-200' 100 96
Save-Picture 'Square44x44Logo.scale-100' 44 40
Save-Picture 'Square44x44Logo.scale-200' 88 80
foreach ($size in 16, 24, 32, 48, 256) {
    Save-Picture "Square44x44Logo.targetsize-$size" $size $size
    Save-Picture "Square44x44Logo.targetsize-${size}_altform-unplated" $size $size
    Save-Picture "Square44x44Logo.targetsize-${size}_altform-lightunplated" $size $size
}
Save-Picture 'Square150x150Logo.scale-100' 150 72
Save-Picture 'Square150x150Logo.scale-200' 300 256
"$($frames.Keys | Sort-Object)"
