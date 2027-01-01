$ErrorActionPreference = 'Stop'

if (-not [Environment]::Is64BitOperatingSystem) {
  throw 'Jetfin requires x64 or ARM64 Windows.'
}

$version = '1.0.16'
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
  $packageArgs.checksum = '8e51d90de4e933e54d8c2b73fc1b6b331d71794f442ec6c3ea264168e841cb0a'
} else {
  $packageArgs.url = "$baseUrl/JellyfinKattri-$version-x64.msi"
  $packageArgs.checksum = '6140a53585ffae3f0de433dd8f8c3059dc7db0bbb5378b5f1457b31bed46db74'
}

Install-ChocolateyPackage @packageArgs
