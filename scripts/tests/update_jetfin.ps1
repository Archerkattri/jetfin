# Offline regression suite for scripts/update-jetfin.ps1.
# Network, registry, prompt and installer processes are mocked; no UAC, server or MSI runs.
if ($env:OS -ne 'Windows_NT') { return }
$ErrorActionPreference = 'Stop'
$updater = Resolve-Path (Join-Path $PSScriptRoot '../update-jetfin.ps1')
$fixture = Join-Path ([IO.Path]::GetTempPath()) ("jetfin update test " + [guid]::NewGuid().ToString("N"))
$null = New-Item -ItemType Directory -Path $fixture
$savedEnv = @{}
foreach ($name in 'TEMP', 'TMP', 'PROCESSOR_ARCHITECTURE', 'PROCESSOR_ARCHITEW6432') {
    $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name)
}
$global:apiLatest = 'https://api.github.com/repos/Archerkattri/jetfin/releases/latest'
$global:apiList = 'https://api.github.com/repos/Archerkattri/jetfin/releases?per_page=20'
$global:cases = 0

function Get-Sha256Hex {
    param([byte[]]$Bytes)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return ([BitConverter]::ToString($sha.ComputeHash($Bytes))).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

function Get-ItemProperty {
    param([string]$Path, $ErrorAction)
    if ($Path -like 'HKLM:*') { return $global:machineEntries }
    if ($Path -like 'HKCU:*') { return $global:userEntries }
    return @()
}

function Invoke-RestMethod {
    param([string]$Uri, $Headers)
    if (-not $global:apiResponses.ContainsKey($Uri)) { throw "Unexpected API request: $Uri" }
    return $global:apiResponses[$Uri]
}

function Invoke-WebRequest {
    param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing)
    $global:downloadCalls.Add($Uri)
    if (-not $global:downloadPayloads.ContainsKey($Uri)) { throw "Unexpected download: $Uri" }
    [IO.File]::WriteAllBytes($OutFile, [byte[]]$global:downloadPayloads[$Uri])
}

function Start-Process {
    param($FilePath, $ArgumentList, $Verb, [switch]$Wait, [switch]$PassThru, $WindowStyle)
    $global:processCalls.Add([pscustomobject]@{
        Path = $FilePath
        Arguments = @($ArgumentList)
        Verb = $Verb
        Waited = [bool]($Wait -and $PassThru)
    })
    if ($Wait) { return [pscustomobject]@{ ExitCode = $global:installerExit } }
}

function Read-Host {
    param([string]$Prompt)
    $global:promptCalls.Add($Prompt)
    return $global:promptAnswer
}

function Assert-True {
    param($Condition, [string]$Message)
    if (-not $Condition) { throw "FAIL: $Message" }
}

function Assert-Equal {
    param($Actual, $Expected, [string]$Message)
    if ($Actual -ne $Expected) { throw "FAIL: $Message (expected '$Expected', got '$Actual')" }
}

function Reset-Case {
    $global:apiResponses = @{}
    $global:downloadPayloads = @{}
    $global:downloadCalls = New-Object System.Collections.Generic.List[string]
    $global:processCalls = New-Object System.Collections.Generic.List[object]
    $global:promptCalls = New-Object System.Collections.Generic.List[string]
    $global:promptAnswer = ''
    $global:installerExit = 0
    $global:machineEntries = @()
    $global:userEntries = @()
    $env:PROCESSOR_ARCHITECTURE = 'AMD64'
    $env:PROCESSOR_ARCHITEW6432 = ''
}

