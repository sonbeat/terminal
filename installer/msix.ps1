# powershell -File installer\msix.ps1 -Exe <kick-terminal.exe>
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$ver = (Select-String "$root\desktop\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$out = "$root\target\msix"
Remove-Item $out -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory "$out\Assets", "$out\licenses" | Out-Null
Copy-Item $Exe "$out\kick-terminal.exe"
Copy-Item "$root\desktop\assets\OFL-*.txt" "$out\licenses"
$xml = [IO.File]::ReadAllText("$PSScriptRoot\msix\AppxManifest.xml").Replace('{VER}', $ver)
[IO.File]::WriteAllText("$out\AppxManifest.xml", $xml)

Add-Type -AssemblyName System.Drawing
$src = [Drawing.Image]::FromFile("$root\assets\terminal-1024.png")
$icons = @{ StoreLogo = 50; Square44x44Logo = 44; Square150x150Logo = 150; 'Square44x44Logo.scale-200' = 88; 'Square150x150Logo.scale-200' = 300 }
foreach ($s in 16, 24, 32, 48, 256) {
    $icons["Square44x44Logo.targetsize-$s"] = $s
    $icons["Square44x44Logo.targetsize-${s}_altform-unplated"] = $s
}
foreach ($i in $icons.GetEnumerator()) {
    $b = New-Object Drawing.Bitmap $i.Value, $i.Value
    $g = [Drawing.Graphics]::FromImage($b)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.DrawImage($src, 0, 0, $i.Value, $i.Value)
    $b.Save("$out\Assets\$($i.Key).png")
    $g.Dispose(); $b.Dispose()
}
$src.Dispose()

$kit = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" | Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1 -ExpandProperty DirectoryName
$cfg = "$root\target\priconfig.xml"
& "$kit\makepri.exe" createconfig /cf $cfg /dq vi-VN /o | Out-Null
if ($LASTEXITCODE) { throw 'makepri createconfig' }
& "$kit\makepri.exe" new /pr $out /cf $cfg /of "$out\resources.pri" /mn "$out\AppxManifest.xml" /o | Out-Null
if ($LASTEXITCODE) { throw 'makepri new' }
& "$kit\makeappx.exe" pack /o /d $out /p "$root\target\setup\KICK-Terminal-$ver.msix" | Select-Object -Last 1
if ($LASTEXITCODE) { throw 'makeappx' }
