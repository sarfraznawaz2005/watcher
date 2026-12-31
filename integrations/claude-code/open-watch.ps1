# Claude Code hook: opens Watch on a git project when Claude changes its code.
# Set-up: https://github.com/sarfraznawaz2005/watcher#open-watch-by-itself-with-claude-code
#
# Runs in the background on Edit and Write, and after Bash, which reports the files it changed.
# Opens Watch once per request, and not when it already shows the project. Changes to
# documents, temporary files and .claude folders do not count. It never blocks Claude.
$ErrorActionPreference = 'Stop'
$notCode = '.md', '.markdown', '.txt', '.rst', '.log', '.lock', '.tmp', '.bak', '.pdf', '.docx', '.png', '.jpg', '.jpeg', '.gif', '.ico', '.webp'
$state = Join-Path ([IO.Path]::GetTempPath()) 'claude-code-watch'

# The environment variable WATCH_EXE, else the program behind "Watch Changes" in the right-click menu.
function Find-Watch {
    if ($env:WATCH_EXE) { return $env:WATCH_EXE }
    $key = Get-Item 'HKCU:\Software\Classes\Directory\shell\WatchChanges\command' -ErrorAction SilentlyContinue
    if ($key) { return ([string]$key.GetValue('')).Split('"')[1] }
}

function Find-Project($file) {
    $dir = [IO.Path]::GetDirectoryName($file)
    while ($dir) {
        if (Test-Path -LiteralPath (Join-Path $dir '.git')) { return $dir }
        $dir = [IO.Path]::GetDirectoryName($dir)
    }
}

try {
    $in = (New-Object IO.StreamReader([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)).ReadToEnd() | ConvertFrom-Json
    $files = if ($in.hook_event_name -eq 'PreToolUse') { $in.tool_input.file_path; $in.tool_input.notebook_path }
             else { $in.tool_response.bashEditDiff.files | ForEach-Object { $_.filePath } }
    $temp = (Get-Item -LiteralPath ([IO.Path]::GetTempPath())).FullName.TrimEnd('\') + '\'
    $projects = foreach ($f in $files) {
        if (-not $f) { continue }
        $f = [IO.Path]::GetFullPath([IO.Path]::Combine([string]$in.cwd, $f))
        if ($notCode -contains [IO.Path]::GetExtension($f) -or $f -match '\\\.(claude|git)\\' -or $f.StartsWith($temp, 'OrdinalIgnoreCase')) { continue }
        Find-Project $f
    }
    foreach ($p in $projects | Sort-Object -Unique) {
        # Once per request, so that a window you close stays closed.
        New-Item -ItemType Directory -Force $state | Out-Null
        Get-ChildItem $state -File | Where-Object LastWriteTime -lt (Get-Date).AddDays(-2) | Remove-Item -ErrorAction SilentlyContinue
        $sha = [Security.Cryptography.SHA1]::Create()
        $id = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes("$($in.session_id)|$($in.prompt_id)|$($p.ToLower())"))) -replace '-'
        try { [IO.File]::Open((Join-Path $state $id), 'CreateNew').Close() } catch { continue }

        $title = "$(Split-Path -Leaf $p) $([char]0x2013) Watch"
        if (Get-Process | Where-Object MainWindowTitle -eq $title) { continue }
        $watch = Find-Watch
        if (-not $watch -or -not (Test-Path -LiteralPath $watch)) {
            '{"systemMessage": "Watch was not found. Turn on its right-click menu in Settings, or set WATCH_EXE to the path of Watch.exe."}'
            break
        }
        Start-Process -FilePath $watch -ArgumentList "`"$p`""
    }
} catch {
    New-Item -ItemType Directory -Force $state | Out-Null
    Add-Content (Join-Path $state 'error.log') "$(Get-Date -Format s) $_"
}
exit 0
