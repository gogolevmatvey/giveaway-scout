# Called by measure-guest.ps1 after its interactive guest and run-directory checks.
param([string]$RunDirectory, [System.Collections.IDictionary]$Result)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($RunDirectory -cne "$env:LOCALAPPDATA\GiveawayScoutVmTests\runs\$($Result.id)" -or
    $env:USERNAME -ine 'TestUser' -or (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine') {
    throw 'Only the interactive test VM can measure the taskbar'
}
Wait-ScoutExit
$wpf = Join-Path ([Runtime.InteropServices.RuntimeEnvironment]::GetRuntimeDirectory()) 'WPF'
Add-Type -AssemblyName System.Windows.Forms, UIAutomationClient, UIAutomationTypes
Add-Type -Path "$RunDirectory\TaskbarCapture.cs" -ReferencedAssemblies @(
    'System.Drawing.dll','System.Windows.Forms.dll',"$wpf\UIAutomationClient.dll",
    "$wpf\UIAutomationTypes.dll","$wpf\WindowsBase.dll"
)

$profile = (New-Item -ItemType Directory -Path "$RunDirectory\taskbar").FullName
$report = "$RunDirectory\reports\gpui"
$exe = "$RunDirectory\giveaway-scout.exe"
$data = [ordered]@{}
$Result.taskbar = $data
$app = New-Object Diagnostics.Process
$app.StartInfo.FileName = $exe
$app.StartInfo.WorkingDirectory = $profile
$app.StartInfo.UseShellExecute = $false
$app.StartInfo.RedirectStandardError = $true
$stderr = $null
$app.StartInfo.Arguments = '--data-dir "' + $profile + '" --demo --screen taskbar-attention --lang en'
# Keep the foreground under test control, without opening another application.
$other = New-Object Windows.Forms.Form
$other.Text = 'Taskbar attention test'
$other.ShowInTaskbar = $false
$other.StartPosition = 'CenterScreen'
try {
    $null = $app.Start()
    $stderr = $app.StandardError.ReadToEndAsync()
    $window = [ScoutCapture]::WaitWindow($app)
    [ScoutCapture]::Resize($window,1100,740)
    [TaskbarCapture]::Activate($window)
    $prefix = "$report\en-1100x740-taskbar"
    $data.quiet = [TaskbarCapture]::Quiet($window,"$prefix-active.png","$profile\active")
    $other.Show()
    [TaskbarCapture]::Background($window,$other.Handle,$true)
    # Compare Explorer's response independently of Scout's actual delivery path.
    foreach ($count in 0,1) {
        $name = @('zero','one')[$count]
        try {
            $data[$name] = [TaskbarCapture]::SampleProbe($window,"$prefix-$name.png",15,$count) | ConvertFrom-Json
        } finally {
            [TaskbarCapture]::StopProbe($window)
        }
        [TaskbarCapture]::Activate($window)
        [TaskbarCapture]::Background($window,$other.Handle,$true)
    }

    foreach ($mode in 'minimized','behind') {
        $minimized = $mode -eq 'minimized'
        if (!$minimized) {
            [TaskbarCapture]::Activate($window)
            [ScoutCapture]::Resize($window,760,600)
            $prefix = "$report\en-760x600-taskbar"
            [TaskbarCapture]::Background($window,$other.Handle,$false)
        }
        $sample = [TaskbarCapture]::Sample($window,"$prefix-$mode.png",15,"$profile\$mode") | ConvertFrom-Json
        $data[$mode] = $sample
        [TaskbarCapture]::Activate($window)
        [ScoutCapture]::SaveWindowFrame($window,"$prefix-home-$mode.png")
        [TaskbarCapture]::Background($window,$other.Handle,$minimized)
        $clear = [TaskbarCapture]::Cleared($window,"$prefix-cleared-$mode.png")
        $sample | Add-Member -NotePropertyName cleared -NotePropertyValue $clear
    }
    [TaskbarCapture]::Activate($window)
} finally {
    $other.Dispose()
    try { Close-OwnedProcess $app $exe } finally { $app.Dispose() }
    if ($stderr) { $stderr.GetAwaiter().GetResult() | Set-Content -LiteralPath "$report\taskbar.log" -Encoding UTF8 }
}
$events = @(Get-Content -LiteralPath "$report\taskbar.log" | Where-Object { $_ -like 'taskbar *' })
$data.deliveries = $events.Count
if (($events -join ',') -cne ('taskbar active unread=4,taskbar minimized unread=5,taskbar minimized.again unread=6,' +
    'taskbar behind unread=7,taskbar behind.again unread=8')) { throw 'Unexpected taskbar fixture history' }
foreach ($file in Get-ChildItem -LiteralPath $report -Filter '*.png' -File) {
    $Result.shots += @([ordered]@{file=$file.Name; sha256=(Get-FileHash -LiteralPath $file.FullName).Hash})
}
if ($Result.shots.Count -ne 9 -or !$data.quiet -or !$data.minimized.stable -or !$data.behind.stable -or
    !$data.minimized.cleared -or !$data.behind.cleared) { throw 'Taskbar frames failed acceptance' }
