param([switch]$SelfTest)
$ErrorActionPreference = 'Stop'
try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    Add-Type -ReferencedAssemblies @('System.Windows.Forms.dll', 'System.Drawing.dll') -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;

public sealed class IslandLiveTranslation : Form {
    private static readonly Color KeyColor = Color.Fuchsia;
    private readonly Rectangle area;
    private List<Tile> tiles = new List<Tile>();

    private sealed class Tile {
        public int Id;
        public Rectangle Bounds;
        public Bitmap Image;
    }

    private sealed class TileUpdate {
        public int Id, X, Y;
        public byte[] Png;
    }
    private bool escapeArmed;

    [DllImport("user32.dll")] private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] private static extern bool SetWindowDisplayAffinity(IntPtr window, uint affinity);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);

    public IslandLiveTranslation(Rectangle bounds) {
        area = bounds;
        AutoScaleMode = AutoScaleMode.None;
        FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual;
        Bounds = bounds;
        TopMost = true;
        ShowInTaskbar = false;
        BackColor = KeyColor;
        TransparencyKey = KeyColor;
        DoubleBuffered = true;
    }

    protected override bool ShowWithoutActivation { get { return true; } }

    protected override CreateParams CreateParams {
        get {
            CreateParams parameters = base.CreateParams;
            parameters.ExStyle |= 0x08000000 | 0x00080020;
            return parameters;
        }
    }

    protected override void OnHandleCreated(EventArgs args) {
        base.OnHandleCreated(args);
        SetWindowDisplayAffinity(Handle, 0x11);
    }

    protected override void OnPaint(PaintEventArgs args) {
        foreach (var tile in tiles) {
            if (tile.Bounds.IntersectsWith(args.ClipRectangle))
                args.Graphics.DrawImageUnscaled(tile.Image, tile.Bounds.Location);
        }
        using (var badge = new SolidBrush(Color.FromArgb(24, 24, 25)))
        using (var font = new Font("Segoe UI", 10, FontStyle.Regular, GraphicsUnit.Pixel)) {
            var bounds = new Rectangle(Math.Max(0, ClientSize.Width - 48), Math.Max(0, ClientSize.Height - 24), 42, 18);
            args.Graphics.FillRectangle(badge, bounds);
            TextRenderer.DrawText(args.Graphics, "Esc", font, bounds, Color.White,
                TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter);
        }
    }

    public void Run(BinaryReader reader, BinaryWriter writer) {
        var thread = new Thread(() => ReadCommands(reader, writer));
        thread.IsBackground = true;
        using (var timer = new System.Windows.Forms.Timer()) {
            timer.Interval = 80;
            timer.Tick += (sender, args) => {
                bool pressed = (GetAsyncKeyState(27) & 0x8000) != 0;
                if (!pressed) escapeArmed = true;
                if (pressed && escapeArmed) Close();
            };
            Shown += (sender, args) => { timer.Start(); thread.Start(); };
            Application.Run(this);
        }
    }

    private void ReadCommands(BinaryReader reader, BinaryWriter writer) {
        using (var frames = new CaptureFrames(area.Size))
        try {
            writer.Write((byte)1);
            writer.Flush();
            while (true) {
                switch (reader.ReadByte()) {
                    case (byte)'C':
                        try {
                            WriteCapture(frames, writer);
                        } catch (System.ComponentModel.Win32Exception) {
                            writer.Write(-1);
                            writer.Flush();
                            return;
                        }
                        break;
                    case (byte)'P':
                        TileUpdate[] updates = ReadUpdates(reader);
                        Invoke((MethodInvoker)(() => Present(updates)));
                        break;
                    case (byte)'Q':
                    default:
                        return;
                }
            }
        } catch (IOException) {
        } catch (InvalidOperationException) {
        } finally {
            if (IsHandleCreated && !IsDisposed) {
                try { BeginInvoke((MethodInvoker)Close); } catch (InvalidOperationException) { }
            }
        }
    }

    private static TileUpdate[] ReadUpdates(BinaryReader reader) {
        int count = reader.ReadInt32();
        if (count < 0 || count > 32768) throw new IOException("Invalid tile count");
        var updates = new TileUpdate[count];
        for (int i = 0; i < count; ++i) {
            var update = new TileUpdate { Id = reader.ReadInt32() };
            int length = reader.ReadInt32();
            if (length < 0 || length > 64 * 1024 * 1024) throw new IOException("Invalid image length");
            if (length > 0) {
                update.X = reader.ReadInt32();
                update.Y = reader.ReadInt32();
                update.Png = reader.ReadBytes(length);
                if (update.Png.Length != length) throw new EndOfStreamException();
            }
            updates[i] = update;
        }
        return updates;
    }

    private void Present(TileUpdate[] updates) {
        var retained = new Dictionary<int, Tile>(tiles.Count);
        foreach (var tile in tiles) retained.Add(tile.Id, tile);
        var next = new List<Tile>(updates.Length);
        // Reordering overlapping retained tiles also changes their painted pixels.
        int lastRetainedIndex = -1;
        var oldOrder = new Dictionary<int, int>(tiles.Count);
        for (int i = 0; i < tiles.Count; ++i) oldOrder.Add(tiles[i].Id, i);
        bool reordered = false;
        foreach (var update in updates) {
            Tile tile;
            if (update.Png == null) {
                if (!retained.TryGetValue(update.Id, out tile)) continue;
                retained.Remove(update.Id);
                int oldIndex = oldOrder[update.Id];
                reordered |= oldIndex < lastRetainedIndex;
                lastRetainedIndex = oldIndex;
            } else {
                Bitmap bitmap;
                using (var data = new MemoryStream(update.Png))
                using (var image = Image.FromStream(data))
                    bitmap = new Bitmap(image);
                tile = new Tile {
                    Id = update.Id, Image = bitmap,
                    Bounds = new Rectangle(update.X, update.Y, bitmap.Width, bitmap.Height)
                };
                Invalidate(tile.Bounds);
            }
            next.Add(tile);
        }
        foreach (var previous in retained.Values) {
            Invalidate(previous.Bounds);
            previous.Image.Dispose();
        }
        tiles = next;
        if (reordered) {
            foreach (var tile in tiles) Invalidate(tile.Bounds);
        }
    }

    private void WriteCapture(CaptureFrames frames, BinaryWriter writer) {
        Rectangle current = SystemInformation.VirtualScreen;
        if (!current.Contains(area) || !Array.Exists(Screen.AllScreens, screen => screen.Bounds.IntersectsWith(area))) {
            writer.Write(-1);
            writer.Flush();
            return;
        }
        Bitmap bitmap = frames.Bitmap;
        // Omit layered windows, including this overlay, from desktop capture.
        using (var graphics = Graphics.FromImage(bitmap))
            graphics.CopyFromScreen(area.Location, Point.Empty, area.Size, CopyPixelOperation.SourceCopy);
        frames.Write(writer, false);
    }

    private sealed class CaptureFrames : IDisposable {
        [DllImport("bcrypt.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
        private static extern int BCryptOpenAlgorithmProvider(out IntPtr handle, string id, string provider, uint flags);
        [DllImport("bcrypt.dll")]
        private static extern int BCryptCloseAlgorithmProvider(IntPtr handle, uint flags);
        [DllImport("bcrypt.dll")]
        private static extern int BCryptHash(IntPtr handle, IntPtr secret, uint secretSize,
            IntPtr data, uint length, [Out] byte[] digest, uint digestSize);

        private IntPtr algorithm;
        private byte[] previous = new byte[32];
        private byte[] digest = new byte[32];
        private bool havePrevious;
        private Bitmap bitmap;

        public CaptureFrames(Size size) {
            bitmap = new Bitmap(size.Width, size.Height, PixelFormat.Format32bppRgb);
            if (BCryptOpenAlgorithmProvider(out algorithm, "SHA256", null, 0) != 0)
                algorithm = IntPtr.Zero;
        }

        public Bitmap Bitmap { get { return bitmap; } }
        public bool CanHash { get { return algorithm != IntPtr.Zero; } }

        private bool Identical() {
            if (algorithm == IntPtr.Zero) return false;
            var bounds = new Rectangle(Point.Empty, bitmap.Size);
            var pixels = bitmap.LockBits(bounds, ImageLockMode.ReadOnly, PixelFormat.Format32bppRgb);
            try {
                IntPtr start = pixels.Stride < 0
                    ? IntPtr.Add(pixels.Scan0, pixels.Stride * (pixels.Height - 1))
                    : pixels.Scan0;
                uint bytes = checked((uint)(Math.Abs(pixels.Stride) * pixels.Height));
                if (BCryptHash(algorithm, IntPtr.Zero, 0, start, bytes, digest, (uint)digest.Length) != 0) {
                    havePrevious = false;
                    return false;
                }
                bool same = havePrevious;
                for (int i = 0; i < digest.Length; ++i) same &= digest[i] == previous[i];
                var swap = previous;
                previous = digest;
                digest = swap;
                havePrevious = true;
                return same;
            } finally { bitmap.UnlockBits(pixels); }
        }

        public void Write(BinaryWriter writer, bool alwaysEncode) {
            if (!alwaysEncode && Identical()) {
                writer.Write(0);
                writer.Flush();
                return;
            }
            using (var output = new MemoryStream()) {
                double scale = Math.Min(1.0, 2600.0 / Math.Max(bitmap.Width, bitmap.Height));
                if (scale < 1.0) {
                    using (var reduced = new Bitmap(Math.Max(1, (int)(bitmap.Width * scale)), Math.Max(1, (int)(bitmap.Height * scale)), PixelFormat.Format32bppRgb)) {
                        using (var graphics = Graphics.FromImage(reduced)) {
                            graphics.InterpolationMode = InterpolationMode.HighQualityBilinear;
                            graphics.DrawImage(bitmap, 0, 0, reduced.Width, reduced.Height);
                        }
                        reduced.Save(output, ImageFormat.Png);
                    }
                } else {
                    bitmap.Save(output, ImageFormat.Png);
                }
                writer.Write((int)output.Length);
                output.WriteTo(writer.BaseStream);
                writer.Flush();
            }
        }

        public void Dispose() {
            if (algorithm != IntPtr.Zero) BCryptCloseAlgorithmProvider(algorithm, 0);
            bitmap.Dispose();
        }
    }

    public void SelfTest(BinaryReader reader) {
        using (var frames = new CaptureFrames(area.Size))
        using (var output = new MemoryStream())
        using (var writer = new BinaryWriter(output)) {
            if (!frames.CanHash) throw new InvalidOperationException("SHA256 provider unavailable");
            using (var graphics = Graphics.FromImage(frames.Bitmap)) graphics.Clear(Color.LightBlue);
            frames.Write(writer, false);
            if (output.Length <= 4) throw new InvalidOperationException("Initial frame lost");
            output.SetLength(0);
            frames.Write(writer, false);
            if (output.Length != 4 || BitConverter.ToInt32(output.ToArray(), 0) != 0)
                throw new InvalidOperationException("Static frame did not bypass PNG");
            frames.Bitmap.SetPixel(1, 1, Color.Red);
            output.SetLength(0);
            frames.Write(writer, false);
            if (output.Length <= 4) throw new InvalidOperationException("Changed frame lost");

            const int count = 12;
            output.SetLength(0);
            var watch = Stopwatch.StartNew();
            for (int i = 0; i < count; ++i) frames.Write(writer, true);
            long baselineBytes = output.Length;
            double baseline = watch.Elapsed.TotalMilliseconds / count;
            output.SetLength(0);
            watch.Restart();
            for (int i = 0; i < count; ++i) frames.Write(writer, false);
            double optimized = watch.Elapsed.TotalMilliseconds / count;
            Console.WriteLine(string.Format(System.Globalization.CultureInfo.InvariantCulture,
                "capture_fixture={0}x{1} baseline_ms={2:F2} optimized_ms={3:F2} baseline_avg_bytes={4} optimized_avg_bytes={5}",
                area.Width, area.Height, baseline, optimized, baselineBytes / count, output.Length / count));
        }

        // A test harness can append the exact production packet stream after the bounds.
        while (true) {
            int command = reader.BaseStream.ReadByte();
            if (command < 0) break;
            if (command != (byte)'P') throw new IOException("Expected tile command");
            var updates = ReadUpdates(reader);
            Present(updates);
            if (tiles.Count != updates.Length) throw new InvalidOperationException("Tile update lost a row");
        }
    }

    protected override void Dispose(bool disposing) {
        if (disposing) {
            foreach (var tile in tiles) tile.Image.Dispose();
            tiles.Clear();
        }
        base.Dispose(disposing);
    }
}
"@
    [void][IslandLiveTranslation]::SetProcessDpiAwarenessContext([IntPtr](-4))
    $reader = [IO.BinaryReader]::new([Console]::OpenStandardInput())
    $writer = [IO.BinaryWriter]::new([Console]::OpenStandardOutput())
    $x = $reader.ReadInt32()
    $y = $reader.ReadInt32()
    $width = $reader.ReadInt32()
    $height = $reader.ReadInt32()
    if ($width -lt 3 -or $height -lt 3 -or ([long]$width * $height) -gt 40000000) { exit 3 }
    $bounds = [Drawing.Rectangle]::new($x, $y, $width, $height)
    $form = [IslandLiveTranslation]::new($bounds)
    try {
        if ($SelfTest) {
            if ($form.Bounds -ne $bounds -or $form.Visible -or -not $form.TopMost) { throw 'Incorrect live overlay state' }
            $form.SelfTest($reader)
            [Console]::WriteLine('native_live_translation_overlay=ok')
        } else {
            $form.Run($reader, $writer)
        }
    } finally { $form.Dispose() }
    exit 0
} catch { if ($SelfTest) { [Console]::Error.WriteLine($_.Exception.ToString()) }; exit 3 }
