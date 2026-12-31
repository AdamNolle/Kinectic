[CmdletBinding()]
param(
    [string]$Destination,
    [string]$VCRuntime
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'target'
$dist = Join-Path $root 'dist'
$utf8 = [Text.UTF8Encoding]::new($false)
$openKinectRevision = '09a1f098040d00e6070c18174904547ec31d2774'
$libusbSource = 'libusb-1.0.30.tar.bz2'
$libusbSourceHash = 'FEA36F34F9156400209595E300840767AB1A385EDE1DC7EE893015AEA9C6DBAF'
$libusbWindowsHash = '7FB1DFEC805B97983763D7D0AE244320DA12ADD1003D4249C96CC4D586398C79'

function Invoke-Checked([string]$Process, [string[]]$Arguments) {
    & $Process @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Process exited $LASTEXITCODE." }
}

function Copy-Verified([string]$Path, [string]$Hash, [string]$Output) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Hash) {
        throw "Unexpected SHA-256 for $Path."
    }
    Copy-Item -LiteralPath $Path -Destination $Output
}

$revision = Invoke-Checked 'git.exe' @('-C', $root, 'rev-parse', '--verify', 'HEAD')
$changed = Invoke-Checked 'git.exe' @('-C', $root, 'status', '--porcelain', '--untracked-files=no')
if ($changed) { throw 'Commit tracked source changes before creating a preservation bundle.' }

$name = "Kinectic-Preservation-$($revision.Substring(0, 12))"
if (-not $Destination) { $Destination = $dist }
$Destination = [IO.Path]::GetFullPath($Destination)
New-Item -ItemType Directory -Force -Path $Destination, $target | Out-Null
$output = Join-Path $Destination "$name.zip"
$sidecar = "$output.sha256"
if ((Test-Path -LiteralPath $output) -or (Test-Path -LiteralPath $sidecar)) {
    throw "A preservation bundle already exists at $output."
}

$work = Join-Path $target ('preserve-' + [guid]::NewGuid().ToString('N'))
$bundle = Join-Path $work $name
$source = Join-Path $bundle 'Kinectic'
$native = Join-Path $bundle 'native'
New-Item -ItemType Directory -Path $bundle, $native | Out-Null
try {
    $snapshot = Join-Path $work 'tracked.tar'
    Invoke-Checked 'git.exe' @('-C', $root, 'archive', '--format=tar', '--prefix=Kinectic/',
        "--output=$snapshot", $revision)
    Invoke-Checked 'tar.exe' @('-xf', $snapshot, '-C', $bundle)

    Push-Location -LiteralPath $source
    try {
        $config = Invoke-Checked 'cargo.exe' @('vendor', '--locked', '--versioned-dirs', 'vendor')
        $configPath = Join-Path $source '.cargo/config.toml'
        if (Test-Path -LiteralPath $configPath) { throw 'The snapshot already contains a Cargo configuration.' }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $configPath) | Out-Null
        [IO.File]::WriteAllLines($configPath, [string[]]$config, $utf8)

        $previousCargoHome = $env:CARGO_HOME
        try {
            $env:CARGO_HOME = Join-Path $work 'empty-cargo-home'
            Invoke-Checked 'cargo.exe' @('metadata', '--offline', '--locked', '--format-version=1') | Out-Null
        } finally {
            $env:CARGO_HOME = $previousCargoHome
        }
    } finally {
        Pop-Location
    }

    Push-Location -LiteralPath $root
    try {
        Invoke-Checked 'cargo.exe' @('build', '--locked', '--release', '--target-dir', $target)
        $package = Join-Path $PSScriptRoot 'package.ps1'
        if ($VCRuntime) { & $package -VCRuntime $VCRuntime | Out-Host }
        else { & $package | Out-Host }
    } finally {
        Pop-Location
    }

    Copy-Item -LiteralPath (Join-Path $dist 'Kinectic-Windows-x64.zip') -Destination $bundle
    Copy-Verified (Join-Path $target $libusbSource) $libusbSourceHash (Join-Path $native $libusbSource)
    Copy-Verified (Join-Path $target 'usb.7z') $libusbWindowsHash (Join-Path $native 'libusb-1.0.30-windows.7z')
    $openKinectArchive = Join-Path $native "libfreenect-$openKinectRevision.zip"
    Invoke-Checked 'git.exe' @('-C', (Join-Path $target 'libfreenect'), 'archive', '--format=zip',
        '--prefix=libfreenect/', "--output=$openKinectArchive", $openKinectRevision)
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../docs/preservation.md') -Destination $bundle

    $toolchain = Invoke-Checked 'rustc.exe' @('--version', '--verbose')
    $cargoVersion = Invoke-Checked 'cargo.exe' @('--version')
    $record = @(
        "Kinectic Git commit $revision"
        "OpenKinect libfreenect Git commit $openKinectRevision"
        'libusb upstream release v1.0.30'
        $toolchain
        $cargoVersion
    )
    [IO.File]::WriteAllLines((Join-Path $bundle 'VERSIONS.txt'), [string[]]$record, $utf8)
    $manifest = foreach ($file in Get-ChildItem -LiteralPath $bundle -Recurse -File -Force | Sort-Object FullName) {
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $relative = $file.FullName.Substring($bundle.Length + 1).Replace([char]92, [char]47)
        "$hash  $relative"
    }
    [IO.File]::WriteAllLines((Join-Path $bundle 'SHA256SUMS'), [string[]]$manifest, $utf8)

    $archive = Join-Path $work "$name.zip"
    Invoke-Checked 'tar.exe' @('-caf', $archive, '-C', $work, $name)
    $archiveHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::Move($archive, $output)
    [IO.File]::WriteAllLines($sidecar, @("$archiveHash  $name.zip"), $utf8)
    Get-Item -LiteralPath $output, $sidecar
} finally {
    $resolvedWork = (Resolve-Path -LiteralPath $work).ProviderPath
    $resolvedTarget = (Resolve-Path -LiteralPath $target).ProviderPath
    if ((Split-Path -Parent $resolvedWork) -eq $resolvedTarget -and
        (Split-Path -Leaf $resolvedWork) -match '^preserve-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $resolvedWork -Recurse -Force
    }
}
