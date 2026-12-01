param([switch]$SelfTest, [switch]$ReturnImage, [switch]$IncludeBounds, [switch]$BoundsOnly, [switch]$PickMonitor)
$ErrorActionPreference = 'Stop'
try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    Add-Type -ReferencedAssemblies @('System.Windows.Forms.dll', 'System.Drawing.dll') -TypeDefinition @"
using System;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Windows.Forms;
public static class IslandDpi {
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
}
public sealed class IslandSelectionForm : Form {
    public IslandSelectionForm() {
        SetStyle(ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint |
            ControlStyles.OptimizedDoubleBuffer, true);
        UpdateStyles();
        AutoScaleMode = AutoScaleMode.None;
    }
    public bool UsesDoubleBuffer { get { return DoubleBuffered; } }
    public void SimulateSelectionForTest() {
        OnMouseDown(new MouseEventArgs(MouseButtons.Left, 1, 40, 50, 0));
        OnMouseMove(new MouseEventArgs(MouseButtons.Left, 0, 170, 140, 0));
    }
    public static Rectangle DirtyBounds(Point start, Point previous, Point current, Size client) {
        int left = Math.Min(start.X, Math.Min(previous.X, current.X)) - 4;
        int top = Math.Min(start.Y, Math.Min(previous.Y, current.Y)) - 4;
        int right = Math.Max(start.X, Math.Max(previous.X, current.X)) + 5;
        int bottom = Math.Max(start.Y, Math.Max(previous.Y, current.Y)) + 5;
        Rectangle dirty = Rectangle.FromLTRB(left, top, right, bottom);
        return Rectangle.Intersect(dirty, new Rectangle(Point.Empty, client));
    }
}
"@
    if ($SelfTest) {
        $probe = New-Object IslandSelectionForm
        try {
            if (-not $probe.UsesDoubleBuffer) { throw 'Double buffering is disabled' }
            $client = New-Object System.Drawing.Size 1920, 1080
            $start = New-Object System.Drawing.Point 400, 300
            $previous = New-Object System.Drawing.Point 600, 500
            $current = New-Object System.Drawing.Point 200, 100
            $dirty = [IslandSelectionForm]::DirtyBounds($start, $previous, $current, $client)
            if ($dirty.Left -ne 196 -or $dirty.Top -ne 96 -or $dirty.Right -ne 605 -or $dirty.Bottom -ne 505) { throw "Incorrect dirty region: $dirty" }
            $outside = New-Object System.Drawing.Point -30, -20
            $dirty = [IslandSelectionForm]::DirtyBounds($start, $previous, $outside, $client)
            if ($dirty.Left -ne 0 -or $dirty.Top -ne 0) { throw 'Dirty region was not clipped' }
            Write-Output 'selection_buffering_and_dirty_bounds=ok'
        } finally { $probe.Dispose() }
    }
    try { [void][IslandDpi]::SetProcessDpiAwarenessContext([IntPtr](-4)) } catch { }
    [System.Windows.Forms.Application]::EnableVisualStyles()
    $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $form = New-Object IslandSelectionForm
    $form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
    $form.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
    $form.Bounds = $bounds
    $form.BackColor = [System.Drawing.Color]::Black
    $form.Opacity = 0.22
    $form.TopMost = $true
    $form.ShowInTaskbar = $false
    $form.KeyPreview = $true
    $form.Cursor = [System.Windows.Forms.Cursors]::Cross
    $state = @{ Start = $null; Current = $null; Selection = $null; Monitor = $null }
    $form.Add_MouseDown({ param($sender, $e)
        if ($e.Button -eq [System.Windows.Forms.MouseButtons]::Left) { $state.Start = $e.Location; $state.Current = $e.Location }
    })
    $form.Add_MouseMove({ param($sender, $e)
        if ($PickMonitor) {
            $point = [Drawing.Point]::new($bounds.Left + $e.X, $bounds.Top + $e.Y)
            $monitor = [Windows.Forms.Screen]::FromPoint($point).Bounds
            $monitor.Offset(-$bounds.Left, -$bounds.Top)
            if ($state.Monitor -ne $monitor) {
                $state.Monitor = $monitor
                $sender.Invalidate()
            }
            return
        }
        if ($null -ne $state.Start -and $state.Current -ne $e.Location) {
            $dirty = [IslandSelectionForm]::DirtyBounds($state.Start, $state.Current, $e.Location, $sender.ClientSize)
            $state.Current = $e.Location
            if (-not $dirty.IsEmpty) { $sender.Invalidate($dirty) }
        }
    })
    $form.Add_Paint({ param($sender, $e)
        if ($PickMonitor -and $null -ne $state.Monitor) {
            $monitor = $state.Monitor
            $monitor.Inflate(-3, -3)
            $pen = [Drawing.Pen]::new([Drawing.Color]::White, 3)
            try { $e.Graphics.DrawRectangle($pen, $monitor) } finally { $pen.Dispose() }
            return
        }
        if ($null -ne $state.Start -and $null -ne $state.Current) {
            $x = [Math]::Min($state.Start.X, $state.Current.X)
            $y = [Math]::Min($state.Start.Y, $state.Current.Y)
            $w = [Math]::Abs($state.Start.X - $state.Current.X)
            $h = [Math]::Abs($state.Start.Y - $state.Current.Y)
            $pen = New-Object System.Drawing.Pen ([System.Drawing.Color]::White), 2
            try { $e.Graphics.DrawRectangle($pen, $x, $y, $w, $h) } finally { $pen.Dispose() }
        }
    })
    $form.Add_MouseUp({ param($sender, $e)
        if ($null -ne $state.Start -and $e.Button -eq [System.Windows.Forms.MouseButtons]::Left) {
            if ($PickMonitor) {
                $point = [Drawing.Point]::new($bounds.Left + $e.X, $bounds.Top + $e.Y)
                $state.Selection = [Windows.Forms.Screen]::FromPoint($point).Bounds
                $sender.Close()
                return
            }
            $x = [Math]::Min($state.Start.X, $e.X); $y = [Math]::Min($state.Start.Y, $e.Y)
            $w = [Math]::Abs($state.Start.X - $e.X); $h = [Math]::Abs($state.Start.Y - $e.Y)
            if ($w -ge 3 -and $h -ge 3) { $state.Selection = New-Object System.Drawing.Rectangle ($bounds.Left + $x), ($bounds.Top + $y), $w, $h }
            $sender.Close()
        }
    })
    $form.Add_KeyDown({ param($sender, $e) if ($e.KeyCode -eq [System.Windows.Forms.Keys]::Escape) { $sender.Close() } })
    if ($SelfTest) {
        $form.SimulateSelectionForTest()
        if ($PickMonitor) {
            if ($null -eq $state.Monitor -or $state.Monitor.Width -lt 3) { throw 'Monitor hover failed' }
        } elseif ($state.Start.X -ne 40 -or $state.Start.Y -ne 50 -or $state.Current.X -ne 170 -or $state.Current.Y -ne 140) {
            throw 'Selection mouse handlers failed'
        }
        $form.Dispose()
        Write-Output 'selection_mouse_handlers=ok'
        exit 0
    }
    [System.Windows.Forms.Application]::Run($form)
    $form.Dispose()
    if ($null -eq $state.Selection) { exit 2 }
    $rect = $state.Selection
    if ($BoundsOnly) {
        $output = [Console]::OpenStandardOutput()
        foreach ($value in @($rect.X, $rect.Y, $rect.Width, $rect.Height)) {
            $bytes = [BitConverter]::GetBytes([int]$value)
            $output.Write($bytes, 0, $bytes.Length)
        }
        $output.Flush()
        exit 0
    }
    Start-Sleep -Milliseconds 120
    if ([long]$rect.Width * [long]$rect.Height -gt 16000000) { exit 3 }
    $bitmap = New-Object System.Drawing.Bitmap $rect.Width, $rect.Height, ([System.Drawing.Imaging.PixelFormat]::Format32bppRgb)
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        try { $graphics.CopyFromScreen($rect.Location, [System.Drawing.Point]::Empty, $rect.Size) } finally { $graphics.Dispose() }
        if ($ReturnImage) {
            $png = New-Object System.IO.MemoryStream
            try {
                $bitmap.Save($png, [System.Drawing.Imaging.ImageFormat]::Png)
                $png.Position = 0
                $output = [Console]::OpenStandardOutput()
                if ($IncludeBounds) {
                    foreach ($value in @($rect.X, $rect.Y, $rect.Width, $rect.Height)) {
                        $bytes = [BitConverter]::GetBytes([int]$value)
                        $output.Write($bytes, 0, $bytes.Length)
                    }
                }
                $png.CopyTo($output)
                $output.Flush()
            } finally { $png.Dispose() }
        } else {
            [System.Windows.Forms.Clipboard]::SetImage($bitmap)
        }
    } finally { $bitmap.Dispose() }
    exit 0
} catch { if ($SelfTest) { [Console]::Error.WriteLine($_.Exception.ToString()) }; exit 3 }
