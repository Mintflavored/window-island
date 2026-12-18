[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CompilerPath,
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$PresentMonExecutable
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
$collector = Join-Path $OutputDir 'WindowIsland-FPS.exe'
$license = Join-Path $OutputDir 'PresentMon-LICENSE.txt'
$project = Split-Path -Parent $PSScriptRoot
$nativeCapture = & (Join-Path $project 'build.ps1') -FpsCapture
$csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
& $csc /nologo /target:exe /platform:x64 /optimize+ /r:System.ServiceProcess.dll "/out:$collector" (Join-Path $PSScriptRoot 'fps-collector.cs')
if ($LASTEXITCODE -ne 0) { throw 'FPS service compilation failed.' }
Invoke-WebRequest -UseBasicParsing -Uri 'https://raw.githubusercontent.com/GameTechDev/PresentMon/v2.3.1/LICENSE.txt' -OutFile $license
& $CompilerPath /Qp "/DCollector=$collector" "/DNativeCapture=$nativeCapture" "/DPresentMonExecutable=$PresentMonExecutable" "/DPresentMonLicense=$license" "/O$OutputDir" (Join-Path $PSScriptRoot 'fps-service.iss') | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'FPS service installer compilation failed.' }
(Get-Item -LiteralPath (Join-Path $OutputDir 'WindowIsland-FPS-Setup.exe')).FullName
