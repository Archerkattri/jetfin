$ErrorActionPreference = 'Stop'

$productCodes = @(
  '{B8DF00B2-A211-4CD2-A31B-FAD9423CA54B}',
  '{6BB95E2C-0257-48A8-ACFC-842AE1FC5552}'
)

foreach ($productCode in $productCodes) {
  $paths = @(
    "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$productCode",
    "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$productCode"
  )
  if (Get-ItemProperty -Path $paths -ErrorAction SilentlyContinue) {
    Start-ChocolateyProcessAsAdmin `
      -ExeToRun 'msiexec.exe' `
      -Statements "/x $productCode /qn /norestart" `
      -ValidExitCodes @(0, 1605, 3010)
  }
}
