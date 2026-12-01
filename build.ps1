[CmdletBinding()]
param([switch]$ForInstaller)

$ErrorActionPreference = 'Stop'

$project = $PSScriptRoot
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP $(if ($ForInstaller) { 'window-island-public-cargo' } else { 'window-island-cargo' })
$installDir = Join-Path $env:LOCALAPPDATA 'WindowIsland'
$destination = Join-Path $installDir 'window-island.exe'
$built = Join-Path $env:CARGO_TARGET_DIR 'release\window-island.exe'

$previousRustFlags = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location $project
try {
    if ($ForInstaller) {
        $env:CARGO_ENCODED_RUSTFLAGS = @(
            "--remap-path-prefix=$project=/window-island"
            "--remap-path-prefix=$env:USERPROFILE=/build-user"
        ) -join [char]31
    }
    cargo build --release --locked --bin window-island
    if ($LASTEXITCODE -ne 0) { throw "Cargo завершился с кодом $LASTEXITCODE" }

    if ($ForInstaller) {
        $built
        return
    }

    # Registered sparse packages need matching identity metadata in each rebuilt EXE.
    if (Get-AppxPackage -Name 'WindowIsland.Desktop' -ErrorAction SilentlyContinue) {
        $manifest = Join-Path $project 'packaging\identity\window-island.exe.manifest'
        $kit = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
        $manifestTool = Get-ChildItem -Path $kit -Filter 'mt.exe' -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\mt\.exe$' } |
            Sort-Object FullName -Descending | Select-Object -First 1
        if (-not $manifestTool -or -not (Test-Path -LiteralPath $manifest)) {
            throw 'Не найден mt.exe или манифест идентификатора пакета.'
        }
        & $manifestTool.FullName -nologo -manifest $manifest "-outputresource:$built;#1"
        if ($LASTEXITCODE -ne 0) { throw 'Не удалось встроить идентификатор пакета.' }
    }

    New-Item -ItemType Directory -Path $installDir -Force | Out-Null
    Get-Process -Name window-island -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $destination } |
        ForEach-Object { Stop-Process -Id $_.Id; $_.WaitForExit(5000) | Out-Null }

    Copy-Item -LiteralPath $built -Destination $destination -Force
    if ((Get-FileHash -LiteralPath $built).Hash -ne (Get-FileHash -LiteralPath $destination).Hash) {
        throw 'Установленный файл отличается от собранного'
    }

    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $project 'Window Island.lnk'))
    $shortcut.TargetPath = $destination
    $shortcut.WorkingDirectory = $installDir
    $shortcut.Description = 'Запуск Window Island'
    $shortcut.Save()
    Write-Output "Обновлён: $destination"
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousRustFlags
    Pop-Location
}
