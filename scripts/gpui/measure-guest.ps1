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
$storesOnly=Test-Path -LiteralPath "$RunDirectory\store-controls.flag"
$steamNewsOnly=Test-Path -LiteralPath "$RunDirectory\steam-news.flag"
$cleanupOnly=Test-Path -LiteralPath "$RunDirectory\auto-cleanup.flag"
$epicOnly=Test-Path -LiteralPath "$RunDirectory\epic-warnings.flag"
$scrollbarsOnly=Test-Path -LiteralPath "$RunDirectory\scrollbars.flag"
$gogOnly=Test-Path -LiteralPath "$RunDirectory\memoria.db"
if($storesOnly -or $gogOnly -or $scrollbarsOnly -or $cleanupOnly){$stage.sizes=@('1100x740','760x600')}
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
function Invoke-CleanupConfig([string]$Directory,[string[]]$Options) {
    $data=& "$RunDirectory\giveaway-scout-cli.exe" --json --data-dir $Directory config @Options
    if($LASTEXITCODE){throw "CLI config failed: $Options"}
    $data | ConvertFrom-Json
}
function Invoke-Gpui([string]$lang,[string]$mode) {
    Wait-ScoutExit
    $tag="$lang-$mode"
    $seed=if($mode -in 'check','initial'){$mode}else{'main'}
    $profile=Join-Path $RunDirectory $tag
    $null=New-Item -ItemType Directory -Path $profile
    if($cleanupOnly){
        # A fresh profile per language. Never start a live source or modify OS startup.
        $settings=Invoke-CleanupConfig $profile @('set','initialSyncMode','silent')
        if($settings.autoCleanupEnabled -ne $true){throw 'Expected cleanup to be enabled by default'}
        $null=Invoke-CleanupConfig $profile @('set','languageCode',$lang)
        foreach($key in 'steamDbEnabled','freeSteamKeysEnabled','gamerPowerEnabled','giveeClubEnabled',
                'gamesForFarmEnabled','zerosEnabled','fanaticalEnabled','epicGamesStoreEnabled',
                'keepRunningInTray','automaticUpdateChecks'){
            $null=Invoke-CleanupConfig $profile @('set',$key,'false')
        }
    }elseif($gogOnly){
        Copy-Item -LiteralPath "$RunDirectory\memoria.db" -Destination "$profile\giveaway-scout.db"
        $cli="$RunDirectory\giveaway-scout-cli.exe"
        & $cli --data-dir $profile config set languageCode $lang | Out-Null
        if($LASTEXITCODE){throw "CLI failed to set $lang"}
        $history=& $cli --json --data-dir $profile history
        if($LASTEXITCODE){throw 'CLI history failed'}
        $history | Set-Content -LiteralPath "$reports\$lang-history.json" -Encoding UTF8
        $cards=@(($history | ConvertFrom-Json).items)
        if($cards.Count -ne 1 -or $cards[0].title -cne 'Memoria' -or $cards[0].store -cne 'gog' -or
            !$cards[0].readAtUtc -or $cards[0].detectedSources -cnotcontains 'giveeClub' -or
            $cards[0].detectedSources -cnotcontains 'gamerPower'){
            throw 'Expected one read GOG card for Memoria with both sources'
        }
    }elseif(!$storesOnly -and !$steamNewsOnly -and !$epicOnly -and !$scrollbarsOnly){Copy-Item -LiteralPath "$RunDirectory\$lang-$seed.db" -Destination "$profile\giveaway-scout.db"}
    $app=New-Object Diagnostics.Process
    $app.StartInfo.FileName=$bin
    $app.StartInfo.WorkingDirectory=$RunDirectory
    $app.StartInfo.UseShellExecute=$false
    $app.StartInfo.Arguments='--data-dir "'+$profile+'"'
    if($storesOnly){$app.StartInfo.Arguments+=" --demo --first-launch --lang $lang"}
    if($steamNewsOnly -or $epicOnly -or $scrollbarsOnly){$app.StartInfo.Arguments+=" --demo --screen $mode --lang $lang"}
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
        if($steamNewsOnly -or $epicOnly){Save-Sizes $mode}elseif($gogOnly){Save-Sizes 'home'}else{Invoke-Scenes}
    } finally {
        if($listener){$listener.Stop()}
        try {Close-OwnedProcess $app $bin} finally {$app.Dispose()}
    }
    if($cleanupOnly){
        Wait-ScoutExit
        $settings=Invoke-CleanupConfig $profile @('show')
        if($settings.autoCleanupEnabled -ne $false){throw 'GUI did not persist the disabled cleanup setting'}
        $settings=Invoke-CleanupConfig $profile @('set','autoCleanupEnabled','true')
        if($settings.autoCleanupEnabled -ne $true -or $settings.automaticUpdateChecks -ne $false){
            throw 'CLI did not restore cleanup independently of update checks'
        }
    }
}
try {
    [ScoutCapture]::Begin(1100,740)
    if (Test-Path -LiteralPath "$RunDirectory\taskbar-guest.ps1") {
        & "$RunDirectory\taskbar-guest.ps1" -RunDirectory $RunDirectory -Result $meta
        $meta.complete = $true
        return
    }
    $modes=if($steamNewsOnly){'steam-news','steam-news-settings'}elseif($cleanupOnly){'cleanup'}elseif($scrollbarsOnly){'home','onboarding','onboarding-recovery'}elseif($epicOnly){'epic-warning','epic-mixed','epic-component'}elseif($gogOnly){'gog'}elseif($storesOnly){'stores'}else{'main','initial','check','extra','probe','tail'}
    foreach($mode in $modes){
        foreach($lang in 'en','ru'){Invoke-Gpui $lang $mode}
    }
    if(!$storesOnly -and !$gogOnly -and !$epicOnly -and !$scrollbarsOnly -and !$cleanupOnly -and !$steamNewsOnly){& "$RunDirectory\perf-guest.ps1" -RunDirectory $RunDirectory}
    # A resize can leave an earlier, partially black dialog under the blur.
    # The outer margin is unobstructed in every scene. Compare it with the
    # home frame at the same size, allowing for the translucent modal tint.
    $badFrames = foreach ($shot in $meta.shots) {
        if($epicOnly){
            if($shot.file.EndsWith('-epic-component.png')){
                # The component hint is in the Sources settings dialog.
                $settingsX=(@{'1100x740'=944;'960x600'=874;'760x600'=736})[$shot.file.Split('-')[1]]
                $null=[ScoutCapture]::ThumbY((Join-Path $reports $shot.file),$settingsX)
                continue
            }
            $banner=if($shot.file.EndsWith('-epic-mixed.png')){0xdf5b66}else{0x3fb27f}
            [ScoutCapture]::CheckEpicFrame((Join-Path $reports $shot.file),$banner)
            continue
        }
        $scene = $shot.file -replace '^([a-z]+-\d+x\d+)-.*$', '$1'
        $referenceKey = if ($steamNewsOnly) { 'steam-news' } else { 'home' }
        $reference = [Drawing.Bitmap]::new((Join-Path $reports "$scene-$referenceKey.png"))
        $image = [Drawing.Bitmap]::new((Join-Path $reports $shot.file))
        try {
            $base=$reference.GetPixel($reference.Width - 3,$reference.Height - 3)
            $margin=$image.GetPixel($image.Width - 3,$image.Height - 3)
            if ([Math]::Abs([int]$margin.B - [int]$base.B) -gt 5) { $shot.file }
        } finally { $image.Dispose(); $reference.Dispose() }
    }
    if ($badFrames) { throw "Inconsistent GPUI backdrop after resize: $($badFrames -join ', ')" }
    $expected=if($steamNewsOnly -or $cleanupOnly){12}elseif($scrollbarsOnly){48}elseif($epicOnly){18}elseif($gogOnly){4}elseif($storesOnly){32}else{216}
    $meta.complete=($meta.shots.Count -eq $expected)
    if(!$meta.complete){throw 'Incomplete scene gallery'}
} finally {
    [ScoutCapture]::End()
    $meta | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$reports\result.json" -Encoding UTF8
}
