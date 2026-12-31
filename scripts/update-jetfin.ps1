param(
    [string]$Version = "",
    [ValidateSet("stable", "nightly")]
    [string]$Channel = "stable",
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$repo = "Archerkattri/jetfin"
$headers = @{ "User-Agent" = "Jetfin-Update" }
$releaseDownloadPrefix = "https://github.com/$repo/releases/download/"

function ConvertTo-JetfinSemVer {
    param([string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
    $clean = $Text
    if ($clean.StartsWith("v")) { $clean = $clean.Substring(1) }
    $match = [regex]::Match($clean,
        '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$')
    if (-not $match.Success) { return $null }
    $pre = $match.Groups[4].Value
    $preIds = @()
    if ($pre) {
        $preIds = @($pre.Split('.'))
        foreach ($id in $preIds) {
            if ($id -match '^[0-9]+$' -and $id.Length -gt 1 -and $id.StartsWith('0')) { return $null }
        }
    }
    $numeric = "{0}.{1}.{2}" -f $match.Groups[1].Value, $match.Groups[2].Value, $match.Groups[3].Value
    return [pscustomobject]@{
        Major = [long]$match.Groups[1].Value
        Minor = [long]$match.Groups[2].Value
        Patch = [long]$match.Groups[3].Value
        Pre = $pre
        PreIds = $preIds
        Numeric = $numeric
    }
}

function Compare-JetfinSemVer {
    param($A, $B)
    if ($A.Major -ne $B.Major) { return $(if ($A.Major -lt $B.Major) { -1 } else { 1 }) }
    if ($A.Minor -ne $B.Minor) { return $(if ($A.Minor -lt $B.Minor) { -1 } else { 1 }) }
    if ($A.Patch -ne $B.Patch) { return $(if ($A.Patch -lt $B.Patch) { -1 } else { 1 }) }
    $aIds = @($A.PreIds)
    $bIds = @($B.PreIds)
    if ($aIds.Count -eq 0 -and $bIds.Count -eq 0) { return 0 }
    if ($aIds.Count -eq 0) { return 1 }
    if ($bIds.Count -eq 0) { return -1 }
    $count = [Math]::Min($aIds.Count, $bIds.Count)
    for ($i = 0; $i -lt $count; $i++) {
        $aText = [string]$aIds[$i]
        $bText = [string]$bIds[$i]
        $aNumeric = $aText -match '^[0-9]+$'
        $bNumeric = $bText -match '^[0-9]+$'
        if ($aNumeric -and $bNumeric) {
            if ($aText.Length -ne $bText.Length) { return $aText.Length.CompareTo($bText.Length) }
            $ordinal = [string]::CompareOrdinal($aText, $bText)
            if ($ordinal -ne 0) { return $ordinal }
        } elseif ($aNumeric) {
            return -1
        } elseif ($bNumeric) {
            return 1
        } else {
            $ordinal = [string]::CompareOrdinal($aText, $bText)
            if ($ordinal -lt 0) { return -1 }
            if ($ordinal -gt 0) { return 1 }
        }
    }
    if ($aIds.Count -lt $bIds.Count) { return -1 }
    if ($aIds.Count -gt $bIds.Count) { return 1 }
    return 0
}

function ConvertTo-JetfinMsiVersion {
    param([string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
    $match = [regex]::Match($Text.Trim(), '^([0-9]+)\.([0-9]+)\.([0-9]+)(?:\.([0-9]+))?$')
    if (-not $match.Success) { return $null }
    $build = if ($match.Groups[4].Success) { [long]$match.Groups[4].Value } else { 0 }
    return @([long]$match.Groups[1].Value, [long]$match.Groups[2].Value, [long]$match.Groups[3].Value, $build)
}

function Compare-JetfinMsiVersion {
    param($A, $B)
    for ($i = 0; $i -lt 4; $i++) {
        if ($A[$i] -lt $B[$i]) { return -1 }
        if ($A[$i] -gt $B[$i]) { return 1 }
    }
    return 0
}

function Test-JetfinNewerThanInstalled {
    param($Candidate, [string]$InstalledText)
    $installedSemVer = ConvertTo-JetfinSemVer $InstalledText
    if (-not $installedSemVer) { return $true }
    $comparison = Compare-JetfinSemVer $Candidate $installedSemVer
    if ($comparison -gt 0) { return $true }
    # MSI DisplayVersion strips the pre-release suffix, so the same numeric core may be a newer nightly.
    if (-not $installedSemVer.Pre -and $Candidate.Pre -and $Candidate.Numeric -eq $installedSemVer.Numeric) {
        return $true
    }
    return $false
}

function Get-JetfinInstalledProduct {
    $locations = @(
        @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'; Scope = 'machine' },
        @{ Path = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'; Scope = 'machine' },
        @{ Path = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'; Scope = 'user' }
    )
    $userProduct = $null
    foreach ($location in $locations) {
        $entries = @(Get-ItemProperty -Path $location.Path -ErrorAction SilentlyContinue)
        foreach ($entry in $entries) {
            if ([string]$entry.DisplayName -notmatch '^(Jetfin|Jellyfin Kattri)$') { continue }
            $code = $null
            if ($entry.PSChildName) { $code = [string]$entry.PSChildName }
            elseif ($entry.PSPath) { $code = Split-Path -Leaf ([string]$entry.PSPath) }
            $product = [pscustomobject]@{
                Scope = $location.Scope
                Version = [string]$entry.DisplayVersion
                InstallLocation = [string]$entry.InstallLocation
                ProductCode = $code
            }
            if ($location.Scope -eq 'machine') { return $product }
            if (-not $userProduct) { $userProduct = $product }
        }
    }
    return $userProduct
}

function Assert-JetfinReleaseUrl {
    param([string]$Url, [string]$AssetName)
    if ([string]::IsNullOrWhiteSpace($Url) -or -not $Url.StartsWith($releaseDownloadPrefix, [StringComparison]::Ordinal)) {
        throw "Refusing a download URL outside the Jetfin GitHub release path."
    }
    if ($Url -cne "$releaseDownloadPrefix$($release.tag_name)/$AssetName") {
        throw "Release asset URL does not match expected file name $AssetName."
    }
}

$installed = Get-JetfinInstalledProduct

if ($Version) {
    $tag = $Version.TrimStart("v")
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/tags/v$tag" -Headers $headers
} elseif ($Channel -eq "nightly") {
    # Invoke-RestMethod can emit the entire JSON array as a single pipeline object.
    $releases = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases?per_page=20" -Headers $headers
    $bestRelease = $null
    $bestVersion = $null
    $validCount = 0
    foreach ($candidateRelease in $releases) {
        if ($candidateRelease.draft) { continue }
        $candidateTag = [string]$candidateRelease.tag_name
        if (-not $candidateTag.StartsWith("v")) { continue }
        $candidateVersion = ConvertTo-JetfinSemVer $candidateTag
        if (-not $candidateVersion) { continue }
        $validCount++
        if ($null -eq $bestRelease -or (Compare-JetfinSemVer $candidateVersion $bestVersion) -gt 0) {
            $bestRelease = $candidateRelease
            $bestVersion = $candidateVersion
        }
    }
    if ($null -eq $bestRelease) {
        throw "No published Semantic Version release found for the nightly channel."
    }
    if ($installed -and -not (Test-JetfinNewerThanInstalled $bestVersion $installed.Version)) {
        Write-Host "Jetfin $($installed.Version) is already up to date on the nightly channel."
        exit 0
    }
    $release = $bestRelease
} else {
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers $headers
}

if ($release.draft) {
    throw "Refusing to update to a draft build."
}
$targetSemVer = ConvertTo-JetfinSemVer ([string]$release.tag_name)
if (-not $targetSemVer) {
    throw "Release tag '$($release.tag_name)' is not a valid Semantic Version."
}
if ($Channel -eq "stable" -and ($release.prerelease -or $targetSemVer.Pre)) {
    throw "Refusing to update to a prerelease build on the stable channel. Pass -Channel nightly to opt in."
}

$version = ([string]$release.tag_name).TrimStart("v")
$isArm64 = ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") -or ($env:PROCESSOR_ARCHITEW6432 -eq "ARM64")
$arch = if ($isArm64) { "arm64" } else { "x64" }

$assets = @($release.assets)
$asset = $assets |
    Where-Object {
        $_.name -eq "Jetfin-$version-$arch.msi" -or
        $_.name -eq "JellyfinKattri-$version-$arch.msi"
    } |
    Select-Object -First 1
if (-not $asset) {
    $asset = $assets |
        Where-Object {
            $_.name -eq "Jetfin-$version-universal.msi" -or
            $_.name -eq "JellyfinKattri-$version-universal.msi"
        } |
        Select-Object -First 1
}
if (-not $asset) {
    throw "No Windows MSI installer found in release $($release.tag_name)."
}
if ([string]$asset.name -notmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*\.msi$' -or ([string]$asset.name).Contains('..')) {
    throw "Release asset name '$($asset.name)' is not a safe MSI file name."
}

$checksumAsset = $assets |
    Where-Object { $_.name -eq "$($asset.name).sha256" } |
    Select-Object -First 1
if (-not $checksumAsset) {
    throw "No matching SHA-256 file found for $($asset.name)."
}
Assert-JetfinReleaseUrl ([string]$asset.browser_download_url) ([string]$asset.name)
Assert-JetfinReleaseUrl ([string]$checksumAsset.browser_download_url) ([string]$checksumAsset.name)

Write-Host "Jetfin ${version}: $($asset.name)"
Write-Host "Download: $($asset.browser_download_url)"
if ($installed) {
    Write-Host "Installed: $($installed.Version) ($($installed.Scope))"
    $targetMsiVersion = ConvertTo-JetfinMsiVersion $targetSemVer.Numeric
    $installedSemVer = ConvertTo-JetfinSemVer $installed.Version
    if ($installedSemVer) {
        $installedMsiVersion = ConvertTo-JetfinMsiVersion $installedSemVer.Numeric
    } else {
        $installedMsiVersion = ConvertTo-JetfinMsiVersion $installed.Version
    }
    if ($targetMsiVersion -and $installedMsiVersion -and
        (Compare-JetfinMsiVersion $targetMsiVersion $installedMsiVersion) -lt 0) {
        Write-Host "Installed Jetfin $($installed.Version) is newer than $version."
        Write-Host "The Windows MSI cannot downgrade in place. To install $version manually:"
        if ($installed.ProductCode -match '^\{[0-9A-Fa-f-]{36}\}$') {
            Write-Host "  1. Uninstall Jetfin from Settings > Apps, or run: msiexec /x $($installed.ProductCode)"
        } else {
            Write-Host "  1. Uninstall Jetfin from Settings > Apps."
        }
        Write-Host "  2. Download and run: $($asset.browser_download_url)"
        if ($DryRun) { return }
        exit 1
    }
}

if ($DryRun) {
    return
}

$machineScope = ($installed -and $installed.Scope -eq 'machine')
if ($machineScope) {
    Write-Host "Jetfin is installed for all users ($($installed.InstallLocation))."
    $answer = Read-Host "Relaunch the installer elevated for the machine-wide update? [y/N]"
    if ([string]$answer -notmatch '^(?i)(y|yes)$') {
        Write-Host "Update cancelled. Run this script from an elevated PowerShell to update the machine-wide installation."
        exit 1
    }
}

$tempDir = Join-Path $env:TEMP ("jetfin-update-" + [guid]::NewGuid().ToString("N"))
$null = New-Item -ItemType Directory -Path $tempDir
$exitCode = 0
try {
    $installer = Join-Path $tempDir $asset.name
    $checksumFile = Join-Path $tempDir $checksumAsset.name
    Write-Host "Downloading installer and checksum..."
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $installer -UseBasicParsing
    Invoke-WebRequest -Uri $checksumAsset.browser_download_url -OutFile $checksumFile -UseBasicParsing

    $checksumText = (Get-Content -LiteralPath $checksumFile -Raw).Trim()
    if ($checksumText -match "[\r\n]") {
        throw "The release checksum file is malformed."
    }
    $checksumMatch = [regex]::Match($checksumText, '^([0-9a-fA-F]{64})(?:[ \t]+\*?(.+))?$')
    if (-not $checksumMatch.Success) {
        throw "The release checksum file is malformed."
    }
    $expected = $checksumMatch.Groups[1].Value.ToLowerInvariant()
    if ($checksumMatch.Groups[2].Success) {
        $listedName = $checksumMatch.Groups[2].Value.Trim()
        if ($listedName -ne [string]$asset.name) {
            throw "The release checksum names '$listedName', not $($asset.name)."
        }
    }
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $installer).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch for $($asset.name): expected $expected, got $actual"
    }

    Write-Host "Verified SHA-256: $actual"
    Write-Host "Launching installer..."
    $installerArguments = @("/i", "`"$installer`"", "/norestart")
    $startParams = @{
        FilePath = "$env:SystemRoot\System32\msiexec.exe"
        ArgumentList = $installerArguments
        Wait = $true
        PassThru = $true
    }
    if ($machineScope) {
        $installerArguments += "ALLUSERS=1"
        $startParams.ArgumentList = $installerArguments
        $startParams.Verb = "RunAs"
    }
    $result = Start-Process @startParams
    if ($null -eq $result -or $null -eq $result.ExitCode) {
        throw "The installer did not return an exit code."
    }
    $code = [int]$result.ExitCode
    if ($code -eq 0) {
        Write-Host "Update finished. Restart Jetfin if it is still running."
    } elseif ($code -eq 3010 -or $code -eq 1641) {
        Write-Host "Update finished. A restart is required to complete the update (msiexec exit code $code). Restart Jetfin if it is still running."
    } else {
        Write-Host "Update failed: msiexec exited with code $code."
        $exitCode = $code
    }
} finally {
    Remove-Item -LiteralPath $installer, $checksumFile -Force -ErrorAction SilentlyContinue
    try { [IO.Directory]::Delete($tempDir, $false) } catch { Write-Warning "Could not remove the staging directory." }
}
exit $exitCode
