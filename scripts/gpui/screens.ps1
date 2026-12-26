function Select-Dim([string]$dim) {
    if($dim -notin '1100x740','960x600','760x600'){throw 'Unexpected dimensions'}
    $script:width=[int]($dim.Split('x')[0])
    $script:height=[int]($dim.Split('x')[1])
    $script:center=[int]($width/2)
    $script:side=(@{1100=220;960=150;760=80})[$width]
    $script:left=(@{1100=485;960=415;760=315})[$width]
    $script:right=(@{1100=760;960=690;760=560})[$width]
    $script:orderX=(@{1100=852;960=782;760=650})[$width]
    $script:checkX=(@{1100=358;960=288;760=204})[$width]
    $script:arrow=(@{1100=894;960=824;760=693})[$width]
    $script:dimName=$dim
    [ScoutCapture]::Resize($window,$width,$height)
    Start-Sleep -Milliseconds 390
}
function Send-Point([int]$x,[int]$y) {
    [ScoutCapture]::Click($window,$x,$y)
    Start-Sleep -Milliseconds 320
}
function Send-Esc {
    [ScoutCapture]::Escape($window)
    Start-Sleep -Milliseconds 320
}
function Save-Scene([string]$key) {
    $file="$lang-$dimName-$key.png"
    $path="$reports\$file"
    if(Test-Path -LiteralPath $path){throw "Duplicate $file"}
    if($mode -eq 'gog'){
        $method=[ScoutCapture]::SaveOwnedClient($app,$window,$width,$height,$path)
    }else{
        [ScoutCapture]::Check($window,$width,$height)
        $method=[ScoutCapture]::Save($window,$width,$height,$path)
    }
    $meta.shots+=@([ordered]@{tag=$tag;file=$file;method=$method;sha256=(Get-FileHash -LiteralPath $path).Hash})
}
function Save-Sizes([string]$key) {
    foreach($dim in $stage.sizes){Select-Dim $dim;Save-Scene $key}
}
function Invoke-Scenes {
    if($mode -eq 'stores'){
        Save-Sizes 'onboarding'
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            $y=[int]($height/2)
            Send-Point ($center-216) ($y+10)
            Save-Scene 'steam-off'
            Send-Point ($center-216) ($y+52)
            Save-Scene 'both-off'
            Send-Point ($center-216) ($y+10)
            Save-Scene 'epic-off'
            Send-Point ($center-216) ($y+52)
            # Check each box independently, including the box that must stay unchanged.
            $prefix="$reports\$lang-$dimName"
            foreach($state in 'steam-off','both-off','epic-off'){
                $steam=[ScoutCapture]::Changes("$prefix-onboarding.png","$prefix-$state.png",($center-228),($y-2),24,24)
                $epic=[ScoutCapture]::Changes("$prefix-onboarding.png","$prefix-$state.png",($center-228),($y+40),24,24)
                if((($steam -gt 100) -ne ($state -ne 'epic-off')) -or
                   (($epic -gt 100) -ne ($state -ne 'steam-off'))){
                    throw "Unexpected store selection in $lang-$dimName-$state"
                }
            }
        }
        Select-Dim '1100x740'
        Send-Point 334 380
        Send-Point 525 535
        Save-Sizes 'home'
        Select-Dim '1100x740'
        Send-Point 1006 60
        Save-Sizes 'sources'
        Select-Dim '1100x740'
        Send-Point $side 152
        Save-Sizes 'notifications'
        Select-Dim '1100x740'
        Send-Point $checkX 172
        Send-Point $side 110
        Save-Sizes 'restored'
        foreach($dim in $stage.sizes){
            $prefix="$reports\$lang-$dim"
            $x=if($dim -eq '1100x740'){358}else{204}
            if([ScoutCapture]::Changes("$prefix-sources.png","$prefix-restored.png",($x-12),129,24,24) -le 100){
                throw "Notifications did not restore Steam in Sources ($lang-$dim)"
            }
        }
        return
    }
    if($mode -eq 'check'){
        # A cold VM may show the window before the monitor connects. Keep the
        # local proxy bound and wait for the real request before taking frames.
        $wait=[Diagnostics.Stopwatch]::StartNew()
        while(!$listener.Pending() -and $wait.ElapsedMilliseconds -lt 6000){
            if($app.HasExited){throw 'Scout exited before the loopback check'}
            Start-Sleep -Milliseconds 50
        }
        if(!$listener.Pending()){throw 'Expected isolated loopback proxy'}
        Save-Sizes 'checking'
        $client=$listener.AcceptTcpClient()
        $client.Close()
        $listener.Stop()
        Start-Sleep -Milliseconds 11200
        Save-Sizes 'error'
        Select-Dim '1100x740'
        Send-Point 111 441
        Save-Sizes 'details'
        return
    }
    if($mode -eq 'initial'){
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            Save-Scene 'onboarding'
            $y=[int]($height/2)
            Send-Point ($center+115) ($y+10)
            Save-Scene 'first-steam'
            Send-Esc
            Send-Point ($center+115) ($y+52)
            Save-Scene 'first-epic'
            Send-Esc
            Send-Point ($center-216) ($y+52)
            Save-Scene 'first-epic-off'
            Send-Point ($center-216) ($y+52)
        }
        return
    }
    if($mode -eq 'probe'){
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            [ScoutCapture]::Wheel($window,($width-150),295,-16)
            Save-Scene 'history-end'
            [ScoutCapture]::Wheel($window,($width-150),295,18)
        }
        Select-Dim '1100x740'
        Send-Point 1006 60
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            Send-Point $side 110
            [ScoutCapture]::Wheel($window,($center+60),275,-18)
            Save-Scene 'sources-end'
            [ScoutCapture]::Wheel($window,($center+60),275,18)
            Send-Point $side 152
            Send-Point ($center+60) 240
            Send-Point ($center+60) 321
            Save-Scene 'games'
            Send-Point ($center+60) 321
            Send-Point ($center+60) 240
            [ScoutCapture]::Wheel($window,($center+60),275,-13)
            Save-Scene 'notifications-end'
            [ScoutCapture]::Wheel($window,($center+60),275,15)
            Send-Point $side 278
            [ScoutCapture]::Wheel($window,($center+60),275,-14)
            Save-Scene 'diagnostics-end'
            [ScoutCapture]::Wheel($window,($center+60),275,15)
        }
        return
    }
    if($mode -eq 'main'){
        Save-Sizes 'home'
        Select-Dim '1100x740'
        Send-Point 975 263
        Save-Sizes 'read-one'
        Select-Dim '1100x740'
        Send-Point 977 183
        Save-Sizes 'read-all'
        Select-Dim '1100x740'
        Send-Point 1006 60
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            Send-Point $side 110
            Save-Scene 'sources'
            Send-Point $side 152
            Save-Scene 'notifications'
            Send-Point $side 194
            Save-Scene 'application'
            Send-Point $side 236
            Save-Scene 'network'
            Send-Point $side 278
            Save-Scene 'diagnostics'
            Send-Point $side 320
            Save-Scene 'updates'
        }
        Send-Point $side 110
        Send-Point $orderX 265
        Save-Sizes 'order'
        Select-Dim '1100x740'
        Send-Point 894 166
        Save-Sizes 'order-edited'
        return
    }
    if($mode -eq 'extra'){
        Select-Dim '1100x740'
        Send-Point 1006 60
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            Send-Point $side 110
            Send-Point $left 172
            Save-Scene 'steam'
            Send-Esc
            Send-Point $right 172
            Save-Scene 'epic'
            Send-Esc
            Send-Point $side 194
            Send-Point $left 290
            Save-Scene 'date'
            Send-Esc
            Send-Point $right 290
            Save-Scene 'time'
            Send-Esc
        }
        Send-Point $side 152
        Send-Point $checkX 172
        Save-Sizes 'edited'
        Send-Esc
        Save-Sizes 'discard'
        Send-Esc
        Send-Point $side 278
        Send-Point $checkX 172
        Save-Sizes 'levels'
        Send-Point $side 236
        Select-Dim '1100x740'
        Send-Point 835 154
        [ScoutCapture]::TypeOne($window)
        Start-Sleep -Milliseconds 500
        Save-Sizes 'invalid'
        return
    }
    if($mode -eq 'tail'){
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            [ScoutCapture]::Wheel($window,106,267,-12)
            Save-Scene 'home-sources-end'
            [ScoutCapture]::Wheel($window,106,267,13)
        }
        Select-Dim '1100x740'
        Send-Point 1006 60
        Send-Point $side 194
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            [ScoutCapture]::Wheel($window,($center+60),275,-14)
            Save-Scene 'application-end'
        }
        Select-Dim '760x600'
        Send-Point $side 278
        [ScoutCapture]::Wheel($window,($center+60),275,-15)
        Send-Point 222 469
        foreach($dim in $stage.sizes){
            Select-Dim $dim
            [ScoutCapture]::Wheel($window,($center+60),275,-16)
            Save-Scene 'technical'
        }
        Select-Dim '1100x740'
        Send-Point $side 320
        $y=350
        Send-Point ($center+70) $y
        Start-Sleep -Milliseconds 700
        Save-Sizes 'clear'
        Select-Dim '1100x740'
        Send-Point 654 412; Start-Sleep -Milliseconds 850
        Send-Esc
        Save-Sizes 'empty'
        return
    }
    throw 'Missing capture flow'
}
