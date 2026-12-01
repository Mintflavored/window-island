param(
    [Parameter(Mandatory)][ValidateSet('codex','claude')][string]$Agent,
    [string]$StatusDirectory = (Join-Path $env:LOCALAPPDATA 'WindowIsland\AssistantStatus')
)
$ErrorActionPreference = 'Stop'
try {
    [Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
    $event = [Console]::In.ReadToEnd() | ConvertFrom-Json
    $session = [string]$event.session_id
    if ($session -notmatch '^[a-zA-Z0-9_-]{1,96}$') { exit 0 }
    $state = switch -CaseSensitive ($event.hook_event_name) {
        'UserPromptSubmit' { 'working' }
        'Stop' { 'done' }
        'SessionEnd' { 'remove' }
        'Interrupt' { 'remove' }
        default { exit 0 }
    }
    $leaf = ($Agent + '-' + $session + '.status')
    $target = Join-Path $StatusDirectory $leaf
    if ($state -eq 'remove') {
        [IO.File]::Delete($target)
        exit 0
    }
    if (-not [string]::IsNullOrWhiteSpace($event.cwd)) {
        $workspace = [IO.Path]::GetFileName(([string]$event.cwd).TrimEnd('\','/')) -replace '[\x00-\x1F\x7F]', ''
        if ($workspace.Length -gt 100) { $workspace = $workspace.Substring(0,100) }
    } else {
        $workspace = ''
    }
    [IO.Directory]::CreateDirectory($StatusDirectory) | Out-Null
    $temporary = Join-Path $StatusDirectory ([guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::WriteAllLines($temporary, [string[]]@($Agent, $state, $workspace), [Text.UTF8Encoding]::new($false))
        if ([IO.File]::Exists($target)) {
            [IO.File]::Replace($temporary, $target, [NullString]::Value)
        } else {
            [IO.File]::Move($temporary, $target)
        }
    } finally {
        [IO.File]::Delete($temporary)
    }
    $cutoff = [DateTime]::UtcNow.AddDays(-1)
    Get-ChildItem -LiteralPath $StatusDirectory -File -Filter '*.status' |
        Where-Object { $_.Name -match '^(codex|claude)-[a-zA-Z0-9_-]{1,96}\.status$' -and $_.LastWriteTimeUtc -lt $cutoff } |
        ForEach-Object { [IO.File]::Delete($_.FullName) }
} catch {
    # Status display is optional and must never interrupt the agent.
}
exit 0
