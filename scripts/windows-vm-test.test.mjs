import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const host = fileURLToPath(new URL('./test-windows-vm.ps1', import.meta.url));
const guest = fileURLToPath(new URL('./run-windows-vm-test-guest.ps1', import.meta.url));
const quote = value => `'${value.replaceAll("'", "''")}'`;

function powershell(body) {
  const result = spawnSync('powershell.exe', ['-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'RemoteSigned', '-EncodedCommand',
    Buffer.from(body, 'utf16le').toString('base64')], { encoding: 'utf8', windowsHide: true, timeout: 30_000 });
  assert.equal(result.status, 0, result.error?.message ?? (result.stderr + result.stdout));
  assert.match(result.stdout, /verified VM test/);
}

for (const harnessExit of [0, 7]) {
  test(`PreviewDiagnostics guest routes directly to the native harness and records exit ${harnessExit}`, { skip: process.platform !== 'win32' }, () => {
    const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'giveaway-scout-vm route-'));
    const script = path.join(temporary, 'guest-runner.ps1');
    const runDirectory = path.join(temporary, 'guest');
    const files = {
      dotnet: 'tools/dotnet/dotnet.exe',
      harness: 'tests/GiveawayScout.WindowsUi/bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll',
      app: '.tools/ui-tests/app/giveaway-scout.exe',
    };
    for (const relative of Object.values(files)) {
      const file = path.join(runDirectory, relative);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, 'mock file; must never execute');
    }
    try {
      powershell(String.raw`
$ErrorActionPreference = 'Stop'
$global:mockVmTest_run = ${quote(runDirectory)}
$global:mockVmTest_processStarted = $false
$global:mockVmTest_desktopGuardCalled = $false

# Replace only the desktop guard in this disposable copy. The real guest runner's
# routing, bundle validation, process arguments and status handling execute below.
$source = [IO.File]::ReadAllText(${quote(guest)})
$tokens = $null
$parseErrors = $null
$ast = [Management.Automation.Language.Parser]::ParseInput($source, [ref]$tokens, [ref]$parseErrors)
if ($parseErrors.Count) { throw 'The guest runner has PowerShell parse errors' }
$guard = @($ast.FindAll({ param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Assert-GuestDesktop'
}, $true))
if ($guard.Count -ne 1) { throw 'Expected exactly one guest desktop guard' }
$replacement = 'function Assert-GuestDesktop { $global:mockVmTest_desktopGuardCalled = $true }'
$stubbed = $source.Substring(0, $guard[0].Extent.StartOffset) + $replacement + $source.Substring($guard[0].Extent.EndOffset)
[IO.File]::WriteAllText(${quote(script)}, $stubbed, [Text.UTF8Encoding]::new($false))

function Start-Process($FilePath, [string[]]$ArgumentList, $WorkingDirectory, $WindowStyle,
    $RedirectStandardOutput, $RedirectStandardError, [switch]$PassThru, [switch]$Wait) {
    if ($global:mockVmTest_processStarted) { throw 'The guest runner launched more than one process' }
    $global:mockVmTest_processStarted = $true
    $expectedDotnet = Join-Path $global:mockVmTest_run ${quote(files.dotnet)}
    $expectedHarness = Join-Path $global:mockVmTest_run ${quote(files.harness)}
    $expectedApp = Join-Path $global:mockVmTest_run ${quote(files.app)}
    $expectedOutput = Join-Path $global:mockVmTest_run 'reports/preview'
    $expectedArguments = @(
        ('"{0}"' -f $expectedHarness), '--preview-diagnostic',
        ('"{0}"' -f $expectedApp), ('"{0}"' -f $expectedOutput)
    )
    if ($FilePath -ne $expectedDotnet -or $WorkingDirectory -ne $global:mockVmTest_run) {
        throw 'PreviewDiagnostics must run the bundled dotnet from the run directory'
    }
    if (($ArgumentList | ConvertTo-Json -Compress) -ne ($expectedArguments | ConvertTo-Json -Compress)) {
        throw "Unexpected preview harness arguments: $ArgumentList"
    }
    if ($WindowStyle -ne 'Hidden' -or -not $PassThru -or -not $Wait) { throw 'Unexpected native harness process options' }
    if ($RedirectStandardOutput -ne (Join-Path $global:mockVmTest_run 'reports/stdout.log') -or
        $RedirectStandardError -ne (Join-Path $global:mockVmTest_run 'reports/stderr.log')) {
        throw 'PreviewDiagnostics output was not redirected into its run directory'
    }
    [pscustomobject]@{ ExitCode = ${harnessExit} }
}

& ${quote(script)} -RunDirectory $global:mockVmTest_run -Suite PreviewDiagnostics
if ($LASTEXITCODE -ne ${harnessExit}) { throw "Unexpected guest script exit: $LASTEXITCODE" }
if (-not ($global:mockVmTest_processStarted -and $global:mockVmTest_desktopGuardCalled)) {
    throw 'The guest runner skipped its guard or native harness'
}
$status = Get-Content -LiteralPath (Join-Path $global:mockVmTest_run 'run.json') -Raw | ConvertFrom-Json
if ($status.suite -ne 'PreviewDiagnostics' -or $status.reportDirectory -ne 'reports/preview' -or
    $status.exitCode -ne ${harnessExit} -or $status.state -ne '${harnessExit === 0 ? 'succeeded' : 'failed'}' -or
    -not $status.completedAtUtc) { throw 'The final preview diagnostic status is incorrect' }
if ($status.setupSha256) { throw 'PreviewDiagnostics must not route through installer acceptance' }
'verified VM test preview guest routing and status'
`);
    } finally {
      powershell(String.raw`
$ErrorActionPreference = 'Stop'
$path = ${quote(temporary)}
$item = Get-Item -LiteralPath $path -Force
if ($item.FullName -ne [IO.Path]::GetFullPath($path) -or
    $item.Parent.FullName -ne [IO.Path]::GetFullPath(${quote(os.tmpdir())}).TrimEnd('\') -or
    $item.Name -notlike 'giveaway-scout-vm route-*' -or
    ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unsafe fixture cleanup target' }
Remove-Item -LiteralPath $item.FullName -Recurse -Force
'verified VM test fixture cleanup'
`);
    }
  });
}

