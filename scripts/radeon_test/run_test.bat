@echo off
rem LemonTea Video Tool GPU test. Runs tools\run_test.ps1 and writes RESULT.txt in this folder.
cd /d "%~dp0"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\run_test.ps1" %*
echo.
echo Done. Please send RESULT.txt and RESULT_images.zip in this folder.
pause
