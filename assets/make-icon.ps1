# Regenerates watch.ico and watch.png: an eye whose iris holds a diff's - and +.
Add-Type -AssemblyName System.Drawing
function Draw([int]$s) {
  $b = New-Object Drawing.Bitmap $s, $s
  $g = [Drawing.Graphics]::FromImage($b); $g.SmoothingMode = 'AntiAlias'
  $k = $s / 256.0
  $r = New-Object Drawing.Drawing2D.GraphicsPath
  $d = 112 * $k; $m = 8 * $k; $e = $s - $m - $d
  $r.AddArc($m,$m,$d,$d,180,90); $r.AddArc($e,$m,$d,$d,270,90); $r.AddArc($e,$e,$d,$d,0,90); $r.AddArc($m,$e,$d,$d,90,90); $r.CloseFigure()
  $g.FillPath((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(27,34,48))), $r)
  $eye = New-Object Drawing.Drawing2D.GraphicsPath
  $eye.AddBezier(32*$k,128*$k, 84*$k,56*$k, 172*$k,56*$k, 224*$k,128*$k)
  $eye.AddBezier(224*$k,128*$k, 172*$k,200*$k, 84*$k,200*$k, 32*$k,128*$k); $eye.CloseFigure()
  $g.FillPath((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(236,241,250))), $eye)
  $g.SetClip($eye)
  $c = New-Object Drawing.RectangleF (82*$k),(82*$k),(92*$k),(92*$k)
  $g.FillPie((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(232,93,93))), $c.X,$c.Y,$c.Width,$c.Height,90,180)
  $g.FillPie((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(55,184,118))), $c.X,$c.Y,$c.Width,$c.Height,270,180)
  $g.FillEllipse((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(27,34,48))), 110*$k,110*$k,36*$k,36*$k)
  $g.Dispose(); $ms = New-Object IO.MemoryStream; $b.Save($ms,'Png'); ,$ms.ToArray()
}
$sizes = 16,20,24,32,48,64,256
$png = $sizes | ForEach-Object { ,(Draw $_) }
$o = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $o
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$off = 6 + 16 * $sizes.Count
for ($i=0; $i -lt $sizes.Count; $i++) {
  $z = [byte]($sizes[$i] % 256); $w.Write($z); $w.Write($z); $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]32)
  $w.Write([uint32]$png[$i].Length); $w.Write([uint32]$off); $off += $png[$i].Length
}
$png | ForEach-Object { $w.Write([byte[]]$_) }
[IO.File]::WriteAllBytes("$PSScriptRoot\watch.ico", $o.ToArray())
[IO.File]::WriteAllBytes("$PSScriptRoot\watch.png", [byte[]](Draw 64))
