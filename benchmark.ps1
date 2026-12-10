param(
    [ValidateRange(3, 120)][int]$PhaseSeconds = 8,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'benchmark-results'),
    [switch]$NoGpuCounters,
    [ValidateSet('Desktop', 'Workloads', 'All')][string]$Suite = 'Desktop',
    [ValidateRange(48, 600)][int]$WorkloadFrames = 72,
    [ValidateSet('Light', 'GPU')][string[]]$Renderer = @('Light', 'GPU')
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:LOCALAPPDATA 'WindowIsland\window-island.exe'
if ($Suite -ne 'Workloads' -and -not (Test-Path -LiteralPath $exe)) { throw 'Установленный Window Island не найден. Сначала запустите build.ps1.' }
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class IslandBenchmarkNative {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct IO_COUNTERS { public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes; }
    [DllImport("user32.dll", SetLastError=true)] public static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)] private static extern IntPtr SendMessageTimeout(
        IntPtr hwnd, uint msg, UIntPtr wParam, IntPtr lParam, uint flags, uint timeout, out UIntPtr result);
    public static bool Click(IntPtr hwnd, IntPtr point) {
        UIntPtr result;
        const uint AbortIfHung = 2;
        return SendMessageTimeout(hwnd, 0x0200, UIntPtr.Zero, point, AbortIfHung, 500, out result) != IntPtr.Zero
            && SendMessageTimeout(hwnd, 0x0201, new UIntPtr(1), point, AbortIfHung, 500, out result) != IntPtr.Zero
            && SendMessageTimeout(hwnd, 0x0202, UIntPtr.Zero, point, AbortIfHung, 500, out result) != IntPtr.Zero;
    }
    [DllImport("user32.dll")] public static extern int GetWindowRgnBox(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool GetProcessIoCounters(IntPtr handle, out IO_COUNTERS counters);
    [StructLayout(LayoutKind.Sequential)] public struct MEMORY_COUNTERS {
        public uint Size, PageFaultCount;
        public UIntPtr PeakWorkingSet, WorkingSet, PeakPagedPool, PagedPool, PeakNonPagedPool, NonPagedPool;
        public UIntPtr PagefileUsage, PeakPagefileUsage, PrivateCommit, PrivateWorkingSet;
        public ulong SharedCommit;
    }
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool K32GetProcessMemoryInfo(
        IntPtr handle, ref MEMORY_COUNTERS counters, uint size);
}
"@
function Layout-Scale([IntPtr]$Hwnd) {
    $rect = [IslandBenchmarkNative+RECT]::new()
    if (-not [IslandBenchmarkNative]::GetClientRect($Hwnd, [ref]$rect)) { return 1.0 }
    return ($rect.Right - $rect.Left) / 480.0
}
function Send-Mouse([IntPtr]$Hwnd, [int]$X, [int]$Y, [bool]$Click = $false) {
    $scale = Layout-Scale $Hwnd
    $px = [int][Math]::Round($X * $scale)
    $py = [int][Math]::Round($Y * $scale)
    $point = [IntPtr](($py -shl 16) -bor ($px -band 65535))
    if ($Click) {
        if (-not [IslandBenchmarkNative]::Click($Hwnd, $point)) { throw 'Тестовое окно не обработало нажатие.' }
    } elseif (-not [IslandBenchmarkNative]::PostMessage($Hwnd, 0x0200, [UIntPtr]::Zero, $point)) {
        throw 'Не удалось отправить движение указателя.'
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
function Memory-Values($Process) {
    $counter = [IslandBenchmarkNative+MEMORY_COUNTERS]::new()
    $counter.Size = [Runtime.InteropServices.Marshal]::SizeOf($counter)
    if ([IslandBenchmarkNative]::K32GetProcessMemoryInfo($Process.Handle, [ref]$counter, $counter.Size)) {
        return $counter
    }
}
function Gpu-Sample([int]$TargetPid) {
    if ($NoGpuCounters) { return }
    $prefix = "pid_$($TargetPid)_"
    $filter = "Name LIKE '$prefix%'"
    try {
        $engines = @(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -Filter $filter -ErrorAction Stop |
            Where-Object { $_.Name.StartsWith($prefix) })
        $memory = @(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -Filter $filter -ErrorAction Stop |
            Where-Object { $_.Name.StartsWith($prefix) })
        [pscustomobject]@{
            engine_count = $engines.Count
            busiest_engine_pct = if ($engines.Count) { ($engines.UtilizationPercentage | Measure-Object -Maximum).Maximum }
            dedicated_mib = if ($memory.Count) { ($memory.DedicatedUsage | Measure-Object -Sum).Sum / 1MB }
            shared_mib = if ($memory.Count) { ($memory.SharedUsage | Measure-Object -Sum).Sum / 1MB }
        }
    } catch { Write-Verbose "Счётчики GPU недоступны для PID $TargetPid." }
}
function Numeric-Stats($Values, [switch]$Peak) {
    $valid = @($Values | Where-Object { $null -ne $_ })
    if ($valid.Count) {
        $stat = $valid | Measure-Object -Average -Maximum
        return [Math]::Round($(if ($Peak) { $stat.Maximum } else { $stat.Average }), 2)
    }
}
function Measure-Phase([string]$Name, [scriptblock]$Action) {
    $proc.Refresh()
    $cpuStart = $proc.TotalProcessorTime.TotalSeconds
    $ioStart = Io-Values $proc
    $memoryStart = Memory-Values $proc
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $samples = [Collections.Generic.List[object]]::new()
    $step = 0
    $gpu = [Collections.Generic.List[object]]::new()
    $nextGpuSample = 1.0
    while ($clock.Elapsed.TotalSeconds -lt $PhaseSeconds) {
        & $Action $step
        Start-Sleep -Milliseconds 200
        $proc.Refresh()
        if ($proc.HasExited) { throw 'Тестовый процесс островка завершился во время замера.' }
        $memory = Memory-Values $proc
        $samples.Add([pscustomobject]@{
            t = $clock.Elapsed.TotalSeconds
            cpu = $proc.TotalProcessorTime.TotalSeconds
            working = $proc.WorkingSet64
            private = $proc.PrivateMemorySize64
            private_ram = if ($null -ne $memory) { $memory.PrivateWorkingSet.ToUInt64() / 1MB }
            handles = $proc.HandleCount
            threads = $proc.Threads.Count
        })
        if ($clock.Elapsed.TotalSeconds -ge $nextGpuSample) {
            $sample = Gpu-Sample $proc.Id
            if ($null -ne $sample) { $gpu.Add($sample) }
            $nextGpuSample = $clock.Elapsed.TotalSeconds + 1.0
        }
        $step++
    }
    $ioEnd = Io-Values $proc
    $memoryEnd = Memory-Values $proc
    $last = $samples[$samples.Count - 1]
    $cpuPercent = 100 * ($last.cpu - $cpuStart) / $last.t
    $peak = 0.0; $lastCpu = $cpuStart; $lastTime = 0.0
    foreach ($sample in $samples) {
        $interval = $sample.t - $lastTime
        if ($interval -gt 0) { $peak = [Math]::Max($peak, 100 * ($sample.cpu - $lastCpu) / $interval) }
        $lastCpu = $sample.cpu; $lastTime = $sample.t
    }
    return [pscustomobject]@{
        phase=$Name; seconds=[Math]::Round($last.t,2)
        cpu_one_core_avg_pct=[Math]::Round($cpuPercent,2)
        cpu_system_avg_pct=[Math]::Round($cpuPercent / [Environment]::ProcessorCount,3)
        cpu_one_core_peak_sample_pct=[Math]::Round($peak,2)
        working_avg_mib=[Math]::Round(($samples.working | Measure-Object -Average).Average / 1MB,2)
        working_max_mib=[Math]::Round(($samples.working | Measure-Object -Maximum).Maximum / 1MB,2)
        private_avg_mib=[Math]::Round(($samples.private | Measure-Object -Average).Average / 1MB,2)
        private_max_mib=[Math]::Round(($samples.private | Measure-Object -Maximum).Maximum / 1MB,2)
        private_ram_avg_mib=Numeric-Stats $samples.private_ram
        private_ram_max_mib=Numeric-Stats $samples.private_ram -Peak
        page_faults=if ($null -ne $memoryStart -and $null -ne $memoryEnd) { $memoryEnd.PageFaultCount - $memoryStart.PageFaultCount }
        gpu_engine_samples=@($gpu | Where-Object { $_.engine_count -gt 0 }).Count
        gpu_engine_avg_pct=Numeric-Stats $gpu.busiest_engine_pct
        gpu_engine_peak_pct=Numeric-Stats $gpu.busiest_engine_pct -Peak
        gpu_dedicated_peak_mib=Numeric-Stats $gpu.dedicated_mib -Peak
        gpu_shared_peak_mib=Numeric-Stats $gpu.shared_mib -Peak
        threads_max=($samples.threads | Measure-Object -Maximum).Maximum
        handles_max=($samples.handles | Measure-Object -Maximum).Maximum
        read_bytes=if ($ioStart -and $ioEnd) { $ioEnd.ReadBytes - $ioStart.ReadBytes } else { $null }
        write_bytes=if ($ioStart -and $ioEnd) { $ioEnd.WriteBytes - $ioStart.WriteBytes } else { $null }
        region_height=Region-Height $hwnd
    }
}
if ($Suite -ne 'Workloads') {
    $desktopRenderer = if ((Get-ItemPropertyValue -LiteralPath HKCU:\Software\WindowIsland -Name RendererMode -ErrorAction SilentlyContinue) -eq 1) { "Light" } else { "GPU" }
    $proc = $null
    $running = @(Get-Process -Name window-island -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
    try {
        foreach ($instance in $running) {
            if (-not $instance.HasExited) { Stop-Process -Id $instance.Id }
            if (-not $instance.WaitForExit(5000)) { throw 'Не удалось закрыть установленный островок перед замером.' }
        }
        $startClock = [Diagnostics.Stopwatch]::StartNew()
        $proc = Start-Process -FilePath $exe -WorkingDirectory (Split-Path -Parent $exe) -WindowStyle Hidden -PassThru
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        do { Start-Sleep -Milliseconds 200; $proc.Refresh() } while (-not $proc.MainWindowHandle -and -not $proc.HasExited -and [DateTime]::UtcNow -lt $deadline)
        if ($proc.HasExited -or -not $proc.MainWindowHandle) { throw 'Окно тестового процесса не открылось.' }
        $hwnd = $proc.MainWindowHandle
        $windowStartMs = [Math]::Round($startClock.Elapsed.TotalMilliseconds)
        Start-Sleep -Seconds 3
        $scale = Layout-Scale $hwnd
        $initialHeight = Region-Height $hwnd
        # The compact header can include both lyrics and an expanded music visualization.
        $maxCompactHeight = 46 + 48 + 28
        if ($null -eq $initialHeight -or $initialHeight -gt ($maxCompactHeight * $scale + 5)) { throw "Островок не находится в свёрнутом состоянии (высота: $initialHeight)." }
        $results = @()
        $skipped = @()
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
        $expectedSettingsHeight = 352 * $scale + 4
        $settingsTolerance = 12 * $scale + 4
        $settingsHeight = $null
        for ($attempt = 0; $attempt -lt 3; $attempt++) {
            Send-Mouse $hwnd 412 22
            Start-Sleep -Milliseconds 100
            Send-Mouse $hwnd 412 22 $true
            $deadline = [DateTime]::UtcNow.AddMilliseconds(1200)
            do {
                Start-Sleep -Milliseconds 80
                $settingsHeight = Region-Height $hwnd
                $settingsOpen = $null -ne $settingsHeight -and [Math]::Abs($settingsHeight - $expectedSettingsHeight) -le $settingsTolerance
            } while (-not $settingsOpen -and [DateTime]::UtcNow -lt $deadline)
            if ($settingsOpen) { break }
            if ($null -eq $settingsHeight -or $settingsHeight -le $initialHeight + 10 * $scale) {
                Send-Mouse $hwnd 240 22 $true
                Start-Sleep -Milliseconds 800
            }
        }
        if ($settingsOpen) {
            $results += Measure-Phase 'settings' { param($step) }
            $results += Measure-Phase 'settings_pointer' {
                param($step)
                for ($offset = 0; $offset -lt 18; $offset++) {
                    Send-Mouse $hwnd (401 + ($offset % 8)) 22
                    Start-Sleep -Milliseconds 8
                }
            }
            Send-Mouse $hwnd 412 22 $true
            Start-Sleep -Milliseconds 800
        } else {
            $reason = "Не удалось подтвердить открытие настроек сообщениями окну (высота: $settingsHeight)."
            Write-Warning "$reason Настройки доступны в расширенном диагностическом прогоне."
            $skipped += [pscustomobject]@{ phase='settings'; reason=$reason }
            $skipped += [pscustomobject]@{ phase='settings_pointer'; reason=$reason }
        }
        $results += Measure-Phase 'expand_collapse' { param($step) if ($step % 5 -eq 0) { Send-Mouse $hwnd 240 22 $true } }
        New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
        $output = Join-Path $OutputDirectory ("benchmark-{0}.json" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
        $report = [pscustomobject]@{
            timestamp=(Get-Date).ToString('o')
            executable=$exe
            process_id=$proc.Id
            renderer=$desktopRenderer
            logical_processors=[Environment]::ProcessorCount
            phase_seconds=$PhaseSeconds
            window_start_ms=$windowStartMs
            sample_interval_ms=200
            gpu_sample_interval_ms=if (-not $NoGpuCounters) { 1000 }
            scenarios=$results
            skipped=$skipped
            limitations=@(
                'Действия отправляются через сообщения тестовому окну. Реальный указатель и захват экрана не используются.'
                'Музыка, ползунки, живой перевод и системные настройки в сценариях не запускаются.'
                'Счётчики GPU относятся к процессу и не включают работу компоновщика Windows.'
                'Ввод-вывод процесса включает обращения к файлам, устройствам и каналам. Ошибки страниц включают мягкие обращения.'
                'Измерение открытия окна выполняется с шагом опроса 200 мс.'
            )
        }
        $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $output -Encoding UTF8
        $results | Export-Csv -LiteralPath ([IO.Path]::ChangeExtension($output, '.csv')) -NoTypeInformation -Encoding UTF8
        $results | Format-Table phase,cpu_system_avg_pct,cpu_one_core_peak_sample_pct,private_ram_avg_mib,working_avg_mib,private_avg_mib,gpu_engine_avg_pct -AutoSize | Out-Host
        Write-Host "Отчёт: $output"
    } finally {
        if ($proc -and -not $proc.HasExited) {
            Stop-Process -Id $proc.Id -ErrorAction SilentlyContinue
            $proc.WaitForExit(5000) | Out-Null
        }
        if ($running.Count -and -not (Get-Process -Name window-island -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) {
            Start-Process -FilePath $exe -WorkingDirectory (Split-Path -Parent $exe) -WindowStyle Hidden
        }
    }
}

if ($Suite -ne 'Desktop') {
    $out = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $savedTarget = $env:CARGO_TARGET_DIR
    $savedMode = $env:WINDOW_ISLAND_MEMORY_PROBE
    $savedFrames = $env:WINDOW_ISLAND_WORKLOAD_FRAMES
    $env:WINDOW_ISLAND_WORKLOAD_FRAMES = [string]$WorkloadFrames
    if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'window-island-cargo' }
    $rows = [Collections.Generic.List[object]]::new()
    Push-Location $PSScriptRoot
    try {
        $runs = @($Renderer | ForEach-Object {
            @{ Label = $_; Mode = if ($_ -eq 'Light') { 'raster' } else { 'control' }; Test = 'measure_workloads' }
        })
        $runs += @{ Label = 'Workers'; Mode = ''; Test = 'measure_workers' }
        foreach ($run in $runs) {
            $env:WINDOW_ISLAND_MEMORY_PROBE = $run.Mode
            $log = Join-Path $out "workloads-$($run.Label)-$stamp.log"
            Write-Host "Нагрузочные сценарии · $($run.Label)"
            $lines = @(cargo test --release --locked --bin window-island --offline "memory_probe::workloads::$($run.Test)" -- --ignored --nocapture --test-threads=1 |
                Tee-Object -FilePath $log)
            if ($LASTEXITCODE) { throw "Нагрузочный прогон $($run.Label) завершился ошибкой. Журнал: $log" }
            $result = @(foreach ($line in $lines) {
                if ($line -match '(?<row>\{".+\})$') {
                    $sample = $Matches.row | ConvertFrom-Json
                    if ($sample.scenario) { $sample }
                }
            })
            $first = if ($run.Label -eq 'Workers') { 'audio_spectrum_fft' } else { 'compact_forced_redraw' }
            if ($result.Count -and $result[0].scenario -ne $first) {
                throw "Отчёт $($run.Label) пропустил первый сценарий."
            }
            if (-not $result.Count) { throw "Нагрузочный прогон $($run.Label) не вернул метрик." }
            foreach ($sample in $result) { $rows.Add($sample) }
        }
    } finally {
        Pop-Location
        $env:CARGO_TARGET_DIR = $savedTarget
        $env:WINDOW_ISLAND_MEMORY_PROBE = $savedMode
        $env:WINDOW_ISLAND_WORKLOAD_FRAMES = $savedFrames
    }
    $prefix = Join-Path $out "workloads-$stamp"
    $report = [pscustomobject]@{
        timestamp=(Get-Date).ToString('o')
        logical_processors=[Environment]::ProcessorCount
        paced_hz=60
        frames_per_ui_scenario=$WorkloadFrames
        coverage=@(
            'ui: настоящий рендер в диагностических окнах с синтетическими состояниями и событиями.'
            'worker_synthetic: настоящая локальная обработка подготовленных данных без захвата экрана.'
            'worker_read_only: чтение настоящих устройств через Windows без изменения их настроек.'
            'CPU для ui измерен при принудительном проходе каждого кадра. Рабочие операции выполняются без пауз.'
            'Задержка внешних сервисов, доставка SMB, поток AirPlay и взаимодействие с чужими приложениями не воспроизводятся.'
            'RAM измерена в процессе многосценарного теста. Skia cache относится к рендереру и не равен полной видеопамяти.'
        )
        scenarios=$rows.ToArray()
    }
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$prefix.json" -Encoding UTF8
    $rows | Export-Csv -LiteralPath "$prefix.csv" -NoTypeInformation -Encoding UTF8
    $rows | Select-Object -Property scenario,renderer,
        @{Name='p95 мс';Expression={ [Math]::Round($_.work_p95_ms, 2) }},
        @{Name='CPU %';Expression={ if ($null -ne $_.cpu_system_pct) { [Math]::Round($_.cpu_system_pct, 3) } }},
        @{Name='RAM МиБ';Expression={ [Math]::Round($_.private_ram_peak_mib, 2) }} |
        Format-Table -AutoSize | Out-Host
    Write-Host "Отчёты: $prefix.json и $prefix.csv"
}
