[CmdletBinding()]
param(
    [ValidateSet('NativeUi', 'InstallerUi', 'PreviewDiagnostics', 'FanaticalProbe', 'GpuiUi')][string]$Suite = 'NativeUi',
    [string]$Setup,
    [ValidateSet('auto', 'ru', 'en')][string]$Language = 'auto',
    [PSCredential]$Credential,
    [ValidateRange(1, 120)][int]$TimeoutMinutes = 30,
    [switch]$SaveCredential,
    [switch]$HistoryFocusOnly,
    [switch]$NotificationTitlesOnly,
    [switch]$DataSizesOnly,
    [switch]$DisplayPreferencesOnly,
    [switch]$LogLevelsOnly,
    [switch]$StoreControlsOnly,
    [string]$GogProfile,
    [switch]$UninstallConfirmation
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($env:OS -ne 'Windows_NT') { throw 'Run this script from Windows on the Hyper-V host.' }
if ($HistoryFocusOnly -and $Suite -ne 'NativeUi') { throw '-HistoryFocusOnly applies only to NativeUi.' }
if ($NotificationTitlesOnly -and $Suite -ne 'NativeUi') { throw '-NotificationTitlesOnly applies only to NativeUi.' }
if ($DataSizesOnly -and $Suite -ne 'NativeUi') { throw '-DataSizesOnly applies only to NativeUi.' }
if ($DisplayPreferencesOnly -and $Suite -ne 'NativeUi') { throw '-DisplayPreferencesOnly applies only to NativeUi.' }
if ($LogLevelsOnly -and $Suite -ne 'NativeUi') { throw '-LogLevelsOnly applies only to NativeUi.' }
if ($StoreControlsOnly -and $Suite -ne 'GpuiUi') { throw '-StoreControlsOnly applies only to GpuiUi.' }
if ($GogProfile -and ($Suite -ne 'GpuiUi' -or $StoreControlsOnly)) { throw '-GogProfile requires GpuiUi without -StoreControlsOnly.' }
if (@($HistoryFocusOnly, $NotificationTitlesOnly, $DataSizesOnly, $DisplayPreferencesOnly, $LogLevelsOnly).Where({ $_.IsPresent }).Count -gt 1) {
    throw 'Select only one NativeUi scenario.'
}
if ($UninstallConfirmation -and ($Suite -ne 'InstallerUi' -or $Language -eq 'auto')) {
    throw '-UninstallConfirmation requires InstallerUi, an extracted uninstaller EXE in -Setup, and -Language ru or en.'
}
if ($Suite -eq 'InstallerUi') {
    if (-not $Setup) { throw 'InstallerUi requires -Setup <path to setup.exe>.' }
    $setupFile = Get-Item -LiteralPath $Setup
    if ($setupFile.PSIsContainer -or $setupFile.Extension -ine '.exe') {
        throw '-Setup must point to a setup EXE.'
    }
    $Setup = $setupFile.FullName
} elseif ($Setup -or $Language -ne 'auto') {
    throw '-Setup and -Language apply only to InstallerUi.'
}

$vmName = 'VM-for-testing'
try {
    $vm = Get-VM -Name $vmName
} catch {
    throw "Cannot read Hyper-V VM '$vmName'. Run PowerShell with Hyper-V management rights. $($_.Exception.Message)"
}
if ($vm.State.ToString() -ne 'Running') { throw "Start '$vmName' and sign in to its Windows desktop first." }

$workspace = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$credentialDirectory = Join-Path $workspace 'private\windows-vm-test'
$credentialPath = Join-Path $credentialDirectory 'guest-credential.clixml'
$usingSavedCredential = $false
if (-not $Credential -and -not $SaveCredential -and (Test-Path -LiteralPath $credentialPath -PathType Leaf)) {
    try {
        $Credential = Import-Clixml -LiteralPath $credentialPath
        if ($Credential -isnot [PSCredential]) { throw 'The file does not contain a PSCredential.' }
        $usingSavedCredential = $true
    } catch {
        throw "Cannot read the saved guest credential. Use -SaveCredential to enter and save it again under this Windows account. $($_.Exception.Message)"
    }
}
if (-not $Credential) { $Credential = Get-Credential -Message "Enter the Windows credentials for the signed-in user in $vmName." }
if (-not $Credential) { throw 'Guest credentials were not supplied.' }

$runId = [guid]::NewGuid().ToString('N')
$runDirectory = Join-Path $workspace "artifacts\windows-vm\$runId"
$stageDirectory = Join-Path $runDirectory 'bundle'
$archive = Join-Path $runDirectory 'bundle.tar'
$taskName = "GiveawayScoutVmTest-$runId"
$tar = Join-Path $env:SystemRoot 'System32\tar.exe'
$session = $null
$taskRegistered = $false
$guestDirectory = $null
$result = $null
$guestReportCopied = $false

New-Item -ItemType Directory -Path $runDirectory | Out-Null
Write-Host "VM test evidence: $runDirectory"
try {
    try {
        $session = New-PSSession -VMId $vm.Id -Credential $Credential
    } catch {
        $refreshHint = if ($usingSavedCredential) { ' Use -SaveCredential if the saved credentials need updating.' } else { '' }
        throw "PowerShell Direct could not connect to '$vmName'. Check the guest account credentials and that guest Windows has finished starting.$refreshHint $($_.Exception.Message)"
    }

    if ($SaveCredential) {
        [IO.Directory]::CreateDirectory($credentialDirectory) | Out-Null
        $temporaryCredentialPath = Join-Path $credentialDirectory "guest-credential-$runId.tmp"
        try {
            # On Windows Export-Clixml encrypts the SecureString using the current user's DPAPI key.
            $Credential | Export-Clixml -LiteralPath $temporaryCredentialPath -NoClobber
            if ([IO.File]::Exists($credentialPath)) {
                [IO.File]::Replace($temporaryCredentialPath, $credentialPath, [NullString]::Value)
            } else {
                [IO.File]::Move($temporaryCredentialPath, $credentialPath)
            }
        } finally {
            if ([IO.File]::Exists($temporaryCredentialPath)) { Remove-Item -LiteralPath $temporaryCredentialPath }
        }
        Write-Host "Saved guest credentials: $credentialPath"
    }
    $Credential = $null

    $guestDirectory = Invoke-Command -Session $session -ArgumentList $runId -ScriptBlock {
        param($RunId)
        $ErrorActionPreference = 'Stop'
        $system = Get-CimInstance -ClassName Win32_ComputerSystem
        if ($system.Manufacturer -ne 'Microsoft Corporation' -or $system.Model -ne 'Virtual Machine') {
            throw 'The PowerShell Direct target is not a Hyper-V guest.'
        }
        $root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'GiveawayScoutVmTests'
        New-Item -ItemType Directory -Path (Join-Path $root 'runs') -Force | Out-Null
        try {
            # Hold this lease in the PowerShell Direct session across the whole run.
            $global:GiveawayScoutVmTestLease = [IO.File]::Open(
                (Join-Path $root 'run.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
        } catch {
            throw 'Another Windows UI test run is using this guest account.'
        }
        $directory = Join-Path (Join-Path $root 'runs') $RunId
        (New-Item -ItemType Directory -Path $directory).FullName
    }

    $prepare = @{ StageDirectory = $stageDirectory; Suite = $Suite }
    if ($StoreControlsOnly) { $prepare.StoreControlsOnly = $true }
    if ($GogProfile) { $prepare.GogProfile = $GogProfile }
    if ($Setup) { $prepare.Setup = $Setup }
    & (Join-Path $PSScriptRoot 'prepare-windows-vm-test.ps1') @prepare
    if ($Suite -eq 'GpuiUi') { $gpuiHash = (Get-FileHash -LiteralPath (Join-Path $stageDirectory 'giveaway-scout.exe')).Hash }
    if ($Suite -eq 'FanaticalProbe') {
        $probeHash = (Get-FileHash -LiteralPath (Join-Path $stageDirectory 'fanatical_probe.exe') -Algorithm SHA256).Hash
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'run-windows-vm-test-guest.ps1') -Destination $stageDirectory
    & $tar -cf $archive -C $stageDirectory .
    if ($LASTEXITCODE -ne 0) { throw "Could not archive the VM test bundle (tar exit $LASTEXITCODE)." }
    $bundleHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
    Copy-Item -LiteralPath $archive -Destination $guestDirectory -ToSession $session

    Invoke-Command -Session $session -ArgumentList $guestDirectory, $bundleHash, $taskName, $Suite, $Language, $TimeoutMinutes, $HistoryFocusOnly.IsPresent, $NotificationTitlesOnly.IsPresent, $DataSizesOnly.IsPresent, $DisplayPreferencesOnly.IsPresent, $LogLevelsOnly.IsPresent, $UninstallConfirmation.IsPresent -ScriptBlock {
        param($Directory, $ExpectedHash, $TaskName, $Suite, $Language, $TimeoutMinutes, $HistoryFocusOnly, $NotificationTitlesOnly, $DataSizesOnly, $DisplayPreferencesOnly, $LogLevelsOnly, $UninstallConfirmation)
        $ErrorActionPreference = 'Stop'
        $archive = Join-Path $Directory 'bundle.tar'
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ine $ExpectedHash) {
            throw 'The received VM test archive has an unexpected SHA256.'
        }
        & (Join-Path $env:SystemRoot 'System32\tar.exe') -xf $archive -C $Directory
        if ($LASTEXITCODE -ne 0) { throw "Could not extract the guest bundle (tar exit $LASTEXITCODE)." }
        Remove-Item -LiteralPath $archive
        $runner = Join-Path $Directory 'run-windows-vm-test-guest.ps1'
        $powershell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        $arguments = '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "{0}" -RunDirectory "{1}" -Suite {2} -Language {3}' -f $runner, $Directory, $Suite, $Language
        if ($HistoryFocusOnly) { $arguments += ' -HistoryFocusOnly' }
        if ($NotificationTitlesOnly) { $arguments += ' -NotificationTitlesOnly' }
        if ($DataSizesOnly) { $arguments += ' -DataSizesOnly' }
        if ($DisplayPreferencesOnly) { $arguments += ' -DisplayPreferencesOnly' }
        if ($LogLevelsOnly) { $arguments += ' -LogLevelsOnly' }
        if ($UninstallConfirmation) { $arguments += ' -UninstallConfirmation' }
        $action = New-ScheduledTaskAction -Execute $powershell -Argument $arguments -WorkingDirectory $Directory
        $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
        $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
        $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Minutes $TimeoutMinutes) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask -TaskName $TaskName -Action $action -Principal $principal -Settings $settings | Out-Null
    }
    $taskRegistered = $true
    $initialRun = Invoke-Command -Session $session -ArgumentList $taskName -ScriptBlock {
        param($TaskName)
        $ErrorActionPreference = 'Stop'
        $previousRun = (Get-ScheduledTaskInfo -TaskName $TaskName).LastRunTime
        Start-ScheduledTask -TaskName $TaskName
        $previousRun
    }
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $status = Invoke-Command -Session $session -ArgumentList $guestDirectory, $taskName, $initialRun -ScriptBlock {
            param($Directory, $TaskName, $InitialRun)
            $ErrorActionPreference = 'Stop'
            $info = Get-ScheduledTaskInfo -TaskName $TaskName
            $task = Get-ScheduledTask -TaskName $TaskName
            $file = Join-Path $Directory 'run.json'
            $resultJson = if (Test-Path -LiteralPath $file) {
                $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
                $stream = [IO.File]::Open($file, 'Open', 'Read', $share)
                try {
                    $reader = [IO.StreamReader]::new($stream)
                    $reader.ReadToEnd()
                } finally { $stream.Dispose() }
            } else { '' }
            @{
                ResultJson = $resultJson
                Exited = $task.State.ToString() -eq 'Ready' -and $info.LastRunTime -ne $InitialRun
                TaskExitCode = $info.LastTaskResult
            }
        }
        if ($status.ResultJson -is [string] -and -not [string]::IsNullOrWhiteSpace($status.ResultJson)) {
            $guestResult = ConvertFrom-Json -InputObject $status.ResultJson
            if ($guestResult.state -in @('succeeded', 'failed')) {
                $result = $guestResult
                break
            }
        }
        if ($status.Exited) {
            throw "The guest UI task stopped without a final report (Task Scheduler result $($status.TaskExitCode))."
        }
        if ($watch.Elapsed.TotalMinutes -ge $TimeoutMinutes) {
            throw "Guest UI test timed out after $TimeoutMinutes minutes. Its working directory is $guestDirectory."
        }
        Start-Sleep -Seconds 2
    } while ($true)
} catch {
    @($_.Exception.Message, $_.ScriptStackTrace) |
        Set-Content -LiteralPath (Join-Path $runDirectory 'host-error.txt') -Encoding UTF8
    throw
} finally {
    $Credential = $null
    if ($session) {
        try {
            if ($taskRegistered) {
                try {
                    Invoke-Command -Session $session -ArgumentList $taskName -ScriptBlock {
                        param($TaskName)
                        $ErrorActionPreference = 'Stop'
                        $task = Get-ScheduledTask -TaskName $TaskName
                        if ($task.State.ToString() -in @('Running', 'Queued')) { Stop-ScheduledTask -TaskName $TaskName }
                        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
                    }
                } catch {
                    Write-Warning "Could not remove the test task '$taskName'. $($_.Exception.Message)"
                }
            }
            if ($guestDirectory) {
                $evidence = Invoke-Command -Session $session -ArgumentList $guestDirectory -ScriptBlock {
                    param($Directory)
                    foreach ($name in @('run.json', 'reports', 'artifacts\installer-ui')) {
                        $path = Join-Path $Directory $name
                        if (Test-Path -LiteralPath $path) { $path }
                    }
                }
                foreach ($path in $evidence) {
                    $destination = $runDirectory
                    if ((Split-Path -Path $path -Leaf) -eq 'installer-ui') {
                        $destination = Join-Path $runDirectory 'artifacts'
                        New-Item -ItemType Directory -Path $destination | Out-Null
                    }
                    Copy-Item -LiteralPath $path -Destination $destination -FromSession $session -Recurse
                }
                $guestReportCopied = Test-Path -LiteralPath (Join-Path $runDirectory 'run.json') -PathType Leaf
            }
        } catch {
            Write-Warning "Could not collect the guest artifacts. $($_.Exception.Message)"
        } finally {
            Remove-PSSession -Session $session
        }
    }
    try {
        if (Test-Path -LiteralPath $archive -PathType Leaf) { Remove-Item -LiteralPath $archive }
        foreach ($directory in @($stageDirectory, "$stageDirectory-host-build")) {
            if (-not (Test-Path -LiteralPath $directory -PathType Container)) { continue }
            $stage = Get-Item -LiteralPath $directory
            if ($stage.Parent.FullName -ieq $runDirectory -and $stage.Name -in @('bundle', 'bundle-host-build') -and
                -not ($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $stage.FullName -Recurse
            }
        }
    } catch {
        Write-Warning "Could not clean up the host test bundle. $($_.Exception.Message)"
    }
}

if (-not $result -or -not $guestReportCopied) { throw "No usable guest report was collected. Inspect $runDirectory." }
if ($result.suite -ne $Suite -or $null -eq $result.exitCode) { throw 'Guest report does not match the requested test.' }
if ($result.state -ne 'succeeded' -or $result.exitCode -ne 0) {
    throw "Windows UI test failed in '$vmName' (exit $($result.exitCode)). $($result.message)"
}
$proof = switch ($Suite) {
    'GpuiUi' { 'reports\gpui\result.json' }
    'NativeUi' { 'reports\native\junit.xml' }
    'InstallerUi' { 'artifacts\installer-ui\acceptance.json' }
    'PreviewDiagnostics' { 'reports\preview\diagnostic.json' }
    'FanaticalProbe' { 'reports\fanatical\diagnostic.json' }
}
if (-not (Test-Path -LiteralPath (Join-Path $runDirectory $proof) -PathType Leaf)) {
    throw "The guest reported success but '$proof' was missing from the collected artifacts."
}
if ($HistoryFocusOnly -and -not (Test-Path -LiteralPath (Join-Path $runDirectory 'reports\native\history-focus\result.json') -PathType Leaf)) {
    throw 'The guest reported success without the history focus measurements.'
}
if ($NotificationTitlesOnly -and -not (Test-Path -LiteralPath (Join-Path $runDirectory 'reports\native\notification-titles\result.json') -PathType Leaf)) {
    throw 'The guest reported success without the notification title measurements.'
}
if ($DataSizesOnly -and -not (Test-Path -LiteralPath (Join-Path $runDirectory 'reports\native\data-sizes\result.json') -PathType Leaf)) {
    throw 'The guest reported success without the data size measurements.'
}
if ($DisplayPreferencesOnly -and -not (Test-Path -LiteralPath (Join-Path $runDirectory 'reports\native\display-preferences\result.json') -PathType Leaf)) {
    throw 'The guest reported success without the display preference measurements.'
}
if ($LogLevelsOnly -and -not (Test-Path -LiteralPath (Join-Path $runDirectory 'reports\native\log-levels\result.json') -PathType Leaf)) {
    throw 'The guest reported success without the log level measurements.'
}
function Confirm-FanaticalProbe($Receipt, $RunId, $ProbeHash) {
    if ($Receipt.runId -cne $RunId -or $Receipt.probeSha256 -ine $ProbeHash -or
        $Receipt.discovery.Count -ne 2 -or $Receipt.samples -lt 2) {
        throw 'Incomplete or mismatched Fanatical evidence.'
    }
    if ($Receipt.focusChanged -ne $false -or $Receipt.newVisibleWindows -ne 0 -or $Receipt.remainingProfiles -ne 0) {
        throw 'The Fanatical probe changed the foreground, opened a window or left a browser profile.'
    }
    if ($Receipt.httpsStatus -ne 200) { throw 'Fanatical HTTPS preflight failed.' }
    foreach ($pass in $Receipt.discovery) {
        if ($pass.PSObject.Properties['Err'] -or $pass.Ok -isnot [array]) {
            throw 'A Fanatical catalogue check failed. See diagnostic.json and reports/stderr.log.'
        }
    }
    if ($Receipt.discovery[0].Ok.Count -eq 0 -and $Receipt.discovery[1].Ok.Count -eq 0) {
        if ($Receipt.foundInBoth -ne $false -or $Receipt.directSlug -or $Receipt.directLookup) {
            throw 'The empty Fanatical catalogue conflicts with the direct lookup.'
        }
        return 'Both catalogue passes confirmed no active giveaways. Live positive discovery was not tested.'
    }
    if ($Receipt.foundInBoth -ne $true -or $Receipt.directSlug -cnotmatch '^[a-z0-9][a-z0-9-]{0,255}$' -or
        -not $Receipt.directLookup -or $Receipt.directLookup -eq 'sold_out' -or
        [DateTimeOffset]$Receipt.directLookup -le [DateTimeOffset]::UtcNow) {
        throw 'No matching active Fanatical giveaway was confirmed by both passes and a direct lookup.'
    }
    $url = "https://www.fanatical.com/en/game/$($Receipt.directSlug)"
    foreach ($pass in $Receipt.discovery) {
        $confirmed = @($pass.Ok | Where-Object {
            $_.url -ceq $url -and $_.source -ceq 'fanatical' -and $_.store -ceq 'steam' -and
            $_.kind -ceq 'giveaway' -and $_.details -ceq $Receipt.directLookup
        })
        if ($confirmed.Count -ne 1) { throw 'The Fanatical product page or deadline does not match the direct lookup.' }
    }
    return "Both catalogue passes matched the active giveaway at $url and the deadline on its product page."
}
if ($Suite -eq 'FanaticalProbe') {
    $receipt = Get-Content -LiteralPath (Join-Path $runDirectory $proof) -Raw -Encoding UTF8 | ConvertFrom-Json
    Write-Host (Confirm-FanaticalProbe $receipt $runId $probeHash)
}
if ($Suite -eq 'GpuiUi') {
    $directory = Join-Path $runDirectory 'reports\gpui'
    $receipt = Get-Content -LiteralPath (Join-Path $directory 'result.json') -Raw | ConvertFrom-Json
    $expected = $gpuiHash
    $count = if ($GogProfile) { 4 } elseif ($StoreControlsOnly) { 32 } else { 216 }
    if ($receipt.id -cne $runId -or $receipt.hash -cne $expected -or !$receipt.complete -or
        @($receipt.shots).Count -ne $count -or @($receipt.shots.file | Sort-Object -Unique).Count -ne $count) {
        throw 'GPUI receipt incomplete or mismatched'
    }
    foreach ($shot in $receipt.shots) {
        if ($shot.file -cnotmatch '^(en|ru)-(1100x740|960x600|760x600)-[a-z-]+\.png$' -or
            (Get-FileHash -LiteralPath (Join-Path $directory $shot.file)).Hash -cne $shot.sha256) {
            throw 'Invalid GPUI image or checksum'
        }
    }
}
Write-Host "PASS: $Suite in $vmName. Results: $runDirectory"
