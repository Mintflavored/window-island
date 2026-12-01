[CmdletBinding()]
param([string]$CacheDir = $env:TEMP)

$ErrorActionPreference = 'Stop'
function Get-VerifiedArchive([string]$Name, [string]$Url, [string]$Hash) {
    $file = Join-Path $CacheDir $Name
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        $download = "$file.download"
        & curl.exe --fail --location --silent --show-error --retry 2 --max-time 300 --output $download $Url
        if ($LASTEXITCODE -ne 0) { throw "Download failed: $Name" }
        if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $Hash) {
            throw "Unexpected SHA-256: $Name"
        }
        Move-Item -LiteralPath $download -Destination $file
    }
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $Hash) {
        throw "Unexpected SHA-256: $file"
    }
    $file
}

$airbridgePackage = @{
    Name = 'window-island-airbridge-v0.3.0.zip'
    Url = 'https://github.com/hull-cai/AirBridge-Windows/releases/download/v0.3.0/AirBridge-Windows-Portable-x64.zip'
    Hash = '29866D361D31EB3381AB4533B3D49DE99B8AE0322330D86AAD2F54500C7E6886'
}
$airbridge = Get-VerifiedArchive @airbridgePackage
$levelName = 'mingw-w64-ucrt-x86_64-gst-plugins-good-1.28.9-1-any.pkg.tar.zst'
$level = Get-VerifiedArchive $levelName "https://repo.msys2.org/mingw/ucrt64/$levelName" '32C5006D8601B921364FDEC356643DEF77366ECC3696F0A9C80CEAE171829E37'

$root = Join-Path $CacheDir ('window-island-airplay-payload-' + [guid]::NewGuid().ToString('N'))
$receiver = Join-Path $root '0.3.0'
New-Item -ItemType Directory -Path $receiver -Force | Out-Null
& tar.exe -xf $airbridge -C $receiver backend licenses
if ($LASTEXITCODE -ne 0) { throw 'Could not extract the UxPlay runtime.' }

$levelStage = Join-Path $receiver 'level-staging'
New-Item -ItemType Directory -Path $levelStage | Out-Null
$member = 'ucrt64/lib/gstreamer-1.0/libgstlevel.dll'
& tar.exe -xf $level -C $levelStage $member
if ($LASTEXITCODE -ne 0) { throw 'Could not extract the GStreamer level plugin.' }
Move-Item -LiteralPath (Join-Path $levelStage $member) -Destination (Join-Path $receiver 'backend\gstreamer-1.0')
foreach ($directory in 'ucrt64\lib\gstreamer-1.0','ucrt64\lib','ucrt64') {
    Remove-Item -LiteralPath (Join-Path $levelStage $directory)
}
Remove-Item -LiteralPath $levelStage

foreach ($file in 'backend\uxplay.exe','backend\gst-plugin-scanner.exe','backend\gstreamer-1.0\libgstlevel.dll','licenses\LICENSE') {
    if (-not (Test-Path -LiteralPath (Join-Path $receiver $file) -PathType Leaf)) {
        throw "Missing AirPlay payload file: $file"
    }
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'airplay-runtime-notices.txt') -Destination (Join-Path $receiver 'licenses')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\docs\airplay-sources.md') -Destination (Join-Path $receiver 'licenses')
$root
