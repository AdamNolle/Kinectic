# Requires a local NVIDIA DLSS SDK and Visual Studio x64 Developer PowerShell.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $SdkPath,

    [Parameter(Mandatory)]
    [string] $OutputDirectory,

    [switch] $CopyRuntime
)

$ErrorActionPreference = 'Stop'
$compiler = Get-Command cl.exe -CommandType Application -ErrorAction SilentlyContinue
if (!$compiler) {
    throw 'Run this script from a Visual Studio x64 Developer PowerShell.'
}

$sdk = (Resolve-Path -LiteralPath $SdkPath).Path
$headers = Join-Path $sdk 'include'
$library = Join-Path $sdk 'lib/Windows_x86_64/x64/nvsdk_ngx_s.lib'
$runtime = Join-Path $sdk 'lib/Windows_x86_64/rel/nvngx_dlss.dll'
if (!(Test-Path -LiteralPath (Join-Path $headers 'nvsdk_ngx_helpers_d3d.h') -PathType Leaf) -or
    !(Test-Path -LiteralPath $library -PathType Leaf)) {
    throw 'The SDK path must contain include/ and the Windows x64 static NGX release library.'
}
if ($CopyRuntime -and !(Test-Path -LiteralPath $runtime -PathType Leaf)) {
    throw 'The NVIDIA Windows x64 release runtime is missing from the local SDK.'
}

$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
[System.IO.Directory]::CreateDirectory($destination) | Out-Null
$source = Join-Path $PSScriptRoot 'kinectic_dlss.cpp'
$dll = Join-Path $destination 'kinectic_dlss.dll'
$arguments = @(
    '/nologo', '/std:c++17', '/utf-8', '/EHsc', '/MT', '/W4', '/WX', '/O2', '/LD',
    "/I$headers", $source, "/Fo$(Join-Path $destination 'kinectic_dlss.obj')", "/Fe$dll",
    $library, 'd3d11.lib', 'dxgi.lib', 'bcrypt.lib', 'crypt32.lib', 'wintrust.lib',
    'version.lib', 'advapi32.lib', 'user32.lib', '/link', '/MACHINE:X64',
    "/IMPLIB:$(Join-Path $destination 'kinectic_dlss.lib')"
)
& $compiler.Source @arguments
if ($LASTEXITCODE -ne 0) {
    throw "The DLSS bridge build failed (compiler exit code $LASTEXITCODE)."
}

if ($CopyRuntime) {
    Copy-Item -LiteralPath $runtime -Destination (Join-Path $destination 'nvngx_dlss.dll')
} else {
    Write-Output "To run the bridge, supply the NVIDIA runtime beside $dll."
}
Write-Output "Built $dll"
