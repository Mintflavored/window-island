[CmdletBinding()]
param([string]$Directory = (Join-Path $env:LOCALAPPDATA 'WindowIsland\tools'))

$ErrorActionPreference = 'Stop'
$name = 'PresentMon-2.3.1-x64.exe'
$digest = '364e5d98d4d134bd54dd25c22ed2ca2f4883f8bc3ed6502bee0c151e3436d30c'
$destination = Join-Path $Directory $name
if ((Test-Path -LiteralPath $destination) -and (Get-FileHash -LiteralPath $destination).Hash -eq $digest) {
    (Get-Item -LiteralPath $destination).FullName
    return
}
New-Item -ItemType Directory -Path $Directory -Force | Out-Null
$staged = Join-Path $Directory "presentmon-$PID.tmp"
try {
    Invoke-WebRequest "https://github.com/GameTechDev/PresentMon/releases/download/v2.3.1/$name" -OutFile $staged
    if ((Get-FileHash -LiteralPath $staged).Hash -ne $digest) {
        throw 'Контрольная сумма PresentMon не совпала с опубликованной.'
    }
    Move-Item -LiteralPath $staged -Destination $destination -Force
} finally {
    Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
}
(Get-Item -LiteralPath $destination).FullName
