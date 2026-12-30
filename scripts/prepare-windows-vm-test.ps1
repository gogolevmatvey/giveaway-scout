[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$StageDirectory,

    [ValidateSet('NativeUi', 'InstallerUi', 'PreviewDiagnostics', 'FanaticalProbe', 'GpuiUi', 'WebView2Diagnostics')]
    [string]$Suite = 'NativeUi',

    [string]$Setup,
    [switch]$StoreControlsOnly,
    [switch]$SteamNewsOnly,
    [switch]$AutoCleanupOnly,
    [switch]$EpicWarningsOnly,
    [switch]$ScrollbarsOnly,
    [switch]$TaskbarAttentionOnly,
    [string]$GogProfile,
    [string]$RuntimeTestExe
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (($Suite -eq 'WebView2Diagnostics') -ne [bool]$RuntimeTestExe) {
    throw 'Specify -RuntimeTestExe only and always for WebView2Diagnostics.'
}
if ($SteamNewsOnly -and ($Suite -ne 'GpuiUi' -or $StoreControlsOnly -or $AutoCleanupOnly -or $EpicWarningsOnly -or $ScrollbarsOnly -or $TaskbarAttentionOnly -or $GogProfile)) {
    throw 'Select only the GpuiUi Steam News scenario.'
}
if ($AutoCleanupOnly -and ($Suite -ne 'GpuiUi' -or $StoreControlsOnly -or $EpicWarningsOnly -or $ScrollbarsOnly -or $TaskbarAttentionOnly -or $GogProfile)) {
    throw 'Select only the GpuiUi auto cleanup scenario.'
}
if ($TaskbarAttentionOnly -and ($Suite -ne 'GpuiUi' -or $StoreControlsOnly -or $EpicWarningsOnly -or $ScrollbarsOnly -or $GogProfile)) {
    throw 'Select only the GpuiUi taskbar scenario.'
}
if ($ScrollbarsOnly -and ($Suite -ne 'GpuiUi' -or $StoreControlsOnly -or $EpicWarningsOnly -or $GogProfile)) {
    throw 'Select only the GpuiUi scrollbar scenario.'
}
if ($EpicWarningsOnly -and ($Suite -ne 'GpuiUi' -or $StoreControlsOnly -or $GogProfile)) {
    throw 'Select only the GpuiUi Epic warning scenario.'
}

function Invoke-Checked([string]$Executable, [string[]]$ToolArguments) {
    & $Executable @ToolArguments
    if ($LASTEXITCODE -ne 0) {
        throw "$(Split-Path -Leaf $Executable) failed with exit code $LASTEXITCODE."
    }
}

function Copy-StagedFile([string]$Source, [string]$Destination) {
    $parentDirectory = Split-Path -Parent $Destination
    New-Item -ItemType Directory -Path $parentDirectory -Force | Out-Null
    Copy-Item -LiteralPath $Source -Destination $Destination
}

function Copy-DotnetRuntime([string]$Dotnet, [string]$RuntimeConfig, [string]$Destination) {
    $dotnetHome = Split-Path -Parent $Dotnet
    Copy-StagedFile $Dotnet (Join-Path $Destination 'dotnet.exe')
    $hostVersions = Join-Path $dotnetHome 'host\fxr'
    $hostVersion = Get-ChildItem -LiteralPath $hostVersions -Directory |
        Where-Object { $_.Name -match '^10\.0\.\d+$' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'hostfxr.dll')) } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
    if (-not $hostVersion) {
        throw "The x64 .NET 10 hostfxr.dll was not found in $hostVersions."
    }
    Copy-StagedFile (Join-Path $hostVersion.FullName 'hostfxr.dll') (Join-Path $Destination "host\fxr\$($hostVersion.Name)\hostfxr.dll")

    $options = (Get-Content -LiteralPath $RuntimeConfig -Raw | ConvertFrom-Json).runtimeOptions
    $frameworks = if ($options.PSObject.Properties['frameworks']) { $options.frameworks } else { $options.framework }
    foreach ($framework in $frameworks) {
        $frameworkVersions = Join-Path $dotnetHome "shared\$($framework.name)"
        $minimumVersion = [version]$framework.version
        $runtime = Get-ChildItem -LiteralPath $frameworkVersions -Directory |
            Where-Object { $_.Name -match '^10\.0\.\d+$' -and [version]$_.Name -ge $minimumVersion } |
            Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
        if (-not $runtime) {
            throw "$($framework.name) $minimumVersion or a newer .NET 10 patch version is required."
        }
        $frameworkDestination = Join-Path $Destination "shared\$($framework.name)"
        New-Item -ItemType Directory -Path $frameworkDestination -Force | Out-Null
        Copy-Item -LiteralPath $runtime.FullName -Destination $frameworkDestination -Recurse
    }
}

