[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$releaseVersion = $Version -replace '\Av', ''
if ($releaseVersion -notmatch '\A(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){2}\z') {
    throw 'Usage: ./scripts/release-version.ps1 <X.Y.Z>. A leading v is optional; version parts must not have leading zeros.'
}
foreach ($part in $releaseVersion.Split('.')) {
    if ([int]$part -gt [uint16]::MaxValue) {
        throw 'Version parts must be between 0 and 65535.'
    }
}

$root = Split-Path -Parent $PSScriptRoot
$fields = @(
    @{
        File = 'resources/app.manifest'
        Pattern = '<assemblyIdentity\b(?=[^>]*\sname="CountingMomo")[^>]*?\sversion="(?<version>[^"]+)"'
        Value = "$releaseVersion.0"
    }
    @{
        File = 'Cargo.toml'
        Pattern = '(?ms)^\[package\][ \t]*\r?\n(?:(?!^[ \t]*\[).)*?^[ \t]*version[ \t]*=[ \t]*"(?<version>[^"\r\n]+)"'
        Value = $releaseVersion
    }
    @{
        File = 'Cargo.lock'
        Pattern = '(?m)^\[\[package\]\]\r?\nname = "counting-momo"\r?\nversion = "(?<version>[^"\r\n]+)"'
        Value = $releaseVersion
    }
)

# Validate all three fields before writing so an unexpected file layout cannot leave versions out of sync.
$updates = foreach ($field in $fields) {
    $path = Join-Path $root $field.File
    $content = [IO.File]::ReadAllText($path)
    $hits = [regex]::Matches($content, $field.Pattern)
    if ($hits.Count -ne 1) {
        throw "Expected exactly one CountingMomo version field in $($field.File). No files were changed."
    }

    $current = $hits[0].Groups['version']
    if ($current.Value -cne $field.Value) {
        @{
            Path = $path
            Content = $content.Remove($current.Index, $current.Length).Insert($current.Index, $field.Value)
        }
    }
}

foreach ($update in $updates) {
    [IO.File]::WriteAllText($update.Path, $update.Content)
}

Write-Host "Version files set to $releaseVersion (release tag: v$releaseVersion)."
Write-Host 'Review git diff and commit the version changes before tagging the release.'
