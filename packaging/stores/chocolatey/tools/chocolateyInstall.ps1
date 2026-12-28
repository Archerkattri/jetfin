$ErrorActionPreference = 'Stop'

if (-not [Environment]::Is64BitOperatingSystem) {
  throw 'Jetfin requires x64 or ARM64 Windows.'
}

$version = '1.0.14'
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
  $packageArgs.checksum = '6f7f4305838742f1586dada85716186887db0b4b9098a0b267430a52cd796be4'
} else {
  $packageArgs.url = "$baseUrl/JellyfinKattri-$version-x64.msi"
  $packageArgs.checksum = '7367d259b9d41d0d04ee59fccaf2c8009711c0a369875d9f2645a640d09beb7f'
}

Install-ChocolateyPackage @packageArgs