function Set-Installed {
    param(
        [ValidateSet('user', 'machine', 'none')][string]$Scope = 'user',
        [string]$Version = '1.0.15',
        [string]$ProductCode = '{11111111-1111-1111-1111-111111111111}',
        [string]$Location = 'C:\Users\fixture\AppData\Local\Programs\Jellyfin Kattri'
    )
    $entry = [pscustomobject]@{
        DisplayName = 'Jetfin'
        DisplayVersion = $Version
        InstallLocation = $Location
        PSChildName = $ProductCode
    }
    if ($Scope -eq 'machine') { $global:machineEntries = @($entry); $global:userEntries = @() }
    elseif ($Scope -eq 'user') { $global:machineEntries = @(); $global:userEntries = @($entry) }
    else { $global:machineEntries = @(); $global:userEntries = @() }
}

function New-FakeRelease {
    param(
        [string]$Tag,
        [byte[]]$Payload,
        [switch]$Draft,
        [switch]$Prerelease,
        [string]$ChecksumText,
        [string]$AssetName,
        [string]$Prefix = 'JellyfinKattri',
        [string]$Arch = 'x64'
    )
    if (-not $Payload) { $Payload = [Text.Encoding]::UTF8.GetBytes('fixture msi') }
    $version = $Tag.TrimStart('v')
    if (-not $AssetName) { $AssetName = "$Prefix-$version-$Arch.msi" }
    $base = "https://github.com/Archerkattri/jetfin/releases/download/$Tag"
    $asset = [pscustomobject]@{ name = $AssetName; browser_download_url = "$base/$AssetName" }
    $checksumAsset = [pscustomobject]@{ name = "$AssetName.sha256"; browser_download_url = "$base/$AssetName.sha256" }
    if (-not $PSBoundParameters.ContainsKey('ChecksumText')) {
        $ChecksumText = "$(Get-Sha256Hex $Payload)  $AssetName`n"
    }
    $global:downloadPayloads[$asset.browser_download_url] = $Payload
    $global:downloadPayloads[$checksumAsset.browser_download_url] = [Text.Encoding]::UTF8.GetBytes($ChecksumText)
    return [pscustomobject]@{
        tag_name = $Tag
        draft = [bool]$Draft
        prerelease = [bool]$Prerelease
        assets = @($asset, $checksumAsset)
    }
}

function Invoke-Updater {
    param([hashtable]$Arguments = @{})
    $global:LASTEXITCODE = 0
    $output = ''
    $failed = $false
    try {
        $output = (& $updater @Arguments 2>&1 6>&1 | Out-String)
    } catch {
        $failed = $true
        $output += "`n" + $_.Exception.Message + "`n" + $_.ScriptStackTrace
    }
    $code = if ($failed) { 1 } else { $global:LASTEXITCODE }
    if ($null -eq $code) { $code = 0 }
    return [pscustomobject]@{ Output = $output; Code = [int]$code; Failed = $failed }
}

function Assert-TempClean {
    $leftovers = @(Get-ChildItem -LiteralPath $fixture -Filter 'jetfin-update-*' -Directory -ErrorAction SilentlyContinue)
    Assert-Equal $leftovers.Count 0 'temporary download directory must be removed'
}

