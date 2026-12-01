using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using FlaUI.Core.AutomationElements;
using FlaUI.UIA3;
using Microsoft.Win32;

// This runner deliberately never connects to WebDriver, queries the app's UIA
// tree, calls PrintWindow/RedrawWindow, or changes taskbar/Peek settings. Those
// operations can wake the renderer whose background behaviour we are measuring.
internal static class PreviewDiagnostics
{
    private const string Title = "Giveaway Scout [TEST]";
    private const string FixtureTitle = "E2E new Steam game";
    private const string ProfileMarker = "Giveaway Scout isolated UI tests v1\n";
    private static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true, IncludeFields = true, PropertyNamingPolicy = JsonNamingPolicy.CamelCase };

    public static int Run(string executableArgument, string outputArgument)
    {
        // Refuse before creating UIA, launching a process or touching input.
        AssertHyperVDesktop();
        _ = Win.SetProcessDpiAwarenessContext(new nint(-4));
        var executable = VerifiedArtifact(executableArgument);
        var output = PrepareOutput(outputArgument);
        var observations = new List<object>();
        var started = DateTimeOffset.UtcNow;
        var completed = true;
        using var automation = new UIA3Automation();
        foreach (var phase in new[] { "minimized", "minimized-narrow", "covered" })
        {
            var result = RunPhase(automation, executable, output, phase);
            observations.Add(result);
            completed &= result.Status == "completed";
        }
        var report = new
        {
            kind = "giveaway-scout-preview-diagnostic-v1",
            status = completed ? "completed" : "incomplete",
            conclusion = "Evidence capture only. Inspect the screenshots and correlate events.jsonl before drawing a cause or claiming Peek worked.",
            startedAtUtc = started, completedAtUtc = DateTimeOffset.UtcNow,
            guestComputerName = Environment.MachineName,
            executable, executableSha256 = Sha256(executable),
            environment = new
            {
                os = Environment.OSVersion.VersionString,
                sessionId = Process.GetCurrentProcess().SessionId,
                screen = new { x = Win.GetSystemMetrics(76), y = Win.GetSystemMetrics(77), width = Win.GetSystemMetrics(78), height = Win.GetSystemMetrics(79) },
                peekSettings = ReadPeekSettings(),
                webDriverConnected = false, appUiaQueried = false,
            },
            observations,
        };
        WriteJson(Path.Combine(output, "diagnostic.json"), report);
        Console.WriteLine($"{(completed ? "CAPTURED" : "INCOMPLETE")}: taskbar preview evidence: {output}. Visual review is still required.");
        return completed ? 0 : 3;
    }

    private sealed class PhaseResult
    {
        public string Phase { get; init; } = "";
        public string Status { get; set; } = "incomplete";
        public string? Error { get; set; }
        public string? RetainedTemporaryProfile { get; set; }
        public List<object> Timeline { get; } = [];
    }

    private static PhaseResult RunPhase(UIA3Automation automation, string executable, string output, string phase)
    {
        var result = new PhaseResult { Phase = phase };
        var directory = Path.Combine(output, phase);
        Directory.CreateDirectory(directory);
        var root = Path.Combine(Path.GetFullPath(Path.GetTempPath()), "giveaway-scout-e2e-" + Guid.NewGuid());
        Directory.CreateDirectory(root);
        File.WriteAllText(Path.Combine(root, ".giveaway-scout-ui-test"), ProfileMarker);
        var token = Guid.NewGuid().ToString();
        var minimizedPhase = phase.StartsWith("minimized", StringComparison.Ordinal);
        AtomicJson(root, "scenario.json", "baseline");
        AtomicJson(root, "preview-diagnostic.json", new { token, ttlSeconds = 600, taskbarPreview = true });
        Process? child = null;
        var childStarted = false;
        nint window = 0, cover = 0;
        var logLock = new object();
        var processLog = new StringBuilder();
        void Observe(string stage, object? details = null) => result.Timeline.Add(new { stage, utc = DateTimeOffset.UtcNow, details });
        try
        {
            var start = new ProcessStartInfo(executable)
            {
                UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
                CreateNoWindow = true, WorkingDirectory = Path.GetDirectoryName(executable)!,
            };
            start.Environment["GIVEAWAY_SCOUT_UI_ROOT"] = root;
            start.Environment["TAURI_WEBDRIVER_PORT"] = FreePort().ToString(System.Globalization.CultureInfo.InvariantCulture);
            // Startup tracing records a short compositor timeline without attaching a debugger.
            start.Environment["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"] =
                "--trace-startup=blink.user_timing,cc,benchmark,viz,gpu,graphics.pipeline " +
                $"--trace-startup-duration=15 --trace-startup-format=json --trace-startup-file=\"{Path.Combine(root, "compositor-trace.json")}\"";
            start.Environment.Remove("WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER");
            start.Environment.Remove("WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER");
            child = new Process { StartInfo = start };
            child.OutputDataReceived += (_, e) => { if (e.Data is not null) lock (logLock) processLog.AppendLine(e.Data); };
            child.ErrorDataReceived += (_, e) => { if (e.Data is not null) lock (logLock) processLog.AppendLine(e.Data); };
            if (!child.Start()) throw new InvalidOperationException("Could not start the owned isolated test child.");
            childStarted = true;
            child.BeginOutputReadLine(); child.BeginErrorReadLine();
            var pid = child.Id;
            Observe("child-started", new { pid, token, root });
            window = Wait(() => OwnedWindow(pid), "owned PID and exact TEST title", 45_000, child);
            RequireOwned(window, pid);
            WaitTrace(root, token, e => Stage(e) == "frontend-diagnostic-ready", "frontend diagnostic ready", child);
            WaitTrace(root, token, e => Stage(e) == "backend-source-completed" && DetailString(e, "source") == "giveeClub", "silent baseline source complete", child);
            WaitTrace(root, token, e => Stage(e) == "frontend-history-committed" && DetailInt(e, "count") == 0, "empty baseline committed", child);
            // No DOM/JS reads. The emitted trace is the only readiness signal.
            Win.ShowWindow(window, 4); // SW_SHOWNOACTIVATE
            var work = Win.WorkArea();
            var width = Math.Min(phase == "minimized-narrow" ? 760 : 960, work.Right - work.Left - 40);
            if (width < 760 || work.Bottom - work.Top < 640)
                throw new InvalidOperationException("Guest work area is too small for the 960/760px diagnostic window.");
            var bounds = new Win.Rect { Left = work.Left + 20, Top = work.Top + 20, Right = work.Left + 20 + width, Bottom = work.Top + 620 };
            Win.SetWindowPos(window, 0, bounds.Left, bounds.Top, width, 600, 0x0010); // SWP_NOACTIVATE
            Win.SetForegroundWindow(window);
            if (Win.GetForegroundWindow() != window)
            {
                var caption = new Win.Point { X = bounds.Left + width / 2, Y = bounds.Top + 16 };
                MoveMouseInput(caption.X, caption.Y);
                RequireOwned(window, pid);
                if (Win.GetAncestor(Win.WindowFromPoint(caption), 2) != window)
                    throw new InvalidOperationException("The test window caption is obscured; refusing input.");
                ClickLeft();
            }
            Wait(() => Win.GetForegroundWindow() == window ? window : 0, "baseline TEST foreground", 5_000, child);
            PumpDelay(1_000);
            Capture(directory, "01-baseline", Observe);
            var originalRect = Win.Bounds(window);
            if (minimizedPhase)
            {
                Win.ShowWindow(window, 6); // SW_MINIMIZE, only our exact child HWND
                Wait(() => Win.IsIconic(window) ? window : 0, "owned window minimized", 5_000, child);
            }
            else
            {
                // A runner-owned neutral window covers the app. No Notepad or
                // pre-existing user process is opened, modified or closed.
                cover = Win.CreateWindowEx(0, "STATIC", "Scout preview diagnostic neutral cover", 0x10CF0000,
                    work.Left, work.Top, work.Right - work.Left, work.Bottom - work.Top, 0, 0, 0, 0);
                if (cover == 0) throw new InvalidOperationException("Could not create the runner-owned neutral cover.");
                if (!Win.SetWindowPos(cover, 0, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010)) // top, no move/size/activation
                    throw new InvalidOperationException("Could not raise the runner-owned neutral cover.");
                Win.SetForegroundWindow(cover);
                if (Win.GetForegroundWindow() != cover)
                {
                    // Explorer may deny programmatic activation. Click only a verified point on our cover.
                    var caption = new Win.Point { X = (work.Left + work.Right) / 2, Y = work.Top + 16 };
                    MoveTo(caption.X, caption.Y);
                    if (Win.WindowFromPoint(caption) != cover)
                        throw new InvalidOperationException("The cover caption is obscured; refusing input.");
                    ClickLeft();
                }
                Wait(() => Win.GetForegroundWindow() == cover ? cover : 0, "neutral cover foreground", 5_000, child);
            }
            MoveOutside(originalRect);
            PumpDelay(1_000);
            Observe("background-established", new { minimized = Win.IsIconic(window), foreground = Win.GetForegroundWindow().ToInt64(), bounds = originalRect });
            Capture(directory, "02-background-before-new", Observe);
            var lineOffset = ReadTrace(root, token).Count;
            AtomicJson(root, "scenario.json", "newGiveaway");
            Observe("trigger-written", new { phase });
            AtomicJson(root, "preview-check.json", new { token, phase });
            // Read only the file, never send input or invoke JS while hidden.
            WaitTrace(root, token, e => Stage(e) == "backend-source-completed" && DetailString(e, "source") == "giveeClub" && DetailInt(e, "newItems") > 0,
                "new fixture saved by backend while backgrounded", child, lineOffset);
            if (minimizedPhase)
            {
                Wait(() => ReadTrace(root, token).Skip(lineOffset).Any(e => Stage(e) is "taskbar-preview-published" or "taskbar-preview-error")
                    ? new nint(1) : 0, "production taskbar snapshot while minimized", 8_000, child);
                if (!ReadTrace(root, token).Skip(lineOffset).Any(e => Stage(e) == "taskbar-preview-published"))
                    throw new InvalidOperationException("The production capture failed; see the taskbar-preview-error trace.");
                if (!Win.IsIconic(window)) throw new InvalidOperationException("The tested window was restored during production capture.");
            }
            PumpDelay(2_000);
            Capture(directory, "03-background-after-new", Observe);
            Observe("background-trace-observed", new { traceLines = ReadTrace(root, token).Count, minimized = Win.IsIconic(window) });

            var taskbarButton = FindTaskbarButton(automation, window, pid, executable, Observe, out var taskbarPid);
            var buttonRect = taskbarButton.BoundingRectangle;
            var reachedTaskbar = false;
            for (var attempt = 1; attempt <= (minimizedPhase ? 3 : 1); attempt++)
            {
                if (attempt > 1)
                {
                    taskbarButton = FindTaskbarButton(automation, window, pid, executable, Observe, out taskbarPid);
                    buttonRect = taskbarButton.BoundingRectangle;
                }
                if (buttonRect.IsEmpty) throw new InvalidOperationException("The exact TEST taskbar button has empty bounds.");
                Observe("taskbar-button-found", new { name = taskbarButton.Properties.Name.ValueOrDefault, bounds = buttonRect, taskbarPid, attempt });
                reachedTaskbar = HoverTaskbarButton(buttonRect, Observe);
                if (!minimizedPhase) break;
                if (!reachedTaskbar)
                {
                    MoveOutside(originalRect);
                    PumpDelay(750);
                    continue;
                }
                try
                {
                    Wait(() => ReadTrace(root, token).Skip(lineOffset).Any(e => Stage(e) == "taskbar-preview-thumbnail-served")
                        ? new nint(1) : 0, "Explorer request for the custom thumbnail", 7_000, child);
                    break;
                }
                catch (TimeoutException error)
                {
                    Observe("thumbnail-request-not-observed", new { error = error.Message, attempt });
                }
            }
            PumpDelay(minimizedPhase ? 500 : 1_500);
            Capture(directory, "04-taskbar-hover", Observe);
            nint thumbnail = 0;
            var peekCandidate = false;
            try
            {
                if (reachedTaskbar)
                {
                    thumbnail = BoundThumbnail(automation, taskbarPid, buttonRect, window, pid, child, Observe);
                    peekCandidate = CapturePeek(thumbnail, window, originalRect, directory, Observe);
                }
            }
            catch (TimeoutException error)
            {
                Observe("thumbnail-popup-not-bound", new { error = error.Message });
                if (minimizedPhase && ReadTrace(root, token).Skip(lineOffset).Any(e => Stage(e) == "taskbar-preview-thumbnail-served"))
                {
                    // Explorer requested the verified test thumbnail. Probe its screen position by hover only.
                    // A different popup HWND class must never make us click an unbound element.
                    peekCandidate = CapturePeekAt(buttonRect.Left + buttonRect.Width / 2, buttonRect.Top - buttonRect.Height * 2,
                        window, originalRect, directory, Observe);
                }
            }
            var hoverTrace = ReadTrace(root, token).Skip(lineOffset).ToArray();
            MoveOutside(originalRect);
            PumpDelay(750);
            CompareSurfaces(window, child, root, token, phase, directory, originalRect, work, Observe);
            var foregroundBeforeRestore = Win.GetForegroundWindow();
            RequireOwned(window, pid);
            Win.ShowWindow(window, 4); // restore/show WITHOUT activation
            Win.SetWindowPos(window, 0, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010); // top, no move/size/activation
            Wait(() => !Win.IsIconic(window) ? window : 0, "passive restore", 5_000, child);
            if (minimizedPhase)
                Wait(() => ReadTrace(root, token).Skip(lineOffset).Any(e => Stage(e) == "taskbar-preview-system-restored")
                    ? new nint(1) : 0, "successful DWM return to the system preview", 3_000, child);
            PumpDelay(1_000);
            Capture(directory, "06-restored-without-activation", Observe);
            Observe("passive-restore-observed", new
            {
                foregroundBefore = foregroundBeforeRestore.ToInt64(), foregroundAfter = Win.GetForegroundWindow().ToInt64(),
                activationUnchanged = foregroundBeforeRestore == Win.GetForegroundWindow(),
            });
            if (thumbnail != 0)
            {
                // Re-find after popup dismissal; never click using stale UIA coordinates.
                taskbarButton = FindTaskbarButton(automation, window, pid, executable, Observe, out taskbarPid);
                buttonRect = taskbarButton.BoundingRectangle;
                if (!HoverTaskbarButton(buttonRect, Observe))
                    throw new InvalidOperationException("Another window obscures the taskbar; refusing input.");
                thumbnail = BoundThumbnail(automation, taskbarPid, buttonRect, window, pid, child, Observe);
                var thumbRect = Win.Bounds(thumbnail);
                var clickPoint = new Win.Point { X = (thumbRect.Left + thumbRect.Right) / 2, Y = thumbRect.Top + (thumbRect.Bottom - thumbRect.Top) * 2 / 3 };
                MoveTo(clickPoint.X, clickPoint.Y);
                RequireUniqueOwnedTestWindow(window, pid);
                if (Thumbnail(automation, taskbarPid, buttonRect) != thumbnail || Win.GetAncestor(Win.WindowFromPoint(clickPoint), 2) != thumbnail)
                    throw new InvalidOperationException("The bound TEST thumbnail changed before click; refusing input.");
                ClickLeft();
                Wait(() => Win.GetForegroundWindow() == window && !Win.IsIconic(window) ? window : 0, "TEST foreground after real taskbar click", 7_000, child);
                PumpDelay(1_500);
                Capture(directory, "07-after-taskbar-click", Observe);
                Observe("taskbar-click-restored-test-window");
            }
            var finalTrace = ReadTrace(root, token);
            var phaseTrace = finalTrace.Skip(lineOffset).ToArray();
            var fixtureRowId = phaseTrace
                .Where(e => Stage(e) == "frontend-history-committed" && DetailString(e, "firstTitle") == FixtureTitle)
                .Select(e => DetailString(e, "firstId"))
                .FirstOrDefault(id => !string.IsNullOrEmpty(id));
            var fixtureDomCommitted = fixtureRowId is not null && phaseTrace.Any(e =>
                Stage(e) == "frontend-dom-committed" && DetailString(e, "domFirstId") == fixtureRowId &&
                DetailString(e, "domFirstText")?.StartsWith(FixtureTitle, StringComparison.Ordinal) == true);
            var captureCount = phaseTrace.Count(e => Stage(e) == "taskbar-preview-capture-started");
            var publishCount = phaseTrace.Count(e => Stage(e) == "taskbar-preview-published");
            var thumbnailCount = hoverTrace.Count(e => Stage(e) == "taskbar-preview-thumbnail-served");
            var peekCount = hoverTrace.Count(e => Stage(e) == "taskbar-preview-peek-served");
            Observe("final-trace-summary", new
            {
                frontendFixtureHistoryCommitted = fixtureRowId is not null,
                frontendFixtureDomCommitted = fixtureDomCommitted,
                fixtureRowId,
                traceLines = finalTrace.Count,
                captureCount, publishCount, thumbnailCount, peekCount,
            });
            if (minimizedPhase && (captureCount != 1 || publishCount != 1))
                throw new InvalidOperationException("One new giveaway must produce exactly one production taskbar capture while minimized.");
            if (!minimizedPhase && captureCount != 0)
                throw new InvalidOperationException("Production taskbar capture must stay idle while the window is only covered.");
            if (minimizedPhase && !reachedTaskbar)
                throw new InvalidOperationException("A guest window obscured the taskbar during all hover attempts; see 04-taskbar-hover.png.");
            if (minimizedPhase && thumbnailCount == 0)
                throw new InvalidOperationException("Explorer did not request a custom thumbnail successfully; inspect the taskbar image and trace.");
            if (minimizedPhase && (!peekCandidate || peekCount == 0))
                throw new InvalidOperationException("The custom taskbar thumbnail was served, but Windows did not confirm full-size Peek. Inspect the visual evidence.");
            if (fixtureRowId is null) throw new InvalidOperationException("The new fixture was not observed in committed frontend history data, including after foreground restore.");
            if (!fixtureDomCommitted) throw new InvalidOperationException("The new fixture row was not observed in the DOM, including after foreground restore.");
            result.Status = "completed";
        }
        catch (Exception error)
        {
            result.Error = error.ToString();
            Observe("phase-incomplete", new { error = error.Message });
            try { Capture(directory, "99-incomplete", Observe); } catch (Exception captureError) { Observe("capture-failed", new { error = captureError.Message }); }
        }
        finally
        {
            if (cover != 0) Win.DestroyWindow(cover);
            var childStopped = !childStarted;
            if (child is not null)
            {
                try
                {
                    if (childStarted && !child.HasExited)
                    {
                        if (window != 0 && IsOwned(window, child.Id)) Win.PostMessage(window, 0x0010, 0, 0);
                        if (!child.WaitForExit(5_000)) { child.Kill(); child.WaitForExit(5_000); }
                    }
                    childStopped = !childStarted || child.HasExited;
                    if (childStarted) Observe("owned-child-stopped", new { pid = child.Id, exited = childStopped });
                    if (!childStopped) result.Status = "incomplete";
                }
                catch (Exception cleanupError) { Observe("child-cleanup-failed", new { error = cleanupError.Message }); result.Status = "incomplete"; }
                child.Dispose();
            }
            lock (logLock) File.WriteAllText(Path.Combine(directory, "process.log"), processLog.ToString());
            try
            {
                PreserveProfile(root, Path.Combine(directory, "profile"), childStopped);
                if (!childStopped)
                {
                    result.RetainedTemporaryProfile = root;
                    Observe("profile-retained-for-running-child", new { root });
                }
            }
            catch (Exception cleanupError)
            {
                result.RetainedTemporaryProfile = root; result.Status = "incomplete";
                Observe("profile-cleanup-failed", new { error = cleanupError.Message, root });
            }
            WriteJson(Path.Combine(directory, "observation.json"), result);
        }
        return result;
    }

    private static bool CapturePeek(nint thumbnail, nint window, Win.Rect originalRect, string directory,
        Action<string, object?> observe)
    {
        var bounds = Win.Bounds(thumbnail);
        observe("thumbnail-observed", new { handle = thumbnail.ToInt64(), bounds });
        var x = (bounds.Left + bounds.Right) / 2;
        var y = bounds.Top + Math.Max(35, (bounds.Bottom - bounds.Top) * 2 / 3);
        if (y >= bounds.Bottom - 4) y = (bounds.Top + bounds.Bottom) / 2;
        return CapturePeekAt(x, y, window, originalRect, directory, observe);
    }

    private static bool CapturePeekAt(int x, int y, nint window, Win.Rect originalRect, string directory, Action<string, object?> observe)
    {
        using var before = DesktopBitmap();
        MoveMouseInput(x, y);
        observe("thumbnail-hover-started", new { x, y });
        PumpDelay(3_000);
        using var after = DesktopBitmap();
        var changed = ChangedPixels(before, after, originalRect);
        var candidate = changed > 1500;
        Capture(directory, "05-peek-candidate", observe);
        observe("peek-evidence", new
        {
            state = candidate ? "visual-change-candidate-requires-review" : "peek-not-confirmed",
            changedSamplesInWindowInterior = changed,
            minimized = Win.IsIconic(window), foreground = Win.GetForegroundWindow().ToInt64(),
        });
        return candidate;
    }

    private static void CompareSurfaces(nint window, Process child, string root, string token, string phase,
        string directory, Win.Rect source, Win.Rect work, Action<string, object?> observe)
    {
        RequireOwned(window, child.Id);
        var minimized = Win.IsIconic(window);
        var foreground = Win.GetForegroundWindow();
        var width = Math.Min(480, (work.Right - work.Left) / 2);
        var height = (source.Bottom - source.Top) * width / (source.Right - source.Left);
        var x = work.Right - width - 20;
        var y = work.Top + 30;
        var mirror = Win.CreateWindowEx(0x08000088, "STATIC", "Scout DWM diagnostic surface", 0x80000000,
            x, y, width, height, 0, 0, 0, 0);
        nint thumbnail = 0;
        try
        {
            if (mirror != 0 && Win.DwmRegisterThumbnail(mirror, window, out thumbnail) == 0)
            {
                var properties = new Win.ThumbnailProperties
                {
                    Flags = 0x1 | 0x4 | 0x8, // destination rectangle, opacity, visibility
                    Destination = new Win.Rect { Right = width, Bottom = height },
                    Opacity = 255,
                    Visible = true,
                };
                Marshal.ThrowExceptionForHR(Win.DwmUpdateThumbnailProperties(thumbnail, in properties));
                if (!Win.SetWindowPos(mirror, new nint(-1), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010 | 0x0040))
                    throw new InvalidOperationException("Could not show the DWM diagnostic surface without activation.");
                PumpDelay(500);
                Capture(directory, "05a-dwm-before-webview-capture", observe);
            }
            else
            {
                observe("dwm-mirror-unavailable", null);
            }

            // Both desktop samples precede the active WebView2 request, which may cause a render.
            AtomicJson(root, "preview-capture.json", new { token, phase });
            observe("webview-capture-triggered", new { minimized });
            try
            {
                Wait(() => ReadTrace(root, token).Any(e => Stage(e) is "webview-capture-completed" or "webview-capture-error")
                    ? new nint(1) : 0, "WebView2 capture callback", 5_000, child);
                PumpDelay(300);
            }
            catch (TimeoutException)
            {
                observe("webview-capture-timeout-before-restore", new { minimized = Win.IsIconic(window) });
            }
            if (thumbnail != 0) Capture(directory, "05b-dwm-after-webview-capture", observe);
            observe("surface-probe-window-state", new
            {
                minimizedBefore = minimized, minimizedAfter = Win.IsIconic(window),
                foregroundUnchanged = foreground == Win.GetForegroundWindow(),
            });
        }
        finally
        {
            if (thumbnail != 0) Win.DwmUnregisterThumbnail(thumbnail);
            if (mirror != 0) Win.DestroyWindow(mirror);
        }
    }

    private static AutomationElement FindTaskbarButton(UIA3Automation automation, nint ownedWindow, int ownedPid, string executable,
        Action<string, object?> observe, out uint taskbarPid)
    {
        RequireUniqueOwnedTestWindow(ownedWindow, ownedPid);
        var taskbar = Win.FindWindow("Shell_TrayWnd", null);
        if (taskbar == 0 || !Win.IsWindowVisible(taskbar)) throw new InvalidOperationException("The guest taskbar is unavailable.");
        Win.GetWindowThreadProcessId(taskbar, out taskbarPid);
        const string product = "Giveaway Scout E2E";
        const string appId = "com.giveawayscout.desktop.e2e.dev";
        // Explorer can use the full portable EXE path instead of the configured AppUserModelID.
        var portableAppId = "Appid: " + executable;
        bool IsTestAppId(string id) => id.Contains(appId, StringComparison.Ordinal) ||
            id.Equals(portableAppId, StringComparison.OrdinalIgnoreCase);
        // Windows 11 commonly names a grouped taskbar button after the product
        // and adds a localized running-window count. This is still a dedicated
        // TEST identity; a normal Giveaway Scout button is never a fallback.
        var relevant = automation.FromHandle(taskbar).FindAllDescendants()
            .Select(e => (Element: e, Name: e.Properties.Name.ValueOrDefault ?? "",
                AutomationId: e.Properties.AutomationId.ValueOrDefault ?? ""))
            .Where(e => e.Name.Contains("Giveaway Scout", StringComparison.Ordinal) ||
                IsTestAppId(e.AutomationId))
            .Select(e => new { e.Element, e.Name, e.AutomationId, Bounds = e.Element.Properties.BoundingRectangle.ValueOrDefault })
            .ToArray();
        observe("taskbar-test-candidates", relevant.Select(e => new
        {
            name = e.Name, automationId = e.AutomationId,
            controlType = e.Element.Properties.ControlType.ValueOrDefault.ToString(), bounds = e.Bounds,
        }).ToArray());
        var matches = relevant.Where(e => !e.Bounds.IsEmpty && SingleWindowGroupName(e.Name) &&
            (TaskbarName(e.Name, Title) || TaskbarName(e.Name, product) ||
                IsTestAppId(e.AutomationId))).ToArray();
        // UIA may repeat the same button through multiple providers.
        var unique = matches.GroupBy(e => e.Bounds).Select(group => group.First().Element).ToArray();
        if (unique.Length != 1)
            throw new InvalidOperationException($"Expected one taskbar control with a dedicated TEST title/product/AppID, found {unique.Length}; no unrelated or ambiguous group fallback is allowed.");
        return unique[0];
    }

    private static bool TaskbarName(string name, string identity)
        => name == identity || name.StartsWith(identity + ", ", StringComparison.Ordinal);

    private static bool SingleWindowGroupName(string name)
    {
        var separator = name.IndexOfAny([',', '—', '–']);
        if (separator < 0) return true;
        var digits = new string(name[(separator + 1)..].TrimStart().TakeWhile(char.IsDigit).ToArray());
        return digits.Length == 0 || int.TryParse(digits, out var count) && count == 1;
    }

    private static void RequireUniqueOwnedTestWindow(nint window, int pid)
    {
        RequireOwned(window, pid);
        var matches = new List<nint>();
        Win.EnumWindows((candidate, _) => { if (Win.Text(candidate) == Title) matches.Add(candidate); return true; }, 0);
        if (matches.Count != 1 || matches[0] != window)
            throw new InvalidOperationException("The exact TEST title is not unique to the owned child; refusing taskbar input.");
    }

    private static nint BoundThumbnail(UIA3Automation automation, uint taskbarPid, Rectangle buttonBounds, nint ownedWindow, int ownedPid,
        Process child, Action<string, object?> observe)
    {
        RequireUniqueOwnedTestWindow(ownedWindow, ownedPid);
        var candidates = new Dictionary<nint, object>();
        try
        {
            var thumbnail = Wait(() => Thumbnail(automation, taskbarPid, buttonBounds, candidates), "Windows taskbar thumbnail popup for the exact TEST title", 3_000, child);
            RequireUniqueOwnedTestWindow(ownedWindow, ownedPid);
            return thumbnail;
        }
        finally { observe("thumbnail-popup-candidates", candidates.Values.ToArray()); }
    }

    private static nint Thumbnail(UIA3Automation automation, uint taskbarPid, Rectangle buttonBounds, Dictionary<nint, object>? candidates = null)
    {
        var handles = new List<nint>();
        var center = buttonBounds.Left + buttonBounds.Width / 2;
        var buttonExtent = Math.Max(buttonBounds.Width, buttonBounds.Height);
        Win.EnumWindows((handle, _) =>
        {
            Win.GetWindowThreadProcessId(handle, out var pid);
            if (pid == taskbarPid && Win.IsWindowVisible(handle) && Win.GetWindowRect(handle, out var bounds) &&
                bounds.Left <= center && bounds.Right > center && bounds.Top < buttonBounds.Top &&
                bounds.Bottom >= buttonBounds.Top - buttonExtent && bounds.Bottom <= buttonBounds.Bottom &&
                bounds.Right - bounds.Left >= buttonBounds.Width && bounds.Right - bounds.Left <= 12 * buttonExtent &&
                bounds.Bottom - bounds.Top >= buttonBounds.Height && bounds.Bottom - bounds.Top <= 12 * buttonExtent)
                handles.Add(handle);
            return true;
        }, 0);

        // Current Explorer versions can display this popup under a different HWND class.
        // Query only nearby Explorer windows and require the exact TEST title before using one.
        var matches = new List<nint>();
        foreach (var handle in handles)
        {
            var element = automation.FromHandle(handle);
            var title = element.Properties.Name.ValueOrDefault;
            var matchingTitle = title == Title || element.FindAllDescendants(cf => cf.ByName(Title)).Length > 0;
            if (candidates is not null)
                candidates[handle] = new { handle = handle.ToInt64(), className = Win.ClassName(handle), bounds = Win.Bounds(handle), title, matchingTitle };
            if (matchingTitle) matches.Add(handle);
        }
        if (matches.Count > 1) throw new InvalidOperationException("Ambiguous Explorer taskbar thumbnail popup for the exact TEST title.");
        return matches.SingleOrDefault();
    }

    private static nint OwnedWindow(int pid)
    {
        var found = new List<nint>();
        Win.EnumWindows((handle, _) => { if (IsOwned(handle, pid) && Win.Text(handle) == Title) found.Add(handle); return true; }, 0);
        if (found.Count > 1) throw new InvalidOperationException("Ambiguous TEST HWND for the owned child.");
        return found.SingleOrDefault();
    }

    private static bool IsOwned(nint handle, int pid)
        => handle != 0 && Win.GetWindowThreadProcessId(handle, out var owner) != 0 && owner == (uint)pid && Win.Text(handle) == Title;
    private static void RequireOwned(nint handle, int pid)
    { if (!IsOwned(handle, pid)) throw new InvalidOperationException("TEST HWND ownership changed; refusing window actions."); }

    private static nint Wait(Func<nint> action, string label, int timeoutMs, Process child)
    {
        var timer = Stopwatch.StartNew();
        while (timer.ElapsedMilliseconds < timeoutMs)
        {
            if (child.HasExited) throw new InvalidOperationException($"Owned child exited while waiting for {label} (code {child.ExitCode}).");
            var value = action(); if (value != 0) return value;
            PumpDelay(100);
        }
        throw new TimeoutException("Timed out: " + label);
    }

    private static void WaitTrace(string root, string token, Func<JsonElement, bool> predicate, string label, Process child, int offset = 0)
    {
        Wait(() => ReadTrace(root, token).Skip(offset).Any(predicate) ? new nint(1) : 0, label, 45_000, child);
    }

    private static List<JsonElement> ReadTrace(string root, string token)
    {
        var file = Path.Combine(root, "events.jsonl");
        if (!File.Exists(file)) return [];
        using var stream = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        using var reader = new StreamReader(stream);
        var result = new List<JsonElement>();
        while (reader.ReadLine() is { } line)
        {
            try
            {
                using var value = JsonDocument.Parse(line);
                var entry = value.RootElement;
                if (entry.TryGetProperty("kind", out var kind) && kind.GetString() == "previewDiagnostic" && entry.GetProperty("token").GetString() == token)
                    result.Add(entry.Clone());
            }
            catch (JsonException) { /* Writer may currently be appending the final line. */ }
        }
        return result;
    }
    private static string Stage(JsonElement value) => value.GetProperty("stage").GetString() ?? "";
    private static string? DetailString(JsonElement value, string name)
        => value.TryGetProperty("details", out var details) && details.TryGetProperty(name, out var property) && property.ValueKind == JsonValueKind.String ? property.GetString() : null;
    private static long DetailInt(JsonElement value, string name)
        => value.TryGetProperty("details", out var details) && details.TryGetProperty(name, out var property) && property.TryGetInt64(out var number) ? number : -1;

    private static void AtomicJson(string root, string name, object value)
    {
        var pending = Path.Combine(root, name + ".next");
        File.WriteAllText(pending, JsonSerializer.Serialize(value));
        File.Move(pending, Path.Combine(root, name), true);
    }
    private static void WriteJson(string path, object value) => File.WriteAllText(path, JsonSerializer.Serialize(value, JsonOptions) + "\n");
    private static string Sha256(string path) { using var stream = File.OpenRead(path); return Convert.ToHexStringLower(SHA256.HashData(stream)); }
    private static int FreePort() { var listener = new TcpListener(IPAddress.Loopback, 0); listener.Start(); var port = ((IPEndPoint)listener.LocalEndpoint).Port; listener.Stop(); return port; }

    private static string VerifiedArtifact(string argument)
    {
        var path = Path.GetFullPath(argument);
        RejectLinks(path); RejectLinks(path + ".json");
        using var marker = JsonDocument.Parse(File.ReadAllText(path + ".json"));
        if (marker.RootElement.GetProperty("kind").GetString() != "isolated-ui-tests-v1" ||
            !string.Equals(marker.RootElement.GetProperty("sha256").GetString(), Sha256(path), StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("The isolated test executable marker or SHA256 is invalid.");
        return path;
    }

    private static string PrepareOutput(string argument)
    {
        if (!Path.IsPathFullyQualified(argument)) throw new InvalidOperationException("Diagnostic output must be an absolute guest path.");
        var path = Path.TrimEndingDirectorySeparator(Path.GetFullPath(argument));
        RejectLinks(path);
        if (Directory.Exists(path) && Directory.EnumerateFileSystemEntries(path).Any())
            throw new InvalidOperationException("Diagnostic output must be new or empty; previous evidence is never overwritten.");
        Directory.CreateDirectory(path);
        File.WriteAllText(Path.Combine(path, ".giveaway-scout-preview-diagnostic"), "Giveaway Scout preview diagnostic v1\n");
        return path;
    }

    private static void RejectLinks(string path)
    {
        for (var current = Path.GetFullPath(path); !string.IsNullOrEmpty(current); current = Path.GetDirectoryName(current))
            if ((File.Exists(current) || Directory.Exists(current)) && (File.GetAttributes(current) & FileAttributes.ReparsePoint) != 0)
                throw new InvalidOperationException("Diagnostic paths must not traverse links or junctions.");
    }

    private static void PreserveProfile(string root, string destination, bool remove)
    {
        root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(root));
        var temp = Path.TrimEndingDirectorySeparator(Path.GetFullPath(Path.GetTempPath()));
        const string prefix = "giveaway-scout-e2e-";
        if (!string.Equals(Path.GetDirectoryName(root), temp, StringComparison.OrdinalIgnoreCase) ||
            !Path.GetFileName(root).StartsWith(prefix, StringComparison.Ordinal) || !Guid.TryParse(Path.GetFileName(root)[prefix.Length..], out _) ||
            File.ReadAllText(Path.Combine(root, ".giveaway-scout-ui-test")) != ProfileMarker)
            throw new InvalidOperationException("Refusing cleanup of an unowned profile.");
        RejectLinks(root);
        var entries = SafeEntries(root).ToArray();
        Directory.CreateDirectory(destination);
        foreach (var entry in entries)
        {
            var relative = Path.GetRelativePath(root, entry);
            if (relative == "webview" || relative.StartsWith("webview" + Path.DirectorySeparatorChar, StringComparison.Ordinal)) continue;
            var target = Path.Combine(destination, relative);
            if (Directory.Exists(entry)) Directory.CreateDirectory(target);
            else { Directory.CreateDirectory(Path.GetDirectoryName(target)!); File.Copy(entry, target); }
        }
        if (remove) Directory.Delete(root, true); // All descendants were checked before recursion.
    }

    private static IEnumerable<string> SafeEntries(string root)
    {
        foreach (var entry in Directory.EnumerateFileSystemEntries(root))
        {
            if ((File.GetAttributes(entry) & FileAttributes.ReparsePoint) != 0) throw new InvalidOperationException("Profile contains a link; keeping temporary profile for inspection.");
            yield return entry;
            if (Directory.Exists(entry)) foreach (var descendant in SafeEntries(entry)) yield return descendant;
        }
    }

    private static void AssertHyperVDesktop()
    {
        using var bios = Registry.LocalMachine.OpenSubKey(@"HARDWARE\DESCRIPTION\System\BIOS");
        if (!string.Equals(bios?.GetValue("SystemManufacturer") as string, "Microsoft Corporation", StringComparison.Ordinal) ||
            !string.Equals(bios?.GetValue("SystemProductName") as string, "Virtual Machine", StringComparison.Ordinal))
            throw new InvalidOperationException("Taskbar diagnostics may only run inside the Hyper-V guest; host desktop actions are forbidden.");
        var session = Process.GetCurrentProcess().SessionId;
        if (!Environment.UserInteractive || session == 0 || !Win.ActiveSession(session) || !Win.UnlockedDesktop())
            throw new InvalidOperationException("Reconnect and unlock the active guest desktop before running taskbar diagnostics.");
    }

    private static object ReadPeekSettings()
    {
        using var dwm = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\DWM");
        using var advanced = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
        using var policies = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer");
        return new { enableAeroPeek = dwm?.GetValue("EnableAeroPeek"), disablePreviewDesktop = advanced?.GetValue("DisablePreviewDesktop"), disableTaskbarThumbnail = policies?.GetValue("TaskbarNoThumbnail"), note = "Read only; absent values use Windows defaults. Pixel evidence still needs visual review." };
    }

    private static void MoveTo(int x, int y) { if (!Win.SetCursorPos(x, y)) throw new InvalidOperationException("Guest cursor input is unavailable."); PumpDelay(150); }
    private static bool HoverTaskbarButton(Rectangle bounds, Action<string, object?> observe)
    {
        var x = bounds.Left + bounds.Width / 2;
        var y = bounds.Top + bounds.Height / 2;
        // Cross the verified button's boundary via input events and leave the cursor inside it.
        MoveMouseInput(x, bounds.Top - bounds.Height * 2);
        MoveMouseInput(x - Math.Min(4, bounds.Width / 4), y);
        MoveMouseInput(x, y);
        if (!Win.GetCursorPos(out var cursor) || !bounds.Contains(cursor.X, cursor.Y))
            throw new InvalidOperationException("Guest cursor did not reach the bound taskbar button.");
        var hit = Win.WindowFromPoint(cursor);
        var taskbar = Win.FindWindow("Shell_TrayWnd", null);
        var reached = taskbar != 0 && Win.GetAncestor(hit, 2) == taskbar;
        observe("taskbar-hover-position", new { cursor.X, cursor.Y, windowClass = Win.ClassName(hit), reached });
        return reached;
    }
    private static void MoveMouseInput(int x, int y)
    {
        var left = Win.GetSystemMetrics(76);
        var top = Win.GetSystemMetrics(77);
        var width = Win.GetSystemMetrics(78);
        var height = Win.GetSystemMetrics(79);
        if (x < left || x >= left + width || y < top || y >= top + height)
            throw new InvalidOperationException("The requested hover point is outside the guest screen.");
        var normalizedX = (uint)((x - left) * 65536L / width + 65536L / width / 2);
        var normalizedY = (uint)((y - top) * 65536L / height + 65536L / height / 2);
        Win.MouseEvent(0x8000 | 0x4000 | 0x0001, normalizedX, normalizedY, 0, UIntPtr.Zero);
        PumpDelay(150);
    }
    private static void ClickLeft()
    {
        Win.MouseEvent(0x0002, 0, 0, 0, UIntPtr.Zero);
        Win.MouseEvent(0x0004, 0, 0, 0, UIntPtr.Zero);
    }
    private static void MoveOutside(Win.Rect bounds) => MoveTo(Win.GetSystemMetrics(76) + 4, Win.GetSystemMetrics(77) + 4);
    private static void PumpDelay(int milliseconds)
    {
        var timer = Stopwatch.StartNew();
        while (timer.ElapsedMilliseconds < milliseconds)
        {
            while (Win.PeekMessage(out var message, 0, 0, 0, 1)) { Win.TranslateMessage(ref message); Win.DispatchMessage(ref message); }
            Thread.Sleep(25);
        }
    }

    private static Bitmap DesktopBitmap()
    {
        var bitmap = new Bitmap(Win.GetSystemMetrics(78), Win.GetSystemMetrics(79), PixelFormat.Format32bppArgb);
        using var graphics = Graphics.FromImage(bitmap);
        graphics.CopyFromScreen(Win.GetSystemMetrics(76), Win.GetSystemMetrics(77), 0, 0, bitmap.Size, CopyPixelOperation.SourceCopy);
        return bitmap;
    }
    private static void Capture(string directory, string name, Action<string, object?> observe)
    {
        var path = Path.Combine(directory, name + ".png");
        using var bitmap = DesktopBitmap(); bitmap.Save(path, ImageFormat.Png);
        observe("desktop-captured", new { file = Path.GetFileName(path), sha256 = Sha256(path), width = bitmap.Width, height = bitmap.Height });
    }
    private static int ChangedPixels(Bitmap before, Bitmap after, Win.Rect bounds)
    {
        // Sample the upper interior, outside the thumbnail/taskbar and border.
        // This is only a candidate detector; animation can also change pixels.
        var xOrigin = Win.GetSystemMetrics(76); var yOrigin = Win.GetSystemMetrics(77);
        var count = 0;
        for (var y = Math.Max(0, bounds.Top + 60 - yOrigin); y < Math.Min(before.Height, bounds.Top + 320 - yOrigin); y += 2)
            for (var x = Math.Max(0, bounds.Left + 40 - xOrigin); x < Math.Min(before.Width, bounds.Right - 40 - xOrigin); x += 2)
            {
                var a = before.GetPixel(x, y); var b = after.GetPixel(x, y);
                if (Math.Abs(a.R - b.R) + Math.Abs(a.G - b.G) + Math.Abs(a.B - b.B) > 60) count++;
            }
        return count;
    }

    private static class Win
    {
        [StructLayout(LayoutKind.Sequential)] internal struct Rect { public int Left, Top, Right, Bottom; }
        [StructLayout(LayoutKind.Sequential)] internal struct Point { public int X, Y; }
        [StructLayout(LayoutKind.Sequential)] internal struct ThumbnailProperties
        {
            public uint Flags;
            public Rect Destination, Source;
            public byte Opacity;
            [MarshalAs(UnmanagedType.Bool)] public bool Visible, SourceClientAreaOnly;
        }
        [DllImport("dwmapi.dll")] internal static extern int DwmRegisterThumbnail(nint destination, nint source, out nint thumbnail);
        [DllImport("dwmapi.dll")] internal static extern int DwmUpdateThumbnailProperties(nint thumbnail, in ThumbnailProperties properties);
        [DllImport("dwmapi.dll")] internal static extern int DwmUnregisterThumbnail(nint thumbnail);
        [StructLayout(LayoutKind.Sequential)] internal struct Message { public nint Hwnd; public uint Id; public nuint WParam; public nint LParam; public uint Time; public Point Point; public uint Private; }
        internal delegate bool Enumerate(nint window, nint parameter);
        [DllImport("user32.dll")] internal static extern bool SetProcessDpiAwarenessContext(nint context);
        [DllImport("user32.dll")] internal static extern bool EnumWindows(Enumerate callback, nint parameter);
        [DllImport("user32.dll")] internal static extern uint GetWindowThreadProcessId(nint window, out uint pid);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(nint window, StringBuilder text, int count);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(nint window, StringBuilder text, int count);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] internal static extern nint FindWindow(string className, string? windowName);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] internal static extern nint CreateWindowEx(uint style, string className, string title, uint windowStyle, int x, int y, int width, int height, nint parent, nint menu, nint instance, nint parameter);
        [DllImport("user32.dll")] internal static extern bool DestroyWindow(nint window);
        [DllImport("user32.dll")] internal static extern bool ShowWindow(nint window, int command);
        [DllImport("user32.dll")] internal static extern bool IsIconic(nint window);
        [DllImport("user32.dll")] internal static extern bool IsWindowVisible(nint window);
        [DllImport("user32.dll")] internal static extern nint GetForegroundWindow();
        [DllImport("user32.dll")] internal static extern bool SetForegroundWindow(nint window);
        [DllImport("user32.dll")] internal static extern bool SetWindowPos(nint window, nint after, int x, int y, int width, int height, uint flags);
        [DllImport("user32.dll")] internal static extern bool GetWindowRect(nint window, out Rect bounds);
        [DllImport("user32.dll")] internal static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll")] internal static extern bool SetCursorPos(int x, int y);
        [DllImport("user32.dll")] internal static extern bool GetCursorPos(out Point point);
        [DllImport("user32.dll")] internal static extern nint WindowFromPoint(Point point);
        [DllImport("user32.dll")] internal static extern nint GetAncestor(nint window, uint flags);
        [DllImport("user32.dll", EntryPoint = "mouse_event")] internal static extern void MouseEvent(uint flags, uint x, uint y, uint data, UIntPtr extra);
        [DllImport("user32.dll")] internal static extern bool PostMessage(nint window, uint message, nint word, nint parameter);
        [DllImport("user32.dll")] internal static extern bool PeekMessage(out Message message, nint window, uint minimum, uint maximum, uint remove);
        [DllImport("user32.dll")] internal static extern bool TranslateMessage(ref Message message);
        [DllImport("user32.dll")] internal static extern nint DispatchMessage(ref Message message);
        [DllImport("user32.dll")] private static extern bool SystemParametersInfo(uint action, uint parameter, out Rect rectangle, uint flags);
        [DllImport("user32.dll")] private static extern nint OpenInputDesktop(uint flags, bool inherit, uint access);
        [DllImport("user32.dll", EntryPoint = "GetUserObjectInformationW", CharSet = CharSet.Unicode, ExactSpelling = true)] private static extern bool GetUserObjectInformation(nint desktop, int index, StringBuilder name, uint length, out uint required);
        [DllImport("user32.dll")] private static extern bool CloseDesktop(nint desktop);
        [DllImport("wtsapi32.dll", EntryPoint = "WTSQuerySessionInformationW", ExactSpelling = true)] private static extern bool QuerySessionInformation(nint server, int session, int infoClass, out nint buffer, out uint bytes);
        [DllImport("wtsapi32.dll")] private static extern void WTSFreeMemory(nint buffer);
        internal static string Text(nint window) { var text = new StringBuilder(512); GetWindowText(window, text, text.Capacity); return text.ToString(); }
        internal static string ClassName(nint window) { var text = new StringBuilder(256); GetClassName(window, text, text.Capacity); return text.ToString(); }
        internal static Rect Bounds(nint window) { if (!GetWindowRect(window, out var value)) throw new InvalidOperationException("Window bounds unavailable."); return value; }
        internal static Rect WorkArea() { if (!SystemParametersInfo(0x30, 0, out var value, 0)) throw new InvalidOperationException("Guest work area unavailable."); return value; }
        internal static bool ActiveSession(int session)
        {
            if (!QuerySessionInformation(0, session, 8, out var buffer, out var bytes)) return false;
            try { return buffer != 0 && bytes >= 4 && Marshal.ReadInt32(buffer) == 0; } finally { WTSFreeMemory(buffer); }
        }
        internal static bool UnlockedDesktop()
        {
            var desktop = OpenInputDesktop(0, false, 1); if (desktop == 0) return false;
            try { var text = new StringBuilder(256); return GetUserObjectInformation(desktop, 2, text, 512, out _) && string.Equals(text.ToString(), "Default", StringComparison.OrdinalIgnoreCase); }
            finally { CloseDesktop(desktop); }
        }
    }
}
