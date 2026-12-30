# Read compiled MSI databases without running installer actions.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Dist,
    [Parameter(Mandatory)][string]$Version,
    [ValidateSet('x64','arm64','universal')]
    [string[]]$Platform = @('x64','arm64','universal')
)
$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^(\d+\.\d+\.\d+(?:\.\d+)?)(?:-[0-9A-Za-z.-]+)?$') {
    throw "Version '$Version' is not a valid MSI or SemVer release version."
}
$msiVersion = $Matches[1]
$installer = New-Object -ComObject WindowsInstaller.Installer

function Read-InstallerPairs($Database, [string]$Sql) {
    $view = $Database.OpenView($Sql)
    $pairs = @{}
    try {
        $null = $view.Execute()
        while ($row = $view.Fetch()) {
            $pairs.Add($row.StringData(1), $row.StringData(2))
        }
    } finally {
        $null = $view.Close()
    }
    return $pairs
}

$codes = @{}
foreach ($arch in $Platform) {
    $name = "JellyfinKattri-$Version-$arch.msi"
    $path = (Get-Item -LiteralPath (Join-Path $Dist $name)).FullName
    $db = $installer.OpenDatabase($path, 0)
    $properties = Read-InstallerPairs $db 'SELECT Property, Value FROM Property'
    if ($properties.ProductVersion -ne "$msiVersion" -or $properties.ProductName -ne 'Jetfin' -or
        $properties.UpgradeCode -ne '{35630542-A9E3-4ADD-AA5E-51534AC570F5}' -or
        $properties.ALLUSERS -ne '2' -or $properties.MSIINSTALLPERUSER -ne '1' -or
        !$properties.ProductCode -or $codes.ContainsKey($properties.ProductCode)) {
        throw "$name has unexpected identity, scope or duplicate ProductCode"
    }
    $codes.Add($properties.ProductCode, $arch)
    $actions = Read-InstallerPairs $db 'SELECT Action, Sequence FROM InstallExecuteSequence'
    $last = 0
    foreach ($action in 'FindRelatedProducts','LaunchConditions','InstallValidate',
        'InstallInitialize','RemoveExistingProducts','ProcessComponents','RemoveRegistryValues',
        'RemoveShortcuts','RemoveFiles','RemoveFolders','InstallFiles','CreateShortcuts',
        'WriteRegistryValues','InstallFinalize') {
        if ([int]$actions[$action] -le $last) {
            throw "$name missing or misordered action $action after sequence $last"
        }
        $last = [int]$actions[$action]
    }
    $launch = Read-InstallerPairs $db 'SELECT `Condition`, Description FROM LaunchCondition'
    if (!$launch.ContainsKey('NOT WIX_DOWNGRADE_DETECTED')) {
        throw "$name missing downgrade guard"
    }
    if ($arch -eq 'universal') {
        $conditions = Read-InstallerPairs $db 'SELECT Component, `Condition` FROM Component'
        foreach ($kind in 'ExecutableComponent','LibmpvComponent') {
            if ($conditions["X64$kind"] -cne 'KATTRI_ARM64<>"ARM64"' -or
                $conditions["Arm64$kind"] -cne 'KATTRI_ARM64="ARM64"') {
                throw "$name unexpected architecture condition for $kind"
            }
        }
    }
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Get-Content -LiteralPath "$path.sha256" -Raw).Trim() -cne "$hash  $name") {
        throw "$name checksum mismatch"
    }
    Write-Output "$name compiled metadata and checksum OK $hash"
}
