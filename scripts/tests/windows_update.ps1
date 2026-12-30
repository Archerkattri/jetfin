# Exercise the embedded helper in a disposable tree with no real process launches.
if ($env:OS -ne 'Windows_NT') { return }
$ErrorActionPreference = 'Stop'
$helper = Resolve-Path (Join-Path $PSScriptRoot '../../proofs/egui-client/src/worker/windows_update.ps1')
$fixture = Join-Path ([IO.Path]::GetTempPath()) ("jetfin helper test " + [guid]::NewGuid())
$saved = @{}
foreach ($name in 'LOCALAPPDATA', 'ProgramFiles', 'JETFIN_UPDATE_MSI', 'JETFIN_UPDATE_EXE',
    'JETFIN_UPDATE_SCRIPT', 'JETFIN_UPDATE_PID', 'JETFIN_UPDATE_PROFILE') {
    $saved[$name] = [Environment]::GetEnvironmentVariable($name)
}

function Get-Process {
    param($Id, $ErrorAction)
    if ($Id -ne 17) { throw 'Unexpected PID' }
    $old = [pscustomobject]@{ Exited = $oldExited }
    Add-Member -InputObject $old -MemberType ScriptMethod -Name WaitForExit -Value {
        param($timeout)
        return $this.Exited -and $timeout -eq 30000
    }
    return $old
}
function Add-Type { throw 'Suppress interactive error dialogs in fixtures' }
function Start-Process {
    param($FilePath, $ArgumentList, $Verb, [switch]$Wait, [switch]$PassThru, $WindowStyle)
    $calls.Add([pscustomobject]@{
        Path = $FilePath
        Arguments = $ArgumentList
        Verb = $Verb
        Waited = $Wait -and $PassThru
    })
    if ($Wait) { return [pscustomobject]@{ ExitCode = $simulatedCode } }
}

try {
    $env:LOCALAPPDATA = Join-Path $fixture 'User Data'
    $env:ProgramFiles = Join-Path $fixture 'Program Files'
    $env:JETFIN_UPDATE_PID = '17'
    $cases = 0
    foreach ($machine in $false, $true) {
        $base = if ($machine) { $env:ProgramFiles } else { Join-Path $env:LOCALAPPDATA 'Programs' }
        $install = Join-Path $base 'Jellyfin Kattri'
        $null = New-Item -ItemType Directory -Path $install -Force
        $env:JETFIN_UPDATE_EXE = Join-Path $install 'jellyfin-kattri.exe'
        [IO.File]::WriteAllText($env:JETFIN_UPDATE_EXE, 'fixture only')
        foreach ($simulatedCode in 0, 3010, 1641, 1603, -1) {
            $oldExited = $simulatedCode -ne -1
            foreach ($profileName in '', 'family-room') {
                $env:JETFIN_UPDATE_PROFILE = $profileName
                $dir = Join-Path $fixture ("jetfin-update-" + [guid]::NewGuid())
                $null = New-Item -ItemType Directory -Path $dir
                $env:JETFIN_UPDATE_MSI = Join-Path $dir 'package file.msi'
                $env:JETFIN_UPDATE_SCRIPT = Join-Path $dir 'update.ps1'
                $sentinel = Join-Path $dir 'unrelated.txt'
                foreach ($path in $sentinel, $env:JETFIN_UPDATE_MSI, $env:JETFIN_UPDATE_SCRIPT) {
                    [IO.File]::WriteAllText($path, 'fixture only')
                }
                $calls = [Collections.Generic.List[object]]::new()
                & $helper
                $result = $LASTEXITCODE
                if (!$oldExited) {
                    if ($calls.Count -or !$result) { throw 'An app still running must prevent install and relaunch.' }
                } else {
                    if ($result -ne $simulatedCode -or $calls.Count -ne 2) { throw 'Expected one installer and one relaunch.' }
                    $msi, $restart = $calls
                    if ($msi.Path -ne "$env:SystemRoot\System32\msiexec.exe" -or !$msi.Waited -or
                        $msi.Arguments -notcontains '/qn' -or $msi.Arguments -notcontains '/norestart' -or
                        $msi.Arguments -notcontains ('"' + $env:JETFIN_UPDATE_MSI + '"')) { throw 'Invalid MSI handoff.' }
                    if (($msi.Verb -eq 'RunAs') -ne $machine -or
                        ($msi.Arguments -contains 'ALLUSERS=1') -ne $machine) { throw 'Installation scope changed.' }
                    $expected = if ($profileName) { "--profile $profileName" } else { '' }
                    if ($restart.Path -ne $env:JETFIN_UPDATE_EXE -or $restart.Verb -or
                        ($restart.Arguments -join ' ') -ne $expected) { throw 'Wrong executable or profile.' }
                }
                if (!(Test-Path -LiteralPath $sentinel) -or (Test-Path -LiteralPath $env:JETFIN_UPDATE_MSI) -or
                    (Test-Path -LiteralPath $env:JETFIN_UPDATE_SCRIPT)) { throw 'Cleanup must remove only the two staged files.' }
                $cases++
            }
        }
    }
    Write-Output "PASS $cases Windows updater fixture cases"
    # Negative fixture cases invoke the helper with non-zero exit codes; reset so callers
    # (such as GitHub Actions' PowerShell step wrapper) do not see the last simulated error.
    $global:LASTEXITCODE = 0
} finally {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
    if ((Test-Path -LiteralPath $fixture) -and
        [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($fixture)) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($fixture) -like 'jetfin helper test *') {
        Remove-Item -LiteralPath $fixture -Recurse -Force
    }
}