if ($env:OS -ne 'Windows_NT' -or -not [Environment]::Is64BitProcess) {
    throw 'Run VM test preparation in 64-bit Windows PowerShell.'
}
if ($StageDirectory -notmatch '^[a-zA-Z]:[\\/]') {
    throw 'StageDirectory must be an absolute local path.'
}
if ($Suite -eq 'InstallerUi') {
    if ($Setup -notmatch '^[a-zA-Z]:[\\/]' -or [IO.Path]::GetExtension($Setup) -ne '.exe' -or
        -not (Test-Path -LiteralPath $Setup -PathType Leaf)) {
        throw 'InstallerUi requires -Setup with the absolute path of an existing setup EXE.'
    }
} elseif ($Setup) {
    throw 'Setup is used only with InstallerUi.'
}

$stage = [IO.Path]::GetFullPath($StageDirectory)
if ($stage -eq [IO.Path]::GetPathRoot($stage)) {
    throw 'StageDirectory cannot be a drive root.'
}
$stage = $stage.TrimEnd('\', '/')
if (Test-Path -LiteralPath $stage) {
    $stageItem = Get-Item -LiteralPath $stage -Force
    if (-not $stageItem.PSIsContainer -or ($stageItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-ChildItem -LiteralPath $stage -Force | Select-Object -First 1)) {
        throw "Use a new or empty stage directory: $stage"
    }
}
New-Item -ItemType Directory -Path $stage -Force | Out-Null

$repository = Split-Path -Parent $PSScriptRoot
$desktop = Join-Path $repository 'src\GiveawayScout.Desktop'
if ($Suite -eq 'WebView2Diagnostics') {
    # Require the exact Cargo test artefact, not the newest binary from a previous build.
    $target = Join-Path $desktop 'src-tauri\target-windows-x64-next'
    $binary = Get-Item -LiteralPath $RuntimeTestExe
    if ($binary.PSIsContainer -or ($binary.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $binary.Name -cnotmatch '^giveaway_scout_runtime-([0-9a-f]{16})\.exe$') {
        throw 'Expected the Windows runtime test executable produced by Cargo.'
    }
    # The per-package build layout places test binaries in a hash-specific out directory.
    $hash = $Matches[1]
    $allowed = @('debug', 'x86_64-pc-windows-msvc\debug') | ForEach-Object {
        $base = Join-Path $target $_
        Join-Path $base 'deps'
        Join-Path $base "build\giveaway-scout-runtime\$hash\out"
    }
    if ($binary.DirectoryName -notin $allowed) {
        throw 'Unexpected runtime test location in target-windows-x64-next.'
    }
    for ($item = $binary.Directory; $item -and $item.FullName -ine $repository; $item = $item.Parent) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected link in the runtime test path.' }
    }
    Copy-StagedFile $binary.FullName (Join-Path $stage 'webview2-test.exe')
    return
}
if ($Suite -eq 'GpuiUi') {
    $target = Join-Path $desktop 'src-tauri\target-windows-x64-next'
    # Separate test binaries from the installer inputs.
    $app = Join-Path $target 'debug\giveaway-scout.exe'
    $cli = Join-Path $target 'release\giveaway-scout-cli.exe'
    Copy-StagedFile $app (Join-Path $stage 'giveaway-scout.exe')
    if ($StoreControlsOnly -or $SteamNewsOnly -or $AutoCleanupOnly -or $EpicWarningsOnly -or $ScrollbarsOnly -or $TaskbarAttentionOnly -or $GogProfile) {
        # Targeted checks never stage release binaries or run benchmarks.
        foreach ($file in 'measure-guest.ps1', 'Capture.cs', 'screens.ps1') {
            Copy-StagedFile (Join-Path $PSScriptRoot "gpui\$file") (Join-Path $stage $file)
        }
        if ($TaskbarAttentionOnly) {
            foreach ($file in 'TaskbarCapture.cs', 'taskbar-guest.ps1') {
                Copy-StagedFile (Join-Path $PSScriptRoot "gpui\$file") (Join-Path $stage $file)
            }
        } elseif ($SteamNewsOnly) {
            New-Item -ItemType File -Path (Join-Path $stage 'steam-news.flag') | Out-Null
        } elseif ($AutoCleanupOnly) {
            Copy-StagedFile (Join-Path $target 'debug\giveaway-scout-cli.exe') (Join-Path $stage 'giveaway-scout-cli.exe')
            New-Item -ItemType File -Path (Join-Path $stage 'auto-cleanup.flag') | Out-Null
        } elseif ($GogProfile) {
            # Only the closed test fixture is transferable. Never copy a live profile.
            $fixture = Get-Item -LiteralPath $GogProfile
            if ($StoreControlsOnly -or $fixture.PSIsContainer -or $fixture.Extension -ne '.db' -or
                !$fixture.FullName.StartsWith("$repository\artifacts\", [StringComparison]::OrdinalIgnoreCase) -or
                ($fixture.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                (Test-Path -LiteralPath "$($fixture.FullName)-wal")) {
                throw 'Expected a standalone GOG test database under artifacts.'
            }
            Copy-StagedFile $fixture.FullName (Join-Path $stage 'memoria.db')
            Copy-StagedFile (Join-Path $target 'debug\giveaway-scout-cli.exe') (Join-Path $stage 'giveaway-scout-cli.exe')
        } elseif ($ScrollbarsOnly) {
            New-Item -ItemType File -Path (Join-Path $stage 'scrollbars.flag') | Out-Null
        } elseif ($EpicWarningsOnly) {
            New-Item -ItemType File -Path (Join-Path $stage 'epic-warnings.flag') | Out-Null
        } else {
            New-Item -ItemType File -Path (Join-Path $stage 'store-controls.flag') | Out-Null
        }
        return
    }
    Copy-StagedFile (Join-Path $target 'release\giveaway-scout.exe') (Join-Path $stage 'giveaway-scout-release.exe')
    foreach ($file in 'measure-guest.ps1', 'Capture.cs', 'screens.ps1', 'perf-guest.ps1') {
        Copy-StagedFile (Join-Path $PSScriptRoot "gpui\$file") (Join-Path $stage $file)
    }
    Invoke-Checked 'node.exe' @((Join-Path $PSScriptRoot 'gpui\seed.cjs'), $stage, $cli)
    return
}
if ($Suite -eq 'FanaticalProbe') {
    # The diagnostic is built separately under the same Cargo storage guard.
    # It needs neither WebDriver nor the desktop app or a copy of its profile.
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else {
        Join-Path $desktop 'src-tauri\target-windows-x64-next'
    }
    if ($target -notmatch '^[A-Za-z]:[\\/]') { throw 'Use an absolute local CARGO_TARGET_DIR.' }
    $probe = @('debug\examples', 'x86_64-pc-windows-msvc\debug\examples') | ForEach-Object {
        $candidate = Join-Path $target "$_\fanatical_probe.exe"
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { Get-Item -LiteralPath $candidate }
    } | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    if (-not $probe) {
        throw "Build giveaway-scout-runtime --example fanatical_probe --features fanatical-diagnostics in $target first."
    }
    Copy-StagedFile $probe.FullName (Join-Path $stage 'fanatical_probe.exe')
    Write-Output "Prepared FanaticalProbe from $($probe.FullName)"
    return
}
$guestDesktop = Join-Path $stage 'src\GiveawayScout.Desktop'
$dotnet = Join-Path $env:ProgramFiles 'dotnet\dotnet.exe'
if (-not (Test-Path -LiteralPath $dotnet -PathType Leaf)) {
    throw 'The x64 .NET 10 SDK is required on the host.'
}

$harness = if ($Suite -eq 'InstallerUi') { 'GiveawayScout.InstallerUi' } else { 'GiveawayScout.WindowsUi' }
$harnessPath = "tests\$harness"
$harnessProject = Join-Path $repository "$harnessPath\$harness.csproj"
$harnessOutput = "$harnessPath\bin\Debug\net10.0-windows"
$buildDirectory = $stage + '-host-build'
if (Test-Path -LiteralPath $buildDirectory) {
    throw "Use a fresh stage path. Its sibling build directory already exists: $buildDirectory"
}

Push-Location -LiteralPath $repository
try {
    Invoke-Checked $dotnet @('restore', $harnessProject, '--locked-mode', '--nologo', '--artifacts-path', $buildDirectory)
    Invoke-Checked $dotnet @('build', $harnessProject, '--configuration', 'Debug', '--no-restore',
        '--nologo', '-warnaserror', '--artifacts-path', $buildDirectory)
} finally {
    Pop-Location
}

$harnessSource = Join-Path $buildDirectory "bin\$harness\debug"
$harnessDestination = Join-Path $stage $harnessOutput
New-Item -ItemType Directory -Path $harnessDestination -Force | Out-Null
foreach ($file in Get-ChildItem -LiteralPath $harnessSource -File) {
    if ($file.Extension -eq '.dll' -or $file.Name -in @("$harness.deps.json", "$harness.runtimeconfig.json")) {
        Copy-Item -LiteralPath $file.FullName -Destination $harnessDestination
    }
}
$harnessRuntimes = Join-Path $harnessSource 'runtimes'
if (Test-Path -LiteralPath $harnessRuntimes -PathType Container) {
    Copy-Item -LiteralPath $harnessRuntimes -Destination $harnessDestination -Recurse
}
$dependencies = Get-Content -LiteralPath (Join-Path $harnessDestination "$harness.deps.json") -Raw | ConvertFrom-Json
$target = $dependencies.targets.PSObject.Properties[$dependencies.runtimeTarget.name].Value
foreach ($package in $target.PSObject.Properties | Where-Object Name -Like 'System.Management/*') {
    $runtimeTargets = $package.Value.PSObject.Properties['runtimeTargets']
    if (-not $runtimeTargets) { continue }
    foreach ($asset in $runtimeTargets.Value.PSObject.Properties | Where-Object Name -Like 'runtimes/win/*/System.Management.dll') {
        if (-not (Test-Path -LiteralPath (Join-Path $harnessDestination $asset.Name) -PathType Leaf)) {
            throw "The staged $harness is missing the Windows runtime dependency $($asset.Name)."
        }
    }
}
Copy-DotnetRuntime $dotnet (Join-Path $harnessSource "$harness.runtimeconfig.json") (Join-Path $stage 'tools\dotnet')

if ($Suite -eq 'InstallerUi') {
    # The harness expects the repository layout, even in a portable bundle.
    Copy-StagedFile (Join-Path $desktop 'package.json') (Join-Path $guestDesktop 'package.json')
    Copy-Item -LiteralPath $Setup -Destination (Join-Path $stage 'setup.exe')
    Write-Output "Prepared InstallerUi bundle at $stage"
    return
}

$node = (Get-Command node.exe -CommandType Application | Select-Object -First 1).Source
$nodeArchitecture = & $node -p "process.platform + ' ' + process.arch"
if ($LASTEXITCODE -ne 0 -or $nodeArchitecture -ne 'win32 x64') {
    throw 'Windows x64 Node.js is required on the host.'
}

Push-Location -LiteralPath $desktop
try {
    Invoke-Checked $node @('scripts/build-native-ui.mjs')
} finally {
    Pop-Location
}

$appPath = '.tools\ui-tests\app\giveaway-scout.exe'
$builtApp = Join-Path $repository $appPath
$appMarker = Get-Content -LiteralPath "$builtApp.json" -Raw | ConvertFrom-Json
if ($appMarker.kind -ne 'isolated-ui-tests-v1' -or $appMarker.sha256 -ne (Get-FileHash -LiteralPath $builtApp -Algorithm SHA256).Hash) {
    throw 'The test application does not match its marker and SHA256.'
}
Copy-StagedFile $builtApp (Join-Path $stage $appPath)
Copy-StagedFile "$builtApp.json" ((Join-Path $stage $appPath) + '.json')

if ($Suite -eq 'PreviewDiagnostics') {
    # The native preview observer never connects WebDriver or enables renderer
    # accessibility. Guest Node.js and its dependency tree are unnecessary.
    Write-Output "Prepared PreviewDiagnostics bundle at $stage"
    return
}

Copy-StagedFile $node (Join-Path $stage 'tools\node\node.exe')
$pnpm = (Get-Command pnpm.cmd -CommandType Application | Select-Object -First 1).Source

foreach ($file in @(
    'package.json',
    'pnpm-lock.yaml',
    'pnpm-workspace.yaml',
    'patches\domutils@4.1.2.patch',
    'scripts\run-native-ui.mjs',
    'scripts\windows-ui-toolchain.mjs',
    'src-tauri\tauri.ui-tests.conf.json',
    'tests\ui\native.wdio.mjs',
    'tests\ui\native-app.mjs',
    'tests\ui\history-ui.mjs'
)) {
    Copy-StagedFile (Join-Path $desktop $file) (Join-Path $guestDesktop $file)
}

# Hoisting with copies avoids pnpm store links that would still target the host.
$storeDirectory = Join-Path $repository '.tools\vm-test-pnpm-store'
Push-Location -LiteralPath $guestDesktop
try {
    Invoke-Checked $pnpm @('install', '--frozen-lockfile', '--prefer-offline', '--ignore-scripts',
        '--config.node-linker=hoisted', '--config.package-import-method=copy', '--store-dir', $storeDirectory)
} finally {
    Pop-Location
}
$linkedDependency = Get-ChildItem -LiteralPath (Join-Path $guestDesktop 'node_modules') -Recurse -Force -Attributes ReparsePoint |
    Select-Object -First 1
if ($linkedDependency) {
    throw "A staged dependency is a reparse point: $($linkedDependency.FullName)"
}
Write-Output "Prepared NativeUi bundle at $stage"
