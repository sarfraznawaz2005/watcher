# Shared by the other scripts.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Dist = Join-Path $Root 'dist'
$OutputEncoding = [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false

function Need-Tool($name, $hint) {
    if (-not (Get-Command $name -ErrorAction SilentlyContinue)) {
        Write-Host "Missing tool: $name. $hint" -ForegroundColor Red
        exit 1
    }
}

# Runs a program and gives its output. What it writes to stderr is no PowerShell error.
function Quiet([scriptblock]$run) {
    $ErrorActionPreference = 'Continue'
    & $run 2>$null
}

# The only place with the version number.
function Get-Version {
    [regex]::Match([IO.File]::ReadAllText((Join-Path $Root 'Cargo.toml')), '(?m)^version = "([^"]*)"').Groups[1].Value
}
