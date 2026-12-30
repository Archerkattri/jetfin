$ErrorActionPreference = 'Stop'
$msi = $env:JETFIN_UPDATE_MSI
$exe = $env:JETFIN_UPDATE_EXE
$script = $env:JETFIN_UPDATE_SCRIPT
$profileArg = $env:JETFIN_UPDATE_PROFILE
$logDir = Join-Path $env:LOCALAPPDATA 'Jetfin'
$log = Join-Path $logDir 'update.log'
$msiLog = Join-Path $logDir 'msi-update.log'
try { New-Item -ItemType Directory -Force -Path $logDir | Out-Null } catch {}
function Write-UpdateLog($message) {
    try { Add-Content -LiteralPath $log -Value ("{0} {1}" -f (Get-Date -Format o), $message) } catch {}
}
function Test-DirectoryWritable($dir) {
    if ([string]::IsNullOrWhiteSpace($dir) -or -not (Test-Path -LiteralPath $dir -PathType Container)) {
        return $false
    }
    $probe = Join-Path $dir (".jetfin-update-probe-{0}.tmp" -f [guid]::NewGuid())
    try {
        [System.IO.File]::Open($probe, [System.IO.FileMode]::CreateNew).Dispose()
        Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue
        return $true
    } catch {
        return $false
    }
}
function Resolve-RelaunchExe($preferredExe) {
    $candidates = @(
        $preferredExe,
        (Join-Path $env:LOCALAPPDATA 'Programs\Jellyfin Kattri\jellyfin-kattri.exe'),
        (Join-Path $env:ProgramFiles 'Jellyfin Kattri\jellyfin-kattri.exe')
    )
    foreach ($candidate in $candidates) {
        if (-not [string]::IsNullOrWhiteSpace($candidate) -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            return $candidate
        }
    }
    return $null
}
function Start-JetfinRelaunch($targetExe, $profileName) {
    if ([string]::IsNullOrWhiteSpace($targetExe)) { return }
    if (-not [string]::IsNullOrWhiteSpace($profileName)) {
        Start-Process -FilePath $targetExe -ArgumentList @('--profile', $profileName)
    } else {
        Start-Process -FilePath $targetExe
    }
}
$exitCode = 1
$canRelaunch = $false
try {
    Write-UpdateLog "Starting silent update from $msi"
    $old = Get-Process -Id ([int]$env:JETFIN_UPDATE_PID) -ErrorAction SilentlyContinue
    if ($old -and -not $old.WaitForExit(30000)) { throw "The running app did not exit." }
    $canRelaunch = $true
    $installDir = if ($exe) { Split-Path -Parent $exe } else { $null }
    # An elevated process can write Program Files. Preserve the MSI install
    # scope even when the update was started as an administrator.
    $machineRoot = $env:ProgramFiles.TrimEnd('\') + '\'
    $needsElevation = $exe.StartsWith($machineRoot, [StringComparison]::OrdinalIgnoreCase) -or
        -not (Test-DirectoryWritable $installDir)
    $installerArguments = @('/i', ('"' + $msi + '"'), '/qn', '/norestart', '/l*v', ('"' + $msiLog + '"'))
    $options = @{}
    if ($needsElevation) {
        $installerArguments += 'ALLUSERS=1'
        $options.Verb = 'RunAs'
    }
    $result = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList $installerArguments -Wait -PassThru -WindowStyle Hidden @options
    $exitCode = $result.ExitCode
    Write-UpdateLog "msiexec exited with $exitCode"
} catch {
    Write-UpdateLog ("Update failed: " + $_.Exception.Message)
    $exitCode = 1
}
$success = $exitCode -in 0,1641,3010
$relaunchExe = Resolve-RelaunchExe $exe
if ($success) {
    Write-UpdateLog "Update succeeded; relaunching $relaunchExe"
    try { Start-JetfinRelaunch $relaunchExe $profileArg } catch {
        Write-UpdateLog ("Relaunch failed: " + $_.Exception.Message)
    }
} else {
    try {
        Add-Type -AssemblyName System.Windows.Forms
        [System.Windows.Forms.MessageBox]::Show("Jetfin update did not complete (code $exitCode). See $log for details.", "Jetfin update", 'OK', 'Warning') | Out-Null
    } catch {}
    if ($canRelaunch) {
        try { Start-JetfinRelaunch $relaunchExe $profileArg } catch {}
    }
}
Remove-Item -LiteralPath $msi -ErrorAction SilentlyContinue
if ($script) { Remove-Item -LiteralPath $script -ErrorAction SilentlyContinue }
$dir = Split-Path -Parent $msi
if ($dir -and (Split-Path -Leaf $dir).StartsWith('jetfin-update-')) {
    # Delete an empty staging directory only. Never recurse into unknown files.
    try { [System.IO.Directory]::Delete($dir, $false) } catch {}
}
exit $exitCode
