$ErrorActionPreference = 'Stop'

# A per-user MSI must run in its original user context. Elevate only machine installs.
$productCodes = @(
  '{0D5DC515-3F4C-4C19-B770-1E80F9AB3C2B}',
  '{D42E679C-D36A-4C9C-9967-43534B187F91}'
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
