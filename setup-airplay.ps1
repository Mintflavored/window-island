[CmdletBinding()]
param(
    [string]$Archive,
    [string]$InterfaceAlias,
    [ipaddress]$LocalAddress,
    [switch]$FirewallOnly
)
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitOperatingSystem -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'This AirPlay receiver build requires x64 Windows.'
}
$homeFolder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'WindowIsland\AirPlay'
$appFolder = Split-Path -Parent $homeFolder
$bundled = Join-Path $PSScriptRoot 'AirPlay\0.3.0'
if (Test-Path -LiteralPath (Join-Path $bundled 'backend\uxplay.exe') -PathType Leaf) {
    $install = $bundled
    $appFolder = $PSScriptRoot
} else {
    $install = Join-Path $homeFolder '0.3.0'
}
$engine = Join-Path $install 'backend\uxplay.exe'
if (-not $FirewallOnly -and -not (Test-Path -LiteralPath $engine)) {
    if (-not $Archive) {
        $Archive = Join-Path $env:TEMP 'window-island-airbridge-v0.3.0.zip'
        $uri = 'https://github.com/hull-cai/AirBridge-Windows/releases/download/v0.3.0/AirBridge-Windows-Portable-x64.zip'
        & curl.exe --fail --location --retry 2 --max-time 300 --output $Archive $uri
        if ($LASTEXITCODE -ne 0) { throw 'AirPlay receiver download failed.' }
    }
    $digest = '29866D361D31EB3381AB4533B3D49DE99B8AE0322330D86AAD2F54500C7E6886'
    if ((Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash -ne $digest) {
        throw 'AirPlay receiver archive SHA-256 mismatch.'
    }
    New-Item -ItemType Directory -Path $homeFolder -Force | Out-Null
    $stage = Join-Path $homeFolder ('install-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stage | Out-Null
    & tar.exe -xf $Archive -C $stage backend licenses
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $stage 'backend\uxplay.exe'))) {
        throw 'Could not extract the AirPlay receiver.'
    }
    if (Test-Path -LiteralPath $install) { throw "Destination already exists: $install" }
    [IO.Directory]::Move($stage, $install)
}
if (-not (Test-Path -LiteralPath $engine -PathType Leaf)) { throw 'Install the receiver first.' }
if (-not $FirewallOnly) {
    $plugin = Join-Path $install 'backend\gstreamer-1.0\libgstlevel.dll'
    if (-not (Test-Path -LiteralPath $plugin)) {
        $package = 'mingw-w64-ucrt-x86_64-gst-plugins-good-1.28.9-1-any.pkg.tar.zst'
        $packagePath = Join-Path $env:TEMP $package
        if (-not (Test-Path -LiteralPath $packagePath)) {
            & curl.exe --fail --location --retry 2 --max-time 120 --output $packagePath "https://mirror.msys2.org/mingw/ucrt64/$package"
            if ($LASTEXITCODE -ne 0) { throw 'GStreamer plugin download failed.' }
        }
        if ((Get-FileHash -LiteralPath $packagePath -Algorithm SHA256).Hash -ne
            '32C5006D8601B921364FDEC356643DEF77366ECC3696F0A9C80CEAE171829E37') {
            throw 'GStreamer package SHA-256 mismatch.'
        }
        $stage = Join-Path $homeFolder ('plugin-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $stage | Out-Null
        $member = 'ucrt64/lib/gstreamer-1.0/libgstlevel.dll'
        & tar.exe -xf $packagePath -C $stage $member
        if ($LASTEXITCODE -ne 0) { throw 'Could not extract the GStreamer audio plugin.' }
        $source = Join-Path $stage $member
        Move-Item -LiteralPath $source -Destination $plugin
        $parent = Split-Path -Parent $source
        while ($parent.StartsWith("$stage\", [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $parent
            $parent = Split-Path -Parent $parent
        }
        Remove-Item -LiteralPath $stage
    }
}
Write-Output $engine
if (-not $FirewallOnly -and -not $InterfaceAlias -and -not $LocalAddress) { return }

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the firewall step from an administrator PowerShell.'
}
if (-not $InterfaceAlias -or -not $LocalAddress -or $LocalAddress.AddressFamily -ne 'InterNetwork') {
    throw 'Supply the home adapter and its IPv4 address.'
}
$localBytes = $LocalAddress.GetAddressBytes()
if (-not ($localBytes[0] -eq 10 -or
    ($localBytes[0] -eq 172 -and $localBytes[1] -ge 16 -and $localBytes[1] -le 31) -or
    ($localBytes[0] -eq 192 -and $localBytes[1] -eq 168))) {
    throw 'Use a private IPv4 address on your home network.'
}
$ip = Get-NetIPAddress -IPAddress $LocalAddress.IPAddressToString -AddressFamily IPv4 |
    Where-Object InterfaceAlias -eq $InterfaceAlias | Select-Object -First 1
if (-not $ip -or $ip.PrefixLength -lt 16) { throw 'Specify a home IPv4 address on this adapter.' }
$profile = Get-NetConnectionProfile -InterfaceIndex $ip.InterfaceIndex
if (-not $profile -or $profile.NetworkCategory -eq 'DomainAuthenticated') { throw 'Use this on a home network.' }
$network = for ($index = 0; $index -lt 4; $index++) {
    $bits = [Math]::Min(8, [Math]::Max(0, $ip.PrefixLength - 8 * $index))
    $mask = 256 - [int][Math]::Pow(2, 8 - $bits)
    $localBytes[$index] -band $mask
}
foreach ($protocol in @('TCP', 'UDP')) {
    $ruleName = "WindowIsland-AirPlay-$protocol"
    $ports = if ($protocol -eq 'UDP') { @('5353', '39080-39082') } else { @('39080-39082') }
    $rule = @{
        Name = $ruleName
        Program = $engine
        Profile = $profile.NetworkCategory.ToString()
        InterfaceAlias = $InterfaceAlias
        RemoteAddress = "$($network -join '.')/$($ip.PrefixLength)"
        Protocol = $protocol
        LocalPort = $ports
        Direction = 'Inbound'
        Action = 'Allow'
        Enabled = 'True'
    }
    if ($protocol -eq 'TCP') { $rule.LocalAddress = $LocalAddress.IPAddressToString }
    if (Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue) {
        Set-NetFirewallRule @rule
    } else {
        New-NetFirewallRule @rule -DisplayName "Window Island AirPlay ($protocol)" -EdgeTraversalPolicy Block | Out-Null
    }
}
$island = Join-Path $appFolder 'window-island.exe'
if (Test-Path -LiteralPath $island -PathType Leaf) {
    $rule = @{
        Name = 'WindowIsland-AirPlay-Discovery'
        Program = $island
        Profile = $profile.NetworkCategory.ToString()
        InterfaceAlias = $InterfaceAlias
        RemoteAddress = "$($network -join '.')/$($ip.PrefixLength)"
        Protocol = 'UDP'
        LocalPort = 5353
        Direction = 'Inbound'
        Action = 'Allow'
        Enabled = 'True'
    }
    if (Get-NetFirewallRule -Name $rule.Name -ErrorAction SilentlyContinue) {
        Set-NetFirewallRule @rule
    } else {
        New-NetFirewallRule @rule -DisplayName 'Window Island AirPlay discovery' -EdgeTraversalPolicy Block | Out-Null
    }
}
New-Item -ItemType Directory -Path $homeFolder -Force | Out-Null
Set-Content -LiteralPath (Join-Path $homeFolder 'interface-name.txt') -Value $InterfaceAlias -Encoding utf8
Set-Content -LiteralPath (Join-Path $homeFolder 'interface-ip.txt') -Value $LocalAddress.IPAddressToString -Encoding ascii
Write-Output 'AirPlay firewall rules are scoped to the selected home subnet.'

