param(
    [ValidateRange(3, 120)][int]$PhaseSeconds = 8,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'benchmark-results')
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:LOCALAPPDATA 'WindowIsland\window-island.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw 'Установленный Window Island не найден. Сначала запустите build.ps1.' }
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class IslandBenchmarkNative {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct IO_COUNTERS { public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes; }
    [DllImport("user32.dll", SetLastError=true)] public static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern int GetWindowRgnBox(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool GetProcessIoCounters(IntPtr handle, out IO_COUNTERS counters);
}
"@
function Layout-Scale([IntPtr]$Hwnd) {
    $rect = [IslandBenchmarkNative+RECT]::new()
    if (-not [IslandBenchmarkNative]::GetClientRect($Hwnd, [ref]$rect)) { return 1.0 }
    return [Math]::Min(($rect.Right - $rect.Left) / 480.0, ($rect.Bottom - $rect.Top) / 800.0)
}
function Send-Mouse([IntPtr]$Hwnd, [int]$X, [int]$Y, [bool]$Click = $false) {
    $scale = Layout-Scale $Hwnd
    $px = [int][Math]::Round($X * $scale)
    $py = [int][Math]::Round($Y * $scale)
    $point = [IntPtr](($py -shl 16) -bor ($px -band 65535))
    if (-not [IslandBenchmarkNative]::PostMessage($Hwnd, 0x0200, [UIntPtr]::Zero, $point)) { throw 'Не удалось отправить движение указателя.' }
    if ($Click) {
        if (-not [IslandBenchmarkNative]::PostMessage($Hwnd, 0x0201, [UIntPtr]::new(1), $point)) { throw 'Не удалось отправить нажатие.' }
        Start-Sleep -Milliseconds 35
        if (-not [IslandBenchmarkNative]::PostMessage($Hwnd, 0x0202, [UIntPtr]::Zero, $point)) { throw 'Не удалось отправить отпускание.' }
    }
}
function Region-Height([IntPtr]$Hwnd) {
    $rect = [IslandBenchmarkNative+RECT]::new()
    $type = [IslandBenchmarkNative]::GetWindowRgnBox($Hwnd, [ref]$rect)
    if ($type -eq 0) { return $null }
    return ($rect.Bottom - $rect.Top)
}
function Io-Values($Process) {
    $result = [IslandBenchmarkNative+IO_COUNTERS]::new()
    if (-not [IslandBenchmarkNative]::GetProcessIoCounters($Process.Handle, [ref]$result)) { return $null }
    return $result
}
function Measure-Phase([string]$Name, [scriptblock]$Action) {
    $proc.Refresh()
    $cpuStart = $proc.TotalProcessorTime.TotalSeconds
    $ioStart = Io-Values $proc
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $samples = [Collections.Generic.List[object]]::new()
    $step = 0
    while ($clock.Elapsed.TotalSeconds -lt $PhaseSeconds) {
        & $Action $step
        Start-Sleep -Milliseconds 200
        $proc.Refresh()
        if ($proc.HasExited) { throw 'Тестовый процесс островка завершился во время замера.' }
        $samples.Add([pscustomobject]@{ t=$clock.Elapsed.TotalSeconds; cpu=$proc.TotalProcessorTime.TotalSeconds; working=$proc.WorkingSet64; private=$proc.PrivateMemorySize64; handles=$proc.HandleCount; threads=$proc.Threads.Count })
        $step++
    }
    $ioEnd = Io-Values $proc
    $peak = 0.0; $lastCpu = $cpuStart; $lastTime = 0.0
    foreach ($sample in $samples) {
        $interval = $sample.t - $lastTime
        if ($interval -gt 0) { $peak = [Math]::Max($peak, 100 * ($sample.cpu - $lastCpu) / $interval) }
        $lastCpu = $sample.cpu; $lastTime = $sample.t
    }
    return [pscustomobject]@{
        phase=$Name; seconds=[Math]::Round($clock.Elapsed.TotalSeconds,2)
        cpu_one_core_avg_pct=[Math]::Round(100*($proc.TotalProcessorTime.TotalSeconds-$cpuStart)/$clock.Elapsed.TotalSeconds,2)
        cpu_one_core_peak_sample_pct=[Math]::Round($peak,2)
        working_avg_mib=[Math]::Round(($samples.working | Measure-Object -Average).Average / 1MB,2)
        working_max_mib=[Math]::Round(($samples.working | Measure-Object -Maximum).Maximum / 1MB,2)
        private_avg_mib=[Math]::Round(($samples.private | Measure-Object -Average).Average / 1MB,2)
        private_max_mib=[Math]::Round(($samples.private | Measure-Object -Maximum).Maximum / 1MB,2)
        threads_max=($samples.threads | Measure-Object -Maximum).Maximum
        handles_max=($samples.handles | Measure-Object -Maximum).Maximum
        read_bytes=if ($ioStart -and $ioEnd) { $ioEnd.ReadBytes - $ioStart.ReadBytes } else { $null }
        write_bytes=if ($ioStart -and $ioEnd) { $ioEnd.WriteBytes - $ioStart.WriteBytes } else { $null }
        region_height=Region-Height $hwnd
    }
}
$renderer = if ((Get-ItemPropertyValue -LiteralPath HKCU:\Software\WindowIsland -Name RendererMode -ErrorAction SilentlyContinue) -eq 1) { "Light" } else { "GPU" }
$proc = $null
try {
    $proc = Start-Process -FilePath $exe -WorkingDirectory (Split-Path -Parent $exe) -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do { Start-Sleep -Milliseconds 200; $proc.Refresh() } while (-not $proc.MainWindowHandle -and -not $proc.HasExited -and [DateTime]::UtcNow -lt $deadline)
    if ($proc.HasExited -or -not $proc.MainWindowHandle) { throw 'Окно тестового процесса не открылось.' }
    $hwnd = $proc.MainWindowHandle
    Start-Sleep -Seconds 3
    $scale = Layout-Scale $hwnd
    $initialHeight = Region-Height $hwnd
    if ($null -eq $initialHeight -or $initialHeight -gt (110 * $scale + 5)) { throw "Островок не находится в свёрнутом состоянии (высота: $initialHeight)." }
    $results = @()
    Write-Host 'Замер: свёрнутое окно'
    $results += Measure-Phase 'collapsed' { param($step) }
    Write-Host 'Замер: наведение'
    $results += Measure-Phase 'hover' { param($step) $x = if ($step % 2 -eq 0) { 228 } else { 252 }; Send-Mouse $hwnd $x 22 }
    Write-Host 'Замер: раскрытие и настройки'
    Send-Mouse $hwnd 240 22 $true
    Start-Sleep -Seconds 1
    $expandedHeight = Region-Height $hwnd
    if ($null -eq $expandedHeight -or $expandedHeight -le ($initialHeight + 10 * $scale)) { throw "Не удалось подтвердить раскрытие островка (высота: $expandedHeight)." }
    $results += Measure-Phase 'expanded' { param($step) }
    Send-Mouse $hwnd 404 22 $true
    Start-Sleep -Milliseconds 800
    $settingsHeight = Region-Height $hwnd
    if ($null -eq $settingsHeight -or [Math]::Abs($settingsHeight - (312 * $scale + 4)) -gt (12 * $scale + 4)) { throw "Не удалось подтвердить открытие настроек (высота: $settingsHeight)." }
    $results += Measure-Phase 'settings' { param($step) }
    $results += Measure-Phase 'settings_pointer' {
        param($step)
        for ($offset = 0; $offset -lt 18; $offset++) {
            Send-Mouse $hwnd (401 + ($offset % 8)) 22
            Start-Sleep -Milliseconds 8
        }
    }
    Send-Mouse $hwnd 404 22 $true
    Start-Sleep -Milliseconds 800
    $results += Measure-Phase 'expand_collapse' { param($step) if ($step % 5 -eq 0) { Send-Mouse $hwnd 240 22 $true } }
    $gpu = @()
    try {
        $gpuPaths = @((Get-Counter -ListSet 'GPU Process Memory' -ErrorAction Stop).PathsWithInstances | Where-Object { $_ -match "pid_$($proc.Id)_" -and $_ -match 'Dedicated Usage|Shared Usage|Total Committed' })
        if ($gpuPaths.Count) { $gpu = @((Get-Counter -Counter $gpuPaths -ErrorAction Stop).CounterSamples | ForEach-Object { [pscustomobject]@{counter=$_.Path; bytes=[long]$_.CookedValue; status=$_.Status} }) }
    } catch { Write-Warning 'Счётчики видеопамяти недоступны.' }
    New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
    $output = Join-Path $OutputDirectory ("benchmark-{0}.json" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
    $report = [pscustomobject]@{ timestamp=(Get-Date).ToString('o'); executable=$exe; process_id=$proc.Id; renderer=$renderer; logical_processors=[Environment]::ProcessorCount; phase_seconds=$PhaseSeconds; sample_interval_ms=200; gpu_utilization='not measured'; gpu_memory=$gpu; scenarios=$results; limitations=@('Действия отправляются через сообщения окну; реальный указатель и снимки экрана не используются.', 'Музыка, ползунки и системные настройки намеренно не изменяются: их состояние и размещение зависят от конфигурации.', 'Показатели ввода-вывода процесса включают не только диск.', 'Пиковый CPU измерен на коротких интервалах и может превышать 100% одного ядра.') }
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $output -Encoding UTF8
    $results | Format-Table -AutoSize | Out-Host
    Write-Host "Отчёт: $output"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -ErrorAction SilentlyContinue }
}

