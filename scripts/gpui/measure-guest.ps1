param([Parameter(Mandatory)][string]$RunDirectory)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$local=[Environment]::GetFolderPath('LocalApplicationData')
$id=Split-Path -Leaf $RunDirectory
if($env:USERNAME -ine 'TestUser' -or $id -cnotmatch '^[0-9a-f]{32}$' -or
   $RunDirectory -cne "$local\GiveawayScoutVmTests\runs\$id" -or
   (Get-CimInstance Win32_ComputerSystem).Model -ne 'Virtual Machine' -or
   ![Environment]::UserInteractive -or [Diagnostics.Process]::GetCurrentProcess().SessionId -eq 0){
    throw 'Only the interactive test VM can measure these frames'
}
if((Get-PSDrive C).Free -lt 2GB){throw 'Insufficient guest disk space'}
function Close-OwnedProcess([Diagnostics.Process]$App,[string]$Exe) {
    try{$n=$App.Id}catch{return}
    if($App.HasExited){return}
    if($App.MainModule.FileName -ine $Exe){throw 'Application path changed'}
    $null=$App.CloseMainWindow()
    if(!$App.WaitForExit(6000)){
        if($App.MainModule.FileName -ine $Exe -or $App.Id -ne $n){throw 'Unexpected child'}
        Stop-Process -InputObject $App -Force
        if(!$App.WaitForExit(6000)){throw 'Synthetic process still running'}
    }
}

$reports=Join-Path $RunDirectory 'reports\gpui'
$null=New-Item -ItemType Directory -Path $reports -Force
$bin=Join-Path $RunDirectory 'giveaway-scout.exe'
$meta=[ordered]@{
    id=$id
    hash=(Get-FileHash -LiteralPath $bin).Hash
    complete=$false
    shots=@()
    measurements=@()
}
$stage=@{sizes=@('1100x740','960x600','760x600')}
Add-Type -AssemblyName System.Drawing
Add-Type -Path "$RunDirectory\Capture.cs" -ReferencedAssemblies System.Drawing
. "$RunDirectory\screens.ps1"

function Wait-ScoutExit {
    # Windows may still enumerate the previous process after WaitForExit.
    # Allow it to disappear, but never start alongside another Scout.
    $deadline=[DateTime]::UtcNow.AddSeconds(5)
    while($running=Get-Process -Name 'giveaway-scout*' -ErrorAction SilentlyContinue){
        if([DateTime]::UtcNow -gt $deadline){throw "Another Scout is running (PID $($running.Id -join ', '))"}
        Start-Sleep -Milliseconds 100
    }
}
function Invoke-Gpui([string]$lang,[string]$mode) {
    Wait-ScoutExit
    $tag="$lang-$mode"
    $seed=if($mode -in 'check','initial'){$mode}else{'main'}
    $profile=Join-Path $RunDirectory $tag
    $null=New-Item -ItemType Directory -Path $profile
    Copy-Item -LiteralPath "$RunDirectory\$lang-$seed.db" -Destination "$profile\giveaway-scout.db"
    $app=New-Object Diagnostics.Process
    $app.StartInfo.FileName=$bin
    $app.StartInfo.WorkingDirectory=$RunDirectory
    $app.StartInfo.UseShellExecute=$false
    $app.StartInfo.Arguments='--data-dir "'+$profile+'"'
    if($mode -eq 'initial'){$app.StartInfo.Arguments+=' --first-launch'}
    $listener=$null
    try {
        if($mode -eq 'check'){
            $listener=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
            $listener.Start()
            foreach($key in 'HTTPS_PROXY','HTTP_PROXY','ALL_PROXY'){
                $app.StartInfo.EnvironmentVariables[$key]="http://127.0.0.1:$($listener.LocalEndpoint.Port)"
            }
            $app.StartInfo.EnvironmentVariables['NO_PROXY']='localhost,127.0.0.1'
        }
        $clock=[Diagnostics.Stopwatch]::StartNew()
        $null=$app.Start()
        $window=[ScoutCapture]::WaitWindow($app)
        $shown=$clock.ElapsedMilliseconds
        if($listener){Start-Sleep -Milliseconds 900}else{Start-Sleep -Milliseconds 1700}
        $app.Refresh()
        $meta.measurements+=@([ordered]@{tag=$tag;visibleMs=$shown;workingSetBytes=$app.WorkingSet64;privateBytes=$app.PrivateMemorySize64})
        Invoke-Scenes
    } finally {
        if($listener){$listener.Stop()}
        try {Close-OwnedProcess $app $bin} finally {$app.Dispose()}
    }
}
try {
    [ScoutCapture]::Begin(1100,740)
    foreach($mode in 'main','initial','check','extra','probe','tail'){
        foreach($lang in 'en','ru'){Invoke-Gpui $lang $mode}
    }
    & "$RunDirectory\perf-guest.ps1" -RunDirectory $RunDirectory
    # A resize can leave an earlier, partially black dialog under the blur.
    # The outer margin is unobstructed in every scene. Compare it with the
    # home frame at the same size, allowing for the translucent modal tint.
    $badFrames = foreach ($shot in $meta.shots) {
        $scene = $shot.file -replace '^([a-z]+-\d+x\d+)-.*$', '$1'
        $reference = [Drawing.Bitmap]::new((Join-Path $reports "$scene-home.png"))
        $image = [Drawing.Bitmap]::new((Join-Path $reports $shot.file))
        try {
            $base=$reference.GetPixel($reference.Width - 3,$reference.Height - 3)
            $margin=$image.GetPixel($image.Width - 3,$image.Height - 3)
            if ([Math]::Abs([int]$margin.B - [int]$base.B) -gt 5) { $shot.file }
        } finally { $image.Dispose(); $reference.Dispose() }
    }
    if ($badFrames) { throw "Inconsistent GPUI backdrop after resize: $($badFrames -join ', ')" }
    $meta.complete=($meta.shots.Count -eq 216)
    if(!$meta.complete){throw 'Incomplete scene gallery'}
} finally {
    [ScoutCapture]::End()
    $meta | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$reports\result.json" -Encoding UTF8
}
