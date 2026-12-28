$ErrorActionPreference = 'Stop'

# A per-user MSI must run in its original user context. Elevate only machine installs.
$productCodes = @(
  '{B8DF00B2-A211-4CD2-A31B-FAD9423CA54B}',
  '{6BB95E2C-0257-48A8-ACFC-842AE1FC5552}'
)

foreach ($productCode in $productCodes) {
  $machinePaths = @(
    "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$productCode",
    "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$productCode"
  )
  $userPaths = @(
    "HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$productCode",
    "HKCU:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$productCode"
  )

  if (Get-ItemProperty -Path $machinePaths -ErrorAction SilentlyContinue) {
    Start-ChocolateyProcessAsAdmin `
      -ExeToRun 'msiexec.exe' `
      -Statements "/x $productCode /qn /norestart" `
      -ValidExitCodes @(0, 1605, 3010)
  } elseif (Get-ItemProperty -Path $userPaths -ErrorAction SilentlyContinue) {
    $proc = Start-Process `
      -FilePath 'msiexec.exe' `
      -ArgumentList "/x $productCode /qn /norestart" `
      -Wait `
      -PassThru
    if (@(0, 1605, 3010) -notcontains $proc.ExitCode) {
      throw "Per-user uninstall failed for $productCode with exit code $($proc.ExitCode)."
    }
  }
}