try {
    $env:TEMP = $fixture
    $env:TMP = $fixture

    # Installer exit codes and reboot reporting.
    foreach ($exitCode in 0, 3010, 1641, 1603) {
        Reset-Case
        Set-Installed -Scope user -Version '1.0.14'
        $release = New-FakeRelease -Tag 'v1.0.15' -Payload ([Text.Encoding]::UTF8.GetBytes("msi $exitCode"))
        $global:apiResponses[$global:apiLatest] = $release
        $global:installerExit = $exitCode
        $result = Invoke-Updater
        Assert-Equal $global:processCalls.Count 1 "exit code $exitCode expected one installer process; output: $($result.Output)"
        $install = $global:processCalls[0]
        Assert-Equal $global:promptCalls.Count 0 'per-user update must not prompt'
        Assert-Equal $global:processCalls.Count 1 'one installer process expected'
        Assert-True $install.Waited 'installer must wait with PassThru'
        Assert-True ($install.Arguments -contains '/norestart') 'installer must not reboot on its own'
        Assert-True ($install.Arguments -notcontains 'ALLUSERS=1') 'per-user scope must not set ALLUSERS=1'
        Assert-True (-not $install.Verb) 'per-user update must not elevate'
        Assert-True ($install.Arguments -notcontains '/x') 'update must not uninstall automatically'
        Assert-Equal $global:downloadCalls.Count 2 'installer and checksum must be downloaded'
        if ($exitCode -in 0, 3010, 1641) {
            Assert-Equal $result.Code 0 "exit code $exitCode must be accepted"
            Assert-True ($result.Output -match 'Update finished') "exit code $exitCode must report success"
            if ($exitCode -in 3010, 1641) {
                Assert-True ($result.Output -match 'restart is required') "exit code $exitCode must report restart"
            } else {
                Assert-True ($result.Output -notmatch 'restart is required') 'exit code 0 must not report restart'
            }
        } else {
            Assert-Equal $result.Code $exitCode 'failed installer exit code must propagate'
            Assert-True ($result.Output -match 'Update failed') 'failed installer must report failure'
            Assert-True ($result.Output -notmatch 'Update finished') 'failed installer must not claim success'
        }
        Assert-TempClean
        $global:cases++
    }

    # Machine scope requires explicit consent and elevates with ALLUSERS=1.
    Reset-Case
    Set-Installed -Scope machine -Version '1.0.14' -Location 'C:\Program Files\Jellyfin Kattri'
    $global:apiResponses[$global:apiLatest] = New-FakeRelease -Tag 'v1.0.15'
    $global:promptAnswer = ''
    $result = Invoke-Updater
    Assert-Equal $result.Code 1 'declined machine update must fail safely'
    Assert-Equal $global:promptCalls.Count 1 'machine update must ask the user'
    Assert-Equal $global:downloadCalls.Count 0 'declined machine update must not download'
    Assert-Equal $global:processCalls.Count 0 'declined machine update must not launch anything'
    Assert-True ($result.Output -match 'cancelled') 'decline must be explained'
    $global:cases++

    Reset-Case
    Set-Installed -Scope machine -Version '1.0.14' -Location 'C:\Program Files\Jellyfin Kattri'
    $global:apiResponses[$global:apiLatest] = New-FakeRelease -Tag 'v1.0.15'
    $global:promptAnswer = 'y'
    $result = Invoke-Updater
    Assert-Equal $result.Code 0 'accepted machine update should succeed'
    Assert-Equal $global:promptCalls.Count 1 'machine update must ask the user'
    Assert-Equal $global:processCalls.Count 1 'one elevated installer expected'
    $install = $global:processCalls[0]
    Assert-True ($install.Arguments -contains 'ALLUSERS=1') 'machine scope must set ALLUSERS=1'
    Assert-Equal $install.Verb 'RunAs' 'machine scope must request elevation'
    Assert-True $install.Waited 'machine installer must wait with PassThru'
    Assert-True ($install.Arguments -notcontains '/x') 'machine update must not uninstall automatically'
    Assert-True ($install.Path -like '*\System32\msiexec.exe') 'machine update must use msiexec'
    Assert-True ($result.Output -match 'Update finished') 'machine update must report success'
    Assert-TempClean
    $global:cases++

    # Checksum, filename and URL validation must block the installer.
    foreach ($case in @(
        @{ Name = 'mismatch'; Checksum = ('0' * 64) + '  JellyfinKattri-1.0.15-x64.msi'; Match = 'SHA-256 mismatch' },
        @{ Name = 'malformed'; Checksum = 'not-a-checksum'; Match = 'malformed' },
        @{ Name = 'wrong-name'; Checksum = $null; Match = 'names' }
    )) {
        Reset-Case
        Set-Installed -Scope user -Version '1.0.14'
        $payload = [Text.Encoding]::UTF8.GetBytes('checksum fixture')
        $checksum = $case.Checksum
        if ($case.Name -eq 'wrong-name') {
            $checksum = "$(Get-Sha256Hex $payload)  other.msi"
        }
        $global:apiResponses[$global:apiLatest] = New-FakeRelease -Tag 'v1.0.15' -Payload $payload -ChecksumText $checksum
        $result = Invoke-Updater
        Assert-Equal $result.Code 1 "$($case.Name) checksum must fail"
        Assert-True ($result.Output -match [regex]::Escape($case.Match)) "$($case.Name) must explain checksum failure"
        Assert-Equal $global:processCalls.Count 0 "$($case.Name) must not launch the installer"
        Assert-Equal $global:downloadCalls.Count 2 "$($case.Name) should download both files before verifying"
        Assert-TempClean
        $global:cases++
    }

    Reset-Case
    Set-Installed -Scope user -Version '1.0.14'
    $payload = [Text.Encoding]::UTF8.GetBytes('foreign url fixture')
    $release = New-FakeRelease -Tag 'v1.0.15' -Payload $payload
    $release.assets[0].browser_download_url = 'https://example.invalid/JellyfinKattri-1.0.15-x64.msi'
    $global:apiResponses[$global:apiLatest] = $release
    $result = Invoke-Updater
    Assert-Equal $result.Code 1 'foreign asset URL must be refused'
    Assert-Equal $global:downloadCalls.Count 0 'foreign asset URL must not be downloaded'
    Assert-Equal $global:processCalls.Count 0 'foreign asset URL must not launch installer'
    Assert-True ($result.Output -match 'release path') 'foreign URL rejection must be explained'
    $global:cases++

    # Nightly selects the highest SemVer regardless of API order, matching the Rust selector.
    Reset-Case
    Set-Installed -Scope user -Version '1.0.15'
    $nightlyTags = @('v1.0.16-dev.2', 'v1.0.16-dev.9', 'v1.0.16-dev.10', 'v1.0.16-dev.4', 'v1.0.15')
    $releases = @()
    foreach ($tag in $nightlyTags) {
        $releases += New-FakeRelease -Tag $tag -Prerelease:($tag -match '-')
    }
    $releases += New-FakeRelease -Tag 'v9.9.9' -Draft
    $releases += [pscustomobject]@{ tag_name = 'not-semver'; draft = $false; prerelease = $false; assets = @() }
    $releases += [pscustomobject]@{ tag_name = '2.0.0'; draft = $false; prerelease = $false; assets = @() }
    $global:apiResponses[$global:apiList] = @($releases)
    $result = Invoke-Updater -Arguments @{ Channel = 'nightly' }
    Assert-Equal $result.Code 0 'nightly update should succeed'
    Assert-Equal $global:processCalls.Count 1 'nightly update should launch one installer'
    $install = $global:processCalls[0]
    Assert-True (($install.Arguments -join ' ') -match 'JellyfinKattri-1\.0\.16-dev\.10-x64\.msi') 'nightly must select highest numeric prerelease'
    Assert-True ($result.Output -match 'Jetfin 1\.0\.16-dev\.10') 'nightly output must name selected version'
    Assert-TempClean
    $global:cases++

    Reset-Case
    Set-Installed -Scope user -Version '1.0.15'
    $global:apiResponses[$global:apiList] = @(
        (New-FakeRelease -Tag 'v1.0.16-dev.10' -Prerelease),
        (New-FakeRelease -Tag 'v1.0.16')
    )
    $result = Invoke-Updater -Arguments @{ Channel = 'nightly' }
    Assert-Equal $result.Code 0 'nightly stable release should succeed'
    $install = $global:processCalls[0]
    Assert-True (($install.Arguments -join ' ') -match 'JellyfinKattri-1\.0\.16-x64\.msi') 'stable SemVer must outrank its prerelease'
    Assert-TempClean
    $global:cases++

    Reset-Case
    Set-Installed -Scope user -Version '1.0.16-dev.10'
    $global:apiResponses[$global:apiList] = @(
        (New-FakeRelease -Tag 'v1.0.16-dev.10' -Prerelease),
        (New-FakeRelease -Tag 'v1.0.16-dev.9' -Prerelease),
        (New-FakeRelease -Tag 'v1.0.15')
    )
    $result = Invoke-Updater -Arguments @{ Channel = 'nightly' }
    Assert-Equal $result.Code 0 'up-to-date nightly check should succeed'
    Assert-True ($result.Output -match 'already up to date') 'up-to-date nightly must be reported'
    Assert-Equal $global:downloadCalls.Count 0 'up-to-date nightly must not download'
    Assert-Equal $global:processCalls.Count 0 'up-to-date nightly must not install'
    $global:cases++

    Reset-Case
    Set-Installed -Scope user -Version '1.0.16'
    $global:apiResponses[$global:apiList] = @((New-FakeRelease -Tag 'v1.0.16-dev.10' -Prerelease))
    $result = Invoke-Updater -Arguments @{ Channel = 'nightly' }
    Assert-Equal $result.Code 0 'prerelease on same MSI core should be allowed'
    Assert-Equal $global:processCalls.Count 1 'same-core nightly prerelease should install'
    Assert-TempClean
    $global:cases++

    # MSI downgrade is refused with manual instructions, never an automatic uninstall.
    Reset-Case
    Set-Installed -Scope user -Version '1.0.16' -ProductCode '{22222222-2222-2222-2222-222222222222}'
    $global:apiResponses[$global:apiLatest] = New-FakeRelease -Tag 'v1.0.15'
    $result = Invoke-Updater
    Assert-Equal $result.Code 1 'MSI downgrade must fail before launch'
    Assert-True ($result.Output -match 'cannot downgrade in place') 'downgrade must be explained'
    Assert-True ($result.Output -match 'msiexec /x \{22222222-2222-2222-2222-222222222222\}') 'downgrade must name the uninstall command'
    Assert-True ($result.Output -match 'Download and run') 'downgrade must give manual install instructions'
    Assert-Equal $global:downloadCalls.Count 0 'downgrade must not download or auto-uninstall'
    Assert-Equal $global:processCalls.Count 0 'downgrade must not launch msiexec'
    $global:cases++

    # Stable channel guards and DryRun.
    Reset-Case
    Set-Installed -Scope none -Version ''
    $global:apiResponses[$global:apiLatest] = New-FakeRelease -Tag 'v1.0.16-dev.1' -Prerelease
    $result = Invoke-Updater
    Assert-Equal $result.Code 1 'stable channel must reject a prerelease'
    Assert-True ($result.Output -match 'prerelease') 'prerelease rejection must be explained'
    Assert-Equal $global:downloadCalls.Count 0 'rejected prerelease must not download'
    $global:cases++

    Reset-Case
    Set-Installed -Scope user -Version '1.0.14'
    $global:apiResponses[$global:apiLatest] = New-FakeRelease -Tag 'v1.0.15'
    $result = Invoke-Updater -Arguments @{ DryRun = $true }
    Assert-Equal $result.Code 0 'dry run should succeed'
    Assert-True ($result.Output -match 'Jetfin 1\.0\.15') 'dry run must show selected version'
    Assert-Equal $global:downloadCalls.Count 0 'dry run must not download'
    Assert-Equal $global:processCalls.Count 0 'dry run must not install'
    $global:cases++

    Write-Output "PASS $($global:cases) update-jetfin regression cases"
    $global:LASTEXITCODE = 0
} finally {
    foreach ($name in $savedEnv.Keys) { [Environment]::SetEnvironmentVariable($name, $savedEnv[$name]) }
    if ((Test-Path -LiteralPath $fixture) -and
        [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($fixture)) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($fixture) -like 'jetfin update test *') {
        Remove-Item -LiteralPath $fixture -Recurse -Force
    }
}
