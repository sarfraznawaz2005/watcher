# The whole release: checks, version, tests, build, notes, commit, push, GitHub release.
# Nothing leaves this PC before "Publish", and every stop until then puts the old version number back.
param([string]$Version, [string]$NotesFile)
. "$PSScriptRoot\common.ps1"
. "$PSScriptRoot\notes.ps1"
if ($NotesFile) { $NotesFile = (Resolve-Path $NotesFile).Path }
Set-Location $Root
$toml = Join-Path $Root 'Cargo.toml'
$lock = Join-Path $Root 'Cargo.lock'
$text = [IO.File]::ReadAllText($toml)
$lockText = [IO.File]::ReadAllText($lock)
$changed = $false

function Stop-Release($why) {
    if ($changed) {
        [IO.File]::WriteAllText($toml, $text)
        [IO.File]::WriteAllText($lock, $lockText)
    }
    Write-Host "`n$why`nNothing was published." -ForegroundColor Red
    exit 1
}

Write-Host '== Checks' -ForegroundColor Cyan
Need-Tool git 'Install Git from https://git-scm.com'
Need-Tool gh 'Install GitHub CLI from https://cli.github.com, then run: gh auth login'
$now = Get-Version
Write-Host "Current version: $now"
if (-not $Version) { $Version = (Read-Host 'New version').Trim() }
if ($Version -notmatch '^\d+\.\d+\.\d+$') { Stop-Release 'Give the version as three numbers, for example 1.0.0.' }
# The same number is fine as long as it is not on GitHub yet.
if ([version]$Version -lt [version]$now) { Stop-Release "$Version is lower than the current version $now." }
Quiet { gh auth status } | Out-Null
if ($LASTEXITCODE -ne 0) { Stop-Release 'GitHub does not know you. Run this once, then try again:  gh auth login' }
Quiet { git fetch --tags --quiet }
if ($LASTEXITCODE -ne 0) { Stop-Release 'Cannot reach GitHub. Check the internet connection, then try again.' }
if ((git branch --show-current) -ne 'main') { Stop-Release 'Releases are made from the branch main. Switch to it first.' }
$behind = Quiet { git rev-list --count 'HEAD..@{u}' }
if ($LASTEXITCODE -ne 0) { Stop-Release 'This branch is not on GitHub yet. Push it once first.' }
if ([int]$behind) { Stop-Release "GitHub has $behind commit(s) that this PC does not have. Run  git pull  first." }
$online = @(Quiet { gh release list --limit 100 --json tagName --jq '.[].tagName' })
if ($LASTEXITCODE -ne 0) { Stop-Release 'GitHub did not give the list of releases. Try again later.' }
if ($online -contains "v$Version") { Stop-Release "Version $Version is already on GitHub. Take a higher number." }
$open = @(git status --porcelain)
# Uncommitted work would be published without the check for keys in push.bat.
if ($open) { Stop-Release "These changes are not committed:`n  $($open -join "`n  ")`nRun push.bat first, then release.bat again." }

$changed = $true
[IO.File]::WriteAllText($toml, ([regex]'(?m)^version = "[^"]*"').Replace($text, "version = `"$Version`"", 1))
powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\build.ps1"
if ($LASTEXITCODE -ne 0) { Stop-Release 'The tests or the build failed. The reason is above.' }
$zip = "$Dist\Watch-$Version-windows-x64.zip"
$notes = "$Dist\notes-$Version.md"
if ($NotesFile) { Copy-Item $NotesFile $notes } else { New-Notes $notes | Out-Null }
Write-Host "`n$([IO.File]::ReadAllText($notes))"

Write-Host '== Publish' -ForegroundColor Cyan
if (git status --porcelain) {
    git commit --quiet -m "Watch $Version" -- Cargo.toml Cargo.lock
    if ($LASTEXITCODE -ne 0) { Stop-Release 'git commit failed. The reason is above.' }
}
$changed = $false # the new number is in a commit now
function Stop-Late($why) { Write-Host "`n$why`nThe commit is safe on this PC. Solve the problem, then run release.bat again with $Version." -ForegroundColor Red; exit 1 }
$ErrorActionPreference = 'Continue' # git and gh write normal messages to stderr
git push --quiet
if ($LASTEXITCODE -ne 0) { Stop-Late 'git push failed. The reason is above.' }
# --target: the tag goes on exactly this commit.
gh release create "v$Version" $zip --target (git rev-parse HEAD) --title "Watch $Version" --notes-file $notes
if ($LASTEXITCODE -ne 0) { Stop-Late 'GitHub did not take the release. The reason is above.' }
$sha = 'sha256:' + (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
for ($i = 0; $i -lt 5; $i++) {
    $there = Quiet { gh release view "v$Version" --json assets --jq '.assets[].digest' }
    if ($there) { break }
    Start-Sleep -Seconds 2 # GitHub may need a moment
}
if ($there -ne $sha) {
    Write-Host "`nThe release is online, but its zip is not the same as on this PC. Delete that release on GitHub, then run release.bat again with $Version." -ForegroundColor Red
    exit 1
}
Quiet { git fetch --tags --quiet }

# The copy in this folder is the one the right-click menu opens. A running program can be renamed, not replaced.
try {
    $mine = "$Root\Watch.exe"
    Remove-Item -Force "$Root\Watch-old.exe" -ErrorAction SilentlyContinue
    if (Test-Path $mine) { Move-Item -Force $mine "$Root\Watch-old.exe" }
    Copy-Item "$Dist\Watch\Watch.exe" $mine
    Remove-Item -Force "$Root\Watch-old.exe" -ErrorAction SilentlyContinue
} catch { Write-Host "Your own Watch.exe was not updated: $_" -ForegroundColor Yellow }
Write-Host "`nPublished: Watch $Version" -ForegroundColor Green
exit 0
