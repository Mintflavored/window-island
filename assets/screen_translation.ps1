param([switch]$SelfTest)
$ErrorActionPreference = 'Stop'
try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class IslandTranslationDpi {
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
}
"@
    [void][IslandTranslationDpi]::SetProcessDpiAwarenessContext([IntPtr](-4))
    $inputStream = [Console]::OpenStandardInput()
    $reader = [IO.BinaryReader]::new($inputStream)
    $x = $reader.ReadInt32()
    $y = $reader.ReadInt32()
    $width = $reader.ReadInt32()
    $height = $reader.ReadInt32()
    if ($width -lt 3 -or $height -lt 3 -or ([long]$width * $height) -gt 16000000) { exit 3 }
    $buffer = [IO.MemoryStream]::new()
    $inputStream.CopyTo($buffer)
    $buffer.Position = 0
    $bitmap = [Drawing.Image]::FromStream($buffer)
    if ($bitmap.Width -ne $width -or $bitmap.Height -ne $height) { exit 3 }

    $form = [Windows.Forms.Form]::new()
    $form.AutoScaleMode = [Windows.Forms.AutoScaleMode]::None
    $form.FormBorderStyle = [Windows.Forms.FormBorderStyle]::None
    $form.StartPosition = [Windows.Forms.FormStartPosition]::Manual
    $form.Bounds = [Drawing.Rectangle]::new($x, $y, $width, $height)
    $form.ShowInTaskbar = $false
    $form.TopMost = $true
    $form.KeyPreview = $true
    $form.BackgroundImage = $bitmap
    $form.BackgroundImageLayout = [Windows.Forms.ImageLayout]::Stretch
    $form.Add_Shown({ param($sender, $eventArgs) $sender.Activate() })
    $form.Add_MouseDown({ param($sender, $eventArgs) $sender.Close() })
    $form.Add_KeyDown({
        param($sender, $eventArgs)
        if ($eventArgs.KeyCode -eq [Windows.Forms.Keys]::Escape) { $sender.Close() }
    })
    $form.Add_Deactivate({ param($sender, $eventArgs) $sender.Close() })

    if ($SelfTest) {
        try {
            $expected = [Drawing.Rectangle]::new($x, $y, $width, $height)
            if ($form.Bounds -ne $expected -or $form.Visible -or -not $form.TopMost) {
                throw 'Overlay bounds or initial state are incorrect'
            }
            [Console]::WriteLine('native_translation_overlay=ok')
        } finally {
            $form.Dispose()
            $bitmap.Dispose()
            $buffer.Dispose()
            $reader.Dispose()
        }
        exit 0
    }

    $timeout = [Windows.Forms.Timer]::new()
    $timeout.Interval = 120000
    $timeout.Add_Tick({ $form.Close() })
    $timeout.Start()
    try { [Windows.Forms.Application]::Run($form) } finally {
        $timeout.Dispose()
        $form.Dispose()
        $bitmap.Dispose()
        $buffer.Dispose()
        $reader.Dispose()
    }
    exit 0
} catch { if ($SelfTest) { [Console]::Error.WriteLine($_.Exception.ToString()) }; exit 3 }
