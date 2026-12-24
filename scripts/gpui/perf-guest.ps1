param([Parameter(Mandatory)][string]$RunDirectory)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$local = [Environment]::GetFolderPath('LocalApplicationData')
$id = Split-Path -Leaf $RunDirectory
if ($env:USERNAME -ine 'TestUser' -or $id -cnotmatch '^[0-9a-f]{32}$' -or
    $RunDirectory -cne "$local\GiveawayScoutVmTests\runs\$id" -or
    (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine' -or
    ![Environment]::UserInteractive -or [Diagnostics.Process]::GetCurrentProcess().SessionId -eq 0) {
    throw 'Only the interactive test VM can measure Scout'
}
$null = Get-Command Close-OwnedProcess -CommandType Function
$bin = "$RunDirectory\giveaway-scout-release.exe"
$seed = "$RunDirectory\en-main.db"
$output = "$RunDirectory\reports\gpui\performance.json"
if (Test-Path -LiteralPath $output) { throw 'Measurement already exists' }
foreach ($path in @($RunDirectory,$seed,$bin,"$RunDirectory\reports","$RunDirectory\reports\gpui")) {
    if ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected link' }
}

# ScoutCapture.Click includes fixed sleeps before and after the click. For
# latency, time the actual mouse events up to the first rendered Sources tab.
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Threading;
public static class ScoutSettingsTime {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr h,uint mode);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h,ref Point p);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr info);
    static bool Owns(IntPtr h,Point p) {
        return GetForegroundWindow()==h && GetAncestor(WindowFromPoint(p),2)==h;
    }
    static bool Sources(Graphics g,Bitmap b,Point p) {
        g.CopyFromScreen(p,Point.Empty,b.Size);
        int count=0;
        for(int y=0;y<b.Height;y++){
            Color c=b.GetPixel(0,y);
            if(Math.Abs(c.R-42)+Math.Abs(c.G-54)+Math.Abs(c.B-86)<12)count++;
        }
        return count>=12;
    }
    public static double Open(IntPtr h){
        var button=new Point(1006,60);
        var probe=new Point(265,90);
        if(!ClientToScreen(h,ref button)||!ClientToScreen(h,ref probe)||
           !Owns(h,button)||!SetCursorPos(button.X,button.Y))throw new Exception("Settings not visible");
        Thread.Sleep(120);
        using(var b=new Bitmap(1,54))
        using(var g=Graphics.FromImage(b)){
            if(!Owns(h,probe)||Sources(g,b,probe)||!Owns(h,button))throw new Exception("Unexpected initial frame");
            var timer=Stopwatch.StartNew();
            mouse_event(2,0,0,0,UIntPtr.Zero);
            mouse_event(4,0,0,0,UIntPtr.Zero);
            while(timer.ElapsedMilliseconds<8000){
                if(!Owns(h,probe))throw new Exception("Window lost focus");
                if(Sources(g,b,probe))return timer.Elapsed.TotalMilliseconds;
                Thread.Sleep(5);
            }
        }
        throw new TimeoutException("Settings were not detected");
    }
}
'@

function Get-IdleTree([Diagnostics.Process]$App) {
    $rows = @(Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,Name)
    $ids = [Collections.Generic.HashSet[uint32]]::new()
    $null = $ids.Add($App.Id)
    $browsers = 0
    do {
        $count = $ids.Count
        foreach ($row in $rows) {
            if ($ids.Contains($row.ParentProcessId) -and $ids.Add($row.ProcessId) -and $row.Name -ieq 'msedgewebview2.exe') {
                $browsers++
            }
        }
    } while ($count -ne $ids.Count)
    if ($App.HasExited -or !($rows.ProcessId -contains $App.Id)) { throw 'Missing release process' }
    return [ordered]@{ processCount=$ids.Count; webview2Count=$browsers }
}

$report = [ordered]@{
    schema = 1
    runId = $id
    releaseSha256 = (Get-FileHash -LiteralPath $bin -Algorithm SHA256).Hash
    fixtureSha256 = (Get-FileHash -LiteralPath $seed -Algorithm SHA256).Hash
    startedUtc = [DateTime]::UtcNow.ToString('o')
    complete = $false
    runs = @()
}
try {
    foreach ($n in 1..3) {
        Wait-ScoutExit
        $profile = "$RunDirectory\perf-release-$n"
        $null = New-Item -ItemType Directory -Path $profile
        Copy-Item -LiteralPath $seed -Destination "$profile\giveaway-scout.db"
        $app = [Diagnostics.Process]::new()
        $app.StartInfo.FileName = $bin
        $app.StartInfo.WorkingDirectory = $RunDirectory
        $app.StartInfo.UseShellExecute = $false
        $app.StartInfo.Arguments = '--data-dir "' + $profile + '"'
        try {
            $clock = [Diagnostics.Stopwatch]::StartNew()
            if (!$app.Start()) { throw 'Release did not start' }
            $window = [ScoutCapture]::WaitWindow($app)
            $visible = $clock.Elapsed.TotalMilliseconds
            [ScoutCapture]::Resize($window,1100,740)
            Start-Sleep -Seconds 3
            [ScoutCapture]::Check($window,1100,740)
            $app.Refresh()
            $sample = [ordered]@{
                index = $n
                visibleMs = $visible
                workingSetBytes = $app.WorkingSet64
                privateBytes = $app.PrivateMemorySize64
                idleTree = Get-IdleTree $app
                settingsMs = $null
            }
            $report.runs += @($sample)
            if ($sample.idleTree.webview2Count -ne 0) { throw 'WebView2 found in idle process tree' }
            [ScoutCapture]::Check($window,1100,740)
            $sample.settingsMs = [ScoutSettingsTime]::Open($window)
            [ScoutCapture]::Escape($window)
            Start-Sleep -Milliseconds 400
        } finally {
            try { Close-OwnedProcess $app $bin } finally { $app.Dispose() }
        }
    }
    $report.complete = $true
} finally {
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $output -Encoding UTF8
}
