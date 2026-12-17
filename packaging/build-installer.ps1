[CmdletBinding()]
param(
    [string]$CompilerPath,
    [string]$OutputDir = (Join-Path $PSScriptRoot 'artifacts')
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
if (-not $CompilerPath) {
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    $CompilerPath = if ($command) { $command.Source } else {
        @(
            (Join-Path $programFilesX86 'Inno Setup 6\ISCC.exe'),
            (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
        ) | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
}
if (-not $CompilerPath -or -not (Test-Path -LiteralPath $CompilerPath -PathType Leaf)) {
    throw 'Install Inno Setup 6 or pass the path to ISCC.exe with -CompilerPath.'
}
$CompilerPath = (Resolve-Path -LiteralPath $CompilerPath).Path
$OutputDir = (New-Item -ItemType Directory -Path $OutputDir -Force).FullName
$vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio\Installer\vswhere.exe'
$toolchain = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or -not $toolchain) { throw 'Microsoft Visual C++ Build Tools were not found.' }
$runtime = Get-ChildItem -LiteralPath (Join-Path $toolchain 'VC\Redist\MSVC') -Directory |
    Where-Object Name -Match '^\d+\.\d+\.\d+$' |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64\Microsoft.VC143.CRT' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Container } | Select-Object -First 1
if (-not $runtime) { throw 'The redistributable Visual C++ runtime was not found.' }

Push-Location $project
$previousFpsSetupHash = $env:WINDOW_ISLAND_FPS_SETUP_SHA256
try {
    $presentMon = & (Join-Path $PSScriptRoot 'install-presentmon.ps1') -Directory (Join-Path $env:TEMP 'window-island-presentmon')
    $fpsInstaller = & (Join-Path $PSScriptRoot 'build-fps-installer.ps1') -CompilerPath $CompilerPath `
        -OutputDir (Join-Path $OutputDir 'fps-stage') -PresentMonExecutable $presentMon
    $env:WINDOW_ISLAND_FPS_SETUP_SHA256 = (Get-FileHash -LiteralPath $fpsInstaller -Algorithm SHA256).Hash
    $exe = & (Join-Path $project 'build.ps1') -ForInstaller
    $metadata = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed.' }
    $version = ($metadata.packages | Where-Object { $_.name -eq 'window-island' -and -not $_.source }).version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Expected a three-part Cargo package version.' }

    $notices = Join-Path $OutputDir 'THIRD-PARTY-NOTICES.txt'
    $parts = [Collections.Generic.List[string]]::new()
    $parts.Add("Window Island | Third-party notices\r\nThe dependencies listed below keep their own licenses.\r\nOpenAI, Codex, Claude, Spotify, Windows and iPhone are third-party names and marks.".Replace('\r\n', [Environment]::NewLine))
    $newline = [Environment]::NewLine
    foreach ($package in ($metadata.packages | Where-Object source | Sort-Object name, version)) {
        $parts.Add("=== $($package.name) $($package.version) ===$newline$($package.license)$newline$($package.repository)")
        $directory = Split-Path -Parent $package.manifest_path
        $files = @(Get-ChildItem -LiteralPath $directory -File | Where-Object Name -Match '^(LICEN[CS]E|COPYRIGHT|COPYING|NOTICE)([._-]|$)')
        if ($package.license_file) {
            $files += Get-Item -LiteralPath (Join-Path $directory $package.license_file)
        }
        foreach ($file in ($files | Sort-Object FullName -Unique)) {
            $parts.Add("$($file.Name)$newline$([IO.File]::ReadAllText($file.FullName))")
        }
    }

    $bindings = $metadata.packages | Where-Object name -eq 'skia-bindings' | Select-Object -First 1
    $bindingsRoot = Split-Path -Parent $bindings.manifest_path
    $bindingsCommit = (Get-Content (Join-Path $bindingsRoot '.cargo_vcs_info.json') -Raw | ConvertFrom-Json).git.sha1
    $skiaTag = [regex]::Match((Get-Content (Join-Path $bindingsRoot 'Cargo.toml') -Raw), '(?m)^skia = "([^"]+)"\r?$').Groups[1].Value
    if ($bindingsCommit -notmatch '^[a-f0-9]{40}$' -or $skiaTag -notmatch '^m[\d.\-]+$') {
        throw 'Failed to identify the Skia source and license versions.'
    }
    $sourceNotices = @{
        'Rust Skia bindings' = "https://raw.githubusercontent.com/rust-skia/rust-skia/$bindingsCommit/LICENSE"
        'Google Skia' = "https://raw.githubusercontent.com/rust-skia/skia/$skiaTag/LICENSE"
        'Intel PresentMon 2.3.1' = 'https://raw.githubusercontent.com/GameTechDev/PresentMon/v2.3.1/LICENSE.txt'
    }
    foreach ($name in ($sourceNotices.Keys | Sort-Object)) {
        $uri = $sourceNotices[$name]
        $license = (Invoke-WebRequest -UseBasicParsing -Uri $uri).Content
        $parts.Add("=== $name ===$newline$uri$newline$license")
    }
    [IO.File]::WriteAllText($notices, ($parts -join ($newline + $newline)))

    $airplay = & (Join-Path $PSScriptRoot 'stage-airplay.ps1')
    $firewallScript = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'configure-airplay-firewall.ps1'))
    $encodedFirewallScript = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($firewallScript))
    & $CompilerPath "/DAirPlayFirewallScript=$encodedFirewallScript" "/DAppVersion=$version" "/DAppExecutable=$exe" "/DNotices=$notices" "/DRuntimeDir=$runtime" "/DAirPlayPayload=$airplay" "/DPresentMonExecutable=$presentMon" "/DFpsInstaller=$fpsInstaller" "/O$OutputDir" (Join-Path $PSScriptRoot 'window-island.iss')
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed ($LASTEXITCODE)." }

    $setup = Join-Path $OutputDir "WindowIsland-Setup-$version-x64.exe"
    $hash = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath (Join-Path $OutputDir 'SHA256SUMS.txt') -Value "$hash  $(Split-Path -Leaf $setup)" -Encoding ascii
    Get-Item -LiteralPath $setup
} finally {
    $env:WINDOW_ISLAND_FPS_SETUP_SHA256 = $previousFpsSetupHash
    Pop-Location
}
