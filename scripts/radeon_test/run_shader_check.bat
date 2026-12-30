@echo off
rem LemonTea Video Tool shader check. Runs tools\run_test.ps1 -Shaders and writes RESULT_shaders.txt in this folder.
cd /d "%~dp0"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\run_test.ps1" -Shaders %*
echo.
echo Done. Please send RESULT_shaders.txt and RESULT_shaders_images.zip in this folder.
pause
