$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot

[xml]$manifest = Get-Content -LiteralPath (Join-Path $root 'resources/app.manifest') -Raw
$windowsVersion = [string]$manifest.assembly.assemblyIdentity.version
if ($windowsVersion -notmatch '^\d+\.\d+\.\d+\.0$') {
    throw 'CountingMomo assemblyIdentity version must use X.Y.Z.0.'
}

$versionParts = foreach ($part in $windowsVersion.Split('.')) {
    $value = [int]$part
    if ($value -gt 65535) {
        throw 'Version parts must be between 0 and 65535.'
    }
    $value
}
$version = ($versionParts[0..2] -join '.')
$expectedVersion = ($versionParts -join '.')

$exe = Join-Path $root 'target/release/CountingMomo.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw "Release executable not found. Run 'cargo build --release' first."
}

$info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
if (-not ($info.FileVersion -and $info.ProductVersion)) {
    throw "Executable version information is missing. Run 'cargo build --release' first."
}
$fileVersion = (@($info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart) -join '.')
$productVersion = (@($info.ProductMajorPart, $info.ProductMinorPart, $info.ProductBuildPart, $info.ProductPrivatePart) -join '.')
if ($fileVersion -ne $expectedVersion -or $productVersion -ne $expectedVersion) {
    throw "Executable version mismatch: expected $expectedVersion, file version $fileVersion, product version $productVersion. Run 'cargo build --release' first."
}

$licensePath = Join-Path $root 'LICENSE'
if (-not (Test-Path -LiteralPath $licensePath -PathType Leaf)) {
    throw 'License file not found: LICENSE.'
}

$dist = Join-Path $root 'dist'
$zipName = "CountingMomo-$version-x64.zip"
New-Item -ItemType Directory -Force -Path $dist | Out-Null

# 暂存目录每次独立创建，只清理本次暂存内容，不触碰已有发行目录和用户数据。
$staging = Join-Path $dist ('.package-' + [System.IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $staging | Out-Null
try {
    $directory = Join-Path $staging 'CountingMomo'
    New-Item -ItemType Directory -Path $directory | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $directory 'CountingMomo.exe')
    Copy-Item -LiteralPath $licensePath -Destination (Join-Path $directory 'LICENSE')

    $temporaryZip = Join-Path $staging $zipName
    Compress-Archive -LiteralPath $directory -DestinationPath $temporaryZip -CompressionLevel Optimal

    $destination = Join-Path $dist $zipName
    Copy-Item -LiteralPath $temporaryZip -Destination $destination -Force

    $sha256 = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant()
    $checksumsPath = Join-Path $dist 'SHA256SUMS.txt'
    # 显式输出无 BOM 的 UTF-8 与 LF，避免 Windows PowerShell 5.1 写入 BOM。
    [System.IO.File]::WriteAllText($checksumsPath, "$sha256  $zipName`n", [System.Text.UTF8Encoding]::new($false))

    Write-Host "Package created: $destination"
    Write-Host "Checksums created: $checksumsPath"
} finally {
    Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
}
