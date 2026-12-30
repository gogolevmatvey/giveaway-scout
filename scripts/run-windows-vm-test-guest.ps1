[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RunDirectory,
    [Parameter(Mandatory)][ValidateSet('NativeUi', 'InstallerUi', 'PreviewDiagnostics', 'FanaticalProbe', 'GpuiUi', 'WebView2Diagnostics')][string]$Suite,
    [ValidateSet('auto', 'ru', 'en')][string]$Language = 'auto',
    [switch]$HistoryFocusOnly,
    [switch]$NotificationTitlesOnly,
    [switch]$DataSizesOnly,
    [switch]$DisplayPreferencesOnly,
    [switch]$LogLevelsOnly,
    [switch]$EpicProductsOnly,
    [switch]$UninstallConfirmation
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($EpicProductsOnly -and $Suite -ne 'WebView2Diagnostics') { throw '-EpicProductsOnly applies only to WebView2Diagnostics.' }
if ($HistoryFocusOnly -and $Suite -ne 'NativeUi') { throw '-HistoryFocusOnly applies only to NativeUi.' }
if ($NotificationTitlesOnly -and $Suite -ne 'NativeUi') { throw '-NotificationTitlesOnly applies only to NativeUi.' }
if ($DataSizesOnly -and $Suite -ne 'NativeUi') { throw '-DataSizesOnly applies only to NativeUi.' }
if ($DisplayPreferencesOnly -and $Suite -ne 'NativeUi') { throw '-DisplayPreferencesOnly applies only to NativeUi.' }
if ($LogLevelsOnly -and $Suite -ne 'NativeUi') { throw '-LogLevelsOnly applies only to NativeUi.' }
if (@($HistoryFocusOnly, $NotificationTitlesOnly, $DataSizesOnly, $DisplayPreferencesOnly, $LogLevelsOnly).Where({ $_.IsPresent }).Count -gt 1) {
    throw 'Select only one NativeUi scenario.'
}
if ($UninstallConfirmation -and ($Suite -ne 'InstallerUi' -or $Language -eq 'auto')) {
    throw '-UninstallConfirmation requires InstallerUi and -Language ru or en.'
}

if ($RunDirectory -notmatch '^[A-Za-z]:[\\/]') { throw 'Specify an absolute local VM run directory.' }
$RunDirectory = (Get-Item -LiteralPath $RunDirectory -ErrorAction Stop).FullName.TrimEnd('\', '/')
if (-not (Test-Path -LiteralPath $RunDirectory -PathType Container) -or $RunDirectory -match '^[A-Za-z]:$') {
    throw 'The VM run directory must be an existing directory below a drive root.'
}

$statusPath = Join-Path $RunDirectory 'run.json'
if (Test-Path -LiteralPath $statusPath) { throw 'This VM test run directory has already been used.' }
$reportDirectory = switch ($Suite) {
    'GpuiUi' { 'reports/gpui' }
    'NativeUi' { 'reports/native' }
    'InstallerUi' { 'artifacts/installer-ui' }
    'PreviewDiagnostics' { 'reports/preview' }
    'FanaticalProbe' { 'reports/fanatical' }
    'WebView2Diagnostics' { 'reports/webview2' }
}
$stdout = Join-Path $RunDirectory 'reports/stdout.log'
$stderr = Join-Path $RunDirectory 'reports/stderr.log'
$utf8 = [Text.UTF8Encoding]::new($false)
$status = [ordered]@{
    suite = $Suite
    state = 'running'
    exitCode = $null
    message = $null
    guestComputerName = $env:COMPUTERNAME
    startedAtUtc = [DateTime]::UtcNow.ToString('o')
    completedAtUtc = $null
    reportDirectory = $reportDirectory
    stdout = 'reports/stdout.log'
    stderr = 'reports/stderr.log'
    setupSha256 = $null
}

function Write-RunStatus {
    $pending = "$statusPath.$PID.tmp"
    [IO.File]::WriteAllText($pending, ($status | ConvertTo-Json), $utf8)
    if ($status.state -eq 'running') {
        [IO.File]::Move($pending, $statusPath)
        return
    }
    for ($attempt = 1; $attempt -le 5; $attempt++) {
        try {
            [IO.File]::Replace($pending, $statusPath, [NullString]::Value)
            return
        } catch [IO.IOException] {
            if ($attempt -eq 5) { throw }
            Start-Sleep -Milliseconds 50
        }
    }
}

function Assert-GuestDesktop {
    try {
        $guest = Get-CimInstance -ClassName Win32_ComputerSystem
    } catch {
        throw "Could not verify the Hyper-V guest identity. $($_.Exception.Message)"
    }
    if ($guest.Manufacturer -ne 'Microsoft Corporation' -or $guest.Model -ne 'Virtual Machine') {
        throw 'Windows UI tests must run inside the Hyper-V guest.'
    }
    if (-not [Environment]::UserInteractive -or [Diagnostics.Process]::GetCurrentProcess().SessionId -eq 0) {
        throw 'Sign in to the guest desktop and run the task in that user session.'
    }
    # This fixture never interacts with desktop input. It still requires a signed-in
    # user in the guest, but can run while that desktop is locked or disconnected.
    if ($Suite -eq 'WebView2Diagnostics') { return }

    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class GiveawayScoutGuestDesktop
{
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    private delegate bool EnumWindowsProc(IntPtr window, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool EnumWindows(EnumWindowsProc callback, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);

    public static IntPtr[] VisibleWindows()
    {
        var windows = new List<IntPtr>();
        if (!EnumWindows(delegate(IntPtr window, IntPtr context) {
            if (IsWindowVisible(window)) windows.Add(window);
            return true;
        }, IntPtr.Zero))
            throw new InvalidOperationException("Could not enumerate the guest windows.");
        return windows.ToArray();
    }

    [DllImport("user32.dll")]
    private static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);

    [DllImport("user32.dll", EntryPoint = "GetUserObjectInformationW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool GetUserObjectInformation(IntPtr desktop, int index,
        StringBuilder name, uint length, out uint required);

    [DllImport("user32.dll")]
    private static extern bool CloseDesktop(IntPtr desktop);

    [DllImport("wtsapi32.dll", EntryPoint = "WTSQuerySessionInformationW", ExactSpelling = true)]
    private static extern bool QuerySessionInformation(IntPtr server, int sessionId,
        int informationClass, out IntPtr buffer, out int bytes);

    [DllImport("wtsapi32.dll")]
    private static extern void WTSFreeMemory(IntPtr buffer);

    public static bool IsActive(int sessionId)
    {
        const int connectionState = 8;
        const int active = 0;
        IntPtr buffer;
        int bytes;
        if (!QuerySessionInformation(IntPtr.Zero, sessionId, connectionState, out buffer, out bytes))
            return false;

        try
        {
            return buffer != IntPtr.Zero && bytes >= sizeof(int) && Marshal.ReadInt32(buffer) == active;
        }
        finally
        {
            WTSFreeMemory(buffer);
        }
    }

    public static bool IsUnlocked()
    {
        const uint readObjects = 0x0001;
        const int nameIndex = 2;
        IntPtr desktop = OpenInputDesktop(0, false, readObjects);
        if (desktop == IntPtr.Zero)
            return false;

        try
        {
            var name = new StringBuilder(256);
            uint bytes = (uint)(2 * name.Capacity);
            uint required;
            return GetUserObjectInformation(desktop, nameIndex, name, bytes, out required)
                && String.Equals(name.ToString(), "Default", StringComparison.OrdinalIgnoreCase);
        }
        finally
        {
            CloseDesktop(desktop);
        }
    }
}
'@

    if (-not [GiveawayScoutGuestDesktop]::IsActive([Diagnostics.Process]::GetCurrentProcess().SessionId)) {
        throw 'The guest desktop session is disconnected. Reconnect it and start a new test run.'
    }
    if (-not [GiveawayScoutGuestDesktop]::IsUnlocked()) {
        throw 'The guest desktop is locked or unavailable. Unlock it and start a new test run.'
    }
}

function Require-BundleFile([string]$RelativePath) {
    $file = Join-Path $RunDirectory $RelativePath
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing test bundle file: $RelativePath" }
    return $file
}

function Get-RemainingBrowserProfiles([string]$TempPath) {
    # TEMP is unique to this test. Count both legacy profiles and the new managed
    # root. A slot marker left behind after deleting a folder is also a leak.
    $count = @(Get-ChildItem -LiteralPath $TempPath -Directory -Force | Where-Object {
        $_.Name -match '^giveaway-scout-(epic|fanatical)-'
    }).Count
    $root = Join-Path $TempPath 'GiveawayScout\WebView2'
    if (Test-Path -LiteralPath $root) {
        $count += @(Get-ChildItem -LiteralPath $root -Force).Count
    }
    return $count
}

function Get-BrowserSample([int]$TestId) {
    # Scope the measurement to descendants of this test. WebView2 can be used
    # by other applications in the same Windows session.
    $rows = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -Property ProcessId,ParentProcessId,WorkingSetSize,CommandLine)
    $ids = [Collections.Generic.HashSet[uint32]]::new()
    $null = $ids.Add($TestId)
    $bytes = 0L
    $disabled = $false
    do {
        $count = $ids.Count
        foreach ($row in $rows) {
            if ($ids.Contains($row.ParentProcessId) -and $ids.Add($row.ProcessId)) {
                $bytes += [long]$row.WorkingSetSize
                if ($row.ParentProcessId -eq $TestId -and $row.CommandLine -match '(?:^|\s)--disable-gpu(?:\s|$)') {
                    $disabled = $true
                }
            }
        }
    } while ($count -ne $ids.Count)
    return @{ bytes = $bytes; disableGpuObserved = $disabled }
}

function Invoke-WebView2Diagnostics([switch]$EpicProductsOnly) {
    $executable = Require-BundleFile 'webview2-test.exe'
    $output = Join-Path $RunDirectory $reportDirectory
    $env:GIVEAWAY_SCOUT_VM_PROBE = Split-Path -Leaf $RunDirectory
    $receipt = [ordered]@{
        runId = $env:GIVEAWAY_SCOUT_VM_PROBE
        testSha256 = (Get-FileHash -LiteralPath $executable).Hash
        adapters = @(Get-CimInstance Win32_VideoController -Property Name,DriverVersion | Select-Object Name, DriverVersion)
        runs = @()
    }
    if ($EpicProductsOnly) {
        $test = 'isolated_webview::tests::epic_products_vm'
        $modes = @('default')
        $reads = 2
        $marker = '\bSCOUT_EPIC_PRODUCTS_OK reads=2(?=\s|$)'
    } else {
        $test = 'isolated_webview::tests::webview2_vm_diagnostics'
        $modes = @('default', 'off')
        $reads = 50
        $marker = '\bSCOUT_WEBVIEW2_OK reads=50(?=\s|$)'
    }
    $arguments = @('--ignored', '--exact', $test, '--nocapture', '--test-threads=1')
    foreach ($mode in $modes) {
        $env:GIVEAWAY_SCOUT_VM_GPU = $mode
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = if ($mode -eq 'off') { '--disable-gpu' } else { $null }
        $path = Join-Path $output $mode
        $env:GIVEAWAY_SCOUT_VM_REPORT = (New-Item -ItemType Directory -Path $path).FullName
        $outFile = Join-Path $path 'stdout.log'
        $errFile = Join-Path $path 'stderr.log'
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $process = Start-Process -FilePath $executable -ArgumentList $arguments -WorkingDirectory $RunDirectory `
            -WindowStyle Hidden -RedirectStandardOutput $outFile -RedirectStandardError $errFile -PassThru
        $null = $process.Handle
        $peak = 0L
        $disabled = $false
        $samples = 0
        try {
            do {
                $sample = Get-BrowserSample $process.Id
                $samples++
                $peak = [Math]::Max($peak, $sample.bytes)
                $disabled = $disabled -or $sample.disableGpuObserved
            } until ($process.WaitForExit(200))
        } finally {
            $process.WaitForExit()
        }
        $watch.Stop()
        # A misspelled --exact filter also exits successfully with zero tests.
        $log = [IO.File]::ReadAllText($outFile, $utf8)
        $passed = $log -cmatch $marker -and $log -cmatch 'test result: ok\. 1 passed; 0 failed;'
        $run = [ordered]@{
            mode = $mode
            exitCode = $process.ExitCode
            reads = if ($passed -and $process.ExitCode -eq 0) { $reads } else { 0 }
            elapsedMs = $watch.ElapsedMilliseconds
            peakWebView2WorkingSetBytes = $peak
            samples = $samples
            disableGpuObserved = $disabled
            remainingProfiles = Get-RemainingBrowserProfiles $temp
            stdoutSha256 = (Get-FileHash -LiteralPath $outFile).Hash
        }
        $receipt.runs += @($run)
        [IO.File]::WriteAllText((Join-Path $output 'diagnostic.json'), ($receipt | ConvertTo-Json -Depth 6), $utf8)
        if ($run.reads -ne $reads -or $run.remainingProfiles -ne 0 -or $peak -le 0 -or $run.elapsedMs -le 0) {
            throw "WebView2 $mode verification failed. See reports/webview2/$mode and diagnostic.json."
        }
    }
}

Write-RunStatus
try {
    $temp = Join-Path $RunDirectory 'temp'
    [IO.Directory]::CreateDirectory($temp) | Out-Null
    [IO.Directory]::CreateDirectory((Split-Path -Parent $stdout)) | Out-Null
    [IO.File]::WriteAllText($stdout, '', $utf8)
    [IO.File]::WriteAllText($stderr, '', $utf8)
    $env:TEMP = $temp
    $env:TMP = $temp

    Assert-GuestDesktop
    if ($Suite -eq 'WebView2Diagnostics') {
        Invoke-WebView2Diagnostics -EpicProductsOnly:$EpicProductsOnly
        $status.exitCode = 0
        $status.state = 'succeeded'
        exit 0
    }
    if ($Suite -notin 'FanaticalProbe', 'GpuiUi') { $dotnet = Require-BundleFile 'tools/dotnet/dotnet.exe' }
    if ($Suite -eq 'GpuiUi') {
        $workDirectory = $RunDirectory
        $executable = Join-Path $PSHOME 'powershell.exe'
        $entry = Require-BundleFile 'measure-guest.ps1'
        $arguments = @('-NoProfile','-NonInteractive','-File',('"{0}"' -f $entry),'-RunDirectory',('"{0}"' -f $RunDirectory))
    } elseif ($Suite -eq 'FanaticalProbe') {
        $executable = Require-BundleFile 'fanatical_probe.exe'
        $workDirectory = $RunDirectory
        $env:GIVEAWAY_SCOUT_VM_PROBE = Split-Path -Leaf $RunDirectory
        $arguments = @('--vm-probe')
        $output = Join-Path $RunDirectory $reportDirectory
        [IO.Directory]::CreateDirectory($output) | Out-Null
        $initialWindows = [GiveawayScoutGuestDesktop]::VisibleWindows()
        $foreground = [GiveawayScoutGuestDesktop]::GetForegroundWindow()
        $samples = 0
        $focusChanged = $false
        $newVisibleWindows = 0
    } elseif ($Suite -eq 'NativeUi') {
        $entry = Require-BundleFile 'src/GiveawayScout.Desktop/scripts/run-native-ui.mjs'
        $executable = Require-BundleFile 'tools/node/node.exe'
        $workDirectory = Join-Path $RunDirectory 'src/GiveawayScout.Desktop'
        $arguments = @(('"{0}"' -f $entry), '--no-build', '--prebuilt')
        if ($HistoryFocusOnly) { $arguments += '--history-focus-only' }
        if ($NotificationTitlesOnly) { $arguments += '--notification-titles-only' }
        if ($DataSizesOnly) { $arguments += '--data-sizes-only' }
        if ($DisplayPreferencesOnly) { $arguments += '--display-preferences-only' }
        if ($LogLevelsOnly) { $arguments += '--log-levels-only' }
        $env:GIVEAWAY_SCOUT_DOTNET = $dotnet
        $env:GIVEAWAY_SCOUT_UI_REPORT = Join-Path $RunDirectory $reportDirectory
    } elseif ($Suite -eq 'PreviewDiagnostics') {
        $entry = Require-BundleFile 'tests/GiveawayScout.WindowsUi/bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll'
        $app = Require-BundleFile '.tools/ui-tests/app/giveaway-scout.exe'
        $output = Join-Path $RunDirectory $reportDirectory
        $workDirectory = $RunDirectory
        $executable = $dotnet
        $arguments = @(
            ('"{0}"' -f $entry)
            '--preview-diagnostic', ('"{0}"' -f $app), ('"{0}"' -f $output)
        )
    } else {
        $setup = Require-BundleFile 'setup.exe'
        $entry = Require-BundleFile 'tests/GiveawayScout.InstallerUi/bin/Debug/net10.0-windows/GiveawayScout.InstallerUi.dll'
        $status.setupSha256 = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant()
        $output = Join-Path $RunDirectory $reportDirectory
        $workDirectory = $RunDirectory
        $executable = $dotnet
        $arguments = @(
            ('"{0}"' -f $entry)
            '--workspace', ('"{0}"' -f $RunDirectory)
            '--output', ('"{0}"' -f $output)
            '--setup', ('"{0}"' -f $setup)
            '--language', $Language
        )
        if ($UninstallConfirmation) { $arguments += '--uninstall-confirmation' }
    }

    $process = Start-Process -FilePath $executable -ArgumentList $arguments -WorkingDirectory $workDirectory `
        -WindowStyle Hidden -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru -Wait:($Suite -ne 'FanaticalProbe')
    if ($Suite -eq 'FanaticalProbe') {
        $null = $process.Handle
        # Observe the entire desktop, including any WebView2 child processes.
        # Store only counts, never guest window handles, titles or contents.
        do {
            $samples++
            if ([GiveawayScoutGuestDesktop]::GetForegroundWindow() -ne $foreground) { $focusChanged = $true }
            $added = @([GiveawayScoutGuestDesktop]::VisibleWindows() | Where-Object { $_ -notin $initialWindows })
            $newVisibleWindows = [Math]::Max($newVisibleWindows, $added.Count)
        } until ($process.WaitForExit(50))
        $process.WaitForExit()
        if ($process.ExitCode -eq 0) {
            $receipt = [IO.File]::ReadAllText($stdout, $utf8) | ConvertFrom-Json
            if ($receipt.runId -cne $env:GIVEAWAY_SCOUT_VM_PROBE) { throw 'Incorrect probe run ID.' }
            $receipt | Add-Member -NotePropertyMembers @{
                probeSha256 = (Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash
                samples = $samples
                focusChanged = $focusChanged
                newVisibleWindows = $newVisibleWindows
                # TEMP and TMP point at this run's private directory.
                remainingProfiles = Get-RemainingBrowserProfiles $temp
            }
            [IO.File]::WriteAllText((Join-Path $output 'diagnostic.json'), ($receipt | ConvertTo-Json -Depth 12), $utf8)
        }
    }
    $status.exitCode = $process.ExitCode
    if ($status.exitCode -eq 0) {
        $status.state = 'succeeded'
    } else {
        $status.state = 'failed'
        $status.message = "Guest $Suite test exited with code $($status.exitCode). See the test logs."
    }
} catch {
    $status.state = 'failed'
    $status.exitCode = 1
    $status.message = $_.Exception.Message
    if ([IO.File]::Exists($stderr)) {
        [IO.File]::AppendAllText($stderr, $status.message + [Environment]::NewLine, $utf8)
    }
} finally {
    $status.completedAtUtc = [DateTime]::UtcNow.ToString('o')
    Write-RunStatus
}

exit $status.exitCode
