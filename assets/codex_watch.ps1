$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$parentId = [int]$env:WINDOW_ISLAND_PARENT_PID
$groupCondition = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Group)
$radioCondition = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::RadioButton)
$editCondition = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
$nameProperty = [System.Windows.Automation.AutomationElement]::NameProperty
$stop = [System.Windows.Automation.PropertyCondition]::new($nameProperty, 'Stop')
$stopGenerating = [System.Windows.Automation.PropertyCondition]::new($nameProperty, 'Stop generating')
$stopLocalized = [System.Windows.Automation.PropertyCondition]::new($nameProperty, 'Остановить')
$names = [System.Windows.Automation.OrCondition]::new($stop, [System.Windows.Automation.OrCondition]::new($stopGenerating, $stopLocalized))
$buttons = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
$stopButtons = [System.Windows.Automation.AndCondition]::new($buttons, $names)
$last = ''
$missing = 0
while ($true) {
    try { $owner = [System.Diagnostics.Process]::GetProcessById($parentId); if ($owner.HasExited) { break } } catch { break }
    # HiddenFeatures bits 11 (Codex) and 19 (assistant hub).
    $hidden = Get-ItemPropertyValue -LiteralPath 'HKCU:\Software\WindowIsland' -Name 'HiddenFeatures' -ErrorAction SilentlyContinue
    if ([int]$hidden -band ((1 -shl 11) -bor (1 -shl 19))) {
        if ($last) {
            [Console]::WriteLine('null')
            [Console]::Out.Flush()
            $last = ''
        }
        $missing = 0
        Start-Sleep -Milliseconds 1000
        continue
    }
    $value = $null
    try {
        $apps = @(Get-Process -Name ChatGPT -ErrorAction SilentlyContinue | Where-Object {
            try { $_.MainWindowHandle -ne [IntPtr]::Zero -and $_.Path -match '[\\/]WindowsApps[\\/]OpenAI\.Codex_[^\\/]+[\\/]app[\\/]ChatGPT\.exe$' } catch { $false }
        })
        if ($apps.Count -eq 1) {
            $root = [System.Windows.Automation.AutomationElement]::FromHandle($apps[0].MainWindowHandle)
            $groups = @($root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $groupCondition))
            $cards = @($groups | Where-Object {
                try { $_.Current.ClassName -like '*@container/request-card*' -and -not $_.Current.IsOffscreen -and $_.Current.IsEnabled } catch { $false }
            })
            if ($cards.Count -eq 1) {
                $card = $cards[0]; $direct = @(); $child = $walker.GetFirstChild($card)
                while ($child) {
                    if ($child.Current.ControlType -eq [System.Windows.Automation.ControlType]::Text -and $child.Current.Name.Trim()) { $direct += $child.Current.Name }
                    $child = $walker.GetNextSibling($child)
                }
                $radios = @($card.FindAll([System.Windows.Automation.TreeScope]::Descendants, $radioCondition) | Where-Object { $_.Current.IsEnabled -and -not $_.Current.IsOffscreen })
                $options = @($radios | ForEach-Object { $_.Current.Name })
                $edits = @($card.FindAll([System.Windows.Automation.TreeScope]::Descendants, $editCondition) | Where-Object { $_.Current.IsEnabled -and -not $_.Current.IsOffscreen })
                if ($direct.Count -eq 2 -and $direct[0] -in @('Question','Вопрос') -and $direct[1].Length -le 4000 -and $options.Count -le 3 -and @($options | Where-Object { [string]::IsNullOrWhiteSpace($_) -or $_.Length -gt 1000 }).Count -eq 0 -and ($options.Count -gt 0 -or $edits.Count -eq 1)) {
                    $value = [pscustomobject]@{question=$direct[1]; options=$options; text=($edits.Count -eq 1)} | ConvertTo-Json -Compress -Depth 4
                }
            }
            if (-not $value) {
                # Approval details and decisions stay in Codex; this is only a presence marker.
                $approvals = @($groups | Where-Object {
                    try { $_.Current.ClassName -like '*@container/approval-card*' -and -not $_.Current.IsOffscreen -and $_.Current.IsEnabled } catch { $false }
                })
                if ($approvals.Count -eq 1) { $value = '{"approval":true}' }
            }
            if (-not $value) {
                foreach ($button in $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $stopButtons)) {
                    if ($button.Current.IsEnabled -and -not $button.Current.IsOffscreen -and $button.Current.ClassName -like '*size-token-button-composer*') {
                        $value = '{"working":true}'
                        break
                    }
                }
            }
        }
    } catch { $value = $null }
    if ($value) {
        $missing = 0
        if ($value -cne $last) { [Console]::WriteLine($value); [Console]::Out.Flush(); $last = $value }
    } elseif ($last) {
        $missing++
        if ($missing -ge 3) { [Console]::WriteLine('null'); [Console]::Out.Flush(); $last = ''; $missing = 0 }
    }
    Start-Sleep -Milliseconds 1000
}
