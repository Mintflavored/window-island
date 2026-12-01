$ErrorActionPreference = 'Stop'
$settingsPath = Join-Path $env:USERPROFILE '.claude\settings.json'
if (-not (Test-Path -LiteralPath $settingsPath -PathType Leaf)) { 'No Claude settings found.'; exit 0 }
$before = [IO.File]::ReadAllBytes($settingsPath)
$settings = [Text.Encoding]::UTF8.GetString($before).TrimStart([char]0xfeff) | ConvertFrom-Json -AsHashtable
if (-not $settings.Contains('hooks') -or $settings['hooks'] -isnot [System.Collections.IDictionary]) { 'No Window Island hooks found.'; exit 0 }
$base = Join-Path $env:LOCALAPPDATA 'WindowIsland'
$exe = Join-Path $base 'window-island.exe'
$wrapper = Join-Path $base 'claude-hook.ps1'
$legacy = '"' + ($exe -replace '\\','/') + '" --claude-hook'
$command = 'powershell.exe -NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "' + ($wrapper -replace '\\','/') + '"'
$changed = $false
foreach ($eventName in @('PreToolUse','PermissionRequest')) {
    if (-not $settings['hooks'].Contains($eventName)) { continue }
    $newGroups = @()
    foreach ($group in @($settings['hooks'][$eventName])) {
        if ($group -isnot [System.Collections.IDictionary] -or -not $group.Contains('hooks')) { $newGroups += $group; continue }
        $oldHooks = @($group['hooks'])
        $newHooks = @($oldHooks | Where-Object { $_['command'] -notin @($legacy, $command) })
        if ($newHooks.Count -ne $oldHooks.Count) { $changed = $true }
        if ($newHooks.Count -gt 0) { $group['hooks'] = $newHooks; $newGroups += $group }
    }
    if ($newGroups.Count -gt 0) { $settings['hooks'][$eventName] = $newGroups } else { $settings['hooks'].Remove($eventName) }
}
if (-not $changed) { 'No Window Island hooks found.'; exit 0 }
if ($settings['hooks'].Count -eq 0) { $settings.Remove('hooks') }
$json = $settings | ConvertTo-Json -Depth 100
$tempPath = Join-Path (Split-Path $settingsPath) ('.window-island-settings-' + [Guid]::NewGuid().ToString('N') + '.tmp')
try {
    [IO.File]::WriteAllText($tempPath, $json, [Text.UTF8Encoding]::new($false))
    $current = [IO.File]::ReadAllBytes($settingsPath)
    if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($before)) -ne [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($current))) { throw 'Claude settings changed while being updated; no changes were written.' }
    [IO.File]::Move($tempPath, $settingsPath, $true)
} finally {
    if (Test-Path -LiteralPath $tempPath) { Remove-Item -LiteralPath $tempPath -Force }
}
'Claude bridge disconnected.'
