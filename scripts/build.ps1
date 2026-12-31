# Tests and builds Watch, checks that it is fit for other PCs, and packs it: dist\Watch-<version>-windows-x64.zip
. "$PSScriptRoot\common.ps1"
Set-Location $Root
Need-Tool cargo 'Install Rust from https://rustup.rs'
$version = Get-Version
$zip = "$Dist\Watch-$version-windows-x64.zip"

function Fail($why) { Write-Host "`n$why" -ForegroundColor Red; exit 1 }
# cargo writes its normal messages to stderr.
function Cargo-Run { $ErrorActionPreference = 'Continue'; & cargo @args; if ($LASTEXITCODE -ne 0) { Fail "cargo $args failed. The reason is above." } }

# crt-static: runs without the Visual C++ runtime, which not every PC has.
# remap-path-prefix: otherwise the program contains folder names of this PC, with the user name.
$home_ = $env:USERPROFILE
$env:CARGO_ENCODED_RUSTFLAGS = @('-Ctarget-feature=+crt-static', "--remap-path-prefix=$home_=~", "--remap-path-prefix=$Root=watch") -join [char]0x1f

Write-Host "== Tests" -ForegroundColor Cyan
Cargo-Run test --release
Write-Host "== Build $version" -ForegroundColor Cyan
Cargo-Run build --release
$exe = "$Root\target\release\watch.exe"

Write-Host '== Checks' -ForegroundColor Cyan
$says = (Get-Item $exe).VersionInfo.ProductVersion
if ($says -notmatch "^$([regex]::Escape($version))(\.0)?$") { Fail "The build says version '$says', not $version." }
$raw = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($exe))
if ($raw -match '(?i)vcruntime\d+\.dll') { Fail 'The program needs the Visual C++ runtime and would not start on every PC.' }
if ($raw.IndexOf($home_, [StringComparison]::OrdinalIgnoreCase) -ge 0) { Fail 'The program contains the user folder of this PC.' }
Write-Host 'Version, runtime and private paths: fine.'

Write-Host '== Pack' -ForegroundColor Cyan
if (Test-Path $Dist) { Remove-Item -Recurse -Force $Dist }
$dir = "$Dist\Watch"
New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item $exe "$dir\Watch.exe"
Copy-Item "$Root\LICENSE" "$dir\LICENSE.txt"
# The licenses of the libraries inside have to come along.
$meta = Quiet { cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc } | Out-String | ConvertFrom-Json
if (-not $meta.packages) { Fail 'cargo gave no list of libraries.' }
$text = New-Object Text.StringBuilder
[void]$text.AppendLine("Watch contains these open source libraries.`r`n")
$same = @{}
foreach ($p in $meta.packages | Where-Object name -ne 'watch' | Sort-Object name, version) {
    [void]$text.AppendLine("$($p.name) $($p.version) | $($p.license) | $($p.repository)")
    $files = Get-ChildItem (Split-Path -Parent $p.manifest_path) -File | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE)' }
    foreach ($f in $files) {
        $t = [IO.File]::ReadAllText($f.FullName).Trim()
        if (-not $same.ContainsKey($t)) { $same[$t] = New-Object Collections.ArrayList }
        [void]$same[$t].Add($p.name)
    }
}
foreach ($t in $same.Keys | Sort-Object { $same[$_][0] }) {
    [void]$text.AppendLine("`r`n$('=' * 78)`r`n$(($same[$t] | Select-Object -Unique) -join ', ')`r`n$('=' * 78)`r`n`r`n$t")
}
[IO.File]::WriteAllText("$dir\THIRD-PARTY.txt", $text.ToString())
& "$env:SystemRoot\System32\tar.exe" -a -cf $zip -C $Dist Watch
if ($LASTEXITCODE -ne 0) { Fail 'The zip failed.' }
Write-Host ("Done: $zip ({0:N1} MB)" -f ((Get-Item $zip).Length / 1MB)) -ForegroundColor Green
exit 0
