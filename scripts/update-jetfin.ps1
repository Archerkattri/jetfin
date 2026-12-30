param(
    [string]$Version = "",
    [ValidateSet("stable", "nightly")]
    [string]$Channel = "stable",
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$repo = "Archerkattri/jetfin"
$headers = @{ "User-Agent" = "Jetfin-Update" }

if ($Version) {
    $tag = $Version.TrimStart("v")
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/tags/v$tag" -Headers $headers
} elseif ($Channel -eq "nightly") {
    $releases = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases?per_page=20" -Headers $headers
    $release = $releases | Where-Object { -not $_.draft } | Select-Object -First 1
    if (-not $release) {
        throw "No published release found for the nightly channel."
    }
} else {
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers $headers
}

if ($release.draft -or ($Channel -eq "stable" -and $release.prerelease)) {
    throw "Refusing to update to a draft or prerelease build on the stable channel. Pass -Channel nightly to opt in."
}

$version = $release.tag_name.TrimStart("v")
$isArm64 = ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") -or ($env:PROCESSOR_ARCHITEW6432 -eq "ARM64")
$arch = if ($isArm64) { "arm64" } else { "x64" }

$asset = $release.assets |
    Where-Object { $_.name -eq "JellyfinKattri-$version-$arch.msi" } |
    Select-Object -First 1
if (-not $asset) {
    $asset = $release.assets |
        Where-Object { $_.name -eq "JellyfinKattri-$version-universal.msi" } |
        Select-Object -First 1
}
if (-not $asset) {
    throw "No Windows MSI installer found in release $($release.tag_name)."
}

$checksumAsset = $release.assets |
    Where-Object { $_.name -eq "$($asset.name).sha256" } |
    Select-Object -First 1
if (-not $checksumAsset) {
    throw "No matching SHA-256 file found for $($asset.name)."
}

Write-Host "Jetfin ${version}: $($asset.name)"
Write-Host "Download: $($asset.browser_download_url)"
if ($DryRun) {
    return
}

$tempDir = Join-Path $env:TEMP ("jetfin-update-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tempDir | Out-Null

try {
    $installer = Join-Path $tempDir $asset.name
    $checksumFile = Join-Path $tempDir $checksumAsset.name
    Write-Host "Downloading installer and checksum..."
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $installer -UseBasicParsing
    Invoke-WebRequest -Uri $checksumAsset.browser_download_url -OutFile $checksumFile -UseBasicParsing

    $expected = ((Get-Content -LiteralPath $checksumFile -Raw).Trim() -split "\s+")[0].ToLowerInvariant()
    if ($expected -notmatch "^[0-9a-f]{64}$") {
        throw "The release checksum file is malformed."
    }
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $installer).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch for $($asset.name): expected $expected, got $actual"
    }

    Write-Host "Verified SHA-256: $actual"
    Write-Host "Launching installer..."
    Start-Process -FilePath "msiexec.exe" -ArgumentList @("/i", "`"$installer`"") -Wait
    Write-Host "Update finished. Restart Jetfin if it is still running."
} finally {
    Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
}
