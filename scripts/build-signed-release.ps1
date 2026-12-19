#Requires -Version 7.4
# Run inside Invoke-GiveawayBuild.ps1 -Project Scout -Run. No publication.
[CmdletBinding(DefaultParameterSetName='Build')]
param(
    [Parameter(ParameterSetName='Build')][switch]$SkipTests,
    [Parameter(ParameterSetName='Build')][switch]$PrepareOnly,
    [Parameter(Mandatory, ParameterSetName='Sign')][string]$PreparedDirectory,
    [Parameter(Mandatory, ParameterSetName='Sign')][ValidatePattern('^[0-9a-f]{64}$')][string]$ReceiptSha256,
    [string]$BridgeDirectory,
    [string]$PreviousVersion = '1.4.0',
    [string]$NotesEn,
    [string]$NotesRu
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-StrictMode -Version Latest
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$desktop = Join-Path $root 'src\GiveawayScout.Desktop'
$tauri = Join-Path $desktop 'src-tauri'
$target = Join-Path $tauri 'target-windows-x64-next'
$config = Join-Path $tauri 'release-windows-updater.conf.json'
$signing = Join-Path $env:LOCALAPPDATA 'GiveawayScoutSigning'
$public = Join-Path $signing 'updater-slh-dsa.pub'
$oldPublic = Join-Path $signing 'updater.key.pub'
$version = (Get-Content -Raw -LiteralPath "$tauri\tauri.conf.json" | ConvertFrom-Json).version
$setupName = "Giveaway Scout_${version}_x64-setup.exe"
$hosted = $setupName.Replace(' ', '.')
$commit = git -C $root rev-parse HEAD
if ($version -cnotmatch '^\d+\.\d+\.\d+$' -or [version]$version -lt [version]'1.5.0') { throw 'Expected a stable version >= 1.5.0.' }
if (git -C $root status --porcelain --untracked-files=normal) { throw 'Commit the reviewed release sources locally first.' }

function Get-ScoutHash([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
function Confirm-ScoutHash([string]$Path, [string]$Expected) {
    if ((Get-ScoutHash $Path) -cne $Expected) { throw "File changed: $Path" }
}
function Write-ScoutJson([string]$Path, $Value) {
    $stream = [IO.File]::Open($Path, 'CreateNew', 'Write', 'None')
    try { $stream.Write([Text.Encoding]::UTF8.GetBytes(($Value | ConvertTo-Json -Depth 10))) }
    finally { $stream.Dispose() }
}
function Invoke-TransitionSignature([string]$Package) {
    $processInfo = [Diagnostics.ProcessStartInfo]::new((Get-Command node.exe).Source)
    $processInfo.UseShellExecute = $false
    $processInfo.RedirectStandardInput = $true
    $processInfo.RedirectStandardOutput = $true
    $processInfo.RedirectStandardError = $true
    foreach ($arg in @("$desktop\node_modules\@tauri-apps\cli\tauri.js", 'signer', 'sign', '--private-key-path',
            "$signing\updater.key", '--app-version', '1.5.0', $Package)) {
        $processInfo.ArgumentList.Add($arg)
    }
    foreach ($name in @('TAURI_SIGNING_PRIVATE_KEY','TAURI_SIGNING_PRIVATE_KEY_PATH','TAURI_SIGNING_PRIVATE_KEY_PASSWORD')) {
        [void]$processInfo.Environment.Remove($name)
    }
    $password = Read-Host 'Пароль прежнего ключа Ed25519 для переходного выпуска 1.5.0' -AsSecureString
    try {
        if (!$password.Length) { throw 'Empty password.' }
        $processInfo.Environment['TAURI_SIGNING_PRIVATE_KEY_PASSWORD'] = [Net.NetworkCredential]::new('', $password).Password
        $signerProcess = [Diagnostics.Process]::Start($processInfo)
    } finally {
        [void]$processInfo.Environment.Remove('TAURI_SIGNING_PRIVATE_KEY_PASSWORD')
        $password.Dispose()
    }
    try {
        $signerProcess.StandardInput.Close()
        $outTask = $signerProcess.StandardOutput.BaseStream.CopyToAsync([IO.Stream]::Null)
        $errTask = $signerProcess.StandardError.BaseStream.CopyToAsync([IO.Stream]::Null)
        $signerProcess.WaitForExit()
        [void]$outTask.GetAwaiter().GetResult()
        [void]$errTask.GetAwaiter().GetResult()
        if ($signerProcess.ExitCode -ne 0) { throw 'Tauri Ed25519 signing failed.' }
    } finally { $signerProcess.Dispose() }
}

node "$PSScriptRoot\prepare-github-updates.mjs" --verify $config
$compiled = (Get-Content -LiteralPath $config -Raw | ConvertFrom-Json).plugins.updater.pubkey
if ($compiled -cne [IO.File]::ReadAllText($public).Trim()) { throw 'Embedded SLH-DSA public key mismatch.' }
if (!$PreparedDirectory) {
    if ($env:CARGO_TARGET_DIR -ine $target) { throw 'Use the Scout build wrapper with its default target.' }
    & "$PSScriptRoot\build-windows.ps1" -BuildLabel next -UpdaterConfig $config -DeferUpdaterSigning -SkipTests:$SkipTests
    if (!$? -or $LASTEXITCODE) { throw 'Package build failed.' }
    node "$PSScriptRoot\windows-cargo.mjs" build --release --locked -p giveaway-scout-signer -p giveaway-scout-release-tools
    if ((git -C $root rev-parse HEAD) -cne $commit -or (git -C $root status --porcelain)) { throw 'Release sources changed during build.' }
    $PreparedDirectory = Join-Path $root "artifacts\prepared-$version-$([guid]::NewGuid().ToString('N'))"
    [void](New-Item -ItemType Directory -Path $PreparedDirectory)
    $files = [ordered]@{}
    foreach ($name in @("bundle\nsis\$setupName", 'giveaway-scout.exe', 'giveaway-scout-cli.exe',
            'giveaway-scout-signer.exe', 'giveaway-scout-release.exe')) {
        $leaf = Split-Path $name -Leaf
        [IO.File]::Copy("$target\release\$name", "$PreparedDirectory\$leaf", $false)
        $files[$leaf] = Get-ScoutHash "$PreparedDirectory\$leaf"
    }
    Write-ScoutJson "$PreparedDirectory\build.json" ([ordered]@{version=$version; sourceCommit=$commit; files=$files})
    $ReceiptSha256 = Get-ScoutHash "$PreparedDirectory\build.json"
    Write-Host "Prepared directory: $PreparedDirectory"
    Write-Host "Receipt SHA-256: $ReceiptSha256"
    if ($PrepareOnly) { return }
}
$PreparedDirectory = (Resolve-Path -LiteralPath $PreparedDirectory).Path
$artifacts = Join-Path $root 'artifacts'
if ([IO.Path]::GetDirectoryName($PreparedDirectory) -ine $artifacts -or
    [IO.Path]::GetFileName($PreparedDirectory) -cnotmatch ('^prepared-' + [regex]::Escape($version) + '-[0-9a-f]{32}$')) {
    throw 'Expected a local prepared release directory.'
}
foreach ($item in @($artifacts, $PreparedDirectory, "$PreparedDirectory\build.json")) {
    if ([IO.File]::GetAttributes($item).HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing a redirected build path.'
    }
}
Confirm-ScoutHash "$PreparedDirectory\build.json" $ReceiptSha256
$receipt = Get-Content -LiteralPath "$PreparedDirectory\build.json" -Raw | ConvertFrom-Json -AsHashtable
if ($receipt.version -cne $version -or $receipt.sourceCommit -cne $commit) { throw 'Release version or commit mismatch.' }
foreach ($name in @($setupName, 'giveaway-scout.exe', 'giveaway-scout-cli.exe', 'giveaway-scout-signer.exe', 'giveaway-scout-release.exe')) {
    if ([IO.File]::GetAttributes("$PreparedDirectory\$name").HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing a redirected build file.'
    }
    Confirm-ScoutHash "$PreparedDirectory\$name" $receipt.files[$name]
}
if (!$NotesEn -or !$NotesRu) { throw 'Supply both -NotesEn and -NotesRu text file paths.' }
$en = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $NotesEn).Path).Trim()
$ru = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $NotesRu).Path).Trim()
if (!$en -or !$ru) { throw 'Empty release notes.' }
$attempt = [guid]::NewGuid().ToString('N')
$work = Join-Path $PreparedDirectory "sign-$attempt"
[void](New-Item -ItemType Directory -Path $work)
$setup = Join-Path $work $setupName
[IO.File]::Copy("$PreparedDirectory\$setupName", $setup, $false)
Confirm-ScoutHash $setup $receipt.files[$setupName]
Write-Host "Giveaway Scout $version ($commit), SHA-256 $($receipt.files[$setupName])"
& "$PreparedDirectory\giveaway-scout-signer.exe" sign windows-x86_64 $version $setup
$artifact = [ordered]@{
    target='windows-x86_64'; path=$setupName; signaturePath="$setupName.slh-dsa.sig"
    url="https://github.com/gogolevmatvey/giveaway-scout/releases/download/v$version/$hosted"
}
if ($version -ceq '1.5.0') {
    Invoke-TransitionSignature $setup
    $artifact['legacySignaturePath'] = "$setupName.sig"
}
Confirm-ScoutHash $setup $receipt.files[$setupName]
$now = [DateTimeOffset]::UtcNow
$release = [ordered]@{
    releaseProfile='windows-x64'; version=$version; previousVersion=$PreviousVersion
    pubDate=$now.ToString('o'); notes=$en; notesByLanguage=@{ru=$ru; en=$en}; artifacts=@($artifact)
}
$includeLegacy = $version -ceq '1.5.0'
if (!$includeLegacy) {
    $published = Invoke-RestMethod 'https://api.github.com/repos/gogolevmatvey/giveaway-scout/releases/tags/v1.5.0'
    if ($published.tag_name -cne 'v1.5.0' -or $published.draft -or $published.prerelease -or !$published.published_at) {
        throw 'Missing published transition release.'
    }
    $start = ([DateTimeOffset]$published.published_at).ToUniversalTime()
    $release['bridge'] = @{publishedAt=$start.ToString('o')}
    $includeLegacy = $now -lt $start.AddMonths(1)
    if ($includeLegacy) {
        if (!$BridgeDirectory) { throw 'Supply the frozen 1.5.0 distribution via -BridgeDirectory.' }
        $oldName = 'Giveaway.Scout_1.5.0_x64-setup.exe'
        $digest = ($published.assets | Where-Object name -CEQ 'latest.json').digest
        if ($digest -cnotmatch '^sha256:[0-9a-f]{64}$') { throw 'Missing published manifest digest.' }
        [IO.File]::Copy("$BridgeDirectory\latest.json", "$work\latest.json", $false)
        [IO.File]::Copy("$BridgeDirectory\packages\$oldName", "$work\$oldName", $false)
        $release.bridge['archive'] = @{manifestPath='latest.json'; manifestSha256=$digest.Substring(7); packagePath=$oldName}
    }
}
Write-ScoutJson "$work\release.json" $release
$destination = Join-Path $root "dist\windows-x64-$version-signed-$($commit.Substring(0,12))-$($attempt.Substring(0,8))"
$verifyArgs = @('prepare','--input',"$work\release.json",'--output',"$work\verified",'--public-key',$public)
if ($includeLegacy) {
    $oldHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData(
        [Text.Encoding]::UTF8.GetBytes([IO.File]::ReadAllText($oldPublic).Trim()))).ToLowerInvariant()
    if ($oldHash -cne 'c1348fc61e4c3e36a7933609e3f8c086932e467786735239e5b26bd3208a2260') { throw 'Legacy key mismatch.' }
    $verifyArgs += @('--legacy-public-key', $oldPublic)
}
& "$PreparedDirectory\giveaway-scout-release.exe" @verifyArgs
$verified = "$work\verified"
Confirm-ScoutHash "$verified\packages\$hosted" $receipt.files[$setupName]
$assets = @(Get-ChildItem "$verified\packages" -File) + @(Get-Item "$verified\latest-v2.json")
if ($includeLegacy) { $assets += Get-Item "$verified\latest.json" }
$sums = foreach ($asset in ($assets | Sort-Object Name)) { "$(Get-ScoutHash $asset)  $($asset.Name)" }
[IO.File]::WriteAllLines("$verified\SHA256SUMS.txt", [string[]]$sums)
foreach ($name in @('giveaway-scout.exe','giveaway-scout-cli.exe')) {
    [IO.File]::Copy("$PreparedDirectory\$name", "$verified\$name", $false)
    Confirm-ScoutHash "$verified\$name" $receipt.files[$name]
}
$info = [ordered]@{
    version=$version; sourceCommit=$commit; setupSha256=$receipt.files[$setupName]
    verifierSha256=$receipt.files['giveaway-scout-release.exe']; guiSha256=$receipt.files['giveaway-scout.exe']
    cliSha256=$receipt.files['giveaway-scout-cli.exe']; manifestSha256=(Get-ScoutHash "$verified\latest-v2.json")
    verificationSha256=(Get-ScoutHash "$verified\verification.json"); checksumsSha256=(Get-ScoutHash "$verified\SHA256SUMS.txt")
}
if ($includeLegacy) { $info['legacyManifestSha256'] = Get-ScoutHash "$verified\latest.json" }
Write-ScoutJson "$verified\build-info.json" $info
[void][IO.Directory]::CreateDirectory((Join-Path $root 'dist'))
if (![IO.Path]::GetFullPath($verified).StartsWith("$root\artifacts\", [StringComparison]::OrdinalIgnoreCase) -or
    ![IO.Path]::GetFullPath($destination).StartsWith("$root\dist\", [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Only workspace-local release preparation is permitted.'
}
[IO.Directory]::Move($verified, $destination)
Write-Host "Signatures verified. Local package only, native acceptance still required: $destination"
