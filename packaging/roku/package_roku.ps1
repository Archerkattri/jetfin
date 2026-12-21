[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$builder = Join-Path $PSScriptRoot 'pack_roku.py'
$python = Get-Command python -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if ($python) {
    & $python.Source $builder
} else {
    & py -3 $builder
}
if ($LASTEXITCODE -ne 0) {
    throw "Roku packaging failed (exit $LASTEXITCODE)."
}
