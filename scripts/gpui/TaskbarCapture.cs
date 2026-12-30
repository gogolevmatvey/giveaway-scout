// Loaded by the interactive VM test runner. Observe Explorer without hovering
// over the button, opening Peek, or taking focus away from the foreground app.
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Automation;

public static class TaskbarCapture {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr hwnd, int command);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [StructLayout(LayoutKind.Sequential)] struct FlashInfo {
        public uint Size;
        public IntPtr Window;
        public uint Flags, Count, Timeout;
    }
    [DllImport("user32.dll")] static extern bool FlashWindowEx(ref FlashInfo info);

    const int Columns = 20, Baseline = 10, IntervalMs = 60;
    static IntPtr sampledWindow;
    static Rectangle sampledButton;
    static string sampledImage;

    public static void Activate(IntPtr hwnd) {
        if (IsIconic(hwnd)) ShowWindow(hwnd, 9); // SW_RESTORE
        SetForegroundWindow(hwnd);
        Thread.Sleep(650);
        if (GetForegroundWindow() != hwnd || IsIconic(hwnd)) throw new Exception("Could not activate Scout");
    }

    public static void Background(IntPtr hwnd, IntPtr other, bool minimize) {
        // ScoutCapture.Resize temporarily makes the app topmost for snapshots.
        SetWindowPos(hwnd, new IntPtr(-2), 0, 0, 0, 0, 0x13);
        if (minimize) ShowWindow(hwnd, 6);
        SetForegroundWindow(other);
        System.Windows.Forms.Application.DoEvents();
        Thread.Sleep(700);
        if (GetForegroundWindow() != other || IsIconic(hwnd) != minimize)
            throw new Exception("Could not put Scout in the requested background state");
    }

    static Rectangle Button(IntPtr hwnd) {
        uint pid;
        if (!IsWindowVisible(hwnd) || GetWindowThreadProcessId(hwnd, out pid) == 0)
            throw new Exception("Scout window unavailable");
        string portable;
        using (var app = Process.GetProcessById((int)pid))
            portable = "Appid: " + app.MainModule.FileName;
        var bar = FindWindow("Shell_TrayWnd", null);
        if (!IsWindowVisible(bar)) throw new Exception("Guest taskbar unavailable");
        var bounds = Rectangle.Empty;
        var items = AutomationElement.FromHandle(bar).FindAll(TreeScope.Descendants, Condition.TrueCondition);
        foreach (AutomationElement item in items) {
            var info = item.Current;
            string name = info.Name ?? "", id = info.AutomationId ?? "";
            if (!Regex.IsMatch(name, @"^Giveaway Scout(?:$|[, \u2013\u2014-])") &&
                !id.Equals(portable, StringComparison.OrdinalIgnoreCase) &&
                id != "Appid: com.giveawayscout.desktop") continue;
            var r = info.BoundingRectangle;
            if (r.IsEmpty || info.IsOffscreen) continue;
            var group = Regex.Match(name, @"[,\u2013\u2014]\s*(\d+)");
            if (group.Success && group.Groups[1].Value != "1")
                throw new Exception("Multiple Scout windows on taskbar");
            var button = Rectangle.Round(new RectangleF((float)r.X, (float)r.Y, (float)r.Width, (float)r.Height));
            // Some UIA providers expose the same button more than once.
            if (!bounds.IsEmpty && button != bounds) throw new Exception("Ambiguous Scout taskbar button");
            bounds = button;
        }
        if (bounds.Width < 20 || bounds.Height < 20 || bounds.Width > 360 || bounds.Height > 128)
            throw new Exception("Missing or unusable Scout taskbar button: " + bounds);
        return bounds;
    }

    // Measure the warm tint on either side of the icon. The underline alone
    // (also present during the off phase of flashing) must not count as lit.
    static double Tint(Bitmap sheet, Size size, int i) {
        int left = (i % Columns) * size.Width, top = (i / Columns) * size.Height;
        int sum = 0, count = 0;
        for (int y = size.Height / 4; y < size.Height * 3 / 4; ++y) {
            for (int x = size.Width / 8; x < size.Width / 4; ++x) {
                var a = sheet.GetPixel(left + x, top + y);
                var b = sheet.GetPixel(left + size.Width - 1 - x, top + y);
                sum += a.R - a.G + b.R - b.G;
                count += 2;
            }
        }
        return (double)sum / count;
    }

    static void Probe(IntPtr hwnd, uint flags, uint count) {
        var info = new FlashInfo {
            Size = (uint)Marshal.SizeOf(typeof(FlashInfo)), Window = hwnd,
            Flags = flags, Count = count, Timeout = 0
        };
        FlashWindowEx(ref info);
    }

    public static void StopProbe(IntPtr hwnd) { Probe(hwnd, 0, 0); } // FLASHW_STOP

    public static string SampleProbe(IntPtr hwnd, string imagePath, int seconds, uint count) {
        bool stable;
        return Record(hwnd, imagePath, seconds, delegate { Probe(hwnd, 2, count); }, null, false, out stable); // FLASHW_TRAY
    }

    static void Signal(string path) {
        using (File.Open(path, FileMode.CreateNew, FileAccess.Write)) {}
    }

    public static string Sample(IntPtr hwnd, string imagePath, int seconds, string triggerFile) {
        bool stable;
        return Record(hwnd, imagePath, seconds, delegate { Signal(triggerFile); },
            delegate { Signal(triggerFile + ".again"); }, false, out stable);
    }

    public static bool Quiet(IntPtr hwnd, string imagePath, string triggerFile) {
        bool stable;
        Record(hwnd, imagePath, 2, delegate { Signal(triggerFile); }, null, true, out stable);
        return stable;
    }

    static string Record(IntPtr hwnd, string imagePath, int seconds, Action trigger, Action repeat, bool active, out bool stable) {
        if (seconds < 1 || seconds > 30) throw new ArgumentOutOfRangeException("seconds");
        var area = Button(hwnd);
        var foreground = GetForegroundWindow();
        if (foreground == IntPtr.Zero || (foreground == hwnd) != active) throw new Exception("Unexpected Scout focus state");
        bool minimized = IsIconic(hwnd), focused = true;
        if (!SetCursorPos(4, 4)) throw new Exception("Cannot move cursor away from taskbar");
        Thread.Sleep(400);

        int frames = 0, maxGap = 0;
        int[] times = new int[Baseline + seconds * 1000 / IntervalMs + 2];
        int rows = (times.Length + Columns - 1) / Columns;
        using (var sheet = new Bitmap(Columns * area.Width, rows * area.Height, PixelFormat.Format24bppRgb)) {
            using (var g = Graphics.FromImage(sheet)) {
                var clock = Stopwatch.StartNew();
                for (int i = 0; i < times.Length; ++i) {
                    System.Windows.Forms.Application.DoEvents();
                    if (i == Baseline) {
                        trigger();
                        clock.Restart();
                    }
                    int t = times[i] = (int)clock.ElapsedMilliseconds;
                    if (repeat != null && t >= 6000 && i >= Baseline) {
                        repeat();
                        repeat = null;
                    }
                    if (i > Baseline) maxGap = Math.Max(maxGap, t - times[i-1]);
                    focused &= GetForegroundWindow() == foreground && IsIconic(hwnd) == minimized;
                    g.CopyFromScreen(area.Location, new Point(i % Columns * area.Width, i / Columns * area.Height), area.Size);
                    frames = i + 1;
                    if (i >= Baseline && t >= seconds * 1000) break;
                    int next = (i + 1 - (i < Baseline ? 0 : Baseline)) * IntervalMs;
                    Thread.Sleep(Math.Max(0, next - (int)clock.ElapsedMilliseconds));
                }
            }
            sheet.Save(imagePath, ImageFormat.Png);
            if (Button(hwnd) != area) throw new Exception("Taskbar layout changed during capture");
            if (!active) {
                sampledWindow = hwnd;
                sampledButton = area;
                sampledImage = imagePath;
            }
            double baseline = Tint(sheet, area.Size, 0), noise = 0;
            for (int i = 1; i < Baseline; ++i)
                noise = Math.Max(noise, Math.Abs(Tint(sheet, area.Size, i) - baseline));
            double final = Tint(sheet, area.Size, frames - 1) - baseline;
            bool lit = false;
            stable = true;
            int pulses = 0, firstOn = -1, lastOff = -1;
            for (int i = Baseline; i < frames; ++i) {
                double delta = Tint(sheet, area.Size, i) - baseline;
                bool on = delta >= Math.Max(10, final * 0.65);
                if (on && firstOn < 0) firstOn = times[i];
                if (!on && lit) { pulses++; lastOff = times[i]; }
                if (active) stable &= Math.Abs(delta) <= 5;
                else if (times[i] >= 2000 && (!on || Math.Abs(delta - final) > 8)) stable = false;
                lit = on;
            }
            int duration = times[frames - 1], samples = frames - Baseline;
            double fps = (samples - 1) * 1000.0 / duration;
            stable &= noise <= 5 && (active || (lit && pulses <= 1)) && focused && fps >= 10 && duration >= seconds * 1000;
            return string.Format(CultureInfo.InvariantCulture,
                "{{\"fps\":{0:F2},\"durationMs\":{1},\"frames\":{2},\"maxGapMs\":{3},\"stable\":{4}," +
                "\"pulses\":{5},\"focusUnchanged\":{6},\"baselineNoise\":{7:F2},\"finalDelta\":{8:F2}," +
                "\"firstOnMs\":{9},\"lastOffMs\":{10}}}",
                fps, duration, samples, maxGap, stable ? "true" : "false", pulses, focused ? "true" : "false",
                noise, final, firstOn, lastOff);
        }
    }

    // Compare like for like after returning Scout to its previous background state.
    public static bool Cleared(IntPtr hwnd, string imagePath) {
        var area = Button(hwnd);
        if (sampledWindow != hwnd || sampledButton.Size != area.Size || GetForegroundWindow() == hwnd)
            throw new Exception("No matching inactive taskbar reference");
        using (var reference = new Bitmap(sampledImage))
        using (var pair = new Bitmap(area.Width * 2, area.Height, PixelFormat.Format24bppRgb)) {
            using (var g = Graphics.FromImage(pair)) {
                g.DrawImageUnscaled(reference, 0, 0);
                g.CopyFromScreen(area.Location, new Point(area.Width, 0), area.Size);
            }
            pair.Save(imagePath, ImageFormat.Png);
            return Math.Abs(Tint(pair, area.Size, 1) - Tint(pair, area.Size, 0)) <= 5;
        }
    }
}
