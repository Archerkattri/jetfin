$ErrorActionPreference = 'Stop'

# A per-user MSI must run in its original user context. Elevate only machine installs.
$productCodes = @(
  '{48FF76E0-D735-40D5-8DC4-1CD9AC3677D7}',
  '{31EF7FAA-E81A-4CB8-B795-F8DDA9736284}'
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
