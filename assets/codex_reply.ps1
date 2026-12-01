$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes
    $inputData = [Console]::In.ReadToEnd() | ConvertFrom-Json
    $apps = @(Get-Process -Name ChatGPT -ErrorAction SilentlyContinue | Where-Object {
        try { $_.MainWindowHandle -ne [IntPtr]::Zero -and $_.Path -match '[\\/]WindowsApps[\\/]OpenAI\.Codex_[^\\/]+[\\/]app[\\/]ChatGPT\.exe$' } catch { $false }
    })
    if ($apps.Count -ne 1) { throw 'window_unavailable' }
    $root = [System.Windows.Automation.AutomationElement]::FromHandle($apps[0].MainWindowHandle)
    if (-not $root) { throw 'window_unavailable' }
    $condition = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Group)
    $cards = @($root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condition) | Where-Object {
        try { $_.Current.ClassName -like '*@container/request-card*' -and -not $_.Current.IsOffscreen -and $_.Current.IsEnabled } catch { $false }
    })
    if ($cards.Count -ne 1) { throw 'question_unavailable' }
    $card = $cards[0]
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    $child = $walker.GetFirstChild($card)
    $directText = @()
    while ($child) {
        if ($child.Current.ControlType -eq [System.Windows.Automation.ControlType]::Text -and $child.Current.Name.Trim()) { $directText += $child }
        $child = $walker.GetNextSibling($child)
    }
    # The first text is the card heading; the second is the actual question.
    if ($directText.Count -ne 2 -or $directText[0].Current.Name -notin @('Question','Вопрос')) { throw 'unsupported_question' }
    $child = $directText[1]
    $question = $child.Current.Name
    if ([string]::IsNullOrWhiteSpace($question)) { throw 'question_unavailable' }
    $radioCond = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::RadioButton)
    $radios = @($card.FindAll([System.Windows.Automation.TreeScope]::Descendants, $radioCond) | Where-Object { $_.Current.IsEnabled -and -not $_.Current.IsOffscreen })
    $options = @($radios | ForEach-Object { $_.Current.Name })
    if ($options.Count -gt 3 -or @($options | Where-Object { [string]::IsNullOrWhiteSpace($_) }).Count -gt 0) { throw 'unsupported_question' }
    $editsCond = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
    $edits = @($card.FindAll([System.Windows.Automation.TreeScope]::Descendants, $editsCond) | Where-Object { $_.Current.IsEnabled -and -not $_.Current.IsOffscreen })
    $supportsText = $edits.Count -eq 1
    if ($options.Count -eq 0 -and -not $supportsText) { throw 'unsupported_question' }
    if ($inputData.action -eq 'read') {
        [pscustomobject]@{ ok=$true; question=$question; options=$options; text=$supportsText } | ConvertTo-Json -Compress -Depth 4
        exit 0
    }
    if ($inputData.action -ne 'answer' -or $inputData.question -cne $question) { throw 'question_changed' }
    $expected = @($inputData.options)
    if ($expected.Count -ne $options.Count) { throw 'question_changed' }
    for ($i=0; $i -lt $options.Count; $i++) { if ($expected[$i] -cne $options[$i]) { throw 'question_changed' } }
    if ($child.Current.Name -cne $question -or $card.Current.IsOffscreen) { throw 'question_changed' }
    if ($inputData.kind -eq 'choice') {
        $index = [int]$inputData.index
        if ($index -lt 0 -or $index -ge $radios.Count) { throw 'invalid_answer' }
        # Codex submits a predefined choice on activation; SelectionItem.Select only
        # changes the accessible selection and does not perform that action.
        $radios[$index].GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    } elseif ($inputData.kind -eq 'text' -and $supportsText -and -not [string]::IsNullOrWhiteSpace($inputData.value) -and $inputData.value.Length -le 1000) {
        $pattern = $edits[0].GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        if ($pattern.Current.IsReadOnly) { throw 'invalid_answer' }
        $pattern.SetValue([string]$inputData.value)
        Start-Sleep -Milliseconds 100
        if ($child.Current.Name -cne $question -or $card.Current.IsOffscreen) { throw 'question_changed' }
        $buttonCond = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
        $buttons = @($card.FindAll([System.Windows.Automation.TreeScope]::Descendants,$buttonCond) | Where-Object { $_.Current.Name -in @('Send','Отправить') -and $_.Current.IsEnabled -and -not $_.Current.IsOffscreen })
        if ($buttons.Count -ne 1) { throw 'send_unavailable' }
        $buttons[0].GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    } else { throw 'invalid_answer' }
    # Never retry an invocation: an uncertain result may still have sent the answer.
    $confirmed = $false
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        Start-Sleep -Milliseconds 100
        try {
            if ($root.Current.IsOffscreen) { break }
            # The next pending question may immediately replace this card. Check
            # the original question rather than requiring the whole panel to vanish.
            $active = @($root.FindAll([System.Windows.Automation.TreeScope]::Descendants,$condition) | Where-Object {
                try { $_.Current.ClassName -like '*@container/request-card*' -and -not $_.Current.IsOffscreen -and $_.Current.IsEnabled } catch { $false }
            })
            if ($active.Count -eq 0) { $confirmed = $true; break }
            if ($active.Count -eq 1) {
                $nextText = @()
                $nextChild = $walker.GetFirstChild($active[0])
                while ($nextChild) {
                    if ($nextChild.Current.ControlType -eq [System.Windows.Automation.ControlType]::Text -and $nextChild.Current.Name.Trim()) { $nextText += $nextChild.Current.Name }
                    $nextChild = $walker.GetNextSibling($nextChild)
                }
                if ($nextText.Count -eq 2 -and $nextText[0] -in @('Question','Вопрос') -and $nextText[1] -cne $question) { $confirmed = $true; break }
            }
        } catch { break }
    }
    if (-not $confirmed) { throw 'uncertain' }
    [pscustomobject]@{ok=$true; submitted=$true} | ConvertTo-Json -Compress
} catch {
    $known = @('window_unavailable','question_unavailable','unsupported_question','question_changed','invalid_answer','send_unavailable','uncertain')
    $code = if ($_.Exception.Message -in $known) { $_.Exception.Message } else { 'automation_failed' }
    [pscustomobject]@{ok=$false; error=$code} | ConvertTo-Json -Compress
}
