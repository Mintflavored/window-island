param(
    [string]$InstallDirectory,
    [ValidateSet('Add', 'Remove')][string]$Operation
)
$ErrorActionPreference = 'Stop'
try {
    $directory = [IO.Path]::GetFullPath($InstallDirectory)
    $hasher = [Security.Cryptography.SHA256]::Create()
    $hash = [BitConverter]::ToString($hasher.ComputeHash([Text.Encoding]::Unicode.GetBytes($directory.ToUpperInvariant()))).Replace('-', '')
    $hasher.Dispose()
    $policy = New-Object -ComObject HNetCfg.FwPolicy2
    $discoveryPath = Join-Path $directory 'window-island.exe'
    $receiverPath = Join-Path $directory 'AirPlay\0.3.0\backend\uxplay.exe'
    $rules = @(
        @{ Kind = 'discovery'; Program = $discoveryPath; Protocol = 17; Ports = '5353' }
        @{ Kind = 'receiver-udp'; Program = $receiverPath; Protocol = 17; Ports = '5353,39080-39082' }
        @{ Kind = 'receiver-tcp'; Program = $receiverPath; Protocol = 6; Ports = '39080-39082' }
    )
    if ($Operation -eq 'Add' -and (-not [IO.File]::Exists($discoveryPath) -or -not [IO.File]::Exists($receiverPath))) {
        throw 'The installed AirPlay files are missing.'
    }

    $existing = @{}
    foreach ($rule in $policy.Rules) {
        if ($rule.Name.StartsWith("WindowIsland-AirPlay-$hash-")) {
            $existing[$rule.Name] = $true
        }
    }
    foreach ($spec in $rules) {
        $name = "WindowIsland-AirPlay-$hash-$($spec.Kind)"
        if ($existing.ContainsKey($name)) {
            $policy.Rules.Remove($name)
        }
        if ($Operation -eq 'Remove') { continue }

        $rule = New-Object -ComObject HNetCfg.FWRule
        $rule.Name = $name
        $rule.Description = 'Window Island AirPlay on the local subnet'
        $rule.Grouping = 'Window Island AirPlay'
        $rule.ApplicationName = $spec.Program
        $rule.Profiles = 2 # Private
        $rule.Direction = 1 # Inbound
        $rule.Protocol = $spec.Protocol
        $rule.LocalPorts = $spec.Ports
        $rule.RemoteAddresses = 'LocalSubnet'
        $rule.Action = 1 # Allow
        $rule.Enabled = $true
        $policy.Rules.Add($rule)
    }
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
