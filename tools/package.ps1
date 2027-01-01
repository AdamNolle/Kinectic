[CmdletBinding()]
param([string]$VCRuntime)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'target'
$release = Join-Path $target 'release'
$dist = Join-Path $root 'dist'
$sourceName = 'libusb-1.0.30.tar.bz2'
$sourceArchive = Join-Path $target $sourceName
$sourceHash = 'FEA36F34F9156400209595E300840767AB1A385EDE1DC7EE893015AEA9C6DBAF'
$openKinectRevision = '09a1f098040d00e6070c18174904547ec31d2774'
$openKinect = Join-Path $target 'libfreenect'
$libusbDllHash = '7CBF37E76DAE9C840C7E8DBF7348EE8897DCC86C8BA45E46ADA60B89411569F7'

function Invoke-Checked([string]$Process, [string[]]$Arguments) {
    & $Process @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Process exited with code $LASTEXITCODE."
    }
}

function Assert-X64([string]$FilePath) {
    $stream = [IO.File]::OpenRead($FilePath)
    try {
        $reader = [IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Expected a Windows binary: $FilePath" }
        $null = $stream.Seek(0x3c, [IO.SeekOrigin]::Begin)
        $header = $reader.ReadInt32()
        $null = $stream.Seek($header, [IO.SeekOrigin]::Begin)
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected a Windows x64 binary: $FilePath"
        }
    } finally {
        $stream.Dispose()
    }
}

if (-not $VCRuntime) {
    $programs = [Environment]::GetFolderPath('ProgramFilesX86')
    $vswhere = Join-Path $programs 'Microsoft Visual Studio\Installer\vswhere.exe'
    $installations = Invoke-Checked $vswhere @('-products', '*', '-property', 'installationPath')
    $candidates = foreach ($installation in $installations) {
        Get-ChildItem -Path (Join-Path $installation 'VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT/vcruntime140.dll') -File
    }
    $VCRuntime = $candidates | Sort-Object { $_.VersionInfo.FileVersionRaw } -Descending |
        Select-Object -First 1 -ExpandProperty FullName
    if (-not $VCRuntime) {
        throw 'Pass -VCRuntime with the x64 vcruntime140.dll path from the Visual Studio VC Redist directory.'
    }
}

if ((Split-Path -Leaf $VCRuntime) -ine 'vcruntime140.dll') {
    throw 'Pass the x64 vcruntime140.dll from the Visual Studio VC Redist directory.'
}
$assemblyFiles = @(
    (Join-Path $release 'kinectic.exe'),
    (Join-Path $release 'freenect.dll'),
    (Join-Path $release 'libusb-1.0.dll'),
    (Join-Path $target 'winusb.exe'),
    $VCRuntime
)
foreach ($binary in $assemblyFiles) { Assert-X64 $binary }
if ((Get-FileHash -LiteralPath (Join-Path $release 'libusb-1.0.dll')).Hash -ne $libusbDllHash) {
    throw 'The release libusb DLL is different from the pinned upstream x64 build.'
}
$git = (Get-Command git.exe).Source
$actualRevision = Invoke-Checked $git @('-C', $openKinect, 'rev-parse', 'HEAD')
$localChanges = Invoke-Checked $git @('-C', $openKinect, 'status', '--porcelain', '--untracked-files=no')
if ($actualRevision -ne $openKinectRevision -or $localChanges) {
    throw 'Build with tools/windows.ps1 from the pinned unmodified OpenKinect revision.'
}
$builtFreenect = Join-Path $target 'fn/lib/Release/freenect.dll'
if ((Get-FileHash -LiteralPath (Join-Path $release 'freenect.dll')).Hash -ne (Get-FileHash -LiteralPath $builtFreenect).Hash) {
    throw 'The release freenect DLL is different from the local pinned OpenKinect build.'
}

