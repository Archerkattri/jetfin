# Automated per-user MSI upgrade/rollback smoke for a disposable GitHub-hosted
# Windows runner. It verifies the candidate artifact from the triggering release
# run (same sidecar and member rules as installation-smoke.yml), installs public
# 1.0.15 for the current user, upgrades to the candidate, checks the per-user
# destination, candidate executable hash and retained profile marker, launches
# the app, uninstalls the candidate, reinstalls 1.0.15, verifies the original
# executable and profile settings, launches again, and uninstalls only what this
# script installed. No machine-wide install, elevation, credentials or archive
# access is used.
#
# -SelfTest runs an offline fixture with mocked download, registry, msiexec and
# window-launch commands. It never starts an installer or an application.

[CmdletBinding()]
param(
    [string]$ArtifactRoot,
    [ValidateSet('x64', 'arm64')]
    [string]$Platform = 'x64',
    [string]$SourceCommit,
    [string]$LogDir = 'smoke-logs',
    [string]$PreviousVersion = '1.0.15',
    [switch]$CheckEligibility,
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
$script:SmokeLogPath = $null

function Initialize-LogDir {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { throw 'LogDir must not be empty.' }
    $full = [System.IO.Path]::GetFullPath($Path)
    $null = New-Item -ItemType Directory -Force -Path $full
    return $full
}

function Write-SmokeLog {
    param([string]$Message)
    Write-Host $Message
    if ($null -ne $script:SmokeLogPath) {
        $encoding = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::AppendAllText($script:SmokeLogPath, ($Message + [Environment]::NewLine), $encoding)
    }
}

function Write-LogText {
    param([string]$Path, $Text, [switch]$Append)
    $textValue = if ($Text -is [array]) { $Text -join [Environment]::NewLine } else { [string]$Text }
    $encoding = New-Object System.Text.UTF8Encoding($false)
    if ($Append) {
        [System.IO.File]::AppendAllText($Path, ($textValue + [Environment]::NewLine), $encoding)
    } else {
        [System.IO.File]::WriteAllText($Path, ($textValue + [Environment]::NewLine), $encoding)
    }
}

function ConvertTo-MsiVersion {
    param([string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
    $match = [regex]::Match($Text.Trim(), '^([0-9]+)\.([0-9]+)\.([0-9]+)(?:\.([0-9]+))?$')
    if (-not $match.Success) { return $null }
    $build = 0
    if ($match.Groups[4].Success) { $build = [long]$match.Groups[4].Value }
    return [long[]]@(
        [long]$match.Groups[1].Value,
        [long]$match.Groups[2].Value,
        [long]$match.Groups[3].Value,
        $build
    )
}

function Compare-MsiVersion {
    param([long[]]$A, [long[]]$B)
    for ($i = 0; $i -lt 4; $i++) {
        if ($A[$i] -lt $B[$i]) { return -1 }
        if ($A[$i] -gt $B[$i]) { return 1 }
    }
    return 0
}

function Get-CandidateNameInfo {
    param([string]$Name, [string]$Platform)
    $pattern = '^JellyfinKattri-([0-9]+\.[0-9]+\.[0-9]+(?:\.[0-9]+)?)(?:-[0-9A-Za-z.-]+)?-(x64|arm64)\.msi$'
    $match = [regex]::Match($Name, $pattern)
    if (-not $match.Success) {
        throw "Candidate MSI name is not a recognized release package: $Name"
    }
    if ($match.Groups[2].Value -cne $Platform) {
        throw "Candidate MSI architecture does not match windows-$Platform`: $Name"
    }
    $version = ConvertTo-MsiVersion $match.Groups[1].Value
    if ($null -eq $version) {
        throw "Candidate MSI name has an invalid numeric MSI version: $Name"
    }
    return [pscustomobject]@{
        ReleaseVersion = $match.Groups[1].Value
        MsiVersion = $version
    }
}

function Test-MsiVersionEligibility {
    param([string]$MsiName, [string]$Platform, [string]$PreviousVersion)
    $previous = ConvertTo-MsiVersion $PreviousVersion
    if ($null -eq $previous) {
        throw "Previous release version is not a numeric MSI version: $PreviousVersion"
    }
    $info = Get-CandidateNameInfo -Name $MsiName -Platform $Platform
    $eligible = (Compare-MsiVersion $info.MsiVersion $previous) -gt 0
    return [pscustomobject]@{
        Eligible = $eligible
        Candidate = $info
        PreviousVersion = $previous
    }
}

function Get-SafeArtifactFile {
    param([string]$ArtifactRoot, [string]$RelativePath)
    if ([string]::IsNullOrWhiteSpace($RelativePath) -or $RelativePath.Contains('\') -or
        $RelativePath.Contains(':') -or $RelativePath.StartsWith('/') -or
        $RelativePath -match '(^|/)\.{1,2}(/|$)') {
        throw "Sidecar evidence path is not a safe relative path: $RelativePath"
    }
    $candidate = [System.IO.Path]::GetFullPath((Join-Path $ArtifactRoot ($RelativePath.Replace('/', [System.IO.Path]::DirectorySeparatorChar))))
    $rootPrefix = $ArtifactRoot.TrimEnd([System.IO.Path]::DirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
    if (-not $candidate.StartsWith($rootPrefix, [System.StringComparison]::OrdinalIgnoreCase) -or
        -not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
        throw "Sidecar evidence file is missing or outside the artifact directory: $RelativePath"
    }
    return (Get-Item -LiteralPath $candidate).FullName
}

function Get-VerifiedCandidateArtifact {
    param([string]$ArtifactRoot, [string]$Platform, [string]$SourceCommit)

    if ([string]::IsNullOrWhiteSpace($ArtifactRoot)) { throw 'ArtifactRoot is required.' }
    if ([string]::IsNullOrWhiteSpace($SourceCommit) -or $SourceCommit -notmatch '^[0-9a-fA-F]{40}$') {
        throw 'SourceCommit must be a 40-character commit hash.'
    }
    if (-not (Test-Path -LiteralPath $ArtifactRoot -PathType Container)) {
        throw "Candidate artifact directory is missing: $ArtifactRoot"
    }
    $artifactRoot = (Resolve-Path -LiteralPath $ArtifactRoot).Path
    $msiFiles = @(Get-ChildItem -LiteralPath $artifactRoot -Filter '*.msi' -File)
    if ($msiFiles.Count -ne 1) {
        throw "Expected one MSI from the triggering run; found $($msiFiles.Count)."
    }
    $msi = $msiFiles[0]
    $sidecarFiles = @(Get-ChildItem -LiteralPath $artifactRoot -Filter 'release-native-components.json' -File)
    if ($sidecarFiles.Count -ne 1) {
        throw "Expected one release-native-components.json sidecar; found $($sidecarFiles.Count)."
    }
    $sidecar = Get-Content -LiteralPath $sidecarFiles[0].FullName -Raw | ConvertFrom-Json
    if ($sidecar.target -cne "windows-$Platform" -or
        $sidecar.source_commit -cne $SourceCommit) {
        throw 'Downloaded MSI sidecar target or source commit does not match the triggering release run.'
    }
    $packageRecords = @($sidecar.packages | Where-Object { $_.file -ceq $msi.Name })
    if ($packageRecords.Count -ne 1) {
        throw "Expected one sidecar package record for $($msi.Name); found $($packageRecords.Count)."
    }
    $packageRecord = $packageRecords[0]
    $msiItem = Get-Item -LiteralPath $msi.FullName
    $msiHash = (Get-FileHash -LiteralPath $msi.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($packageRecord.sha256 -notmatch '^[0-9a-fA-F]{64}$' -or
        $packageRecord.sha256.ToLowerInvariant() -ne $msiHash -or
        $packageRecord.size_bytes -ne $msiItem.Length) {
        throw 'Downloaded MSI hash or size does not match its release sidecar.'
    }

    $expectedMemberRoles = @{
        'Jellyfin Kattri/jellyfin-kattri.exe' = 'executable'
        'Jellyfin Kattri/libmpv-2.dll' = 'native'
        'Jellyfin Kattri/LICENSE.txt' = 'license'
        'Jellyfin Kattri/libmpv-NOTICE.txt' = 'license'
        'Jellyfin Kattri/licenses/libmpv/LICENSE.LGPL' = 'license'
        'Jellyfin Kattri/licenses/libmpv/Copyright' = 'license'
        'Jellyfin Kattri/licenses/libmpv/COPYING.LGPLv3' = 'license'
        'Jellyfin Kattri/licenses/libmpv/LICENSE.md' = 'license'
    }
    $expectedMemberEvidence = @{
        'Jellyfin Kattri/jellyfin-kattri.exe' = 'release-validation/executables/jellyfin-kattri.exe'
        'Jellyfin Kattri/libmpv-2.dll' = 'release-validation/native/libmpv-2.dll'
        'Jellyfin Kattri/LICENSE.txt' = 'release-validation/licenses/project/LICENSE'
        'Jellyfin Kattri/libmpv-NOTICE.txt' = 'release-validation/licenses/libmpv/libmpv-NOTICE.txt'
        'Jellyfin Kattri/licenses/libmpv/LICENSE.LGPL' = 'release-validation/licenses/libmpv/LICENSE.LGPL'
        'Jellyfin Kattri/licenses/libmpv/Copyright' = 'release-validation/licenses/libmpv/Copyright'
        'Jellyfin Kattri/licenses/libmpv/COPYING.LGPLv3' = 'release-validation/licenses/libmpv/COPYING.LGPLv3'
        'Jellyfin Kattri/licenses/libmpv/LICENSE.md' = 'release-validation/licenses/libmpv/LICENSE.md'
    }
    $msiMembers = @($sidecar.package_members | Where-Object { $_.package_file -ceq $msi.Name })
    if ($msiMembers.Count -ne $expectedMemberRoles.Count) {
        throw "Expected $($expectedMemberRoles.Count) MSI member claims; found $($msiMembers.Count)."
    }
    $seenMemberPaths = @{}
    $validatedMsiMembers = @()
    foreach ($member in $msiMembers) {
        if ($null -eq $member -or -not $expectedMemberRoles.ContainsKey([string]$member.path) -or
            $member.role -cne $expectedMemberRoles[[string]$member.path] -or
            $member.evidence_file -cne $expectedMemberEvidence[[string]$member.path]) {
            throw 'MSI sidecar contains an unexpected member path or role.'
        }
        if ($seenMemberPaths.ContainsKey([string]$member.path)) { throw 'MSI sidecar repeats a member path.' }
        $seenMemberPaths[[string]$member.path] = $true
        if ($member.sha256 -notmatch '^[0-9a-fA-F]{64}$' -or
            $member.size_bytes -is [bool] -or $member.size_bytes -lt 0) {
            throw "MSI sidecar member has an invalid hash or size: $($member.path)"
        }
        $evidencePath = Get-SafeArtifactFile -ArtifactRoot $artifactRoot -RelativePath ([string]$member.evidence_file)
        $evidenceItem = Get-Item -LiteralPath $evidencePath
        $evidenceHash = (Get-FileHash -LiteralPath $evidencePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($evidenceItem.Length -ne $member.size_bytes -or $evidenceHash -ne $member.sha256.ToLowerInvariant()) {
            throw "MSI member evidence does not match its sidecar: $($member.path)"
        }
        $validatedMsiMembers += $member
    }
    foreach ($expectedPath in $expectedMemberRoles.Keys) {
        if (-not $seenMemberPaths.ContainsKey($expectedPath)) { throw "MSI sidecar is missing member claim: $expectedPath" }
    }

    $executableMember = @($validatedMsiMembers | Where-Object { $_.path -ceq 'Jellyfin Kattri/jellyfin-kattri.exe' })
    if ($executableMember.Count -ne 1) {
        throw 'MSI sidecar is missing the candidate executable member.'
    }
    $memberLines = @($validatedMsiMembers | Sort-Object path | ForEach-Object {
        "Evidence $($_.path) size=$($_.size_bytes) sha256=$($_.sha256.ToLowerInvariant())"
    })

    return [pscustomobject]@{
        ArtifactRoot = $artifactRoot
        MsiPath = $msi.FullName
        MsiName = $msi.Name
        MsiLength = $msiItem.Length
        MsiHash = $msiHash
        Sidecar = $sidecar
        Members = @($validatedMsiMembers | Sort-Object path)
        MemberLines = $memberLines
        ExecutableHash = $executableMember[0].sha256.ToLowerInvariant()
    }
}

function Get-PreviousReleaseArtifact {
    param([string]$Platform, [string]$PreviousVersion, [string]$DestinationDir)
    if ([string]::IsNullOrWhiteSpace($PreviousVersion) -or $PreviousVersion -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "Previous release version is not a numeric MSI version: $PreviousVersion"
    }
    if (-not (Test-Path -LiteralPath $DestinationDir -PathType Container)) {
        throw "Previous release download directory is missing: $DestinationDir"
    }
    $assetName = "JellyfinKattri-$PreviousVersion-$Platform.msi"
    $baseUrl = "https://github.com/Archerkattri/jetfin/releases/download/v$PreviousVersion/"
    $msiUrl = $baseUrl + $assetName
    $checksumUrl = $msiUrl + '.sha256'
    $msiPath = Join-Path $DestinationDir $assetName
    $checksumPath = $msiPath + '.sha256'

    Write-SmokeLog "Downloading public previous release $assetName and checksum."
    Invoke-WebRequest -Uri $checksumUrl -OutFile $checksumPath -UseBasicParsing
    Invoke-WebRequest -Uri $msiUrl -OutFile $msiPath -UseBasicParsing

    $checksumText = [System.IO.File]::ReadAllText($checksumPath).Trim()
    if ($checksumText -match "[\r\n]") { throw 'Previous release checksum file is malformed.' }
    $checksumPattern = '^([0-9a-fA-F]{64})[ \t]+\*?' + [regex]::Escape($assetName) + '$'
    $checksumMatch = [regex]::Match($checksumText, $checksumPattern)
    if (-not $checksumMatch.Success) {
        throw 'Previous release checksum file is malformed or names another file.'
    }
    $expectedHash = $checksumMatch.Groups[1].Value.ToLowerInvariant()
    $actualHash = (Get-FileHash -LiteralPath $msiPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $expectedHash) {
        throw "Previous release MSI SHA-256 mismatch: expected $expectedHash, got $actualHash"
    }
    Write-SmokeLog "Verified previous release MSI $assetName sha256=$actualHash"
    return [pscustomobject]@{
        MsiPath = $msiPath
        ChecksumPath = $checksumPath
        AssetName = $assetName
        Sha256 = $actualHash
    }
}

function Invoke-MsiOperation {
    param(
        [ValidateSet('Install', 'Uninstall')]
        [string]$Operation,
        [string]$MsiPath,
        [string]$LogPath
    )
    if ([string]::IsNullOrWhiteSpace($MsiPath) -or $MsiPath.Contains('"')) {
        throw 'MSI path is invalid for msiexec.'
    }
    if ([string]::IsNullOrWhiteSpace($LogPath) -or $LogPath.Contains('"')) {
        throw 'MSI log path is invalid for msiexec.'
    }
    $resolvedMsi = (Resolve-Path -LiteralPath $MsiPath).Path
    $logFull = [System.IO.Path]::GetFullPath($LogPath)
    $verb = if ($Operation -eq 'Install') { '/i' } else { '/x' }
    $arguments = "$verb `"$resolvedMsi`" /qn /norestart /L*v `"$logFull`""
    $msiexec = Join-Path $env:SystemRoot 'System32\msiexec.exe'
    Write-SmokeLog "$Operation $($resolvedMsi | Split-Path -Leaf) (log: $logFull)"
    $result = Start-Process -FilePath $msiexec -ArgumentList $arguments -Wait -PassThru
    if ($null -eq $result -or $null -eq $result.ExitCode) {
        throw "$Operation did not return a msiexec exit code."
    }
    if ([int]$result.ExitCode -ne 0) {
        throw "$Operation failed with exit code $($result.ExitCode); see $logFull"
    }
}

function Get-JetfinMsiProducts {
    param([ValidateSet(3, 4)][int]$Context)
    # The runner's uninstall registry view can expose per-user products
    # under HKLM. Use MSI's installation context to distinguish the scopes.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    foreach ($product in $installer.ProductsEx('', '', $Context)) {
        $name = $product.InstallProperty('ProductName')
        if ($name -match '^(Jetfin|Jellyfin Kattri)$') {
            $code = $product.GetType().InvokeMember('ProductCode', 'GetProperty', $null, $product, $null)
            if (-not $code) { throw 'Missing MSI product code' }
            [pscustomobject]@{
                DisplayName = $name
                DisplayVersion = $product.InstallProperty('VersionString')
                PSChildName = $code
            }
        }
    }
}

function Get-PerUserJetfinEntries {
    $entries = @(Get-ItemProperty -Path 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue |
        Where-Object { $null -ne $_ -and [string]$_.DisplayName -match '^(Jetfin|Jellyfin Kattri)$' })
    $entries += @(Get-JetfinMsiProducts -Context 3)
    $entries | Sort-Object -Property PSChildName -Unique
}

function Get-MachineJetfinEntries {
    $entries = @(Get-JetfinMsiProducts -Context 4)
    $userCodes = @(Get-JetfinMsiProducts -Context 3 | ForEach-Object { $_.PSChildName })
    foreach ($path in @(
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )) {
        $entries += @(Get-ItemProperty -Path $path -ErrorAction SilentlyContinue |
            Where-Object { $null -ne $_ -and [string]$_.DisplayName -match '^(Jetfin|Jellyfin Kattri)$' -and
                $_.PSChildName -notin $userCodes })
    }
    return @($entries)
}

function Get-EntryProductCode {
    param($Entry)
    if ($null -eq $Entry) { return $null }
    if ($Entry.PSChildName) { return [string]$Entry.PSChildName }
    if ($Entry.PSPath) { return Split-Path -Leaf ([string]$Entry.PSPath) }
    return $null
}

function Get-InstallPaths {
    $installDir = [System.IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'Programs\Jellyfin Kattri'))
    $machineDir = [System.IO.Path]::GetFullPath((Join-Path $env:ProgramFiles 'Jellyfin Kattri'))
    return [pscustomobject]@{
        InstallDir = $installDir
        MachineDir = $machineDir
        ExePath = Join-Path $installDir 'jellyfin-kattri.exe'
        LibmpvPath = Join-Path $installDir 'libmpv-2.dll'
    }
}

function Assert-InstallState {
    param(
        [string]$ExpectedVersion,
        [string]$ExpectedExeHash,
        [string]$Label
    )
    $paths = Get-InstallPaths
    if (Test-Path -LiteralPath $paths.MachineDir) {
        throw "Expected a per-user install but a machine directory exists: $($paths.MachineDir)"
    }
    if (-not (Test-Path -LiteralPath $paths.InstallDir -PathType Container)) {
        throw "$Label install directory is missing: $($paths.InstallDir)"
    }
    if (-not (Test-Path -LiteralPath $paths.ExePath -PathType Leaf)) {
        throw "$Label executable is missing: $($paths.ExePath)"
    }
    if (-not (Test-Path -LiteralPath $paths.LibmpvPath -PathType Leaf)) {
        throw "$Label libmpv is missing: $($paths.LibmpvPath)"
    }
    $userEntries = @(Get-PerUserJetfinEntries)
    if ($userEntries.Count -ne 1) {
        throw "Expected one per-user Jetfin uninstall entry after $Label; found $($userEntries.Count)."
    }
    $machineEntries = @(Get-MachineJetfinEntries)
    if ($machineEntries.Count -ne 0) {
        throw "Per-user smoke unexpectedly registered machine uninstall entries after $Label."
    }
    $expected = ConvertTo-MsiVersion $ExpectedVersion
    $actual = ConvertTo-MsiVersion ([string]$userEntries[0].DisplayVersion)
    if ($null -eq $expected -or $null -eq $actual -or (Compare-MsiVersion $actual $expected) -ne 0) {
        throw "$Label uninstall entry version is '$($userEntries[0].DisplayVersion)', expected '$ExpectedVersion'."
    }
    $productCode = Get-EntryProductCode $userEntries[0]
    if ([string]::IsNullOrWhiteSpace($productCode)) {
        throw "$Label per-user uninstall entry has no product code."
    }
    $exeHash = (Get-FileHash -LiteralPath $paths.ExePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if (-not [string]::IsNullOrWhiteSpace($ExpectedExeHash) -and
        $exeHash -ne $ExpectedExeHash.ToLowerInvariant()) {
        throw "$Label executable hash $exeHash does not match expected $($ExpectedExeHash.ToLowerInvariant())."
    }
    Write-SmokeLog "$Label is per-user at $($paths.InstallDir) version=$ExpectedVersion exe_sha256=$exeHash"
    return [pscustomobject]@{
        InstallDir = $paths.InstallDir
        ExePath = $paths.ExePath
        ExeHash = $exeHash
        ProductCode = $productCode
    }
}

function Assert-CandidateInstalledMembers {
    param($Candidate, [string]$InstallDir)
    $lines = @()
    foreach ($member in $Candidate.Members) {
        $relative = $member.path.Substring('Jellyfin Kattri/'.Length).Replace('/', [System.IO.Path]::DirectorySeparatorChar)
        $installedPath = Join-Path $InstallDir $relative
        if (-not (Test-Path -LiteralPath $installedPath -PathType Leaf)) {
            throw "Upgraded MSI member is missing: $($member.path)"
        }
        $installedItem = Get-Item -LiteralPath $installedPath
        $installedHash = (Get-FileHash -LiteralPath $installedPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($installedItem.Length -ne $member.size_bytes -or $installedHash -ne $member.sha256.ToLowerInvariant()) {
            throw "Installed MSI member differs from candidate sidecar evidence: $($member.path)"
        }
        $line = "Installed $($member.path) size=$($installedItem.Length) sha256=$installedHash"
        $lines += $line
        Write-SmokeLog $line
    }
    return $lines
}

function Assert-InstallRemoved {
    param([string]$Label)
    $paths = Get-InstallPaths
    if (Test-Path -LiteralPath $paths.ExePath) {
        throw "$Label left the executable behind: $($paths.ExePath)"
    }
    if (Test-Path -LiteralPath $paths.LibmpvPath) {
        throw "$Label left libmpv behind: $($paths.LibmpvPath)"
    }
    $userEntries = @(Get-PerUserJetfinEntries)
    if ($userEntries.Count -ne 0) {
        throw "$Label left a per-user uninstall entry behind."
    }
    Write-SmokeLog "$Label removed the per-user files and uninstall entry."
}

function Get-ProfilePaths {
    $configRoot = Join-Path $env:APPDATA 'Jetfin\Jetfin\config'
    $profileDir = Join-Path (Join-Path $configRoot 'profiles') 'default'
    return [pscustomobject]@{
        ProfileDir = [System.IO.Path]::GetFullPath($profileDir)
        MarkerPath = [System.IO.Path]::GetFullPath((Join-Path $profileDir 'upgrade-smoke-marker.txt'))
        SettingsPath = [System.IO.Path]::GetFullPath((Join-Path $profileDir 'settings.toml'))
    }
}

function New-DisposableProfileMarker {
    param([string]$Nonce)
    $paths = Get-ProfilePaths
    $jetfinOrgDir = Join-Path $env:APPDATA 'Jetfin'
    if (Test-Path -LiteralPath $jetfinOrgDir) {
        throw "Refusing to touch an existing Jetfin profile directory: $jetfinOrgDir"
    }
    $null = New-Item -ItemType Directory -Force -Path $paths.ProfileDir
    $markerText = "jetfin-upgrade-rollback-smoke-marker $Nonce`n"
    $settingsText = "schema_version = 3`n[general]`nreduce_motion = false`n# jetfin upgrade rollback smoke marker: $Nonce`n"
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($paths.MarkerPath, $markerText, $encoding)
    [System.IO.File]::WriteAllText($paths.SettingsPath, $settingsText, $encoding)
    $markerHash = (Get-FileHash -LiteralPath $paths.MarkerPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $settingsHash = (Get-FileHash -LiteralPath $paths.SettingsPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-SmokeLog "Created disposable profile marker and settings under $($paths.ProfileDir) marker_sha256=$markerHash settings_sha256=$settingsHash"
    return [pscustomobject]@{
        MarkerPath = $paths.MarkerPath
        SettingsPath = $paths.SettingsPath
        MarkerHash = $markerHash
        SettingsHash = $settingsHash
    }
}

function Assert-ProfileMarkerRetained {
    param([string]$MarkerPath, [string]$SettingsPath, [string]$MarkerHash, [string]$SettingsHash, [string]$Stage)
    if (-not (Test-Path -LiteralPath $MarkerPath -PathType Leaf)) {
        throw "Profile marker is missing $Stage`: $MarkerPath"
    }
    if (-not (Test-Path -LiteralPath $SettingsPath -PathType Leaf)) {
        throw "Profile settings are missing $Stage`: $SettingsPath"
    }
    $actualMarker = (Get-FileHash -LiteralPath $MarkerPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $actualSettings = (Get-FileHash -LiteralPath $SettingsPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualMarker -ne $MarkerHash -or $actualSettings -ne $SettingsHash) {
        throw "Profile marker or settings changed $Stage."
    }
    Write-SmokeLog "Retained dummy profile marker and settings $Stage."
}

function Remove-DisposableProfileMarker {
    param([string]$MarkerPath, [string]$SettingsPath)
    foreach ($file in @($MarkerPath, $SettingsPath)) {
        if (Test-Path -LiteralPath $file -PathType Leaf) {
            Remove-Item -LiteralPath $file -Force
        }
    }
    $paths = Get-ProfilePaths
    $directories = @(
        $paths.ProfileDir,
        (Split-Path -Parent $paths.ProfileDir),
        (Join-Path $env:APPDATA 'Jetfin\Jetfin\config'),
        (Join-Path $env:APPDATA 'Jetfin\Jetfin'),
        (Join-Path $env:APPDATA 'Jetfin')
    )
    foreach ($dir in $directories) {
        if (Test-Path -LiteralPath $dir -PathType Container) {
            $children = @(Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue)
            if ($children.Count -eq 0) {
                Remove-Item -LiteralPath $dir -Force
            }
        }
    }
    Write-SmokeLog 'Removed only the disposable profile marker, settings and empty directories created by this smoke.'
}

function Test-ApplicationWindowHealth {
    param([string]$ExePath, [string]$WorkingDirectory, [string]$LogPrefix)
    $stdout = Join-Path $script:SmokeLogDir "$LogPrefix-stdout.txt"
    $stderr = Join-Path $script:SmokeLogDir "$LogPrefix-stderr.txt"
    $process = Start-Process -FilePath $ExePath -ArgumentList '--window-smoke' `
        -WorkingDirectory $WorkingDirectory -PassThru `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(60)
        do {
            $process.Refresh()
            if ($process.HasExited) { throw "Application exited during $LogPrefix startup with code $($process.ExitCode)" }
            if ($process.MainWindowHandle -ne 0) { break }
            Start-Sleep -Seconds 1
        } while ([DateTime]::UtcNow -lt $deadline)
        if ($process.MainWindowHandle -eq 0) { throw "No application window appeared within 60 seconds during $LogPrefix startup." }
        $title = $process.MainWindowTitle
        $titleDeadline = [DateTime]::UtcNow.AddSeconds(10)
        $expectedTitles = @('Jetfin', 'Jellyfin', 'Jellyfin Kattri')
        while ($title -notin $expectedTitles -and [DateTime]::UtcNow -lt $titleDeadline) {
            Start-Sleep -Milliseconds 250
            $process.Refresh()
            $title = $process.MainWindowTitle
        }
        Write-SmokeLog "Window title ($LogPrefix): $title"
        if ($title -notin $expectedTitles) { throw "Unexpected window title during $LogPrefix startup`: $title" }
        if (-not $process.CloseMainWindow()) { throw "The application refused the normal close request during $LogPrefix startup." }
        if (-not $process.WaitForExit(15000)) { throw "Application did not exit after CloseMainWindow during $LogPrefix startup." }
        $process.Refresh()
        if (-not $process.HasExited) { throw "Application still reports running after $LogPrefix close." }
        if ($process.ExitCode -ne 0) { throw "Application exited with code $($process.ExitCode) after $LogPrefix startup." }
        Write-SmokeLog "Application window launch health passed ($LogPrefix): title=$title exit=0"
    } finally {
        if (Test-Path -LiteralPath $stderr) {
            Get-Content -LiteralPath $stderr | Write-Host
        }
        try {
            $process.Refresh()
            if (-not $process.HasExited) { $process.Kill() }
        } catch {
            # Best effort cleanup of the process this script started.
        }
    }
}

function Get-CandidateEligibility {
    param([string]$ArtifactRoot, [string]$Platform, [string]$SourceCommit, [string]$PreviousVersion)
    $candidate = Get-VerifiedCandidateArtifact -ArtifactRoot $ArtifactRoot -Platform $Platform -SourceCommit $SourceCommit
    $eligibility = Test-MsiVersionEligibility -MsiName $candidate.MsiName -Platform $Platform -PreviousVersion $PreviousVersion
    return [pscustomobject]@{
        Candidate = $candidate
        Eligibility = $eligibility
    }
}

function Invoke-CandidateEligibilityCheck {
    param([string]$ArtifactRoot, [string]$Platform, [string]$SourceCommit, [string]$LogDir, [string]$PreviousVersion)
    $script:SmokeLogDir = Initialize-LogDir $LogDir
    $script:SmokeLogPath = Join-Path $script:SmokeLogDir 'run-log.txt'
    $result = Get-CandidateEligibility -ArtifactRoot $ArtifactRoot -Platform $Platform -SourceCommit $SourceCommit -PreviousVersion $PreviousVersion
    $candidate = $result.Candidate
    $eligibility = $result.Eligibility
    $eligibleText = if ($eligibility.Eligible) { 'true' } else { 'false' }
    $summary = "Candidate $($candidate.MsiName) version=$($eligibility.Candidate.ReleaseVersion) msi_sha256=$($candidate.MsiHash) newer_than_$PreviousVersion=$eligibleText"
    Write-SmokeLog $summary
    Write-LogText (Join-Path $script:SmokeLogDir 'candidate-gate.txt') $summary
    if (-not [string]::IsNullOrWhiteSpace($env:GITHUB_OUTPUT)) {
        $encoding = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::AppendAllText($env:GITHUB_OUTPUT, "eligible=$eligibleText`n", $encoding)
    }
    return [pscustomobject]@{
        Eligible = $eligibility.Eligible
        Summary = $summary
    }
}

function Invoke-UpgradeRollbackFlow {
    param([string]$ArtifactRoot, [string]$Platform, [string]$SourceCommit, [string]$LogDir, [string]$PreviousVersion)

    $script:SmokeLogDir = Initialize-LogDir $LogDir
    $script:SmokeLogPath = Join-Path $script:SmokeLogDir 'run-log.txt'
    $result = Get-CandidateEligibility -ArtifactRoot $ArtifactRoot -Platform $Platform -SourceCommit $SourceCommit -PreviousVersion $PreviousVersion
    $candidate = $result.Candidate
    $eligibility = $result.Eligibility
    $comparisonPath = Join-Path $script:SmokeLogDir 'sidecar-member-comparisons.txt'
    $comparisonLines = @("MSI $($candidate.MsiName) size=$($candidate.MsiLength) sha256=$($candidate.MsiHash)") + @($candidate.MemberLines)
    Write-LogText $comparisonPath ($comparisonLines -join [Environment]::NewLine)

    if (-not $eligibility.Eligible) {
        $skipMessage = "SKIP: target MSI version $($eligibility.Candidate.ReleaseVersion) is not newer than $PreviousVersion; no installer ran."
        Write-SmokeLog $skipMessage
        Write-LogText (Join-Path $script:SmokeLogDir 'result.txt') $skipMessage
        return [pscustomobject]@{ Skipped = $true; Message = $skipMessage }
    }

    Write-SmokeLog "Candidate verified for upgrade smoke: $($candidate.MsiName) version=$($eligibility.Candidate.ReleaseVersion) sha256=$($candidate.MsiHash)"

    $paths = Get-InstallPaths
    if (Test-Path -LiteralPath $paths.InstallDir) {
        throw "Refusing to run upgrade smoke over an existing install directory: $($paths.InstallDir)"
    }
    if (Test-Path -LiteralPath $paths.MachineDir) {
        throw "Refusing to run per-user upgrade smoke with a machine directory present: $($paths.MachineDir)"
    }
    if (@(Get-PerUserJetfinEntries).Count -ne 0 -or @(Get-MachineJetfinEntries).Count -ne 0) {
        throw 'Refusing to run upgrade smoke when a Jetfin MSI product is already registered.'
    }
    $profilePaths = Get-ProfilePaths
    if (Test-Path -LiteralPath (Join-Path $env:APPDATA 'Jetfin')) {
        throw 'Refusing to run upgrade smoke when an existing Jetfin profile directory is present.'
    }

    $tempBase = if (-not [string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
        [System.IO.Path]::GetFullPath($env:RUNNER_TEMP)
    } else {
        [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
    }
    $tempDir = Join-Path $tempBase ('jetfin-upgrade-smoke-' + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Force -Path $tempDir

    $activeMsiPath = $null
    $lastInstallMsiPath = $null
    $profileMarker = $null
    $failure = $null
    try {
        $previous = Get-PreviousReleaseArtifact -Platform $Platform -PreviousVersion $PreviousVersion -DestinationDir $tempDir
        Write-LogText (Join-Path $script:SmokeLogDir 'previous-release.txt') @(
            "Public previous release: $($previous.AssetName)",
            "SHA256: $($previous.Sha256)"
        ) -Append:$false

        Write-SmokeLog 'Step 1/7: Install public previous per-user MSI.'
        $lastInstallMsiPath = $previous.MsiPath
        Invoke-MsiOperation -Operation Install -MsiPath $previous.MsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-install-previous.log')
        $activeMsiPath = $previous.MsiPath
        $previousState = Assert-InstallState -ExpectedVersion $PreviousVersion -Label 'Previous 1.0.15 install'
        $originalExeHash = $previousState.ExeHash

        $profileMarker = New-DisposableProfileMarker -Nonce ([guid]::NewGuid().ToString('N'))
        Assert-ProfileMarkerRetained -MarkerPath $profileMarker.MarkerPath -SettingsPath $profileMarker.SettingsPath `
            -MarkerHash $profileMarker.MarkerHash -SettingsHash $profileMarker.SettingsHash -Stage 'after previous install'

        Write-SmokeLog 'Step 2/7: Upgrade to the exact candidate MSI.'
        $lastInstallMsiPath = $candidate.MsiPath
        Invoke-MsiOperation -Operation Install -MsiPath $candidate.MsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-upgrade-candidate.log')
        $activeMsiPath = $candidate.MsiPath
        $candidateState = Assert-InstallState -ExpectedVersion $eligibility.Candidate.ReleaseVersion `
            -ExpectedExeHash $candidate.ExecutableHash -Label 'Candidate upgrade'
        $installedLines = Assert-CandidateInstalledMembers -Candidate $candidate -InstallDir $candidateState.InstallDir
        [System.IO.File]::AppendAllLines($comparisonPath, [string[]]$installedLines, (New-Object System.Text.UTF8Encoding($false)))
        Assert-ProfileMarkerRetained -MarkerPath $profileMarker.MarkerPath -SettingsPath $profileMarker.SettingsPath `
            -MarkerHash $profileMarker.MarkerHash -SettingsHash $profileMarker.SettingsHash -Stage 'after candidate upgrade'

        Write-SmokeLog 'Step 3/7: Launch candidate and require a real window and normal close.'
        Test-ApplicationWindowHealth -ExePath $candidateState.ExePath -WorkingDirectory $candidateState.InstallDir -LogPrefix 'candidate'

        Write-SmokeLog 'Step 4/7: Uninstall the candidate per-user MSI.'
        Invoke-MsiOperation -Operation Uninstall -MsiPath $candidate.MsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-uninstall-candidate.log')
        $activeMsiPath = $null
        Assert-InstallRemoved -Label 'Candidate uninstall'
        Assert-ProfileMarkerRetained -MarkerPath $profileMarker.MarkerPath -SettingsPath $profileMarker.SettingsPath `
            -MarkerHash $profileMarker.MarkerHash -SettingsHash $profileMarker.SettingsHash -Stage 'after candidate uninstall'

        Write-SmokeLog 'Step 5/7: Reinstall public previous per-user MSI.'
        $lastInstallMsiPath = $previous.MsiPath
        Invoke-MsiOperation -Operation Install -MsiPath $previous.MsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-reinstall-previous.log')
        $activeMsiPath = $previous.MsiPath
        $rollbackState = Assert-InstallState -ExpectedVersion $PreviousVersion -ExpectedExeHash $originalExeHash -Label 'Previous 1.0.15 rollback reinstall'
        Assert-ProfileMarkerRetained -MarkerPath $profileMarker.MarkerPath -SettingsPath $profileMarker.SettingsPath `
            -MarkerHash $profileMarker.MarkerHash -SettingsHash $profileMarker.SettingsHash -Stage 'after rollback reinstall'

        Write-SmokeLog 'Step 6/7: Launch restored previous release and require a real window and normal close.'
        Test-ApplicationWindowHealth -ExePath $rollbackState.ExePath -WorkingDirectory $rollbackState.InstallDir -LogPrefix 'rollback'

        Write-SmokeLog 'Step 7/7: Uninstall the restored previous per-user MSI.'
        Invoke-MsiOperation -Operation Uninstall -MsiPath $previous.MsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-uninstall-previous.log')
        $activeMsiPath = $null
        Assert-InstallRemoved -Label 'Previous rollback uninstall'
        Assert-ProfileMarkerRetained -MarkerPath $profileMarker.MarkerPath -SettingsPath $profileMarker.SettingsPath `
            -MarkerHash $profileMarker.MarkerHash -SettingsHash $profileMarker.SettingsHash -Stage 'after previous uninstall'

        $passMessage = "PASS: $Platform per-user MSI $($eligibility.Candidate.ReleaseVersion) upgrade, candidate exe/member hashes, retained profile marker, candidate/rollback launch health, and rollback to $PreviousVersion original exe/settings."
        Write-SmokeLog $passMessage
        Write-LogText (Join-Path $script:SmokeLogDir 'result.txt') $passMessage
    } catch {
        $failure = $_
        Write-SmokeLog "Upgrade/rollback smoke failed: $($_.Exception.Message)"
    } finally {
        $cleanupLog = Join-Path $script:SmokeLogDir 'cleanup.txt'
        try {
            $cleanupLines = @()
            if ($null -ne $activeMsiPath -and (Test-Path -LiteralPath $activeMsiPath -PathType Leaf)) {
                Write-SmokeLog "Cleanup: uninstalling leftover per-user package via $($activeMsiPath | Split-Path -Leaf)."
                Invoke-MsiOperation -Operation Uninstall -MsiPath $activeMsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-cleanup-uninstall.log')
                $activeMsiPath = $null
                $cleanupLines += 'Cleanup uninstalled the leftover per-user MSI.'
            } elseif (@(Get-PerUserJetfinEntries).Count -gt 0 -and
                $null -ne $lastInstallMsiPath -and (Test-Path -LiteralPath $lastInstallMsiPath -PathType Leaf)) {
                Write-SmokeLog "Cleanup: uninstalling leftover per-user product entry via $($lastInstallMsiPath | Split-Path -Leaf)."
                Invoke-MsiOperation -Operation Uninstall -MsiPath $lastInstallMsiPath -LogPath (Join-Path $script:SmokeLogDir 'msi-cleanup-uninstall.log')
                $cleanupLines += 'Cleanup uninstalled the leftover per-user product entry.'
            }
            if ($null -ne $profileMarker) {
                Remove-DisposableProfileMarker -MarkerPath $profileMarker.MarkerPath -SettingsPath $profileMarker.SettingsPath
                $cleanupLines += 'Cleanup removed only the disposable profile marker and settings files created by this smoke.'
            }
            if (Test-Path -LiteralPath $tempDir) {
                $resolvedTemp = [System.IO.Path]::GetFullPath($tempDir)
                if ([System.IO.Path]::GetDirectoryName($resolvedTemp) -eq $tempBase.TrimEnd([System.IO.Path]::DirectorySeparatorChar) -and
                    [System.IO.Path]::GetFileName($resolvedTemp) -like 'jetfin-upgrade-smoke-*') {
                    Remove-Item -LiteralPath $resolvedTemp -Recurse -Force
                    $cleanupLines += 'Cleanup removed the disposable previous-release download directory.'
                } else {
                    throw "Refusing to remove unexpected temporary path: $resolvedTemp"
                }
            }
            Write-LogText $cleanupLog ($cleanupLines -join [Environment]::NewLine)
        } catch {
            $cleanupMessage = "Cleanup failed: $($_.Exception.Message)"
            Write-SmokeLog $cleanupMessage
            Write-LogText $cleanupLog $cleanupMessage -Append
            if ($null -eq $failure) { $failure = $_ }
        }
    }
    if ($null -ne $failure) {
        throw $failure
    }
    return [pscustomobject]@{ Skipped = $false }
}

function Assert-SelfTestCondition {
    param($Condition, [string]$Message)
    if (-not $Condition) { throw "FAIL: $Message" }
    $script:SelfTestCases++
}

function Get-Sha256Hex {
    param([byte[]]$Bytes)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        return ([BitConverter]::ToString($sha.ComputeHash($Bytes))).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function New-CandidateFixture {
    param([string]$Root, [string]$Platform, [string]$Version, [string]$SourceCommit)
    $null = New-Item -ItemType Directory -Force -Path $Root
    $msiName = "JellyfinKattri-$Version-$Platform.msi"
    $msiBytes = [System.Text.Encoding]::UTF8.GetBytes("fixture candidate $Platform $Version")
    $msiPath = Join-Path $Root $msiName
    [System.IO.File]::WriteAllBytes($msiPath, $msiBytes)
    $roleMap = [ordered]@{
        'Jellyfin Kattri/jellyfin-kattri.exe' = @('executable', 'release-validation/executables/jellyfin-kattri.exe', "candidate exe $Platform $Version")
        'Jellyfin Kattri/libmpv-2.dll' = @('native', 'release-validation/native/libmpv-2.dll', "candidate libmpv $Platform $Version")
        'Jellyfin Kattri/LICENSE.txt' = @('license', 'release-validation/licenses/project/LICENSE', "candidate license $Platform $Version")
        'Jellyfin Kattri/libmpv-NOTICE.txt' = @('license', 'release-validation/licenses/libmpv/libmpv-NOTICE.txt', "candidate libmpv notice $Platform $Version")
        'Jellyfin Kattri/licenses/libmpv/LICENSE.LGPL' = @('license', 'release-validation/licenses/libmpv/LICENSE.LGPL', "candidate LGPL $Platform $Version")
        'Jellyfin Kattri/licenses/libmpv/Copyright' = @('license', 'release-validation/licenses/libmpv/Copyright', "candidate copyright $Platform $Version")
        'Jellyfin Kattri/licenses/libmpv/COPYING.LGPLv3' = @('license', 'release-validation/licenses/libmpv/COPYING.LGPLv3', "candidate LGPLv3 $Platform $Version")
        'Jellyfin Kattri/licenses/libmpv/LICENSE.md' = @('license', 'release-validation/licenses/libmpv/LICENSE.md', "candidate libmpv license md $Platform $Version")
    }
    $members = @()
    $installFiles = @{}
    foreach ($path in $roleMap.Keys) {
        $role, $evidenceRelative, $content = $roleMap[$path]
        $evidencePath = Join-Path $Root ($evidenceRelative.Replace('/', [System.IO.Path]::DirectorySeparatorChar))
        $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $evidencePath)
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($content)
        [System.IO.File]::WriteAllBytes($evidencePath, $bytes)
        $members += [pscustomobject]@{
            package_file = $msiName
            path = $path
            role = $role
            evidence_file = $evidenceRelative
            sha256 = Get-Sha256Hex $bytes
            size_bytes = $bytes.Length
        }
        $installedRelative = $path.Substring('Jellyfin Kattri/'.Length).Replace('/', '\')
        $installFiles[$installedRelative] = $bytes
    }
    $sidecar = [pscustomobject]@{
        target = "windows-$Platform"
        source_commit = $SourceCommit
        packages = @([pscustomobject]@{
            file = $msiName
            sha256 = Get-Sha256Hex $msiBytes
            size_bytes = $msiBytes.Length
        })
        package_members = @($members)
    }
    $sidecar | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath (Join-Path $Root 'release-native-components.json') -Encoding utf8
    return [pscustomobject]@{
        MsiName = $msiName
        MsiPath = $msiPath
        InstallFiles = $installFiles
        Version = $Version
    }
}

function Invoke-SelfTest {
    $repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
    $scriptPath = Join-Path $repoRoot 'scripts/tests/windows_upgrade_rollback.ps1'
    $workflowPath = Join-Path $repoRoot '.github/workflows/installation-smoke.yml'

    $tokens = $null
    $parseErrors = $null
    $null = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$tokens, [ref]$parseErrors)
    if ($parseErrors.Count -ne 0) { throw "PowerShell parse errors in $scriptPath" }
    $workflow = Get-Content -LiteralPath $workflowPath -Raw
    $jobStart = $workflow.IndexOf('  windows-upgrade-rollback:')
    $jobEnd = $workflow.IndexOf('  macos:', $jobStart)
    if ($jobStart -lt 0 -or $jobEnd -le $jobStart) { throw 'Could not isolate windows-upgrade-rollback job.' }
    $job = $workflow.Substring($jobStart, $jobEnd - $jobStart)
    foreach ($required in @(
        "runs-on: `${{ matrix.runner }}",
        'windows-latest',
        'windows-11-arm',
        'scripts/tests/windows_upgrade_rollback.ps1',
        'KATTRI_PLATFORM: ${{ matrix.platform }}',
        'KATTRI_SOURCE_COMMIT: ${{ steps.build.outputs.commit }}',
        'release-windows.yml',
        'run-id: ${{ steps.build.outputs.run_id }}',
        'steps.candidate.outputs.eligible == ''true''',
        "-PreviousVersion '1.0.15'"
    )) {
        if (-not $job.Contains($required)) { throw "Upgrade/rollback job is missing: $required" }
    }
    if ($job -match 'ALLUSERS|RunAs|sudo|\$env:KATTRI_PLATFORM -eq') {
        throw 'Upgrade/rollback job must stay per-user without elevation.'
    }
    if ($job -match '-Platform\s+\$\{\{|-SourceCommit\s+\$\{\{') {
        throw 'Workflow expressions must travel through env, not native/script arguments.'
    }
    $scriptText = Get-Content -LiteralPath $scriptPath -Raw
    $selftestStart = $scriptText.IndexOf('function Invoke-SelfTest')
    if ($selftestStart -le 0) { throw 'Self-test function is missing.' }
    $productionText = $scriptText.Substring(0, $selftestStart)
    if ($productionText -match 'ALLUSERS|-Verb\b|RunAs|Start-Process\s+msiexec') {
        throw 'Upgrade/rollback script must not broaden privileges.'
    }

    $savedEnv = @{}
    foreach ($name in @('APPDATA', 'LOCALAPPDATA', 'ProgramFiles', 'RUNNER_TEMP', 'GITHUB_OUTPUT')) {
        $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name)
    }
    $fixture = Join-Path ([System.IO.Path]::GetTempPath()) ('jetfin upgrade rollback selftest ' + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Force -Path $fixture
    $script:SelfTestCases = 0
    try {
        $env:APPDATA = Join-Path $fixture 'AppData\Roaming'
        $env:LOCALAPPDATA = Join-Path $fixture 'AppData\Local'
        $env:ProgramFiles = Join-Path $fixture 'Program Files'
        $env:RUNNER_TEMP = Join-Path $fixture 'runner-temp'
        $env:GITHUB_OUTPUT = Join-Path $fixture 'github-output.txt'
        foreach ($dir in @($env:APPDATA, $env:LOCALAPPDATA, $env:ProgramFiles, $env:RUNNER_TEMP)) {
            $null = New-Item -ItemType Directory -Force -Path $dir
        }
        [System.IO.File]::WriteAllText($env:GITHUB_OUTPUT, '')

        $sourceCommit = '0123456789abcdef0123456789abcdef01234567'
        $candidateRoot = Join-Path $fixture 'candidate-artifacts'
        $candidate = New-CandidateFixture -Root $candidateRoot -Platform 'x64' -Version '1.0.16' -SourceCommit $sourceCommit
        $previousBytes = [System.Text.Encoding]::UTF8.GetBytes('fixture previous msi')
        $previousHash = Get-Sha256Hex $previousBytes
        $previousFiles = @{
            'jellyfin-kattri.exe' = [System.Text.Encoding]::UTF8.GetBytes('fixture previous exe')
            'libmpv-2.dll' = [System.Text.Encoding]::UTF8.GetBytes('fixture previous libmpv')
        }
        $global:JetfinSmokeFixture = @{
            Calls = New-Object System.Collections.Generic.List[object]
            MsiexecCalls = New-Object System.Collections.Generic.List[object]
            WebRequests = New-Object System.Collections.Generic.List[string]
            Launches = New-Object System.Collections.Generic.List[object]
            UserEntries = @()
            MachineProducts = @()
            RegistryEntries = @()
            MachineEntries = @()
            CandidateMsiName = $candidate.MsiName
            CandidateInstallFiles = $candidate.InstallFiles
            CandidateVersion = $candidate.Version
            PreviousMsiName = 'JellyfinKattri-1.0.15-x64.msi'
            PreviousBytes = $previousBytes
            PreviousHash = $previousHash
            PreviousInstallFiles = $previousFiles
            PreviousVersion = '1.0.15'
            BadChecksum = $false
        }

        function Get-JetfinMsiProducts {
            param([int]$Context)
            if ($Context -eq 3) { return $global:JetfinSmokeFixture.UserEntries }
            if ($Context -eq 4) { return $global:JetfinSmokeFixture.MachineProducts }
            throw "Unexpected MSI context $Context"
        }
        function global:Get-ItemProperty {
            param([string]$Path, $ErrorAction)
            if ($Path -like 'HKCU:*') { return $global:JetfinSmokeFixture.RegistryEntries }
            if ($Path -like 'HKLM:*') { return $global:JetfinSmokeFixture.MachineEntries }
            throw "Unexpected registry query: $Path"
        }

        function global:Invoke-WebRequest {
            param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing)
            $global:JetfinSmokeFixture.WebRequests.Add($Uri)
            $expectedMsi = "https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/$($global:JetfinSmokeFixture.PreviousMsiName)"
            if ($Uri -eq "$expectedMsi.sha256") {
                $hash = $global:JetfinSmokeFixture.PreviousHash
                if ($global:JetfinSmokeFixture.BadChecksum) { $hash = ('0' * 64) }
                [System.IO.File]::WriteAllText($OutFile, "$hash  $($global:JetfinSmokeFixture.PreviousMsiName)`n")
                return
            }
            if ($Uri -eq $expectedMsi) {
                [System.IO.File]::WriteAllBytes($OutFile, [byte[]]$global:JetfinSmokeFixture.PreviousBytes)
                return
            }
            throw "Unexpected download URL: $Uri"
        }

        function global:Start-Process {
            param(
                $FilePath,
                $ArgumentList,
                [switch]$Wait,
                [switch]$PassThru,
                $WorkingDirectory,
                $RedirectStandardOutput,
                $RedirectStandardError,
                $Verb,
                $WindowStyle
            )
            if ($Verb) { throw 'Fixture refuses elevation Verb.' }
            $global:JetfinSmokeFixture.Calls.Add([pscustomobject]@{
                FilePath = $FilePath
                ArgumentList = $ArgumentList
                Wait = [bool]$Wait
                PassThru = [bool]$PassThru
                WorkingDirectory = $WorkingDirectory
            })
            if ([string]$FilePath -like '*msiexec.exe') {
                if (-not $Wait -or -not $PassThru) { throw 'msiexec must be waited with PassThru.' }
                $argText = [string]$ArgumentList
                if ($argText -match 'ALLUSERS') { throw 'Fixture refuses machine-wide property.' }
                $match = [regex]::Match($argText, '^/(i|x) "([^"]+)" /qn /norestart /L\*v "([^"]+)"$')
                if (-not $match.Success) { throw "Unexpected msiexec arguments: $argText" }
                $op = $match.Groups[1].Value
                $msiPath = $match.Groups[2].Value
                $logPath = $match.Groups[3].Value
                if (-not (Test-Path -LiteralPath $msiPath -PathType Leaf)) { throw "Fixture MSI is missing: $msiPath" }
                [System.IO.File]::WriteAllText($logPath, "fixture msiexec log`n")
                $leaf = Split-Path -Leaf $msiPath
                $global:JetfinSmokeFixture.MsiexecCalls.Add([pscustomobject]@{
                    Operation = $op
                    MsiName = $leaf
                    Arguments = $argText
                })
                $installDir = Join-Path $env:LOCALAPPDATA 'Programs\Jellyfin Kattri'
                if ($op -eq 'i') {
                    if ($leaf -eq $global:JetfinSmokeFixture.CandidateMsiName) {
                        $files = $global:JetfinSmokeFixture.CandidateInstallFiles
                        $version = $global:JetfinSmokeFixture.CandidateVersion
                        $code = '{CANDIDATE-PRODUCT-CODE}'
                    } elseif ($leaf -eq $global:JetfinSmokeFixture.PreviousMsiName) {
                        $files = $global:JetfinSmokeFixture.PreviousInstallFiles
                        $version = $global:JetfinSmokeFixture.PreviousVersion
                        $code = '{PREVIOUS-PRODUCT-CODE}'
                    } else {
                        throw "Unexpected install package: $leaf"
                    }
                    foreach ($relative in $files.Keys) {
                        $target = Join-Path $installDir $relative
                        $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target)
                        [System.IO.File]::WriteAllBytes($target, [byte[]]$files[$relative])
                    }
                    $entry = [pscustomobject]@{
                        DisplayName = 'Jetfin'
                        DisplayVersion = $version
                        InstallLocation = $installDir
                        PSChildName = $code
                    }
                    $global:JetfinSmokeFixture.UserEntries = @($entry)
                } else {
                    if ($leaf -ne $global:JetfinSmokeFixture.CandidateMsiName -and
                        $leaf -ne $global:JetfinSmokeFixture.PreviousMsiName) {
                        throw "Unexpected uninstall package: $leaf"
                    }
                    if (Test-Path -LiteralPath $installDir) { Remove-Item -LiteralPath $installDir -Recurse -Force }
                    $global:JetfinSmokeFixture.UserEntries = @()
                }
                return [pscustomobject]@{ ExitCode = 0 }
            }
            if ([string]$FilePath -like '*jellyfin-kattri.exe') {
                if ($Wait) { throw 'Application launch must not wait before the window check.' }
                if ($ArgumentList -ne '--window-smoke') { throw 'Unexpected application arguments.' }
                if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) { throw "Fixture executable is missing: $FilePath" }
                $global:JetfinSmokeFixture.Launches.Add([pscustomobject]@{
                    FilePath = $FilePath
                    WorkingDirectory = $WorkingDirectory
                })
                if ($RedirectStandardOutput) { [System.IO.File]::WriteAllText($RedirectStandardOutput, '') }
                if ($RedirectStandardError) { [System.IO.File]::WriteAllText($RedirectStandardError, '') }
                $process = [pscustomobject]@{
                    HasExited = $false
                    ExitCode = 0
                    MainWindowHandle = [IntPtr]1234
                    MainWindowTitle = 'Jetfin'
                }
                Add-Member -InputObject $process -MemberType ScriptMethod -Name Refresh -Value { }
                Add-Member -InputObject $process -MemberType ScriptMethod -Name CloseMainWindow -Value {
                    $this.HasExited = $true
                    return $true
                }
                Add-Member -InputObject $process -MemberType ScriptMethod -Name WaitForExit -Value {
                    param([int]$Timeout)
                    return $this.HasExited
                }
                Add-Member -InputObject $process -MemberType ScriptMethod -Name Kill -Value {
                    $this.HasExited = $true
                }
                return $process
            }
            throw "Unexpected process launch: $FilePath"
        }

        $entry = [pscustomobject]@{ DisplayName = 'Jetfin'; PSChildName = '{MSI-ONLY}' }
        $global:JetfinSmokeFixture.UserEntries = @($entry)
        Assert-SelfTestCondition (@(Get-PerUserJetfinEntries).Count -eq 1) 'an MSI-only registration must be detected'
        $global:JetfinSmokeFixture.MachineEntries = @($entry)
        Assert-SelfTestCondition (@(Get-MachineJetfinEntries).Count -eq 0) 'a per-user MSI listed under HKLM is still per-user'
        $global:JetfinSmokeFixture.MachineProducts = @($entry)
        Assert-SelfTestCondition (@(Get-MachineJetfinEntries).Count -eq 1) 'a real machine install must be detected even with the same product code'
        $global:JetfinSmokeFixture.MachineProducts = @()
        $global:JetfinSmokeFixture.MachineEntries = @()
        $global:JetfinSmokeFixture.RegistryEntries = @($entry)
        Assert-SelfTestCondition (@(Get-PerUserJetfinEntries).Count -eq 1) 'one product visible in both inventories must count once'
        $global:JetfinSmokeFixture.RegistryEntries = @()
        $global:JetfinSmokeFixture.UserEntries = @()

        # Pure version parsing and comparison cases.
        Assert-SelfTestCondition ((Compare-MsiVersion (ConvertTo-MsiVersion '1.0.15') (ConvertTo-MsiVersion '1.0.15')) -eq 0) '1.0.15 must equal 1.0.15'
        Assert-SelfTestCondition ((Compare-MsiVersion (ConvertTo-MsiVersion '1.0.16') (ConvertTo-MsiVersion '1.0.15')) -gt 0) '1.0.16 must be newer than 1.0.15'
        Assert-SelfTestCondition ((Compare-MsiVersion (ConvertTo-MsiVersion '1.0.15.1') (ConvertTo-MsiVersion '1.0.15')) -gt 0) '1.0.15.1 must be newer than 1.0.15'
        Assert-SelfTestCondition ((Compare-MsiVersion (ConvertTo-MsiVersion '1.0.14') (ConvertTo-MsiVersion '1.0.15')) -lt 0) '1.0.14 must be older than 1.0.15'
        $arm64Info = Get-CandidateNameInfo -Name 'JellyfinKattri-1.0.16-dev.3-arm64.msi' -Platform 'arm64'
        Assert-SelfTestCondition ($arm64Info.ReleaseVersion -eq '1.0.16') 'prerelease arm64 name must parse numeric MSI version'

        # Eligibility gate: 1.0.15 is not newer and must not install or download.
        $gateRoot = Join-Path $fixture 'gate-artifacts'
        $gateCandidate = New-CandidateFixture -Root $gateRoot -Platform 'x64' -Version '1.0.15' -SourceCommit $sourceCommit
        $gateResult = Invoke-CandidateEligibilityCheck -ArtifactRoot $gateRoot -Platform 'x64' -SourceCommit $sourceCommit -LogDir (Join-Path $fixture 'gate-logs') -PreviousVersion '1.0.15'
        Assert-SelfTestCondition (-not $gateResult.Eligible) '1.0.15 candidate must be gated out'
        Assert-SelfTestCondition ((Get-Content -LiteralPath $env:GITHUB_OUTPUT -Raw) -match 'eligible=false') 'gate step must write eligible=false'
        $skipResult = Invoke-UpgradeRollbackFlow -ArtifactRoot $gateRoot -Platform 'x64' -SourceCommit $sourceCommit -LogDir (Join-Path $fixture 'skip-logs') -PreviousVersion '1.0.15'
        Assert-SelfTestCondition ([bool]$skipResult.Skipped) 'flow must skip a 1.0.15 target'
        Assert-SelfTestCondition ($global:JetfinSmokeFixture.MsiexecCalls.Count -eq 0 -and $global:JetfinSmokeFixture.WebRequests.Count -eq 0) 'skipped target must not run msiexec or download 1.0.15'
        Assert-SelfTestCondition (@(Get-ChildItem -LiteralPath $env:LOCALAPPDATA -Recurse -Force -ErrorAction SilentlyContinue).Count -eq 0) 'skipped target must not create local app files'

        # Positive eligibility output for 1.0.16.
        [System.IO.File]::WriteAllText($env:GITHUB_OUTPUT, '')
        $positiveGate = Invoke-CandidateEligibilityCheck -ArtifactRoot $candidateRoot -Platform 'x64' -SourceCommit $sourceCommit -LogDir (Join-Path $fixture 'positive-gate-logs') -PreviousVersion '1.0.15'
        Assert-SelfTestCondition $positiveGate.Eligible '1.0.16 candidate must be eligible'
        Assert-SelfTestCondition ((Get-Content -LiteralPath $env:GITHUB_OUTPUT -Raw) -match 'eligible=true') 'gate step must write eligible=true'
        $global:JetfinSmokeFixture.MsiexecCalls.Clear()
        $global:JetfinSmokeFixture.WebRequests.Clear()
        $global:JetfinSmokeFixture.Launches.Clear()

        # Full mocked upgrade/rollback flow.
        $successLogDir = Join-Path $fixture 'success-logs'
        $successResult = Invoke-UpgradeRollbackFlow -ArtifactRoot $candidateRoot -Platform 'x64' -SourceCommit $sourceCommit -LogDir $successLogDir -PreviousVersion '1.0.15'
        Assert-SelfTestCondition (-not $successResult.Skipped) 'newer candidate flow must not skip'
        $operations = @($global:JetfinSmokeFixture.MsiexecCalls | ForEach-Object { "$($_.Operation):$($_.MsiName)" })
        $expectedOperations = @(
            'i:JellyfinKattri-1.0.15-x64.msi',
            'i:JellyfinKattri-1.0.16-x64.msi',
            'x:JellyfinKattri-1.0.16-x64.msi',
            'i:JellyfinKattri-1.0.15-x64.msi',
            'x:JellyfinKattri-1.0.15-x64.msi'
        )
        Assert-SelfTestCondition (($operations -join '|') -eq ($expectedOperations -join '|')) "unexpected msiexec operation order: $($operations -join ', ')"
        Assert-SelfTestCondition ($global:JetfinSmokeFixture.WebRequests.Count -eq 2) 'previous MSI and checksum must both be downloaded'
        Assert-SelfTestCondition ($global:JetfinSmokeFixture.Launches.Count -eq 2) 'candidate and rollback launches must both be checked'
        Assert-SelfTestCondition ((Get-Content -LiteralPath (Join-Path $successLogDir 'result.txt') -Raw) -match '^PASS:') 'successful result log must record PASS'
        Assert-SelfTestCondition ((Get-Content -LiteralPath (Join-Path $successLogDir 'cleanup.txt') -Raw) -match 'Cleaned|Removed|Cleanup') 'successful cleanup log must be written'
        Assert-SelfTestCondition (-not (Test-Path -LiteralPath (Get-InstallPaths).InstallDir)) 'successful smoke must leave no installed files'
        Assert-SelfTestCondition (-not (Test-Path -LiteralPath (Get-ProfilePaths).MarkerPath)) 'successful smoke must remove its disposable marker'
        Assert-SelfTestCondition (-not (Test-Path -LiteralPath (Get-ProfilePaths).SettingsPath)) 'successful smoke must remove its disposable settings'
        Assert-SelfTestCondition (@(Get-ChildItem -LiteralPath $env:RUNNER_TEMP -Force -ErrorAction SilentlyContinue).Count -eq 0) 'successful smoke must remove its download directory'
        Assert-SelfTestCondition (@(Get-PerUserJetfinEntries).Count -eq 0 -and @(Get-MachineJetfinEntries).Count -eq 0) 'successful smoke must leave no registered product'

        # Negative checksum: reject before launching any installer.
        $global:JetfinSmokeFixture.BadChecksum = $true
        $global:JetfinSmokeFixture.MsiexecCalls.Clear()
        $global:JetfinSmokeFixture.WebRequests.Clear()
        $checksumFailed = $false
        try {
            $null = Invoke-UpgradeRollbackFlow -ArtifactRoot $candidateRoot -Platform 'x64' -SourceCommit $sourceCommit -LogDir (Join-Path $fixture 'checksum-logs') -PreviousVersion '1.0.15'
        } catch {
            $checksumFailed = $true
        }
        Assert-SelfTestCondition $checksumFailed 'previous release checksum mismatch must fail'
        Assert-SelfTestCondition ($global:JetfinSmokeFixture.MsiexecCalls.Count -eq 0) 'checksum mismatch must not launch msiexec'
        Assert-SelfTestCondition (-not (Test-Path -LiteralPath (Get-ProfilePaths).MarkerPath)) 'checksum mismatch must not create a profile marker'

        # Candidate evidence tamper must fail verification before side effects.
        $tamperedRoot = Join-Path $fixture 'tampered-artifacts'
        $tampered = New-CandidateFixture -Root $tamperedRoot -Platform 'x64' -Version '1.0.16' -SourceCommit $sourceCommit
        [System.IO.File]::AppendAllText((Join-Path $tamperedRoot 'release-validation\executables\jellyfin-kattri.exe'), 'tampered')
        $tamperFailed = $false
        try {
            $null = Get-VerifiedCandidateArtifact -ArtifactRoot $tamperedRoot -Platform 'x64' -SourceCommit $sourceCommit
        } catch {
            $tamperFailed = $true
        }
        Assert-SelfTestCondition $tamperFailed 'tampered candidate evidence must fail sidecar verification'

        Write-Output "PASS $($script:SelfTestCases) Windows per-user MSI upgrade/rollback offline fixture and static checks (no installer, no network, no credentials, no archive)."
    } finally {
        foreach ($name in $savedEnv.Keys) {
            [Environment]::SetEnvironmentVariable($name, $savedEnv[$name])
        }
        foreach ($functionName in @('Start-Process', 'Invoke-WebRequest', 'Get-ItemProperty')) {
            Remove-Item -Path ("Function:\" + $functionName) -ErrorAction SilentlyContinue
        }
        Remove-Variable -Name JetfinSmokeFixture -Scope Global -ErrorAction SilentlyContinue
        if ((Test-Path -LiteralPath $fixture) -and
            [System.IO.Path]::GetDirectoryName([System.IO.Path]::GetFullPath($fixture)) -eq [System.IO.Path]::GetTempPath().TrimEnd('\') -and
            [System.IO.Path]::GetFileName($fixture) -like 'jetfin upgrade rollback selftest *') {
            Remove-Item -LiteralPath $fixture -Recurse -Force
        }
    }
}

if ($SelfTest) {
    try {
        Invoke-SelfTest
        exit 0
    } catch {
        Write-Output "FAIL: $($_.Exception.Message)"
        exit 1
    }
}

if ($CheckEligibility) {
    Invoke-CandidateEligibilityCheck -ArtifactRoot $ArtifactRoot -Platform $Platform -SourceCommit $SourceCommit `
        -LogDir $LogDir -PreviousVersion $PreviousVersion | Out-Null
    return
}

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Windows MSI upgrade/rollback smoke only runs on a disposable GitHub-hosted Windows runner.'
}

$null = Invoke-UpgradeRollbackFlow -ArtifactRoot $ArtifactRoot -Platform $Platform -SourceCommit $SourceCommit `
    -LogDir $LogDir -PreviousVersion $PreviousVersion
