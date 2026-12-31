# Build the x64 app and the user-mode OpenKinect camera transport.
[CmdletBinding()]
param([switch]$BindCamera)
$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)
function Assert-ToolSuccess([string]$Tool) {
    if ($LASTEXITCODE -ne 0) { throw "$Tool exited with code $LASTEXITCODE" }
}
New-Item -ItemType Directory -Force target/usb | Out-Null
if (!(Test-Path target/usb.7z)) {
    Invoke-WebRequest 'https://github.com/libusb/libusb/releases/download/v1.0.30/libusb-1.0.30.7z' -OutFile target/usb.7z
}
if ((Get-FileHash target/usb.7z).Hash -ne '7FB1DFEC805B97983763D7D0AE244320DA12ADD1003D4249C96CC4D586398C79') { throw 'Unexpected libusb archive' }
# Windows Server's inbox tar can lack LZMA support.
$sevenZip = (Get-Command 7z.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (!$sevenZip) {
    $candidate = Join-Path $env:ProgramFiles '7-Zip/7z.exe'
    if (Test-Path -LiteralPath $candidate -PathType Leaf) { $sevenZip = $candidate }
}
if ($sevenZip) {
    $usbDirectory = (Resolve-Path -LiteralPath target/usb).Path
    & $sevenZip x -y "-o$usbDirectory" target/usb.7z
    Assert-ToolSuccess 7-Zip
} else {
    tar.exe -xf target/usb.7z -C target/usb
    if ($LASTEXITCODE -ne 0) { throw 'Could not extract libusb. Install 7-Zip or use a version of tar with LZMA support.' }
}
$revision='09a1f098040d00e6070c18174904547ec31d2774'
if (!(Test-Path target/libfreenect)) {
    git clone https://github.com/OpenKinect/libfreenect.git target/libfreenect
    Assert-ToolSuccess git
    git -C target/libfreenect checkout --detach $revision
    Assert-ToolSuccess git
}
if ((git -C target/libfreenect rev-parse HEAD) -ne $revision) { throw 'Unexpected OpenKinect revision' }
$p=(Get-Location).Path.Replace('\','/')
cmake -S target/libfreenect -B target/fn -G "Visual Studio 17 2022" -A x64 -DBUILD_EXAMPLES=OFF -DBUILD_FAKENECT=OFF -DBUILD_C_SYNC=OFF -DBUILD_CPP=OFF -DCMAKE_WINDOWS_EXPORT_ALL_SYMBOLS=ON "-DLIBUSB_1_INCLUDE_DIR=$p/target/usb/include" "-DLIBUSB_1_LIBRARY=$p/target/usb/VS2022/MS64/dll/libusb-1.0.lib" "-DCMAKE_POLICY_VERSION_MINIMUM=3.5"
Assert-ToolSuccess cmake
cmake --build target/fn --config Release --target freenect
Assert-ToolSuccess cmake
cargo build --locked --release --target-dir "$p/target"
Assert-ToolSuccess cargo
Copy-Item target/usb/VS2022/MS64/dll/libusb-1.0.dll,target/fn/lib/Release/freenect.dll target/release/
if ($BindCamera) {
    $devices=@(Get-PnpDevice -PresentOnly | Where-Object InstanceId -like 'USB\VID_045E&PID_02AE\*')
    if ($devices.Count -ne 1) {throw 'Connect one Xbox 360 Kinect camera.'}
    $device=$devices[0]
    if ($device.Service -ne 'WinUSB') {
        if (!(Get-Command cl.exe -ErrorAction SilentlyContinue)) {throw 'Run in the x64 Visual Studio Developer PowerShell.'}
        cl.exe /EHsc /O2 tools/winusb.cpp /Fo:target/winusb.obj /Fe:target/winusb.exe
        Assert-ToolSuccess cl
        $job=Start-Process -FilePath (Resolve-Path target/winusb.exe).Path -ArgumentList $device.InstanceId -Verb RunAs -WindowStyle Hidden -PassThru -Wait
        if ($job.ExitCode -eq 3010) {Write-Warning 'Windows requested a restart.'}
        elseif ($job.ExitCode -ne 0) {throw "WinUSB setup failed with code $($job.ExitCode)"}
    }
}
