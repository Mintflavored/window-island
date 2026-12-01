$ErrorActionPreference = 'Stop'
$base = Join-Path $env:LOCALAPPDATA 'WindowIsland'
$bridge = Join-Path $base 'ClaudeBridge'
$exe = Join-Path $base 'window-island.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Window Island is not installed.' }
New-Item -ItemType Directory -Path $bridge -Force | Out-Null
$user = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
$system = [System.Security.Principal.SecurityIdentifier]::new('S-1-5-18')
function Test-BridgeAcl($acl, $expectedUser, $expectedSystem) {
    if (-not $acl.AreAccessRulesProtected) { return $false }
    if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $expectedUser.Value) { return $false }
    $userFound = $false
    $systemFound = $false
    foreach ($entry in $acl.Access) {
        if ($entry.AccessControlType -eq 'Allow') {
            $sid = $entry.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier])
            if ($sid.Value -notin @($expectedUser.Value, $expectedSystem.Value)) { return $false }
            if (($entry.FileSystemRights -band [System.Security.AccessControl.FileSystemRights]::FullControl) -eq [System.Security.AccessControl.FileSystemRights]::FullControl) {
                if ($sid.Value -eq $expectedUser.Value) { $userFound = $true }
                if ($sid.Value -eq $expectedSystem.Value) { $systemFound = $true }
            }
        }
    }
    return ($userFound -and $systemFound)
}
$verified = Get-Acl -LiteralPath $bridge
if (-not (Test-BridgeAcl $verified $user $system)) {
    $security = [System.Security.AccessControl.DirectorySecurity]::new()
    $security.SetAccessRuleProtection($true, $false)
    $security.SetOwner($user)
    foreach ($sid in @($user, $system)) {
        $rule = [System.Security.AccessControl.FileSystemAccessRule]::new($sid, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')
        [void]$security.AddAccessRule($rule)
    }
    Set-Acl -LiteralPath $bridge -AclObject $security
    $verified = Get-Acl -LiteralPath $bridge
    if (-not (Test-BridgeAcl $verified $user $system)) { throw 'Bridge directory ACL is not protected.' }
}
$claudeDir = Join-Path $env:USERPROFILE '.claude'
if (-not (Test-Path -LiteralPath $claudeDir -PathType Container)) { throw 'Claude settings directory is not available.' }
$settingsPath = Join-Path $claudeDir 'settings.json'
$before = if (Test-Path -LiteralPath $settingsPath) { [IO.File]::ReadAllBytes($settingsPath) } else { $null }
$settings = if ($before) { [Text.Encoding]::UTF8.GetString($before).TrimStart([char]0xfeff) | ConvertFrom-Json -AsHashtable } else { [ordered]@{} }
if ($settings['disableAllHooks'] -eq $true) { throw 'Claude hooks are disabled in the existing settings.' }
if (-not $settings.Contains('hooks')) { $settings['hooks'] = [ordered]@{} }
if ($settings['hooks'] -isnot [System.Collections.IDictionary]) { throw 'Claude hooks settings have an unsupported format.' }
$wrapper = Join-Path $base 'claude-hook.ps1'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'assets\claude-hook.ps1') -Destination $wrapper -Force
$legacyCommand = '"' + ($exe -replace '\\','/') + '" --claude-hook'
$command = 'powershell.exe -NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "' + ($wrapper -replace '\\','/') + '"'
foreach ($entry in @(@{Event='PreToolUse'; Matcher='AskUserQuestion'}, @{Event='PermissionRequest'; Matcher='*'})) {
    $eventName = $entry.Event
    if (-not $settings['hooks'].Contains($eventName)) { $settings['hooks'][$eventName] = @() }
    $groups = @($settings['hooks'][$eventName] | Where-Object {
        $group = $_
        -not (@($group['hooks']).Count -eq 1 -and @($group['hooks'])[0]['command'] -eq $legacyCommand)
    })
    $exists = $false
    foreach ($group in $groups) {
        foreach ($hook in @($group['hooks'])) {
            if ($hook['command'] -eq $command) { $exists = $true }
        }
    }
    if (-not $exists) {
        $groups += @{ matcher=$entry.Matcher; hooks=@(@{type='command'; command=$command; timeout=60}) }
    }
    $settings['hooks'][$eventName] = $groups
}
$json = $settings | ConvertTo-Json -Depth 100
$tempPath = Join-Path $claudeDir ('.window-island-settings-' + [Guid]::NewGuid().ToString('N') + '.tmp')
try {
    [IO.File]::WriteAllText($tempPath, $json, [Text.UTF8Encoding]::new($false))
    $now = if (Test-Path -LiteralPath $settingsPath) { [IO.File]::ReadAllBytes($settingsPath) } else { $null }
    $beforeHash = if ($null -ne $before) { [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($before)) } else { '' }
    $nowHash = if ($null -ne $now) { [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($now)) } else { '' }
    if ($beforeHash -ne $nowHash) { throw 'Claude settings changed while being updated; no changes were written.' }
    [IO.File]::Move($tempPath, $settingsPath, $true)
} finally {
    if (Test-Path -LiteralPath $tempPath) { Remove-Item -LiteralPath $tempPath -Force }
}
'Claude bridge installed.'
