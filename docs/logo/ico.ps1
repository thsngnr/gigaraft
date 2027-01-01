param($dir,$out)
Add-Type -AssemblyName System.Drawing
$strip=[Drawing.Bitmap]::new("$dir\strip.png"); $parts=@()
foreach($line in Get-Content "$dir\at.txt"){ $s,$x=$line.Split(',')|%{[int]$_}
  $b=$strip.Clone([Drawing.Rectangle]::new($x,0,$s,$s),[Drawing.Imaging.PixelFormat]::Format32bppArgb); $b.Save("$dir\$s.png")
  if($s -eq 128){$b.Dispose();continue}
  $m=[IO.MemoryStream]::new()
  if($s -eq 256){$b.Save($m,[Drawing.Imaging.ImageFormat]::Png)} else {
    $w=[IO.BinaryWriter]::new($m); $w.Write([int]40);$w.Write([int]$s);$w.Write([int](2*$s));$w.Write([int16]1);$w.Write([int16]32);0..5|%{$w.Write([int]0)}
    for($y=$s-1;$y -ge 0;$y--){for($i=0;$i -lt $s;$i++){$w.Write($b.GetPixel($i,$y).ToArgb())}}
    $w.Write([byte[]]::new([Math]::Ceiling($s/32)*4*$s)) }
  $parts+=,@($s,$m.ToArray()); $b.Dispose() }
$f=[IO.BinaryWriter]::new([IO.File]::Create($out)); $f.Write([int16]0);$f.Write([int16]1);$f.Write([int16]$parts.Count); $at=6+16*$parts.Count
foreach($p in $parts){$d=[byte]($p[0]%256);$f.Write($d);$f.Write($d);$f.Write([int16]0);$f.Write([int16]1);$f.Write([int16]32);$f.Write([int]$p[1].Length);$f.Write([int]$at);$at+=$p[1].Length}
foreach($p in $parts){$f.Write([byte[]]$p[1])}; $f.Close(); "$out $((Get-Item $out).Length) bayt, $($parts.Count) boyut"
