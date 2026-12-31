@echo off
setlocal
set "KINECTIC_SETUP_DIR=%~dp0"
set "setup=$ErrorActionPreference = 'Stop'; try {"
set "setup=%setup% Write-Host 'Kinectic camera setup'; Write-Host 'Connect the powered Xbox 360 Kinect and close camera apps first.';"
set "setup=%setup% $cameras = @(Get-PnpDevice -PresentOnly | Where-Object { $_.InstanceId -match '^USB\\VID_045E&PID_02AE\\[^\s]+$' });"
set "setup=%setup% if ($cameras.Count -ne 1) { throw 'Connect exactly one Xbox 360 Kinect camera and try again.' };"
set "setup=%setup% $camera = $cameras[0]; if ($camera.Service -eq 'WinUSB') { Write-Host 'The camera already uses WinUSB. Open Kinectic to check capture.'; exit 0 };"
set "setup=%setup% $helper = Join-Path $env:KINECTIC_SETUP_DIR 'winusb.exe'; if (-not (Test-Path -LiteralPath $helper -PathType Leaf)) { throw 'winusb.exe is missing. Extract the entire Kinectic ZIP.' };"
set "setup=%setup% Write-Host ('Selected: ' + $camera.InstanceId); Write-Host 'This changes the selected camera to Microsoft WinUSB. Existing Kinect apps may need the previous driver.';"
set "setup=%setup% if ((Read-Host 'Install WinUSB on this camera? Type Y to continue') -ne 'Y') { Write-Host 'Camera setup canceled.'; exit 0 };"
set "setup=%setup% $process = Start-Process -FilePath $helper -ArgumentList ('{0}{1}{0}' -f [char]34, $camera.InstanceId) -Verb RunAs -Wait -PassThru;"
set "setup=%setup% if ($process.ExitCode -eq 3010) { Write-Host 'Restart Windows before opening Kinectic.'; exit 0 };"
set "setup=%setup% if ($process.ExitCode -ne 0) { throw ('WinUSB setup exited with code {0}. See docs\distribution.md.' -f $process.ExitCode) };"
set "setup=%setup% Write-Host 'Camera setup completed. Open Kinectic to check capture.'; } catch { Write-Host $_.Exception.Message -ForegroundColor Red; exit 1 }"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -Command "%setup%"
set "KINECTIC_SETUP_RESULT=%ERRORLEVEL%"
echo.
pause
exit /b %KINECTIC_SETUP_RESULT%