test('VM test rejects missing or unrelated installer arguments before querying Hyper-V', { skip: process.platform !== 'win32' }, () => {
  powershell(`
$ErrorActionPreference = 'Stop'
function Get-VM { throw 'Unexpected Hyper-V query' }
$hostScript = ${quote(host)}
foreach ($case in @(
    @{ Arguments = @{ Suite = 'InstallerUi' }; Message = 'InstallerUi requires -Setup' }
    @{ Arguments = @{ Setup = 'unused.exe' }; Message = 'apply only to InstallerUi' }
    @{ Arguments = @{ Language = 'ru' }; Message = 'apply only to InstallerUi' }
    @{ Arguments = @{ Suite = 'InstallerUi'; LogLevelsOnly = $true }; Message = '-LogLevelsOnly applies only to NativeUi' }
    @{ Arguments = @{ DisplayPreferencesOnly = $true; LogLevelsOnly = $true }; Message = 'Select only one NativeUi scenario' }
)) {
    $arguments = $case.Arguments
    $failure = $null
    try { & $hostScript @arguments } catch { $failure = $_.Exception.Message }
    if ($failure -notlike "*$($case.Message)*") { throw "Unexpected argument result: $failure" }
}
'verified VM test argument guards'
`);
});

test('Fanatical VM proof distinguishes two empty catalogues from a verified live offer and from failures', { skip: process.platform !== 'win32' }, () => {
  powershell(String.raw`
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$tokens = $null
$parseErrors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile(${quote(host)}, [ref]$tokens, [ref]$parseErrors)
if ($parseErrors.Count) { throw 'The host runner has PowerShell parse errors' }
$check = $ast.Find({ param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Confirm-FanaticalProbe'
}, $true)
# Load only the receipt validator, without connecting to a VM.
. ([scriptblock]::Create($check.Extent.Text))
$offer = @{
    url = 'https://www.fanatical.com/en/game/dynamic-slug'
    source = 'fanatical'; store = 'steam'; kind = 'giveaway'; details = '2099-12-19T14:00:00Z'
}
$live = @{
    runId = 'probe'; probeSha256 = 'abc'; samples = 100; httpsStatus = 200
    focusChanged = $false; newVisibleWindows = 0; remainingProfiles = 0
    discovery = @(@{Ok = @($offer)}, @{Ok = @($offer)})
    directSlug = 'dynamic-slug'; directLookup = $offer.details; foundInBoth = $true
}
$empty = $live.Clone()
$empty.discovery = @(@{Ok = @()}, @{Ok = @()})
$empty.directLookup = $null
$empty.directSlug = $null
$empty.foundInBoth = $false
function Read-Proof($Sample) {
    $proof = $Sample | ConvertTo-Json -Depth 10 | ConvertFrom-Json
    Confirm-FanaticalProbe $proof 'probe' 'abc'
}
function Assert-RejectedProof($Sample) {
    try { Read-Proof $Sample } catch { return }
    throw "Accepted an invalid Fanatical receipt: $($Sample | ConvertTo-Json -Compress -Depth 10)"
}
if ((Read-Proof $live) -notlike '*matched the active giveaway*') { throw 'Active discovery was not confirmed' }
if ((Read-Proof $empty) -notlike '*positive discovery was not tested*') { throw 'Empty catalogues misreported' }
foreach ($change in @(
    @{ runId = 'different' }, @{ probeSha256 = 'different' }, @{ samples = 1 },
    @{ focusChanged = $true }, @{ newVisibleWindows = 1 }, @{ remainingProfiles = 1 },
    @{ httpsStatus = 503 }, @{ directSlug = 'another-game' }, @{ directLookup = 'sold_out' },
    @{ directLookup = '2099-12-20T14:00:00Z' }, @{ directLookup = '2020-12-20T14:00:00Z' },
    @{ discovery = @(@{Ok = @()}, @{Ok = @($offer)}) }
)) {
    $bad = $live.Clone()
    foreach ($key in $change.Keys) { $bad[$key] = $change[$key] }
    Assert-RejectedProof $bad
}
foreach ($pass in @(@{Err = 'timeout'}, @{Ok = $null}, @{Ok = @($offer)})) {
    $bad = $empty.Clone()
    $bad.discovery = @(@{Ok = @()}, $pass)
    Assert-RejectedProof $bad
}
'verified VM test Fanatical receipt'
`);
});