$work = Join-Path $target ('package-' + [guid]::NewGuid().ToString('N'))
$package = Join-Path $work 'Kinectic-Windows-x64'
New-Item -ItemType Directory -Path $package | Out-Null
try {
    if (-not (Test-Path -LiteralPath $sourceArchive -PathType Leaf)) {
        $download = Join-Path $work $sourceName
        Invoke-Checked 'curl.exe' @('--fail', '--location', '--silent', '--show-error', '--output', $download,
            "https://github.com/libusb/libusb/releases/download/v1.0.30/$sourceName")
        if ((Get-FileHash -LiteralPath $download).Hash -ne $sourceHash) { throw 'Unexpected libusb source archive.' }
        Copy-Item -LiteralPath $download -Destination $sourceArchive
    }
    if ((Get-FileHash -LiteralPath $sourceArchive).Hash -ne $sourceHash) { throw 'Unexpected libusb source archive.' }

    $licenses = Join-Path $package 'licenses'
    $sources = Join-Path $package 'source'
    $docs = Join-Path $package 'docs'
    New-Item -ItemType Directory -Path $licenses, $sources, $docs | Out-Null
    Copy-Item -LiteralPath $assemblyFiles -Destination $package
    Copy-Item -LiteralPath (Join-Path $root 'README.md'), (Join-Path $root 'assets/kinectic.ico'),
        (Join-Path $root 'tools/Set up camera.cmd') -Destination $package
    $assets = New-Item -ItemType Directory -Path (Join-Path $package 'assets')
    Copy-Item -LiteralPath (Join-Path $root 'assets/kinectic.png') -Destination $assets.FullName
    foreach ($doc in @('distribution.md', 'freenect.md', 'motor.md', 'cad.md', 'mcp.md', 'scanning.md', 'preservation.md', 'review.png', 'performance.svg', 'performance.md', 'dlss.md')) {
        Copy-Item -LiteralPath (Join-Path $root "docs/$doc") -Destination $docs
    }
    foreach ($license in @('archivo-OFL.txt', 'instrumentserif-OFL.txt')) {
        Copy-Item -LiteralPath (Join-Path $root "assets/$license") -Destination $licenses
    }
    Copy-Item -LiteralPath $sourceArchive -Destination $sources
    Copy-Item -LiteralPath (Join-Path $root 'tools/winusb.cpp') -Destination $sources
    foreach ($license in @('NOTICE', 'CONTRIB', 'APACHE20')) {
        Copy-Item -LiteralPath (Join-Path $root "src/native/control/$license") -Destination (Join-Path $licenses "Rust-camera-$license.txt")
    }
    foreach ($license in @('APACHE20', 'GPL2')) {
        Copy-Item -LiteralPath (Join-Path $openKinect $license) -Destination (Join-Path $licenses "OpenKinect-$license.txt")
    }
    Copy-Item -LiteralPath (Join-Path $target 'usb/README.txt') -Destination (Join-Path $licenses 'libusb-Windows-README.txt')
    $sevenZip = (Get-Command 7z.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
    if (!$sevenZip) {
        $candidate = Join-Path $env:ProgramFiles '7-Zip/7z.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { $sevenZip = $candidate }
    }
    if ($sevenZip) {
        Invoke-Checked $sevenZip @('x', '-y', "-o$work", $sourceArchive) | Out-Null
        $sourceTar = Join-Path $work 'libusb-1.0.30.tar'
        Invoke-Checked $sevenZip @('x', '-y', "-o$work", $sourceTar, 'libusb-1.0.30/COPYING') | Out-Null
    } else {
        Invoke-Checked 'tar.exe' @('-xf', $sourceArchive, '-C', $work, 'libusb-1.0.30/COPYING')
    }
    Copy-Item -LiteralPath (Join-Path $work 'libusb-1.0.30/COPYING') -Destination (Join-Path $licenses 'libusb-COPYING.txt')
    $openKinectArchive = Join-Path $sources "libfreenect-$openKinectRevision.zip"
    Invoke-Checked $git @('-C', $openKinect, 'archive', '--format=zip', '--prefix=libfreenect/',
        "--output=$openKinectArchive", $openKinectRevision)
    @'
OpenKinect libfreenect, pinned revision 09a1f098040d00e6070c18174904547ec31d2774
https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774

libusb 1.0.30, upstream VS2022 Windows x64 DLL
https://github.com/libusb/libusb/releases/tag/v1.0.30

Microsoft Visual C++ v14 Runtime, app-local x64 redistributable
https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution
'@ | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $licenses 'Third-party notices.txt')

    $archiveName = 'Kinectic-Windows-x64.zip'
    $stagedArchive = Join-Path $work $archiveName
    Compress-Archive -LiteralPath $package -DestinationPath $stagedArchive
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    $output = Join-Path $dist $archiveName
    Move-Item -LiteralPath $stagedArchive -Destination $output -Force
    Get-Item -LiteralPath $output
    Get-FileHash -LiteralPath $output
} finally {
    $resolvedWork = (Resolve-Path -LiteralPath $work).ProviderPath
    $targetPath = (Resolve-Path -LiteralPath $target).ProviderPath
    if ((Split-Path -Parent $resolvedWork) -eq $targetPath -and (Split-Path -Leaf $resolvedWork) -match '^package-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $resolvedWork -Recurse -Force
    }
}
