$ErrorActionPreference = 'Stop'

if (-not [Environment]::Is64BitOperatingSystem) {
  throw 'Jetfin requires x64 or ARM64 Windows.'
}

$version = '1.0.15'
$baseUrl = "https://github.com/Archerkattri/jetfin/releases/download/v$version"
$isArm64 = ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') -or ($env:PROCESSOR_ARCHITEW6432 -eq 'ARM64')

$packageArgs = @{
  packageName    = 'jetfin'
  fileType       = 'msi'
  silentArgs     = '/qn /norestart ALLUSERS=1 MSIINSTALLPERUSER=""'
  validExitCodes = @(0, 3010)
  checksumType   = 'sha256'
}

if ($isArm64) {
  $packageArgs.url = "$baseUrl/JellyfinKattri-$version-arm64.msi"
  $packageArgs.checksum = '3607795ee956436e24b6ab86ff5e8da8e42c3a514666497934b0dc309df5ef48'
} else {
  $packageArgs.url = "$baseUrl/JellyfinKattri-$version-x64.msi"
  $packageArgs.checksum = 'b19da051ca58fa918e43248870f8377f05fbb93345b69e33204408cc8daf17e2'
}

Install-ChocolateyPackage @packageArgs
