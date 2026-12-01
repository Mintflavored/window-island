param([switch]$Uninstall)
$ErrorActionPreference = 'Stop'
$base = Join-Path $env:LOCALAPPDATA 'WindowIsland'
$wrapper = Join-Path $base 'assistant-status.ps1'
if (-not $Uninstall) {
    if (-not (Test-Path -LiteralPath (Join-Path $base 'window-island.exe') -PathType Leaf)) {
        throw 'Window Island is not installed.'
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'assets\assistant-status.ps1') -Destination $wrapper -Force
}

function Update-StatusHooks([string]$agent, [string]$path, [string[]]$events) {
    $exists = Test-Path -LiteralPath $path -PathType Leaf
    if ($Uninstall -and -not $exists) { return }
    $original = if ($exists) { [IO.File]::ReadAllText($path) } else { '' }
    $config = if ($exists) { $original | ConvertFrom-Json -AsHashtable } else { [ordered]@{} }
    if ($config -isnot [System.Collections.IDictionary]) { throw "Unsupported settings format at $path." }
    if ($config['disableAllHooks'] -eq $true -and -not $Uninstall) { throw "$agent hooks are disabled." }
    if (-not $config.Contains('hooks')) {
        if ($Uninstall) { return }
        $config['hooks'] = [ordered]@{}
    }
    if ($config['hooks'] -isnot [System.Collections.IDictionary]) { throw "Unsupported hooks format at $path." }
    $command = 'powershell.exe -NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -File "' + ($wrapper -replace '\\','/') + '" -Agent ' + $agent
    $changed = $false
    foreach ($eventName in $events) {
        $groups = @($config['hooks'][$eventName] | Where-Object { $null -ne $_ })
        if ($Uninstall) {
            $kept = @()
            foreach ($group in $groups) {
                if ($group -isnot [System.Collections.IDictionary] -or -not $group.Contains('hooks')) {
                    $kept += $group
                    continue
                }
                $old = @($group['hooks'])
                $remaining = @($old | Where-Object { $_['command'] -ne $command })
                if ($remaining.Count -ne $old.Count) { $changed = $true }
                if ($remaining.Count) {
                    $group['hooks'] = $remaining
                    $kept += $group
                }
            }
            if ($kept.Count) { $config['hooks'][$eventName] = $kept }
            elseif ($config['hooks'].Contains($eventName)) { $config['hooks'].Remove($eventName) }
        } else {
            $installed = @($groups | ForEach-Object { $_['hooks'] } | Where-Object { $_['command'] -eq $command })
            if ($installed.Count) { continue }
            $groups += @{ hooks = @(@{ type = 'command'; command = $command; timeout = 3 }) }
            $config['hooks'][$eventName] = $groups
            $changed = $true
        }
    }
    if (-not $changed) { return }
    if ($Uninstall -and $config['hooks'].Count -eq 0) { $config.Remove('hooks') }
    $directory = Split-Path -Parent $path
    [IO.Directory]::CreateDirectory($directory) | Out-Null
    $temp = Join-Path $directory ('.window-island-status-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [IO.File]::WriteAllText($temp, ($config | ConvertTo-Json -Depth 100), [Text.UTF8Encoding]::new($false))
        if ($exists) {
            if (([IO.File]::ReadAllText($path)) -cne $original) { throw "$path changed during setup." }
            [IO.File]::Replace($temp, $path, [NullString]::Value)
        } else {
            [IO.File]::Move($temp, $path)
        }
    } finally {
        [IO.File]::Delete($temp)
    }
    "Updated $agent hooks: $path"
}

$codexDir = if ($env:CODEX_HOME) { $env:CODEX_HOME } else { Join-Path $env:USERPROFILE '.codex' }
$claudeDir = Join-Path $env:USERPROFILE '.claude'
Update-StatusHooks 'codex' (Join-Path $codexDir 'hooks.json') @('UserPromptSubmit','Stop','SessionEnd','Interrupt')
if (Test-Path -LiteralPath $claudeDir -PathType Container) {
    Update-StatusHooks 'claude' (Join-Path $claudeDir 'settings.json') @('UserPromptSubmit','Stop','SessionEnd')
}
if (-not $Uninstall) {
    'Review Window Island hooks in Codex Settings > Hooks to enable Codex status events.'
}