for (const suite of ['NativeUi', 'PreviewDiagnostics']) {
  const reportDirectory = suite === 'NativeUi' ? 'reports/native' : 'reports/preview';
  const proofFile = suite === 'NativeUi' ? 'junit.xml' : 'diagnostic.json';
  for (const scenario of [
  { name: 'succeeds', error: '', state: 'succeeded', exitCode: 0 },
  { name: 'reports success without test evidence', error: 'missing from the collected artifacts', state: 'succeeded', exitCode: 0, omitProof: true },
  { name: 'fails with diagnostics', error: 'exit 7', state: 'failed', exitCode: 7 },
  { name: 'stops without a report', error: 'stopped without a final report', state: '', exitCode: 47 },
]) {
  const exerciseCredentialCache = suite === 'PreviewDiagnostics' && scenario.name === 'succeeds';
  const cacheDescription = exerciseCredentialCache ? ' and verifies the guest credential cache' : '';
  test(`VM ${suite} test collects evidence for a guest task that ${scenario.name}${cacheDescription}`, { skip: process.platform !== 'win32' }, () => {
    const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'giveaway-scout-vm test-'));
    const scripts = path.join(temporary, 'workspace', 'scripts');
    fs.mkdirSync(scripts, { recursive: true });
    const script = path.join(scripts, 'test-windows-vm.ps1');
    fs.copyFileSync(host, script);
    fs.writeFileSync(path.join(scripts, 'run-windows-vm-test-guest.ps1'), "throw 'Unexpected live guest invocation'\r\n");
    fs.writeFileSync(path.join(scripts, 'prepare-windows-vm-test.ps1'), `
param($StageDirectory, $Suite)
if ($Suite -ne '${suite}') { throw 'Unexpected test suite' }
New-Item -ItemType Directory -Path $StageDirectory -ErrorAction Stop | Out-Null
'prepared' | Set-Content -LiteralPath (Join-Path $StageDirectory 'fixture.txt')
`);
    try {
      powershell(String.raw`
$ErrorActionPreference = 'Stop'
$global:mockVmTest_root = ${quote(temporary)}
$global:mockVmTest_state = ${quote(scenario.state)}
$global:mockVmTest_guestExit = ${scenario.exitCode}
$global:mockVmTest_writeProof = $${!scenario.omitProof}
$global:mockVmTest_suite = ${quote(suite)}
$global:mockVmTest_reportDirectory = ${quote(reportDirectory)}
$global:mockVmTest_proofFile = ${quote(proofFile)}
$global:mockVmTest_taskStarted = $false
$global:mockVmTest_taskRemoved = $false
$global:mockVmTest_sessionRemoved = $false
$global:mockVmTest_guest = Join-Path $global:mockVmTest_root 'guest'
$global:mockVmTest_vmId = [guid]'81047219-bc30-4be6-ac16-301cdf9ff5b4'
$global:mockVmTest_cachePath = Join-Path $global:mockVmTest_root 'workspace\private\windows-vm-test\guest-credential.clixml'
$global:mockVmTest_cacheMustBeAbsent = $${exerciseCredentialCache}
$global:mockVmTest_rejectConnection = $false
$global:mockVmTest_credentialPrompts = 0
$global:mockVmTest_deferReport = $${exerciseCredentialCache}
$global:mockVmTest_pendingPollSeen = $false
$credential = [pscredential]::new('test-user', [Net.NetworkCredential]::new('', 'initial-fixture-password').SecurePassword)
$global:mockVmTest_expectedCredential = $credential
$global:mockVmTest_promptCredential = $credential

function Get-VM([string]$Name) {
    if ($Name -ne 'VM-for-testing') { throw "Unexpected Hyper-V VM: $Name" }
    [pscustomobject]@{ Id = $global:mockVmTest_vmId; State = 'Running' }
}
function Get-Credential([string]$Message) {
    $global:mockVmTest_credentialPrompts++
    $global:mockVmTest_promptCredential
}
function New-PSSession([guid]$VMId, [pscredential]$Credential) {
    $expected = $global:mockVmTest_expectedCredential
    if ($VMId -ne $global:mockVmTest_vmId -or $Credential.UserName -cne $expected.UserName -or
        $Credential.GetNetworkCredential().Password -cne $expected.GetNetworkCredential().Password) {
        throw 'Unexpected guest credentials'
    }
    if ($global:mockVmTest_cacheMustBeAbsent -and (Test-Path -LiteralPath $global:mockVmTest_cachePath)) {
        throw 'Guest credentials were saved before connecting'
    }
    if ($global:mockVmTest_rejectConnection) { throw 'Mock guest refused the selected credentials' }
    'mock session'
}
function Remove-PSSession([string]$Session) {
    if ($Session -ne 'mock session') { throw 'Unexpected guest session' }
    $global:mockVmTest_sessionRemoved = $true
}
function Invoke-Command([string]$Session, [object[]]$ArgumentList, [scriptblock]$ScriptBlock) {
    if ($Session -ne 'mock session') { throw 'Unexpected guest command' }
    $command = $ScriptBlock.ToString()
    if ($command.Contains('Win32_ComputerSystem')) {
        return [IO.Directory]::CreateDirectory($global:mockVmTest_guest).FullName
    }
    $reply = & $ScriptBlock @ArgumentList
    if ($command.Contains('Get-ScheduledTaskInfo') -and $command.Contains('run.json')) {
        if ($global:mockVmTest_deferReport -and -not $global:mockVmTest_pendingPollSeen) {
            if ($reply.ResultJson -isnot [string] -or $reply.ResultJson.Length -ne 0 -or $reply.Exited) {
                throw 'A running guest without a report must return an empty JSON string'
            }
            # An older guest reply can expose AutomationNull as a truthy empty wrapper.
            $noReport = if ($false) { 'no report yet' }
            $oldReply = @{ ResultJson = $noReport; Exited = $reply.Exited; TaskExitCode = $reply.TaskExitCode }
            $wrapped = [Management.Automation.PSSerializer]::Deserialize([Management.Automation.PSSerializer]::Serialize($oldReply, 1))
            if (-not $wrapped.ResultJson -or $wrapped.ResultJson -is [string]) { throw 'Pending status did not reproduce the transport wrapper' }
            $global:mockVmTest_pendingPollSeen = $true
            Write-MockGuestStatus
            return $wrapped
        }
        if ($global:mockVmTest_state -and $reply.ResultJson -isnot [string]) {
            throw 'Guest status must cross PowerShell Direct as JSON text'
        }
    }
    $reply
}
function Get-FileHash([string]$LiteralPath, [string]$Algorithm) {
    if ($Algorithm -ne 'SHA256') { throw 'Unexpected archive hash algorithm' }
    $stream = [IO.File]::OpenRead($LiteralPath)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { @{ Hash = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') } }
    finally { $stream.Dispose(); $sha.Dispose() }
}
function Copy-Item([string]$LiteralPath, [string]$Destination, [string]$ToSession, [string]$FromSession, [switch]$Recurse) {
    $rootPrefix = $global:mockVmTest_root + [IO.Path]::DirectorySeparatorChar
    foreach ($item in @($LiteralPath, $Destination)) {
        if (-not [IO.Path]::GetFullPath($item).StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
            throw "Mock copy outside fixture: $item"
        }
    }
    Microsoft.PowerShell.Management\Copy-Item -LiteralPath $LiteralPath -Destination $Destination -Recurse:$Recurse
}
function New-ScheduledTaskAction($Execute, $Argument, $WorkingDirectory) {
    if (-not (Test-Path -LiteralPath (Join-Path $global:mockVmTest_guest 'fixture.txt'))) { throw 'Guest archive was not unpacked' }
    if ($WorkingDirectory -ne $global:mockVmTest_guest -or $Argument -notlike "*-Suite $($global:mockVmTest_suite)*") { throw 'Unexpected task action' }
    'mock action'
}
function New-ScheduledTaskPrincipal($UserId, $LogonType, $RunLevel) {
    if ($LogonType -ne 'Interactive' -or $RunLevel -ne 'Limited') { throw 'Unexpected task principal' }
    'mock principal'
}
function New-ScheduledTaskSettingsSet($ExecutionTimeLimit, [switch]$AllowStartIfOnBatteries, [switch]$DontStopIfGoingOnBatteries) {
    if ($ExecutionTimeLimit.TotalMinutes -ne 30) { throw 'Unexpected timeout' }
    'mock settings'
}
function Register-ScheduledTask($TaskName, $Action, $Principal, $Settings) {
    if ($TaskName -notmatch '^GiveawayScoutVmTest-[a-f0-9]{32}$') { throw 'Unexpected task name' }
}
function Start-ScheduledTask($TaskName) {
    $global:mockVmTest_taskStarted = $true
    $reports = Join-Path $global:mockVmTest_guest $global:mockVmTest_reportDirectory
    New-Item -ItemType Directory -Path $reports | Out-Null
    'guest console log' | Set-Content -LiteralPath (Join-Path $global:mockVmTest_guest 'reports\stdout.log')
    if ($global:mockVmTest_writeProof) {
        'test evidence' | Set-Content -LiteralPath (Join-Path $reports $global:mockVmTest_proofFile)
    }
    if ($global:mockVmTest_state -eq 'failed') { 'test image' | Set-Content -LiteralPath (Join-Path $reports 'failure.png') }
    if ($global:mockVmTest_state -and -not $global:mockVmTest_deferReport) { Write-MockGuestStatus }
}
function Write-MockGuestStatus {
    @{ suite = $global:mockVmTest_suite; state = $global:mockVmTest_state; exitCode = $global:mockVmTest_guestExit; message = 'guest result'
       reportDirectory = $global:mockVmTest_reportDirectory; stdout = 'reports/stdout.log'; stderr = 'reports/stderr.log' } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $global:mockVmTest_guest 'run.json')
}
function Get-ScheduledTask($TaskName) {
    $state = if ($global:mockVmTest_deferReport -and -not $global:mockVmTest_pendingPollSeen) { 'Running' } else { 'Ready' }
    [pscustomobject]@{ State = $state }
}
function Get-ScheduledTaskInfo($TaskName) {
    $lastRun = if ($global:mockVmTest_taskStarted) { [datetime]'2026-11-22' } else { [datetime]'2000-01-01' }
    [pscustomobject]@{ LastRunTime = $lastRun; LastTaskResult = $global:mockVmTest_guestExit }
}
function Stop-ScheduledTask($TaskName) { throw 'A finished mock task was stopped' }
function Unregister-ScheduledTask($TaskName, [switch]$Confirm) { $global:mockVmTest_taskRemoved = $true }

$hostArguments = @{ Suite = $global:mockVmTest_suite }
if ($${exerciseCredentialCache}) { $hostArguments.SaveCredential = $true }
else { $hostArguments.Credential = $credential }
$failure = ''
try { & ${quote(script)} @hostArguments } catch { $failure = $_.Exception.Message }
$expected = ${quote(scenario.error)}
if (($expected -and $failure -notlike "*$expected*") -or (-not $expected -and $failure)) {
    throw "Unexpected host result: $failure"
}
if (-not ($global:mockVmTest_taskStarted -and $global:mockVmTest_taskRemoved -and $global:mockVmTest_sessionRemoved)) { throw 'Guest task or session was not cleaned up' }
$report = Get-ChildItem -LiteralPath (Join-Path $global:mockVmTest_root 'workspace\artifacts\windows-vm') -Directory
if (-not (Test-Path -LiteralPath (Join-Path $report.FullName 'reports\stdout.log'))) { throw 'Guest logs did not return to the host' }
if ($global:mockVmTest_state -eq 'failed' -and -not (Test-Path -LiteralPath (Join-Path (Join-Path $report.FullName $global:mockVmTest_reportDirectory) 'failure.png'))) {
    throw 'Guest screenshot did not return to the host'
}
if ($global:mockVmTest_state -and -not (Test-Path -LiteralPath (Join-Path $report.FullName 'run.json'))) { throw 'Guest status did not return to the host' }
if ($global:mockVmTest_deferReport -and -not $global:mockVmTest_pendingPollSeen) { throw 'The pending guest status was not exercised' }
if ($${exerciseCredentialCache}) {
    $cache = [IO.File]::ReadAllText($global:mockVmTest_cachePath)
    if ($cache.Contains($credential.GetNetworkCredential().Password)) { throw 'The guest cache contains a plaintext password' }
    $saved = Import-Clixml -LiteralPath $global:mockVmTest_cachePath
    if ($saved -isnot [pscredential] -or $saved.UserName -cne $credential.UserName -or
        $saved.GetNetworkCredential().Password -cne $credential.GetNetworkCredential().Password) {
        throw 'The initial guest credentials did not round-trip through CLIXML'
    }
    if ($global:mockVmTest_credentialPrompts -ne 1) { throw 'Saving guest credentials must prompt once' }

    function Assert-RejectedConnection([hashtable]$Arguments, [pscredential]$ExpectedCredential, [int]$ExpectedPrompts) {
        $global:mockVmTest_expectedCredential = $ExpectedCredential
        $failure = ''
        try { & ${quote(script)} -Suite PreviewDiagnostics @Arguments } catch { $failure = $_.Exception.Message }
        if ($failure -notlike '*Mock guest refused the selected credentials*') { throw "Unexpected connection result: $failure" }
        if ($global:mockVmTest_credentialPrompts -ne $ExpectedPrompts) { throw 'Unexpected number of guest credential prompts' }
        if ([IO.File]::ReadAllText($global:mockVmTest_cachePath) -cne $cache) { throw 'A rejected connection changed the guest cache' }
    }

    $global:mockVmTest_cacheMustBeAbsent = $false
    $global:mockVmTest_rejectConnection = $true
    Assert-RejectedConnection @{} $credential 1
    $override = [pscredential]::new('override-user', [Net.NetworkCredential]::new('', 'override-fixture-password').SecurePassword)
    Assert-RejectedConnection @{ Credential = $override } $override 1
    $global:mockVmTest_promptCredential = $override
    Assert-RejectedConnection @{ SaveCredential = $true } $override 2
} elseif ($global:mockVmTest_credentialPrompts -ne 0 -or (Test-Path -LiteralPath $global:mockVmTest_cachePath)) {
    throw 'An explicit one-run credential must neither prompt nor save'
}
'verified VM test result and artifacts'
`);
    } finally {
      fs.rmSync(temporary, { recursive: true, force: true });
    }
  });
  }
}
